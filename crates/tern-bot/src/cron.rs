use chrono::{Datelike, Duration, Local, TimeZone, Timelike};

#[derive(Clone, Debug)]
struct FieldMatcher {
    allowed: Vec<bool>,
    min: u32,
}

impl FieldMatcher {
    fn parse(spec: &str, min: u32, max: u32, map_seven_to_zero: bool) -> Result<Self, String> {
        let len = (max - min + 1) as usize;
        let mut allowed = vec![false; len];
        for part in spec.trim().split(',') {
            let p = part.trim();
            if p.is_empty() {
                return Err(format!("invalid cron field '{spec}'"));
            }
            let (range_part, step) = if let Some((r, s)) = p.split_once('/') {
                let st: u32 = s
                    .trim()
                    .parse()
                    .map_err(|_| format!("invalid cron step '{s}'"))?;
                if st == 0 {
                    return Err("cron step cannot be 0".into());
                }
                (r.trim(), st)
            } else {
                (p, 1)
            };

            let (start, end) = if range_part == "*" {
                (min, max)
            } else if let Some((a, b)) = range_part.split_once('-') {
                let sa = parse_num(a.trim(), min, max, map_seven_to_zero)?;
                let sb = parse_num(b.trim(), min, max, map_seven_to_zero)?;
                if sa > sb {
                    return Err(format!("invalid cron range '{range_part}'"));
                }
                (sa, sb)
            } else {
                let single = parse_num(range_part, min, max, map_seven_to_zero)?;
                if p.contains('/') {
                    (single, max)
                } else {
                    (single, single)
                }
            };

            let mut v = start;
            while v <= end {
                let norm = if map_seven_to_zero && v == 7 { 0 } else { v };
                allowed[(norm - min) as usize] = true;
                match v.checked_add(step) {
                    Some(n) => v = n,
                    None => break,
                }
            }
        }
        if !allowed.iter().any(|b| *b) {
            return Err(format!("empty cron field '{spec}'"));
        }
        Ok(Self { allowed, min })
    }

    fn matches(&self, val: u32) -> bool {
        val.checked_sub(self.min)
            .and_then(|idx| self.allowed.get(idx as usize))
            .copied()
            .unwrap_or(false)
    }
}

fn parse_num(s: &str, min: u32, max: u32, map_seven_to_zero: bool) -> Result<u32, String> {
    let mut n: u32 = s
        .parse()
        .map_err(|_| format!("invalid cron number '{s}'"))?;
    if map_seven_to_zero && n == 7 {
        n = 0;
    }
    if n < min || n > max {
        return Err(format!("cron value {n} out of range [{min}..={max}]"));
    }
    Ok(n)
}

#[derive(Clone, Debug)]
pub struct CronSchedule {
    minute: FieldMatcher,
    hour: FieldMatcher,
    dom: FieldMatcher,
    month: FieldMatcher,
    dow: FieldMatcher,
}

impl CronSchedule {
    pub fn parse(expr: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(format!(
                "invalid_cron: expected 5 fields (min hour dom month dow), got '{}'",
                expr.trim()
            ));
        }
        Ok(Self {
            minute: FieldMatcher::parse(fields[0], 0, 59, false)?,
            hour: FieldMatcher::parse(fields[1], 0, 23, false)?,
            dom: FieldMatcher::parse(fields[2], 1, 31, false)?,
            month: FieldMatcher::parse(fields[3], 1, 12, false)?,
            dow: FieldMatcher::parse(fields[4], 0, 7, true)?,
        })
    }

    pub fn next_after_ms(&self, after_ms: i64) -> Result<i64, String> {
        let base_secs = after_ms.div_euclid(1000);
        let base_local = Local
            .timestamp_opt(base_secs, 0)
            .single()
            .ok_or_else(|| "invalid timestamp for cron".to_string())?;
        // Round up to the next whole minute strictly after `after_ms`.
        let mut cursor = base_local
            .with_second(0)
            .and_then(|d| d.with_nanosecond(0))
            .unwrap_or(base_local)
            + Duration::minutes(1);

        let limit = cursor + Duration::days(366);
        while cursor <= limit {
            if !self.month.matches(cursor.month()) {
                cursor += Duration::days(1);
                cursor = cursor
                    .with_hour(0)
                    .and_then(|d| d.with_minute(0))
                    .unwrap_or(cursor);
                continue;
            }
            let dow = cursor.weekday().num_days_from_sunday();
            if !self.dom.matches(cursor.day()) || !self.dow.matches(dow) {
                cursor += Duration::days(1);
                cursor = cursor
                    .with_hour(0)
                    .and_then(|d| d.with_minute(0))
                    .unwrap_or(cursor);
                continue;
            }
            if !self.hour.matches(cursor.hour()) {
                cursor += Duration::hours(1);
                cursor = cursor.with_minute(0).unwrap_or(cursor);
                continue;
            }
            if !self.minute.matches(cursor.minute()) {
                cursor += Duration::minutes(1);
                continue;
            }
            return Ok(cursor.timestamp_millis());
        }
        Err("cron_no_match_within_year: cron expression did not match within 366 days".into())
    }
}

pub fn next_cron_run_ms(expr: &str, after_ms: i64) -> Result<i64, String> {
    let sched = CronSchedule::parse(expr)?;
    sched.next_after_ms(after_ms)
}

pub fn parse_duration_ms(spec: &str) -> Result<i64, String> {
    let s = spec.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err("empty duration specification".into());
    }
    let (num_str, mult_ms): (&str, i64) = if let Some(n) = s.strip_suffix("ms") {
        (n, 1)
    } else if let Some(n) = s.strip_suffix('s') {
        (n, 1_000)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 60_000)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3_600_000)
    } else if let Some(n) = s.strip_suffix('d') {
        (n, 86_400_000)
    } else if let Some(n) = s.strip_suffix('w') {
        (n, 604_800_000)
    } else {
        (s.as_str(), 1_000)
    };
    let val: i64 = num_str
        .trim()
        .parse()
        .map_err(|_| format!("invalid_duration: '{spec}'"))?;
    if val <= 0 {
        return Err(format!("invalid_duration: '{spec}' must be positive"));
    }
    Ok(val.saturating_mul(mult_ms))
}
