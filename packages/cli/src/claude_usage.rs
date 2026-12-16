//! `sambl usage`: the account's Claude limits and who spent the tokens
//! (docs/daemon-ops.md, "Claude usage"). The daemon answers `usage`
//! (`sambl_wire::UsageReport`); this prints it, or the JSON with `--json`.

use super::{rpc_result, take_flag, Common};
use sambl_harness_claude::{limit::format_reset, usage::iso_to_ms};
use sambl_wire::{UsageAccount, UsagePane, UsageReading, UsageReport, UsageTokens};

pub(crate) const USAGE_USAGE: &str = "  sambl usage [--window 5h|7d|plan] [--json] [common]  (Claude usage: the account's 5-hour and weekly limit % with their reset times, as of the last response of a Sambl Claude pane (unknown until one made a request); then plans and their panes by their share of all tokens in the window (default 5h; plan = everything kept), from the local Claude Code transcripts, with an API list price estimate in USD (an estimate, not a bill). Cloud sessions are not measured, omp panes not covered)";

pub(crate) fn cmd_usage(args: &[String]) -> ! {
    let (common, rest) = super::parse_common(args);
    let window = take_flag(&rest, "--window", false);
    let result = usage(&common, window);
    if common.json {
        println!("{}", serde_json::to_string(&result).unwrap_or_default());
        std::process::exit(0);
    }
    let report: UsageReport = serde_json::from_value(result)
        .unwrap_or_else(|error| super::fail(&format!("bad usage reply: {error}")));
    print!(
        "{}",
        render(&report, now_ms(), sambl_natives::local_utc_offset_minutes())
    );
    std::process::exit(0);
}

fn usage(common: &Common, window: Option<String>) -> serde_json::Value {
    rpc_result(
        common,
        serde_json::json!({"kind": "usage", "window": window}),
    )
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|at| at.as_millis() as u64)
        .unwrap_or_default()
}

/// `10:12` in local time.
fn clock(ms: u64, offset_minutes: i32) -> String {
    let local = ms as i64 + i64::from(offset_minutes) * 60_000;
    let minutes = local.rem_euclid(86_400_000) / 60_000;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// `9.1M`, `52k`, `410`.
fn amount(tokens: u64) -> String {
    match tokens {
        0..=9_999 => tokens.to_string(),
        10_000..=999_999 => format!("{}k", tokens / 1000),
        _ => format!("{:.1}M", tokens as f64 / 1e6),
    }
}

fn percent(share: f64) -> String {
    format!("{:>3.0}%", share * 100.0)
}

fn tokens_line(tokens: &UsageTokens, usd: Option<f64>) -> String {
    let mut line = format!(
        "{} tokens: {} in, {} out, {} cache read, {} cache write",
        amount(tokens.total()),
        amount(tokens.input),
        amount(tokens.output),
        amount(tokens.cache_read),
        amount(tokens.cache_write)
    );
    if let Some(usd) = usd {
        line.push_str(&format!(" · ~${usd:.2} API est."));
    }
    line
}

/// One limit window: `5h 42% · resets 4pm · as of 10:12`.
fn limit_line(name: &str, reading: Option<&UsageReading>, now: u64, offset: i32) -> String {
    let Some(reading) = reading else {
        return format!("{name} unknown (no Sambl Claude pane has reported it yet)");
    };
    let resets = iso_to_ms(&reading.resets_at).map(|at| format_reset(at, now, offset));
    let observed = iso_to_ms(&reading.observed_at).map(|at| clock(at, offset));
    let resets = resets.unwrap_or_else(|| reading.resets_at.clone());
    if reading.reset {
        return format!(
            "{name} reset at {resets}; next reading with the next request (was {:.0}%)",
            reading.used_percentage
        );
    }
    let mut line = format!("{name} {:.0}% · resets {resets}", reading.used_percentage);
    if let Some(observed) = observed {
        line.push_str(&format!(" · as of {observed}"));
    }
    line
}

fn pane_line(pane: &UsagePane) -> String {
    let mut name = pane
        .pane_id
        .clone()
        .unwrap_or_else(|| "(not started by Sambl)".into());
    if pane.role != "unknown" {
        name.push_str(&format!(" {}", pane.role));
    }
    if let Some(attempt) = &pane.attempt_id {
        name.push_str(&format!(" {attempt}"));
    }
    format!(
        "      {} {name} · {}",
        percent(pane.share),
        tokens_line(&pane.tokens, pane.api_usd_estimate)
    )
}

/// The human report: each Claude account (named by its label, else its
/// config folder, when there is more than one), the daemon's own first.
pub(crate) fn render(report: &UsageReport, now: u64, offset: i32) -> String {
    let several = report.accounts.len() > 1;
    let mut out = String::new();
    for (n, account) in report.accounts.iter().enumerate() {
        if several {
            if n > 0 {
                out.push('\n');
            }
            let name = account.label.as_deref().unwrap_or(&account.account);
            out.push_str(&format!("Claude account {name}:\n"));
        }
        out.push_str(&render_account(account, now, offset));
    }
    out
}

fn render_account(report: &UsageAccount, now: u64, offset: i32) -> String {
    let limits = &report.limits;
    let mut out = String::new();
    out.push_str(&limit_line("5h", limits.five_hour.as_ref(), now, offset));
    out.push('\n');
    out.push_str(&limit_line("week", limits.seven_day.as_ref(), now, offset));
    out.push('\n');
    if let Some(hit) = &limits.hit {
        let resets = hit
            .resets_at
            .as_deref()
            .and_then(iso_to_ms)
            .map(|at| format!(" · resets {}", format_reset(at, now, offset)))
            .unwrap_or_default();
        let window = sambl_harness_claude::limit::window_name(&hit.kind).unwrap_or("usage");
        out.push_str(&format!(
            "limit hit: {window} limit{resets} ({})\n",
            hit.pane
        ));
    }
    let spend = &report.spend;
    let window = match spend.window.as_str() {
        "five_hour" => "the 5-hour window",
        "seven_day" => "the weekly window",
        _ => "everything kept (plan lifetimes)",
    };
    let since = spend
        .since
        .as_deref()
        .and_then(iso_to_ms)
        .map(|at| format!(" since {}", format_reset(at, now, offset)))
        .unwrap_or_default();
    out.push_str(&format!(
        "\nShare of all {} tokens in {window}{since}:\n",
        amount(spend.total_tokens)
    ));
    if spend.backfilling {
        out.push_str("  (still reading the last 7 days of transcripts: numbers grow)\n");
    }
    for plan in &spend.plans {
        let title = if plan.title.is_empty() {
            String::new()
        } else {
            format!("  {}", plan.title)
        };
        out.push_str(&format!(
            "  {} {}{title} · {}\n",
            percent(plan.share),
            plan.run_id,
            tokens_line(&plan.tokens, plan.api_usd_estimate)
        ));
        for pane in &plan.panes {
            out.push_str(&pane_line(pane));
            out.push('\n');
        }
    }
    let outside = &spend.outside_sambl;
    if outside.tokens.total() > 0 {
        out.push_str(&format!(
            "  {} outside Sambl · {}\n",
            percent(outside.share),
            tokens_line(&outside.tokens, outside.api_usd_estimate)
        ));
    }
    if spend.plans.is_empty() && outside.tokens.total() == 0 {
        out.push_str("  no tokens in this window\n");
    }
    out.push_str("  cloud sessions: not measured\n");
    out.push_str(&format!("API est.: {}.\n", spend.estimate));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sambl_wire::*;

    /// 2026-12-13T10:00:00Z.
    const NOW: u64 = 1_797_156_000_000;

    fn report() -> UsageReport {
        UsageReport {
            accounts: vec![account()],
        }
    }

    fn account() -> UsageAccount {
        UsageAccount {
            account: "C:/Users/u/.claude".into(),
            account_id: None,
            label: None,
            limits: UsageLimits {
                five_hour: Some(UsageReading {
                    used_percentage: 42.5,
                    resets_at: "2026-12-13T15:00:00Z".into(),
                    observed_at: "2026-12-13T09:12:03Z".into(),
                    from_pane: Some("pane-12".into()),
                    reset: false,
                }),
                seven_day: Some(UsageReading {
                    used_percentage: 61.2,
                    resets_at: "2026-12-17T07:00:00Z".into(),
                    observed_at: "2026-12-13T09:12:03Z".into(),
                    from_pane: Some("pane-12".into()),
                    reset: false,
                }),
                hit: None,
            },
            spend: UsageSpend {
                window: "five_hour".into(),
                since: Some("2026-12-13T10:00:00Z".into()),
                unit: "token_share".into(),
                estimate: "an estimate, not a bill".into(),
                total_tokens: 12_000_000,
                plans: vec![UsagePlan {
                    run_id: "run-1".into(),
                    title: "acme-web login fix".into(),
                    share: 0.78,
                    tokens: UsageTokens {
                        input: 410,
                        output: 52_000,
                        cache_read: 9_100_000,
                        cache_write: 240_000,
                    },
                    api_usd_estimate: Some(3.1),
                    panes: vec![UsagePane {
                        pane_id: Some("pane-12".into()),
                        role: "worker".into(),
                        attempt_id: Some("attempt-2".into()),
                        stage_id: Some("stage-1".into()),
                        share: 0.6,
                        tokens: UsageTokens {
                            input: 300,
                            output: 40_000,
                            cache_read: 7_000_000,
                            cache_write: 200_000,
                        },
                        api_usd_estimate: Some(2.4),
                    }],
                }],
                outside_sambl: UsageShare {
                    share: 0.22,
                    tokens: UsageTokens {
                        input: 10,
                        output: 1_000,
                        cache_read: 2_500_000,
                        cache_write: 79_000,
                    },
                    api_usd_estimate: Some(0.2),
                },
                cloud: UsageCloud { measured: false },
                scanned_at: Some("2026-12-13T09:59:00Z".into()),
                backfilling: false,
            },
        }
    }

    #[test]
    fn the_human_report_reads_limits_then_plans_by_share() {
        // Local time UTC+1.
        assert_eq!(
            render(&report(), NOW, 60),
            "5h 42% · resets 4pm · as of 10:12\n\
             week 61% · resets Dec 17, 8am · as of 10:12\n\
             \n\
             Share of all 12.0M tokens in the 5-hour window since 11am:\n\
             \x20  78% run-1  acme-web login fix · 9.4M tokens: 410 in, 52k out, 9.1M cache read, 240k cache write · ~$3.10 API est.\n\
             \x20      60% pane-12 worker attempt-2 · 7.2M tokens: 300 in, 40k out, 7.0M cache read, 200k cache write · ~$2.40 API est.\n\
             \x20  22% outside Sambl · 2.6M tokens: 10 in, 1000 out, 2.5M cache read, 79k cache write · ~$0.20 API est.\n\
             \x20 cloud sessions: not measured\n\
             API est.: an estimate, not a bill.\n"
        );
    }

    #[test]
    fn unknown_and_reset_windows_and_a_hit_say_so() {
        let mut report = account();
        report.limits.five_hour.as_mut().unwrap().reset = true;
        report.limits.seven_day = None;
        report.limits.hit = Some(UsageHit {
            kind: "five_hour".into(),
            resets_at: Some("2026-12-13T15:00:00Z".into()),
            at: "2026-12-13T09:00:00Z".into(),
            pane: "pane-12".into(),
        });
        report.spend.plans.clear();
        report.spend.outside_sambl = UsageShare::default();
        report.spend.backfilling = true;
        let text = render_account(&report, NOW, 0);
        assert!(
            text.starts_with(
                "5h reset at 3pm; next reading with the next request (was 42%)\n\
                 week unknown (no Sambl Claude pane has reported it yet)\n\
                 limit hit: session limit · resets 3pm (pane-12)\n"
            ),
            "{text}"
        );
        assert!(text.contains("(still reading the last 7 days"), "{text}");
        assert!(text.contains("  no tokens in this window\n"), "{text}");
        // A second account is a section of its own, named by its label
        // (by its folder when no registered account uses it); --json keeps
        // the folder.
        let two = UsageReport {
            accounts: vec![
                account(),
                UsageAccount {
                    account: "C:/Users/u/.claude-work".into(),
                    account_id: Some("work".into()),
                    label: Some("Work".into()),
                    ..report
                },
            ],
        };
        let text = render(&two, NOW, 0);
        assert!(
            text.starts_with("Claude account C:/Users/u/.claude:\n5h 42%"),
            "{text}"
        );
        assert!(
            text.contains("\nClaude account Work:\n5h reset at 3pm"),
            "{text}"
        );
        let json = serde_json::to_value(&two).unwrap();
        assert_eq!(json["accounts"][1]["account"], "C:/Users/u/.claude-work");
        assert_eq!(json["accounts"][1]["label"], "Work");
    }

    #[test]
    fn the_json_is_the_report_as_the_daemon_sent_it() {
        let json = serde_json::to_value(report()).unwrap();
        assert_eq!(
            json["accounts"][0]["limits"]["five_hour"]["resets_at"],
            "2026-12-13T15:00:00Z"
        );
        assert_eq!(
            json["accounts"][0]["limits"]["five_hour"]["observed_at"],
            "2026-12-13T09:12:03Z"
        );
        assert_eq!(
            json["accounts"][0]["limits"]["hit"],
            serde_json::Value::Null
        );
        assert_eq!(json["accounts"][0]["spend"]["unit"], "token_share");
        assert_eq!(json["accounts"][0]["spend"]["plans"][0]["share"], 0.78);
        assert_eq!(
            json["accounts"][0]["spend"]["plans"][0]["panes"][0]["api_usd_estimate"],
            2.4
        );
        assert_eq!(json["accounts"][0]["spend"]["cloud"]["measured"], false);
        assert_eq!(json["accounts"][0]["account"], "C:/Users/u/.claude");
        let back: UsageReport = serde_json::from_value(json).unwrap();
        assert_eq!(back, report());
    }
}
