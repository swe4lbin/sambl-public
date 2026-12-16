//! `RunStart` (`sambl plan start`): get a plan going without the window.
//!
//! The window launches a plan's orchestrator when the user opens the plan;
//! a plan nobody opens, such as one a role created with no stages, had
//! nothing to plan its stages and never started. Starting it launches its
//! orchestrator (the window's profile: the plan's agent CLI, titled
//! "orchestrator"), or wakes its sleeping one, tells it who started the
//! plan and what to plan, and starts its runnable stages.

use crate::{family, Daemon, DaemonError};
use sambl_wire::*;

/// Longest `request` text a start carries to the orchestrator.
const REQUEST_MAX_CHARS: usize = 4000;

impl Daemon {
    /// `RunStart`: see the command's docs.
    pub(crate) fn start_plan(
        &mut self,
        run_id: &RunId,
        request: Option<String>,
        by: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let reject = |why: String| Err(DaemonError::Rejected(why));
        let runs = self.journal.runs()?;
        let Some(run) = family::find_run(&runs, run_id).cloned() else {
            return reject(format!("unknown plan {}", run_id.0));
        };
        if run.is_session() {
            return reject(format!(
                "{} is a session: it has an agent of its own, nothing to start",
                run_id.0
            ));
        }
        if family::effectively_archived(&runs, &run) {
            return reject(format!(
                "plan {} is archived: restore it first (sambl plan restore --run {})",
                run_id.0, run_id.0
            ));
        }
        if run.paused {
            return reject(format!(
                "plan {} is paused: resume it instead (sambl plan resume --run {})",
                run_id.0, run_id.0
            ));
        }
        let request = request
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        if let Some(text) = &request {
            let chars = text.chars().count();
            if chars > REQUEST_MAX_CHARS {
                return reject(format!(
                    "the request is {chars} characters; the limit is {REQUEST_MAX_CHARS}: put the rest in the plan notes (sambl plan notes)"
                ));
            }
        }
        let author = self.change_author(by.as_deref());
        let mut seqs = Vec::new();
        let launched = self.launch_orchestrator(&run)?;
        seqs.extend(launched.seqs);
        let stages = self.journal.stages_of_run(run_id)?.len();
        let who = if author == "user" {
            "The user".to_string()
        } else {
            author.clone()
        };
        let mut body = format!("{who} started this plan");
        if stages == 0 {
            body.push_str(
                " and it has no stages yet: plan them (sambl plan add) from its title, its notes and the request below",
            );
        }
        body.push('.');
        if let Some(text) = &request {
            body.push_str(&format!("\n\nRequest:\n{text}"));
        }
        if author != "user" {
            body.push_str(&format!(
                "\n\nAsk {author} about it: sambl message send --to {author} --body '...'"
            ));
        }
        seqs.push(self.daemon_notice(
            run_id,
            "plan_started",
            format!("Plan started by {author}: {}", run.title),
            body,
        )?);
        tracing::info!(run = %run_id.0, by = %author, launched = launched.how, stages, "plan started");
        seqs.extend(self.reconcile_runnable_stage(run_id)?);
        Ok(seqs)
    }

    /// The plan's orchestrator running: nothing when one is live, a
    /// sleeping (or dead) one woken, else a new one launched as the window
    /// does, which replaces the run's other orchestrator panes.
    fn launch_orchestrator(&mut self, run: &Run) -> Result<Launched, DaemonError> {
        if self.live_orchestrator(&run.id)?.is_some() {
            return Ok(Launched {
                how: "live",
                seqs: Vec::new(),
            });
        }
        if let Some(pane) = self.orchestrator_pane(&run.id)? {
            match self.wake_pane(&pane.id, false) {
                Ok(seqs) => return Ok(Launched { how: "woken", seqs }),
                Err(error) => {
                    tracing::info!(run = %run.id.0, pane = %pane.id.0, %error, "orchestrator not woken; launching a new one");
                }
            }
        }
        let cli = self.cli_for_run(&run.id)?;
        let binary = cli.binary();
        let args = if cli == AgentCli::Omp {
            vec!["--model".to_string(), "default".to_string()]
        } else {
            Vec::new()
        };
        let pane_id = PaneId(self.fresh_id("pane-orchestrator"));
        let mut seqs = self.execute(Command::AgentSpawn {
            run_id: run.id.clone(),
            pane_id: pane_id.clone(),
            profile: AgentProfile {
                name: format!("orchestrator · {binary}"),
                binary: binary.to_string(),
                args,
                profile: String::new(),
                native_session: None,
                skip_permissions: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                claude_account: None,
                claude_fork_from: None,
            },
        })?;
        // The panes that could not be woken give way to it: nothing revives
        // them beside it (a restart woke them all on 2026-12-01).
        seqs.extend(self.replace_orchestrators(&run.id, &pane_id)?);
        Ok(Launched {
            how: "launched",
            seqs,
        })
    }
}

/// What [`Daemon::launch_orchestrator`] did.
struct Launched {
    how: &'static str,
    seqs: Vec<u64>,
}
