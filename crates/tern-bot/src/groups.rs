use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_bot_proto::{
    BotGroupMemberSummary, BotGroupMessageSummary, MailMessageSummary, WakeDeliveryReceipt,
};

use crate::db::mail::NewMailInput;
use crate::headless::write_mail_file;
use crate::hub::{Hub, WakeMode, WakePolicy, WakeRequest};

pub const MAX_GROUP_HANDOFFS: u32 = 4;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupPostResult {
    pub message: BotGroupMessageSummary,
    pub delivered_to: Vec<String>,
    #[serde(default)]
    pub deliveries: HashMap<String, WakeDeliveryReceipt>,
    pub delivery_errors: Vec<String>,
    pub handoff_capped: bool,
}

/// End (exclusive) of a quoted file reference (`@"..."`, `@'...'`) starting at `i`.
fn quoted_file_ref_end(c: &[char], i: usize) -> Option<usize> {
    if c[i] != '@' {
        return None;
    }
    match c.get(i + 1)? {
        '"' => {
            let (mut j, mut last_escaped) = (i + 2, None);
            while j < c.len() {
                match c[j] {
                    '"' => return Some(j + 1),
                    // `\"` stays inside the span unless nothing closes it later.
                    '\\' if c.get(j + 1) == Some(&'"') => {
                        last_escaped = Some(j + 2);
                        j += 2;
                    }
                    _ => j += 1,
                }
            }
            last_escaped
        }
        '\'' => c[i + 2..].iter().position(|&x| x == '\'').map(|p| i + 3 + p),
        _ => None,
    }
}

fn line_bounds(c: &[char], start: usize) -> (usize, usize) {
    let mut end = start;
    while end < c.len() && c[end] != '\n' && c[end] != '\r' {
        end += 1;
    }
    let next = if end >= c.len() {
        c.len()
    } else if c[end] == '\r' && c.get(end + 1) == Some(&'\n') {
        end + 2
    } else {
        end + 1
    };
    (end, next)
}

fn at_line_or_list_start(c: &[char], i: usize) -> bool {
    let mut j = i;
    while j > 0 && c[j - 1] != '\n' && c[j - 1] != '\r' {
        j -= 1;
    }
    loop {
        while j < i && matches!(c[j], ' ' | '\t') {
            j += 1;
        }
        if j == i {
            return true;
        }
        if matches!(c[j], '-' | '*' | '+') {
            j += 1;
        } else {
            let digits = j;
            while j < i && c[j].is_ascii_digit() {
                j += 1;
            }
            if j == digits || j >= i || !matches!(c[j], '.' | ')') {
                return false;
            }
            j += 1;
        }
        let whitespace = j;
        while j < i && matches!(c[j], ' ' | '\t') {
            j += 1;
        }
        if j == whitespace {
            return false;
        }
    }
}

/// A line-leading backtick fence (3-20 ticks, nothing else on the opener line) closes only at a
/// run at least as long; anything else reads as a plain triple-backtick span.
fn backtick_long_fence_end(c: &[char], i: usize) -> Option<usize> {
    if c.get(i) != Some(&'`') || !at_line_or_list_start(c, i) {
        return None;
    }
    let mut ticks = 0;
    while i + ticks < c.len() && c[i + ticks] == '`' {
        ticks += 1;
    }
    if !(3..=20).contains(&ticks) {
        return None;
    }
    let mut line = i + ticks;
    while line < c.len() && c[line] != '\n' && c[line] != '\r' {
        if c[line] == '`' {
            return None;
        }
        line += 1;
    }
    let mut j = i + ticks;
    while j < c.len() {
        if c[j] == '`' && (j == 0 || c[j - 1] != '`') {
            let mut run = 0;
            while j + run < c.len() && c[j + run] == '`' {
                run += 1;
            }
            if run >= ticks {
                let mut end = j + ticks;
                if run > ticks && c.get(j + run).is_none_or(|ch| ch.is_whitespace()) {
                    end = j + run;
                }
                return Some(end);
            }
            j += run;
            continue;
        }
        j += 1;
    }
    None
}

fn triple_backtick_fence_end(c: &[char], i: usize) -> Option<usize> {
    if c.get(i) != Some(&'`') || c.get(i + 1) != Some(&'`') || c.get(i + 2) != Some(&'`') {
        return None;
    }
    let mut j = i + 3;
    while j + 2 < c.len() {
        if c[j] == '`' && c[j + 1] == '`' && c[j + 2] == '`' {
            return Some(j + 3);
        }
        j += 1;
    }
    Some(c.len())
}

fn double_backtick_span_end(c: &[char], i: usize) -> Option<usize> {
    if c.get(i) != Some(&'`') || c.get(i + 1) != Some(&'`') {
        return None;
    }
    if (i > 0 && c[i - 1] == '`') || c.get(i + 2) == Some(&'`') {
        return None;
    }
    let mut j = i + 2;
    while j < c.len() && c[j] != '\n' && c[j] != '\r' {
        if c[j] == '`'
            && c.get(j + 1) == Some(&'`')
            && c[j - 1] != '`'
            && c.get(j + 2) != Some(&'`')
        {
            return Some(j + 2);
        }
        j += 1;
    }
    None
}

fn single_backtick_end(c: &[char], i: usize) -> Option<usize> {
    if c.get(i) != Some(&'`') {
        return None;
    }
    let mut j = i + 1;
    while j < c.len() && c[j] != '\n' && c[j] != '\r' {
        if c[j] == '`' {
            return Some(j + 1);
        }
        j += 1;
    }
    None
}

fn tilde_fence_end(c: &[char], i: usize) -> Option<usize> {
    if c.get(i) != Some(&'~') || !at_line_or_list_start(c, i) {
        return None;
    }
    let mut fence = 0;
    while i + fence < c.len() && c[i + fence] == '~' {
        fence += 1;
    }
    if fence < 3 {
        return None;
    }
    let mut j = i + fence;
    while j < c.len() && c[j] != '\n' && c[j] != '\r' {
        if c.get(j) == Some(&'~') && c.get(j + 1) == Some(&'~') && c.get(j + 2) == Some(&'~') {
            return Some(j + 3);
        }
        j += 1;
    }
    let mut line_start = line_bounds(c, i).1;
    while line_start < c.len() {
        let mut k = line_start;
        while k < c.len() && matches!(c[k], ' ' | '\t') {
            k += 1;
        }
        let mut run = 0;
        while k + run < c.len() && c[k + run] == '~' {
            run += 1;
        }
        if run >= fence {
            return Some(k + fence);
        }
        let (_, next) = line_bounds(c, line_start);
        if next >= c.len() {
            break;
        }
        line_start = next;
    }
    Some(c.len())
}

fn starts_ignore_ascii_case(c: &[char], i: usize, key: &str) -> bool {
    let mut pos = i;
    for k in key.chars() {
        match c.get(pos) {
            Some(&ch) if ch.eq_ignore_ascii_case(&k) => pos += 1,
            _ => return false,
        }
    }
    true
}

fn is_web_address_stop(ch: char) -> bool {
    matches!(ch as u32, 0x3000..=0x303F | 0xFF00..=0xFF0F | 0xFF1A..=0xFF20)
}

fn web_address_spans(c: &[char]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let scheme = if starts_ignore_ascii_case(c, i, "https://") {
            8
        } else if starts_ignore_ascii_case(c, i, "http://") {
            7
        } else {
            0
        };
        if scheme == 0 {
            i += 1;
            continue;
        }
        let mut j = i + scheme;
        while j < c.len() && !c[j].is_whitespace() && !is_web_address_stop(c[j]) {
            j += 1;
        }
        spans.push((i, j));
        i = j.max(i + 1);
    }
    spans
}

/// End (exclusive) of the code, quoted prose or rooted `@path` span starting at `i`.
fn unaddressed_end(c: &[char], i: usize) -> Option<usize> {
    let next = |from: usize, stop: &dyn Fn(char) -> bool| {
        c.get(from..).and_then(|s| s.iter().position(|&x| stop(x))).map(|p| from + p)
    };
    match c[i] {
        '@' => {
            let rooted = match (c.get(i + 1), c.get(i + 2), c.get(i + 3)) {
                (Some('\\' | '/' | '~'), ..) => true,
                (Some(d), Some(':'), Some('\\' | '/')) => d.is_ascii_alphabetic(),
                _ => false,
            };
            rooted.then(|| next(i, &char::is_whitespace).unwrap_or(c.len()))
        }
        '`' => backtick_long_fence_end(c, i)
            .or_else(|| triple_backtick_fence_end(c, i))
            .or_else(|| double_backtick_span_end(c, i))
            .or_else(|| single_backtick_end(c, i)),
        '~' => tilde_fence_end(c, i),
        ' ' | '\t' | '>' if i == 0 || c[i - 1] == '\n' || c[i - 1] == '\r' => {
            let gt = next(i, &|x| x != ' ' && x != '\t').filter(|&j| c[j] == '>')?;
            Some(next(gt, &|x| x == '\n' || x == '\r').unwrap_or(c.len()))
        }
        '\u{201c}' => next(i + 1, &|x| x == '\u{201d}').map(|j| j + 1),
        '"' => next(i + 1, &|x| x == '"' || x == '\n').filter(|&j| c[j] == '"').map(|j| j + 1),
        _ => None,
    }
}

fn is_blank_line(line: &[char]) -> bool {
    line.iter().all(|ch| matches!(ch, ' ' | '\t' | '\r'))
}

fn is_indented_code_line(line: &[char]) -> bool {
    let spaces = line.iter().take_while(|&&ch| ch == ' ').count();
    spaces >= 4 || (spaces <= 3 && line.get(spaces) == Some(&'\t'))
}

fn is_heading_or_break_line(line: &[char]) -> bool {
    let mut p = 0;
    while p < line.len() && p < 3 && line[p] == ' ' {
        p += 1;
    }
    let rest = &line[p..];
    let heading = rest.iter().take_while(|&&ch| ch == '#').count();
    if (1..=6).contains(&heading)
        && rest.get(heading).is_none_or(|ch| ch.is_whitespace())
    {
        return true;
    }
    ['-', '_', '*'].into_iter().any(|mark| {
        let mut i = 0;
        let mut count = 0;
        while i < rest.len() {
            if rest[i] != mark {
                return false;
            }
            count += 1;
            i += 1;
            while i < rest.len() && matches!(rest[i], ' ' | '\t') {
                i += 1;
            }
        }
        count >= 3
    })
}

fn is_indented_content_owner(line: &[char]) -> bool {
    let mut p = 0;
    while p < line.len() && p < 3 && line[p] == ' ' {
        p += 1;
    }
    let rest = &line[p..];
    let Some(&first) = rest.first() else { return false };
    if matches!(first, '*' | '+' | '-') {
        return rest.get(1).is_none_or(|ch| matches!(ch, ' ' | '\t'));
    }
    if first.is_ascii_digit() {
        let digits = rest.iter().take_while(|ch| ch.is_ascii_digit()).count();
        if (1..=9).contains(&digits)
            && matches!(rest.get(digits), Some('.' | ')'))
            && rest.get(digits + 1).is_none_or(|ch| matches!(ch, ' ' | '\t'))
        {
            return true;
        }
    }
    if rest.starts_with(&['[', '^']) {
        if let Some(close) = rest.iter().position(|&ch| ch == ']') {
            if close > 2 && rest.get(close + 1) == Some(&':') {
                return true;
            }
        }
    }
    false
}

#[derive(Default)]
struct FenceTracker {
    marker: Option<char>,
    length: usize,
}

impl FenceTracker {
    fn consume(&mut self, line: &[char]) -> bool {
        let mut p = 0;
        while p < line.len() && p < 3 && line[p] == ' ' {
            p += 1;
        }
        let marker = match line.get(p) {
            Some('`') => '`',
            Some('~') => '~',
            _ => return false,
        };
        let mut q = p;
        while q < line.len() && line[q] == marker {
            q += 1;
        }
        let length = q - p;
        if length < 3 {
            return false;
        }
        let suffix = &line[q..];
        if let Some(open) = self.marker {
            if marker != open || length < self.length || !suffix.iter().all(|&ch| ch == ' ') {
                return false;
            }
            self.marker = None;
            self.length = 0;
            return true;
        }
        if marker == '`' && suffix.contains(&'`') {
            return false;
        }
        self.marker = Some(marker);
        self.length = length;
        true
    }
}

fn fence_ranges(c: &[char]) -> Vec<(usize, usize)> {
    let mut tracker = FenceTracker::default();
    let mut ranges = Vec::new();
    let mut open_start = None;
    let mut start = 0;
    while start < c.len() {
        let (end, next) = line_bounds(c, start);
        let was_inside = tracker.marker.is_some();
        let is_fence = tracker.consume(&c[start..end]);
        if !was_inside && is_fence {
            open_start = Some(start);
        } else if was_inside && tracker.marker.is_none() {
            if let Some(open) = open_start.take() {
                ranges.push((open, next));
            }
        }
        if next >= c.len() {
            break;
        }
        start = next;
    }
    if let Some(open) = open_start {
        ranges.push((open, c.len()));
    }
    ranges
}

fn indented_code_line_starts(words: &[char], fences: &[(usize, usize)]) -> HashSet<usize> {
    let mut code_starts = HashSet::new();
    let mut in_paragraph = false;
    let mut in_owner = false;
    let mut start = 0;
    while start < words.len() {
        let (end, next) = line_bounds(words, start);
        let line = &words[start..end];
        let in_fence = fences.iter().any(|&(from, to)| start >= from && start < to);
        let mut is_code = false;
        if in_fence {
            in_paragraph = false;
            in_owner = in_owner && !line.first().is_some_and(|ch| !matches!(ch, ' ' | '\t'));
        } else if is_blank_line(line) {
            in_paragraph = false;
        } else if is_indented_code_line(line) {
            is_code = !in_paragraph && !in_owner;
            in_paragraph = !is_code;
        } else {
            in_owner = is_indented_content_owner(line)
                || (in_owner && (in_paragraph || line.first() == Some(&' ')));
            in_paragraph = !is_heading_or_break_line(line);
        }
        if is_code {
            code_starts.insert(start);
        }
        if next >= words.len() {
            break;
        }
        start = next;
    }
    code_starts
}

/// Length of the leading whitespace and reply quote prefix; the first words after it are never
/// indented code (a send trims its text).
fn leading_quote_prefix_len(c: &[char]) -> usize {
    let mut p = 0;
    while p < c.len() && c[p].is_whitespace() {
        p += 1;
    }
    loop {
        let mut q = p;
        let mut quoted = 0;
        loop {
            if q >= c.len() || c[q] != '>' {
                break;
            }
            let mut r = q + 1;
            while r < c.len() && c[r] != '\n' && c[r] != '\r' {
                r += 1;
            }
            if r >= c.len() {
                break;
            }
            if c[r] == '\r' && c.get(r + 1) == Some(&'\n') {
                r += 2;
            } else {
                r += 1;
            }
            while r < c.len() && matches!(c[r], ' ' | '\t') {
                r += 1;
            }
            q = r;
            quoted += 1;
        }
        if quoted == 0 || q >= c.len() {
            break;
        }
        let mut r = q;
        if c[r] == '\r' && c.get(r + 1) == Some(&'\n') {
            r += 2;
        } else if c[r] == '\n' || c[r] == '\r' {
            r += 1;
        } else {
            break;
        }
        while r < c.len() && c[r].is_whitespace() {
            r += 1;
        }
        p = r;
    }
    p
}

fn blank_indented_mentions(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let first = leading_quote_prefix_len(&c);
    let words = &c[first..];
    let fences = fence_ranges(words);
    let code_starts = indented_code_line_starts(words, &fences);
    if code_starts.is_empty() {
        return text.to_string();
    }
    let mut out = c.clone();
    let mut start = 0;
    while start < c.len() {
        let (end, next) = line_bounds(&c, start);
        if start > first
            && is_indented_code_line(&c[start..end])
            && code_starts.contains(&(start - first))
        {
            for ch in &mut out[start..end] {
                if *ch == '@' {
                    *ch = ' ';
                }
            }
        }
        if next >= c.len() {
            break;
        }
        start = next;
    }
    out.into_iter().collect()
}

fn blank_spans(c: &mut [char], end_of: fn(&[char], usize) -> Option<usize>) {
    let mut i = 0;
    while i < c.len() {
        match end_of(c, i) {
            Some(end) => {
                c[i..end].fill(' ');
                i = end;
            }
            None => i += 1,
        }
    }
}

/// Blanks what is data, never an address: fenced and inline code, block quotes, quoted prose and
/// file `@path` references. Quoted file references go first so a stray quote before one never
/// pairs with its opening quote; the rest share one left-to-right pass so the span that opens
/// first owns its closing quote or backtick.
pub fn mask_unaddressed(text: &str) -> String {
    let mut c: Vec<char> = text.chars().collect();
    blank_spans(&mut c, quoted_file_ref_end);
    blank_spans(&mut c, unaddressed_end);
    c.into_iter().collect()
}

/// The mail body a member receives for a group mention.
pub fn group_mention_body(
    group_name: &str,
    group_id: &str,
    author_ref: &str,
    next_depth: u64,
    text: &str,
    bot_ref: &str,
) -> String {
    format!(
        "[Group '{group_name}' ({group_id}) mention from {author_ref} | handoff_depth={next_depth}]\n{text}\n\nReply back with: `tern-bot group post {group_id} --from {bot_ref} --handoff-depth {next_depth} --text \"...\"`\nOnly an @name of a group member in your final reply message hands work to that member, not one in interim progress; don't @ members you don't need, since any @name wakes them."
    )
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x11FF
            | 0x2E80..=0x2FDF
            | 0x3005
            | 0x3007
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3130..=0x318F
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xD7B0..=0xD7FF
            | 0xF900..=0xFAFF
            | 0xFF66..=0xFF9D
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2EBEF
            | 0x2F800..=0x2FA1F
            | 0x30000..=0x323AF
    )
}

// CJK runs the next word or full-width punctuation straight onto a name (`@Sage에게`, `@Sage，`).
fn is_glued_end(after: &[char]) -> bool {
    let Some(&c) = after.first() else { return false };
    is_cjk_char(c)
        || matches!(
            c,
            '\u{FF0C}'
                | '\u{3001}'
                | '\u{3002}'
                | '\u{FF1A}'
                | '\u{FF1B}'
                | '\u{FF01}'
                | '\u{FF1F}'
                | '\u{FF09}'
        )
}

fn is_name_end(after: &[char]) -> bool {
    let Some(&c) = after.first() else { return true };
    c.is_whitespace()
        || matches!(c, ',' | ':' | ';' | '!' | '?' | ')' | ']')
        || (c == '.' && after.get(1).is_none_or(|next| next.is_whitespace()))
}

fn is_mention_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '@')
}

fn matches_at(rest: &[char], key: &str) -> bool {
    let mut key_chars = key.chars();
    for &c in rest {
        let Some(k) = key_chars.next() else { return true };
        if !c.eq_ignore_ascii_case(&k) {
            return false;
        }
    }
    key_chars.next().is_none()
}

pub fn extract_mentions(
    text: &str,
    members: &[BotGroupMemberSummary],
    author_kind: &str,
    author_ref: &str,
) -> Vec<BotGroupMemberSummary> {
    let cleaned = blank_indented_mentions(text);
    let masked: Vec<char> = mask_unaddressed(&cleaned).chars().collect();
    let web_spans = web_address_spans(&masked);
    let mut matched = Vec::new();
    let mut seen = HashSet::new();
    let mut previous_end: Option<usize> = None;

    for i in 0..masked.len() {
        if masked[i] != '@' {
            continue;
        }
        if i > 0 && is_mention_word_char(masked[i - 1]) && !is_cjk_char(masked[i - 1]) {
            continue;
        }
        // `/`, `=` and `#` glue an `@` into a link (`example.org/@Alice`, `?to=@x`) unless right
        // after a mention (`@Alice/@Bob`); CJK text inside a web address stays a link too.
        if i > 0 && previous_end.is_none_or(|end| i - 1 > end) {
            let previous = masked[i - 1];
            if matches!(previous, '/' | '=' | '#') {
                continue;
            }
            if is_cjk_char(previous)
                && web_spans.iter().any(|&(from, to)| i - 1 >= from && i - 1 < to)
            {
                continue;
            }
        }
        let rest = &masked[i + 1..];
        let mut longest_spelled = 0usize;
        let mut strong_len = 0usize;
        let mut strong: Vec<usize> = Vec::new();
        let mut glued_len = 0usize;
        let mut glued: Vec<usize> = Vec::new();

        for (idx, m) in members.iter().enumerate() {
            let full = format!("{}/{}", m.host_name, m.bot_slug);
            if full.eq_ignore_ascii_case(author_ref) {
                continue;
            }
            for key in [
                m.bot_slug.clone(),
                full,
                m.bot_name.replace(' ', "-"),
            ] {
                if !matches_at(rest, &key) {
                    continue;
                }
                let len = key.chars().count();
                longest_spelled = longest_spelled.max(len);
                let after = &rest[len..];
                if is_name_end(after) {
                    if len > strong_len {
                        strong_len = len;
                        strong.clear();
                    }
                    if len == strong_len && !strong.contains(&idx) {
                        strong.push(idx);
                    }
                } else if len >= longest_spelled && is_glued_end(after) {
                    if len > glued_len {
                        glued_len = len;
                        glued.clear();
                    }
                    if len == glued_len && !glued.contains(&idx) {
                        glued.push(idx);
                    }
                }
            }
        }

        let (chosen_len, chosen) = if glued_len > 0 && glued_len == longest_spelled {
            (glued_len, glued)
        } else {
            (strong_len, strong)
        };

        if author_kind == "owner" {
            let broadcast = ["everyone", "all"].into_iter().find_map(|word| {
                if !matches_at(rest, word) {
                    return None;
                }
                let len = word.chars().count();
                let after = &rest[len..];
                (is_name_end(after) || (len >= longest_spelled && is_glued_end(after)))
                    .then_some(len)
            });
            if let Some(word_len) = broadcast
                && chosen_len <= word_len
            {
                let mut all = Vec::new();
                let mut seen_all = HashSet::new();
                for m in members {
                    let full = format!("{}/{}", m.host_name, m.bot_slug);
                    if !full.eq_ignore_ascii_case(author_ref) && seen_all.insert(full) {
                        all.push(m.clone());
                    }
                }
                return all;
            }
        }

        previous_end = Some(if chosen.is_empty() {
            i + 1
                + masked[i + 1..]
                    .iter()
                    .take_while(|&&c| !c.is_whitespace() && c != '@')
                    .count()
        } else {
            i + 1 + chosen_len
        });
        for idx in chosen {
            let m = &members[idx];
            let full = format!("{}/{}", m.host_name, m.bot_slug);
            if seen.insert(full) {
                matched.push(m.clone());
            }
        }
    }
    matched
}

pub fn post_group_message(
    hub: &Arc<Hub>,
    group_id: &str,
    author_kind: &str,
    author_ref: &str,
    text: &str,
    handoff_depth: u32,
) -> Result<GroupPostResult, String> {
    post_group_message_with_mode(
        hub,
        group_id,
        author_kind,
        author_ref,
        text,
        handoff_depth,
        WakeMode::Auto,
    )
}

pub fn post_group_message_with_mode(
    hub: &Arc<Hub>,
    group_id: &str,
    author_kind: &str,
    author_ref: &str,
    text: &str,
    handoff_depth: u32,
    wake_mode: WakeMode,
) -> Result<GroupPostResult, String> {
    let grp = hub
        .engine
        .db
        .find_group_by_id_or_name(group_id)?
        .ok_or_else(|| format!("group_not_found: '{group_id}'"))?;

    let targets = extract_mentions(text, &grp.members, author_kind, author_ref);
    let mention_refs: Vec<String> = targets
        .iter()
        .map(|m| format!("{}/{}", m.host_name, m.bot_slug))
        .collect();

    let msg = hub.engine.db.append_group_message(
        &grp.id,
        author_kind,
        author_ref,
        text,
        &mention_refs,
        handoff_depth,
    )?;

    let mut delivered_to = Vec::new();
    let mut deliveries: HashMap<String, WakeDeliveryReceipt> = HashMap::new();
    let mut delivery_errors = Vec::new();
    let mut handoff_capped = false;
    let thread_key = format!("group:{}", grp.id);

    if author_kind == "bot" && handoff_depth >= MAX_GROUP_HANDOFFS {
        handoff_capped = !targets.is_empty();
    } else {
        let next_depth = if author_kind == "bot" {
            handoff_depth + 1
        } else {
            1
        };
        for target in &targets {
            let full_ref = format!("{}/{}", target.host_name, target.bot_slug);
            let payload = json!({
                "group_id": grp.id,
                "group_name": grp.name,
                "bot_slug": target.bot_slug,
                "author_kind": author_kind,
                "author_ref": author_ref,
                "text": text,
                "handoff_depth": next_depth,
                "seq": msg.seq,
                "wake_mode": wake_mode.as_str(),
            });
            match hub.route_rpc(&target.host_name, "groups.deliver_mention", payload) {
                Ok(resp) => {
                    hub.notify_mail_change();
                    let mail_summary: Option<MailMessageSummary> = resp
                        .get("mail")
                        .and_then(|m| serde_json::from_value(m.clone()).ok());
                    let mail_id = resp
                        .get("mail_id")
                        .or_else(|| resp.get("mail").and_then(|m| m.get("id")))
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    let body = group_mention_body(
                        &grp.name,
                        &grp.id,
                        author_ref,
                        next_depth as u64,
                        text,
                        &full_ref,
                    );
                    let receipt = hub.deliver_bot_wake(WakeRequest {
                        host: target.host_name.clone(),
                        bot_slug: target.bot_slug.clone(),
                        target_chat_id: None,
                        thread_key: Some(thread_key.clone()),
                        title: Some(format!("Group: {}", grp.name)),
                        mail_id,
                        mail_summary,
                        msg_type: "group_mention".into(),
                        body,
                        policy: WakePolicy::AutoOpen,
                        wake_mode,
                        urgency: tern_bot_proto::MailUrgency::Normal,
                        ack_on_push: true,
                        hop_count: next_depth,
                        timeout: Duration::from_secs(5),
                    });
                    if let Some(cid) = receipt.chat_id.as_deref() {
                        let _ = hub.engine.db.set_group_member_chat_id(
                            &grp.id,
                            &target.host_name,
                            &target.bot_slug,
                            cid,
                        );
                    }
                    deliveries.insert(full_ref.clone(), receipt);
                    delivered_to.push(full_ref);
                }
                Err(err) => {
                    delivery_errors.push(format!("{full_ref}: {err}"));
                }
            }
        }
    }

    hub.broadcast_snapshot();
    Ok(GroupPostResult {
        message: msg,
        delivered_to,
        deliveries,
        delivery_errors,
        handoff_capped,
    })
}

pub fn handle_local_group_mention(hub: &Arc<Hub>, params: &Value) -> Result<Value, String> {
    let group_id = params
        .get("group_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let group_name = params
        .get("group_name")
        .and_then(Value::as_str)
        .unwrap_or(group_id);
    let bot_slug = params
        .get("bot_slug")
        .and_then(Value::as_str)
        .ok_or_else(|| "invalid_params: missing 'bot_slug'".to_string())?;
    let author_ref = params
        .get("author_ref")
        .and_then(Value::as_str)
        .unwrap_or("owner");
    let text = params.get("text").and_then(Value::as_str).unwrap_or("");
    let next_depth = params.get("handoff_depth").and_then(Value::as_u64).unwrap_or(1);
    let wake_mode = WakeMode::from_str_lossy(
        params.get("wake_mode").and_then(Value::as_str).unwrap_or("auto"),
    );

    let rec = hub
        .engine
        .db
        .get_bot_by_slug(bot_slug)?
        .ok_or_else(|| format!("bot_not_found: '{bot_slug}'"))?;
    let thread_key = format!("group:{group_id}");
    let body = group_mention_body(
        group_name,
        group_id,
        author_ref,
        next_depth,
        text,
        &format!("{}/{}", rec.host_name, rec.slug),
    );
    let mail = hub.engine.db.send_mail(NewMailInput {
        from_addr: format!("group:{group_id}"),
        from_chat_id: None,
        to_addr: format!("bot:{}/{}", hub.engine.local_host_name(), rec.slug),
        to_chat_id: None,
        run_id: None,
        dispatch_id: None,
        item_id: None,
        msg_type: "group_mention".into(),
        subject: format!("Group {group_name} mention"),
        body: body.clone(),
        payload_json: Some(params.to_string()),
        reply_to_id: None,
        thread_key: Some(thread_key.clone()),
        wake_state: Some("pending".into()),
        wake_mode: Some(wake_mode.as_str().into()),
        urgency: tern_bot_proto::MailUrgency::Normal,
    })?;
    let _ = write_mail_file(&hub.engine.paths.bot_home(&rec.slug), &mail);
    hub.notify_mail_change();

    let host = hub.engine.local_host_name();
    let receipt = hub.deliver_bot_wake(WakeRequest {
        host,
        bot_slug: rec.slug,
        target_chat_id: None,
        thread_key: Some(thread_key),
        title: Some(format!("Group: {group_name}")),
        mail_id: Some(mail.id.clone()),
        mail_summary: Some(mail.clone()),
        msg_type: "group_mention".into(),
        body,
        policy: WakePolicy::AutoOpen,
        wake_mode,
        urgency: tern_bot_proto::MailUrgency::Normal,
        ack_on_push: true,
        hop_count: next_depth as u32,
        timeout: Duration::from_secs(5),
    });
    if let Some(cid) = receipt.chat_id.as_deref() {
        let _ = hub.engine.db.set_group_member_chat_id(
            group_id,
            &rec.host_name,
            bot_slug,
            cid,
        );
    }

    Ok(json!({ "ok": true, "mail_id": mail.id, "mail": mail, "delivery": receipt }))
}
