//! Phone push (docs/remote-access.md, "Notifications on the phone"): Web
//! Push with VAPID (RFC 8030, 8291, 8292) to paired devices, so a phone
//! hears about briefs with the app closed.
//!
//! - Keys: the daemon makes its VAPID key pair once and keeps it in
//!   `journal_meta` (never in the event log, so never in a snapshot or a
//!   stream). Subscriptions live there too, one per device: dropped when the
//!   device is revoked, unsubscribes, or the push service answers 404/410.
//! - What: briefs routed to the user, the desktop notifier's rules
//!   (`notify-model.ts`): blocking and soon ones after a short grace, not a
//!   waiting agent's projected brief nor a Claude Code dialog linked to its
//!   permission brief. fyi briefs only ever go into a digest
//!   (`NotificationSettings.fyi_digest`: off, hourly, when their plan is done).
//! - Grouping: one notification per plan (its tag). Briefs of a plan within
//!   [`GROUP_WINDOW_MS`] of the first collapse into it ("3 agents need you"):
//!   a blocking one alerts again, a soon one updates it silently. Later
//!   briefs replace it and alert, still counting what is open.
//! - Quiet hours (the phone's local time) hold soon briefs, and blocking ones
//!   unless `quiet_hours_blocking`; held briefs go out when they end. No push
//!   while the device has notifications off or the app is in its foreground.
//! - A brief that resolves (answered anywhere, withdrawn, expired) updates
//!   its notification, or closes it when none of its briefs is open.
//! - Payloads carry a title, who asks, the plan, brief ids and the deep link
//!   `/brief/<id>`, plus up to two answer buttons for a short choice: never a
//!   brief's body. The app fetches the rest over its authenticated
//!   connection.
//!
//! [`DevicePush::plan`] decides (pure, clocked by its caller); the daemon
//! turns its payloads into [`PushJob`]s, and the HTTP transport's push thread
//! sends them outside the daemon lock ([`deliver`]).
use crate::{Daemon, DaemonError};
use base64ct::{Base64UrlUnpadded, Encoding as _};
use sambl_wire::{
    Brief, BriefAnswerKind, BriefBlock, BriefSource, BriefTarget, BriefUrgency, FyiDigest,
    NotificationSettings, PushSubscription, QuietHours, RunKind, RunStatus,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use web_push_native::jwt_simple::algorithms::ES256KeyPair;
use web_push_native::p256::elliptic_curve::sec1::ToEncodedPoint as _;

/// A brief answered within this long after it reached the user is never
/// pushed (the desktop notifier's grace).
pub(crate) const PUSH_GRACE_MS: u64 = 3_000;
/// Briefs of one plan within this long of its notification collapse into it.
pub(crate) const GROUP_WINDOW_MS: u64 = 30_000;
/// The hourly fyi digest's spacing.
pub(crate) const DIGEST_EVERY_MS: u64 = 60 * 60 * 1000;
/// A device counts as in the foreground this long after its last "visible"
/// presence (the app repeats it every minute while visible).
pub(crate) const FOREGROUND_TTL_MS: u64 = 90_000;
/// How often the push thread looks for something to send.
pub(crate) const PUSH_TICK: std::time::Duration = std::time::Duration::from_secs(2);
/// Notification titles and bodies are capped.
const TEXT_MAX: usize = 120;
/// Answer buttons only for choices this short (Android shows two).
const MAX_ACTIONS: usize = 2;
const VAPID_KEY: &str = "push_vapid_key";
const SUB_PREFIX: &str = "push_sub:";
/// A device's notifications open on the phone, so a restarted daemon can
/// close those whose briefs resolved while it was down.
const OPEN_PREFIX: &str = "push_open:";
const DIGEST_TAG: &str = "digest";

/// A device's subscription as `journal_meta` keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DeviceSub {
    pub(crate) subscription: PushSubscription,
    pub(crate) enabled: bool,
    /// `Date.getTimezoneOffset()` of the phone: UTC minus local, minutes.
    #[serde(default)]
    pub(crate) tz_offset_minutes: i32,
}

/// One brief as push decides about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PushBrief {
    pub(crate) id: String,
    pub(crate) run_id: Option<String>,
    pub(crate) urgency: BriefUrgency,
    pub(crate) title: String,
    /// "Worker of Build parser", "Sambl", a session's title.
    pub(crate) asker: String,
    /// The plan's or session's title; empty for daemon-wide briefs.
    pub(crate) plan: String,
    /// When it reached the user: escalated, else created (epoch ms). None for
    /// daemon attention items, which carry no time: push counts their grace
    /// from when it first saw them.
    pub(crate) routed_at: Option<u64>,
    pub(crate) actions: Vec<PushAction>,
}

/// A notification button: `choice:<option id>` or `action:<action id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct PushAction {
    pub(crate) action: String,
    pub(crate) title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PushKind {
    Show,
    Close,
}

/// What the service worker gets (encrypted for the device).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct PushPayload {
    pub(crate) kind: PushKind,
    pub(crate) tag: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) body: String,
    /// `/brief/<id>`, the app's deep link.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) url: String,
    pub(crate) brief_ids: Vec<String>,
    /// Alert again (sound, vibration) when it replaces a notification.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) renotify: bool,
    /// A quiet update: replace without alerting.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) silent: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) actions: Vec<PushAction>,
    /// Push service urgency: high for a blocking brief.
    #[serde(skip)]
    pub(crate) urgent: bool,
}

/// How a device's push is set, as of one decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeviceView<'a> {
    pub(crate) settings: &'a NotificationSettings,
    /// The device's own on/off.
    pub(crate) enabled: bool,
    /// The app is in front on the device.
    pub(crate) foreground: bool,
    /// Minutes after the device's local midnight.
    pub(crate) local_minute: u16,
}

#[derive(Debug, Default)]
struct Group {
    started: u64,
    briefs: Vec<String>,
}

/// What one device has been told, memory only but for its open
/// notifications (kept in `journal_meta`, [`DevicePush::restore`]). After a
/// daemon restart (or a new subscription) briefs already open are not
/// pushed again, and notifications of briefs resolved meanwhile close.
#[derive(Debug, Default)]
pub(crate) struct DevicePush {
    started: bool,
    /// When push first saw a brief without a time of its own (attention
    /// items): their grace counts from then.
    first_seen: HashMap<String, u64>,
    /// Briefs dealt with: pushed, seen in the foreground, digested or left
    /// out. Forgotten once they resolve.
    told: HashSet<String>,
    /// Open notifications by tag.
    groups: BTreeMap<String, Group>,
    /// fyi briefs waiting for the digest.
    digest: Vec<String>,
    last_digest: u64,
}

/// Whether `minute` (after local midnight) is in the quiet hours. Start
/// after end spans midnight; equal is off (`notify-model.ts` inQuietHours).
pub(crate) fn in_quiet_hours(quiet: Option<&QuietHours>, minute: u16) -> bool {
    let Some(quiet) = quiet else { return false };
    let (start, end) = (quiet.start_minute % 1440, quiet.end_minute % 1440);
    match start.cmp(&end) {
        std::cmp::Ordering::Equal => false,
        std::cmp::Ordering::Less => minute >= start && minute < end,
        std::cmp::Ordering::Greater => minute >= start || minute < end,
    }
}

/// Minutes after local midnight at `now` for a `getTimezoneOffset()`.
pub(crate) fn local_minute(now: u64, tz_offset_minutes: i32) -> u16 {
    let minutes = (now / 60_000) as i64 - i64::from(tz_offset_minutes);
    minutes.rem_euclid(1440) as u16
}

fn clip(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if line.chars().count() <= TEXT_MAX {
        return line.to_owned();
    }
    let cut: String = line.chars().take(TEXT_MAX - 1).collect();
    format!("{}…", cut.trim_end())
}

fn tag_of(brief: &PushBrief) -> String {
    brief
        .run_id
        .as_ref()
        .map_or_else(|| "sambl".to_owned(), |run| format!("plan-{run}"))
}

fn who(brief: &PushBrief) -> String {
    if brief.plan.is_empty() || brief.plan == brief.asker {
        brief.asker.clone()
    } else {
        format!("{} · {}", brief.asker, brief.plan)
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The notification for a group's open briefs (`ids`, oldest first).
fn group_payload(tag: &str, ids: &[String], open: &HashMap<&str, &PushBrief>) -> PushPayload {
    let briefs: Vec<&PushBrief> = ids
        .iter()
        .filter_map(|id| open.get(id.as_str()).copied())
        .collect();
    let rank = |b: &PushBrief| match b.urgency {
        BriefUrgency::Blocking => 0,
        BriefUrgency::Soon => 1,
        BriefUrgency::Fyi => 2,
    };
    // The most urgent, newest first among equals.
    let lead = briefs
        .iter()
        .rev()
        .min_by_key(|b| rank(b))
        .copied()
        .expect("a group payload has an open brief");
    let digest = tag == DIGEST_TAG || tag.starts_with("digest-");
    let (title, body, actions) = if digest {
        (
            plural(briefs.len(), "update", "updates"),
            clip(&format!("{}: {}", who(lead), lead.title)),
            Vec::new(),
        )
    } else if briefs.len() == 1 {
        (clip(&lead.title), clip(&who(lead)), lead.actions.clone())
    } else {
        let askers: HashSet<&str> = briefs.iter().map(|b| b.asker.as_str()).collect();
        let title = if askers.len() == briefs.len() {
            format!("{} agents need you", briefs.len())
        } else {
            format!("{} briefs need you", briefs.len())
        };
        let place = if lead.plan.is_empty() {
            &lead.asker
        } else {
            &lead.plan
        };
        (title, clip(&format!("{place}: {}", lead.title)), Vec::new())
    };
    PushPayload {
        kind: PushKind::Show,
        tag: tag.to_owned(),
        title,
        body,
        url: format!("/brief/{}", lead.id),
        brief_ids: briefs.iter().map(|b| b.id.clone()).collect(),
        renotify: false,
        silent: false,
        actions,
        urgent: lead.urgency == BriefUrgency::Blocking,
    }
}

fn close_payload(tag: &str, resolved: Vec<String>) -> PushPayload {
    PushPayload {
        kind: PushKind::Close,
        tag: tag.to_owned(),
        title: String::new(),
        body: String::new(),
        url: String::new(),
        brief_ids: resolved,
        renotify: false,
        silent: true,
        actions: Vec::new(),
        urgent: false,
    }
}

impl DevicePush {
    /// A device as of its notifications still open on the phone (by tag),
    /// kept across daemon restarts.
    pub(crate) fn restore(open: BTreeMap<String, Vec<String>>) -> Self {
        Self {
            groups: open
                .into_iter()
                .map(|(tag, briefs)| (tag, Group { started: 0, briefs }))
                .collect(),
            ..Self::default()
        }
    }

    /// Its open notifications by tag, for [`DevicePush::restore`].
    pub(crate) fn open_notifications(&self) -> BTreeMap<String, Vec<String>> {
        self.groups
            .iter()
            .map(|(tag, group)| (tag.clone(), group.briefs.clone()))
            .collect()
    }

    /// What to send this device now. `briefs`: the open, pushable briefs
    /// for the user ([`pushable`]); `done_runs`: plans that finished since
    /// the last call.
    pub(crate) fn plan(
        &mut self,
        briefs: &[PushBrief],
        done_runs: &[String],
        view: &DeviceView,
        now: u64,
    ) -> Vec<PushPayload> {
        let open: HashMap<&str, &PushBrief> = briefs.iter().map(|b| (b.id.as_str(), b)).collect();
        let mut out = Vec::new();
        self.told.retain(|id| open.contains_key(id.as_str()));
        self.digest.retain(|id| open.contains_key(id.as_str()));
        self.first_seen
            .retain(|id, _| open.contains_key(id.as_str()));
        for brief in briefs.iter().filter(|brief| brief.routed_at.is_none()) {
            self.first_seen.entry(brief.id.clone()).or_insert(now);
        }
        if !self.started {
            // Notifications left from before a restart: close (or update)
            // the ones whose briefs resolved meanwhile, once.
            self.close_resolved(&open, &mut out);
            self.started = true;
            self.last_digest = now;
            self.told.extend(open.keys().map(|id| (*id).to_owned()));
            return out;
        }
        let settings = view.settings;
        if !view.enabled || !settings.briefs {
            self.groups.clear();
            self.digest.clear();
            self.told.extend(open.keys().map(|id| (*id).to_owned()));
            return out;
        }
        self.close_resolved(&open, &mut out);
        if view.foreground {
            // Seen in the app: nothing to push now or later.
            self.told.extend(open.keys().map(|id| (*id).to_owned()));
            self.digest.clear();
            return out;
        }
        let quiet = in_quiet_hours(settings.quiet_hours.as_ref(), view.local_minute);
        let mut fresh: BTreeMap<String, Vec<&PushBrief>> = BTreeMap::new();
        for brief in briefs {
            let routed_at = match brief.routed_at {
                Some(at) => at,
                None => self.first_seen.get(&brief.id).copied().unwrap_or(now),
            };
            if self.told.contains(&brief.id) || now < routed_at.saturating_add(PUSH_GRACE_MS) {
                continue;
            }
            match brief.urgency {
                BriefUrgency::Fyi => {
                    self.told.insert(brief.id.clone());
                    if settings.fyi_digest != FyiDigest::Off {
                        self.digest.push(brief.id.clone());
                    }
                }
                urgency => {
                    let breaks_through =
                        urgency == BriefUrgency::Blocking && settings.quiet_hours_blocking;
                    if quiet && !breaks_through {
                        continue; // held until the quiet hours end
                    }
                    self.told.insert(brief.id.clone());
                    fresh.entry(tag_of(brief)).or_default().push(brief);
                }
            }
        }
        for (tag, new) in fresh {
            let group = self.groups.entry(tag.clone()).or_default();
            let within = !group.briefs.is_empty() && now < group.started + GROUP_WINDOW_MS;
            if !within {
                group.started = now;
            }
            group.briefs.extend(new.iter().map(|b| b.id.clone()));
            let blocking = new.iter().any(|b| b.urgency == BriefUrgency::Blocking);
            let mut payload = group_payload(&tag, &group.briefs, &open);
            // A soon brief joining a fresh notification updates it quietly.
            payload.renotify = !within || blocking;
            payload.silent = !payload.renotify;
            out.push(payload);
        }
        if !quiet && !self.digest.is_empty() {
            match settings.fyi_digest {
                FyiDigest::Off => self.digest.clear(),
                FyiDigest::Hourly if now >= self.last_digest + DIGEST_EVERY_MS => {
                    let ids = std::mem::take(&mut self.digest);
                    self.last_digest = now;
                    out.push(self.digest_group(DIGEST_TAG.to_owned(), ids, &open, now));
                }
                FyiDigest::Hourly => {}
                FyiDigest::PlanDone => {
                    for run in done_runs {
                        let (ids, rest): (Vec<String>, Vec<String>) =
                            std::mem::take(&mut self.digest)
                                .into_iter()
                                .partition(|id| {
                                    open.get(id.as_str())
                                        .is_some_and(|b| b.run_id.as_deref() == Some(run))
                                });
                        self.digest = rest;
                        if !ids.is_empty() {
                            out.push(self.digest_group(format!("digest-{run}"), ids, &open, now));
                        }
                    }
                }
            }
        }
        out
    }

    /// Resolved briefs: update their notification, or close it.
    fn close_resolved(&mut self, open: &HashMap<&str, &PushBrief>, out: &mut Vec<PushPayload>) {
        let tags: Vec<String> = self.groups.keys().cloned().collect();
        for tag in tags {
            let group = self.groups.get_mut(&tag).expect("listed");
            let (kept, resolved): (Vec<String>, Vec<String>) = std::mem::take(&mut group.briefs)
                .into_iter()
                .partition(|id| open.contains_key(id.as_str()));
            group.briefs = kept;
            if resolved.is_empty() {
                continue;
            }
            if group.briefs.is_empty() {
                self.groups.remove(&tag);
                out.push(close_payload(&tag, resolved));
            } else {
                let mut update = group_payload(&tag, &group.briefs, open);
                update.silent = true;
                out.push(update);
            }
        }
    }

    fn digest_group(
        &mut self,
        tag: String,
        ids: Vec<String>,
        open: &HashMap<&str, &PushBrief>,
        now: u64,
    ) -> PushPayload {
        let mut payload = group_payload(&tag, &ids, open);
        payload.urgent = false;
        self.groups.insert(
            tag,
            Group {
                started: now,
                briefs: ids,
            },
        );
        payload
    }
}

/// Answer buttons for a brief: a choice of at most two options, or at most
/// two daemon actions the daemon carries out. None for briefs best answered
/// at a desk, permission prompts (three answers) and free text.
fn push_actions(brief: &Brief) -> Vec<PushAction> {
    if brief.needs_desk || brief.permission.is_some() {
        return Vec::new();
    }
    let actions: Vec<PushAction> = match brief.answer_spec {
        BriefAnswerKind::Choice => brief
            .blocks
            .iter()
            .flat_map(|block| match block {
                BriefBlock::Choice { options, .. } => options.clone(),
                _ => Vec::new(),
            })
            .map(|option| PushAction {
                action: format!("choice:{}", option.id),
                title: clip(&option.label),
            })
            .collect(),
        BriefAnswerKind::Action => brief
            .actions
            .iter()
            .filter(|action| action.command.is_some())
            .map(|action| PushAction {
                action: format!("action:{}", action.id),
                title: clip(&action.label),
            })
            .collect(),
        _ => Vec::new(),
    };
    if actions.len() > MAX_ACTIONS {
        Vec::new()
    } else {
        actions
    }
}

/// Whether a brief may reach the phone at all (the desktop notifier's
/// `notifiableBriefs`, fyi included for the digest): open, for the user,
/// not a waiting agent's projection (no push for a finished turn) and not a
/// projected item linked with another open brief (a Claude Code dialog and
/// its permission brief are one prompt; the permission brief tells).
pub(crate) fn pushable(briefs: &[Brief]) -> Vec<&Brief> {
    let open: HashSet<&str> = briefs
        .iter()
        .filter(|b| b.is_open() && b.to == BriefTarget::User)
        .map(|b| b.id.as_str())
        .collect();
    briefs
        .iter()
        .filter(|b| open.contains(b.id.as_str()))
        .filter(|b| {
            b.source != BriefSource::Attention
                || (b.kind.as_deref() != Some(sambl_wire::ATTENTION_WAITING)
                    && !b.linked.as_deref().is_some_and(|id| open.contains(id)))
        })
        .collect()
}

/// What push knows of a brief: its title, who asks and where, never its
/// blocks.
pub(crate) fn push_brief(brief: &Brief, asker: String, plan: String) -> PushBrief {
    let millis = |at: &str| at.parse::<u64>().ok().filter(|at| *at > 0);
    PushBrief {
        id: brief.id.clone(),
        run_id: brief.run_id.as_ref().map(|id| id.0.clone()),
        urgency: brief.urgency,
        title: brief.title.clone(),
        asker,
        plan,
        routed_at: millis(brief.escalated_at.as_deref().unwrap_or(&brief.created_at)),
        actions: push_actions(brief),
    }
}

/// A device's push job: an encrypted Web Push request to make.
#[derive(Debug, Clone)]
pub(crate) struct PushJob {
    pub(crate) device_id: String,
    pub(crate) subscription: PushSubscription,
    pub(crate) payload: PushPayload,
    vapid: Vec<u8>,
    contact: String,
}

#[derive(Debug)]
pub(crate) enum DeliverError {
    /// 404/410: the subscription is gone; drop it.
    Gone(u16),
    Failed(String),
}

impl std::fmt::Display for DeliverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeliverError::Gone(status) => write!(
                f,
                "the push service no longer knows this subscription ({status}); turn notifications on again on the phone"
            ),
            DeliverError::Failed(why) => f.write_str(why),
        }
    }
}

/// RFC 8030 `Topic`: an undelivered message with the same topic is replaced.
fn topic(tag: &str) -> String {
    use sha2::Digest;
    Base64UrlUnpadded::encode_string(&sha2::Sha256::digest(tag.as_bytes())[..24])
}

/// The encrypted Web Push request for a job (RFC 8291 aes128gcm, VAPID).
fn push_request(job: &PushJob) -> Result<ureq::http::Request<Vec<u8>>, DeliverError> {
    let failed = |why: String| DeliverError::Failed(why);
    let key =
        ES256KeyPair::from_bytes(&job.vapid).map_err(|e| failed(format!("vapid key: {e}")))?;
    let p256dh = Base64UrlUnpadded::decode_vec(job.subscription.p256dh.trim_end_matches('='))
        .map_err(|_| failed("subscription p256dh is not base64url".into()))?;
    let auth = Base64UrlUnpadded::decode_vec(job.subscription.auth.trim_end_matches('='))
        .map_err(|_| failed("subscription auth is not base64url".into()))?;
    if auth.len() != 16 {
        return Err(failed("subscription auth is not 16 bytes".into()));
    }
    let endpoint = job
        .subscription
        .endpoint
        .parse()
        .map_err(|_| failed("subscription endpoint is not a URL".into()))?;
    let ua_public = web_push_native::p256::PublicKey::from_sec1_bytes(&p256dh)
        .map_err(|_| failed("subscription p256dh is not a P-256 key".into()))?;
    let body = serde_json::to_vec(&job.payload).unwrap_or_default();
    let ttl = match job.payload.kind {
        PushKind::Show => 12 * 60 * 60,
        PushKind::Close => 60 * 60,
    };
    let mut request = web_push_native::WebPushBuilder::new(
        endpoint,
        ua_public,
        web_push_native::Auth::clone_from_slice(&auth),
    )
    .with_valid_duration(std::time::Duration::from_secs(ttl))
    .with_vapid(&key, &job.contact)
    .build(body)
    .map_err(|e| failed(format!("encrypting the push failed: {e}")))?;
    let headers = request.headers_mut();
    let urgency = if job.payload.urgent { "high" } else { "normal" };
    headers.insert("Urgency", urgency.parse().expect("ascii"));
    if let Ok(value) = topic(&job.payload.tag).parse() {
        headers.insert("Topic", value);
    }
    Ok(request)
}

/// Encrypt and send one push. Blocking; the HTTP transport calls it outside
/// the daemon lock.
pub(crate) fn deliver(job: &PushJob) -> Result<(), DeliverError> {
    let failed = |why: String| DeliverError::Failed(why);
    let request = push_request(job)?;
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(15)))
            .http_status_as_error(false)
            .https_only(true)
            .build(),
    );
    let response = agent
        .run(request)
        .map_err(|e| failed(format!("push service unreachable: {e}")))?;
    match response.status().as_u16() {
        200..=299 => Ok(()),
        status @ (404 | 410) => Err(DeliverError::Gone(status)),
        status => Err(failed(format!("push service answered {status}"))),
    }
}

/// Push state the daemon keeps in memory.
#[derive(Default)]
pub(crate) struct PushState {
    /// Subscriptions by device, read from `journal_meta` on first use.
    subs: Option<BTreeMap<String, DeviceSub>>,
    devices: HashMap<String, DevicePush>,
    /// Last "in the foreground" presence by device (epoch ms).
    foreground: HashMap<String, u64>,
    /// The iOS app's device -> the web app's device on the same phone, as
    /// its last presence said ([`device_in_front`]). Memory only.
    same_phone: HashMap<String, String>,
    /// Plans done as of the last tick; `None` before the first.
    done_runs: Option<HashSet<String>>,
}

/// Whether `device_id` counts as in front at `now`: its own presence, or
/// that of the iOS app on the same phone (docs/mobile/notifications.md), so
/// a phone with both is not notified twice for one brief.
pub(crate) fn device_in_front(
    foreground: &HashMap<String, u64>,
    same_phone: &HashMap<String, String>,
    device_id: &str,
    now: u64,
) -> bool {
    let fresh = |id: &str| {
        foreground
            .get(id)
            .is_some_and(|at| now < at + FOREGROUND_TTL_MS)
    };
    fresh(device_id)
        || same_phone
            .iter()
            .any(|(app, web)| web == device_id && fresh(app))
}

fn base64url(bytes: &[u8]) -> String {
    Base64UrlUnpadded::encode_string(bytes)
}

impl Daemon {
    fn push_subs(&mut self) -> Result<&mut BTreeMap<String, DeviceSub>, DaemonError> {
        if self.push.subs.is_none() {
            let subs = self
                .journal
                .meta_with_prefix(SUB_PREFIX)?
                .into_iter()
                .filter_map(|(key, value)| {
                    let sub = serde_json::from_str::<DeviceSub>(&value).ok()?;
                    Some((key[SUB_PREFIX.len()..].to_owned(), sub))
                })
                .collect();
            self.push.subs = Some(subs);
        }
        Ok(self.push.subs.as_mut().expect("loaded"))
    }

    /// A device's push state as of its notifications kept open on the phone.
    fn push_restore(&self, device_id: &str) -> DevicePush {
        let open = self
            .journal
            .meta(&format!("{OPEN_PREFIX}{device_id}"))
            .ok()
            .flatten()
            .and_then(|value| serde_json::from_str(&value).ok())
            .unwrap_or_default();
        DevicePush::restore(open)
    }

    fn save_sub(&mut self, device_id: &str, sub: Option<DeviceSub>) -> Result<(), DaemonError> {
        let key = format!("{SUB_PREFIX}{device_id}");
        if sub.is_none() {
            // Unsubscribed or revoked: its notifications go with it.
            self.journal
                .set_meta(&format!("{OPEN_PREFIX}{device_id}"), None)?;
        }
        let value = sub
            .as_ref()
            .map(|sub| serde_json::to_string(sub).unwrap_or_default());
        self.journal.set_meta(&key, value.as_deref())?;
        let subs = self.push_subs()?;
        match sub {
            Some(sub) => {
                subs.insert(device_id.to_owned(), sub);
            }
            None => {
                subs.remove(device_id);
            }
        }
        self.push.devices.remove(device_id);
        Ok(())
    }

    /// The VAPID private key (raw P-256 scalar), made on first use.
    fn vapid_key(&mut self) -> Result<Vec<u8>, DaemonError> {
        if let Some(raw) = self.journal.meta(VAPID_KEY)? {
            if let Ok(bytes) = Base64UrlUnpadded::decode_vec(&raw) {
                if ES256KeyPair::from_bytes(&bytes).is_ok() {
                    return Ok(bytes);
                }
            }
        }
        let bytes = ES256KeyPair::generate().to_bytes();
        self.journal.set_meta(VAPID_KEY, Some(&base64url(&bytes)))?;
        Ok(bytes)
    }

    /// The VAPID public key (uncompressed point, base64url): the
    /// `applicationServerKey` a phone subscribes with.
    pub(crate) fn push_public_key(&mut self) -> Result<String, DaemonError> {
        let raw = self.vapid_key()?;
        let secret = web_push_native::p256::SecretKey::from_slice(&raw)
            .map_err(|_| DaemonError::Rejected("the stored push key is damaged".into()))?;
        Ok(base64url(
            secret.public_key().to_encoded_point(false).as_bytes(),
        ))
    }

    /// `None` = not subscribed; else the device's on/off.
    pub(crate) fn push_enabled(&mut self, device_id: &str) -> Option<bool> {
        self.push_subs().ok()?.get(device_id).map(|sub| sub.enabled)
    }

    fn push_device(&self, device_id: Option<String>) -> Result<String, DaemonError> {
        let id = device_id
            .filter(|id| !id.is_empty())
            .ok_or_else(|| DaemonError::Rejected("name the paired device (device_id)".into()))?;
        if !self.remote_device_active(&id) {
            return Err(DaemonError::Rejected(format!("unknown device {id}")));
        }
        Ok(id)
    }

    /// `PushSubscribe`, `PushSetEnabled`, `PushPresence`: memory and
    /// `journal_meta` only, nothing journaled as an event.
    pub(crate) fn execute_push(
        &mut self,
        cmd: sambl_wire::Command,
    ) -> Result<Vec<u64>, DaemonError> {
        use sambl_wire::Command;
        match cmd {
            Command::PushSubscribe {
                device_id,
                subscription,
                tz_offset_minutes,
            } => {
                let id = self.push_device(device_id)?;
                let sub = match subscription {
                    Some(subscription) => {
                        let endpoint = subscription.endpoint.trim();
                        if !endpoint.starts_with("https://") {
                            return Err(DaemonError::Rejected(
                                "a push endpoint is an https:// URL".into(),
                            ));
                        }
                        Some(DeviceSub {
                            subscription,
                            enabled: true,
                            tz_offset_minutes: tz_offset_minutes.unwrap_or_default(),
                        })
                    }
                    None => None,
                };
                self.save_sub(&id, sub)?;
            }
            Command::PushSetEnabled { device_id, enabled } => {
                let id = self.push_device(device_id)?;
                let mut sub = self.push_subs()?.get(&id).cloned().ok_or_else(|| {
                    DaemonError::Rejected("this device has no push subscription yet".into())
                })?;
                sub.enabled = enabled;
                self.save_sub(&id, Some(sub))?;
            }
            Command::PushPresence {
                device_id,
                foreground,
                tz_offset_minutes,
                web_device_id,
            } => {
                let id = self.push_device(device_id)?;
                // Any paired device may already answer every brief; naming
                // another paired device here only holds that one's push back
                // while this app is in front, so no more proof is asked.
                match web_device_id.filter(|web| *web != id && self.remote_device_active(web)) {
                    Some(web) => {
                        self.push.same_phone.insert(id.clone(), web);
                    }
                    None => {
                        self.push.same_phone.remove(&id);
                    }
                }
                if foreground {
                    self.push.foreground.insert(id.clone(), Self::now_millis());
                } else {
                    self.push.foreground.remove(&id);
                }
                let changed = tz_offset_minutes.and_then(|tz| {
                    let sub = self.push_subs().ok()?.get(&id)?;
                    (sub.tz_offset_minutes != tz).then(|| DeviceSub {
                        tz_offset_minutes: tz,
                        ..sub.clone()
                    })
                });
                if let Some(sub) = changed {
                    let key = format!("{SUB_PREFIX}{id}");
                    self.journal
                        .set_meta(&key, Some(&serde_json::to_string(&sub).unwrap_or_default()))?;
                    self.push_subs()?.insert(id, sub);
                }
            }
            other => {
                return Err(DaemonError::Rejected(format!(
                    "{} is served by the HTTP daemon",
                    crate::remote::command_kind(&other)
                )))
            }
        }
        Ok(Vec::new())
    }

    /// A revoked device's subscription goes with it.
    pub(crate) fn push_forget(&mut self, device_id: &str) {
        self.push.foreground.remove(device_id);
        self.push
            .same_phone
            .retain(|app, web| app != device_id && web != device_id);
        if let Err(error) = self.save_sub(device_id, None) {
            tracing::warn!(%error, "dropping a push subscription failed");
        }
    }

    /// The push service no longer knows `endpoint` (404/410): drop it, unless
    /// the device subscribed anew meanwhile.
    pub(crate) fn push_gone(&mut self, device_id: &str, endpoint: &str) {
        let current = self
            .push_subs()
            .ok()
            .and_then(|subs| subs.get(device_id))
            .is_some_and(|sub| sub.subscription.endpoint == endpoint);
        if current {
            self.push_forget(device_id);
        }
    }

    fn push_contact(&self) -> String {
        let url = self.remote_settings().public_url;
        let url = url.trim().trim_end_matches('/');
        if url.starts_with("https://") {
            url.to_owned()
        } else {
            "mailto:sambl@localhost".into()
        }
    }

    fn push_job(
        &mut self,
        device_id: &str,
        sub: &DeviceSub,
        payload: PushPayload,
    ) -> Result<PushJob, DaemonError> {
        Ok(PushJob {
            device_id: device_id.to_owned(),
            subscription: sub.subscription.clone(),
            payload,
            vapid: self.vapid_key()?,
            contact: self.push_contact(),
        })
    }

    /// `PushTest`: the job for a test notification.
    pub(crate) fn push_test_job(
        &mut self,
        device_id: Option<String>,
    ) -> Result<PushJob, DaemonError> {
        let id = self.push_device(device_id)?;
        let sub = self.push_subs()?.get(&id).cloned().ok_or_else(|| {
            DaemonError::Rejected(
                "this device has no push subscription; turn notifications on first".into(),
            )
        })?;
        let payload = PushPayload {
            kind: PushKind::Show,
            tag: "test".into(),
            title: "Sambl test notification".into(),
            body: "Notifications reach this device.".into(),
            url: "/".into(),
            brief_ids: Vec::new(),
            renotify: true,
            silent: false,
            actions: Vec::new(),
            urgent: true,
        };
        self.push_job(&id, &sub, payload)
    }

    /// The open briefs push may tell about, named for the notification.
    fn push_briefs(&self) -> Result<Vec<PushBrief>, DaemonError> {
        let mut briefs = self.journal.briefs()?;
        briefs.extend(sambl_wire::attention_briefs(&self.journal.attention()?));
        sambl_wire::link_permission_dialogs(&mut briefs);
        let pushable = pushable(&briefs);
        if pushable.is_empty() {
            return Ok(Vec::new());
        }
        let runs = self.journal.runs()?;
        Ok(pushable
            .into_iter()
            .map(|brief| {
                let run = brief
                    .run_id
                    .as_ref()
                    .and_then(|id| runs.iter().find(|run| run.id == *id));
                let plan = run.map(|run| run.title.clone()).unwrap_or_default();
                let asker = if brief.from == "daemon" {
                    "Sambl".to_owned()
                } else if run.is_some_and(|run| run.kind == RunKind::Session) {
                    plan.clone()
                } else if let (Some(run), Some(stage)) = (run, brief.stage_id.as_ref()) {
                    let title = self
                        .journal
                        .stage(&run.id, stage)
                        .ok()
                        .flatten()
                        .map_or_else(|| "a step".to_owned(), |stage| stage.title);
                    format!("Worker of {title}")
                } else if brief.attempt_id.is_some() {
                    format!(
                        "Agent in {}",
                        if plan.is_empty() { "a plan" } else { &plan }
                    )
                } else {
                    format!(
                        "Orchestrator of {}",
                        if plan.is_empty() { "a plan" } else { &plan }
                    )
                };
                push_brief(brief, asker, plan)
            })
            .collect())
    }

    /// What to push now, to every subscribed device. Cheap while remote
    /// access is off or nobody subscribed.
    pub(crate) fn push_tick(&mut self) -> Vec<PushJob> {
        match self.try_push_tick() {
            Ok(jobs) => jobs,
            Err(error) => {
                tracing::warn!(%error, "push tick failed");
                Vec::new()
            }
        }
    }

    fn try_push_tick(&mut self) -> Result<Vec<PushJob>, DaemonError> {
        if !self.remote_settings().enabled {
            return Ok(Vec::new());
        }
        let subs: Vec<(String, DeviceSub)> = self
            .push_subs()?
            .iter()
            .map(|(id, sub)| (id.clone(), sub.clone()))
            .collect::<Vec<_>>()
            .into_iter()
            .filter(|(id, _)| self.remote.is_active(id))
            .collect();
        if subs.is_empty() {
            return Ok(Vec::new());
        }
        let now = Self::now_millis();
        let done: HashSet<String> = self
            .journal
            .runs()?
            .into_iter()
            .filter(|run| run.status == RunStatus::Done)
            .map(|run| run.id.0)
            .collect();
        let done_runs: Vec<String> = match &self.push.done_runs {
            Some(before) => done.difference(before).cloned().collect(),
            None => Vec::new(),
        };
        self.push.done_runs = Some(done);
        let briefs = self.push_briefs()?;
        let settings = self.journal.global_settings()?.notifications;
        let mut jobs = Vec::new();
        for (device_id, sub) in subs {
            let foreground = device_in_front(
                &self.push.foreground,
                &self.push.same_phone,
                &device_id,
                now,
            );
            let view = DeviceView {
                settings: &settings,
                enabled: sub.enabled,
                foreground,
                local_minute: local_minute(now, sub.tz_offset_minutes),
            };
            if !self.push.devices.contains_key(&device_id) {
                let restored = self.push_restore(&device_id);
                self.push.devices.insert(device_id.clone(), restored);
            }
            let device = self.push.devices.get_mut(&device_id).expect("inserted");
            let before = device.open_notifications();
            let payloads = device.plan(&briefs, &done_runs, &view, now);
            let after = device.open_notifications();
            if after != before {
                let key = format!("{OPEN_PREFIX}{device_id}");
                let value =
                    (!after.is_empty()).then(|| serde_json::to_string(&after).unwrap_or_default());
                self.journal.set_meta(&key, value.as_deref())?;
            }
            for payload in payloads {
                jobs.push(self.push_job(&device_id, &sub, payload)?);
            }
        }
        Ok(jobs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brief(id: &str, run: &str, urgency: BriefUrgency, at: u64) -> PushBrief {
        PushBrief {
            id: id.into(),
            run_id: Some(run.into()),
            urgency,
            title: format!("Question {id}"),
            asker: format!("Worker of {id}"),
            plan: "Checkout".into(),
            routed_at: Some(at),
            actions: Vec::new(),
        }
    }

    fn view(settings: &NotificationSettings) -> DeviceView<'_> {
        DeviceView {
            settings,
            enabled: true,
            foreground: false,
            local_minute: 12 * 60,
        }
    }

    /// A device past its first look (briefs open then are never pushed).
    fn started() -> DevicePush {
        let mut device = DevicePush::default();
        let settings = NotificationSettings::default();
        assert!(device.plan(&[], &[], &view(&settings), 0).is_empty());
        device
    }

    #[test]
    fn briefs_of_a_plan_within_the_window_collapse_and_resolving_closes() {
        let settings = NotificationSettings::default();
        let mut device = started();
        let a = brief("a", "run-1", BriefUrgency::Soon, 1_000);
        // Within the grace nothing goes out; then the first alerts.
        assert!(device
            .plan(std::slice::from_ref(&a), &[], &view(&settings), 2_000)
            .is_empty());
        let first = device.plan(std::slice::from_ref(&a), &[], &view(&settings), 4_000);
        assert_eq!(first.len(), 1);
        assert_eq!(
            (first[0].tag.as_str(), first[0].url.as_str()),
            ("plan-run-1", "/brief/a")
        );
        assert!(first[0].renotify);
        // Two more within 30 s: one notification, "3 agents need you"; a
        // soon one updates quietly, a blocking one alerts again.
        let b = brief("b", "run-1", BriefUrgency::Soon, 5_000);
        let soon = device.plan(&[a.clone(), b.clone()], &[], &view(&settings), 9_000);
        assert_eq!(
            (soon[0].title.as_str(), soon[0].silent),
            ("2 agents need you", true)
        );
        let c = brief("c", "run-1", BriefUrgency::Blocking, 9_000);
        let all = [a.clone(), b.clone(), c.clone()];
        let grouped = device.plan(&all, &[], &view(&settings), 13_000);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].title, "3 agents need you");
        assert_eq!(grouped[0].url, "/brief/c", "the blocking one leads");
        assert!(grouped[0].renotify && grouped[0].urgent);
        // Answered on the desktop: the count drops, then it closes.
        let update = device.plan(&[b.clone(), c.clone()], &[], &view(&settings), 14_000);
        assert_eq!(
            (update[0].title.as_str(), update[0].silent),
            ("2 agents need you", true)
        );
        let closed = device.plan(&[], &[], &view(&settings), 15_000);
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].kind, PushKind::Close);
        assert_eq!(closed[0].tag, "plan-run-1");
        assert_eq!(closed[0].brief_ids, vec!["b".to_owned(), "c".to_owned()]);
        assert!(device.plan(&[], &[], &view(&settings), 16_000).is_empty());
    }

    #[test]
    fn attention_briefs_get_the_grace_from_when_push_first_sees_them() {
        let settings = NotificationSettings::default();
        let mut device = started();
        // An attention item has no time of its own (routed_at None).
        let dialog = PushBrief {
            routed_at: None,
            ..brief("attention-dialog", "run-1", BriefUrgency::Blocking, 0)
        };
        let all = [dialog.clone()];
        assert!(device.plan(&all, &[], &view(&settings), 50_000).is_empty());
        assert!(device.plan(&all, &[], &view(&settings), 52_000).is_empty());
        let pushed = device.plan(&all, &[], &view(&settings), 53_000);
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0].brief_ids, ["attention-dialog"]);
    }

    #[test]
    fn a_restarted_daemon_closes_notifications_resolved_while_it_was_down() {
        let settings = NotificationSettings::default();
        let mut device = started();
        let a = brief("a", "run-1", BriefUrgency::Soon, 1_000);
        let b = brief("b", "run-2", BriefUrgency::Soon, 1_000);
        let shown = device.plan(&[a.clone(), b.clone()], &[], &view(&settings), 5_000);
        assert_eq!(shown.len(), 2);
        let kept = device.open_notifications();
        assert_eq!(kept.len(), 2);

        // Restarted; meanwhile "a" was answered. Its notification closes,
        // once; "b" stays and nothing is pushed again.
        let mut restarted = DevicePush::restore(kept);
        let first = restarted.plan(std::slice::from_ref(&b), &[], &view(&settings), 90_000);
        assert_eq!(first.len(), 1);
        assert_eq!(
            (first[0].kind, first[0].tag.as_str()),
            (PushKind::Close, "plan-run-1")
        );
        assert!(restarted
            .plan(std::slice::from_ref(&b), &[], &view(&settings), 92_000)
            .is_empty());
        let closed = restarted.plan(&[], &[], &view(&settings), 94_000);
        assert_eq!(
            (closed[0].kind, closed[0].tag.as_str()),
            (PushKind::Close, "plan-run-2")
        );
        assert!(restarted.open_notifications().is_empty());
    }

    #[test]
    fn quiet_hours_hold_soon_briefs_and_blocking_breaks_through_when_set() {
        let mut settings = NotificationSettings {
            quiet_hours: Some(QuietHours {
                start_minute: 22 * 60,
                end_minute: 7 * 60,
            }),
            ..Default::default()
        };
        fn night(s: &NotificationSettings) -> DeviceView<'_> {
            DeviceView {
                local_minute: 23 * 60,
                ..view(s)
            }
        }
        let soon = brief("s", "run-1", BriefUrgency::Soon, 0);
        let blocking = brief("b", "run-2", BriefUrgency::Blocking, 0);
        let both = [soon.clone(), blocking.clone()];
        let mut device = started();
        assert!(device
            .plan(&both, &[], &night(&settings), 10_000)
            .is_empty());
        settings.quiet_hours_blocking = true;
        let through = device.plan(&both, &[], &night(&settings), 11_000);
        assert_eq!(through.len(), 1);
        assert_eq!(through[0].brief_ids, vec!["b".to_owned()]);
        // The held soon brief goes out once the quiet hours end.
        let morning = device.plan(&both, &[], &view(&settings), 12_000);
        assert_eq!(morning.len(), 1);
        assert_eq!(morning[0].brief_ids, vec!["s".to_owned()]);
        assert!(in_quiet_hours(settings.quiet_hours.as_ref(), 6 * 60 + 59));
        assert!(!in_quiet_hours(settings.quiet_hours.as_ref(), 7 * 60));
        assert_eq!(local_minute(0, -120), 120, "UTC+2 at the epoch");
    }

    #[test]
    fn fyi_goes_to_the_digest_and_foreground_or_off_pushes_nothing() {
        let mut settings = NotificationSettings {
            fyi_digest: FyiDigest::Hourly,
            ..Default::default()
        };
        let fyi = brief("f", "run-1", BriefUrgency::Fyi, 0);
        let mut device = started();
        assert!(device
            .plan(std::slice::from_ref(&fyi), &[], &view(&settings), 10_000)
            .is_empty());
        let digest = device.plan(
            std::slice::from_ref(&fyi),
            &[],
            &view(&settings),
            DIGEST_EVERY_MS,
        );
        assert_eq!(
            (digest[0].title.as_str(), digest[0].tag.as_str()),
            ("1 update", "digest")
        );
        assert!(!digest[0].urgent);

        settings.fyi_digest = FyiDigest::PlanDone;
        let other = brief("g", "run-2", BriefUrgency::Fyi, 0);
        let mut device = started();
        assert!(device
            .plan(std::slice::from_ref(&other), &[], &view(&settings), 10_000)
            .is_empty());
        let done = device.plan(
            std::slice::from_ref(&other),
            &["run-2".into()],
            &view(&settings),
            11_000,
        );
        assert_eq!(done[0].tag, "digest-run-2");

        // In the foreground, or switched off: nothing now, nor later.
        let soon = brief("s", "run-1", BriefUrgency::Soon, 0);
        let mut device = started();
        let front = DeviceView {
            foreground: true,
            ..view(&settings)
        };
        assert!(device
            .plan(std::slice::from_ref(&soon), &[], &front, 10_000)
            .is_empty());
        assert!(device
            .plan(std::slice::from_ref(&soon), &[], &view(&settings), 11_000)
            .is_empty());
        let mut device = started();
        let off = DeviceView {
            enabled: false,
            ..view(&settings)
        };
        assert!(device
            .plan(std::slice::from_ref(&soon), &[], &off, 10_000)
            .is_empty());
        assert!(device
            .plan(&[soon], &[], &view(&settings), 11_000)
            .is_empty());
    }

    #[test]
    fn a_payload_never_carries_the_brief_body() {
        let secret = "SECRET-DIFF-LINE password=hunter2";
        let option = |id: &str, description: Option<&str>| sambl_wire::BriefOption {
            id: id.into(),
            label: id.to_uppercase(),
            description: description.map(str::to_owned),
        };
        let ask = Brief {
            id: "brief-9".into(),
            run_id: Some(sambl_wire::RunId("run-1".into())),
            from: "agent-1".into(),
            to: BriefTarget::User,
            urgency: BriefUrgency::Blocking,
            title: "Ship it?".into(),
            blocks: vec![
                BriefBlock::Markdown {
                    text: secret.into(),
                },
                BriefBlock::Choice {
                    options: vec![option("yes", Some(secret)), option("no", None)],
                    recommended: None,
                },
            ],
            answer_spec: BriefAnswerKind::Choice,
            created_at: "1000".into(),
            ..Default::default()
        };
        let answered = Brief {
            id: "brief-8".into(),
            status: sambl_wire::BriefStatus::Answered,
            ..ask.clone()
        };
        let all = [ask, answered];
        let briefs: Vec<PushBrief> = pushable(&all)
            .into_iter()
            .map(|b| push_brief(b, "Worker of Deploy".into(), "Checkout".into()))
            .collect();
        assert_eq!(briefs.len(), 1, "open briefs only");
        let mut device = started();
        let settings = NotificationSettings::default();
        let payloads = device.plan(&briefs, &[], &view(&settings), 10_000);
        let json = serde_json::to_string(&payloads).unwrap();
        assert!(
            json.contains("Ship it?") && json.contains("/brief/brief-9"),
            "{json}"
        );
        assert!(json.contains("Worker of Deploy · Checkout"), "{json}");
        assert!(
            json.contains("choice:yes") && json.contains("choice:no"),
            "{json}"
        );
        assert!(
            !json.contains("SECRET") && !json.contains("hunter2"),
            "{json}"
        );
    }

    #[test]
    fn subscriptions_are_kept_per_device_and_dropped_on_revoke_or_gone() {
        use sambl_wire::Command;
        let mut daemon = Daemon::in_memory().unwrap();
        daemon
            .execute_remote(Command::RemoteSetSettings {
                settings: sambl_wire::RemoteSettings {
                    enabled: true,
                    public_url: "https://desk.example.ts.net".into(),
                    ..Default::default()
                },
            })
            .unwrap();
        let mut device = || {
            let code = daemon.remote_pair_start().unwrap().code;
            daemon.remote_pair(&code, "Phone").unwrap().0
        };
        let (one, two) = (device(), device());
        let sub = |n: &str| PushSubscription {
            endpoint: format!("https://push.example/{n}"),
            p256dh: "key".into(),
            auth: "auth".into(),
        };
        for id in [&one, &two] {
            daemon
                .execute_push(Command::PushSubscribe {
                    device_id: Some(id.clone()),
                    subscription: Some(sub(id)),
                    tz_offset_minutes: Some(-120),
                })
                .unwrap();
        }
        let refused = daemon.execute_push(Command::PushSubscribe {
            device_id: Some("device-nope".into()),
            subscription: Some(sub("x")),
            tz_offset_minutes: None,
        });
        assert!(refused.is_err(), "unknown devices cannot subscribe");
        daemon
            .execute_push(Command::PushSetEnabled {
                device_id: Some(two.clone()),
                enabled: false,
            })
            .unwrap();
        assert_eq!(daemon.push_enabled(&one), Some(true));
        assert_eq!(daemon.push_enabled(&two), Some(false));
        // Stored outside the event log: a fresh read finds them.
        daemon.push.subs = None;
        assert_eq!(daemon.push_enabled(&two), Some(false));
        assert!(daemon
            .journal
            .events_with_kind_prefix("")
            .unwrap()
            .iter()
            .all(|event| !serde_json::to_string(event)
                .unwrap()
                .contains("push.example")));

        // A 404/410 for an endpoint the device replaced is ignored.
        daemon.push_gone(&one, "https://push.example/old");
        assert_eq!(daemon.push_enabled(&one), Some(true));
        daemon.push_gone(&one, &sub(&one).endpoint);
        assert_eq!(daemon.push_enabled(&one), None);
        daemon
            .execute_remote(Command::RemoteDeviceRevoke {
                device_id: two.clone(),
            })
            .unwrap();
        daemon.push.subs = None;
        assert_eq!(daemon.push_enabled(&two), None);
        // A test push to the remaining device encrypts for its keys.
        let p256dh = "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY";
        daemon
            .execute_push(Command::PushSubscribe {
                device_id: Some(one.clone()),
                subscription: Some(PushSubscription {
                    p256dh: p256dh.into(),
                    auth: "_ordMnz7uTCmrpBTeUV4Bw".into(),
                    ..sub(&one)
                }),
                tz_offset_minutes: None,
            })
            .unwrap();
        let request = push_request(&daemon.push_test_job(Some(one.clone())).unwrap()).unwrap();
        let header = |name: &str| request.headers()[name].to_str().unwrap().to_owned();
        assert_eq!(header("content-encoding"), "aes128gcm");
        assert_eq!(header("urgency"), "high");
        assert!(header("authorization").starts_with("vapid t="));
        assert!(!String::from_utf8_lossy(request.body()).contains("Sambl test"));
        // The VAPID key is made once and kept.
        let key = daemon.push_public_key().unwrap();
        assert_eq!(Base64UrlUnpadded::decode_vec(&key).unwrap().len(), 65);
        assert_eq!(daemon.push_public_key().unwrap(), key);
    }
    #[test]
    fn the_ios_app_in_front_holds_back_the_web_apps_push_on_the_same_phone() {
        use sambl_wire::Command;
        let mut daemon = Daemon::in_memory().unwrap();
        daemon
            .execute_remote(Command::RemoteSetSettings {
                settings: sambl_wire::RemoteSettings {
                    enabled: true,
                    public_url: "https://desk.example.ts.net".into(),
                    ..Default::default()
                },
            })
            .unwrap();
        let mut device = |name: &str| {
            let code = daemon.remote_pair_start().unwrap().code;
            daemon.remote_pair(&code, name).unwrap().0
        };
        let (web, app, tablet) = (device("Phone"), device("Phone app"), device("Tablet"));
        let presence = |daemon: &mut Daemon, foreground: bool, web_device_id: Option<&str>| {
            daemon
                .execute_push(Command::PushPresence {
                    device_id: Some(app.clone()),
                    foreground,
                    tz_offset_minutes: None,
                    web_device_id: web_device_id.map(str::to_owned),
                })
                .unwrap();
        };
        let in_front = |daemon: &Daemon, id: &str| {
            device_in_front(
                &daemon.push.foreground,
                &daemon.push.same_phone,
                id,
                Daemon::now_millis(),
            )
        };

        // Without a link, the app in front says nothing about the web app.
        presence(&mut daemon, true, None);
        assert!(in_front(&daemon, &app));
        assert!(!in_front(&daemon, &web));
        // Linked: the web app on the same phone counts as in front, another device does not.
        presence(&mut daemon, true, Some(&web));
        assert!(in_front(&daemon, &web));
        assert!(!in_front(&daemon, &tablet));
        // The app goes to the background: the web app gets its push again.
        presence(&mut daemon, false, Some(&web));
        assert!(!in_front(&daemon, &web));
        // Only a paired device other than the app itself can be named.
        presence(&mut daemon, true, Some("device-nope"));
        assert!(daemon.push.same_phone.is_empty());
        presence(&mut daemon, true, Some(&app));
        assert!(daemon.push.same_phone.is_empty());
        // Revoking either side drops the link.
        presence(&mut daemon, true, Some(&web));
        assert!(in_front(&daemon, &web));
        daemon
            .execute_remote(Command::RemoteDeviceRevoke {
                device_id: web.clone(),
            })
            .unwrap();
        assert!(daemon.push.same_phone.is_empty());
        assert!(!in_front(&daemon, &web));
    }

    #[test]
    fn a_linked_app_counts_only_while_its_own_presence_is_fresh() {
        let foreground = HashMap::from([("app".to_owned(), 1_000)]);
        let same_phone = HashMap::from([("app".to_owned(), "web".to_owned())]);
        assert!(device_in_front(&foreground, &same_phone, "web", 1_000));
        assert!(device_in_front(
            &foreground,
            &same_phone,
            "web",
            1_000 + FOREGROUND_TTL_MS - 1
        ));
        assert!(!device_in_front(
            &foreground,
            &same_phone,
            "web",
            1_000 + FOREGROUND_TTL_MS
        ));
        assert!(!device_in_front(&foreground, &same_phone, "other", 1_000));
        assert!(!device_in_front(&HashMap::new(), &same_phone, "web", 1_000));
    }
}
