//! The Coordinator's plan-level powers (ADR-008 sections 4, 5 and 7, and
//! "Decided after the UI mockup").
//!
//! **Ownership.** Every plan has one owner ([`Run::owner`]): its parent
//! plan if it is a subplan, else the role that claimed it
//! (`sambl role claim --plan <run>`, approved by the user), else the
//! Coordinator. A role changes plan-level fields (waits, parent, pause and
//! resume) only of plans it owns; another role asks the owner by message.
//! Each change records who made it (`paused_by`, `ownership.waits_set_by`,
//! `ownership.resumed_by`) and is messaged to the plan's orchestrator.
//!
//! **Proposed plans.** A plan a role creates is a proposal
//! (`ownership.proposed_by`): it starts with the workspace's Autonomy
//! default, the role may add stages only to it and only as proposed
//! stages, and `auto_accept_stages` decides whether they start, exactly as
//! for any `--proposed` stage. A role never creates a subplan of an
//! existing plan: adding to a plan is a message to its orchestrator.
//!
//! **Subscriptions.** Events a role subscribed to become daemon messages in
//! its queue, batched like any other: `plan-landed`, `plan-created`,
//! `plan-archived`, `check-failed` (`:after-landing` for after-landing
//! checks only, `:host` for checks on the check host), `brief-escalated`
//! (a plan's brief nobody answered in time) and `daily:<HH:MM>` (local
//! time).
//!
//! **Escalation.** A message a role has not been handed within
//! `brief_escalation_minutes` after its batch window ended, and the
//! messages of a role that cannot start, go to the user as one brief per
//! role and batch ([`BRIEF_KIND_ROLE_ESCALATION`]).

use crate::role_panes::{role_pane_id, role_run_id};
use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};

/// How often the pump looks at escalations and daily subscriptions.
const DUTY_EVERY_MS: u64 = 30_000;

/// Most plans a daily summary lists.
const DAILY_PLANS_MAX: usize = 15;

/// In-memory duty state of the daemon (in `RoleRuntime`).
#[derive(Default)]
pub(crate) struct DutyRuntime {
    last_check: Option<u64>,
    /// Role message -> when the daemon first saw it waiting (its own clock,
    /// so escalation never compares against a sender's).
    seen: HashMap<String, u64>,
    /// Role messages that went to the user already.
    escalated: HashSet<String>,
    /// (workspace, role) -> the local date its daily event last fired.
    daily: HashMap<(String, String), String>,
    /// The closed plans' knowledge digest (`knowledge_orphaned`).
    pub(crate) orphaned: crate::knowledge_orphaned::OrphanedRuntime,
    /// The shared memory folders' size item and daily copy.
    pub(crate) memory: crate::role_memory::MemoryRuntime,
    /// The local time's offset to UTC in minutes; `None` = the machine's.
    pub(crate) tz_offset_minutes: Option<i32>,
}

/// Whether subscription `subscription` (`name[:argument]`) covers event
/// `event` with the event's `arguments` (an unqualified subscription
/// covers every argument).
pub(crate) fn subscribed(subscription: &str, event: &str, arguments: &[&str]) -> bool {
    match subscription.split_once(':') {
        Some((name, argument)) => name == event && arguments.contains(&argument),
        None => subscription == event,
    }
}

/// `HH:MM` as minutes after midnight.
pub(crate) fn minute_of(time: &str) -> Option<u32> {
    let (hours, minutes) = time.split_once(':')?;
    let (hours, minutes) = (hours.parse::<u32>().ok()?, minutes.parse::<u32>().ok()?);
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

/// Local date and minute after midnight of `now` at `offset` minutes.
pub(crate) fn local_day(now: u64, offset: i32) -> (String, u32) {
    let local = (now as i64 + i64::from(offset) * 60_000).max(0) as u64;
    (
        crate::knowledge::date_of(&local.to_string()),
        ((local / 60_000) % 1440) as u32,
    )
}

impl Daemon {
    /// The role whose pane's agent issued a command (`by`), if one did.
    pub(crate) fn role_issuer(&self, by: Option<&str>) -> Option<Role> {
        self.role_of_agent(by?.trim())
    }

    /// Who a plan-level change is attributed to: the issuing role, else the
    /// issuing agent, else the user.
    pub(crate) fn change_author(&self, by: Option<&str>) -> String {
        if let Some(role) = self.role_issuer(by) {
            return role.id;
        }
        by.map(str::trim)
            .filter(|by| !by.is_empty())
            .unwrap_or("user")
            .to_string()
    }

    /// `role` may change `run`'s plan-level fields only when it owns it.
    pub(crate) fn check_plan_owner(&self, role: &Role, run: &Run) -> Result<(), DaemonError> {
        let reject = |why: String| Err(DaemonError::Rejected(why));
        if run.is_session() {
            return reject(format!(
                "{} is a session; {} orders and pauses plans only",
                run.id.0, role.id
            ));
        }
        if crate::workspace_key(&run.root, &run.id) != role.workspace_id {
            return reject(format!(
                "plan {} is in another workspace than {}",
                run.id.0, role.id
            ));
        }
        let owner = run.owner();
        if owner == role.id {
            return Ok(());
        }
        match owner.strip_prefix("plan:") {
            Some(parent) => reject(format!(
                "plan \"{}\" ({}) is a subplan: its parent plan {parent} owns it, so its orchestrator orders and pauses it. Ask it: sambl message send --run {parent} --to orchestrator --body '...'",
                run.title, run.id.0
            )),
            None => reject(format!(
                "plan \"{}\" ({}) is owned by {owner}: only its owner changes its order, waits and pause. Ask it: sambl message send --to {owner} --body '...'",
                run.title, run.id.0
            )),
        }
    }

    /// Tell `run_id`'s orchestrator that `role` changed it.
    pub(crate) fn tell_plan_changed(
        &mut self,
        run_id: &RunId,
        role: &str,
        what: &str,
    ) -> Result<u64, DaemonError> {
        let name = self.role_name(run_id, role);
        self.daemon_notice(
            run_id,
            "plan_changed_by_role",
            format!("{name} {what}"),
            format!(
                "{name} ({role}) {what}. If that is wrong for this plan, tell it: sambl message send --to {role} --body '...'"
            ),
        )
    }

    fn role_name(&self, run_id: &RunId, role: &str) -> String {
        self.workspace_of_run(run_id)
            .and_then(|workspace| self.journal.role(&workspace, role).ok().flatten())
            .map_or_else(|| role.to_string(), |role| role.name)
    }

    /// `RoleClaimPlan`: see the command's docs.
    pub(crate) fn claim_plan(
        &mut self,
        run_id: &RunId,
        role_id: &str,
        by: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let reject = |why: String| Err(DaemonError::Rejected(why));
        let Some(run) = self.run_by_id(run_id) else {
            return reject(format!("unknown plan {}", run_id.0));
        };
        if run.is_session() || run.archived {
            return reject(format!("{} is no active plan", run_id.0));
        }
        if let Some(parent) = &run.parent {
            return reject(format!(
                "{} is a subplan: its parent plan {} owns it",
                run_id.0, parent.0
            ));
        }
        let workspace = crate::workspace_key(&run.root, &run.id);
        let role_id = role_id_of(role_id);
        if role_id == COORDINATOR_ROLE {
            self.ensure_coordinator(&workspace)?;
        }
        let Some(role) = self.journal.role(&workspace, &role_id)? else {
            return reject(format!("unknown role {role_id} in the plan's workspace"));
        };
        let by = by
            .map(|by| by.trim().to_string())
            .filter(|by| !by.is_empty());
        if let Some(agent) = &by {
            let Some(issuer) = self.role_issuer(Some(agent)) else {
                return reject(
                    "only a role claims a plan (for itself), or the user gives one to a role"
                        .into(),
                );
            };
            if issuer.id != role.id {
                return reject(format!(
                    "{} claims plans for itself only, not for {}",
                    issuer.id, role.id
                ));
            }
            if run.owner() == role.id {
                return Ok(Vec::new());
            }
            return self.ask_claim(&run, &role);
        }
        let owner = (role.id != COORDINATOR_ROLE).then(|| role.id.clone());
        if run.ownership.owner == owner {
            return Ok(Vec::new());
        }
        let before = run.owner();
        let mut seqs = vec![self.journal.append(&Event::RunOwnerSet {
            run_id: run_id.clone(),
            owner,
            by: "user".into(),
            at: self.now().to_string(),
        })?];
        for brief in self.open_daemon_briefs(BRIEF_KIND_ROLE_CLAIM)? {
            if brief.run_id.as_ref() == Some(run_id) {
                seqs.extend(self.withdraw_daemon_brief(&brief, "the user set the owner")?);
            }
        }
        seqs.push(self.daemon_notice(
            run_id,
            "plan_owner_changed",
            format!("{} owns this plan now", role.name),
            format!(
                "The user made {} ({}) the owner of this plan, instead of {before}: it orders and pauses this plan now. Inside the plan you decide as before.",
                role.name, role.id
            ),
        )?);
        Ok(seqs)
    }

    /// A role's claim of `run` as an approval brief for the user.
    fn ask_claim(&mut self, run: &Run, role: &Role) -> Result<Vec<u64>, DaemonError> {
        let asked = self
            .open_daemon_briefs(BRIEF_KIND_ROLE_CLAIM)?
            .into_iter()
            .any(|brief| {
                brief.run_id.as_ref() == Some(&run.id)
                    && brief.actions.iter().any(|action| {
                        matches!(&action.command, Some(Command::RoleClaimPlan { role_id, .. }) if *role_id == role.id)
                    })
            });
        if asked {
            return Ok(Vec::new());
        }
        self.raise_daemon_brief(crate::briefs::NewBrief {
            run_id: run.id.clone(),
            from: BRIEF_FROM_DAEMON.into(),
            attempt_id: None,
            stage_id: None,
            to: Some(BriefTarget::User),
            urgency: BriefUrgency::Soon,
            title: format!("Let {} own plan \"{}\"?", role.name, run.title),
            blocks: vec![BriefBlock::Markdown {
                text: format!(
                    "{} ({}) asks to own this plan instead of {}. The owner orders and pauses the plan (its waits and pause); the plan's orchestrator still decides inside it.",
                    role.name,
                    role.id,
                    run.owner()
                ),
            }],
            answer_spec: Some(BriefAnswerKind::Action),
            default_answer: None,
            timeout_secs: None,
            needs_desk: false,
            kind: Some(BRIEF_KIND_ROLE_CLAIM.into()),
            permission: None,
            actions: vec![
                BriefAction {
                    id: "approve".into(),
                    label: format!("Let {} own it", role.name),
                    command: Some(Command::RoleClaimPlan {
                        run_id: run.id.clone(),
                        role_id: role.id.clone(),
                        by: None,
                    }),
                    recommended: false,
                },
                BriefAction {
                    id: "decline".into(),
                    label: "Keep the owner".into(),
                    command: None,
                    recommended: false,
                },
            ],
        })
    }

    /// Queue event `event` about plan `run` (with `arguments`, see
    /// [`subscribed`]) for every role of its workspace that subscribed to
    /// it, but `skip`: a daemon message, batched like any other.
    pub(crate) fn notify_plan_event(
        &mut self,
        run: &Run,
        event: &str,
        arguments: &[&str],
        subject: String,
        body: String,
        skip: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        self.notify_plan_event_to(run, event, arguments, subject, body, skip, None)
    }

    /// [`Self::notify_plan_event`], and to role `always` whether it
    /// subscribed or not.
    #[allow(clippy::too_many_arguments)]
    fn notify_plan_event_to(
        &mut self,
        run: &Run,
        event: &str,
        arguments: &[&str],
        subject: String,
        body: String,
        skip: Option<&str>,
        always: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        if run.is_session() || self.role_of_run(&run.id).is_some() {
            return Ok(Vec::new());
        }
        let workspace = crate::workspace_key(&run.root, &run.id);
        let mut seqs = self.ensure_coordinator(&workspace)?;
        let roles: Vec<Role> = self
            .journal
            .roles_of(&workspace)?
            .into_iter()
            .filter(|role| Some(role.id.as_str()) != skip)
            .filter(|role| {
                Some(role.id.as_str()) == always
                    || role
                        .subscriptions
                        .iter()
                        .any(|subscription| subscribed(subscription, event, arguments))
            })
            .collect();
        for role in roles {
            let message = OrchestrationMessage {
                id: self.fresh_id("message"),
                run_id: run.id.clone(),
                from: "daemon".into(),
                to: role.id.clone(),
                message_type: event.replace('-', "_"),
                subject: subject.clone(),
                body: body.clone(),
                stage_id: None,
                attempt_id: None,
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
            seqs.extend(self.deliver_to_role(&message)?);
            tracing::debug!(role = %role.id, event, run = %run.id.0, "role subscription event queued");
        }
        Ok(seqs)
    }

    /// `plan-created` for a new plan.
    pub(crate) fn notify_plan_created(&mut self, run_id: &RunId) -> Result<Vec<u64>, DaemonError> {
        let Some(run) = self.run_by_id(run_id) else {
            return Ok(Vec::new());
        };
        let mut body = format!("Plan \"{}\" ({}) was created", run.title, run.id.0);
        match &run.ownership.proposed_by {
            Some(role) => body.push_str(&format!(" by {role}, as a proposal")),
            None => body.push_str(" by the user or an orchestrator"),
        }
        if let Some(parent) = &run.parent {
            body.push_str(&format!(", as a subplan of {}", parent.0));
        }
        if !run.waits.is_empty() {
            let waits: Vec<&str> = run
                .waits
                .iter()
                .map(|wait| wait.run_id.0.as_str())
                .collect();
            body.push_str(&format!("; it waits for {}", waits.join(", ")));
        }
        body.push('.');
        let skip = run.ownership.proposed_by.clone();
        self.notify_plan_event(
            &run,
            "plan-created",
            &[],
            format!("Plan created: {}", run.title),
            body,
            skip.as_deref(),
        )
    }

    /// `plan-landed` after `run_id` landed: the repos that landed since
    /// journal seq `since`.
    pub(crate) fn notify_plan_landed(
        &mut self,
        run_id: &RunId,
        since: u64,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(run) = self.run_by_id(run_id) else {
            return Ok(Vec::new());
        };
        let mut landed = Vec::new();
        for event in self.journal.read_after(since, 10_000)? {
            if let Event::RunLanded {
                run_id: landed_run,
                repo,
                base_branch,
                to,
                ..
            } = event.event
            {
                if landed_run == *run_id {
                    let repo = if repo.is_empty() {
                        "the repo".into()
                    } else {
                        repo
                    };
                    let short: String = to.chars().take(9).collect();
                    landed.push(format!("{repo} into {base_branch} at {short}"));
                }
            }
        }
        if landed.is_empty() {
            return Ok(Vec::new());
        }
        let body = format!(
            "Plan \"{}\" ({}) landed: {}. Plans waiting for it may start now; its knowledge is reviewed separately.",
            run.title,
            run.id.0,
            landed.join("; ")
        );
        self.notify_plan_event(
            &run,
            "plan-landed",
            &[],
            format!("Plan landed: {}", run.title),
            body,
            None,
        )
    }

    /// `plan-archived` for an archived plan.
    pub(crate) fn notify_plan_archived(&mut self, run_id: &RunId) -> Result<Vec<u64>, DaemonError> {
        let Some(run) = self.run_by_id(run_id) else {
            return Ok(Vec::new());
        };
        let landed = run.branches.iter().any(|branch| branch.landed.is_some());
        let body = format!(
            "Plan \"{}\" ({}) was archived{}. Its panes sleep; messages for it come to the Coordinator.",
            run.title,
            run.id.0,
            if landed { " after landing" } else { " without landing" }
        );
        self.notify_plan_event(
            &run,
            "plan-archived",
            &[],
            format!("Plan archived: {}", run.title),
            body,
            None,
        )
    }

    /// `check-failed` for a finished check that failed.
    pub(crate) fn notify_check_failed(&mut self, check: &Check) -> Result<Vec<u64>, DaemonError> {
        if !matches!(check.status, CheckState::Fail | CheckState::Timeout) {
            return Ok(Vec::new());
        }
        let Some(run) = self.run_by_id(&check.run_id) else {
            return Ok(Vec::new());
        };
        let mut arguments = Vec::new();
        let what = match check.purpose {
            CheckPurpose::AfterLanding => {
                arguments.push("after-landing");
                "the after-landing check"
            }
            CheckPurpose::FinalVerification => "the Verify plan check",
            CheckPurpose::Attempt => "a worker's check",
        };
        if check.commands.iter().any(|step| step.remote) {
            arguments.push("host");
        }
        let failing = check
            .failing_command
            .as_deref()
            .map(|command| format!(" Failing: `{command}`."))
            .unwrap_or_default();
        let mut body = format!(
            "{} {} of plan \"{}\" ({}) failed.{failing} Its log: `sambl check log --check {}`.",
            check.id, what, run.title, run.id.0, check.id
        );
        // Pushed work: its CI and deploys ran already, so the Coordinator
        // hears of it whatever it subscribed to.
        let pushed = self.pushed_with(check);
        if let Some(push) = &pushed {
            arguments.push("pushed");
            body.push_str(&format!(
                " This work was pushed to origin already ({} {} at {}, release of {}): fix forward in a plan, and tell the user if a deploy may be broken.",
                if push.repo.is_empty() { "the repo" } else { &push.repo },
                push.base_branch,
                &push.to[..push.to.len().min(7)],
                crate::knowledge::date_of(&push.at),
            ));
        }
        self.notify_plan_event_to(
            &run,
            "check-failed",
            &arguments,
            format!("Check failed: {}", run.title),
            body,
            None,
            pushed.is_some().then_some(COORDINATOR_ROLE),
        )
    }

    /// `brief-escalated` for a plan's brief that went to the user because
    /// nobody answered it in time.
    pub(crate) fn notify_brief_escalated(
        &mut self,
        brief: &Brief,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(run) = brief.run_id.as_ref().and_then(|run| self.run_by_id(run)) else {
            return Ok(Vec::new());
        };
        let body = format!(
            "Brief {} \"{}\" from {} in plan \"{}\" ({}) was not answered in time and went to the user.",
            brief.id, brief.title, brief.from, run.title, run.id.0
        );
        self.notify_plan_event(
            &run,
            "brief-escalated",
            &[],
            format!("Brief escalated: {}", brief.title),
            body,
            None,
        )
    }

    /// Escalations and daily subscriptions, from the wake pump (at most
    /// every [`DUTY_EVERY_MS`]).
    pub(crate) fn pump_role_duties(&mut self) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        let duty = &mut self.sleep.roles.duty;
        if duty
            .last_check
            .is_some_and(|last| now.saturating_sub(last) < DUTY_EVERY_MS)
        {
            return Ok(Vec::new());
        }
        duty.last_check = Some(now);
        let mut seqs = self.escalate_role_messages(now)?;
        seqs.extend(self.fire_daily(now)?);
        seqs.extend(self.pump_orphaned_knowledge(now)?);
        seqs.extend(self.pump_role_memory(now)?);
        Ok(seqs)
    }

    /// Role messages not handed to their role within the escalation time
    /// after its batch window go to the user, one brief per role.
    fn escalate_role_messages(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        let waiting: Vec<(String, PaneId)> = self
            .pending()?
            .iter()
            .filter(|(_, pane)| pane.0.starts_with(ROLE_PANE_PREFIX))
            .cloned()
            .collect();
        let duty = &mut self.sleep.roles.duty;
        duty.seen
            .retain(|id, _| waiting.iter().any(|(waiting, _)| waiting == id));
        for (id, _) in &waiting {
            duty.seen.entry(id.clone()).or_insert(now);
        }
        if waiting.is_empty() {
            return Ok(Vec::new());
        }
        let window = u64::from(self.escalation_minutes()?) * 60_000;
        let mut overdue: HashMap<PaneId, Vec<OrchestrationMessage>> = HashMap::new();
        for (id, pane) in waiting {
            if self.sleep.roles.duty.escalated.contains(&id) {
                continue;
            }
            let Some(role) = self.role_of_pane(&pane) else {
                continue;
            };
            let seen = self.sleep.roles.duty.seen.get(&id).copied().unwrap_or(now);
            let batch_end = role
                .last_wake
                .as_ref()
                .and_then(|wake| wake.at.parse::<u64>().ok())
                .map_or(0, |at| {
                    at.saturating_add(u64::from(role.batch_minutes) * 60_000)
                });
            if seen.max(batch_end).saturating_add(window) > now {
                continue;
            }
            if let Some(message) = self.journal.message(&id)? {
                if message.delivered_at.is_none() && message.undeliverable.is_none() {
                    overdue.entry(pane).or_default().push(message);
                }
            }
        }
        let mut seqs = Vec::new();
        for (pane, messages) in overdue {
            let Some(role) = self.role_of_pane(&pane) else {
                continue;
            };
            let why = format!(
                "it did not take them up within {} min after its batch window",
                window / 60_000
            );
            seqs.extend(self.escalate_to_user(&role, &messages, &why)?);
        }
        Ok(seqs)
    }

    /// The waiting messages of `role` that cannot start, to the user.
    pub(crate) fn escalate_unstartable_role(
        &mut self,
        role: &Role,
        why: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let pane = role_pane_id(&role.workspace_id, &role.id);
        let escalated = self.sleep.roles.duty.escalated.clone();
        let ids: Vec<String> = self
            .pending()?
            .iter()
            .filter(|(id, waiting)| *waiting == pane && !escalated.contains(id))
            .map(|(id, _)| id.clone())
            .collect();
        let mut messages = Vec::new();
        for id in ids {
            if let Some(message) = self.journal.message(&id)? {
                messages.push(message);
            }
        }
        self.escalate_to_user(role, &messages, &format!("it could not start: {why}"))
    }

    /// One brief for the user with `messages` of `role` and why they wait.
    fn escalate_to_user(
        &mut self,
        role: &Role,
        messages: &[OrchestrationMessage],
        why: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        if messages.is_empty() {
            return Ok(Vec::new());
        }
        let mut text = format!(
            "{} ({}) has {} message{} it has not handled: {why}. They stay queued for its next wake; answer what cannot wait yourself.\n",
            role.name,
            role.id,
            messages.len(),
            if messages.len() == 1 { "" } else { "s" }
        );
        for message in messages {
            let subject = if message.subject.trim().is_empty() {
                message.body.lines().next().unwrap_or_default().trim()
            } else {
                message.subject.trim()
            };
            let subject: String = subject.chars().take(120).collect();
            text.push_str(&format!(
                "\n- {} from {} ({}): {subject} (`sambl message show {}`)",
                message.id, message.from, message.message_type, message.id
            ));
        }
        for message in messages {
            self.sleep.roles.duty.escalated.insert(message.id.clone());
        }
        tracing::info!(role = %role.id, messages = messages.len(), why, "role messages escalated to the user");
        self.raise_daemon_brief(crate::briefs::NewBrief {
            run_id: role_run_id(&role.workspace_id, &role.id),
            from: BRIEF_FROM_DAEMON.into(),
            attempt_id: None,
            stage_id: None,
            to: Some(BriefTarget::User),
            urgency: BriefUrgency::Soon,
            title: format!(
                "{}: {} message{} not handled",
                role.name,
                messages.len(),
                if messages.len() == 1 { "" } else { "s" }
            ),
            blocks: vec![BriefBlock::Markdown { text }],
            answer_spec: Some(BriefAnswerKind::Action),
            default_answer: None,
            timeout_secs: None,
            needs_desk: false,
            kind: Some(BRIEF_KIND_ROLE_ESCALATION.into()),
            permission: None,
            actions: vec![BriefAction {
                id: "ok".into(),
                label: "Seen".into(),
                command: None,
                recommended: true,
            }],
        })
    }

    /// `daily:<HH:MM>` subscriptions whose local time passed today and that
    /// did not fire yet today: a workspace summary for the role.
    fn fire_daily(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        let offset = *self
            .sleep
            .roles
            .duty
            .tz_offset_minutes
            .get_or_insert_with(sambl_natives::local_utc_offset_minutes);
        let (today, minute) = local_day(now, offset);
        let mut due = Vec::new();
        for role in self.journal.roles()? {
            let Some(at) = role
                .subscriptions
                .iter()
                .find_map(|subscription| subscription.strip_prefix("daily:").and_then(minute_of))
            else {
                continue;
            };
            let key = (role.workspace_id.clone(), role.id.clone());
            if !self.sleep.roles.duty.daily.contains_key(&key) {
                let last = self.last_daily(&role, offset, &today)?;
                self.sleep.roles.duty.daily.insert(key.clone(), last);
            }
            if minute >= at && self.sleep.roles.duty.daily.get(&key) != Some(&today) {
                due.push((role, key));
            }
        }
        let mut seqs = Vec::new();
        for (role, key) in due {
            self.sleep.roles.duty.daily.insert(key, today.clone());
            let mut body = self.daily_summary(&role.workspace_id)?;
            let promises = promise_lines(&role, &today);
            if !promises.is_empty() {
                body.push('\n');
                body.push_str(&promises.join("\n"));
            }
            if role.id == COORDINATOR_ROLE {
                let orphaned = self.orphaned_knowledge_lines(&role.workspace_id, now)?;
                if !orphaned.is_empty() {
                    body.push('\n');
                    body.push_str(&orphaned.join("\n"));
                }
            }
            let run = role_run_id(&role.workspace_id, &role.id);
            let message = OrchestrationMessage {
                id: self.fresh_id("message"),
                run_id: run,
                from: "daemon".into(),
                to: role.id.clone(),
                message_type: "role_daily".into(),
                subject: format!("Daily summary, {today}"),
                body,
                stage_id: None,
                attempt_id: None,
                created_at: now.to_string(),
                attention_id: None,
                queued_for: None,
                delivered_at: None,
                undeliverable: None,
                route: None,
            };
            seqs.push(self.journal.append(&Event::MessageCreated {
                message: message.clone(),
            })?);
            seqs.extend(self.deliver_to_role(&message)?);
            tracing::info!(role = %role.id, %today, "daily role event queued");
        }
        Ok(seqs)
    }

    /// The local date `role`'s daily event last fired: its newest daily
    /// message, else `today`, so a role that never had one does not wake
    /// for a time already past (its first comes the next day).
    fn last_daily(&self, role: &Role, offset: i32, today: &str) -> Result<String, DaemonError> {
        let run = role_run_id(&role.workspace_id, &role.id);
        let last = self
            .journal
            .messages_of_run(&run)?
            .into_iter()
            .filter(|message| message.message_type == "role_daily" && message.to == role.id)
            .filter_map(|message| message.created_at.parse::<u64>().ok())
            .max();
        Ok(last.map_or_else(|| today.to_string(), |at| local_day(at, offset).0))
    }

    /// The daily summary of a workspace's active plans.
    fn daily_summary(&self, workspace: &str) -> Result<String, DaemonError> {
        let runs: Vec<Run> = self
            .journal
            .runs()?
            .into_iter()
            .filter(|run| {
                !run.archived
                    && !run.is_session()
                    && crate::workspace_key(&run.root, &run.id) == workspace
            })
            .collect();
        if runs.is_empty() {
            let mut lines = vec!["No active plans in this workspace.".to_string()];
            lines.extend(self.release_lines(workspace));
            return Ok(lines.join("\n"));
        }
        let open_briefs = self.journal.open_briefs()?;
        let mut lines = vec![format!("{} active plan(s):", runs.len())];
        for run in runs.iter().take(DAILY_PLANS_MAX) {
            let stages = self.journal.stages_of_run(&run.id)?;
            let done = stages
                .iter()
                .filter(|stage| stage.status == StageStatus::Done)
                .count();
            let failed = stages
                .iter()
                .filter(|stage| stage.status == StageStatus::Failed)
                .count();
            let briefs = open_briefs
                .iter()
                .filter(|brief| brief.run_id.as_ref() == Some(&run.id))
                .count();
            let mut flags = Vec::new();
            if run.paused {
                flags.push(format!(
                    "paused by {}",
                    run.paused_by.as_deref().unwrap_or("user")
                ));
            }
            if !run.waits.is_empty() {
                flags.push("waits".to_string());
            }
            if failed > 0 {
                flags.push(format!("{failed} failed"));
            }
            if briefs > 0 {
                flags.push(format!("{briefs} open brief(s)"));
            }
            if run.owner() != COORDINATOR_ROLE {
                flags.push(format!("owner {}", run.owner()));
            }
            lines.push(format!(
                "- \"{}\" ({}): {done}/{} steps{}",
                run.title,
                run.id.0,
                stages.len(),
                if flags.is_empty() {
                    String::new()
                } else {
                    format!(", {}", flags.join(", "))
                }
            ));
        }
        if runs.len() > DAILY_PLANS_MAX {
            lines.push(format!(
                "- and {} more (sambl plan list)",
                runs.len() - DAILY_PLANS_MAX
            ));
        }
        lines.extend(self.release_lines(workspace));
        Ok(lines.join("\n"))
    }

    /// The daily summary's lines on landed work not pushed yet.
    fn release_lines(&self, workspace: &str) -> Vec<String> {
        let releases = self.release_summary(workspace);
        if releases.is_empty() {
            return Vec::new();
        }
        std::iter::once("Landed work not pushed yet (sambl release status):".to_string())
            .chain(releases)
            .collect()
    }
}

/// The daily summary's lines on `role`'s promises (Rules and promises
/// items with `due:`) that are overdue or due `today` (local date).
pub(crate) fn promise_lines(role: &Role, today: &str) -> Vec<String> {
    let Some(state) = &role.state else {
        return Vec::new();
    };
    let Ok(parsed) = crate::roles::parse_state(&state.body, today) else {
        return Vec::new();
    };
    let mut overdue = Vec::new();
    let mut due_today = Vec::new();
    for rule in &parsed.rules {
        let Some(due) = rule.due.as_deref() else {
            continue;
        };
        let text = rule.text.lines().next().unwrap_or_default();
        if due < today {
            overdue.push(format!("- {} · {text} (due {due})", rule.kind));
        } else if due == today {
            due_today.push(format!("- {} · {text}", rule.kind));
        }
    }
    let mut lines = Vec::new();
    if !overdue.is_empty() {
        lines.push(format!(
            "Overdue in your Rules and promises ({}): keep them, or record in Decisions why they changed:",
            overdue.len()
        ));
        lines.extend(overdue);
    }
    if !due_today.is_empty() {
        lines.push("Due today in your Rules and promises:".to_string());
        lines.extend(due_today);
    }
    lines
}

/// `role:<slug>` of a role ID or bare slug.
fn role_id_of(id: &str) -> String {
    sambl_wire::role_id(id)
}
