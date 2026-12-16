//! Claude usage: the transcript scanner, the statusLine reader, the
//! session map, shares and the near-limit item. Fixtures follow
//! docs/investigations/2026-12-usage-display.md ("Data shapes"): zero
//! UUIDs, neutral repo names, no real tokens. Never a real Claude run.

use super::*;
use sambl_natives::scratch::TempGuard;

/// 2026-12-13T10:00:00Z.
const NOW: u64 = 1_797_156_000_000;
const MINUTE: u64 = 60_000;
const SESSION_A: &str = "00000000-0000-4000-8000-000000000001";
const SESSION_B: &str = "00000000-0000-4000-8000-000000000002";
/// A Claude account (its config folder) in the fixtures.
const ACCOUNT: &str = "C:/Users/u/.claude";

fn iso(ms: u64) -> String {
    let full = cu::ms_to_iso(ms);
    format!("{}.120Z", full.trim_end_matches('Z'))
}

/// One content block's line of an assistant response.
fn assistant(message: &str, at: u64, model: &str, input: u64, output: u64) -> String {
    serde_json::json!({
        "type": "assistant", "isSidechain": false, "sessionId": SESSION_A,
        "requestId": format!("req_{message}"), "timestamp": iso(at),
        "message": {"id": message, "model": model, "content": [],
            "usage": {"input_tokens": input, "cache_creation_input_tokens": 100,
                "cache_read_input_tokens": 1000, "output_tokens": output,
                "cache_creation": {"ephemeral_1h_input_tokens": 100, "ephemeral_5m_input_tokens": 0}}}
    })
    .to_string()
}

fn synthetic(at: u64) -> String {
    serde_json::json!({
        "type": "assistant", "isApiErrorMessage": true, "error": "rate_limit", "sessionId": SESSION_A,
        "timestamp": iso(at),
        "message": {"id": "00000000-0000-4000-8000-0000000000aa", "model": "<synthetic>", "content": [],
            "usage": {"input_tokens": 0, "output_tokens": 0}},
        "quotaLimits": {"status": "rejected", "resetsAt": 1_797_174_000u64, "rateLimitType": "five_hour"}
    })
    .to_string()
}

struct Store {
    dir: TempGuard,
    projects: PathBuf,
}

impl Store {
    fn new(tag: &str) -> Store {
        let dir = TempGuard::unique(&format!("usage-{tag}"));
        let projects = dir.join("config").join("projects");
        std::fs::create_dir_all(&projects).unwrap();
        Store { dir, projects }
    }

    fn root(&self) -> PathBuf {
        self.dir.join("data").join("usage")
    }

    fn scanner(&self) -> Scanner {
        Scanner::open(&self.root(), ACCOUNT, true, Some(self.projects.clone())).unwrap()
    }

    fn transcript(&self, folder: &str, name: &str) -> PathBuf {
        let path = self.projects.join(folder).join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }
}

fn append(path: &Path, text: &str) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn session<'a>(view: &'a View, id: &str) -> &'a SessionSpend {
    view.sessions
        .iter()
        .find(|session| session.session == id)
        .unwrap_or_else(|| panic!("no session {id} in {:?}", view.sessions))
}

#[test]
fn lines_are_read_up_to_the_last_complete_one() {
    let store = Store::new("lines");
    let path = store.dir.join("t.jsonl");
    std::fs::write(&path, "one\r\ntwo\nthr").unwrap();
    let mut seen = Vec::new();
    let mut file = std::fs::File::open(&path).unwrap();
    let offset = read_lines(&mut file, 0, |line| seen.push(line.to_vec())).unwrap();
    assert_eq!(seen, [b"one".to_vec(), b"two".to_vec()]);
    assert_eq!(offset, 9, "the half-written line is left for later");
    append(&path, "ee\nfour\n");
    seen.clear();
    let mut file = std::fs::File::open(&path).unwrap();
    let offset = read_lines(&mut file, offset, |line| seen.push(line.to_vec())).unwrap();
    assert_eq!(seen, [b"three".to_vec(), b"four".to_vec()]);
    assert_eq!(offset, std::fs::metadata(&path).unwrap().len());
}

#[test]
fn responses_count_once_subagents_fold_into_their_session_and_appends_are_incremental() {
    let store = Store::new("scan");
    let main = store.transcript("C--work-acme-web", &format!("{SESSION_A}.jsonl"));
    let sub = store.transcript(
        "C--work-acme-web",
        &format!("{SESSION_A}/subagents/agent-0001.jsonl"),
    );
    let at = NOW - 30 * MINUTE;
    // One response split over two content-block lines, a limit refusal, a
    // user line and an old response past the 8 days kept.
    append(
        &main,
        &format!(
            "{}\n{}\n{}\n{{\"type\":\"user\",\"message\":{{\"content\":\"hi\"}}}}\n{}\n",
            assistant("msg_01", at, "claude-opus-5-5", 2, 339),
            assistant("msg_01", at, "claude-opus-5-5", 2, 339),
            synthetic(at),
            assistant("msg_00", NOW - KEEP_MS - MINUTE, "claude-opus-5-5", 5, 5),
        ),
    );
    append(
        &sub,
        &format!("{}\n", assistant("msg_02", at, "claude-haiku-4-5", 10, 20)),
    );
    let mut scanner = store.scanner();
    let view = scanner.pass(NOW, None, false).unwrap();
    let spend = session(&view, SESSION_A);
    assert_eq!(view.sessions.len(), 1, "the subagent is its parent's");
    assert_eq!(spend.folder.as_deref(), Some("C--work-acme-web"));
    let tokens = spend.windows[Window::FiveHour as usize].tokens;
    assert_eq!(
        tokens,
        cu::Tokens {
            input: 12,
            output: 359,
            cache_read: 2000,
            cache_write_5m: 0,
            cache_write_1h: 200
        }
    );
    assert_eq!(spend.windows[Window::Plan as usize].tokens, tokens);

    // An append, a half-written line, then the rest of it.
    let later = NOW + MINUTE;
    let line = assistant("msg_03", later, "claude-opus-5-5", 1, 1);
    append(&main, &line[..40]);
    let view = scanner.pass(later, None, false).unwrap();
    assert_eq!(
        session(&view, SESSION_A).windows[2].tokens.output,
        359,
        "a half-written line waits"
    );
    append(&main, &format!("{}\n", &line[40..]));
    let view = scanner.pass(later + 1, None, false).unwrap();
    assert_eq!(session(&view, SESSION_A).windows[2].tokens.output, 360);
    // Read again from the start (a store that forgot its offsets): every
    // response is known by its id.
    drop(scanner);
    let mut again = store.scanner();
    again.files.clear();
    let view = again.pass(later + 2, None, false).unwrap();
    assert_eq!(session(&view, SESSION_A).windows[2].tokens.output, 360);
    // Past the 5-hour window the response leaves it but stays in the week
    // and the lifetime; past 8 days it folds into the lifetime only.
    let view = again.pass(NOW + 6 * HOUR_MS, None, false).unwrap();
    let spend = session(&view, SESSION_A);
    assert_eq!(spend.windows[0].tokens.total(), 0);
    assert_eq!(spend.windows[1].tokens.output, 360);
    let view = again.pass(NOW + KEEP_MS + HOUR_MS, None, false).unwrap();
    let spend = session(&view, SESSION_A);
    assert_eq!(spend.windows[1].tokens.total(), 0);
    assert_eq!(spend.windows[2].tokens.output, 360);
    assert_eq!(spend.folder.as_deref(), Some("C--work-acme-web"));
}

#[test]
fn the_back_fill_skips_files_older_than_the_kept_days_and_learns_unknown_prices() {
    let store = Store::new("backfill");
    let old = store.transcript("C--work-acme-web", &format!("{SESSION_B}.jsonl"));
    append(
        &old,
        &format!("{}\n", assistant("msg_old", NOW, "claude-opus-5-5", 1, 1)),
    );
    let main = store.transcript("C--work-acme-web", &format!("{SESSION_A}.jsonl"));
    append(
        &main,
        &format!(
            "{}\n{}\n",
            assistant("msg_new", NOW - MINUTE, "claude-next-9", 1_000_000, 0),
            serde_json::json!({"type": "cost-state", "sessionId": SESSION_A,
                "modelUsage": {"claude-next-9": {"inputTokens": 1_000_000, "outputTokens": 0,
                    "cacheReadInputTokens": 0, "cacheCreationInputTokens": 0, "costUSD": 3.0}}})
        ),
    );
    // Seen from 9 days later, the first file was last written too long ago.
    let mut scanner = store.scanner();
    let later = NOW + KEEP_MS + 24 * HOUR_MS;
    let view = scanner.pass(later, None, false).unwrap();
    assert!(view.sessions.is_empty(), "{:?}", view.sessions);
    // A fresh store now: both files are recent; the unknown model gets
    // the price its cost-state line shows.
    let mut scanner = Scanner::open(
        &store.dir.join("other"),
        ACCOUNT,
        true,
        Some(store.projects.clone()),
    )
    .unwrap();
    let view = scanner.pass(NOW, None, false).unwrap();
    assert!(!view.backfilling && view.scanned_at == Some(NOW));
    let usd = session(&view, SESSION_A).windows[0].usd.unwrap();
    // 1M input at the learned $3/M, plus 100 1h cache writes at $6/M and
    // 1000 cache reads at $0.30/M.
    assert!((usd - (3.0 + 0.0006 + 0.0003)).abs() < 1e-6, "{usd}");
}

fn status(root: &Path, agent: &str, text: &str, age_ms: u64) {
    let dir = status_dir(&account_root(root, ACCOUNT));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{agent}.json"));
    std::fs::write(&path, text).unwrap();
    let at = std::time::SystemTime::now() - std::time::Duration::from_millis(age_ms);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

fn limits_json(five: Option<(f64, u64)>, week: Option<(f64, u64)>) -> String {
    let mut limits = serde_json::Map::new();
    if let Some((used, resets)) = five {
        limits.insert(
            "five_hour".into(),
            serde_json::json!({"used_percentage": used, "resets_at": resets / 1000}),
        );
    }
    if let Some((used, resets)) = week {
        limits.insert(
            "seven_day".into(),
            serde_json::json!({"used_percentage": used, "resets_at": resets / 1000}),
        );
    }
    serde_json::json!({"session_id": SESSION_A, "model": {"id": "claude-opus-5-5"}, "rate_limits": limits})
        .to_string()
}

#[test]
fn the_newest_parsable_status_line_file_is_the_reading_per_window() {
    let store = Store::new("status");
    let root = store.root();
    let now = now_ms();
    let resets = now + 2 * HOUR_MS;
    status(
        &root,
        "agent-old",
        &limits_json(Some((40.0, resets)), Some((60.0, now + WEEK_MS))),
        20 * MINUTE,
    );
    // Newer but without the weekly window, newer still but torn.
    status(
        &root,
        "agent-new",
        &limits_json(Some((42.5, resets)), None),
        60_000,
    );
    status(
        &root,
        "agent-torn",
        &limits_json(Some((99.0, resets)), None)[..30],
        1_000,
    );
    record_session(
        &root,
        &SessionOwner {
            session: SESSION_A.into(),
            run_id: "run-1".into(),
            pane_id: "pane-12".into(),
            role: "worker".into(),
            agent_id: "agent-new".into(),
            ..SessionOwner::default()
        },
    )
    .unwrap();
    let mut scanner = Scanner::open(&root, ACCOUNT, true, None).unwrap();
    let view = scanner.quick_view(now, None);
    let five = view.limits.five_hour.clone().unwrap();
    assert_eq!(
        (five.used_percentage, five.agent_id.as_str()),
        (42.5, "agent-new")
    );
    let week = view.limits.seven_day.clone().unwrap();
    assert_eq!(
        (week.used_percentage, week.agent_id.as_str()),
        (60.0, "agent-old")
    );
    let wire = wire_reading(&view, &five, now);
    assert_eq!(wire.from_pane.as_deref(), Some("pane-12"));
    assert!(!wire.reset);
    assert_eq!(wire.resets_at, cu::ms_to_iso(resets));
    // Once its reset passed, the reading shows as reset, not as a number
    // still in force.
    assert!(wire_reading(&view, &five, resets + 1).reset);
    // A reopened store keeps the readings; files of agents that are gone
    // go once old, live ones stay.
    drop(scanner);
    let mut scanner = Scanner::open(&root, ACCOUNT, true, None).unwrap();
    let live: HashSet<String> = ["agent-new".to_string()].into();
    let view = scanner.quick_view(now, Some(&live));
    assert_eq!(view.limits.five_hour.unwrap().used_percentage, 42.5);
    let left: Vec<String> = std::fs::read_dir(status_dir(&account_root(&root, ACCOUNT)))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(left.contains(&"agent-new.json".to_string()), "{left:?}");
    assert!(!left.contains(&"agent-old.json".to_string()), "{left:?}");
    assert!(
        left.contains(&"agent-torn.json".to_string()),
        "too new to go: {left:?}"
    );
}

fn spend_of(input: u64, usd: f64) -> Spend {
    Spend {
        tokens: cu::Tokens {
            input,
            ..cu::Tokens::default()
        },
        usd: Some(usd),
    }
}

fn owned(session: &str, run: &str, pane: &str, role: &str, at: u64) -> Option<SessionOwner> {
    Some(SessionOwner {
        session: session.into(),
        run_id: run.into(),
        stage_id: (role == "worker").then(|| "stage-1".into()),
        attempt_id: (role == "worker").then(|| "attempt-2".into()),
        pane_id: pane.into(),
        role: role.into(),
        agent_id: format!("agent-{session}"),
        account: ACCOUNT.into(),
        at,
    })
}

fn sample_view() -> View {
    let spent = |session: &str, owner, folder: Option<&str>, five: u64, plan: u64| SessionSpend {
        session: session.into(),
        owner,
        folder: folder.map(str::to_string),
        windows: [
            spend_of(five, five as f64 / 100.0),
            Spend::default(),
            spend_of(plan, 1.0),
        ],
    };
    View {
        since: [NOW - FIVE_HOURS_MS, NOW - WEEK_MS],
        scanned_at: Some(NOW),
        sessions: vec![
            // One worker pane over two sessions (a fresh wake).
            spent("s1", owned("s1", "run-1", "pane-12", "worker", 1), None, 300, 300),
            spent("s2", owned("s2", "run-1", "pane-12", "worker", 2), None, 100, 100),
            spent("s3", owned("s3", "run-1", "pane-orch", "orchestrator", 1), None, 100, 100),
            // A terminal of the user's in a worker checkout of run-2.
            spent(
                "s4",
                None,
                Some("C--Users-u-AppData-Local-Sambl-worktrees-sambl-worktrees-6074148603-run-2-attempt-9"),
                200,
                200,
            ),
            // The user's own work elsewhere, and a checkout of a plan the
            // daemon does not know.
            spent("s5", None, Some("C--work-acme-web"), 200, 200),
            spent("s6", None, Some("C--x-sambl-worktrees-ws-run-77-attempt-1"), 100, 100),
            spent("s7", None, None, 0, 1000),
        ],
        ..View::default()
    }
}

#[test]
fn spend_is_each_plans_and_panes_share_of_all_tokens_in_the_window() {
    let runs: HashMap<String, String> = [
        ("run-1".to_string(), "acme-web login fix".to_string()),
        ("run-2".to_string(), "acme-web checkout".to_string()),
    ]
    .into();
    let view = sample_view();
    let spend = spend(Some(&view), &runs, Window::FiveHour);
    assert_eq!(spend.window, "five_hour");
    assert_eq!(spend.unit, "token_share");
    assert_eq!(spend.total_tokens, 1000);
    assert_eq!(spend.since, Some(cu::ms_to_iso(NOW - FIVE_HOURS_MS)));
    assert_eq!(spend.cloud, UsageCloud { measured: false });
    assert_eq!(spend.plans.len(), 2);
    let first = &spend.plans[0];
    assert_eq!(
        (first.run_id.as_str(), first.title.as_str()),
        ("run-1", "acme-web login fix")
    );
    assert!((first.share - 0.5).abs() < 1e-9);
    assert_eq!(first.tokens.input, 500);
    assert_eq!(first.api_usd_estimate, Some(5.0));
    // The worker pane's two sessions are one row, named by the newer one.
    assert_eq!(first.panes.len(), 2);
    assert_eq!(first.panes[0].pane_id.as_deref(), Some("pane-12"));
    assert!((first.panes[0].share - 0.4).abs() < 1e-9);
    assert_eq!(first.panes[0].role, "worker");
    assert_eq!(first.panes[0].attempt_id.as_deref(), Some("attempt-2"));
    assert_eq!(first.panes[1].role, "orchestrator");
    // Mapped by its worktree folder, without a pane.
    let second = &spend.plans[1];
    assert_eq!(second.run_id, "run-2");
    assert!((second.share - 0.2).abs() < 1e-9);
    assert_eq!(second.panes[0].pane_id, None);
    assert_eq!(second.panes[0].role, "unknown");
    // Elsewhere, and in a checkout of an unknown plan: outside Sambl.
    assert!((spend.outside_sambl.share - 0.3).abs() < 1e-9);
    assert_eq!(spend.outside_sambl.tokens.input, 300);
    // The lifetime window counts what left the shorter ones.
    let lifetime = super::spend(Some(&view), &runs, Window::Plan);
    assert_eq!(lifetime.total_tokens, 2000);
    assert_eq!(lifetime.since, None);
    assert!((lifetime.outside_sambl.share - 1300.0 / 2000.0).abs() < 1e-9);
    // Nothing scanned yet: no plans, still back-filling.
    let empty = super::spend(None, &runs, Window::SevenDay);
    assert!(empty.plans.is_empty() && empty.backfilling);
}

#[test]
fn worktree_folders_name_their_plan() {
    assert_eq!(
        folder_run("C--Users-u-AppData-Local-Sambl-worktrees-sambl-worktrees-6074148603-run-464698-attempt-464786"),
        Some("run-464698".into())
    );
    assert_eq!(
        folder_run("D--wt-sambl-plans-ws-session-83735"),
        Some("session-83735".into())
    );
    assert_eq!(folder_run("C--work-acme-web-run-12"), None);
    assert_eq!(folder_run("C--x-sambl-worktrees-ws-run-abc"), None);
}

fn reading(used: f64, resets_at_ms: u64) -> Option<Reading> {
    Some(Reading {
        used_percentage: used,
        resets_at_ms,
        observed_at_ms: NOW - MINUTE,
        agent_id: "agent-1".into(),
    })
}

#[test]
fn near_limit_follows_claude_codes_thresholds() {
    // 15:00Z is 4pm at UTC+1.
    let five_reset = 1_797_174_000_000;
    let week_reset = 1_797_490_800_000;
    let limits = |five: f64, week: f64| Limits {
        five_hour: reading(five, five_reset),
        seven_day: reading(week, week_reset),
    };
    assert_eq!(near_limit_label(&limits(89.9, 74.9), NOW, 60), None);
    assert_eq!(
        near_limit_label(&limits(90.0, 10.0), NOW, 60).as_deref(),
        Some("Claude usage near its limit: session 90% · resets 4pm")
    );
    assert_eq!(
        near_limit_label(&limits(95.5, 75.0), NOW, 0).as_deref(),
        Some("Claude usage near its limit: session 95% · resets 3pm; weekly 75% · resets Dec 17, 7am")
    );
    // A window that reset holds no warning until a new reading comes.
    assert_eq!(near_limit_label(&limits(99.0, 10.0), five_reset, 0), None);
    assert_eq!(near_limit_label(&Limits::default(), NOW, 0), None);
}

#[test]
fn the_near_limit_item_comes_and_goes_with_the_reading() {
    let mut daemon = Daemon::in_memory().unwrap();
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(NOW));
    let read = Arc::clone(&clock);
    daemon.set_clock(Arc::new(move || {
        read.load(std::sync::atomic::Ordering::SeqCst)
    }));
    let item = |daemon: &Daemon| {
        daemon
            .journal
            .attention()
            .unwrap()
            .into_iter()
            .find(|item| item.id == ATTENTION_USAGE_NEAR_LIMIT)
    };
    let set = |daemon: &mut Daemon, five: f64| {
        let account = daemon.usage_account();
        daemon.set_usage_views(vec![View {
            account,
            limits: Limits {
                five_hour: reading(five, 1_797_174_000_000),
                seven_day: None,
            },
            ..View::default()
        }])
    };
    set(&mut daemon, 50.0);
    daemon.usage_tick().unwrap();
    assert!(item(&daemon).is_none());
    set(&mut daemon, 91.0);
    daemon.usage_tick().unwrap();
    assert!(item(&daemon).is_none(), "the tick runs every 15 s");
    clock.fetch_add(TICK_MS, std::sync::atomic::Ordering::SeqCst);
    daemon.usage_tick().unwrap();
    let up = item(&daemon).expect("near-limit item");
    assert_eq!(up.kind.as_deref(), Some(ATTENTION_USAGE_NEAR_LIMIT));
    assert!(
        up.label
            .starts_with("Claude usage near its limit: session 91% · resets "),
        "{}",
        up.label
    );
    // The same reading raises nothing new.
    clock.fetch_add(TICK_MS, std::sync::atomic::Ordering::SeqCst);
    assert!(daemon.usage_tick().unwrap().is_empty());
    // The window resets: the item goes.
    clock.store(1_797_174_000_001, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(daemon.usage_tick().unwrap().len(), 1);
    assert!(item(&daemon).is_none());
}

#[test]
fn usage_answers_with_limits_shares_and_the_labelled_estimate() {
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_clock(Arc::new(|| NOW));
    let mut view = sample_view();
    view.account = daemon.usage_account();
    view.limits = Limits {
        five_hour: reading(42.5, 1_797_174_000_000),
        seven_day: reading(61.2, 1_797_490_800_000),
    };
    daemon.set_usage_views(vec![view]);
    let response = daemon.handle_rpc(RpcRequest {
        jsonrpc: "2.0".into(),
        id: 1,
        method: "cmd".into(),
        params: Command::Usage {
            window: Some("5h".into()),
        },
        trace_id: None,
        request_id: None,
    });
    let result = response
        .result
        .unwrap_or_else(|| panic!("{:?}", response.error));
    let report: UsageReport = serde_json::from_value(result.clone()).unwrap();
    assert_eq!(report.accounts.len(), 1, "one account today");
    let report = report.accounts[0].clone();
    assert_eq!(report.account, daemon.usage_account());
    let five = report.limits.five_hour.unwrap();
    assert_eq!(five.used_percentage, 42.5);
    assert_eq!(five.resets_at, "2026-12-13T15:00:00Z");
    assert_eq!(five.observed_at, "2026-12-13T09:59:00Z");
    assert_eq!(
        report.limits.seven_day.unwrap().resets_at,
        "2026-12-17T07:00:00Z"
    );
    assert_eq!(report.limits.hit, None);
    // No plan is known to this daemon: run-1's panes still count under
    // their recorded run, the worktree guess does not.
    assert_eq!(report.spend.plans[0].run_id, "run-1");
    assert_eq!(report.spend.estimate, ESTIMATE_NOTE);
    let first = &result["accounts"][0];
    assert!(first["spend"]["plans"][0]["api_usd_estimate"].is_number());
    assert_eq!(
        first["spend"]["cloud"],
        serde_json::json!({"measured": false})
    );
    let bad = daemon.handle_rpc(RpcRequest {
        jsonrpc: "2.0".into(),
        id: 2,
        method: "cmd".into(),
        params: Command::Usage {
            window: Some("month".into()),
        },
        trace_id: None,
        request_id: None,
    });
    assert!(bad.error.is_some());
    // The snapshot carries the slim part.
    let snapshot = daemon.snapshot().unwrap();
    let slim = snapshot.usage.expect("usage in the snapshot");
    assert_eq!(slim.accounts.len(), 1);
    assert_eq!(
        slim.accounts[0]
            .limits
            .five_hour
            .clone()
            .unwrap()
            .used_percentage,
        42.5
    );
    assert_eq!(slim.accounts[0].plans_five_hour[0].run_id, "run-1");
}

/// The session map survives what the journal may forget: a pane woken
/// fresh gets a new session, both stay its own.
#[test]
fn every_claude_session_of_a_pane_is_mapped_across_a_fresh_wake() {
    let dir = TempGuard::unique("usage-session-map");
    let mut daemon = Daemon::open(&dir.join("journal.db")).unwrap();
    let root = dir.join("plan");
    std::fs::create_dir_all(&root).unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: "plan".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let run = daemon.snapshot().unwrap().runs.last().unwrap().id.clone();
    let pane = PaneId("pane-orch".into());
    daemon
        .execute(Command::AgentSpawn {
            run_id: run.clone(),
            pane_id: pane.clone(),
            profile: AgentProfile {
                skip_permissions: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                name: "orchestrator".into(),
                binary: "claude".into(),
                args: Vec::new(),
                profile: String::new(),
                native_session: None,
                claude_account: None,
                claude_fork_from: None,
            },
        })
        .unwrap();
    let first = daemon.pane_agent(&pane).unwrap().expect("spawned");
    for _ in 0..200 {
        if daemon.last_output(&first).is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    daemon
        .execute(Command::PaneSleep {
            pane_id: pane.clone(),
        })
        .unwrap();
    daemon
        .execute(Command::PaneWake {
            pane_id: pane.clone(),
            fresh: true,
        })
        .unwrap();
    let second = daemon.pane_agent(&pane).unwrap().expect("woken");
    assert_ne!(first, second);
    let usage = dir.join("usage");
    let owners: Vec<SessionOwner> = std::fs::read_to_string(usage.join("sessions.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(owners.len(), 2, "{owners:?}");
    assert_ne!(owners[0].session, owners[1].session);
    for (owner, agent) in owners.iter().zip([&first, &second]) {
        assert_eq!(owner.run_id, run.0);
        assert_eq!(owner.pane_id, pane.0);
        assert_eq!(owner.role, "orchestrator");
        assert_eq!(&owner.agent_id, &agent.0);
        assert_eq!(owner.account, daemon.usage_account());
        assert!(sambl_harness_claude::valid_session_id(&owner.session));
    }
    // Both sessions' transcripts count for the one pane, also after the
    // journal is gone.
    let projects = dir.join("config").join("projects");
    let folder = projects.join("C--work-acme-web");
    std::fs::create_dir_all(&folder).unwrap();
    for (n, owner) in owners.iter().enumerate() {
        append(
            &folder.join(format!("{}.jsonl", owner.session)),
            &format!(
                "{}\n",
                assistant(
                    &format!("msg_{n}"),
                    now_ms() - MINUTE,
                    "claude-opus-5-5",
                    10,
                    10
                )
            ),
        );
    }
    let mut scanner = Scanner::open(&usage, &owners[0].account, true, Some(projects)).unwrap();
    let view = scanner.pass(now_ms(), None, false).unwrap();
    drop(daemon);
    let runs: HashMap<String, String> = HashMap::new();
    let spend = spend(Some(&view), &runs, Window::FiveHour);
    assert_eq!(spend.plans.len(), 1);
    assert_eq!(spend.plans[0].run_id, run.0);
    assert_eq!(spend.plans[0].panes.len(), 1);
    assert_eq!(
        spend.plans[0].panes[0].pane_id.as_deref(),
        Some("pane-orch")
    );
    assert_eq!(spend.plans[0].panes[0].tokens.output, 20);
    assert!((spend.plans[0].share - 1.0).abs() < 1e-9);
}

#[test]
fn accounts_are_keyed_by_their_config_folder() {
    assert_eq!(
        account_key("C:\\Users\\u\\.claude\\"),
        account_key("c:/users/u/.claude")
    );
    assert_ne!(account_key(ACCOUNT), account_key("C:/Users/u/.claude-work"));
    assert!(account_key(ACCOUNT).starts_with("acct-") && account_key(ACCOUNT).len() == 21);
    assert_eq!(near_limit_id(ACCOUNT, ACCOUNT), ATTENTION_USAGE_NEAR_LIMIT);
    assert_eq!(
        near_limit_id("C:/Users/u/.claude-work", ACCOUNT),
        format!(
            "usage-near-limit-{}",
            account_key("C:/Users/u/.claude-work")
        )
    );
}

/// A second account is a second entry: its own readings, store, panes and
/// near-limit item, never mixed into the first.
#[test]
fn a_second_account_is_a_second_entry() {
    let store = Store::new("accounts");
    let root = store.root();
    let other = "C:/Users/u/.claude-work";
    let now = now_ms();
    for (account, pane, agent, session, used) in [
        (ACCOUNT, "pane-1", "agent-1", SESSION_A, 30.0),
        (other, "pane-2", "agent-2", SESSION_B, 95.0),
    ] {
        record_session(
            &root,
            &SessionOwner {
                session: session.into(),
                run_id: "run-1".into(),
                pane_id: pane.into(),
                role: "worker".into(),
                agent_id: agent.into(),
                account: account.into(),
                at: now,
                ..SessionOwner::default()
            },
        )
        .unwrap();
        let dir = status_dir(&account_root(&root, account));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{agent}.json")),
            limits_json(Some((used, now + HOUR_MS)), None),
        )
        .unwrap();
    }
    let mut own = Scanner::open(&root, ACCOUNT, true, None).unwrap();
    let own_view = own.quick_view(now, None);
    let named = own.accounts();
    assert!(
        named.contains(other) && named.contains(ACCOUNT),
        "{named:?}"
    );
    let mut second = Scanner::open(&root, other, false, None).unwrap();
    let other_view = second.quick_view(now, None);
    assert_eq!(
        own_view.limits.five_hour.as_ref().unwrap().used_percentage,
        30.0
    );
    assert_eq!(
        other_view
            .limits
            .five_hour
            .as_ref()
            .unwrap()
            .used_percentage,
        95.0
    );
    assert_eq!(own_view.panes, HashSet::from(["pane-1".to_string()]));
    assert_eq!(other_view.panes, HashSet::from(["pane-2".to_string()]));

    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_clock(Arc::new(move || now));
    let mine = daemon.usage_account();
    let own_view = View {
        account: mine.clone(),
        ..own_view
    };
    daemon.set_usage_views(vec![own_view, other_view]);
    let report = daemon.usage_report(None).unwrap();
    let names: Vec<&str> = report.accounts.iter().map(|a| a.account.as_str()).collect();
    assert_eq!(names, [mine.as_str(), other]);
    assert_eq!(
        report.accounts[1]
            .limits
            .five_hour
            .as_ref()
            .unwrap()
            .used_percentage,
        95.0
    );
    // Only the second account is near its limit: its own item.
    daemon.usage_tick().unwrap();
    let items: Vec<AttentionItem> = daemon
        .journal
        .attention()
        .unwrap()
        .into_iter()
        .filter(|item| item.kind.as_deref() == Some(ATTENTION_USAGE_NEAR_LIMIT))
        .collect();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].id, near_limit_id(other, &mine));
    assert!(
        items[0].label.ends_with(&format!("({other})")),
        "{}",
        items[0].label
    );
}

fn limited_pane(id: &str, window: &str, at: u64, resets_at: u64) -> Pane {
    Pane {
        id: PaneId(id.into()),
        run_id: RunId("run-1".into()),
        title: "worker".into(),
        restart: None,
        sleeping: None,
        trust_accepted: None,
        usage_limit: Some(UsageLimit {
            window: window.into(),
            resets_at: Some(resets_at.to_string()),
            at: at.to_string(),
        }),
        account_move: None,
    }
}

/// A folder's `.claude.json` signed in to the fixture account `n` (zero
/// UUIDs), written `age_ms` ago.
fn signed_in(path: &Path, n: u32, age_ms: u64) {
    let text = serde_json::json!({
        "hasCompletedOnboarding": true,
        "oauthAccount": {
            "accountUuid": format!("00000000-0000-4000-8000-00000000000{n}"),
            "organizationUuid": format!("00000000-0000-4000-8000-0000000000f{n}")
        }
    })
    .to_string();
    std::fs::write(path, text).unwrap();
    let at = std::time::SystemTime::now() - std::time::Duration::from_millis(age_ms);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

#[test]
fn another_login_in_the_folder_starts_its_limits_fresh() {
    let store = Store::new("identity");
    let root = store.root();
    let config = store.dir.join("config").join(".claude.json");
    let now = now_ms();
    signed_in(&config, 1, 30 * MINUTE);
    status(
        &root,
        "agent-old",
        &limits_json(
            Some((100.0, now + HOUR_MS)),
            Some((100.0, now + 2 * WEEK_MS / 7)),
        ),
        20 * MINUTE,
    );
    let mut scanner = Scanner::open(&root, ACCOUNT, true, None).unwrap();
    scanner.watch_identity(config.clone());
    let view = scanner.quick_view(now, None);
    assert_eq!(view.fresh_since, 0, "the first login seen is no change");
    assert_eq!(
        view.limits.seven_day.as_ref().unwrap().used_percentage,
        100.0
    );
    let panes = [limited_pane(
        "pane-1",
        "seven_day",
        now - 15 * MINUTE,
        now + WEEK_MS / 7,
    )];
    assert!(limits(Some(&view), &panes, now).hit.is_some());

    // The user logs the same folder in to another account, 5 minutes ago.
    signed_in(&config, 2, 5 * MINUTE);
    let view = scanner.quick_view(now, None);
    assert!(view.fresh_since > now - 6 * MINUTE && view.fresh_since <= now - 4 * MINUTE);
    assert_eq!(
        view.limits,
        Limits::default(),
        "the old login's readings are gone"
    );
    let fresh = limits(Some(&view), &panes, now);
    assert_eq!(
        fresh.hit, None,
        "the old login's hit is not the folder's state"
    );

    // A reading after the change is the folder's, and it stays across a
    // reopen; the old file stays ignored.
    status(
        &root,
        "agent-new",
        &limits_json(None, Some((11.0, now + WEEK_MS))),
        0,
    );
    let view = scanner.quick_view(now, None);
    let week = view.limits.seven_day.clone().unwrap();
    assert_eq!(
        (week.used_percentage, week.agent_id.as_str()),
        (11.0, "agent-new")
    );
    assert_eq!(view.limits.five_hour, None);
    drop(scanner);
    let mut scanner = Scanner::open(&root, ACCOUNT, true, None).unwrap();
    scanner.watch_identity(config.clone());
    let reopened = scanner.quick_view(now, None);
    assert_eq!(reopened.fresh_since, view.fresh_since);
    assert_eq!(reopened.limits, view.limits);
    // A hit of the new login counts again.
    let new_hit = [limited_pane("pane-2", "five_hour", now, now + HOUR_MS)];
    assert_eq!(
        limits(Some(&reopened), &new_hit, now).hit.unwrap().pane,
        "pane-2"
    );

    // No account id (signed out): unknown, nothing changes.
    std::fs::write(&config, r#"{"hasCompletedOnboarding":true}"#).unwrap();
    let view = scanner.quick_view(now, None);
    assert_eq!(view.fresh_since, reopened.fresh_since);
    assert_eq!(view.limits, reopened.limits);
}

#[test]
fn a_hit_goes_with_a_lower_later_reading_of_its_window_or_its_reset() {
    let hit_at = NOW - 30 * MINUTE;
    let week_reset = NOW + 2 * 24 * HOUR_MS;
    let panes = [limited_pane("pane-1", "seven_day", hit_at, week_reset)];
    let view = |seven_day: Option<Reading>, five_hour: Option<Reading>| View {
        limits: Limits {
            five_hour,
            seven_day,
        },
        ..View::default()
    };
    let at = |used: f64, observed_at_ms: u64| {
        Some(Reading {
            used_percentage: used,
            resets_at_ms: NOW + 7 * 24 * HOUR_MS,
            observed_at_ms,
            agent_id: "agent-1".into(),
        })
    };
    // A later reading of the same window below 100%: dropped.
    let later = view(at(11.0, NOW - MINUTE), None);
    assert_eq!(limits(Some(&later), &panes, NOW).hit, None);
    // An earlier reading, a later one still at 100%, or a lower one of
    // the other window: the hit holds.
    for still in [
        view(at(11.0, hit_at - MINUTE), None),
        view(at(100.0, NOW - MINUTE), None),
        view(None, at(11.0, NOW - MINUTE)),
    ] {
        let hit = limits(Some(&still), &panes, NOW)
            .hit
            .expect("the hit holds");
        assert_eq!(
            (hit.kind.as_str(), hit.resets_at),
            ("seven_day", Some(cu::ms_to_iso(week_reset)))
        );
    }
    // Its reset passed: dropped, with or without a view.
    assert_eq!(
        limits(Some(&view(None, None)), &panes, week_reset).hit,
        None
    );
    assert_eq!(limits(None, &panes, week_reset + 1).hit, None);
    // An older hit behind a dropped newer one still shows.
    let both = [
        limited_pane("pane-old", "five_hour", hit_at - MINUTE, NOW + HOUR_MS),
        panes[0].clone(),
    ];
    assert_eq!(
        limits(Some(&later), &both, NOW).hit.unwrap().pane,
        "pane-old"
    );
}
