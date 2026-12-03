//! Cloud workers, build stage 4 (docs/adr/009-cloud-workers.md, section 3
//! "Status and messages: a git mailbox, polled"): what a cloud session
//! reports, and what Sambl tells it.
//!
//! The session reports through its orphan status branch
//! (`sambl/cloud/<run>/<attempt>-status`): one empty-tree commit per event,
//! the event in the message's `Sambl-Event:` trailer (the cloud brief,
//! `cloud::cloud_brief_text`, says how). Every `cloud_workers.poll_seconds`
//! one `git ls-remote origin 'refs/heads/sambl/cloud/<run>/*'` per plan and
//! repo reads the branch tips off the daemon lock; a moved status branch is
//! fetched (into `refs/sambl/cloud-status/<attempt>`) and its new commits
//! are applied in order under the lock, each one once
//! (`CloudStatusApplied` keeps the last, across restarts):
//! - `started`: the session id, when the start showed none;
//! - `progress`: a heartbeat and the stage's progress;
//! - `ask`: a question brief to the orchestrator, as `sambl worker ask`
//!   makes, asked as the stage (so its answer comes back to the session);
//! - `done`: succeeded, its result is landed on the plan branch and checked
//!   (`cloud_intake`) before the attempt finishes; failed, it fails;
//! - `failed`: the attempt fails with the reason.
//!
//! Messages to the stage of a running cloud attempt (`sambl message send
//! --to <stage>`, brief answers, nudges) are not typed anywhere: each
//! round, the undelivered ones go to the session together as one
//! follow-up (`deliver::cloud_follow_up`, off the lock), delivered only on
//! `{"ok":true}`. A failed follow-up is retried with backoff and shown in a
//! `cloud-delivery-failed` attention item; after [`DELIVERY_TRIES`] tries
//! its messages are given up (`CloudMessagesFailed`).
//!
//! A status branch that does not move for the plan's
//! `worker_stall_minutes` gets one wake follow-up (`CloudWakeSent`) and
//! `stalled_since`: a session's VM pauses after a few idle minutes and a
//! follow-up resumes it with its files (F18), so a quiet session is woken
//! before it counts as stalled. Still quiet as long again, a
//! `worker-stalled` item with the session link. The wake is journaled: a
//! restart never sends it twice. A stopped cloud attempt (stage skipped or failed by hand, plan
//! paused) is told to stop in a last follow-up, stops being polled (late
//! pushes are ignored) and settles locally; a `cloud-cancelled` item
//! links the session for the user to archive (no CLI can).

use crate::prepare::Access;
use crate::{worktrees, Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Where a fetched status branch is kept in the workspace repo.
pub(crate) const STATUS_REF_PREFIX: &str = "refs/sambl/cloud-status/";

/// Attention kind: follow-ups to a cloud session fail.
pub(crate) const ATTENTION_DELIVERY_FAILED: &str = "cloud-delivery-failed";

/// Attention kind: a cloud attempt was stopped; its session wants archiving.
pub(crate) const ATTENTION_CANCELLED: &str = "cloud-cancelled";

/// `message_type` of the last follow-up a stopped cloud attempt gets.
pub(crate) const STOP_MESSAGE_TYPE: &str = "cloud_stop";

/// What that follow-up says (ADR-009 section 3, "Cancel").
pub(crate) const STOP_TEXT: &str = "Sambl cancelled this stage: stop and push nothing more.";

/// Tries of one follow-up before its messages are given up.
pub(crate) const DELIVERY_TRIES: u32 = 3;

/// Wait before the second and third try (daemon clock ms).
const RETRY_MS: [u64; 2] = [15_000, 60_000];

/// Status commits read per poll at most (the newest ones).
const COMMITS_PER_POLL: usize = 200;

/// The shortest poll interval honoured, whatever the setting says.
pub(crate) const MIN_POLL_SECONDS: u64 = 5;

/// One status event, from a status commit's message.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum StatusEvent {
    Started {
        session: Option<String>,
    },
    Progress {
        progress: f32,
    },
    Ask {
        question: String,
        details: String,
        choices: Vec<String>,
    },
    Done {
        outcome: AttemptStatus,
        summary: String,
    },
    Failed {
        reason: String,
    },
    /// An event Sambl does not know: the branch moved, nothing else.
    Other {
        event: String,
    },
}

/// The event of a status commit's message: its first line, a body, and
/// `Sambl-<Name>: <value>` trailer lines. `None` without `Sambl-Event`.
pub(crate) fn parse_event(message: &str) -> Option<StatusEvent> {
    let mut trailers: Vec<(String, String)> = Vec::new();
    let mut text: Vec<&str> = Vec::new();
    for line in message.lines() {
        let trailer = line
            .trim()
            .strip_prefix("Sambl-")
            .and_then(|rest| rest.split_once(':'))
            .filter(|(name, _)| {
                !name.is_empty()
                    && name
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
            });
        match trailer {
            Some((name, value)) => {
                trailers.push((name.to_ascii_lowercase(), value.trim().to_string()))
            }
            None => text.push(line),
        }
    }
    let first = |name: &str| {
        trailers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    let event = first("event")?.to_ascii_lowercase();
    let subject = text
        .iter()
        .map(|line| line.trim())
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_string();
    let body = {
        let start = text
            .iter()
            .position(|line| !line.trim().is_empty())
            .map_or(text.len(), |at| at + 1);
        text[start..].join("\n").trim().to_string()
    };
    let whole = if body.is_empty() {
        subject.clone()
    } else if subject.is_empty() {
        body.clone()
    } else {
        format!("{subject}\n\n{body}")
    };
    Some(match event.as_str() {
        "started" => StatusEvent::Started {
            session: first("session").filter(|session| {
                !session.is_empty()
                    && session
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
            }),
        },
        "progress" => match first("progress").and_then(|value| value.parse::<f32>().ok()) {
            Some(progress) if progress.is_finite() => StatusEvent::Progress {
                progress: progress.clamp(0.0, 1.0),
            },
            _ => StatusEvent::Other { event },
        },
        "ask" => StatusEvent::Ask {
            question: if subject.is_empty() {
                "The cloud worker asks a question (no text given)".into()
            } else {
                subject
            },
            details: body,
            choices: trailers
                .iter()
                .filter(|(key, value)| key == "choice" && !value.is_empty())
                .map(|(_, value)| value.clone())
                .collect(),
        },
        "done" => {
            let outcome = match first("outcome").map(|value| value.to_ascii_lowercase()) {
                Some(value) if value == "failed" => AttemptStatus::Failed,
                _ => AttemptStatus::Succeeded,
            };
            StatusEvent::Done {
                outcome,
                summary: whole,
            }
        }
        "failed" => StatusEvent::Failed {
            reason: first("reason")
                .filter(|reason| !reason.is_empty())
                .unwrap_or(whole),
        },
        _ => StatusEvent::Other { event },
    })
}

/// The text of one follow-up carrying `messages`, oldest first.
pub(crate) fn follow_up_text(messages: &[OrchestrationMessage]) -> String {
    let one = |message: &OrchestrationMessage| {
        let subject = message.subject.trim();
        let head = if subject.is_empty() {
            format!("From {}:", message.from)
        } else {
            format!("From {} ({subject}):", message.from)
        };
        format!("{head}\n{}", message.body.trim())
    };
    let mut text = match messages {
        [message] => format!("Message from Sambl. {}", one(message)),
        _ => {
            let mut text = format!("{} messages from Sambl, oldest first.", messages.len());
            for (at, message) in messages.iter().enumerate() {
                text.push_str(&format!("\n\n{}. {}", at + 1, one(message)));
            }
            text
        }
    };
    if !messages
        .iter()
        .all(|message| message.message_type == STOP_MESSAGE_TYPE)
    {
        text.push_str("\n\nYou cannot reach Sambl but through your status branch: report there (progress, ask, done), as your brief says.");
    }
    text
}

/// A status event as one line for the step view
/// (`CloudAttempt::status_note`), at most 200 characters.
pub(crate) fn status_note(event: &StatusEvent) -> String {
    let note = match event {
        StatusEvent::Started { .. } => "started".to_string(),
        StatusEvent::Progress { progress } => {
            format!("progress {}%", (progress * 100.0).round() as i64)
        }
        StatusEvent::Ask { question, .. } => format!("asked: {}", first_line(question)),
        StatusEvent::Done {
            outcome: AttemptStatus::Succeeded,
            summary,
        } => format!("done: {}", first_line(summary)),
        StatusEvent::Done { summary, .. } => format!("done, failed: {}", first_line(summary)),
        StatusEvent::Failed { reason } => format!("failed: {}", first_line(reason)),
        StatusEvent::Other { event } => format!("event {event}"),
    };
    if note.chars().count() <= 200 {
        return note;
    }
    let cut: String = note.chars().take(197).collect();
    format!("{cut}...")
}

/// The one wake follow-up of a cloud worker whose status branch stayed
/// quiet: it resumes a paused VM, and says what to do after a reclaim.
pub(crate) fn nudge_text(minutes: u32) -> String {
    format!(
        "Sambl has seen no status event from you for {minutes} minutes. If your session was paused, this message resumed it: carry on where you were. If your work tree lacks the commits you pushed to your result branch (your VM was reclaimed), fetch that branch first. If you are working, push a progress event to your status branch; if you are blocked, an ask event; if you are done, push your result branch and a done event."
    )
}

/// The cloud mailbox's state, in memory.
#[derive(Default)]
pub(crate) struct MailboxState {
    /// When each plan's repo was last polled (daemon clock ms).
    last_poll: HashMap<(RunId, String), u64>,
    /// By attempt id.
    tracks: HashMap<String, Track>,
    /// Failed follow-ups by attempt id.
    retries: HashMap<String, Retry>,
    /// Undelivered stop messages; `None` until read from the journal.
    stops: Option<HashSet<String>>,
    /// When each landing result was last tried (`cloud_intake`), by
    /// attempt id: a held one is tried again a poll interval later.
    pub(crate) landing_tries: HashMap<String, u64>,
}

/// One running cloud attempt's stall state.
struct Track {
    /// When its status branch last moved, or it was first seen.
    last_move: u64,
    nudged_at: Option<u64>,
    flagged: bool,
}

struct Retry {
    tries: u32,
    next_at: u64,
}

/// One status commit read off the lock.
#[derive(Debug, Clone)]
pub(crate) struct StatusCommit {
    pub id: String,
    pub message: String,
}

/// A running cloud attempt whose status branch a poll looks at.
#[derive(Debug, Clone)]
struct Watched {
    attempt_id: String,
    status_branch: String,
    applied: Option<String>,
}

/// One poll: a plan's repo and its running cloud attempts.
pub(crate) struct Poll {
    dir: PathBuf,
    pattern: String,
    watched: Vec<Watched>,
}

/// What a poll read: per attempt, the new status commits (oldest first).
pub(crate) struct Polled {
    read: Vec<(String, Result<Vec<StatusCommit>, String>)>,
}

impl Poll {
    /// `git ls-remote`, then a fetch and the new commits of each moved
    /// status branch. Runs off the daemon lock.
    pub(crate) fn run(self) -> Polled {
        crate::background::progress();
        let tips = match ls_remote(&self.dir, &self.pattern) {
            Ok(tips) => tips,
            Err(error) => {
                tracing::warn!(dir = %self.dir.display(), %error, "cloud status poll failed");
                return Polled {
                    read: self
                        .watched
                        .into_iter()
                        .map(|watched| (watched.attempt_id, Err(error.clone())))
                        .collect(),
                };
            }
        };
        let read = self
            .watched
            .into_iter()
            .filter_map(|watched| {
                let tip = tips.get(&format!("refs/heads/{}", watched.status_branch))?;
                if watched.applied.as_deref() == Some(tip.as_str()) {
                    return None;
                }
                crate::background::progress();
                let commits = new_commits(&self.dir, &watched);
                Some((watched.attempt_id, commits))
            })
            .collect();
        Polled { read }
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = worktrees::quiet_command("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|error| format!("git {}: {error}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            stderr.lines().next().unwrap_or_default().trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Tips of the refs of `origin` matching `pattern`, by ref name.
fn ls_remote(dir: &Path, pattern: &str) -> Result<HashMap<String, String>, String> {
    let out = git(dir, &["ls-remote", "origin", pattern])?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let (sha, name) = line.split_once('\t')?;
            Some((name.trim().to_string(), sha.trim().to_string()))
        })
        .collect())
}

/// Fetch `watched`'s status branch at `tip` and read the commits after the
/// one applied last. History that no longer holds it: the tip alone.
fn new_commits(dir: &Path, watched: &Watched) -> Result<Vec<StatusCommit>, String> {
    let local = format!("{STATUS_REF_PREFIX}{}", watched.attempt_id);
    git(
        dir,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "origin",
            &format!("+refs/heads/{}:{local}", watched.status_branch),
        ],
    )?;
    let fetched = git(dir, &["rev-parse", "--verify", "-q", &local])?
        .trim()
        .to_string();
    let range = match &watched.applied {
        Some(applied)
            if worktrees::quiet_command("git")
                .arg("-C")
                .arg(dir)
                .args(["merge-base", "--is-ancestor", applied, &fetched])
                .status()
                .is_ok_and(|status| status.success()) =>
        {
            vec![format!("{applied}..{fetched}")]
        }
        Some(_) => vec!["-1".to_string(), fetched.clone()],
        None => vec![fetched.clone()],
    };
    let count = format!("--max-count={COMMITS_PER_POLL}");
    let mut args = vec!["log", "--format=%H%x00%B%x1e", count.as_str()];
    args.extend(range.iter().map(String::as_str));
    let out = git(dir, &args)?;
    let mut commits: Vec<StatusCommit> = out
        .split('\x1e')
        .filter_map(|record| {
            let (id, message) = record.trim_start_matches(['\r', '\n']).split_once('\0')?;
            Some(StatusCommit {
                id: id.trim().to_string(),
                message: message.trim().to_string(),
            })
        })
        .filter(|commit| !commit.id.is_empty())
        .collect();
    commits.reverse();
    Ok(commits)
}

/// One follow-up to send: the messages for a session, as one text.
pub(crate) struct Send {
    attempt_id: String,
    session: String,
    dir: PathBuf,
    text: String,
    message_ids: Vec<String>,
}

/// One round of the mailbox: polls due (or all, `force`), their events
/// applied, results landed and checked (`cloud_intake`), stalls, then the
/// follow-ups due. Git and `claude -p` run between looks at the daemon.
pub(crate) fn round<A: Access>(d: &mut A, force: bool) -> Result<Vec<u64>, DaemonError> {
    if d.with(|d| d.cloud_idle())? {
        return Ok(Vec::new());
    }
    let polls = d.with(|d| d.cloud_polls(force))?;
    let mut seqs = Vec::new();
    for poll in polls {
        let polled = poll.run();
        seqs.extend(d.with(|d| d.apply_polled(polled))?);
    }
    seqs.extend(crate::cloud_intake::round(d, force)?);
    seqs.extend(d.with(|d| d.check_cloud_stalls())?);
    let sends = d.with(|d| d.cloud_sends(force))?;
    for send in sends {
        crate::background::progress();
        let outcome = crate::deliver::cloud_follow_up(&send.dir, &send.session, &send.text);
        seqs.extend(d.with(|d| d.record_follow_up(send, outcome))?);
    }
    Ok(seqs)
}

/// Whether `attempt` runs in the cloud now.
pub(crate) fn running_in_cloud(attempt: &StageAttempt) -> bool {
    attempt.status == AttemptStatus::Running
        && attempt.cloud.is_some()
        && attempt.agent_id.is_none()
}

fn attention_id(kind: &str, attempt_id: &str) -> String {
    format!("{kind}:{attempt_id}")
}

impl Daemon {
    /// Nothing for the mailbox to do: no attempt runs in the cloud and no
    /// stop message waits.
    fn cloud_idle(&mut self) -> Result<bool, DaemonError> {
        Ok(self.cloud_stops()?.is_empty()
            && !self.journal.active_attempts()?.iter().any(running_in_cloud))
    }

    /// Whether `message` goes to a cloud session: it is to a stage whose
    /// active attempt runs in the cloud.
    pub(crate) fn for_cloud_session(
        &self,
        message: &OrchestrationMessage,
    ) -> Result<bool, DaemonError> {
        let Some(stage) = self.addressed_stage(&message.run_id, &message.to)? else {
            return Ok(false);
        };
        Ok(self
            .active_attempt(&message.run_id, &stage.id)?
            .is_some_and(|attempt| running_in_cloud(&attempt)))
    }

    /// The polls due now (all, with `force`).
    fn cloud_polls(&mut self, force: bool) -> Result<Vec<Poll>, DaemonError> {
        let running: Vec<StageAttempt> = self
            .journal
            .active_attempts()?
            .into_iter()
            .filter(running_in_cloud)
            .collect();
        let keys: HashSet<(RunId, String)> = running
            .iter()
            .filter_map(|attempt| {
                Some((attempt.run_id.clone(), attempt.cloud.as_ref()?.repo.clone()))
            })
            .collect();
        self.cloud_mail
            .last_poll
            .retain(|key, _| keys.contains(key));
        if running.is_empty() {
            return Ok(Vec::new());
        }
        let interval = u64::from(self.journal.global_settings()?.cloud_workers.poll_seconds)
            .max(MIN_POLL_SECONDS)
            * 1000;
        let now = self.now();
        let mut polls: Vec<((RunId, String), Poll)> = Vec::new();
        for attempt in running {
            let Some(cloud) = attempt.cloud else { continue };
            let key = (attempt.run_id.clone(), cloud.repo.clone());
            let due = force
                || self
                    .cloud_mail
                    .last_poll
                    .get(&key)
                    .is_none_or(|last| now.saturating_sub(*last) >= interval);
            if !due {
                continue;
            }
            let watched = Watched {
                attempt_id: attempt.id.clone(),
                status_branch: cloud.status_branch.clone(),
                applied: cloud.status_commit.clone(),
            };
            if let Some((_, poll)) = polls.iter_mut().find(|(at, _)| *at == key) {
                poll.watched.push(watched);
                continue;
            }
            let Some(run) = self.run_by_id(&attempt.run_id) else {
                continue;
            };
            let Some(dir) = Daemon::repo_dir(&run, &cloud.repo) else {
                continue;
            };
            polls.push((
                key,
                Poll {
                    dir,
                    pattern: format!("refs/heads/sambl/cloud/{}/*", attempt.run_id.0),
                    watched: vec![watched],
                },
            ));
        }
        for (key, _) in &polls {
            self.cloud_mail.last_poll.insert(key.clone(), now);
        }
        Ok(polls.into_iter().map(|(_, poll)| poll).collect())
    }

    /// Apply what a poll read: each new status commit of a still running
    /// cloud attempt, in order, once.
    fn apply_polled(&mut self, polled: Polled) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        for (attempt_id, read) in polled.read {
            let commits = match read {
                Ok(commits) => commits,
                Err(error) => {
                    tracing::warn!(attempt = %attempt_id, %error, "cloud status branch unreadable");
                    continue;
                }
            };
            for commit in commits {
                // Ended meanwhile (done, cancelled): late pushes are ignored.
                let Some(attempt) = self.journal.attempt(&attempt_id)?.filter(running_in_cloud)
                else {
                    break;
                };
                let cloud = attempt.cloud.clone().expect("a cloud attempt");
                if cloud.status_commit.as_deref() == Some(commit.id.as_str()) {
                    continue;
                }
                seqs.extend(self.apply_status_commit(&attempt, &cloud, &commit)?);
            }
        }
        Ok(seqs)
    }

    /// One status commit of running `attempt`: its event, then
    /// `CloudStatusApplied`. The branch moved: the attempt is not stalled.
    fn apply_status_commit(
        &mut self,
        attempt: &StageAttempt,
        cloud: &CloudAttempt,
        commit: &StatusCommit,
    ) -> Result<Vec<u64>, DaemonError> {
        let event = parse_event(&commit.message);
        tracing::info!(attempt = %attempt.id, commit = %commit.id, ?event, "cloud status event");
        let mut seqs = self.cloud_status_moved(attempt)?;
        let mut session = None;
        let note = event.as_ref().map(status_note);
        match event {
            Some(StatusEvent::Started { session: named }) => {
                if cloud.session.is_none() {
                    session = named;
                }
                seqs.extend(self.clear_attention(&attention_id(
                    crate::cloud_start::ATTENTION_START_UNCONFIRMED,
                    &attempt.id,
                ))?);
            }
            Some(StatusEvent::Progress { progress }) => {
                seqs.extend(self.cloud_progress(attempt, progress)?);
            }
            Some(StatusEvent::Ask {
                question,
                details,
                choices,
            }) => {
                seqs.extend(self.cloud_ask(attempt, question, details, choices)?);
            }
            // Its result is landed and checked first (`cloud_intake`).
            Some(StatusEvent::Done {
                outcome: AttemptStatus::Succeeded,
                summary,
            }) => {
                seqs.extend(self.cloud_result_done(attempt, &summary)?);
            }
            Some(StatusEvent::Done { outcome, summary }) => {
                let reason = format!("cloud worker failed: {}", first_line(&summary));
                seqs.extend(self.finish_cloud_attempt(attempt, outcome, &summary, Some(reason))?);
            }
            Some(StatusEvent::Failed { reason }) => {
                let exit = format!("cloud worker failed: {}", first_line(&reason));
                seqs.extend(self.finish_cloud_attempt(
                    attempt,
                    AttemptStatus::Failed,
                    &reason,
                    Some(exit),
                )?);
            }
            Some(StatusEvent::Other { .. }) | None => {}
        }
        seqs.push(self.journal.append(&Event::CloudStatusApplied {
            attempt_id: attempt.id.clone(),
            commit: commit.id.clone(),
            session,
            note,
            at: Self::now_millis().to_string(),
        })?);
        Ok(seqs)
    }

    /// The status branch of `attempt` moved: its stall is over.
    fn cloud_status_moved(&mut self, attempt: &StageAttempt) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        let mut seqs: Vec<u64> = self.journal_heartbeat(attempt)?.into_iter().collect();
        let track = self.cloud_mail.tracks.insert(
            attempt.id.clone(),
            Track {
                last_move: now,
                nudged_at: None,
                flagged: false,
            },
        );
        if attempt.stalled_since.is_some() {
            seqs.push(self.journal.append(&Event::AttemptStallChanged {
                attempt_id: attempt.id.clone(),
                stalled_since: None,
            })?);
        }
        if track.is_some_and(|track| track.flagged) {
            seqs.extend(self.clear_attention(&worker_stalled_attention_id(&attempt.id))?);
        }
        seqs.extend(self.clear_cloud_wake(attempt)?);
        Ok(seqs)
    }

    /// The wake of `attempt` is over (its branch moved, or it waits on a
    /// question): a later quiet spell gets a wake of its own.
    fn clear_cloud_wake(&mut self, attempt: &StageAttempt) -> Result<Vec<u64>, DaemonError> {
        let woken = self
            .journal
            .attempt(&attempt.id)?
            .and_then(|attempt| attempt.cloud)
            .is_some_and(|cloud| cloud.wake_sent_at.is_some());
        if !woken {
            return Ok(Vec::new());
        }
        Ok(vec![self.journal.append(&Event::CloudWakeSent {
            attempt_id: attempt.id.clone(),
            at: None,
        })?])
    }

    /// `progress`: the stage's progress, as `sambl worker progress` sets it.
    fn cloud_progress(
        &mut self,
        attempt: &StageAttempt,
        progress: f32,
    ) -> Result<Vec<u64>, DaemonError> {
        let stage = self.stage_for_run(&attempt.run_id, &attempt.stage_id)?;
        if !matches!(stage.status, StageStatus::Running | StageStatus::Blocked)
            || stage.progress == progress
        {
            return Ok(Vec::new());
        }
        Ok(vec![self.journal.append(&Event::StageUpdated {
            run_id: attempt.run_id.clone(),
            stage_id: stage.id.clone(),
            status: stage.status,
            progress,
            done_items: stage.done_items,
            total_items: stage.total_items,
        })?])
    }

    /// `ask`: the question brief `sambl worker ask` raises, to the
    /// orchestrator, asked as the stage: its answer is a message to the
    /// stage, which goes to the session as a follow-up.
    fn cloud_ask(
        &mut self,
        attempt: &StageAttempt,
        question: String,
        details: String,
        choices: Vec<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut blocks = Vec::new();
        if !details.is_empty() {
            blocks.push(BriefBlock::Markdown { text: details });
        }
        let answer_spec = if choices.is_empty() {
            BriefAnswerKind::Text
        } else {
            blocks.push(BriefBlock::Choice {
                options: choices
                    .into_iter()
                    .enumerate()
                    .map(|(at, label)| BriefOption {
                        id: format!("{}", at + 1),
                        label,
                        description: None,
                    })
                    .collect(),
                recommended: None,
            });
            BriefAnswerKind::Choice
        };
        let (id, seqs) = self.create_brief(
            crate::briefs::NewBrief {
                run_id: attempt.run_id.clone(),
                from: attempt.stage_id.0.clone(),
                attempt_id: Some(attempt.id.clone()),
                stage_id: Some(attempt.stage_id.clone()),
                to: Some(BriefTarget::Orchestrator),
                urgency: BriefUrgency::Blocking,
                title: question,
                blocks,
                answer_spec: Some(answer_spec),
                default_answer: None,
                timeout_secs: None,
                needs_desk: false,
                kind: Some(BRIEF_KIND_QUESTION.into()),
                permission: None,
                actions: Vec::new(),
            },
            None,
        )?;
        tracing::info!(attempt = %attempt.id, brief = %id, "cloud worker asked");
        Ok(seqs)
    }

    /// The attempt and its stage finish as `worker done` finishes them,
    /// with the summary as the report: a `failed` event, or the end of the
    /// intake (`cloud_intake`). No pane is stopped (there is none).
    pub(crate) fn finish_cloud_attempt(
        &mut self,
        attempt: &StageAttempt,
        outcome: AttemptStatus,
        summary: &str,
        exit_reason: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let stage = self.stage_for_run(&attempt.run_id, &attempt.stage_id)?;
        let stage_status = if outcome == AttemptStatus::Succeeded {
            StageStatus::Done
        } else {
            StageStatus::Failed
        };
        if !Self::legal_stage_transition(self.unbriefed_status(&stage)?, stage_status) {
            tracing::warn!(attempt = %attempt.id, from = ?stage.status, to = ?stage_status, "cloud worker done ignored: illegal stage transition");
            return Ok(Vec::new());
        }
        tracing::info!(attempt = %attempt.id, ?outcome, "cloud worker done");
        let (message, events) = self.completion_events(
            attempt,
            &stage,
            outcome,
            summary,
            exit_reason.or_else(|| (!summary.trim().is_empty()).then(|| summary.to_string())),
        );
        let mut seqs = self.journal.append_all(&events)?;
        seqs.extend(self.deliver_message(&message));
        self.cloud_mail.tracks.remove(&attempt.id);
        seqs.extend(self.clear_attention(&worker_stalled_attention_id(&attempt.id))?);
        seqs.extend(self.raise_done_report(&attempt.run_id, &stage, outcome, summary)?);
        if let Err(error) = self.journal.compact_progress() {
            tracing::warn!("compact_progress: {error}");
        }
        if outcome == AttemptStatus::Succeeded {
            seqs.extend(self.child_plan_finished_notice(&attempt.run_id)?);
        }
        seqs.extend(self.reconcile_all_runnable_stages()?);
        Ok(seqs)
    }

    /// `attempt_id`'s session works again (its result was sent back): its
    /// stall clock starts over.
    pub(crate) fn cloud_mail_restart_track(&mut self, attempt_id: &str) {
        self.cloud_mail.tracks.remove(attempt_id);
    }

    /// Nudge, then flag, running cloud attempts whose status branch did
    /// not move for the plan's `worker_stall_minutes`. An attempt with an
    /// open question waits on someone else.
    fn check_cloud_stalls(&mut self) -> Result<Vec<u64>, DaemonError> {
        let running: Vec<StageAttempt> = self
            .journal
            .active_attempts()?
            .into_iter()
            .filter(running_in_cloud)
            .collect();
        let ids: HashSet<&str> = running.iter().map(|attempt| attempt.id.as_str()).collect();
        self.cloud_mail
            .tracks
            .retain(|id, _| ids.contains(id.as_str()));
        if running.is_empty() {
            return Ok(Vec::new());
        }
        let now = self.now();
        let mut asking: HashSet<String> = self.asking_attempts()?;
        asking.extend(
            self.journal
                .attention()?
                .into_iter()
                .filter(|item| item.kind.as_deref() == Some(ATTENTION_QUESTION))
                .filter_map(|item| item.attempt_id),
        );
        // A session whose result is being landed or checked is done for
        // now: Sambl, not the session, is busy.
        asking.extend(
            running
                .iter()
                .filter(|attempt| {
                    attempt
                        .cloud
                        .as_ref()
                        .and_then(|cloud| cloud.intake.as_ref())
                        .is_some_and(|intake| intake.phase != CloudIntakePhase::Returned)
                })
                .map(|attempt| attempt.id.clone()),
        );
        let mut seqs = Vec::new();
        for attempt in &running {
            let run = self.journal.run(&attempt.run_id)?;
            let minutes = self.stall_minutes(run.as_ref())?;
            // A wake sent before a restart is never sent again.
            let woken = attempt
                .cloud
                .as_ref()
                .and_then(|cloud| cloud.wake_sent_at.as_deref())
                .and_then(|at| at.parse::<u64>().ok())
                .map(|at| at.min(now));
            let track = self
                .cloud_mail
                .tracks
                .entry(attempt.id.clone())
                .or_insert(Track {
                    last_move: woken.unwrap_or(now),
                    nudged_at: woken,
                    flagged: false,
                });
            if minutes == 0 || asking.contains(&attempt.id) {
                track.last_move = now;
                let (was_nudged, was_flagged) = (track.nudged_at.is_some(), track.flagged);
                track.nudged_at = None;
                track.flagged = false;
                if was_nudged && attempt.stalled_since.is_some() {
                    seqs.push(self.journal.append(&Event::AttemptStallChanged {
                        attempt_id: attempt.id.clone(),
                        stalled_since: None,
                    })?);
                }
                if was_flagged {
                    seqs.extend(self.clear_attention(&worker_stalled_attention_id(&attempt.id))?);
                }
                seqs.extend(self.clear_cloud_wake(attempt)?);
                continue;
            }
            let window = u64::from(minutes) * 60_000;
            let (last_move, nudged_at, flagged) = (track.last_move, track.nudged_at, track.flagged);
            match nudged_at {
                None if self.elapsed_since(now, last_move) >= window => {
                    tracing::info!(attempt = %attempt.id, minutes, "cloud worker quiet; waking it");
                    if let Some(track) = self.cloud_mail.tracks.get_mut(&attempt.id) {
                        track.nudged_at = Some(now);
                    }
                    seqs.push(self.journal.append(&Event::AttemptStallChanged {
                        attempt_id: attempt.id.clone(),
                        stalled_since: Some(last_move.to_string()),
                    })?);
                    seqs.push(self.journal.append(&Event::CloudWakeSent {
                        attempt_id: attempt.id.clone(),
                        at: Some(now.to_string()),
                    })?);
                    let message = self.daemon_message_to_stage(
                        attempt,
                        crate::stall::NUDGE_MESSAGE_TYPE,
                        "No status event",
                        nudge_text(minutes),
                    );
                    seqs.push(self.journal.append(&Event::MessageCreated { message })?);
                }
                Some(nudged) if !flagged && self.elapsed_since(now, nudged) >= window => {
                    tracing::warn!(attempt = %attempt.id, minutes, "cloud worker still stalled after its nudge");
                    if let Some(track) = self.cloud_mail.tracks.get_mut(&attempt.id) {
                        track.flagged = true;
                    }
                    seqs.extend(self.flag_cloud_stall(
                        attempt,
                        run.is_some(),
                        now.saturating_sub(last_move),
                    )?);
                }
                _ => {}
            }
        }
        Ok(seqs)
    }

    /// The `worker-stalled` item, with the session link, and the
    /// orchestrator's notice.
    fn flag_cloud_stall(
        &mut self,
        attempt: &StageAttempt,
        has_run: bool,
        quiet_ms: u64,
    ) -> Result<Vec<u64>, DaemonError> {
        let stage = self
            .stage_for_run(&attempt.run_id, &attempt.stage_id)
            .map(|stage| stage.title)
            .unwrap_or_else(|_| attempt.stage_id.0.clone());
        let link = attempt
            .cloud
            .as_ref()
            .and_then(|cloud| cloud.url.clone())
            .unwrap_or_else(|| "https://claude.ai/code".into());
        let label = format!(
            "Cloud worker of '{stage}' ({}) pushed no status event for {} minutes and did not react to a nudge. Its session: {link}",
            attempt.id,
            quiet_ms / 60_000
        );
        let mut seqs = vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: worker_stalled_attention_id(&attempt.id),
                label: label.clone(),
                run_id: Some(attempt.run_id.clone()),
                kind: Some(ATTENTION_WORKER_STALLED.into()),
                stage_id: Some(attempt.stage_id.clone()),
                attempt_id: Some(attempt.id.clone()),
                ..AttentionItem::default()
            },
        })?];
        let message = OrchestrationMessage {
            to: "orchestrator".into(),
            message_type: "worker_stalled".into(),
            subject: format!("Cloud worker stalled: {stage}"),
            body: format!(
                "{label}\nNothing was stopped; the user sees it under Needs you. If you know what it needs, tell it: sambl message send --run {} --from orchestrator --to {} --body '...' (sent to the session as a follow-up).",
                attempt.run_id.0, attempt.stage_id.0
            ),
            ..self.daemon_message_to_stage(attempt, "", "", String::new())
        };
        seqs.push(self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?);
        if has_run {
            seqs.extend(self.deliver_message(&message));
        }
        Ok(seqs)
    }

    /// A daemon message to `attempt`'s stage, about `attempt`.
    pub(crate) fn daemon_message_to_stage(
        &mut self,
        attempt: &StageAttempt,
        message_type: &str,
        subject: &str,
        body: String,
    ) -> OrchestrationMessage {
        OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: attempt.run_id.clone(),
            from: "daemon".into(),
            to: attempt.stage_id.0.clone(),
            message_type: message_type.into(),
            subject: subject.into(),
            body,
            stage_id: Some(attempt.stage_id.clone()),
            attempt_id: Some(attempt.id.clone()),
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        }
    }

    /// A cloud `attempt` is being stopped (its stage skipped or failed by
    /// hand, its plan paused): its session is told to stop in a last
    /// follow-up, and the user gets its link to archive it.
    pub(crate) fn cloud_stop_notice(
        &mut self,
        attempt: &StageAttempt,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(cloud) = attempt.cloud.as_ref() else {
            return Ok(Vec::new());
        };
        if cloud.start_begun_at.is_none() {
            return Ok(Vec::new());
        }
        self.cloud_mail.tracks.remove(&attempt.id);
        self.cloud_mail.retries.remove(&attempt.id);
        let message = self.daemon_message_to_stage(
            attempt,
            STOP_MESSAGE_TYPE,
            "Stage cancelled",
            STOP_TEXT.into(),
        );
        let mut seqs = vec![self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?];
        if let Some(stops) = self.cloud_mail.stops.as_mut() {
            stops.insert(message.id.clone());
        }
        let stage = self
            .stage_for_run(&attempt.run_id, &attempt.stage_id)
            .map(|stage| stage.title)
            .unwrap_or_else(|_| attempt.stage_id.0.clone());
        let link = cloud
            .url
            .clone()
            .unwrap_or_else(|| "https://claude.ai/code".into());
        let told = if cloud.session.is_some() {
            "Sambl tells the session to stop and push nothing more"
        } else {
            "its session is unknown, so Sambl cannot tell it to stop"
        };
        tracing::info!(attempt = %attempt.id, "cloud attempt stopped; telling its session");
        seqs.push(self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: attention_id(ATTENTION_CANCELLED, &attempt.id),
                label: format!(
                    "Cloud step '{stage}' was stopped: {told}. Nothing it pushes from now on is used. Archive the session on {link} (Sambl cannot)."
                ),
                run_id: Some(attempt.run_id.clone()),
                kind: Some(ATTENTION_CANCELLED.into()),
                stage_id: Some(attempt.stage_id.clone()),
                attempt_id: Some(attempt.id.clone()),
                ..AttentionItem::default()
            },
        })?);
        Ok(seqs)
    }

    /// Undelivered stop messages, read from the journal once.
    fn cloud_stops(&mut self) -> Result<HashSet<String>, DaemonError> {
        if self.cloud_mail.stops.is_none() {
            let stops = self
                .journal
                .messages()?
                .into_iter()
                .filter(|message| {
                    message.message_type == STOP_MESSAGE_TYPE
                        && message.delivered_at.is_none()
                        && message.undeliverable.is_none()
                })
                .map(|message| message.id)
                .collect();
            self.cloud_mail.stops = Some(stops);
        }
        Ok(self.cloud_mail.stops.clone().unwrap_or_default())
    }

    /// The follow-ups due: per cloud session, its undelivered messages
    /// as one (all of them with `force`, retries' backoff aside).
    fn cloud_sends(&mut self, force: bool) -> Result<Vec<Send>, DaemonError> {
        let now = self.now();
        let mut batches: Vec<(StageAttempt, Vec<OrchestrationMessage>)> = Vec::new();
        let running: Vec<StageAttempt> = self
            .journal
            .active_attempts()?
            .into_iter()
            .filter(running_in_cloud)
            .collect();
        let mut runs: HashMap<RunId, Vec<OrchestrationMessage>> = HashMap::new();
        for attempt in running {
            if !runs.contains_key(&attempt.run_id) {
                let messages = self.journal.messages_of_run(&attempt.run_id)?;
                runs.insert(attempt.run_id.clone(), messages);
            }
            let waiting: Vec<OrchestrationMessage> = runs[&attempt.run_id]
                .iter()
                .filter(|message| {
                    message.to == attempt.stage_id.0
                        && message.from != attempt.stage_id.0
                        && message.message_type != STOP_MESSAGE_TYPE
                        && message.delivered_at.is_none()
                        && message.undeliverable.is_none()
                        && message.queued_for.is_none()
                })
                .cloned()
                .collect();
            if !waiting.is_empty() {
                batches.push((attempt, waiting));
            }
        }
        for id in self.cloud_stops()? {
            let message = self.journal.message(&id)?.filter(|message| {
                message.delivered_at.is_none() && message.undeliverable.is_none()
            });
            let attempt = match &message {
                Some(message) => match message.attempt_id.as_deref() {
                    Some(attempt_id) => self.journal.attempt(attempt_id)?,
                    None => None,
                },
                None => None,
            };
            let (Some(message), Some(attempt)) = (message, attempt) else {
                if let Some(stops) = self.cloud_mail.stops.as_mut() {
                    stops.remove(&id);
                }
                continue;
            };
            match batches.iter_mut().find(|(at, _)| at.id == attempt.id) {
                Some((_, messages)) => messages.push(message),
                None => batches.push((attempt, vec![message])),
            }
        }
        let mut sends = Vec::new();
        for (attempt, mut messages) in batches {
            let Some(cloud) = attempt.cloud.as_ref() else {
                continue;
            };
            // No session known yet: its `started` event will name it.
            let Some(session) = cloud.session.clone() else {
                continue;
            };
            if !force
                && self
                    .cloud_mail
                    .retries
                    .get(&attempt.id)
                    .is_some_and(|retry| now < retry.next_at)
            {
                continue;
            }
            let Some(run) = self.run_by_id(&attempt.run_id) else {
                continue;
            };
            let launcher = self.cloud_launcher_dir(&run, &cloud.repo);
            let dir = if launcher.is_dir() {
                launcher
            } else {
                match Daemon::repo_dir(&run, &cloud.repo) {
                    Some(dir) => dir,
                    None => continue,
                }
            };
            messages.sort_by_key(|message| message.created_at.parse::<u64>().unwrap_or(0));
            sends.push(Send {
                attempt_id: attempt.id.clone(),
                session,
                dir,
                text: follow_up_text(&messages),
                message_ids: messages.into_iter().map(|message| message.id).collect(),
            });
        }
        Ok(sends)
    }

    /// What a follow-up came to: its messages delivered, or one more
    /// failed try (shown; given up after [`DELIVERY_TRIES`]).
    fn record_follow_up(
        &mut self,
        send: Send,
        outcome: crate::deliver::FollowUp,
    ) -> Result<Vec<u64>, DaemonError> {
        let item_id = attention_id(ATTENTION_DELIVERY_FAILED, &send.attempt_id);
        let forget_stops = |d: &mut Daemon| {
            if let Some(stops) = d.cloud_mail.stops.as_mut() {
                for id in &send.message_ids {
                    stops.remove(id);
                }
            }
        };
        let at = Self::now_millis().to_string();
        match outcome {
            Ok(()) => {
                tracing::info!(attempt = %send.attempt_id, messages = send.message_ids.len(), "cloud follow-up delivered");
                self.cloud_mail.retries.remove(&send.attempt_id);
                forget_stops(self);
                let mut seqs = vec![self.journal.append(&Event::CloudMessagesSent {
                    attempt_id: send.attempt_id.clone(),
                    message_ids: send.message_ids.clone(),
                    at,
                })?];
                seqs.extend(self.clear_attention(&item_id)?);
                Ok(seqs)
            }
            Err(error) => {
                let now = self.now();
                let retry = self
                    .cloud_mail
                    .retries
                    .entry(send.attempt_id.clone())
                    .or_insert(Retry {
                        tries: 0,
                        next_at: now,
                    });
                retry.tries += 1;
                let tries = retry.tries;
                let attempt = self.journal.attempt(&send.attempt_id)?;
                let (run_id, stage_id) = attempt
                    .as_ref()
                    .map(|attempt| (Some(attempt.run_id.clone()), Some(attempt.stage_id.clone())))
                    .unwrap_or_default();
                let link = attempt
                    .as_ref()
                    .and_then(|attempt| attempt.cloud.as_ref()?.url.clone())
                    .unwrap_or_else(|| "https://claude.ai/code".into());
                let count = send.message_ids.len();
                let what = if count == 1 {
                    "1 message".to_string()
                } else {
                    format!("{count} messages")
                };
                let mut seqs = Vec::new();
                let label = if tries >= DELIVERY_TRIES {
                    tracing::warn!(attempt = %send.attempt_id, %error, tries, "cloud follow-up given up");
                    self.cloud_mail.retries.remove(&send.attempt_id);
                    forget_stops(self);
                    seqs.push(self.journal.append(&Event::CloudMessagesFailed {
                        attempt_id: send.attempt_id.clone(),
                        message_ids: send.message_ids.clone(),
                        reason: format!("cloud follow-up failed {tries} times: {error}"),
                        at,
                    })?);
                    format!(
                        "Sambl could not send {what} to the cloud session of {} ({tries} tries, last: {error}) and gave up on them: send them again, or look at the session: {link}",
                        send.attempt_id
                    )
                } else {
                    let wait = RETRY_MS[(tries as usize - 1).min(RETRY_MS.len() - 1)];
                    if let Some(retry) = self.cloud_mail.retries.get_mut(&send.attempt_id) {
                        retry.next_at = now + wait;
                    }
                    tracing::warn!(attempt = %send.attempt_id, %error, tries, "cloud follow-up failed; retrying");
                    format!(
                        "Sending {what} to the cloud session of {} failed (try {tries} of {DELIVERY_TRIES}: {error}); Sambl tries again in {} s. Session: {link}",
                        send.attempt_id,
                        wait / 1000
                    )
                };
                // The account's usage limit: the messages wait with it.
                let label = if crate::cloud_start::is_usage_limit(&error) {
                    format!("Usage limit reached. {label}")
                } else {
                    label
                };
                seqs.push(self.journal.append(&Event::AttentionUpserted {
                    item: AttentionItem {
                        id: item_id,
                        label,
                        run_id,
                        kind: Some(ATTENTION_DELIVERY_FAILED.into()),
                        stage_id,
                        attempt_id: Some(send.attempt_id.clone()),
                        ..AttentionItem::default()
                    },
                })?);
                Ok(seqs)
            }
        }
    }
}

/// The first non-blank line of `text`.
pub(crate) fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_messages_parse_into_events() {
        assert_eq!(
            parse_event("started\n\nSambl-Event: started\nSambl-Session: session_01AbCdEf"),
            Some(StatusEvent::Started {
                session: Some("session_01AbCdEf".into())
            })
        );
        assert_eq!(
            parse_event("progress\n\nSambl-Event: progress\nSambl-Progress: 0.4"),
            Some(StatusEvent::Progress { progress: 0.4 })
        );
        assert_eq!(
            parse_event("progress\n\nSambl-Event: progress\nSambl-Progress: 7"),
            Some(StatusEvent::Progress { progress: 1.0 })
        );
        assert_eq!(
            parse_event("progress\n\nSambl-Event: progress\nSambl-Progress: lots"),
            Some(StatusEvent::Other {
                event: "progress".into()
            })
        );
        assert_eq!(
            parse_event(
                "Which database?\n\nThe spec names two.\nBoth work.\n\nSambl-Event: ask\nSambl-Choice: sqlite\nSambl-Choice: postgres\n"
            ),
            Some(StatusEvent::Ask {
                question: "Which database?".into(),
                details: "The spec names two.\nBoth work.".into(),
                choices: vec!["sqlite".into(), "postgres".into()],
            })
        );
        assert_eq!(
            parse_event(
                "Built it\n\nRan cargo test.\n\nSambl-Event: done\nSambl-Outcome: succeeded"
            ),
            Some(StatusEvent::Done {
                outcome: AttemptStatus::Succeeded,
                summary: "Built it\n\nRan cargo test.".into(),
            })
        );
        assert_eq!(
            parse_event("Could not\n\nSambl-Event: done\nSambl-Outcome: FAILED"),
            Some(StatusEvent::Done {
                outcome: AttemptStatus::Failed,
                summary: "Could not".into(),
            })
        );
        assert_eq!(
            parse_event("Tests need Windows\n\nSambl-Event: failed"),
            Some(StatusEvent::Failed {
                reason: "Tests need Windows".into()
            })
        );
        // A session id that is no id is not taken.
        assert_eq!(
            parse_event("started\n\nSambl-Event: started\nSambl-Session: a b;c"),
            Some(StatusEvent::Started { session: None })
        );
        assert_eq!(parse_event("just a commit"), None);
        assert_eq!(
            parse_event("x\n\nSambl-Event: dance"),
            Some(StatusEvent::Other {
                event: "dance".into()
            })
        );
    }

    fn message(from: &str, subject: &str, body: &str, kind: &str) -> OrchestrationMessage {
        OrchestrationMessage {
            id: "message-1".into(),
            run_id: RunId("run-1".into()),
            from: from.into(),
            to: "stage-1".into(),
            message_type: kind.into(),
            subject: subject.into(),
            body: body.into(),
            stage_id: None,
            attempt_id: None,
            created_at: "1".into(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        }
    }

    #[test]
    fn follow_ups_carry_every_message_whole() {
        let long = "x".repeat(4000);
        let one = follow_up_text(&[message("orchestrator", "", &long, "")]);
        assert!(
            one.starts_with("Message from Sambl. From orchestrator:\n"),
            "{one}"
        );
        assert!(one.contains(&long), "no 1500-character cut");
        assert!(one.contains("status branch"), "{one}");
        let two = follow_up_text(&[
            message("orchestrator", "Use sqlite", "sqlite", "brief_answer"),
            message("user", "", "hurry", ""),
        ]);
        assert!(
            two.starts_with("2 messages from Sambl, oldest first."),
            "{two}"
        );
        assert!(
            two.contains("1. From orchestrator (Use sqlite):\nsqlite"),
            "{two}"
        );
        assert!(two.contains("2. From user:\nhurry"), "{two}");
        let stop = follow_up_text(&[message("daemon", "", STOP_TEXT, STOP_MESSAGE_TYPE)]);
        assert!(
            stop.contains(STOP_TEXT) && !stop.contains("status branch"),
            "{stop}"
        );
    }
}
