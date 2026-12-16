//! Low-memory mode (`docs/investigations/oom-2026-12-04.md`, stage 5 point
//! 2). On while the machine's free commit is below half the daemon floor
//! (`commit_floor_mb`) or the emergency reserve (`reserve`) is spent. While
//! it is on, the daemon answers the reads that decode whole tables (a full
//! snapshot, `MessageList` without a limit) with 503 and `Retry-After`, and
//! the maintenance thread skips the upkeep that can wait (disk sizing,
//! knowledge origin sync, land previews, release states). Wakes and heavy
//! work already wait on the floors (`memory::wake_allowed`, `admit`).
//! The maintenance thread re-reads it every round (`Daemon::watch_low_memory`),
//! logs when it starts and ends, logs each rescue of the reserve, and takes
//! the reserve back once free commit is above the daemon floor again.

use crate::memory::Floors;
use crate::Daemon;
use sambl_natives::memory::MemoryStatus;

/// How long a client refused in low-memory mode waits before asking again
/// (`Retry-After`, seconds).
pub(crate) const RETRY_AFTER_SECS: u64 = 5;

/// Whether low-memory mode is on: the reserve is spent, or free commit is
/// below half the daemon floor. Unknown memory or no floor (0) leaves only
/// the reserve.
pub(crate) fn low_memory(
    status: Option<&MemoryStatus>,
    floors: &Floors,
    reserve_used: bool,
) -> bool {
    reserve_used
        || status.is_some_and(|status| floors.daemon > 0 && status.commit_free < floors.daemon / 2)
}

/// Whether a spent reserve may be taken back: free commit is above the
/// daemon floor plus the reserve itself (taking it must not put the
/// machine back under the floor). With no floor, above twice the reserve.
pub(crate) fn rearm_due(status: Option<&MemoryStatus>, floors: &Floors) -> bool {
    let reserve = crate::reserve::RESERVE as u64;
    status.is_some_and(|status| {
        status.commit_free > floors.daemon.max(reserve).saturating_add(reserve)
    })
}

/// Commands refused in low-memory mode: each decodes a whole table or more.
pub(crate) fn refused(command: &sambl_wire::Command) -> bool {
    use sambl_wire::Command as C;
    matches!(command, C::Snapshot | C::MessageList { limit: None, .. })
}

/// The 503 body of a refused read.
pub(crate) fn refusal_body() -> String {
    serde_json::json!({
        "error": "the daemon is low on memory: this read waits until memory is back; retry",
        "low_memory": true,
    })
    .to_string()
}

impl Daemon {
    /// One maintenance round's look at memory: report rescues, take a spent
    /// reserve back when commit allows, and switch low-memory mode.
    pub(crate) fn watch_low_memory(&mut self) {
        if let Some(rescue) = crate::reserve::take_rescue() {
            tracing::warn!(
                count = rescue.count,
                bytes = rescue.size,
                thread = %rescue.thread,
                "an allocation failed and was retried with the emergency memory reserve; low-memory mode until commit is back"
            );
        }
        let status = self.memory.live_status_now();
        let floors = match self.current_floors() {
            Ok(floors) => floors,
            Err(error) => {
                tracing::warn!(%error, "reading the memory floors failed");
                return;
            }
        };
        if crate::reserve::used() && rearm_due(status.as_ref(), &floors) && crate::reserve::rearm()
        {
            tracing::info!(
                bytes = crate::reserve::RESERVE,
                "the emergency memory reserve is held again"
            );
        }
        self.set_low_memory(low_memory(status.as_ref(), &floors, crate::reserve::used()));
    }

    /// Switch low-memory mode, logging when it starts and ends.
    pub(crate) fn set_low_memory(&mut self, on: bool) {
        if on == self.low_memory {
            return;
        }
        self.low_memory = on;
        let free = self
            .memory
            .live_status_now()
            .map(|status| crate::memory::size(status.commit_free));
        if on {
            tracing::warn!(
                free_commit = free.as_deref().unwrap_or("unknown"),
                "low-memory mode on: full snapshots and unlimited message lists wait, upkeep pauses"
            );
        } else {
            tracing::info!(
                free_commit = free.as_deref().unwrap_or("unknown"),
                "low-memory mode off"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    fn status(free_mb: u64) -> MemoryStatus {
        MemoryStatus {
            total_ram: 14 << 30,
            commit_limit: 36 << 30,
            commit_free: free_mb * MIB,
            ram_free: 1 << 30,
        }
    }

    fn floors(daemon_mb: u64) -> Floors {
        Floors {
            daemon: daemon_mb * MIB,
            agents: 512 * MIB,
        }
    }

    #[test]
    fn low_memory_starts_below_half_the_daemon_floor_or_with_the_reserve_spent() {
        let floor = floors(1536);
        assert!(!low_memory(Some(&status(4096)), &floor, false));
        assert!(
            !low_memory(Some(&status(768)), &floor, false),
            "exactly half"
        );
        assert!(low_memory(Some(&status(767)), &floor, false));
        assert!(
            low_memory(Some(&status(4096)), &floor, true),
            "reserve spent"
        );
        // Unknown memory or no floor: only the reserve counts.
        assert!(!low_memory(None, &floor, false));
        assert!(low_memory(None, &floor, true));
        assert!(!low_memory(Some(&status(0)), &floors(0), false));
    }

    #[test]
    fn a_spent_reserve_is_taken_back_only_above_the_floor_plus_itself() {
        let floor = floors(1536);
        assert!(!rearm_due(Some(&status(1536)), &floor));
        assert!(!rearm_due(Some(&status(1600)), &floor));
        assert!(rearm_due(Some(&status(1601)), &floor));
        assert!(!rearm_due(None, &floor), "unknown memory keeps it spent");
        // No floor: above twice the reserve.
        assert!(!rearm_due(Some(&status(128)), &floors(0)));
        assert!(rearm_due(Some(&status(129)), &floors(0)));
    }

    #[test]
    fn only_whole_table_reads_are_refused() {
        use sambl_wire::{Command, RunId};
        let list = |limit| Command::MessageList {
            run_id: RunId("run-1".into()),
            to: None,
            from: None,
            stage_id: None,
            since: None,
            limit,
        };
        assert!(refused(&Command::Snapshot));
        assert!(refused(&list(None)));
        assert!(!refused(&list(Some(20))));
        assert!(!refused(&Command::SnapshotLean { briefs: true }));
    }
}
