//! Switching Claude accounts at a limit (`account_switch`): the room and
//! pick rules alone, then clock-driven with fake usage readings and hits,
//! the fake `claude` and temp config folders: never the user's `~/.claude`,
//! never a login, never a real agent.

use super::*;
use crate::account_move::{ACCOUNT_MOVED_MESSAGE, MOVE_SETTLE_MS};
use crate::usage::{Limits, Reading};
use crate::*;
use sambl_natives::scratch::TempGuard;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const START: u64 = 1_800_000_000_000;
const HOUR: u64 = 3_600_000;

fn account(id: &str, enabled: bool) -> ClaudeAccount {
    ClaudeAccount {
        id: id.into(),
        label: id.to_uppercase(),
        config_dir: Some(format!("C:/folders/{id}")),
        enabled,
        added_at: "1".into(),
        enable_when_ready: false,
        cloud_ready: None,
    }
}

fn reading(pct: f64, resets_at_ms: u64, observed_at_ms: u64) -> Reading {
    Reading {
        used_percentage: pct,
        resets_at_ms,
        observed_at_ms,
        agent_id: "agent-1".into(),
    }
}

fn view(five_hour: Option<Reading>, seven_day: Option<Reading>) -> View {
    View {
        account: "C:/folders/x".into(),
        limits: Limits {
            five_hour,
            seven_day,
        },
        ..View::default()
    }
}

fn hit(window: &str, resets_at: Option<u64>, at: u64) -> UsageLimit {
    UsageLimit {
        window: window.into(),
        resets_at: resets_at.map(|at| at.to_string()),
        at: at.to_string(),
    }
}

const DEFAULT: (f64, f64) = (97.0, 97.0);

#[test]
fn room_counts_switch_thresholds_hits_and_unknown_readings() {
    let now = START;
    let work = account("work", true);
    let room = |view: Option<&View>, hits: &[&UsageLimit], thresholds| {
        room_of(&work, true, view, hits, thresholds, now)
    };
    // Below the default 97 %: room, known.
    let below = view(Some(reading(96.9, now + HOUR, now - 1)), None);
    assert_eq!(room(Some(&below), &[], DEFAULT), Room::Free { known: true });
    // At 97 %: past the switch threshold, not hit.
    let at = view(Some(reading(97.0, now + HOUR, now - 1)), None);
    assert!(matches!(
        room(Some(&at), &[], DEFAULT),
        Room::Past {
            window: "five_hour",
            ..
        }
    ));
    // The weekly window has its own threshold.
    let weekly = view(
        Some(reading(10.0, now + HOUR, now - 1)),
        Some(reading(85.0, now + 50 * HOUR, now - 1)),
    );
    assert_eq!(
        room(Some(&weekly), &[], DEFAULT),
        Room::Free { known: true }
    );
    assert!(matches!(
        room(Some(&weekly), &[], (97.0, 80.0)),
        Room::Past {
            window: "seven_day",
            five_hour,
            ..
        } if five_hour == 10.0
    ));
    // A changed 5-hour setting.
    let mid = view(Some(reading(85.0, now + HOUR, now - 1)), None);
    assert_eq!(room(Some(&mid), &[], DEFAULT), Room::Free { known: true });
    assert!(room(Some(&mid), &[], (80.0, 97.0)).out());
    // Reset or missing readings: room, unknown.
    let reset = view(Some(reading(99.0, now - 1, now - HOUR)), None);
    assert_eq!(
        room(Some(&reset), &[], DEFAULT),
        Room::Free { known: false }
    );
    assert_eq!(room(None, &[], DEFAULT), Room::Free { known: false });
    // A hit with its reset ahead; one whose reset passed is over.
    let ahead = hit("five_hour", Some(now + HOUR), now - 10);
    assert_eq!(
        room(None, &[&ahead], DEFAULT),
        Room::Hit {
            window: "five_hour".into(),
            until: now + HOUR,
            resets_at: Some(now + HOUR),
        }
    );
    let passed = hit("five_hour", Some(now - 1), now - HOUR);
    assert_eq!(room(None, &[&passed], DEFAULT), Room::Free { known: false });
    // A later reading of its window below 100 % drops the hit
    // (`usage::hit_holds`), never a raw pane record.
    let lower = view(Some(reading(40.0, now + HOUR, now - 5)), None);
    assert_eq!(
        room(Some(&lower), &[&ahead], DEFAULT),
        Room::Free { known: true }
    );
    // A hit of unknown reset counts for 5 hours at most.
    let unknown = hit("five_hour", None, now - HOUR);
    assert!(matches!(room(None, &[&unknown], DEFAULT), Room::Hit { .. }));
    let old = hit("five_hour", None, now - 6 * HOUR);
    assert_eq!(room(None, &[&old], DEFAULT), Room::Free { known: false });
    // Disabled or not set up: never picked.
    assert_eq!(
        room_of(&account("off", false), true, None, &[], DEFAULT, now),
        Room::Unusable
    );
    assert_eq!(
        room_of(&work, false, None, &[], DEFAULT, now),
        Room::Unusable
    );
}

fn rooms(list: &[(&str, Room)]) -> Vec<AccountRoom> {
    list.iter()
        .map(|(id, room)| AccountRoom {
            account: account(id, true),
            room: room.clone(),
        })
        .collect()
}

fn past(five_hour: f64) -> Room {
    Room::Past {
        window: "five_hour",
        pct: five_hour,
        resets_at: START + HOUR,
        five_hour,
    }
}

fn hit_until(until: u64) -> Room {
    Room::Hit {
        window: "five_hour".into(),
        until,
        resets_at: Some(until),
    }
}

fn on(id: &str) -> Pick {
    Pick::On(account(id, true).reference())
}

#[test]
fn the_pick_prefers_room_then_known_room_then_the_lowest_reading() {
    let free = Room::Free { known: true };
    let unknown = Room::Free { known: false };
    let main = account("main", true);
    let work = account("work", true);
    // The preferred account with room, also with unknown readings.
    let list = rooms(&[("main", unknown.clone()), ("work", free.clone())]);
    assert_eq!(pick(&list, &main, false), on("main"));
    // Out: the next with room in registry order, known before unknown.
    let list = rooms(&[
        ("main", past(98.0)),
        ("home", unknown.clone()),
        ("work", free.clone()),
    ]);
    assert_eq!(pick(&list, &main, false), on("work"));
    let list = rooms(&[("main", hit_until(START + HOUR)), ("home", unknown.clone())]);
    assert_eq!(pick(&list, &main, false), on("home"));
    // Only past a threshold, not hit: the lowest 5-hour reading.
    let list = rooms(&[
        ("main", past(99.0)),
        ("work", past(97.5)),
        ("home", hit_until(START + HOUR)),
    ]);
    assert_eq!(pick(&list, &main, false), on("work"));
    // Not set up or disabled accounts are never picked.
    let list = rooms(&[("main", hit_until(START + HOUR)), ("work", Room::Unusable)]);
    assert_eq!(
        pick(&list, &main, false),
        Pick::Held {
            until: Some(START + HOUR)
        }
    );
    // Every account hit: held until the first reset.
    let list = rooms(&[
        ("main", hit_until(START + 3 * HOUR)),
        ("work", hit_until(START + HOUR)),
    ]);
    assert_eq!(
        pick(&list, &work, false),
        Pick::Held {
            until: Some(START + HOUR)
        }
    );
    // Nothing usable at all: the preferred (its readiness gate says why).
    let list = rooms(&[("main", Room::Unusable)]);
    assert_eq!(pick(&list, &main, false), on("main"));
    // A preferred account that is not set up keeps its start (it waits for
    // setup, with its login brief): switching is for limits.
    let list = rooms(&[
        ("work", Room::Unusable),
        ("main", Room::Free { known: true }),
    ]);
    assert_eq!(pick(&list, &work, false), on("work"));
    // "Stay on this account": never elsewhere, held while it is hit.
    let list = rooms(&[("main", past(99.0)), ("work", free.clone())]);
    assert_eq!(pick(&list, &main, true), on("main"));
    let list = rooms(&[("main", hit_until(START + HOUR)), ("work", free)]);
    assert_eq!(
        pick(&list, &main, true),
        Pick::Held {
            until: Some(START + HOUR)
        }
    );
}

fn switched(name: &str, to: &str, worker: bool) -> Switched {
    Switched {
        pane_id: name.into(),
        name: name.into(),
        to: to.into(),
        worker,
    }
}

#[test]
fn item_labels_count_and_name_what_moved_and_what_waits() {
    assert_eq!(
        switched_label(
            "Work",
            "is at its 5-hour limit (resets 4pm)",
            &[
                switched("worker (Plan A)", "Personal", true),
                switched("orchestrator (Plan A)", "Personal", false),
                switched("worker (Plan B)", "Personal", true),
            ],
            &[switched("worker (Plan C)", "Personal", true)],
        ),
        "Work is at its 5-hour limit (resets 4pm): 3 agents moved to Personal, 1 new worker started there (worker (Plan A), orchestrator (Plan A), worker (Plan B), worker (Plan C))"
    );
    assert_eq!(
        switched_label(
            "Main",
            "is at 98% of its weekly limit (resets Dec 17, 7am)",
            &[],
            &[
                switched("a", "Second", true),
                switched("b", "Third", true)
            ],
        ),
        "Main is at 98% of its weekly limit (resets Dec 17, 7am): 2 new workers started on Second and Third (a, b)"
    );
    let many: Vec<Switched> = (0..8)
        .map(|n| switched(&format!("w{n}"), "Second", true))
        .collect();
    assert!(switched_label("Main", "is at its 5-hour limit", &many, &[])
        .ends_with(": 8 workers moved to Second (w0, w1, w2, w3, w4, w5 and 2 more)"));
    assert_eq!(
        all_limited_label(3, true, Some("4pm"), Some("Work")),
        "Every Claude account is at its limit: 3 workers wait until 4pm (Work resets first)"
    );
    assert_eq!(
        all_limited_label(1, false, Some("4pm"), None),
        "Every Claude account is at its limit: 1 agent waits until 4pm"
    );
    assert_eq!(
        all_limited_label(0, true, None, None),
        "Every Claude account is at its limit: new Claude work waits for a reset"
    );
}

// --- With the daemon -----------------------------------------------------

struct Fixture {
    dir: TempGuard,
    daemon: Daemon,
    clock: Arc<AtomicU64>,
    default: PathBuf,
    second: PathBuf,
    run_id: RunId,
    cwd: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = TempGuard::unique(&format!("account-switch-{tag}"));
        let default = dir.join("default-config");
        let second = dir.join("second-config");
        let third = dir.join("third-config");
        let cwd = dir.join("plan");
        for folder in [&default, &second, &third, &cwd] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(cwd.join("sambl-fake-config-dir.txt"), "").unwrap();
        std::fs::write(cwd.join("sambl-fake-args.txt"), "").unwrap();
        // Set up and signed in, as far as Sambl reads (`claude_setup`);
        // the third folder is not.
        std::fs::write(
            second.join(".claude.json"),
            r#"{"hasCompletedOnboarding":true,"oauthAccount":{"emailAddress":"second@example.test"}}"#,
        )
        .unwrap();
        let mut f = Self {
            daemon: Daemon::in_memory().unwrap(),
            dir,
            clock: Arc::new(AtomicU64::new(START)),
            default,
            second,
            run_id: RunId(String::new()),
            cwd,
        };
        f.daemon = Daemon::open(&f.dir.join("journal.db")).unwrap();
        f.daemon.claude_config = Some(f.default.clone());
        let clock = Arc::clone(&f.clock);
        f.daemon
            .set_clock(Arc::new(move || clock.load(Ordering::SeqCst)));
        f.daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: "Plan A".into(),
                root: f.cwd.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        f.run_id = f.daemon.snapshot().unwrap().runs.last().unwrap().id.clone();
        let registered = |id: &str, label: &str, dir: &Path| ClaudeAccount {
            id: id.into(),
            label: label.into(),
            config_dir: Some(dir.to_string_lossy().into_owned()),
            enabled: true,
            added_at: "1".into(),
            enable_when_ready: false,
            cloud_ready: None,
        };
        let before = f.daemon.journal.global_settings().unwrap();
        f.daemon
            .journal
            .append(&Event::GlobalSettingsChanged {
                settings: GlobalSettings {
                    claude_accounts: vec![
                        ClaudeAccount::main(),
                        registered("second", "Second", &f.second),
                        registered("third", "Third", &third),
                    ],
                    ..before
                },
            })
            .unwrap();
        f
    }

    fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    fn now(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }

    /// One switch tick, a tick's time after the last.
    fn tick(&mut self) {
        self.advance(15_000);
        self.daemon.check_usage_limits().unwrap();
        self.daemon.check_account_switch().unwrap();
    }

    fn second_account(&self) -> ClaudeAccountRef {
        ClaudeAccountRef {
            id: "second".into(),
            config_dir: Some(self.second.to_string_lossy().into_owned()),
        }
    }

    /// The usage readings of the default account (5-hour `pct`).
    fn main_at(&mut self, pct: f64) {
        let account = self.daemon.usage_account_of(None);
        let now = self.now();
        self.daemon.set_usage_views(vec![View {
            account,
            limits: Limits {
                five_hour: Some(reading(pct, now + 2 * HOUR, now)),
                seven_day: None,
            },
            ..View::default()
        }]);
    }

    fn set_switch_at(&mut self, five_hour: Option<u8>) {
        let settings = self.daemon.journal.global_settings().unwrap();
        self.daemon
            .execute(Command::SettingsSet {
                settings: GlobalSettings {
                    claude_switch_at_five_hour_pct: five_hour,
                    ..settings
                },
            })
            .unwrap();
    }

    /// A transcript for `session` under `config`, as Claude Code writes it.
    fn transcript(config: &Path, session: &str) -> PathBuf {
        let project = config.join("projects").join("C--plan");
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join(format!("{session}.jsonl"));
        std::fs::write(&file, "{\"type\":\"user\"}\n").unwrap();
        file
    }

    /// Launch `pane` as a resume of a new conversation on `account` (the
    /// default one for `None`).
    fn resume_on(&mut self, pane: &str, account: Option<ClaudeAccountRef>) -> AgentId {
        let session = sambl_harness_claude::new_session_id();
        let folder = match &account {
            Some(account) => PathBuf::from(account.config_dir.clone().unwrap()),
            None => self.default.clone(),
        };
        Self::transcript(&folder, &session);
        let profile = AgentProfile {
            name: "agent".into(),
            binary: "claude".into(),
            args: Vec::new(),
            profile: String::new(),
            native_session: Some(NativeSessionRef {
                version: 1,
                provider: sambl_harness_claude::PROVIDER.into(),
                value: session.clone(),
            }),
            skip_permissions: None,
            permission_mode: None,
            allowed_tools: Vec::new(),
            claude_account: account,
            claude_fork_from: None,
        };
        self.daemon
            .spawn_session(
                self.run_id.clone(),
                PaneId(pane.into()),
                pane.into(),
                profile,
                "claude".into(),
                vec!["--resume".into(), session],
                self.cwd.to_string_lossy().into_owned(),
                80,
                24,
                false,
                None,
            )
            .unwrap();
        self.agent(pane)
    }

    /// A fresh Claude start in `pane` (its account is picked).
    fn start_fresh(&mut self, pane: &str) -> Result<u64, DaemonError> {
        let profile = AgentProfile {
            name: "agent".into(),
            binary: "claude".into(),
            args: Vec::new(),
            profile: String::new(),
            native_session: None,
            skip_permissions: None,
            permission_mode: None,
            allowed_tools: Vec::new(),
            claude_account: None,
            claude_fork_from: None,
        };
        self.daemon.spawn_session(
            self.run_id.clone(),
            PaneId(pane.into()),
            pane.into(),
            profile,
            "claude".into(),
            Vec::new(),
            self.cwd.to_string_lossy().into_owned(),
            80,
            24,
            false,
            None,
        )
    }

    fn agent(&self, pane: &str) -> AgentId {
        self.daemon
            .pane_agent(&PaneId(pane.into()))
            .unwrap()
            .expect("a live agent")
    }

    fn pane(&self, pane: &str) -> Pane {
        self.daemon
            .journal
            .pane(&PaneId(pane.into()))
            .unwrap()
            .unwrap()
    }

    /// The account `pane` runs on (`main` for the default one).
    fn account_of(&self, pane: &str) -> String {
        self.pane(pane)
            .restart
            .unwrap()
            .profile
            .claude_account
            .map_or_else(|| MAIN_CLAUDE_ACCOUNT.to_string(), |account| account.id)
    }

    /// The turn of `agent` ended (`stop`, or `limit` with a 5-hour hit
    /// that resets at `resets_at`).
    fn turn_end(&mut self, agent: &AgentId, event: &str, resets_at: u64) {
        self.daemon
            .execute(Command::AgentWaiting {
                run_id: self.run_id.clone(),
                agent_id: agent.clone(),
                attempt_id: None,
                event: event.into(),
                message: "TL;DR: done.".into(),
                context_tokens: None,
                limit: (event == "limit").then(|| UsageLimit {
                    window: "five_hour".into(),
                    resets_at: Some(resets_at.to_string()),
                    at: String::new(),
                }),
                error: None,
            })
            .unwrap();
    }

    fn busy(&mut self, agent: &AgentId, pane: &str) {
        self.daemon.set_activity(
            agent,
            &PaneId(pane.into()),
            crate::activity::Activity::Working,
        );
    }

    /// Pump the wakes past the turn-end settle time: waiting moves go.
    fn settle(&mut self) {
        self.advance(MOVE_SETTLE_MS);
        self.daemon.pump_wakes().unwrap();
    }

    fn attention(&self, id: &str) -> Option<String> {
        self.daemon
            .journal
            .attention()
            .unwrap()
            .into_iter()
            .find(|item| item.id == id)
            .map(|item| item.label)
    }

    fn moves(&self) -> usize {
        self.daemon
            .read_after(0, 100_000)
            .unwrap()
            .into_iter()
            .filter(|sequenced| matches!(sequenced.event, Event::PaneAccountMoved { .. }))
            .count()
    }

    fn moved_notes(&self) -> Vec<OrchestrationMessage> {
        self.daemon
            .journal
            .messages_of_run(&self.run_id)
            .unwrap()
            .into_iter()
            .filter(|message| message.message_type == ACCOUNT_MOVED_MESSAGE)
            .collect()
    }

    /// Each launch's `CLAUDE_CONFIG_DIR` once there are `n`.
    fn launch_dirs(&self, n: usize) -> Vec<String> {
        let started = Instant::now();
        loop {
            let dirs: Vec<String> =
                std::fs::read_to_string(self.cwd.join("sambl-fake-config-dir-seen.txt"))
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_string)
                    .collect();
            if dirs.len() >= n {
                return dirs;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "{dirs:?}");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn set_stay(&mut self, stay: bool) {
        let run = self.daemon.journal.run(&self.run_id).unwrap().unwrap();
        self.daemon
            .execute(Command::RunSetSettings {
                run_id: self.run_id.clone(),
                settings: PlanSettings {
                    claude_stay_on_account: stay,
                    ..run.settings
                },
            })
            .unwrap();
    }
}

fn switched_main() -> String {
    switched_id(MAIN_CLAUDE_ACCOUNT)
}

/// Crossing the default 97 % moves an idle pane at its safe point with the
/// carry-over, raises one switched item naming it, and the item ends (the
/// pane staying where it is) once the account has room again.
#[test]
fn crossing_the_default_threshold_moves_an_idle_pane_and_ends_with_room() {
    let mut f = Fixture::new("threshold");
    let agent = f.resume_on("pane-a", None);
    f.launch_dirs(1);
    f.turn_end(&agent, "stop", 0);
    f.main_at(96.0);
    f.tick();
    f.settle();
    assert_eq!(f.pane("pane-a").account_move, None, "below 97 %: stays");
    assert_eq!(f.moves(), 0);

    f.main_at(97.0);
    f.tick();
    let pending = f.pane("pane-a").account_move.expect("an automatic move");
    assert!(pending.auto);
    assert_eq!(pending.to, f.second_account());
    f.settle();

    assert_eq!(f.launch_dirs(2)[1], f.second.to_string_lossy());
    assert_eq!(f.account_of("pane-a"), "second");
    assert_eq!(f.moves(), 1);
    assert_eq!(f.moved_notes().len(), 1);
    let label = f.attention(&switched_main()).expect("a switched item");
    assert!(
        label.starts_with("Main is at 97% of its 5-hour limit (resets "),
        "{label}"
    );
    assert!(
        label.ends_with(": 1 agent moved to Second (pane-a (Plan A))"),
        "{label}"
    );

    // Room again: the item ends; nothing moves back.
    f.main_at(20.0);
    f.tick();
    f.settle();
    assert_eq!(f.attention(&switched_main()), None);
    assert_eq!(f.account_of("pane-a"), "second");
    assert_eq!(f.pane("pane-a").account_move, None);
    assert_eq!(f.moves(), 1);
}

/// The switch thresholds are settings: at 80 % an 85 % reading moves the
/// pane; at the default it does not.
#[test]
fn a_changed_threshold_setting_moves_earlier() {
    let mut f = Fixture::new("setting");
    let agent = f.resume_on("pane-c", None);
    f.launch_dirs(1);
    f.turn_end(&agent, "stop", 0);
    f.main_at(85.0);
    f.tick();
    assert_eq!(f.pane("pane-c").account_move, None);

    f.set_switch_at(Some(80));
    assert_eq!(
        f.daemon
            .journal
            .global_settings()
            .unwrap()
            .claude_switch_at(),
        (80.0, 97.0)
    );
    f.tick();
    f.settle();
    assert_eq!(f.launch_dirs(2)[1], f.second.to_string_lossy());
    assert_eq!(f.account_of("pane-c"), "second");
}

/// A limit hit triggers the pick: the limit-stopped pane moves, the old
/// account's hit leaves the pane, the agent continues the interrupted
/// task, and the account stays hit for fresh starts after its panes left.
#[test]
fn a_hit_moves_the_limit_stopped_pane_and_steers_fresh_starts() {
    let mut f = Fixture::new("hit");
    let agent = f.resume_on("pane-h", None);
    f.launch_dirs(1);
    let resets = f.now() + HOUR;
    f.turn_end(&agent, "limit", resets);
    assert!(f.pane("pane-h").usage_limit.is_some());
    f.tick();
    f.settle();

    assert_eq!(f.launch_dirs(2)[1], f.second.to_string_lossy());
    assert_eq!(
        f.pane("pane-h").usage_limit,
        None,
        "Main's hit is not Second's"
    );
    let notes = f.moved_notes();
    assert!(
        notes[0].body.contains("continue the interrupted task"),
        "{}",
        notes[0].body
    );

    // Main is still at its limit: a fresh start goes to Second.
    f.tick();
    f.start_fresh("pane-new").unwrap();
    assert_eq!(f.launch_dirs(3)[2], f.second.to_string_lossy());
    assert_eq!(f.account_of("pane-new"), "second");
    let label = f.attention(&switched_main()).expect("a switched item");
    assert!(
        label.starts_with("Main is at its 5-hour limit (resets "),
        "{label}"
    );
    assert!(
        label.contains(": 1 agent moved to Second, 1 new agent started there (pane-h (Plan A), pane-new (Plan A))"),
        "{label}"
    );
    let items = f
        .daemon
        .journal
        .attention()
        .unwrap()
        .into_iter()
        .filter(|item| item.kind.as_deref() == Some(ATTENTION_CLAUDE_ACCOUNT_SWITCHED))
        .count();
    assert_eq!(items, 1, "one item per episode, updated in place");

    // Past the reset: Main has room again, the item ends.
    f.advance(HOUR);
    f.tick();
    assert_eq!(f.attention(&switched_main()), None);
    f.start_fresh("pane-later").unwrap();
    assert_ne!(
        f.launch_dirs(4)[3],
        f.second.to_string_lossy(),
        "the default account"
    );
}

/// A busy pane moves only after its turn ends; a sleeping one at its wake.
#[test]
fn busy_panes_move_after_their_turn_and_sleeping_ones_at_their_wake() {
    let mut f = Fixture::new("busy-sleep");
    let busy = f.resume_on("pane-b", None);
    f.resume_on("pane-s", None);
    f.launch_dirs(2);
    f.busy(&busy, "pane-b");
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-s".into()),
        })
        .unwrap();

    f.main_at(99.0);
    f.tick();
    assert!(f
        .pane("pane-b")
        .account_move
        .is_some_and(|pending| pending.auto));
    assert!(f
        .pane("pane-s")
        .account_move
        .is_some_and(|pending| pending.auto));
    f.settle();
    assert_eq!(f.moves(), 0, "never mid-turn, never asleep");
    assert_eq!(f.account_of("pane-b"), "main");

    f.turn_end(&busy, "stop", 0);
    f.settle();
    assert_eq!(f.launch_dirs(3)[2], f.second.to_string_lossy());
    assert_eq!(f.account_of("pane-b"), "second");
    assert!(f.pane("pane-s").sleeping.is_some());

    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-s".into()),
            fresh: false,
        })
        .unwrap();
    assert_eq!(f.launch_dirs(4)[3], f.second.to_string_lossy());
    assert_eq!(f.account_of("pane-s"), "second");
    assert_eq!(f.moves(), 2);
    let label = f.attention(&switched_main()).unwrap();
    assert!(label.contains(": 2 agents moved to Second"), "{label}");
}

/// A plan with "Stay on this account" never moves: its panes wait for the
/// reset, and its fresh starts are held while the account is hit.
#[test]
fn stay_on_this_account_holds_the_plan_on_its_account() {
    let mut f = Fixture::new("stay");
    f.set_stay(true);
    let agent = f.resume_on("pane-k", None);
    f.launch_dirs(1);
    let resets = f.now() + HOUR;
    f.turn_end(&agent, "limit", resets);
    f.tick();
    f.settle();
    assert_eq!(f.pane("pane-k").account_move, None);
    assert_eq!(f.moves(), 0);
    let held = f.start_fresh("pane-k2").unwrap_err().to_string();
    assert!(held.contains(LIMIT_WAIT), "{held}");
}

/// Every account hit: nothing moves, fresh starts and worker starts are
/// held with a wait reason, one all-limited item counts what waits; at the
/// first reset it clears and starts go again.
#[test]
fn all_accounts_hit_holds_starts_until_the_first_reset() {
    let mut f = Fixture::new("all-hit");
    let on_main = f.resume_on("pane-m", None);
    let second = f.second_account();
    let on_second = f.resume_on("pane-2", Some(second));
    f.launch_dirs(2);
    let first = f.now() + HOUR;
    f.turn_end(&on_main, "limit", first + HOUR);
    f.turn_end(&on_second, "limit", first);
    f.tick();
    f.settle();
    assert_eq!(f.moves(), 0, "nowhere to go");
    assert_eq!(f.pane("pane-m").account_move, None);
    assert_eq!(f.pane("pane-2").account_move, None);

    let held = f.start_fresh("pane-new").unwrap_err().to_string();
    assert!(held.contains(LIMIT_WAIT), "{held}");
    // Its workers run Claude Code.
    let run = f.daemon.journal.run(&f.run_id).unwrap().unwrap();
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: f.run_id.clone(),
            settings: PlanSettings {
                agent_cli: Some(AgentCli::Claude),
                ..run.settings
            },
        })
        .unwrap();
    let run = f.daemon.journal.run(&f.run_id).unwrap().unwrap();
    let wait = f.daemon.claude_account_wait_reason(&run).unwrap();
    assert!(
        wait.as_deref()
            .is_some_and(|wait| wait.starts_with(LIMIT_WAIT)),
        "{wait:?}"
    );
    let label = f
        .attention(ATTENTION_CLAUDE_ACCOUNTS_ALL_LIMITED)
        .expect("the all-limited item");
    assert!(
        label.starts_with("Every Claude account is at its limit: 2 agents wait until "),
        "{label}"
    );
    assert!(label.ends_with("(Second resets first)"), "{label}");

    // Second resets first: the item clears and a start goes there.
    f.advance(HOUR);
    f.tick();
    assert_eq!(f.attention(ATTENTION_CLAUDE_ACCOUNTS_ALL_LIMITED), None);
    assert_eq!(f.daemon.claude_account_wait_reason(&run).unwrap(), None);
    f.start_fresh("pane-new").unwrap();
    assert_eq!(f.launch_dirs(3)[2], f.second.to_string_lossy());
    // And Main's limit-stopped pane moves there now.
    f.settle();
    assert_eq!(f.account_of("pane-m"), "second");
}

/// A waiting automatic move whose target has no room by the wake is called
/// off (the pane wakes where it is and waits for the reset); a move the
/// user asked for keeps its target, says why it waits, and the wake goes
/// on in the old account instead of failing on the gate.
#[test]
fn waiting_moves_are_picked_again_or_wait_with_a_reason() {
    let mut f = Fixture::new("repick");
    f.resume_on("pane-s", None);
    f.resume_on("pane-u", None);
    f.launch_dirs(2);
    for pane in ["pane-s", "pane-u"] {
        f.daemon
            .execute(Command::PaneSleep {
                pane_id: PaneId(pane.into()),
            })
            .unwrap();
    }
    f.main_at(99.0);
    f.tick();
    assert!(f
        .pane("pane-s")
        .account_move
        .is_some_and(|pending| pending.auto));
    // The user moves the other one by hand.
    f.daemon
        .execute(Command::PaneMoveAccount {
            pane_id: PaneId("pane-u".into()),
            account_id: "second".into(),
        })
        .unwrap();
    assert!(f
        .pane("pane-u")
        .account_move
        .is_some_and(|pending| !pending.auto));

    // Second is turned off before either wakes.
    f.daemon
        .execute(Command::ClaudeAccountEdit {
            account_id: "second".into(),
            label: None,
            enabled: Some(false),
            cloud_ready: None,
        })
        .unwrap();
    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-s".into()),
            fresh: false,
        })
        .unwrap();
    assert_ne!(
        f.launch_dirs(3)[2],
        f.second.to_string_lossy(),
        "the default account"
    );
    assert_eq!(
        f.account_of("pane-s"),
        "main",
        "stays: nothing else has room"
    );
    assert_eq!(f.pane("pane-s").account_move, None);

    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-u".into()),
            fresh: false,
        })
        .unwrap();
    assert_ne!(
        f.launch_dirs(4)[3],
        f.second.to_string_lossy(),
        "the default account"
    );
    assert_eq!(f.account_of("pane-u"), "main");
    let pending = f
        .pane("pane-u")
        .account_move
        .expect("the user's move waits");
    assert_eq!(pending.to.id, "second");
    assert!(
        pending
            .waits
            .as_deref()
            .is_some_and(|why| why.contains("disabled")),
        "{pending:?}"
    );
    assert_eq!(f.moves(), 0);
}

/// A pane's recorded hit clears once it no longer holds (a later, lower
/// reading of its window), with its attention item.
#[test]
fn a_pane_hit_that_no_longer_holds_is_cleared() {
    let mut f = Fixture::new("stale-hit");
    f.set_stay(true);
    let agent = f.resume_on("pane-x", None);
    f.launch_dirs(1);
    let resets = f.now() + 2 * HOUR;
    f.turn_end(&agent, "limit", resets);
    let id = usage_limit_attention_id(&PaneId("pane-x".into()));
    assert!(f.attention(&id).is_some());
    f.tick();
    assert!(f.pane("pane-x").usage_limit.is_some(), "still holds");

    f.advance(60_000);
    f.main_at(40.0);
    f.tick();
    assert_eq!(f.pane("pane-x").usage_limit, None);
    assert_eq!(f.attention(&id), None);
}
