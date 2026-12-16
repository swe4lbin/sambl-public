//! Claude usage limits a pane hit (docs/investigations/2026-12-usage-display.md,
//! sections 3 and 6): what the `StopFailure` hook's `sambl agent waiting
//! --event limit` reports, and the wordings a cloud start's error line may
//! carry.
//!
//! The exact window and reset come from the transcript: Claude Code writes
//! a synthetic `isApiErrorMessage` assistant line with `quotaLimits`
//! (`rateLimitType`, `resetsAt` in epoch seconds) for a refused request
//! ([`from_transcript`]). Without one, the limit text is parsed
//! ([`parse_text`]); text it cannot read is still a limit hit, with an
//! unknown window and reset.
//!
//! Wordings of Claude Code 2.1.283 (`en-US` whatever the locale):
//! - `You've hit your <session|weekly|Opus|Sonnet|Fable|usage credit> limit
//!   · resets <time> (<IANA zone>)`, `You're out of usage credits · resets
//!   <time>`, `You've hit your usage limit · contact your admin ...`.
//! - `<time>`: within 24 h `5pm` / `11:30am`; further out `Dec 14, 8am`,
//!   with a year when it differs (`Jan 2, 2027, 8am`).
//! - The older menu: `Claude usage limit reached. Your limit will reset at
//!   5pm.`
//!
//! The zone is Claude Code's local zone, which is this machine's: times are
//! read in the caller's local offset unless the zone is UTC.

/// Claude Code's limit windows (`rateLimitType`) and the names its limit
/// text gives them.
pub const WINDOWS: [(&str, &str); 6] = [
    ("five_hour", "session"),
    ("seven_day", "weekly"),
    ("seven_day_opus", "Opus"),
    ("seven_day_sonnet", "Sonnet"),
    ("seven_day_overage_included", "Fable"),
    ("overage", "usage credit"),
];

const DAY_MS: i64 = 86_400_000;
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const UTC_ZONES: [&str; 9] = [
    "utc",
    "etc/utc",
    "gmt",
    "etc/gmt",
    "universal",
    "etc/universal",
    "zulu",
    "etc/zulu",
    "z",
];

/// A limit hit: its window (`rateLimitType`, empty when unknown) and when
/// it resets (epoch ms, `None` when unknown).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LimitHit {
    pub window: String,
    pub resets_at_ms: Option<u64>,
}

/// The name Claude Code gives `window` (`session`, `weekly`, ...); `None`
/// for an unknown one.
pub fn window_name(window: &str) -> Option<&'static str> {
    WINDOWS
        .iter()
        .find(|(key, _)| *key == window)
        .map(|(_, name)| *name)
}

/// Text as Claude Code may print it, with a typographic apostrophe made
/// plain.
fn plain(text: &str) -> String {
    text.replace('\u{2019}', "'")
}

/// Whether `text` reads as a Claude usage limit in any wording above.
pub fn is_limit_text(text: &str) -> bool {
    let lower = plain(text).to_lowercase();
    (lower.contains("hit your") && lower.contains("limit"))
        || lower.contains("out of usage credits")
        || lower.contains("usage limit reached")
        || lower.contains("limit will reset")
}

/// The newest limit hit in a transcript's tail: the `quotaLimits` of the
/// newest main-chain assistant entries that are API errors, when its reset
/// is still ahead of `now_ms`. `None` when a real response is newer (the
/// limit was over by then), or no such entry has a future reset.
pub fn from_transcript(tail: &str, now_ms: u64) -> Option<LimitHit> {
    for entry in tail
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|entry| entry["type"] == "assistant" && entry["isSidechain"] != true)
    {
        if entry["isApiErrorMessage"] != true {
            return None;
        }
        let quota = &entry["quotaLimits"];
        let resets = quota["resetsAt"]
            .as_u64()
            .or_else(|| quota["resetsAt"].as_f64().map(|secs| secs as u64))
            .map(|secs| secs.saturating_mul(1000));
        if let Some(resets) = resets.filter(|resets| *resets > now_ms) {
            return Some(LimitHit {
                window: quota["rateLimitType"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                resets_at_ms: Some(resets),
            });
        }
    }
    None
}

/// The limit hit `text` names. `now_ms` places a time without a date in
/// the next 24 h and a date without a year within a year;
/// `local_offset_minutes` is how far this machine's local time is ahead of
/// UTC. Never fails: unknown parts stay unknown.
pub fn parse_text(text: &str, now_ms: u64, local_offset_minutes: i32) -> LimitHit {
    let text = plain(text);
    let lower = text.to_lowercase();
    let window = if let Some(at) = lower.find("hit your ") {
        let rest = &lower[at + "hit your ".len()..];
        rest.find(" limit")
            .map(|end| rest[..end].trim())
            .and_then(|name| {
                WINDOWS
                    .iter()
                    .find(|(_, known)| known.to_lowercase() == name)
                    .map(|(key, _)| key.to_string())
            })
            .unwrap_or_default()
    } else if lower.contains("out of usage credits") {
        "overage".to_string()
    } else {
        String::new()
    };
    let when = ["resets ", "reset at "]
        .iter()
        .find_map(|key| lower.find(key).map(|at| &lower[at + key.len()..]));
    LimitHit {
        window,
        resets_at_ms: when.and_then(|when| parse_reset(when, now_ms, local_offset_minutes)),
    }
}

/// `5pm`, `11:30am`, `Dec 14, 8am` or `Jan 2, 2027, 8am` (lowercase), then
/// maybe ` (<zone>)`, as epoch ms.
fn parse_reset(when: &str, now_ms: u64, local_offset_minutes: i32) -> Option<u64> {
    let mut words = when.split_whitespace().peekable();
    let mut date = None;
    let first = *words.peek()?;
    if let Some(month) = MONTHS.iter().position(|month| first.starts_with(month)) {
        words.next();
        let day: u32 = words.next()?.trim_end_matches(',').parse().ok()?;
        let mut year = None;
        if let Some(next) = words.peek() {
            let digits = next.trim_end_matches(',');
            if digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit()) {
                year = digits.parse::<i64>().ok();
                words.next();
            }
        }
        date = Some((year, month as i64 + 1, i64::from(day)));
    }
    let time = words.next()?.trim_end_matches(['.', ',']);
    let (clock, pm) = if let Some(clock) = time.strip_suffix("pm") {
        (clock, true)
    } else {
        (time.strip_suffix("am")?, false)
    };
    let (hour, minute) = match clock.split_once(':') {
        Some((hour, minute)) => (hour.parse::<i64>().ok()?, minute.parse::<i64>().ok()?),
        None => (clock.parse::<i64>().ok()?, 0),
    };
    if !(1..=12).contains(&hour) || !(0..60).contains(&minute) {
        return None;
    }
    let hour = hour % 12 + if pm { 12 } else { 0 };
    let zone = words
        .next()
        .filter(|word| word.starts_with('('))
        .map(|word| word.trim_matches(|ch| ch == '(' || ch == ')' || ch == '.'));
    let offset_ms = if zone.is_some_and(|zone| UTC_ZONES.contains(&zone)) {
        0
    } else {
        i64::from(local_offset_minutes) * 60_000
    };
    let local_now = now_ms as i64 + offset_ms;
    let clock_ms = (hour * 60 + minute) * 60_000;
    let local = match date {
        None => {
            let today = local_now.div_euclid(DAY_MS) * DAY_MS + clock_ms;
            if today <= local_now {
                today + DAY_MS
            } else {
                today
            }
        }
        Some((year, month, day)) => {
            if !(1..=31).contains(&day) {
                return None;
            }
            let (this_year, _, _) = civil_from_days(local_now.div_euclid(DAY_MS));
            let at = |year: i64| days_from_civil(year, month, day) * DAY_MS + clock_ms;
            match year {
                Some(year) => at(year),
                // A date more than a day behind is next year's.
                None if at(this_year) < local_now - DAY_MS => at(this_year + 1),
                None => at(this_year),
            }
        }
    };
    u64::try_from(local - offset_ms).ok()
}

/// When `resets_at_ms` is, as Claude Code writes it in local time: `5pm` /
/// `11:30am` within 24 h of `now_ms`, else `Dec 14, 8am` (with the year
/// when it is not this one).
pub fn format_reset(resets_at_ms: u64, now_ms: u64, local_offset_minutes: i32) -> String {
    let offset = i64::from(local_offset_minutes) * 60_000;
    let local = resets_at_ms as i64 + offset;
    let minutes = local.rem_euclid(DAY_MS) / 60_000;
    let (hour, minute) = (minutes / 60, minutes % 60);
    let suffix = if hour < 12 { "am" } else { "pm" };
    let hour = if hour % 12 == 0 { 12 } else { hour % 12 };
    let clock = if minute == 0 {
        format!("{hour}{suffix}")
    } else {
        format!("{hour}:{minute:02}{suffix}")
    };
    if (resets_at_ms as i64 - now_ms as i64).abs() < DAY_MS {
        return clock;
    }
    let (year, month, day) = civil_from_days(local.div_euclid(DAY_MS));
    let (this_year, _, _) = civil_from_days((now_ms as i64 + offset).div_euclid(DAY_MS));
    let mut name = MONTHS[(month - 1) as usize].to_string();
    name[..1].make_ascii_uppercase();
    if year == this_year {
        format!("{name} {day}, {clock}")
    } else {
        format!("{name} {day}, {year}, {clock}")
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day count since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        month,
        day,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-13T08:44:35Z, the fixture's limit-hit timestamp.
    const NOW: u64 = 1_797_151_475_000;
    const HOUR: u64 = 3_600_000;
    /// UTC+1 (a European winter zone).
    const CET: i32 = 60;

    fn utc(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> u64 {
        (days_from_civil(year, month, day) * DAY_MS + (hour * 60 + minute) * 60_000) as u64
    }

    #[test]
    fn the_fixture_now_is_what_it_says() {
        assert_eq!(utc(2026, 12, 13, 8, 44) + 35_000, NOW);
        assert_eq!(civil_from_days(days_from_civil(2028, 2, 29)), (2028, 2, 29));
    }

    /// Each window name of 2.1.283's `You've hit your ... limit`.
    #[test]
    fn every_window_name_is_read() {
        for (key, name) in WINDOWS {
            let text = format!("You've hit your {name} limit · resets 4pm (Etc/UTC)");
            let hit = parse_text(&text, NOW, 0);
            assert_eq!(hit.window, key, "{text}");
            assert_eq!(hit.resets_at_ms, Some(utc(2026, 12, 13, 16, 0)), "{text}");
            assert!(is_limit_text(&text), "{text}");
            assert_eq!(window_name(key), Some(name));
        }
        // A typographic apostrophe and the "progress saved" tail.
        let hit = parse_text(
            "You\u{2019}ve hit your weekly limit · resets 6:10pm (Etc/UTC) · progress saved",
            NOW,
            0,
        );
        assert_eq!(hit.window, "seven_day");
        assert_eq!(hit.resets_at_ms, Some(utc(2026, 12, 13, 18, 10)));
        assert_eq!(
            parse_text("You're out of usage credits · resets 4pm (UTC)", NOW, 0),
            LimitHit {
                window: "overage".into(),
                resets_at_ms: Some(utc(2026, 12, 13, 16, 0)),
            }
        );
    }

    /// A time without a date is the next one within 24 h; one with a date
    /// is that day, a year given or the next one when the date has passed.
    #[test]
    fn reset_times_in_every_format() {
        let at = |text: &str, offset: i32| parse_text(text, NOW, offset).resets_at_ms;
        // 11:30am is still ahead today; 8am has passed, so it is tomorrow.
        assert_eq!(
            at(
                "You've hit your session limit · resets 11:30am (Etc/UTC)",
                0
            ),
            Some(utc(2026, 12, 13, 11, 30))
        );
        assert_eq!(
            at("You've hit your session limit · resets 8am (Etc/UTC)", 0),
            Some(utc(2026, 12, 14, 8, 0))
        );
        assert_eq!(
            at("You've hit your session limit · resets 12am (UTC)", 0),
            Some(utc(2026, 12, 14, 0, 0))
        );
        assert_eq!(
            at("You've hit your session limit · resets 12:15pm (UTC)", 0),
            Some(utc(2026, 12, 13, 12, 15))
        );
        assert_eq!(
            at(
                "You've hit your weekly limit · resets Dec 14, 8am (Etc/UTC)",
                0
            ),
            Some(utc(2026, 12, 14, 8, 0))
        );
        assert_eq!(
            at(
                "You've hit your weekly limit · resets Dec 17, 7am (Etc/UTC)",
                0
            ),
            Some(utc(2026, 12, 17, 7, 0))
        );
        // A date past this year's end, with and without its year.
        assert_eq!(
            at(
                "You've hit your weekly limit · resets Jan 2, 2027, 8am (Etc/UTC)",
                0
            ),
            Some(utc(2027, 1, 2, 8, 0))
        );
        assert_eq!(
            at(
                "You've hit your weekly limit · resets Jan 2, 8am (Etc/UTC)",
                0
            ),
            Some(utc(2027, 1, 2, 8, 0))
        );
        // A named zone is this machine's: read in its offset (UTC+1 here).
        assert_eq!(
            at(
                "You've hit your session limit · resets 4pm (Europe/Stockholm)",
                CET
            ),
            Some(utc(2026, 12, 13, 15, 0))
        );
        assert_eq!(
            at(
                "You've hit your weekly limit · resets Dec 14, 8am (Europe/Stockholm)",
                CET
            ),
            Some(utc(2026, 12, 14, 7, 0))
        );
        // ... and UTC stays UTC whatever the offset.
        assert_eq!(
            at("You've hit your session limit · resets 4pm (Etc/UTC)", CET),
            Some(utc(2026, 12, 13, 16, 0))
        );
        // No zone: local.
        assert_eq!(
            at("You've hit your session limit · resets 4pm", CET),
            Some(utc(2026, 12, 13, 15, 0))
        );
    }

    /// The older menu wording from the dialog fixture.
    #[test]
    fn the_older_menu_wording_is_read() {
        let text = "Claude usage limit reached. Your limit will reset at 5pm.\n\n  1. Stop and wait for limit to reset\n  2. Request more";
        assert!(is_limit_text(text));
        assert_eq!(
            parse_text(text, NOW, 0),
            LimitHit {
                window: String::new(),
                resets_at_ms: Some(utc(2026, 12, 13, 17, 0)),
            }
        );
    }

    /// Text that names no window or time is a hit with both unknown.
    #[test]
    fn unknown_text_is_an_unknown_hit() {
        for text in [
            "",
            "API Error: 429 rate limited",
            "You've hit your usage limit · contact your admin to increase it",
            "You've hit your session limit · resets soon",
            "You've hit your session limit · resets 25pm (Etc/UTC)",
            "You've hit your weekly limit · resets Dec 40, 8am",
            "You've hit your mystery limit · resets",
        ] {
            let hit = parse_text(text, NOW, 0);
            assert_eq!(hit.resets_at_ms, None, "{text}");
            if !text.contains("session") && !text.contains("weekly") {
                assert_eq!(hit.window, "", "{text}");
            }
        }
    }

    #[test]
    fn other_text_is_no_limit() {
        for text in [
            "Done. TL;DR: fixed the limit check in the parser.",
            "API Error: 500 server error",
            "Rate limit handling added",
        ] {
            assert!(!is_limit_text(text), "{text}");
        }
    }

    fn limit_line(resets_secs: u64, window: &str) -> String {
        serde_json::json!({
            "type": "assistant", "isApiErrorMessage": true, "error": "rate_limit", "apiErrorStatus": 429,
            "sessionId": "00000000-0000-4000-8000-000000000001", "timestamp": "2026-12-13T08:44:35.558Z",
            "message": {"id": "00000000-0000-4000-8000-0000000000aa", "model": "<synthetic>",
                "content": [{"type": "text", "text": "You've hit your session limit · resets 4pm (Etc/UTC)"}],
                "usage": {"input_tokens": 0, "output_tokens": 0, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}},
            "quotaLimits": {"status": "rejected", "resetsAt": resets_secs, "unifiedRateLimitFallbackAvailable": false,
                "rateLimitType": window, "overageStatus": "rejected",
                "overageDisabledReason": "org_level_disabled", "isUsingOverage": false}
        })
        .to_string()
    }

    fn response_line() -> String {
        serde_json::json!({
            "type": "assistant", "isSidechain": false, "sessionId": "00000000-0000-4000-8000-000000000001",
            "message": {"id": "msg_000000000000000000000001", "model": "claude-opus-5-5", "content": [],
                "usage": {"input_tokens": 2, "output_tokens": 339}}
        })
        .to_string()
    }

    /// The fixture's limit line gives the window and the exact reset.
    #[test]
    fn quota_limits_of_the_newest_error_line() {
        let resets = (NOW + 7 * HOUR) / 1000;
        let tail = [
            response_line(),
            r#"{"type":"user","message":{"content":"go on"}}"#.to_string(),
            limit_line(resets, "five_hour"),
            r#"{"type":"system","subtype":"turn_duration"}"#.to_string(),
        ]
        .join("\n");
        assert_eq!(
            from_transcript(&tail, NOW),
            Some(LimitHit {
                window: "five_hour".into(),
                resets_at_ms: Some(resets * 1000),
            })
        );
        // Two refusals in a row: the newest.
        let weekly = (NOW + 90 * HOUR) / 1000;
        let tail = format!("{tail}\n{}", limit_line(weekly, "seven_day"));
        assert_eq!(
            from_transcript(&tail, NOW).map(|hit| hit.window),
            Some("seven_day".into())
        );
        // A response after it: that limit was over.
        assert_eq!(
            from_transcript(&format!("{tail}\n{}", response_line()), NOW),
            None
        );
        // A reset already past, or no transcript lines at all.
        assert_eq!(
            from_transcript(&limit_line(NOW / 1000 - 60, "five_hour"), NOW),
            None
        );
        assert_eq!(from_transcript("", NOW), None);
        assert_eq!(from_transcript("not json\n{", NOW), None);
    }

    /// Times read back as Claude Code writes them.
    #[test]
    fn reset_times_format_like_claude_code() {
        assert_eq!(format_reset(utc(2026, 12, 13, 16, 0), NOW, 0), "4pm");
        assert_eq!(format_reset(utc(2026, 12, 13, 11, 30), NOW, 0), "11:30am");
        assert_eq!(format_reset(utc(2026, 12, 14, 0, 5), NOW, 0), "12:05am");
        assert_eq!(format_reset(utc(2026, 12, 13, 15, 0), NOW, CET), "4pm");
        assert_eq!(format_reset(utc(2026, 12, 17, 7, 0), NOW, 0), "Dec 17, 7am");
        assert_eq!(
            format_reset(utc(2027, 1, 2, 8, 0), NOW, 0),
            "Jan 2, 2027, 8am"
        );
        // What it formats parses back to the same time.
        for resets in [utc(2026, 12, 13, 21, 45), utc(2026, 12, 19, 12, 0)] {
            let text = format!(
                "You've hit your session limit · resets {}",
                format_reset(resets, NOW, CET)
            );
            assert_eq!(
                parse_text(&text, NOW, CET).resets_at_ms,
                Some(resets),
                "{text}"
            );
        }
    }
}
