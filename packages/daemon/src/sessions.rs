//! Plan-less sessions (`RunKind::Session`): an agent or terminal pane bound
//! to a run without stages. A worktree-mode session works on
//! `sambl/session-<id>` in a worktree of its own, recorded in `Run.branches`
//! like a plan branch so it lands the way a plan does. A main-mode session
//! works in the workspace root checkout; while one is open and that checkout
//! is dirty, plan merges and landings into it are held with a
//! `session-dirty-checkout` attention item instead of proceeding silently.
//! A session can be promoted into a plan in place, its agent pane becoming
//! that plan's orchestrator (see [`Daemon::promote_session`]).

use crate::disk::{same_path, CheckoutError};
use crate::prepare::Access;
use crate::{
    landing, multirepo, orchestrator_context_prompt, worktrees, BaseResolution, Daemon, DaemonError,
};
use sambl_wire::*;
use std::path::{Path, PathBuf};

/// Each held-merge item with the checkout it holds, and every run.
type HeldMerges = (Vec<(AttentionItem, Option<PathBuf>)>, Vec<Run>);

/// What a held merge was about to do.
pub(crate) enum HeldMerge<'a> {
    Attempt(&'a StageAttempt),
    Landing,
}

impl Daemon {
    /// `sambl/session-<n>` for session run `session-<n>`.
    pub(crate) fn session_branch_name(run_id: &RunId) -> String {
        format!("sambl/{}", run_id.0)
    }

    /// `SessionCreate`: journal the session, with its worktree when in
    /// worktree mode, and spawn its `panes` panes there (`pane-<id>` first,
    /// then `pane-<id>-2` and on). A session whose panes cannot all start is
    /// discarded again, so nothing is left behind.
    pub(crate) fn create_session(
        &mut self,
        root: String,
        title: String,
        agent_cli: Option<AgentCli>,
        mode: SessionMode,
        panes: u8,
        claude_skip_permissions: Option<bool>,
        claude_account: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let reject = DaemonError::Rejected;
        let root = root.trim().to_string();
        if root.is_empty() {
            return Err(reject("session-create needs a workspace root".into()));
        }
        if !(1..=SESSION_MAX_PANES).contains(&panes) {
            return Err(reject(format!(
                "a session starts with 1 to {SESSION_MAX_PANES} panes, not {panes}"
            )));
        }
        if !Path::new(&root).is_dir() {
            return Err(reject(format!("root is not a directory: {root}")));
        }
        // The launch modal's account picker: kept as the session's own
        // choice, so a fresh pane of it later starts there too.
        let claude_account = match agent_cli {
            Some(AgentCli::Claude) => self.checked_claude_account_pick(claude_account, None)?,
            _ => None,
        };
        let profile = Self::session_profile(agent_cli);
        let title = match title.trim() {
            "" => format!("{} session", profile.name),
            title => title.to_string(),
        };
        let mut run = Run {
            id: RunId(self.fresh_id("session")),
            title,
            status: RunStatus::Running,
            pipeline: Pipeline::default(),
            kind: RunKind::Session,
            session: None,
            root: root.clone(),
            archived: false,
            settings: PlanSettings {
                agent_cli,
                claude_skip_permissions: claude_skip_permissions
                    .filter(|_| agent_cli == Some(AgentCli::Claude)),
                claude_account,
                ..PlanSettings::default()
            },
            paused: false,
            paused_at: None,
            paused_by: None,
            base_branches: Vec::new(),
            branches: Vec::new(),
            workspace_repos: None,
            parent: None,
            waits: Vec::new(),
            notes: String::new(),
            slider_suggestions: Vec::new(),
            forked_from: None,
            ownership: Default::default(),
            last_user_contact: None,
            contact_recorded: true,
            kept: false,
        };
        let cwd = match mode {
            SessionMode::Main => root,
            SessionMode::Worktree => {
                let (branch, cwd) = self.create_session_worktree(&run)?;
                run.branches.push(branch);
                cwd
            }
        };
        run.session = Some(SessionInfo {
            mode,
            agent_cli,
            cwd: cwd.clone(),
            state: SessionState::Open,
        });
        let run_id = run.id.clone();
        let workspace_id = workspace_key(&run.root, &run.id);
        let new_workspace = !self
            .journal
            .runs()?
            .iter()
            .any(|other| workspace_key(&other.root, &other.id) == workspace_id);
        let mut seqs = vec![self.journal.append(&Event::SessionCreated { run })?];
        self.keep_awake_runs_changed();
        // Every workspace has a Coordinator (ADR-008).
        if new_workspace {
            seqs.extend(self.ensure_coordinator(&workspace_id)?);
        }
        let mut spawned = Ok(());
        for n in 1..=panes {
            let (binary, argv) = if profile.binary.is_empty() {
                Self::fresh_shell()
            } else {
                (profile.binary.clone(), profile.args.clone())
            };
            let pane_id = match n {
                1 => format!("pane-{}", run_id.0),
                n => format!("pane-{}-{n}", run_id.0),
            };
            match self.spawn_session(
                run_id.clone(),
                PaneId(pane_id),
                profile.name.clone(),
                profile.clone(),
                binary,
                argv,
                cwd.clone(),
                80,
                24,
                false,
                None,
            ) {
                Ok(seq) => seqs.push(seq),
                Err(error) => {
                    spawned = Err(error);
                    break;
                }
            }
        }
        match spawned {
            Ok(()) => Ok(seqs),
            Err(error) => {
                let error = match error {
                    DaemonError::Rejected(message) => message,
                    other => other.to_string(),
                };
                if let Err(cleanup) = discard_session(self, &run_id) {
                    tracing::warn!(session = %run_id.0, %cleanup, "could not discard a session that failed to start");
                }
                Err(reject(format!("session could not start: {error}")))
            }
        }
    }

    /// The profile of a session's first pane: the agent CLI, else the
    /// platform shell (an empty binary).
    fn session_profile(agent_cli: Option<AgentCli>) -> AgentProfile {
        let (name, binary) = match agent_cli {
            Some(cli) => (cli.binary(), cli.binary()),
            None => ("terminal", ""),
        };
        AgentProfile {
            name: name.into(),
            binary: binary.into(),
            args: Vec::new(),
            profile: String::new(),
            native_session: None,
            skip_permissions: None,
            permission_mode: None,
            allowed_tools: Vec::new(),
            claude_account: None,
            claude_fork_from: None,
        }
    }

    /// Fork the session branch from the resolved base branch into a new
    /// worktree beside the plan worktrees. Returns its record and the
    /// session's working directory (the root's path within the worktree).
    fn create_session_worktree(
        &mut self,
        run: &Run,
    ) -> Result<(PlanRepoBranch, String), DaemonError> {
        let reject = DaemonError::Rejected;
        let (repo, prefix) = worktrees::toplevel(Path::new(&run.root)).ok_or_else(|| {
            reject(format!(
                "{} is not in a Git work tree, so a worktree session has nothing to branch from; start a main-mode session to work in the folder itself",
                run.root
            ))
        })?;
        let base_branch = match self.resolve_base(run, "", &repo).map_err(reject)? {
            BaseResolution::Chosen(base) => base,
            BaseResolution::Needed { reason, candidates } => {
                let offered: Vec<&str> = candidates
                    .iter()
                    .map(|candidate| candidate.branch.as_str())
                    .collect();
                return Err(reject(format!(
                    "{reason}. The workspace base branch applies to sessions too (offered: {}); no session was started",
                    if offered.is_empty() {
                        "none".into()
                    } else {
                        offered.join(", ")
                    }
                )));
            }
        };
        let branch = Self::session_branch_name(&run.id);
        if worktrees::branch_exists(&repo, &branch) {
            return Err(reject(format!(
                "branch {branch} already exists and was left untouched; delete or rename it, then start the session again"
            )));
        }
        let path = self
            .worktree_base_of(run)
            .join("sambl-plans")
            .join(&self.instance_id)
            .join(&run.id.0);
        if path.exists() {
            return Err(reject(format!(
                "session worktree path already exists: {}",
                path.display()
            )));
        }
        let forked_from = worktrees::rev_parse(&repo, &base_branch).map_err(reject)?;
        self.ensure_disk_space_tracked(&run.id, &repo, &forked_from)
            .map_err(|shortage| reject(CheckoutError::LowDisk(shortage).to_string()))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| reject(format!("create {}: {error}", parent.display())))?;
        }
        worktrees::create_from(&repo, &path, &branch, &forked_from).map_err(reject)?;
        tracing::info!(session = %run.id.0, %branch, base = %base_branch, "session worktree created");
        let cwd = multirepo::join_rel(&path, &prefix);
        Ok((
            PlanRepoBranch {
                repo: String::new(),
                base_branch,
                plan_branch: branch,
                worktree: path.to_string_lossy().into_owned(),
                forked_from,
                landed: None,
                unchanged: false,
            },
            cwd.to_string_lossy().into_owned(),
        ))
    }

    /// The open session `run_id`.
    pub(crate) fn open_session_run(&self, run_id: &RunId) -> Result<Run, DaemonError> {
        let reject = DaemonError::Rejected;
        let run = self
            .run_by_id(run_id)
            .ok_or_else(|| reject(format!("unknown run {}", run_id.0)))?;
        let Some(session) = &run.session else {
            return Err(reject(format!("{} is a plan, not a session", run_id.0)));
        };
        match session.state {
            SessionState::Open => Ok(run),
            state => Err(reject(format!(
                "session {} is already {}",
                run_id.0,
                match state {
                    SessionState::Landed => "landed",
                    SessionState::Promoted => "promoted to a plan; use the plan's commands",
                    _ => "discarded",
                }
            ))),
        }
    }

    /// [`promote_session`] after the session's work was committed: retitle
    /// its agent pane as the orchestrator, journal the promotion, tell the
    /// agent.
    fn promoted(
        &mut self,
        run_id: &RunId,
        title: String,
        commit: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let run = self.open_session_run(run_id)?;
        let session = run.session.clone().expect("open session");
        let orchestrator = self.session_agent_pane(run_id)?;
        let orchestrator_pane = orchestrator.as_ref().map(|(pane, _, _)| pane.id.clone());
        let pane_title = orchestrator
            .as_ref()
            .map(|(_, _, cli)| format!("orchestrator · {}", cli.binary()));
        let mut seqs = vec![self.journal.append(&Event::SessionPromoted {
            run_id: run_id.clone(),
            title: title.clone(),
            orchestrator_pane,
            pane_title,
            commit: commit.clone(),
            at: Self::now_millis().to_string(),
        })?];
        // The plan checkout is the conversation's own working directory, so
        // workers get worktrees of their own rather than sharing it.
        if session.mode == SessionMode::Worktree
            && run.settings.worktree_policy != WorktreePolicy::Isolated
        {
            seqs.push(self.journal.append(&Event::RunSettingsChanged {
                run_id: run_id.clone(),
                settings: PlanSettings {
                    worktree_policy: WorktreePolicy::Isolated,
                    ..run.settings.clone()
                },
            })?);
        }
        tracing::info!(run = %run_id.0, %title, "session promoted to a plan");
        if let Some((_, Some(agent_id), _)) = &orchestrator {
            if self.live_pty(agent_id).is_some() {
                let ctx = self.plan_context(&self.journal.lean_snapshot()?, &run);
                let notice =
                    Self::promotion_notice(&run, &session, &title, commit.as_deref(), &ctx);
                if let Err(error) = self.send_to_agent(agent_id, notice, "promotion notice") {
                    tracing::warn!(%error, "could not tell the promoted session it orchestrates now");
                }
            }
        }
        // A main-mode session no longer holds the root checkout.
        seqs.extend(self.release_held_merges()?);
        Ok(seqs)
    }

    /// Close `run_id`'s panes and journal that its session was discarded;
    /// its worktrees and branches are gone (`discard_session`).
    fn discarded<A: Access>(
        d: &mut A,
        run_id: &RunId,
        mut seqs: Vec<u64>,
    ) -> Result<Vec<u64>, DaemonError> {
        seqs.push(d.with(|d| {
            d.journal.append(&Event::SessionDiscarded {
                run_id: run_id.clone(),
                at: Self::now_millis().to_string(),
            })
        })?);
        // Knowledge proposed on the discarded branch never lands: retired.
        seqs.extend(Self::sync_knowledge_origins_stepwise(d)?);
        d.with(|d| d.archive_discarded(run_id, seqs))
    }

    /// The rest of [`Self::discarded`], under the lock.
    fn archive_discarded(
        &mut self,
        run_id: &RunId,
        mut seqs: Vec<u64>,
    ) -> Result<Vec<u64>, DaemonError> {
        seqs.push(self.journal.append(&Event::RunArchived {
            run_id: run_id.clone(),
            archived: true,
        })?);
        seqs.extend(self.close_orphaned_briefs()?);
        seqs.extend(self.release_held_merges()?);
        Ok(seqs)
    }

    /// The pane of `run_id` that becomes the plan orchestrator: an agent CLI
    /// pane, the session's first pane before others and live ones before
    /// idle ones. With its live agent, if any, and CLI. A terminal session
    /// has none; the UI starts an orchestrator for the plan instead.
    fn session_agent_pane(
        &self,
        run_id: &RunId,
    ) -> Result<Option<(Pane, Option<AgentId>, AgentCli)>, DaemonError> {
        let agents = self.journal.agents()?;
        let first = PaneId(format!("pane-{}", run_id.0));
        let mut candidates: Vec<(Pane, Option<AgentId>, AgentCli)> = self
            .journal
            .panes()?
            .into_iter()
            .filter(|pane| pane.run_id == *run_id)
            .filter_map(|pane| {
                let cli = AgentCli::from_binary(&pane.restart.as_ref()?.profile.binary)?;
                let agent = agents
                    .iter()
                    .find(|agent| agent.pane_id == pane.id && self.live_pty(&agent.id).is_some())
                    .map(|agent| agent.id.clone());
                Some((pane, agent, cli))
            })
            .collect();
        candidates.sort_by_key(|(pane, agent, _)| (agent.is_none(), pane.id != first));
        Ok(candidates.into_iter().next())
    }

    /// What the promoted session's agent is told: it orchestrates the plan
    /// now, where the plan branch is, and the orchestrator brief itself.
    /// One line, so no CLI submits it early.
    fn promotion_notice(
        run: &Run,
        session: &SessionInfo,
        title: &str,
        commit: Option<&str>,
        ctx: &crate::PlanContext,
    ) -> String {
        let branch = match (session.mode, run.branches.first()) {
            (SessionMode::Worktree, Some(plan)) => format!(
                "The plan branch is this session's branch {branch}, checked out here in {cwd}; {saved}Stages fork their worktrees from it and their work merges back into it in this checkout, so keep it clean while workers finish. Landing the plan merges {branch} into {base}.",
                branch = plan.plan_branch,
                cwd = session.cwd,
                base = plan.base_branch,
                saved = match commit {
                    Some(sha) => format!("your uncommitted work was committed to it as {sha}. "),
                    None => String::new(),
                },
            ),
            _ => "This session worked in the user's checkout, which Sambl leaves as it is: the plan forks its own plan branch from the base branch at its first stage, so commit anything the stages need first.".into(),
        };
        let brief =
            orchestrator_context_prompt(&run.id, title, &run.root, run.settings.clone(), ctx);
        let notice = format!(
            "Sambl promoted this session to the plan \"{title}\" (run ID {id}, the SAMBL_RUN_ID you already have). You are now its orchestrator and keep talking to the user here; add stages with `sambl plan add --run {id} ... --proposed`. {branch} {brief}",
            id = run.id.0,
        );
        notice.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Close every pane of `run_id` (killing its agents), as `PaneClose`
    /// does, so none is relaunched after a restart.
    pub(crate) fn close_session_panes(&mut self, run_id: &RunId) -> Result<Vec<u64>, DaemonError> {
        let panes: Vec<PaneId> = self
            .journal
            .panes()?
            .into_iter()
            .filter(|pane| pane.run_id == *run_id)
            .map(|pane| pane.id)
            .collect();
        let mut seqs = Vec::new();
        for pane_id in panes {
            seqs.extend(self.execute(Command::PaneClose { pane_id })?);
        }
        Ok(seqs)
    }

    /// Remove a session worktree link-safely; `discard` removes it dirty
    /// too. A process that just exited may hold the folder a little longer
    /// on Windows, so the removal is retried briefly.
    pub(crate) fn remove_session_worktree(
        repo: &Path,
        path: &Path,
        discard: bool,
    ) -> Result<(), String> {
        let mut attempt = 0;
        loop {
            let result = if discard {
                worktrees::prune_checkout(Some(repo), path)
            } else {
                worktrees::remove_plan_worktree(repo, path)
            };
            match result {
                Err(_) if attempt < 10 && path.exists() => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                result => return result,
            }
        }
    }

    /// The open main-mode session working in the checkout that holds
    /// `path`, while that checkout has uncommitted changes (untracked files
    /// included).
    pub(crate) fn session_dirtying(&self, path: &Path) -> Result<Option<Run>, DaemonError> {
        Ok(Self::session_dirtying_in(&self.journal.runs()?, path))
    }

    /// [`Self::session_dirtying`] among `runs`, already read.
    /// Runs git only for open main-mode sessions whose folder lies in that
    /// checkout: a landing preview asks this for every repo of a plan, and
    /// each git process can cost a second on a loaded machine.
    pub(crate) fn session_dirtying_in(runs: &[Run], path: &Path) -> Option<Run> {
        let sessions: Vec<&Run> = runs
            .iter()
            .filter(|run| {
                run.open_session()
                    .is_some_and(|session| session.mode == SessionMode::Main)
            })
            .collect();
        if sessions.is_empty() {
            return None;
        }
        let (checkout, _) = worktrees::toplevel(path)?;
        let session = sessions.into_iter().find(|run| {
            let root = Path::new(&run.root);
            folder_within(root, &checkout)
                && worktrees::toplevel(root).is_some_and(|(top, _)| same_path(&top, &checkout))
        });
        session
            .filter(|_| !worktrees::is_clean(&checkout).unwrap_or(false))
            .cloned()
    }

    /// Hold a merge into a checkout `session` has left dirty: raise (or
    /// refresh) the plan's `session-dirty-checkout` item and return the
    /// rejection that leaves the attempt or plan exactly as it was.
    pub(crate) fn hold_merge(
        &mut self,
        run_id: &RunId,
        session: &Run,
        held: HeldMerge<'_>,
    ) -> Result<DaemonError, DaemonError> {
        let plan_title = self
            .run_by_id(run_id)
            .map_or_else(|| run_id.0.clone(), |run| run.title);
        let (what, retry) = match &held {
            HeldMerge::Attempt(attempt) => (
                format!("Merging attempt {} of {plan_title}", attempt.id),
                "run `sambl worker done` again",
            ),
            HeldMerge::Landing => (format!("Landing {plan_title}"), "land again"),
        };
        let label = format!(
            "{what} into {} is held: session {} ({}) works there in main mode and the checkout has uncommitted changes. Commit or clean them, or land or discard the session, then {retry}. Nothing was merged",
            session.root, session.title, session.id.0
        );
        let attempt = match held {
            HeldMerge::Attempt(attempt) => Some(attempt),
            HeldMerge::Landing => None,
        };
        self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: session_dirty_checkout_attention_id(run_id),
                label: label.clone(),
                run_id: Some(run_id.clone()),
                kind: Some(ATTENTION_SESSION_DIRTY_CHECKOUT.into()),
                stage_id: attempt.map(|attempt| attempt.stage_id.clone()),
                attempt_id: attempt.map(|attempt| attempt.id.clone()),
                agent_id: attempt.and_then(|attempt| attempt.agent_id.clone()),
                ..Default::default()
            },
        })?;
        tracing::info!(run = %run_id.0, session = %session.id.0, "merge held by a dirty main-mode session checkout");
        Ok(DaemonError::Rejected(label))
    }

    /// The held-merge items and the checkout each holds, for
    /// [`release_held_merges_stepwise`].
    fn held_merges(&self) -> Result<HeldMerges, DaemonError> {
        let held = self
            .journal
            .attention()?
            .into_iter()
            .filter(|item| item.kind.as_deref() == Some(ATTENTION_SESSION_DIRTY_CHECKOUT))
            .map(|item| {
                let root = item
                    .run_id
                    .as_ref()
                    .and_then(|run_id| self.run_by_id(run_id))
                    .map(|run| PathBuf::from(run.root));
                (item, root)
            })
            .collect();
        Ok((held, self.journal.runs()?))
    }

    /// Clear a held-merge item found released, unless it changed meanwhile,
    /// and tell its waiting worker to finish again.
    fn release_held_merge(&mut self, item: &AttentionItem) -> Result<Vec<u64>, DaemonError> {
        if !self
            .journal
            .attention()?
            .iter()
            .any(|now| now.id == item.id)
        {
            return Ok(Vec::new());
        }
        let mut seqs = self.clear_attention(&item.id)?;
        let (Some(run_id), Some(agent_id)) = (&item.run_id, &item.agent_id) else {
            return Ok(seqs);
        };
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: run_id.clone(),
            from: "daemon".into(),
            to: agent_id.0.clone(),
            message_type: "merge_released".into(),
            subject: "Checkout no longer held".into(),
            body: "No session holds the main checkout any more. Run `sambl worker done` again to merge your work.".into(),
            stage_id: item.stage_id.clone(),
            attempt_id: item.attempt_id.clone(),
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        seqs.push(self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?);
        seqs.extend(self.deliver_message(&message));
        Ok(seqs)
    }

    /// Clear the held-merge items no session holds any more and tell each
    /// waiting worker to finish again.
    pub(crate) fn release_held_merges(&mut self) -> Result<Vec<u64>, DaemonError> {
        release_held_merges_stepwise(self)
    }
}

/// [`Daemon::release_held_merges`] between looks at the daemon: whether a
/// session still dirties each held checkout is Git (`git status` of a big
/// checkout), run without the lock.
pub(crate) fn release_held_merges_stepwise<A: Access>(d: &mut A) -> Result<Vec<u64>, DaemonError> {
    let (held, runs) = d.with(|d| d.held_merges())?;
    let mut seqs = Vec::new();
    for (item, root) in held {
        if let Some(root) = &root {
            // Tests hold an archive here, in its Git.
            #[cfg(test)]
            crate::prepare::test_gate::pass(root);
            if Daemon::session_dirtying_in(&runs, root).is_some() {
                continue;
            }
        }
        seqs.extend(d.with(|d| d.release_held_merge(&item))?);
    }
    Ok(seqs)
}

/// `SessionLand`: land the session branch into its base through
/// [`landing::land_run`], at the tips as they are now, then close the
/// session's panes, remove its worktree and archive it. Archiving lets the
/// sweep delete the landed branch. Git runs between looks at the daemon
/// (see `prepare::Access`).
pub(crate) fn land_session<A: Access>(d: &mut A, run_id: &RunId) -> Result<Vec<u64>, DaemonError> {
    let (run, inputs) = d.with(|d| -> Result<_, DaemonError> {
        let run = d.open_session_run(run_id)?;
        let session = run.session.clone().expect("open session");
        if session.mode == SessionMode::Main || run.branches.is_empty() {
            return Err(DaemonError::Rejected(format!(
                "session {} works directly in {}; there is nothing to land. Commit there, or end the session with session-discard",
                run_id.0, session.cwd
            )));
        }
        Ok((run, d.landing_inputs(run_id, None, &landing::LandOverrides::default())?))
    })?;
    let expect: Vec<LandExpectation> = inputs
        .checks()?
        .into_iter()
        .map(|check| LandExpectation {
            repo: check.plan.repo,
            base_sha: check.base_sha,
            plan_sha: check.plan_sha,
        })
        .collect();
    let mut seqs = landing::land_run(d, run_id, None, &expect, true, &Default::default())?;
    seqs.extend(d.with(|d| -> Result<Vec<u64>, DaemonError> {
        let mut seqs = d.close_run_briefs(run_id, "the session was landed")?;
        seqs.extend(d.close_session_panes(run_id)?);
        Ok(seqs)
    })?);
    for plan in &run.branches {
        if let Some(repo) = Daemon::repo_dir(&run, &plan.repo) {
            if let Err(error) =
                Daemon::remove_session_worktree(&repo, Path::new(&plan.worktree), false)
            {
                tracing::warn!(path = %plan.worktree, %error, "session landed; worktree cleanup deferred");
            }
        }
    }
    let plan = &run.branches[0];
    seqs.push(d.with(|d| {
        d.journal.append(&Event::SessionLanded {
            run_id: run_id.clone(),
            branch: plan.plan_branch.clone(),
            base_branch: plan.base_branch.clone(),
            at: Daemon::now_millis().to_string(),
        })
    })?);
    // Knowledge proposed in the session is workspace-wide now.
    seqs.extend(Daemon::sync_knowledge_origins_stepwise(d)?);
    d.with(|d| -> Result<Vec<u64>, DaemonError> {
        seqs.push(d.journal.append(&Event::RunArchived {
            run_id: run_id.clone(),
            archived: true,
        })?);
        seqs.extend(d.close_orphaned_briefs()?);
        // Serving, the maintenance thread sweeps outside the lock.
        seqs.extend(d.sweep_soon());
        Ok(seqs)
    })
}

/// `SessionDiscard`: close the session's panes, remove its worktree
/// (uncommitted changes included) and branch, and archive it. A main-mode
/// session's checkout is left as it is. Git runs between looks.
pub(crate) fn discard_session<A: Access>(
    d: &mut A,
    run_id: &RunId,
) -> Result<Vec<u64>, DaemonError> {
    let reject = DaemonError::Rejected;
    let (run, mut seqs) = d.with(|d| -> Result<_, DaemonError> {
        let run = d.open_session_run(run_id)?;
        let mut seqs = d.close_run_briefs(run_id, "the session was discarded")?;
        seqs.extend(d.close_session_panes(run_id)?);
        Ok((run, seqs))
    })?;
    for plan in &run.branches {
        let Some(repo) = Daemon::repo_dir(&run, &plan.repo) else {
            continue;
        };
        let path = Path::new(&plan.worktree);
        if std::fs::symlink_metadata(path).is_ok() {
            Daemon::remove_session_worktree(&repo, path, true).map_err(|error| {
                reject(format!(
                    "could not remove the session worktree {} ({error}); the session stays open, discard it again",
                    plan.worktree
                ))
            })?;
        }
        // Only once no worktree has the branch checked out any more.
        if worktrees::branch_exists(&repo, &plan.plan_branch) {
            let sha = worktrees::rev_parse(&repo, &format!("refs/heads/{}", plan.plan_branch))
                .map_err(reject)?;
            worktrees::delete_branch(&repo, &plan.plan_branch, &sha).map_err(reject)?;
            tracing::info!(session = %run_id.0, branch = %plan.plan_branch, %sha, "session branch discarded");
            seqs.push(d.with(|d| {
                d.journal.append(&Event::PlanBranchDeleted {
                    run_id: run_id.clone(),
                    repo: plan.repo.clone(),
                    plan_branch: plan.plan_branch.clone(),
                    sha,
                })
            })?);
        }
    }
    Daemon::discarded(d, run_id, seqs)
}

/// `SessionPromote`: turn an open session into a plan in place.
///
/// The run keeps its ID (so `SAMBL_RUN_ID` in its live panes already
/// names the plan), its panes and, in worktree mode, its session branch
/// and worktree, which are recorded like a plan branch: stages fork from
/// that branch and landing targets the base it forked from, with no
/// second branch to land through. Uncommitted work in the worktree is
/// committed to the session branch first, so workers fork from it and
/// their merges into the plan worktree don't meet a dirty checkout. A
/// main-mode session has no branch of its own: its plan forks
/// `sambl/plan/<journal id>/<run>` from the base on first dispatch, like any new plan,
/// and the user's checkout is left as it is.
///
/// A worktree session's plan isolates its workers: the plan checkout is
/// where the conversation already works, so no worker shares it.
///
/// The session's agent pane (the first one, else another live agent
/// pane) is retitled as the plan orchestrator, and the agent is told in
/// place, so the same conversation carries on as the orchestrator.
///
/// The commit of uncommitted session work runs between looks.
pub(crate) fn promote_session<A: Access>(
    d: &mut A,
    run_id: &RunId,
    title: &str,
) -> Result<Vec<u64>, DaemonError> {
    let reject = DaemonError::Rejected;
    let run = d.with(|d| d.open_session_run(run_id))?;
    let title = match title.trim() {
        "" => run.title.clone(),
        title => title.to_string(),
    };
    let mut commit = None;
    for plan in &run.branches {
        let worktree = Path::new(&plan.worktree);
        if !worktree.is_dir() {
            return Err(reject(format!(
                "the session worktree {} is missing; nothing was promoted",
                plan.worktree
            )));
        }
        if worktrees::is_merging(worktree) {
            return Err(reject(format!(
                "a merge is in progress in {}; finish or abort it, then promote again",
                plan.worktree
            )));
        }
        let message = format!("Save session work before promoting it to plan: {title}");
        if let Some(sha) = worktrees::commit_all(worktree, &message).map_err(|error| {
            reject(format!(
                "could not commit the session's uncommitted work in {} ({error}); nothing was promoted",
                plan.worktree
            ))
        })? {
            tracing::info!(session = %run_id.0, branch = %plan.plan_branch, %sha, "session work committed before promotion");
            commit = Some(sha);
        }
    }
    d.with(|d| d.promoted(run_id, title, commit))
}

/// Whether `folder` may lie in the checkout at `top`, judged from the paths
/// alone: false only when both resolve and `folder` is outside it.
fn folder_within(folder: &Path, top: &Path) -> bool {
    match (folder.canonicalize(), top.canonicalize()) {
        (Ok(folder), Ok(top)) => folder.starts_with(top),
        _ => true,
    }
}
