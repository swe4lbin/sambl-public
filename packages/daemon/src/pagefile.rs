//! Commit the page file can still add (run-405641). The commit limit is
//! the RAM plus the page files as they are now, but a system-managed page
//! file (Windows' default, `AutomaticManagedPagefile`) grows on demand once
//! commit passes 90 % of that limit: on this PC from 27.7 GiB on
//! 2026-12-08 to 34-38 GiB on earlier days. Gates that counted the limit
//! alone held checks, workers and the pane budget while Windows would
//! still have backed them.
//!
//! [`headroom`] is the one place that adds the growth: the free commit now
//! (limit minus total) plus what the page files can still grow
//! ([`growth_room`]: up to their maximum, a set one or Windows' managed
//! one, and never into the last `pagefile_disk_margin_mb` of their
//! volume). The growth counts only while the real free commit is at or
//! above the hard floor ([`hard_floor`]): below it, a true shortage still
//! refuses, and low-memory mode and the emergency reserve
//! (`low_memory.rs`) keep reading the real free commit as before.
//!
//! The page file reading (a kernel query, a registry value and a disk
//! query per file: `sambl_natives::pagefile`) is slow next to a memory
//! status, so [`PagefileCache`] reads it on a thread of its own about once
//! a minute ([`READ_EVERY`]) and gates use the last reading; none yet, a
//! failed read or one too old gives no growth.

use crate::memory::{size, Floors};
use sambl_natives::memory::MemoryStatus;
use sambl_natives::pagefile::{PageFile, PageFileSize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often the page files are read again.
pub(crate) const READ_EVERY: Duration = Duration::from_secs(60);

/// A reading older than this (a read that hangs) gives no growth.
const READ_STALE: Duration = Duration::from_secs(5 * 60);

/// The growth counts only with at least this much commit really free, and
/// at least the daemon floor ([`hard_floor`]).
pub(crate) const MIN_HARD_FLOOR: u64 = 1 << 30;

/// The managed maximum's lower bound: 3 x RAM or 4 GB, whichever is larger.
const MANAGED_MIN_MAXIMUM: u64 = 4 << 30;

/// What the page files can still grow, and the free space of their
/// volumes when it was read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Growth {
    pub bytes: u64,
    /// Free bytes on the volumes of the page files that may grow; `None`
    /// when unread or none may grow.
    pub disk_free: Option<u64>,
}

/// The most a system-managed page file grows to (Microsoft, "How to
/// determine the appropriate page file size for 64-bit versions of
/// Windows", Windows 10 and 11): 3 x RAM or 4 GB, whichever is larger,
/// limited to an eighth of its volume. Used when the memory manager does
/// not say its maximum.
pub(crate) fn managed_maximum(total_ram: u64, disk_size: Option<u64>) -> u64 {
    let most = total_ram.saturating_mul(3).max(MANAGED_MIN_MAXIMUM);
    disk_size.map_or(most, |disk| most.min(disk / 8))
}

/// The most `file` may grow to: the memory manager's maximum when it says,
/// else a custom size's maximum or the managed one; `None` (no growth)
/// when neither is known.
fn file_maximum(file: &PageFile, total_ram: u64) -> Option<u64> {
    match file.size {
        PageFileSize::SystemManaged => Some(
            file.maximum
                .unwrap_or_else(|| managed_maximum(total_ram, file.disk_size)),
        ),
        PageFileSize::Custom { maximum, .. } => Some(file.maximum.unwrap_or(maximum)),
        PageFileSize::Unknown => file.maximum,
    }
}

/// What the page files `files` (`None`: the read failed) can still grow:
/// for each, up to its maximum ([`file_maximum`]: a fixed size never
/// grows), and on each volume no more than its free space minus `margin`
/// (the files of one volume share it). An unread disk gives no growth.
pub(crate) fn growth_room(files: Option<&[PageFile]>, total_ram: u64, margin: u64) -> Growth {
    let Some(files) = files else {
        return Growth::default();
    };
    // Per volume: what its files may grow, and its free space.
    let mut volumes: Vec<(String, u64, Option<u64>)> = Vec::new();
    for file in files {
        let room = file_maximum(file, total_ram)
            .map_or(0, |maximum| maximum.saturating_sub(file.allocated));
        if room == 0 {
            continue;
        }
        let volume = file.volume();
        match volumes.iter_mut().find(|(name, _, _)| *name == volume) {
            Some((_, rooms, _)) => *rooms = rooms.saturating_add(room),
            None => volumes.push((volume, room, file.disk_free)),
        }
    }
    let mut growth = Growth::default();
    for (_, room, disk_free) in volumes {
        let disk_room = disk_free.map_or(0, |free| free.saturating_sub(margin));
        growth.bytes = growth.bytes.saturating_add(room.min(disk_room));
        if let Some(free) = disk_free {
            growth.disk_free = Some(growth.disk_free.unwrap_or(0).saturating_add(free));
        }
    }
    growth
}

/// The hard floor on the real free commit: the daemon floor, at least
/// [`MIN_HARD_FLOOR`]. Below it the page file growth does not count.
pub(crate) fn hard_floor(floors: &Floors) -> u64 {
    floors.daemon.max(MIN_HARD_FLOOR)
}

/// Commit a start can count on: free now, plus page file growth.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Headroom {
    /// Free commit now: the commit limit minus the commit total.
    pub free_now: u64,
    /// What the page files can still add, counted ([`headroom`]).
    pub growth: u64,
    /// Free space of the page files' volumes, when read.
    pub disk_free: Option<u64>,
}

impl Headroom {
    /// Free now plus the growth.
    pub fn total(&self) -> u64 {
        self.free_now.saturating_add(self.growth)
    }
}

/// The effective commit headroom of `status` with the page files able to
/// grow by `growth`: `(commit limit - commit total) + growth`, the growth
/// counted only while the free commit now is at least `hard_floor` (below
/// it a true out-of-commit still refuses).
pub(crate) fn headroom(status: &MemoryStatus, growth: Growth, hard_floor: u64) -> Headroom {
    let counted = status.commit_free >= hard_floor;
    Headroom {
        free_now: status.commit_free,
        growth: if counted { growth.bytes } else { 0 },
        disk_free: growth.disk_free,
    }
}

/// `status` as the gates see it: free commit and commit limit raised by
/// the counted growth (the RAM as it is).
pub(crate) fn extended(status: &MemoryStatus, headroom: &Headroom) -> MemoryStatus {
    MemoryStatus {
        commit_free: headroom.total(),
        commit_limit: status.commit_limit.saturating_add(headroom.growth),
        ..*status
    }
}

/// The growth for people: "" without any, else ", 26.8 GiB more as the
/// page file grows (disk 36.8 GiB free)".
pub(crate) fn growth_text(growth: u64, disk_free: Option<u64>) -> String {
    if growth == 0 {
        return String::new();
    }
    let disk = disk_free.map_or_else(String::new, |free| format!(" (disk {} free)", size(free)));
    format!(", {} more as the pagefile grows{disk}", size(growth))
}

/// Reads the page files (tests: a fake).
pub(crate) type PagefileReader = Arc<dyn Fn() -> Option<Vec<PageFile>> + Send + Sync>;

#[derive(Default)]
struct Cached {
    /// The last reading; `None` = none yet, or it failed.
    files: Option<Vec<PageFile>>,
    read_at: Option<Instant>,
    reading: bool,
}

/// The page files' last reading, refreshed off the daemon lock.
#[derive(Clone, Default)]
pub(crate) struct PagefileCache {
    cached: Arc<Mutex<Cached>>,
    /// Tests: read at once through this instead of the machine.
    probe: Option<PagefileReader>,
}

impl PagefileCache {
    /// Tests: every reading comes from `probe`, at once.
    #[cfg(test)]
    pub(crate) fn with_probe(probe: PagefileReader) -> Self {
        Self {
            probe: Some(probe),
            ..Self::default()
        }
    }

    /// The page files as last read; `None` (no growth) before the first
    /// reading, after a failed one, or when it is older than
    /// [`READ_STALE`]. Starts a read on its own thread when the last one is
    /// [`READ_EVERY`] old: never waits for one. A daemon under test without
    /// a probe never reads the machine.
    pub(crate) fn files(&self) -> Option<Vec<PageFile>> {
        if let Some(probe) = &self.probe {
            return probe();
        }
        if crate::test_mode::active() {
            return None;
        }
        let mut cached = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        let age = cached.read_at.map(|at| at.elapsed());
        if !cached.reading && age.is_none_or(|age| age >= READ_EVERY) {
            cached.reading = true;
            let shared = Arc::clone(&self.cached);
            let started = std::thread::Builder::new()
                .name("pagefile-read".into())
                .spawn(move || {
                    let files = sambl_natives::pagefile::page_files();
                    if files.is_none() {
                        tracing::debug!("the page files could not be read: no growth counted");
                    }
                    let mut cached = shared.lock().unwrap_or_else(|e| e.into_inner());
                    cached.files = files;
                    cached.read_at = Some(Instant::now());
                    cached.reading = false;
                });
            if started.is_err() {
                cached.reading = false;
            }
        }
        if age.is_none_or(|age| age >= READ_STALE) {
            return None;
        }
        cached.files.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn file(
        size: PageFileSize,
        allocated: u64,
        maximum: Option<u64>,
        free: Option<u64>,
    ) -> PageFile {
        PageFile {
            path: r"C:\pagefile.sys".into(),
            allocated,
            in_use: 0,
            maximum,
            size,
            disk_free: free,
            disk_size: Some(952 * GIB),
        }
    }

    fn status(limit: u64, free: u64) -> MemoryStatus {
        MemoryStatus {
            total_ram: 14 * GIB,
            commit_limit: limit,
            commit_free: free,
            ram_free: 4 * GIB,
        }
    }

    #[test]
    fn a_managed_page_file_grows_to_its_maximum_a_fixed_one_never() {
        let margin = 10 * GIB;
        // This PC on 2026-12-10: 13.9 GiB allocated, the kernel's maximum
        // 42 GiB, 36.8 GiB free on C:.
        let managed = file(
            PageFileSize::SystemManaged,
            14 * GIB,
            Some(42 * GIB),
            Some(100 * GIB),
        );
        assert_eq!(
            growth_room(Some(std::slice::from_ref(&managed)), 14 * GIB, margin).bytes,
            28 * GIB,
            "capped by the maximum"
        );
        // Unknown maximum: 3 x RAM.
        let unsaid = PageFile {
            maximum: None,
            ..managed.clone()
        };
        assert_eq!(
            growth_room(Some(&[unsaid]), 14 * GIB, margin).bytes,
            28 * GIB
        );
        // A custom size grows up to its maximum; a fixed one (initial =
        // maximum, already that size) not at all.
        let custom = file(
            PageFileSize::Custom {
                initial: 4 * GIB,
                maximum: 16 * GIB,
            },
            4 * GIB,
            None,
            Some(100 * GIB),
        );
        assert_eq!(
            growth_room(Some(&[custom]), 14 * GIB, margin).bytes,
            12 * GIB
        );
        let fixed = file(
            PageFileSize::Custom {
                initial: 16 * GIB,
                maximum: 16 * GIB,
            },
            16 * GIB,
            Some(16 * GIB),
            Some(100 * GIB),
        );
        assert_eq!(
            growth_room(Some(&[fixed]), 14 * GIB, margin),
            Growth {
                bytes: 0,
                disk_free: None
            }
        );
        // Set nowhere and no maximum known: no growth.
        let unknown = file(PageFileSize::Unknown, 14 * GIB, None, Some(100 * GIB));
        assert_eq!(growth_room(Some(&[unknown]), 14 * GIB, margin).bytes, 0);
    }

    #[test]
    fn growth_stops_at_the_free_disk_minus_the_margin() {
        let margin = 10 * GIB;
        let at = |free| {
            growth_room(
                Some(&[file(
                    PageFileSize::SystemManaged,
                    14 * GIB,
                    Some(42 * GIB),
                    free,
                )]),
                14 * GIB,
                margin,
            )
        };
        assert_eq!(
            at(Some(36 * GIB + GIB / 2)),
            Growth {
                bytes: 26 * GIB + GIB / 2,
                disk_free: Some(36 * GIB + GIB / 2)
            }
        );
        assert_eq!(at(Some(8 * GIB)).bytes, 0, "under the margin");
        assert_eq!(at(None).bytes, 0, "disk unread");
        // Two files on one volume share its free space.
        let two = [
            file(
                PageFileSize::SystemManaged,
                4 * GIB,
                Some(20 * GIB),
                Some(30 * GIB),
            ),
            PageFile {
                path: r"c:\second.sys".into(),
                ..file(
                    PageFileSize::SystemManaged,
                    4 * GIB,
                    Some(20 * GIB),
                    Some(30 * GIB),
                )
            },
        ];
        assert_eq!(growth_room(Some(&two), 14 * GIB, margin).bytes, 20 * GIB);
    }

    #[test]
    fn a_failed_read_gives_no_growth() {
        assert_eq!(growth_room(None, 14 * GIB, 10 * GIB), Growth::default());
        assert_eq!(
            growth_room(Some(&[]), 14 * GIB, 10 * GIB),
            Growth::default()
        );
        let cache = PagefileCache::with_probe(Arc::new(|| None));
        assert_eq!(cache.files(), None);
    }

    #[test]
    fn the_managed_maximum_is_three_times_the_ram_at_most_an_eighth_of_the_disk() {
        assert_eq!(managed_maximum(14 * GIB, Some(952 * GIB)), 42 * GIB);
        assert_eq!(managed_maximum(GIB, None), 4 << 30, "at least 4 GB");
        assert_eq!(managed_maximum(14 * GIB, Some(128 * GIB)), 16 * GIB);
    }

    #[test]
    fn growth_counts_above_the_hard_floor_only() {
        let growth = Growth {
            bytes: 26 * GIB,
            disk_free: Some(36 * GIB),
        };
        let floor = hard_floor(&Floors {
            daemon: 1536 << 20,
            agents: GIB,
        });
        assert_eq!(floor, 1536 << 20);
        // 2.5 GiB free now: 28.5 GiB to count on.
        let room = headroom(&status(28 * GIB, 5 * GIB / 2), growth, floor);
        assert_eq!(room.total(), 28 * GIB + GIB / 2);
        let wide = extended(&status(28 * GIB, 5 * GIB / 2), &room);
        assert_eq!(wide.commit_free, 28 * GIB + GIB / 2);
        assert_eq!(wide.commit_limit, 54 * GIB);
        assert_eq!(wide.ram_free, 4 * GIB);
        // 1 GiB really free: a true shortage, the growth does not count.
        let short = headroom(&status(28 * GIB, GIB), growth, floor);
        assert_eq!(short.total(), GIB);
        assert_eq!(
            extended(&status(28 * GIB, GIB), &short).commit_limit,
            28 * GIB
        );
        // No daemon floor set: still 1 GiB.
        assert_eq!(
            hard_floor(&Floors {
                daemon: 0,
                agents: 0
            }),
            MIN_HARD_FLOOR
        );
    }

    #[test]
    fn the_growth_reads_naturally() {
        assert_eq!(growth_text(0, Some(GIB)), "");
        assert_eq!(
            growth_text(26 * GIB, Some(36 * GIB)),
            ", 26.0 GiB more as the pagefile grows (disk 36.0 GiB free)"
        );
        assert_eq!(
            growth_text(GIB, None),
            ", 1.0 GiB more as the pagefile grows"
        );
    }

    /// Prints what the gates would count on this machine with the default
    /// settings, read only (`cargo test -p sambl-daemon --lib
    /// print_the_headroom -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn print_the_headroom_of_this_machine() {
        let status = sambl_natives::memory::memory_status().expect("memory status");
        let files = sambl_natives::pagefile::page_files();
        println!("{status:#?}\n{files:#?}");
        let margin = sambl_wire::DEFAULT_PAGEFILE_DISK_MARGIN_MB << 20;
        let growth = growth_room(files.as_deref(), status.total_ram, margin);
        let floors =
            crate::memory::floors(&sambl_wire::GlobalSettings::default(), Some(&status), 0);
        let room = headroom(&status, growth, hard_floor(&floors));
        println!(
            "hard floor {}; growth room {}; headroom {}: {} free now{}",
            size(hard_floor(&floors)),
            size(growth.bytes),
            size(room.total()),
            size(room.free_now),
            growth_text(room.growth, room.disk_free)
        );
    }
}

/// The gates with a fake page file: checks, a worker's start and the pane
/// budget count its growth, never below the hard floor.
#[cfg(test)]
mod gate_tests {
    use super::*;
    use crate::Daemon;
    use sambl_wire::{Command, GlobalSettings};

    const GIB: u64 = 1 << 30;

    /// This PC on 2026-12-10: 13.9 GiB allocated, the kernel's maximum 42
    /// GiB, 37 GiB free on C: (10 GiB margin: 27 GiB of growth).
    fn managed() -> Option<Vec<PageFile>> {
        Some(vec![PageFile {
            path: r"C:\pagefile.sys".into(),
            allocated: 14 * GIB,
            in_use: GIB / 2,
            maximum: Some(42 * GIB),
            size: PageFileSize::SystemManaged,
            disk_free: Some(37 * GIB),
            disk_size: Some(952 * GIB),
        }])
    }

    /// A daemon on a 28 GiB commit limit with `free_mib` free, a 1.5 GiB
    /// daemon floor and a 2 GiB heavy floor; the page file `managed` when
    /// `grows`, else unread.
    fn daemon(free_mib: u64, grows: bool) -> (crate::checks_tests::Dir, Daemon, sambl_wire::Run) {
        let dir = crate::checks_tests::Dir::new("pagefile-gate");
        let root = dir.0.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
        daemon
            .execute(Command::SettingsSet {
                settings: GlobalSettings {
                    commit_floor_mb: Some(1536),
                    agent_commit_reserve_mb: Some(512),
                    ..GlobalSettings::default()
                },
            })
            .unwrap();
        let run =
            crate::checks_tests::plan(&mut daemon, &root, sambl_wire::TestingSettings::default());
        daemon.set_memory_status_probe(move || {
            Some(MemoryStatus {
                total_ram: 14 * GIB,
                commit_limit: 28 * GIB,
                commit_free: free_mib << 20,
                ram_free: 8 * GIB,
            })
        });
        daemon.set_pagefile_probe(move || if grows { managed() } else { None });
        (dir, daemon, run)
    }

    fn check_wait(daemon: &mut Daemon, run: &sambl_wire::Run) -> Option<String> {
        daemon
            .start_memory_hold("check-7", &run.id, None, "a check", Some(3 * GIB))
            .unwrap()
    }

    #[test]
    fn a_check_counts_the_growth_of_a_managed_page_file() {
        // 2.5 GiB free now, 5 GiB needed (2 GiB heavy floor + 3 GiB).
        let (_dir, mut unread, run) = daemon(2560, false);
        let wait = check_wait(&mut unread, &run).expect("waits on the commit limit alone");
        assert!(
            wait.contains("2.5 GiB free, 5.0 GiB needed"),
            "a failed read counts no growth: {wait}"
        );
        let (_dir, mut grows, run) = daemon(2560, true);
        assert_eq!(
            check_wait(&mut grows, &run),
            None,
            "Windows grows the page file"
        );
    }

    #[test]
    fn under_the_hard_floor_the_growth_does_not_count() {
        // 1.2 GiB really free: under the 1.5 GiB daemon floor, a true
        // shortage whatever the page file could add.
        let (_dir, mut daemon, run) = daemon(1229, true);
        let wait = check_wait(&mut daemon, &run).expect("refused");
        assert!(wait.contains("1.2 GiB free, 5.0 GiB needed"), "{wait}");
        assert!(!wait.contains("pagefile"), "{wait}");
        assert!(daemon.memory_wait_reason(&run).unwrap().is_some());
        let status = daemon.memory.machine_status_now().unwrap();
        let global = daemon.journal.global_settings().unwrap();
        assert_eq!(daemon.commit_headroom(&global, &status).total(), 1229 << 20);
    }

    #[test]
    fn a_workers_start_counts_the_growth_and_says_both() {
        // Dispatch reserve 2 GiB + 4 GiB for a worker: 6 GiB needed.
        let (_dir, mut daemon, run) = daemon(2560, true);
        assert_eq!(daemon.memory_wait_reason(&run).unwrap(), None);
        // A small disk: 10.4 GiB free leaves 384 MiB of growth, 2.9 GiB in
        // all, under 1 GiB above the floor: it waits.
        daemon.set_pagefile_probe(|| {
            managed().map(|files| {
                files
                    .into_iter()
                    .map(|file| PageFile {
                        disk_free: Some(10 * GIB + (384 << 20)),
                        ..file
                    })
                    .collect()
            })
        });
        let wait = daemon.memory_wait_reason(&run).unwrap().expect("short");
        assert!(
            wait.contains(
                "2.5 GiB free now, 384 MiB more as the pagefile grows (disk 10.4 GiB free), 6.0 GiB needed"
            ),
            "{wait}"
        );
    }

    #[test]
    fn the_pane_budget_counts_the_growth_above_the_hard_floor() {
        let limit = |daemon: &mut Daemon| {
            daemon.memory_budget().unwrap();
            daemon
                .memory
                .budget_job()
                .map(|job| job.memory().unwrap().limit)
        };
        // 3 GiB free now: without growth the budget keeps the 1.5 GiB
        // daemon floor free, 1.5 GiB for the panes.
        let (_dir, mut unread, _) = daemon(3072, false);
        assert_eq!(limit(&mut unread), Some(GIB + GIB / 2));
        // With 27 GiB of growth: 28.5 GiB, under the default cap of three
        // quarters of the 55 GiB the commit limit can grow to.
        let (_dir, mut grows, _) = daemon(3072, true);
        assert_eq!(limit(&mut grows), Some(28 * GIB + GIB / 2));
        assert_eq!(
            grows.memory_limits().unwrap().budget,
            (55 * GIB / 4 * 3) & !((1 << 20) - 1)
        );
        assert!(
            grows
                .memory_summary()
                .unwrap()
                .contains(" pagefile_growth=27.0 GiB pagefile_disk_free=37.0 GiB"),
            "{}",
            grows.memory_summary().unwrap()
        );
        assert!(grows
            .memory
            .state()
            .to_string()
            .contains(" pagefile_growth=27.0 GiB"));
        // 1.2 GiB really free: no growth, the budget at its least.
        let (_dir, mut short, _) = daemon(1229, true);
        assert_eq!(limit(&mut short), Some(GIB));
    }
}
