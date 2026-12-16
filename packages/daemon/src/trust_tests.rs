//! Claude Code's folder trust prompt, answered by the daemon (`trust`).
//! The fake `claude` from `sambl-test-fakes` draws the prompt when its
//! folder holds `sambl-fake-trust.txt`, reads keys raw and logs them to
//! `sambl-fake-trust-keys.txt`; the tests also record every byte the
//! daemon writes into the pane. Never a real agent.

use crate::*;
use sambl_natives::scratch::TempGuard;
use std::time::{Duration, Instant};

/// Records what the daemon types into a pane and passes it on.
#[derive(Clone)]
pub(crate) struct Tee(
    Arc<Mutex<Vec<u8>>>,
    Arc<Mutex<Box<dyn std::io::Write + Send>>>,
);

impl std::io::Write for Tee {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        self.1.lock().unwrap().write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.1.lock().unwrap().flush()
    }
}

pub(crate) struct Fixture {
    pub(crate) daemon: Daemon,
    /// After the daemon, so its journal is closed before the folder goes.
    pub(crate) dir: TempGuard,
}

impl Fixture {
    pub(crate) fn new(tag: &str) -> Self {
        let dir = TempGuard::unique(&format!("trust-{tag}"));
        let daemon = Daemon::open(&dir.join("journal.db")).unwrap();
        Self { dir, daemon }
    }

    /// A plan whose root is `dir/<name>`, with the fake set to show the
    /// trust prompt there in `mode`.
    pub(crate) fn plan(&mut self, name: &str, mode: &str) -> (RunId, PathBuf) {
        let root = self.dir.join(name);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("sambl-fake-trust.txt"), mode).unwrap();
        self.daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: name.into(),
                root: root.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        let run = self
            .daemon
            .snapshot()
            .unwrap()
            .runs
            .last()
            .unwrap()
            .id
            .clone();
        (run, root)
    }

    fn claude() -> AgentProfile {
        AgentProfile {
            skip_permissions: None,
            permission_mode: None,
            allowed_tools: Vec::new(),
            name: "claude".into(),
            binary: "claude".into(),
            args: Vec::new(),
            profile: String::new(),
            native_session: None,
            claude_account: None,
            claude_fork_from: None,
        }
    }

    /// Start the fake Claude in `pane` (in the plan's root) and record what
    /// the daemon types into it.
    pub(crate) fn spawn(&mut self, run_id: &RunId, pane: &str) -> (AgentId, Tee) {
        self.daemon
            .execute(Command::AgentSpawn {
                run_id: run_id.clone(),
                pane_id: PaneId(pane.into()),
                profile: Self::claude(),
            })
            .unwrap();
        self.tee(pane)
    }

    pub(crate) fn tee(&mut self, pane: &str) -> (AgentId, Tee) {
        let agent = self
            .daemon
            .pane_agent(&PaneId(pane.into()))
            .unwrap()
            .expect("spawned agent is live");
        let pty = Arc::clone(&self.daemon.ptys[&agent.0]);
        let mut writer = pty.write.lock().unwrap();
        let real = std::mem::replace(&mut *writer, Box::new(std::io::sink()));
        let tee = Tee(Arc::default(), Arc::new(Mutex::new(real)));
        *writer = Box::new(tee.clone());
        drop(writer);
        (agent, tee)
    }

    pub(crate) fn screen(&self, agent: &AgentId) -> String {
        screen::visible(&self.daemon.output(agent), 80, 24)
    }

    /// Pump the daemon until `done`, or fail naming `what`.
    pub(crate) fn pump_until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            self.daemon.pump_wakes().unwrap();
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        panic!("timed out waiting for {what}");
    }

    /// Keep pumping a while, so a wrong extra key would show.
    pub(crate) fn pump_for(&mut self, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            self.daemon.pump_wakes().unwrap();
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn accepted(&self) -> Vec<(PaneId, AgentId, String)> {
        self.daemon
            .read_after(0, 100_000)
            .unwrap()
            .into_iter()
            .filter_map(|sequenced| match sequenced.event {
                Event::ClaudeTrustAccepted {
                    pane_id,
                    agent_id,
                    folder,
                    ..
                } => Some((pane_id, agent_id, folder)),
                _ => None,
            })
            .collect()
    }

    fn trust_items(&self) -> Vec<AttentionItem> {
        self.daemon
            .attention()
            .unwrap()
            .into_iter()
            .filter(|item| item.kind.as_deref() == Some(ATTENTION_CLAUDE_TRUST))
            .collect()
    }

    fn pane(&self, pane: &str) -> Pane {
        self.daemon
            .snapshot()
            .unwrap()
            .panes
            .into_iter()
            .find(|candidate| candidate.id.0 == pane)
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let agents: Vec<String> = self.daemon.ptys.keys().cloned().collect();
        for agent in agents {
            let _ = self.daemon.execute(Command::AgentKill {
                agent_id: AgentId(agent),
            });
        }
    }
}

fn keys_logged(folder: &Path) -> Option<String> {
    std::fs::read_to_string(folder.join("sambl-fake-trust-keys.txt")).ok()
}

/// What the daemon typed, without its replies to cursor position queries
/// (`ESC [ row ; col R`), which are the terminal's, not keys.
pub(crate) fn typed(tee: &Tee) -> Vec<u8> {
    let bytes = tee.0.lock().unwrap().clone();
    let mut keys = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at..].starts_with(b"\x1b[") {
            let params = bytes[at + 2..]
                .iter()
                .take_while(|byte| byte.is_ascii_digit() || **byte == b';')
                .count();
            if bytes.get(at + 2 + params) == Some(&b'R') && params > 0 {
                at += params + 3;
                continue;
            }
        }
        keys.push(bytes[at]);
        at += 1;
    }
    keys
}

/// The prompt comes up in the plan's root with `mode`; the daemon answers
/// it with exactly `keys`, and the fake saw `logged`.
fn accepts(tag: &str, mode: &str, keys: &[u8], logged: &str) {
    let mut f = Fixture::new(tag);
    let (run, root) = f.plan("repo", mode);
    let (agent, tee) = f.spawn(&run, "pane-claude");
    f.pump_until("the trust prompt to be accepted", |f| {
        f.pane("pane-claude").trust_accepted.is_some()
    });
    f.pump_for(1_500);
    assert_eq!(
        String::from_utf8_lossy(&typed(&tee)),
        String::from_utf8_lossy(keys),
        "keys typed into the pane"
    );
    assert_eq!(keys_logged(&root).as_deref(), Some(logged));
    let screen = f.screen(&agent);
    assert!(
        screen.contains("fake claude: folder trusted") && !screen.contains("Yes, I trust"),
        "prompt gone: {screen}"
    );
    let accepted = f.accepted();
    assert_eq!(accepted.len(), 1, "one event per accept: {accepted:?}");
    let (pane_id, agent_id, folder) = &accepted[0];
    assert_eq!(pane_id.0, "pane-claude");
    assert_eq!(agent_id, &agent);
    assert!(trust::within(Path::new(folder), &root) && trust::within(&root, Path::new(folder)));
    let recorded = f.pane("pane-claude").trust_accepted.unwrap();
    assert_eq!(&recorded.folder, folder);
    assert!(recorded.at.parse::<u64>().is_ok());
    assert!(f.trust_items().is_empty());
    assert!(!f.daemon.trust_prompt_open(&agent));
}

#[test]
fn yes_preselected_gets_one_enter() {
    accepts("yes", "yes", b"\r", "enter\n");
}

#[test]
fn no_preselected_moves_to_yes_then_one_enter() {
    accepts("no", "no", b"\x1b[B\r", "down\nenter\n");
}

#[test]
fn prompt_split_across_reads_is_answered_only_when_whole() {
    accepts("split", "no split", b"\x1b[B\r", "down\nenter\n");
}

#[test]
fn out_of_scope_folder_raises_attention_and_sends_no_keys() {
    let mut f = Fixture::new("scope");
    let (run, _) = f.plan("repo", "no");
    // A folder no workspace or worktree root holds.
    let outside = f.dir.join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("sambl-fake-trust.txt"), "no").unwrap();
    f.daemon
        .spawn_session(
            run.clone(),
            PaneId("pane-out".into()),
            "claude".into(),
            Fixture::claude(),
            "claude".into(),
            Vec::new(),
            outside.to_string_lossy().into_owned(),
            80,
            24,
            false,
            None,
        )
        .unwrap();
    let (agent, tee) = f.tee("pane-out");
    f.pump_until("the trust attention item", |f| !f.trust_items().is_empty());
    let items = f.trust_items();
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].id,
        claude_trust_attention_id(&PaneId("pane-out".into()))
    );
    assert_eq!(
        items[0].label,
        format!("Claude Code is asking to trust {}", outside.display())
    );
    assert_eq!(items[0].run_id.as_ref(), Some(&run));
    assert_eq!(items[0].agent_id.as_ref(), Some(&agent));
    f.pump_for(2_000);
    assert!(typed(&tee).is_empty(), "no keys: {:?}", typed(&tee));
    assert_eq!(keys_logged(&outside), None);
    assert!(f.screen(&agent).contains("Yes, I trust this folder"));
    assert!(f.accepted().is_empty());
    // A message waits instead of answering the prompt with its Enter.
    assert!(f.daemon.trust_prompt_open(&agent));
    // The item goes with the agent.
    f.daemon
        .execute(Command::AgentKill {
            agent_id: agent.clone(),
        })
        .unwrap();
    f.pump_until("the attention item to clear", |f| {
        f.trust_items().is_empty()
    });
}

#[test]
fn setting_off_sends_no_keys_and_raises_attention_for_plan_panes() {
    let mut f = Fixture::new("off");
    f.daemon
        .execute(Command::SettingsSet {
            settings: GlobalSettings {
                auto_accept_claude_trust: false,
                ..GlobalSettings::default()
            },
        })
        .unwrap();
    let (run, root) = f.plan("repo", "yes");
    let (agent, tee) = f.spawn(&run, "pane-off");
    f.pump_until("the trust attention item", |f| !f.trust_items().is_empty());
    f.pump_for(2_000);
    assert!(typed(&tee).is_empty(), "no keys: {:?}", typed(&tee));
    assert_eq!(keys_logged(&root), None);
    assert!(f.screen(&agent).contains("Yes, I trust this folder"));
    assert!(f.accepted().is_empty());
}

#[test]
fn workspace_setting_overrides_the_global_one() {
    let mut f = Fixture::new("workspace");
    let (run, root) = f.plan("repo", "yes");
    let workspace_id = workspace_key(&root.to_string_lossy(), &run);
    f.daemon
        .execute(Command::WorkspaceSetClaudeTrust {
            workspace_id: workspace_id.clone(),
            auto_accept: Some(false),
        })
        .unwrap();
    let settings = f.daemon.snapshot().unwrap().workspace_settings;
    assert_eq!(settings[0].auto_accept_claude_trust, Some(false));
    let (_, tee) = f.spawn(&run, "pane-ws");
    f.pump_until("the trust attention item", |f| !f.trust_items().is_empty());
    f.pump_for(1_000);
    assert!(typed(&tee).is_empty());
    assert!(f
        .daemon
        .execute(Command::WorkspaceSetClaudeTrust {
            workspace_id: "root:c:/nowhere".into(),
            auto_accept: None,
        })
        .is_err());
}

#[test]
fn a_fresh_wake_is_watched_too() {
    let mut f = Fixture::new("wake");
    let (run, root) = f.plan("repo", "no");
    let (agent, _) = f.spawn(&run, "pane-wake");
    f.pump_until("the first accept", |f| {
        f.pane("pane-wake").trust_accepted.is_some()
    });
    f.daemon
        .execute(Command::PaneSleep {
            pane_id: PaneId("pane-wake".into()),
        })
        .unwrap();
    assert!(!f.daemon.ptys.contains_key(&agent.0));
    // Claude Code asks again, as it does in a folder it forgot.
    std::fs::remove_file(root.join("sambl-fake-trust-keys.txt")).unwrap();
    f.daemon
        .execute(Command::PaneWake {
            pane_id: PaneId("pane-wake".into()),
            fresh: true,
        })
        .unwrap();
    let (woken, tee) = f.tee("pane-wake");
    assert_ne!(woken, agent);
    f.pump_until("the accept after the wake", |f| f.accepted().len() == 2);
    assert_eq!(typed(&tee), b"\x1b[B\r");
    assert_eq!(keys_logged(&root).as_deref(), Some("down\nenter\n"));
    assert_eq!(f.accepted()[1].1, woken);
}
