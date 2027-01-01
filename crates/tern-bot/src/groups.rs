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
        if !matches!(c[j - 1], ' ' | '\t' | '-' | '*' | '+' | '.' | ')' | '0'..='9') {
            return false;
        }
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
        while j < c.len() {
            let ch = c[j];
            if ch.is_whitespace() || matches!(ch, '<' | '>' | ')') || is_web_address_stop(ch) {
                break;
            }
            if ch == '(' {
                let mut k = j + 1;
                while k < c.len()
                    && !c[k].is_whitespace()
                    && !matches!(c[k], '<' | '>' | '(' | ')')
                    && !is_web_address_stop(c[k])
                {
                    k += 1;
                }
                if k < c.len() && c[k] == ')' {
                    j = k + 1;
                    continue;
                }
                if k < c.len() && is_web_address_stop(c[k]) {
                    j = k;
                }
                break;
            }
            j += 1;
        }
        spans.push((i, j));
        i = j.max(i + 1);
    }
    spans
}

fn link_tail_spans(c: &[char]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if matches!(c[i], '/' | '?' | '#' | '&') {
            let mut j = i + 1;
            while j < c.len() && !c[j].is_whitespace() {
                j += 1;
            }
            spans.push((i, j));
            i = j;
        } else {
            i += 1;
        }
    }
    spans
}

fn in_spans(spans: &[(usize, usize)], idx: usize) -> bool {
    spans.iter().any(|&(start, end)| idx >= start && idx < end)
}

fn escaped_string_end(c: &[char], i: usize) -> Option<usize> {
    if c.get(i) != Some(&'"') || (i > 0 && c[i - 1] == '\\') {
        return None;
    }
    let mut j = i + 1;
    let mut escaped_quotes = 0usize;
    while j < c.len() {
        match c[j] {
            '\n' => return None,
            '\\' => {
                let next = *c.get(j + 1)?;
                if next == '\n' {
                    return None;
                }
                if next == '"' {
                    escaped_quotes += 1;
                }
                j += 2;
            }
            '"' => {
                if escaped_quotes > 0 && escaped_quotes % 2 == 0 {
                    return Some(j + 1);
                }
                return None;
            }
            _ => j += 1,
        }
    }
    None
}

fn plain_double_quote_end(c: &[char], i: usize) -> Option<usize> {
    if c.get(i) != Some(&'"') {
        return None;
    }
    let mut j = i + 1;
    while j < c.len() && c[j] != '\n' && c[j] != '\r' {
        if c[j] == '"' {
            return Some(j + 1);
        }
        j += 1;
    }
    None
}

fn curly_double_quote_end(c: &[char], i: usize) -> Option<usize> {
    if c.get(i) != Some(&'\u{201c}') {
        return None;
    }
    let mut j = i + 1;
    while j < c.len() {
        if c[j] == '\u{201d}' {
            return Some(j + 1);
        }
        j += 1;
    }
    None
}

fn is_word_letter(ch: char) -> bool {
    ch.is_alphabetic() && !is_cjk_char(ch)
}

fn is_word_letter_or_num(ch: char) -> bool {
    is_word_letter(ch) || ch.is_numeric() || ch == '_'
}

fn single_quoted_end(c: &[char], i: usize) -> Option<usize> {
    if c.get(i) != Some(&'\'') {
        return None;
    }
    if i > 0 && is_word_letter_or_num(c[i - 1]) {
        return None;
    }
    if i > 0
        && !c[i - 1].is_whitespace()
        && !matches!(c[i - 1], '(' | '[' | '{')
        && c.get(i + 1) == Some(&'s')
        && c.get(i + 2).is_none_or(|&ch| !is_word_letter(ch))
    {
        return None;
    }
    let mut j = i + 1;
    while j < c.len() && c[j] != '\n' && c[j] != '\r' {
        if c[j] == '\'' {
            let prev = c[j - 1];
            let internal = j > i + 1
                && is_word_letter(prev)
                && c.get(j + 1).is_some_and(|&ch| is_word_letter(ch));
            if internal {
                j += 1;
                continue;
            }
            let next_ok = c.get(j + 1).is_none_or(|&ch| !is_word_letter_or_num(ch));
            if !prev.is_whitespace() && !matches!(prev, '(' | '[' | '{') && next_ok {
                return Some(j + 1);
            }
            return None;
        }
        j += 1;
    }
    None
}

fn curly_single_quoted_end(c: &[char], i: usize) -> Option<usize> {
    if c.get(i) != Some(&'\u{2018}') {
        return None;
    }
    let mut j = i + 1;
    while j < c.len() && c[j] != '\n' && c[j] != '\r' {
        match c[j] {
            '\u{2018}' => return None,
            '\u{2019}' => {
                let prev = c[j - 1];
                let next = c.get(j + 1).copied();
                let both_word = is_word_letter(prev) && next.is_some_and(is_word_letter);
                if both_word {
                    j += 1;
                    continue;
                }
                return Some(j + 1);
            }
            _ => j += 1,
        }
    }
    None
}

fn paired_quoted_end(c: &[char], i: usize) -> Option<usize> {
    match *c.get(i)? {
        '\u{300c}' => {
            let mut j = i + 1;
            while j < c.len() {
                match c[j] {
                    '\u{300c}' => return None,
                    '\u{300d}' => return Some(j + 1),
                    _ => j += 1,
                }
            }
            None
        }
        '\u{300e}' => {
            let mut j = i + 1;
            while j < c.len() {
                match c[j] {
                    '\u{300e}' => return None,
                    '\u{300f}' => return Some(j + 1),
                    _ => j += 1,
                }
            }
            None
        }
        '\u{00ab}' => {
            if i > 0 && !c[i - 1].is_whitespace() && !matches!(c[i - 1], '(' | '[' | '{') {
                return None;
            }
            let mut j = i + 1;
            while j < c.len() && c[j] != '\n' && c[j] != '\r' {
                match c[j] {
                    '\u{00ab}' => return None,
                    '\u{00bb}' => return Some(j + 1),
                    _ => j += 1,
                }
            }
            None
        }
        '\u{201e}' => {
            let mut j = i + 1;
            while j < c.len() && c[j] != '\n' && c[j] != '\r' {
                match c[j] {
                    '\u{201c}' | '\u{201d}' => return Some(j + 1),
                    '\u{201e}' => return None,
                    _ => j += 1,
                }
            }
            None
        }
        _ => None,
    }
}

fn contains_triple_backtick(c: &[char]) -> bool {
    c.windows(3).any(|w| w[0] == '`' && w[1] == '`' && w[2] == '`')
}

fn closing_fence_line(block: &[char]) -> Option<(usize, char, usize)> {
    let mut i = 0;
    while i < block.len() {
        if i > 0 && matches!(block[i - 1], '\n' | '\r') {
            let ls = i;
            let mut p = ls;
            let mut spaces = 0usize;
            while p < block.len() && block[p] == ' ' && spaces < 3 {
                p += 1;
                spaces += 1;
            }
            if let Some(marker) = block.get(p).copied().filter(|&ch| ch == '`' || ch == '~') {
                let mut q = p;
                while q < block.len() && block[q] == marker {
                    q += 1;
                }
                let run = q - p;
                if run >= 3 {
                    let mut r = q;
                    while r < block.len() && block[r] == ' ' {
                        r += 1;
                    }
                    let tail = &block[r..];
                    if tail.len() <= 2 && tail.iter().all(|&ch| matches!(ch, '\n' | '\r')) {
                        return Some((ls, marker, run));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn has_nested_opener(block: &[char]) -> bool {
    let mut i = 1;
    while i < block.len() {
        if matches!(block[i - 1], '\n' | '\r') {
            let mut p = i;
            let mut spaces = 0usize;
            while p < block.len() && block[p] == ' ' && spaces < 3 {
                p += 1;
                spaces += 1;
            }
            let mut q = p;
            while q < block.len() && block[q] == '`' {
                q += 1;
            }
            if q - p >= 3
                && let Some(&ch) = block.get(q)
                && ch != '`'
                && !ch.is_whitespace()
            {
                let mut r = q + 1;
                while r < block.len() && block[r] != '\n' && block[r] != '\r' && block[r] != '`' {
                    r += 1;
                }
                if r < block.len() && matches!(block[r], '\n' | '\r') {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn prefix_has_ticks_in_code(prefix: &[char], opener_len: usize) -> bool {
    let mut j = 0;
    while j < prefix.len() {
        if prefix[j] == '`' && (j == 0 || prefix[j - 1] != '`') {
            let mut run = 0usize;
            while j + run < prefix.len() && prefix[j + run] == '`' {
                run += 1;
            }
            if run >= 3 && run >= opener_len {
                let mut k = j;
                while k > 0 && matches!(prefix[k - 1], ' ' | '\t') {
                    k -= 1;
                }
                let preceded = k > 0 && !prefix[k - 1].is_whitespace();
                if preceded {
                    let e = j + run;
                    let mut m = e;
                    while m < prefix.len() && matches!(prefix[m], ' ' | '\t') {
                        m += 1;
                    }
                    let line_end = if m < prefix.len() && matches!(prefix[m], '\r' | '\n') {
                        let p = if prefix[m] == '\r' && prefix.get(m + 1) == Some(&'\n') {
                            m + 2
                        } else {
                            m + 1
                        };
                        p == prefix.len()
                            || (prefix.len() - p <= 1
                                && prefix[p..].iter().all(|&ch| matches!(ch, '\r' | '\n')))
                    } else {
                        false
                    };
                    let after_ok = if e >= prefix.len() {
                        true
                    } else {
                        let ch = prefix[e];
                        !ch.is_whitespace()
                            && !matches!(
                                ch,
                                '@' | ','
                                    | '.'
                                    | ':'
                                    | ';'
                                    | '!'
                                    | '?'
                                    | '\u{FF0C}'
                                    | '\u{3002}'
                                    | '\u{FF1A}'
                                    | '\u{FF1B}'
                                    | '\u{FF01}'
                                    | '\u{FF1F}'
                                    | '`'
                            )
                    };
                    if line_end || after_ok {
                        return true;
                    }
                }
            }
            j += run;
        } else {
            j += 1;
        }
    }
    false
}

fn whole_fences(c: &[char]) -> Vec<(usize, usize)> {
    let fences = fence_ranges(c);
    let mut from = 0usize;
    let mut ticks_in_code = false;
    for &(start, end) in &fences {
        let block = &c[start..end];
        let mut p = 0;
        while p < block.len() && block[p].is_whitespace() {
            p += 1;
        }
        let Some(&marker) = block.get(p) else { return Vec::new(); };
        if !matches!(marker, '`' | '~') {
            return Vec::new();
        }
        let mut q = p;
        while q < block.len() && block[q] == marker {
            q += 1;
        }
        let opener_len = q - p;
        let Some((close_index, close_marker, close_len)) = closing_fence_line(block) else {
            return Vec::new();
        };
        if close_marker != marker || close_len < opener_len {
            return Vec::new();
        }
        if contains_triple_backtick(&c[from..start]) {
            return Vec::new();
        }
        if marker == '`' {
            if has_nested_opener(block) {
                return Vec::new();
            }
            if prefix_has_ticks_in_code(&block[..close_index], opener_len) {
                ticks_in_code = true;
            }
        }
        from = end;
    }
    if ticks_in_code && !contains_triple_backtick(&c[from..]) {
        fences
    } else {
        Vec::new()
    }
}

fn long_fence_opener_ticks(c: &[char], i: usize) -> Option<usize> {
    if c.get(i) != Some(&'`') || !at_line_or_list_start(c, i) {
        return None;
    }
    let mut ticks = 0;
    while ticks <= 20 && i + ticks < c.len() && c[i + ticks] == '`' {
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
    Some(ticks)
}

enum SpanMask {
    Blank,
    AtOnly,
}

fn backtick_span_end(
    c: &[char],
    i: usize,
    whole: &mut Option<Vec<(usize, usize)>>,
) -> Option<usize> {
    if long_fence_opener_ticks(c, i).is_some() {
        let fences = whole.get_or_insert_with(|| whole_fences(c));
        if let Some(&(start, end)) = fences
            .iter()
            .find(|&&(start, end)| end > i && i >= start && i - start <= 3)
        {
            let _ = start;
            let mut end = end;
            while end > i && matches!(c[end - 1], '\n' | '\r') {
                end -= 1;
            }
            return Some(end);
        }
        if let Some(end) = backtick_long_fence_end(c, i) {
            return Some(end);
        }
    }
    triple_backtick_fence_end(c, i)
        .or_else(|| double_backtick_span_end(c, i))
        .or_else(|| single_backtick_end(c, i))
}

/// End (exclusive) of the code, quoted prose or rooted `@path` span starting at `i`.
fn unaddressed_span(
    c: &[char],
    i: usize,
    whole: &mut Option<Vec<(usize, usize)>>,
) -> Option<(usize, SpanMask)> {
    match c[i] {
        '@' => {
            let rooted = match (c.get(i + 1), c.get(i + 2), c.get(i + 3)) {
                (Some('\\' | '/' | '~'), ..) => true,
                (Some(d), Some(':'), Some('\\' | '/')) => d.is_ascii_alphabetic(),
                _ => false,
            };
            if rooted {
                let end = c[i..]
                    .iter()
                    .position(|ch| ch.is_whitespace())
                    .map(|p| i + p)
                    .unwrap_or(c.len());
                return Some((end, SpanMask::Blank));
            }
            None
        }
        '"' => {
            if let Some(end) = escaped_string_end(c, i) {
                return Some((end, SpanMask::Blank));
            }
            plain_double_quote_end(c, i).map(|end| (end, SpanMask::Blank))
        }
        '\'' => single_quoted_end(c, i).map(|end| (end, SpanMask::AtOnly)),
        '\u{2018}' => curly_single_quoted_end(c, i).map(|end| (end, SpanMask::AtOnly)),
        '\u{300c}' | '\u{300e}' | '\u{00ab}' | '\u{201e}' => {
            paired_quoted_end(c, i).map(|end| (end, SpanMask::AtOnly))
        }
        '`' => backtick_span_end(c, i, whole).map(|end| (end, SpanMask::Blank)),
        '~' => tilde_fence_end(c, i).map(|end| (end, SpanMask::Blank)),
        ' ' | '\t' | '>' if i == 0 || c[i - 1] == '\n' || c[i - 1] == '\r' => {
            let gt = c[i..]
                .iter()
                .position(|&x| x != ' ' && x != '\t')
                .map(|p| i + p)
                .filter(|&j| c.get(j) == Some(&'>'))?;
            let end = c[gt..]
                .iter()
                .position(|&x| x == '\n' || x == '\r')
                .map(|p| gt + p)
                .unwrap_or(c.len());
            Some((end, SpanMask::Blank))
        }
        '\u{201c}' => curly_double_quote_end(c, i).map(|end| (end, SpanMask::Blank)),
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

fn is_list_item_quote_line(line: &[char]) -> bool {
    let mut i = 0;
    while i < line.len() && matches!(line[i], ' ' | '\t') {
        i += 1;
    }
    let mut markers = 0usize;
    loop {
        if i >= line.len() {
            return false;
        }
        if matches!(line[i], '-' | '*' | '+') {
            i += 1;
        } else if line[i].is_ascii_digit() {
            let start = i;
            while i < line.len() && line[i].is_ascii_digit() {
                i += 1;
            }
            let digits = i - start;
            if digits == 0 || digits > 9 || i >= line.len() || !matches!(line[i], '.' | ')') {
                return false;
            }
            i += 1;
        } else {
            break;
        }
        let ws_start = i;
        while i < line.len() && matches!(line[i], ' ' | '\t') {
            i += 1;
        }
        if i == ws_start {
            return false;
        }
        markers += 1;
    }
    markers > 0 && i < line.len() && line[i] == '>'
}

fn blank_list_item_quote_at(c: &mut [char]) {
    if !c.contains(&'>') {
        return;
    }
    let mut start = 0;
    while start < c.len() {
        let (end, next) = line_bounds(c, start);
        if is_list_item_quote_line(&c[start..end]) {
            for ch in &mut c[start..end] {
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
}

fn find_bracket_close(c: &[char], open: usize, limit: usize) -> Option<usize> {
    if c.get(open) != Some(&'[') {
        return None;
    }
    let mut depth = 0usize;
    let mut j = open;
    while j < limit && j < c.len() {
        match c[j] {
            '\\' => {
                j += 2;
                continue;
            }
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn find_paren_close(c: &[char], open: usize) -> Option<usize> {
    if c.get(open) != Some(&'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut j = open;
    while j < c.len() {
        match c[j] {
            '\\' => {
                j += 2;
                continue;
            }
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(j);
                }
            }
            '\n' => {
                let mut k = j + 1;
                while k < c.len() && matches!(c[k], ' ' | '\t') {
                    k += 1;
                }
                if k < c.len() && matches!(c[k], '\n' | '\r') {
                    return None;
                }
            }
            '\r' => {
                let mut k = j + 1;
                if c.get(k) == Some(&'\n') {
                    k += 1;
                }
                while k < c.len() && matches!(c[k], ' ' | '\t') {
                    k += 1;
                }
                if k < c.len() && matches!(c[k], '\n' | '\r') {
                    return None;
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn blank_at_only(c: &mut [char], start: usize, end: usize) {
    let end = end.min(c.len());
    if start >= end {
        return;
    }
    for ch in &mut c[start..end] {
        if *ch == '@' {
            *ch = ' ';
        }
    }
}

/// Hides `@` in link targets, images and reference definitions while keeping link text addressable.
fn mask_link_targets(c: &mut [char]) {
    let mut start = 0;
    while start < c.len() {
        let (end, next) = line_bounds(c, start);
        let mut p = start;
        while p < end && p < start + 3 && c[p] == ' ' {
            p += 1;
        }
        if p < end
            && c[p] == '['
            && let Some(close) = find_bracket_close(c, p, end)
            && close + 1 < end
            && c[close + 1] == ':'
        {
            blank_at_only(c, start, end);
        }
        if next >= c.len() {
            break;
        }
        start = next;
    }

    let last_bracket = c.iter().rposition(|&ch| ch == ']');
    let mut i = 0;
    while i < c.len() {
        if c[i] == '!' && c.get(i + 1) == Some(&'[') {
            if last_bracket.is_none_or(|lc| lc <= i + 1) {
                break;
            }
            if let Some(close) = find_bracket_close(c, i + 1, c.len()) {
                let after = close + 1;
                if c.get(after) == Some(&'(')
                    && let Some(end) = find_paren_close(c, after)
                {
                    blank_at_only(c, i, end + 1);
                    i = end + 1;
                    continue;
                }
                if c.get(after) == Some(&'[')
                    && let Some(ref_close) = find_bracket_close(c, after, c.len())
                {
                    blank_at_only(c, i, ref_close + 1);
                    i = ref_close + 1;
                    continue;
                }
                blank_at_only(c, i, close + 1);
                i = close + 1;
                continue;
            }
            i += 1;
            continue;
        }
        if c[i] == '[' {
            if last_bracket.is_none_or(|lc| lc <= i) {
                break;
            }
            if let Some(close) = find_bracket_close(c, i, c.len()) {
                let after = close + 1;
                if c.get(after) == Some(&'(')
                    && let Some(end) = find_paren_close(c, after)
                {
                    blank_at_only(c, close, end + 1);
                    i = end + 1;
                    continue;
                }
                if c.get(after) == Some(&'[')
                    && let Some(ref_close) = find_bracket_close(c, after, c.len())
                {
                    blank_at_only(c, after, ref_close + 1);
                    i = ref_close + 1;
                    continue;
                }
                i = close + 1;
                continue;
            }
        }
        i += 1;
    }
}

/// Blanks what is data, never an address: fenced and inline code, block quotes, quoted prose and
/// file `@path` references. Quoted file references go first so a stray quote before one never
/// pairs with its opening quote; the rest share one left-to-right pass so the span that opens
/// first owns its closing quote or backtick.
pub fn mask_unaddressed(text: &str) -> String {
    let mut c: Vec<char> = text.chars().collect();
    blank_spans(&mut c, quoted_file_ref_end);
    blank_list_item_quote_at(&mut c);
    let source = c;
    let mut out = source.clone();
    let mut whole: Option<Vec<(usize, usize)>> = None;
    let last_curly_close = source.iter().rposition(|&ch| ch == '\u{201d}');
    let mut i = 0;
    while i < source.len() {
        if source[i] == '\u{201c}' && last_curly_close.is_none_or(|lc| i > lc) {
            i += 1;
            continue;
        }
        if let Some((end, mask)) = unaddressed_span(&source, i, &mut whole) {
            let end = end.max(i + 1).min(source.len());
            match mask {
                SpanMask::Blank => out[i..end].fill(' '),
                SpanMask::AtOnly => {
                    for ch in &mut out[i..end] {
                        if *ch == '@' {
                            *ch = ' ';
                        }
                    }
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    mask_link_targets(&mut out);
    out.into_iter().collect()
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

fn skip_dots(chars: &[char]) -> usize {
    chars.iter().take_while(|&&c| c == '.' || c == '\u{2026}').count()
}

fn is_name_stop_char(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | ':' | ';' | '!' | '?' | ')' | '\u{2013}' | '\u{2014}')
}

fn name_tail_ok(after: &[char]) -> bool {
    let mut k = skip_dots(after);
    if k >= after.len() {
        return true;
    }
    if is_name_stop_char(after[k]) {
        return true;
    }
    if matches!(after[k], '*' | '_') {
        while k < after.len() && matches!(after[k], '*' | '_') {
            k += 1;
        }
        k += skip_dots(&after[k..]);
        if k >= after.len() || is_name_stop_char(after[k]) || is_glued_end(&after[k..]) {
            return true;
        }
    }
    false
}

fn leading_name_tail_ok(after: &[char]) -> bool {
    if after.len() >= 2
        && matches!(after[0], '\'' | '\u{2019}')
        && matches!(after[1], 's' | 'S')
    {
        name_tail_ok(&after[2..])
    } else {
        name_tail_ok(after)
    }
}

fn bracket_end_ok(after: &[char]) -> bool {
    after.first() == Some(&']') && after.get(1) != Some(&':')
}

fn everyone_end_ok(after: &[char]) -> bool {
    let k = skip_dots(after);
    if k >= after.len() {
        return true;
    }
    let ch = after[k];
    ch.is_whitespace() || matches!(ch, ',' | ':' | ';' | '!' | '?' | ')')
}

fn not_code_before(c: &[char], pos: usize) -> bool {
    if pos == 0 {
        return true;
    }
    let prev = c[pos - 1];
    if is_cjk_char(prev) {
        return true;
    }
    !(prev.is_alphanumeric() || matches!(prev, '/' | ')' | ']'))
}

fn is_leading_gap_char(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            ',' | ':'
                | '!'
                | '?'
                | '\u{FF0C}'
                | '\u{3001}'
                | '\u{FF1A}'
                | '\u{FF01}'
                | '\u{FF1F}'
        )
}

fn starred_broadcast_ok(c: &[char], i: usize, after_word: &[char]) -> bool {
    let mut k = i;
    while k > 0 && c[k - 1] == '*' {
        k -= 1;
    }
    let stars_before = i - k;
    if stars_before == 0 || !not_code_before(c, k) {
        return false;
    }
    let mut stars_after = 0usize;
    while stars_after < after_word.len() && after_word[stars_after] == '*' {
        stars_after += 1;
    }
    if stars_after != stars_before {
        return false;
    }
    let tail = &after_word[stars_after..];
    everyone_end_ok(tail) || is_glued_end(tail)
}

fn broadcast_ok(c: &[char], i: usize, after_word: &[char], word_len: usize, longest_spelled: usize) -> bool {
    everyone_end_ok(after_word)
        || starred_broadcast_ok(c, i, after_word)
        || (word_len >= longest_spelled && is_glued_end(after_word))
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
    let link_tails = link_tail_spans(&masked);
    let mut matched = Vec::new();
    let mut seen = HashSet::new();
    let mut previous_end: Option<usize> = None;
    let mut leading_end: Option<usize> = Some(0);

    for i in 0..masked.len() {
        if masked[i] != '@' {
            continue;
        }
        if i > 0 && is_mention_word_char(masked[i - 1]) && !is_cjk_char(masked[i - 1]) {
            continue;
        }
        let prev_end_isize = previous_end.map(|end| end as isize).unwrap_or(-1);
        if (i as isize) < prev_end_isize {
            continue;
        }
        if i > 0 {
            let sep = masked[i - 1];
            let sep_idx = i - 1;
            let in_link = (matches!(sep, '/' | '=' | '#') && in_spans(&link_tails, sep_idx))
                || ((is_cjk_char(sep) || matches!(sep, '?' | '&' | '+' | ','))
                    && in_spans(&web_spans, sep_idx));
            if in_link && (sep_idx as isize) > prev_end_isize {
                continue;
            }
        }
        let leading = leading_end.is_some_and(|le| {
            le <= i && masked[le..i].iter().all(|&ch| is_leading_gap_char(ch))
        });
        let rest = &masked[i + 1..];
        let bracketed = i > 0 && masked[i - 1] == '[' && not_code_before(&masked, i - 1);
        let mut longest_spelled = 0usize;
        let mut strong_len: Option<usize> = None;
        let mut strong: Vec<usize> = Vec::new();
        let mut glued_len: Option<usize> = None;
        let mut glued: Vec<usize> = Vec::new();

        for (idx, m) in members.iter().enumerate() {
            let full = format!("{}/{}", m.host_name, m.bot_slug);
            if full.eq_ignore_ascii_case(author_ref) {
                continue;
            }
            let mut keys = vec![m.bot_slug.clone(), full, m.bot_name.replace(' ', "-")];
            if !m.bot_name.is_empty() && !keys.contains(&m.bot_name) {
                keys.push(m.bot_name.clone());
            }
            for key in keys {
                if key.is_empty() || !matches_at(rest, &key) {
                    continue;
                }
                let len = key.chars().count();
                longest_spelled = longest_spelled.max(len);
                let after = &rest[len..];
                let ended = (if leading {
                    leading_name_tail_ok(after)
                } else {
                    name_tail_ok(after)
                }) || (bracketed && bracket_end_ok(after));
                if ended {
                    match strong_len {
                        Some(l) if len < l => {}
                        Some(l) if len == l => {
                            if !strong.contains(&idx) {
                                strong.push(idx);
                            }
                        }
                        _ => {
                            strong_len = Some(len);
                            strong.clear();
                            strong.push(idx);
                        }
                    }
                } else if len >= longest_spelled && is_glued_end(after) {
                    match glued_len {
                        Some(l) if len < l => {}
                        Some(l) if len == l => {
                            if !glued.contains(&idx) {
                                glued.push(idx);
                            }
                        }
                        _ => {
                            glued_len = Some(len);
                            glued.clear();
                            glued.push(idx);
                        }
                    }
                }
            }
        }

        let (chosen_len, chosen) = if glued_len.is_some() && glued_len == Some(longest_spelled) {
            (glued_len.unwrap_or(0), glued)
        } else {
            (strong_len.unwrap_or(0), strong)
        };

        if author_kind == "owner" {
            let mut broadcast_len: Option<usize> = None;
            for word in ["everyone", "all"] {
                if !matches_at(rest, word) {
                    continue;
                }
                let word_len = word.chars().count();
                let after_word = &rest[word_len..];
                if broadcast_ok(&masked, i, after_word, word_len, longest_spelled) {
                    broadcast_len = Some(word_len);
                    break;
                }
            }
            if let Some(word_len) = broadcast_len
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

        let mention_end = if chosen.is_empty() {
            i + 1
                + masked[i + 1..]
                    .iter()
                    .take_while(|&&c| !c.is_whitespace() && c != '@')
                    .count()
        } else {
            i + 1 + chosen_len
        };
        previous_end = Some(mention_end);
        leading_end = if leading { Some(mention_end) } else { None };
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
