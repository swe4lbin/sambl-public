//! Trimming the check host (ADR-007 section 3), from the maintenance
//! thread: hourly, and only while the host is up; it never powers the box
//! on for that. The runner's `list` names each remote checkout with the
//! local checkout it mirrors and when it was last checked out; the daemon
//! picks what goes, holds those checkouts (`HostStates::try_claim`) so no
//! check syncs into one meanwhile, and the runner's `trim` removes them:
//! - a remote checkout whose local checkout no longer exists (an attempt
//!   settled and its worktree removed, a plan worktree removed);
//! - one unused for [`UNUSED_FOR`] (also the shared after-landing one);
//! - while the volume has under 5 GiB free, the others, least recently
//!   used first, until it has;
//! - package cache files unused for [`CACHE_DAYS`] days, and `VERIFY_OUT`
//!   folders an interrupted check left.
//!
//! It then reports what Sambl keeps there and what is free
//! (`CheckHostDisk`, shown by `sambl check-host`).

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sambl_wire::{CheckHostDisk, PowerStatus};

use super::ssh::{self, HostKeys};
use super::{HostStates, HostTarget, MIN_FREE_MB};
use crate::Daemon;

/// How often the check host is trimmed while it is up.
pub(crate) const TRIM_EVERY: Duration = Duration::from_secs(60 * 60);

/// How often the maintenance thread looks whether a due trim can run.
const LOOK_EVERY: Duration = Duration::from_secs(60);

/// A remote checkout unused this long goes, whatever its local one does.
pub(crate) const UNUSED_FOR: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// Package cache files unused this many days go.
const CACHE_DAYS: u64 = 14;

/// A remote checkout, as the runner's `list` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteCheckout {
    pub ws: String,
    pub key: String,
    /// Since it was last checked out.
    pub idle: Duration,
    /// The local checkout it mirrors; `None` when not noted (shared after
    /// landing, or made before the host noted it).
    pub local: Option<PathBuf>,
}

/// The remote checkouts in `list`'s output, and the free MiB.
pub(crate) fn parse_listing(text: &str) -> (Vec<RemoteCheckout>, Option<u64>) {
    let mut checkouts = Vec::new();
    let mut free_mb = None;
    for line in text.lines() {
        if let Some(free) = line.strip_prefix("free_mb=") {
            free_mb = free.trim().parse().ok();
            continue;
        }
        let Some(rest) = line.strip_prefix("checkout ") else {
            continue;
        };
        let mut parts = rest.splitn(4, ' ');
        let (Some(ws), Some(key), Some(idle)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let local = parts.next().map(str::trim).filter(|path| !path.is_empty());
        checkouts.push(RemoteCheckout {
            ws: ws.to_string(),
            key: key.to_string(),
            idle: Duration::from_secs(idle.trim().parse::<i64>().unwrap_or(0).max(0) as u64),
            local: local.map(PathBuf::from),
        });
    }
    (checkouts, free_mb)
}

/// What a trim removes: `remove`d at once (the local checkout is gone, or
/// unused for [`UNUSED_FOR`]), and `spare`s (the rest, least recently used
/// first) removed only while the volume has under 5 GiB free.
pub(crate) fn choose(
    checkouts: &[RemoteCheckout],
    local_exists: impl Fn(&Path) -> bool,
    free_mb: Option<u64>,
) -> (Vec<&RemoteCheckout>, Vec<&RemoteCheckout>) {
    let mut remove = Vec::new();
    let mut spare = Vec::new();
    for checkout in checkouts {
        let gone = checkout
            .local
            .as_deref()
            .is_some_and(|path| !local_exists(path));
        if gone || checkout.idle >= UNUSED_FOR {
            remove.push(checkout);
        } else {
            spare.push(checkout);
        }
    }
    if free_mb.is_none_or(|free| free >= MIN_FREE_MB) {
        spare.clear();
    }
    spare.sort_by_key(|checkout| std::cmp::Reverse(checkout.idle));
    (remove, spare)
}

/// A trim of the check host, run off the lock.
pub(crate) struct TrimJob {
    states: Arc<HostStates>,
    target: HostTarget,
}

/// Clears `HostStates::trimming` when the trim ends.
struct Trimming<'a>(&'a HostStates);

impl Drop for Trimming<'_> {
    fn drop(&mut self) {
        self.0.trimming.store(false, Ordering::SeqCst);
    }
}

impl TrimJob {
    /// List, choose, remove; the disk afterwards. A host that does not
    /// answer is forgotten: the next check probes it (and powers it on).
    pub fn run(self) -> Result<CheckHostDisk, String> {
        let states = &self.states;
        let target = &self.target;
        if states.trimming.swap(true, Ordering::SeqCst) {
            return Err("a trim of the check host runs already".into());
        }
        let _trimming = Trimming(states);
        let ssh = target.ssh()?;
        let call = |verb: &str, input: Vec<u8>, limit: Duration| {
            let reply = ssh::call(
                ssh.command(HostKeys::Pinned, &ssh.known_hosts, &target.runner(verb)),
                &input,
                limit,
            )?;
            if reply.code == Some(ssh::SSH_ERROR) || reply.code.is_none() {
                states.forget(&target.host_id);
            }
            if !reply.ok() {
                return Err(format!(
                    "{verb} on {} failed: {}",
                    target.destination,
                    reply.ssh_error()
                ));
            }
            Ok(reply.text())
        };
        let listing = call("list", ssh::header(&[]), Duration::from_secs(120))?;
        let (checkouts, free_mb) = parse_listing(&listing);
        let (remove, spare) = choose(&checkouts, Path::exists, free_mb);
        // Held while the trim runs: a check waits for them, and one a
        // check holds now is left alone.
        let mut claims = Vec::new();
        let mut lines = Vec::new();
        for (field, checkout) in remove
            .iter()
            .map(|checkout| ("remove", checkout))
            .chain(spare.iter().map(|checkout| ("spare", checkout)))
        {
            if let Some(claim) = states.try_claim(&target.host_id, &checkout.ws, &checkout.key) {
                claims.push(claim);
                lines.push((field, format!("{} {}", checkout.ws, checkout.key)));
            }
        }
        let cache_days = CACHE_DAYS.to_string();
        let min_free = MIN_FREE_MB.to_string();
        let mut fields: Vec<(&str, &str)> =
            vec![("cache_days", &cache_days), ("min_free_mb", &min_free)];
        fields.extend(lines.iter().map(|(field, line)| (*field, line.as_str())));
        let report = call("trim", ssh::header(&fields), Duration::from_secs(30 * 60));
        drop(claims);
        let report = report?;
        let now = crate::clock::wall_millis().to_string();
        let mut disk = CheckHostDisk {
            at: now.clone(),
            trimmed_at: Some(now),
            ..CheckHostDisk::default()
        };
        let mut removed = Vec::new();
        for line in report.lines() {
            if let Some(name) = line.strip_prefix("removed ") {
                removed.push(name.replace(' ', "/"));
            } else if let Some((key, value)) = line.split_once('=') {
                let value = value.trim().parse().ok();
                match key {
                    "used_mb" => disk.used_mb = value,
                    "free_mb" => disk.free_mb = value,
                    "cache_removed" => disk.removed_cache_files = value.unwrap_or(0),
                    _ => {}
                }
            }
        }
        disk.removed_checkouts = removed.len() as u32;
        tracing::info!(
            host = %target.destination,
            removed = ?removed,
            cache_files = disk.removed_cache_files,
            used_mb = ?disk.used_mb,
            free_mb = ?disk.free_mb,
            "trimmed the check host"
        );
        states.set_disk(&target.host_id, disk.clone());
        Ok(disk)
    }
}

impl Daemon {
    /// The maintenance thread's trim of the check host, at most every
    /// [`TRIM_EVERY`], once it is up.
    pub(crate) fn check_host_trim(&mut self) -> Option<TrimJob> {
        let now = Instant::now();
        if self.checks.trim_at.is_some_and(|at| now < at) {
            return None;
        }
        self.checks.trim_at = Some(now + LOOK_EVERY);
        let job = self.check_host_trim_job()?;
        self.checks.trim_at = Some(now + TRIM_EVERY);
        Some(job)
    }

    /// A trim of the machine's check host now, when it is on, its key is
    /// pinned, it answered its last probe and is not powered off; never a
    /// power-on.
    pub(crate) fn check_host_trim_job(&self) -> Option<TrimJob> {
        let global = self.journal.global_settings().ok()?;
        let host = global.check_host.as_ref().filter(|host| host.enabled)?;
        let target = self.host_target("", host);
        target.host_key.as_ref()?;
        let states = &self.checks.hosts;
        if !states.is_up(&target.host_id) || states.trimming.load(Ordering::SeqCst) {
            return None;
        }
        if target.power.is_some()
            && matches!(
                states.power.entry(&target.host_id).status,
                Some(PowerStatus::Off | PowerStatus::Stopping)
            )
        {
            return None;
        }
        Some(TrimJob {
            states: Arc::clone(states),
            target,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkout(key: &str, idle_days: u64, local: Option<&str>) -> RemoteCheckout {
        RemoteCheckout {
            ws: "ws-1".into(),
            key: key.into(),
            idle: Duration::from_secs(idle_days * 24 * 60 * 60),
            local: local.map(PathBuf::from),
        }
    }

    #[test]
    fn listing_names_checkouts_their_local_folder_and_the_free_space() {
        let (checkouts, free) = parse_listing(
            "checkout ws-1 attempt-1-0a 120 C:\\w\\attempt 1\ncheckout ws-1 after-landing-ws-1 9 \nfree_mb=12345\n",
        );
        assert_eq!(free, Some(12345));
        assert_eq!(
            checkouts,
            [
                RemoteCheckout {
                    ws: "ws-1".into(),
                    key: "attempt-1-0a".into(),
                    idle: Duration::from_secs(120),
                    local: Some(PathBuf::from("C:\\w\\attempt 1")),
                },
                RemoteCheckout {
                    ws: "ws-1".into(),
                    key: "after-landing-ws-1".into(),
                    idle: Duration::from_secs(9),
                    local: None,
                },
            ]
        );
    }

    #[test]
    fn trim_removes_gone_and_unused_checkouts_and_spares_the_rest_until_the_disk_is_short() {
        let all = [
            checkout("gone", 0, Some("/gone")),
            checkout("live", 3, Some("/live")),
            checkout("old-live", 15, Some("/live")),
            checkout("shared", 1, None),
            checkout("live-older", 9, Some("/live")),
        ];
        let exists = |path: &Path| path == Path::new("/live");
        let keys = |list: Vec<&RemoteCheckout>| -> Vec<String> {
            list.into_iter().map(|c| c.key.clone()).collect()
        };
        let (remove, spare) = choose(&all, exists, Some(MIN_FREE_MB));
        assert_eq!(keys(remove), ["gone", "old-live"]);
        assert!(spare.is_empty());
        // Short of space: the rest, least recently used first.
        let (_, spare) = choose(&all, exists, Some(MIN_FREE_MB - 1));
        assert_eq!(keys(spare), ["live-older", "live", "shared"]);
    }
}
