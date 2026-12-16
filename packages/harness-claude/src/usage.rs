//! Claude usage readings Sambl takes without the user's token
//! (docs/investigations/2026-12-usage-display.md, "Recommended route"):
//!
//! - Limit % and reset times from a **statusLine** command
//!   ([`STATUS_LINE_COMMAND`]): Claude Code passes the account's
//!   `rate_limits.five_hour` / `seven_day` on its stdin after each new
//!   response, and the command writes that JSON to
//!   `$SAMBL_USAGE_DIR/$SAMBL_AGENT_ID.json` with bash builtins only, so no
//!   process starts (the MSYS token leak, kn-392908) and it prints nothing.
//!   [`parse_status_line`] reads such a file; a torn one is `None`.
//! - A statusLine the user set in their own settings is never replaced:
//!   [`user_status_line`] finds one and the pane then gets none of ours.
//! - Spend from the local transcripts: [`parse_transcript_line`] takes only
//!   `assistant` and `cost-state` lines, and [`price_of`] prices a model's
//!   tokens at API list prices: an estimate, never a bill (the user pays a
//!   subscription).

use std::path::{Path, PathBuf};

/// Env var naming the folder the statusLine command writes into, set per
/// pane by the daemon next to `SAMBL_AGENT_ID`.
pub const USAGE_DIR_ENV: &str = "SAMBL_USAGE_DIR";

/// The statusLine command: stdin (Claude Code's JSON, no newline at its
/// end, so `read` returns 1 at end of input) to one file per agent. Only
/// bash builtins and a redirection: no child process. Prints nothing, so
/// the pane shows no status line and the screen watch sees no new lines.
pub const STATUS_LINE_COMMAND: &str =
    r#"IFS= read -r -d '' j; printf '%s' "$j" > "$SAMBL_USAGE_DIR/$SAMBL_AGENT_ID.json""#;

/// The `statusLine` settings value for [`STATUS_LINE_COMMAND`].
pub fn status_line_setting() -> serde_json::Value {
    serde_json::json!({ "type": "command", "command": STATUS_LINE_COMMAND })
}

/// The settings file that already defines a `statusLine` for a session in
/// `cwd`, if any: the user's (`<config>/settings.json`), then the
/// project's (`<cwd>/.claude/settings.json`, `settings.local.json`). Of each
/// file only its `statusLine` key is looked at; nothing else is kept. A
/// file that cannot be read or parsed defines none.
pub fn user_status_line(config_dir: Option<&Path>, cwd: &Path) -> Option<PathBuf> {
    let project = cwd.join(".claude");
    config_dir
        .map(|dir| dir.join("settings.json"))
        .into_iter()
        .chain([
            project.join("settings.json"),
            project.join("settings.local.json"),
        ])
        .find(|file| defines_status_line(file))
}

fn defines_status_line(file: &Path) -> bool {
    let Ok(bytes) = std::fs::read(file) else {
        return false;
    };
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|settings| settings.get("statusLine").map(|line| !line.is_null()))
        .unwrap_or(false)
}

/// One limit window as the statusLine reports it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowReading {
    /// 0-100, one decimal.
    pub used_percentage: f64,
    /// Epoch ms (Claude Code sends seconds).
    pub resets_at_ms: u64,
}

/// What Sambl uses of one statusLine JSON. A window Claude Code left out
/// (before the pane's first response, an API key, a window not reported)
/// is `None`: unknown, never 0%.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatusReading {
    pub five_hour: Option<WindowReading>,
    pub seven_day: Option<WindowReading>,
}

/// A statusLine file's JSON; `None` when it is no JSON object (torn by a
/// write in progress, empty, anything else).
pub fn parse_status_line(text: &str) -> Option<StatusReading> {
    let json: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    if !json.is_object() {
        return None;
    }
    let window = |name: &str| -> Option<WindowReading> {
        let window = &json["rate_limits"][name];
        let used = window["used_percentage"].as_f64()?;
        let resets = window["resets_at"].as_f64()?;
        (used.is_finite() && resets > 0.0).then(|| WindowReading {
            used_percentage: used.clamp(0.0, 100.0),
            resets_at_ms: (resets * 1000.0) as u64,
        })
    };
    Some(StatusReading {
        five_hour: window("five_hour"),
        seven_day: window("seven_day"),
    })
}

/// Tokens of one API response (or of a sum of them).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    /// Cache writes kept 5 minutes (priced 1.25x input).
    pub cache_write_5m: u64,
    /// Cache writes kept 1 hour (priced 2x input).
    pub cache_write_1h: u64,
}

impl Tokens {
    pub fn cache_write(&self) -> u64 {
        self.cache_write_5m + self.cache_write_1h
    }

    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write()
    }

    pub fn add(&mut self, other: &Tokens) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write_5m += other.cache_write_5m;
        self.cache_write_1h += other.cache_write_1h;
    }
}

/// One API response of a transcript (several lines share it, one per
/// content block: count each `message_id` once).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub message_id: String,
    /// Epoch ms.
    pub at_ms: u64,
    pub model: String,
    pub tokens: Tokens,
}

/// A `cost-state` line's per-model totals (Claude Code's own API-price
/// estimate, cumulative over the session's resumes).
#[derive(Debug, Clone, PartialEq)]
pub struct ModelCost {
    pub model: String,
    pub tokens: Tokens,
    pub usd: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TranscriptEntry {
    Response(Response),
    CostState(Vec<ModelCost>),
}

fn count(value: &serde_json::Value) -> u64 {
    value.as_u64().unwrap_or_default()
}

/// A transcript line Sambl counts: a real `assistant` response (not a
/// `<synthetic>` error or placeholder, which carry zeros) or a
/// `cost-state` line. Other lines are skipped before they are parsed.
pub fn parse_transcript_line(line: &str) -> Option<TranscriptEntry> {
    if !line.contains("\"assistant\"") && !line.contains("\"cost-state\"") {
        return None;
    }
    let json: serde_json::Value = serde_json::from_str(line).ok()?;
    match json["type"].as_str()? {
        "assistant" => {
            let message = &json["message"];
            let model = message["model"].as_str()?;
            if model == "<synthetic>" || json["isApiErrorMessage"] == true {
                return None;
            }
            let message_id = message["id"]
                .as_str()
                .or_else(|| json["requestId"].as_str())?;
            let at_ms = iso_to_ms(json["timestamp"].as_str()?)?;
            let usage = &message["usage"];
            if !usage.is_object() {
                return None;
            }
            let write = count(&usage["cache_creation_input_tokens"]);
            let split = &usage["cache_creation"];
            let (write_5m, write_1h) = if split.is_object() {
                (
                    count(&split["ephemeral_5m_input_tokens"]),
                    count(&split["ephemeral_1h_input_tokens"]),
                )
            } else {
                (write, 0)
            };
            Some(TranscriptEntry::Response(Response {
                message_id: message_id.to_string(),
                at_ms,
                model: model.to_string(),
                tokens: Tokens {
                    input: count(&usage["input_tokens"]),
                    output: count(&usage["output_tokens"]),
                    cache_read: count(&usage["cache_read_input_tokens"]),
                    cache_write_5m: write_5m,
                    cache_write_1h: write_1h,
                },
            }))
        }
        "cost-state" => {
            let models = json["modelUsage"].as_object()?;
            Some(TranscriptEntry::CostState(
                models
                    .iter()
                    .map(|(model, usage)| ModelCost {
                        model: model.clone(),
                        tokens: Tokens {
                            input: count(&usage["inputTokens"]),
                            output: count(&usage["outputTokens"]),
                            cache_read: count(&usage["cacheReadInputTokens"]),
                            cache_write_5m: count(&usage["cacheCreationInputTokens"]),
                            cache_write_1h: 0,
                        },
                        usd: usage["costUSD"].as_f64().unwrap_or_default(),
                    })
                    .collect(),
            ))
        }
        _ => None,
    }
}

/// API list prices of a model, USD per million tokens. Cache writes cost
/// 1.25x `input` (5 minutes) or 2x (1 hour).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
}

const fn price(input: f64, output: f64, cache_read: f64) -> Price {
    Price {
        input,
        output,
        cache_read,
    }
}

/// First-party API list prices (Anthropic's model table, cached
/// 2026-06-24), matched by model id prefix, most specific first. A model
/// not listed is priced from the ratios its `cost-state` lines show
/// ([`learn_price`]) or not at all.
pub const PRICES: &[(&str, Price)] = &[
    ("claude-fable-5-1", price(10.0, 50.0, 0.25)),
    ("claude-mythos-5-1", price(10.0, 50.0, 0.25)),
    ("claude-fable-5", price(10.0, 50.0, 1.0)),
    ("claude-mythos-5", price(10.0, 50.0, 1.0)),
    ("claude-opus-5-5", price(4.0, 20.0, 0.2)),
    ("claude-opus-5", price(5.0, 25.0, 0.5)),
    ("claude-opus-4-8", price(5.0, 25.0, 0.5)),
    ("claude-opus-4-7", price(5.0, 25.0, 0.5)),
    ("claude-opus-4-6", price(5.0, 25.0, 0.5)),
    ("claude-opus-4-5", price(5.0, 25.0, 0.5)),
    ("claude-opus-4", price(15.0, 75.0, 1.5)),
    ("claude-sonnet-5", price(2.0, 10.0, 0.2)),
    ("claude-sonnet-4", price(3.0, 15.0, 0.3)),
    ("claude-3-7-sonnet", price(3.0, 15.0, 0.3)),
    ("claude-haiku-4", price(1.0, 5.0, 0.1)),
    ("claude-3-5-haiku", price(0.8, 4.0, 0.08)),
];

/// The list price of `model`, if the table has it.
pub fn price_of(model: &str) -> Option<Price> {
    PRICES
        .iter()
        .find(|(prefix, _)| model.starts_with(prefix))
        .map(|(_, price)| *price)
}

/// A price for a model the table lacks, from one `cost-state` entry:
/// Claude Code's `costUSD` over its tokens weighed with the usual ratios
/// (output 5x input, cache read 0.1x, cache write 1.25x). `None` without
/// tokens or cost.
pub fn learn_price(cost: &ModelCost) -> Option<Price> {
    let t = &cost.tokens;
    let weighted = t.input as f64
        + 5.0 * t.output as f64
        + 0.1 * t.cache_read as f64
        + 1.25 * t.cache_write_5m as f64
        + 2.0 * t.cache_write_1h as f64;
    if weighted <= 0.0 || cost.usd <= 0.0 || !cost.usd.is_finite() {
        return None;
    }
    let input = cost.usd / weighted * 1e6;
    Some(price(input, input * 5.0, input * 0.1))
}

/// What `tokens` cost at `price`, USD.
pub fn cost_usd(price: &Price, tokens: &Tokens) -> f64 {
    (tokens.input as f64 * price.input
        + tokens.output as f64 * price.output
        + tokens.cache_read as f64 * price.cache_read
        + tokens.cache_write_5m as f64 * price.input * 1.25
        + tokens.cache_write_1h as f64 * price.input * 2.0)
        / 1e6
}

/// Epoch ms of an RFC 3339 UTC time as Claude Code writes it
/// (`2026-12-13T09:12:44.120Z`; an offset `+01:00` works too).
pub fn iso_to_ms(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let num = |range: std::ops::Range<usize>| -> Option<i64> { text.get(range)?.parse().ok() };
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut rest = &text[19..];
    let mut millis = 0i64;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        let mut scaled: String = fraction[..digits].chars().take(3).collect();
        while scaled.len() < 3 {
            scaled.push('0');
        }
        millis = scaled.parse().ok()?;
        rest = &fraction[digits..];
    }
    let offset_minutes = match rest {
        "Z" | "z" => 0,
        zone if zone.len() == 6 && (zone.starts_with('+') || zone.starts_with('-')) => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            sign * (zone[1..3].parse::<i64>().ok()? * 60 + zone[4..6].parse::<i64>().ok()?)
        }
        _ => return None,
    };
    let days = crate::limit::days_from_civil(year, month, day);
    let ms = ((days * 24 + hour) * 60 + minute - offset_minutes) * 60_000 + second * 1000 + millis;
    u64::try_from(ms).ok()
}

/// An epoch ms instant as `2026-12-13T15:00:00Z` (whole seconds).
pub fn ms_to_iso(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let (year, month, day) = crate::limit::civil_from_days(secs.div_euclid(86_400));
    let of_day = secs.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The investigation's sanitized statusLine stdin (2.1.283).
    pub(crate) const STATUS_FIXTURE: &str = r#"{
  "session_id": "00000000-0000-4000-8000-000000000001",
  "transcript_path": "<config>/projects/C--work-acme-web/00000000-0000-4000-8000-000000000001.jsonl",
  "cwd": "C:/work/acme-web",
  "model": {"id": "claude-opus-5-5", "display_name": "Opus 5.5"},
  "version": "2.1.283",
  "cost": {"total_cost_usd": 4.0168, "total_duration_ms": 3327653},
  "rate_limits": {
    "five_hour": {"used_percentage": 42.5, "resets_at": 1797174000},
    "seven_day": {"used_percentage": 61.2, "resets_at": 1797490800}
  }
}"#;

    #[test]
    fn status_lines_read_with_and_without_limits_and_torn() {
        let reading = parse_status_line(STATUS_FIXTURE).unwrap();
        assert_eq!(
            reading.five_hour,
            Some(WindowReading {
                used_percentage: 42.5,
                resets_at_ms: 1_797_174_000_000
            })
        );
        assert_eq!(reading.seven_day.unwrap().used_percentage, 61.2);
        // No rate_limits yet: both unknown, never 0%.
        let without = parse_status_line(r#"{"session_id":"x","model":{"id":"m"}}"#).unwrap();
        assert_eq!(without, StatusReading::default());
        // One window only.
        let five = parse_status_line(
            r#"{"rate_limits":{"five_hour":{"used_percentage":91,"resets_at":1797174000}}}"#,
        )
        .unwrap();
        assert!(five.five_hour.is_some() && five.seven_day.is_none());
        // A write in progress, an empty file, no object.
        assert_eq!(parse_status_line(&STATUS_FIXTURE[..120]), None);
        assert_eq!(parse_status_line(""), None);
        assert_eq!(parse_status_line("42"), None);
    }

    #[test]
    fn a_user_status_line_is_found_in_user_or_project_settings() {
        let dir = sambl_natives::scratch::TempGuard::unique("claude-user-status-line");
        let config = dir.join("config");
        let cwd = dir.join("work");
        std::fs::create_dir_all(config.as_path()).unwrap();
        std::fs::create_dir_all(cwd.join(".claude")).unwrap();
        assert_eq!(user_status_line(Some(&config), &cwd), None);
        // Other keys, a null statusLine and broken JSON define none.
        std::fs::write(
            config.join("settings.json"),
            r#"{"model":"opus","statusLine":null}"#,
        )
        .unwrap();
        std::fs::write(cwd.join(".claude/settings.json"), "{not json").unwrap();
        assert_eq!(user_status_line(Some(&config), &cwd), None);
        std::fs::write(
            cwd.join(".claude/settings.local.json"),
            r#"{"statusLine":{"type":"command","command":"my-line"}}"#,
        )
        .unwrap();
        assert_eq!(
            user_status_line(Some(&config), &cwd),
            Some(cwd.join(".claude/settings.local.json"))
        );
        std::fs::write(
            config.join("settings.json"),
            r#"{"statusLine":{"type":"command","command":"theirs"}}"#,
        )
        .unwrap();
        assert_eq!(
            user_status_line(Some(&config), &cwd),
            Some(config.join("settings.json"))
        );
        assert_eq!(
            user_status_line(None, &cwd),
            Some(cwd.join(".claude/settings.local.json"))
        );
    }

    #[test]
    fn the_status_line_command_uses_builtins_only() {
        // `read`, `printf` and a redirection: nothing bash would start.
        assert_eq!(
            status_line_setting(),
            serde_json::json!({"type":"command","command":"IFS= read -r -d '' j; printf '%s' \"$j\" > \"$SAMBL_USAGE_DIR/$SAMBL_AGENT_ID.json\""})
        );
        assert!(!STATUS_LINE_COMMAND.contains('|') && !STATUS_LINE_COMMAND.contains("$("));
    }

    const ASSISTANT: &str = r#"{"type":"assistant","isSidechain":false,"sessionId":"00000000-0000-4000-8000-000000000001","requestId":"req_000000000000000000000001","timestamp":"2026-12-13T09:12:44.120Z","message":{"id":"msg_000000000000000000000001","model":"claude-opus-5-5","content":[],"usage":{"input_tokens":2,"cache_creation_input_tokens":212,"cache_read_input_tokens":20242,"output_tokens":339,"output_tokens_details":{"thinking_tokens":92},"cache_creation":{"ephemeral_1h_input_tokens":212,"ephemeral_5m_input_tokens":0},"service_tier":"standard"}}}"#;

    #[test]
    fn transcript_lines_give_responses_and_cost_states() {
        let Some(TranscriptEntry::Response(response)) = parse_transcript_line(ASSISTANT) else {
            panic!("a response");
        };
        assert_eq!(response.message_id, "msg_000000000000000000000001");
        assert_eq!(
            response.at_ms,
            iso_to_ms("2026-12-13T09:12:44.120Z").unwrap()
        );
        assert_eq!(
            response.tokens,
            Tokens {
                input: 2,
                output: 339,
                cache_read: 20242,
                cache_write_5m: 0,
                cache_write_1h: 212
            }
        );
        // A limit refusal is synthetic: nothing spent.
        let synthetic = r#"{"type":"assistant","isApiErrorMessage":true,"error":"rate_limit","timestamp":"2026-12-13T08:44:35.558Z","message":{"id":"00000000-0000-4000-8000-0000000000aa","model":"<synthetic>","content":[],"usage":{"input_tokens":0,"output_tokens":0}}}"#;
        assert_eq!(parse_transcript_line(synthetic), None);
        assert_eq!(
            parse_transcript_line(r#"{"type":"user","message":{"content":"hi"}}"#),
            None
        );
        let cost = r#"{"type":"cost-state","sessionId":"00000000-0000-4000-8000-000000000001","totalCostUSD":0.7737,"modelUsage":{"claude-opus-5-5":{"inputTokens":12,"outputTokens":4020,"thinkingTokens":1053,"cacheReadInputTokens":36558,"cacheCreationInputTokens":77522,"webSearchRequests":0,"costUSD":0.7737}}}"#;
        let Some(TranscriptEntry::CostState(models)) = parse_transcript_line(cost) else {
            panic!("a cost state");
        };
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].tokens.output, 4020);
        assert_eq!(models[0].usd, 0.7737);
    }

    #[test]
    fn prices_match_by_prefix_and_are_learned_from_cost_states() {
        assert_eq!(price_of("claude-opus-5-5").unwrap().input, 4.0);
        assert_eq!(price_of("claude-opus-5").unwrap().input, 5.0);
        assert_eq!(price_of("claude-fable-5-1[1m]").unwrap().cache_read, 0.25);
        assert_eq!(price_of("claude-sonnet-4-6").unwrap().output, 15.0);
        assert_eq!(price_of("claude-haiku-4-5-20251001").unwrap().input, 1.0);
        assert_eq!(price_of("gpt-x"), None);
        let tokens = Tokens {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 1_000_000,
            cache_write_5m: 1_000_000,
            cache_write_1h: 1_000_000,
        };
        // 4 + 20 + 0.2 + 5 + 8.
        let usd = cost_usd(&price_of("claude-opus-5-5").unwrap(), &tokens);
        assert!((usd - 37.2).abs() < 1e-9, "{usd}");
        let learned = learn_price(&ModelCost {
            model: "claude-new".into(),
            tokens: Tokens {
                input: 1_000_000,
                ..Tokens::default()
            },
            usd: 3.0,
        })
        .unwrap();
        assert!((learned.input - 3.0).abs() < 1e-9 && (learned.output - 15.0).abs() < 1e-9);
        assert_eq!(
            learn_price(&ModelCost {
                model: "m".into(),
                tokens: Tokens::default(),
                usd: 1.0
            }),
            None
        );
    }

    #[test]
    fn iso_times_round_trip() {
        assert_eq!(iso_to_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso_to_ms("2026-12-13T15:00:00Z"), Some(1_797_174_000_000));
        assert_eq!(
            iso_to_ms("2026-12-13T16:00:00.5+01:00"),
            Some(1_797_174_000_500)
        );
        assert_eq!(ms_to_iso(1_797_174_000_999), "2026-12-13T15:00:00Z");
        assert_eq!(iso_to_ms("yesterday"), None);
        assert_eq!(iso_to_ms("2026-12-13T15:00:00"), None);
    }
}
