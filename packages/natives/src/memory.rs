//! Commit caps for agent process trees, so one runaway command (a webpack
//! or Karma `node.exe` at 20+ GB) cannot starve the machine and the daemon.
//!
//! Windows: every pane process joins its own Job Object before it runs its
//! first instruction (`RealPty::spawn_in`), with `JOB_OBJECT_LIMIT_JOB_MEMORY`
//! capping the committed memory of the whole tree. Windows then fails the
//! allocation that would cross the cap in whichever process made it, and
//! posts `JOB_OBJECT_MSG_JOB_MEMORY_LIMIT` to the watch's completion port.
//! The job has no `KILL_ON_JOB_CLOSE`: closing the daemon's handle, or the
//! daemon going away, leaves the tree running.
//! A named job ([`MemoryJob::open_named`]) lets the next daemon open the
//! trees the last one left running. Windows drops a job's name with its
//! last handle, though its processes run on, so every process joining a
//! job nested in it ([`MemoryWatch::nested_job`]) is given a handle to it.
//! A reopened job cannot get a new completion port (Windows takes one per
//! job for good, and the old one dies unread with the old daemon), which is
//! why the watched job nests inside it.
//! A pane job can get a heavy tier ([`MemoryWatch::heavy_job`]): the watch
//! moves every process of the pane that [`classify`] calls heavy (builds,
//! test runners, node) into a new job of the tier as it joins, so heavy
//! work gets a lower cap than the agent CLI and its shells
//! (docs/daemon-ops.md, "Commit floor").
//! Unix: not capped (a cgroup is not reliably available to a user daemon);
//! jobs exist so callers need no platform `if`, and never report a hit.

use super::NativeError;
use std::sync::{Arc, Mutex};

/// Which memory tier a process of a pane tree belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// The agent CLI, its shells and small tools, and `sambl`: they may
    /// use commit down to the daemon floor.
    Agent,
    /// Everything else (cargo, rustc, node, npm, docker, python, ...):
    /// limited to the commit above the heavy floor.
    Heavy,
}

/// Images (file stems, lower case) that stay in the agent tier anywhere in
/// a pane tree: agent CLIs, shells, consoles and small tools they run
/// directly, and the `sambl` CLI. A `git-*` helper counts as `git`.
pub const LIGHT_IMAGES: &[&str] = &[
    "claude",
    "omp",
    "codex",
    "sambl",
    "bash",
    "sh",
    "dash",
    "cmd",
    "powershell",
    "pwsh",
    "conhost",
    "openconsole",
    "git",
    "ssh",
    "ssh-agent",
    "tasklist",
    "taskkill",
    "where",
    "reg",
    "whoami",
    "hostname",
    "findstr",
    "timeout",
    "cygpath",
    "uname",
    "env",
    "ls",
    "cat",
    "head",
    "tail",
    "grep",
    "rg",
    "sed",
    "awk",
    "gawk",
    "find",
    "sort",
    "wc",
    "tr",
    "cut",
    "tee",
    "xargs",
    "dirname",
    "basename",
    "mkdir",
    "rm",
    "cp",
    "mv",
    "date",
    "sleep",
    "diff",
    "less",
];

/// The tier of a process with executable `image` (`node.exe`, `bash`): the
/// pane's root process (the agent CLI itself) and [`LIGHT_IMAGES`] are
/// [`Tier::Agent`], everything else [`Tier::Heavy`]. Case-insensitive.
pub fn classify(image: &str, is_pane_root: bool) -> Tier {
    if is_pane_root {
        return Tier::Agent;
    }
    let name = image.rsplit(['\\', '/']).next().unwrap_or(image);
    let stem = match name.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") => stem,
        _ => name,
    };
    let stem = stem.to_ascii_lowercase();
    let light = LIGHT_IMAGES.contains(&stem.as_str())
        || stem
            .strip_prefix("git-")
            .is_some_and(|helper| !helper.is_empty());
    if light {
        Tier::Agent
    } else {
        Tier::Heavy
    }
}

/// Physical memory and commit of the machine, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryStatus {
    pub total_ram: u64,
    /// Most memory the system can commit: RAM plus page files.
    pub commit_limit: u64,
    /// Commit still available.
    pub commit_free: u64,
    /// Physical memory available (free plus standby; Linux: `MemAvailable`).
    pub ram_free: u64,
}

impl MemoryStatus {
    /// Default cap for one pane's process tree: half the commit limit, and
    /// no more than the RAM, which leaves room for the daemon and desktop.
    pub fn default_tree_limit(&self) -> u64 {
        whole_mib((self.commit_limit / 2).min(self.total_ram))
    }

    /// Default cap for one worker pane's tree (and its checks and setup
    /// commands): a quarter of the commit limit, at most the RAM. Lower
    /// than an orchestrator's, since workers run the builds and tests.
    pub fn default_worker_limit(&self) -> u64 {
        whole_mib((self.commit_limit / 4).min(self.total_ram))
    }

    /// Default budget for every pane, check and setup command together:
    /// three quarters of the commit limit, so a few runaway trees at their
    /// own caps still leave the daemon and the desktop a quarter.
    pub fn default_budget(&self) -> u64 {
        whole_mib(self.commit_limit / 4 * 3)
    }
}

/// `bytes` rounded down to whole MiB: Windows keeps job limits in whole
/// pages, so a cap set this way reads back unchanged.
fn whole_mib(bytes: u64) -> u64 {
    bytes & !((1 << 20) - 1)
}

#[cfg(windows)]
pub fn memory_status() -> Option<MemoryStatus> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data out-parameter with its size set.
    unsafe {
        let mut status: MEMORYSTATUSEX = std::mem::zeroed();
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut status) == 0 {
            return None;
        }
        Some(MemoryStatus {
            total_ram: status.ullTotalPhys,
            commit_limit: status.ullTotalPageFile,
            commit_free: status.ullAvailPageFile,
            ram_free: status.ullAvailPhys,
        })
    }
}

/// A process and what it commits (private bytes), for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessCommit {
    pub pid: u32,
    /// Executable file name, e.g. `msedgewebview2.exe`.
    pub image: String,
    pub commit: u64,
}

/// The processes committing the most, largest first, at most `count`,
/// leaving out those `skip` names (and any that cannot be opened). Reads
/// every process once: for a brief now and then, never per poll.
#[cfg(windows)]
pub fn biggest_processes(count: usize, skip: impl Fn(u32) -> bool) -> Vec<ProcessCommit> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{FALSE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let mut found = Vec::new();
    // SAFETY: the snapshot and process handles are owned and closed on
    // return; the entry and counters are plain data with their sizes set.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return found;
        }
        let snap = OwnedHandle::from_raw_handle(snap as _);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(raw(&snap), &mut entry) != 0;
        while more {
            let pid = entry.th32ProcessID;
            if pid != 0 && !skip(pid) {
                let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
                if !process.is_null() {
                    let process = OwnedHandle::from_raw_handle(process as _);
                    let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
                    counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
                    if K32GetProcessMemoryInfo(
                        raw(&process),
                        &mut counters as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                        counters.cb,
                    ) != 0
                    {
                        let len = entry
                            .szExeFile
                            .iter()
                            .position(|c| *c == 0)
                            .unwrap_or(entry.szExeFile.len());
                        found.push(ProcessCommit {
                            pid,
                            image: String::from_utf16_lossy(&entry.szExeFile[..len]),
                            commit: counters.PrivateUsage as u64,
                        });
                    }
                }
            }
            more = Process32NextW(raw(&snap), &mut entry) != 0;
        }
    }
    found.sort_by_key(|process| std::cmp::Reverse(process.commit));
    found.truncate(count);
    found
}

#[cfg(unix)]
pub fn biggest_processes(_count: usize, _skip: impl Fn(u32) -> bool) -> Vec<ProcessCommit> {
    Vec::new()
}

/// The kernel's paged pool in bytes (a driver leaking it takes commit
/// only a restart of Windows gives back); `None` off Windows.
#[cfg(windows)]
pub fn kernel_paged_pool() -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetPerformanceInfo, PERFORMANCE_INFORMATION,
    };
    // SAFETY: plain-data out-parameter with its size set.
    unsafe {
        let mut info: PERFORMANCE_INFORMATION = std::mem::zeroed();
        info.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
        if K32GetPerformanceInfo(&mut info, info.cb) == 0 {
            return None;
        }
        Some(info.KernelPaged as u64 * info.PageSize as u64)
    }
}

#[cfg(unix)]
pub fn kernel_paged_pool() -> Option<u64> {
    None
}

/// Free pages on macOS (`vm.page_free_count`), which has no sysconf for them.
#[cfg(target_os = "macos")]
fn macos_free_pages() -> libc::c_long {
    let mut count: u32 = 0;
    let mut len = std::mem::size_of::<u32>();
    // SAFETY: the name is NUL-terminated and `count` holds `len` bytes.
    let rc = unsafe {
        libc::sysctlbyname(
            c"vm.page_free_count".as_ptr(),
            (&mut count as *mut u32).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 {
        count as libc::c_long
    } else {
        0
    }
}

#[cfg(unix)]
pub fn memory_status() -> Option<MemoryStatus> {
    // SAFETY: sysconf only reads system values.
    let (pages, size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    // Available pages: sysconf on Linux, a sysctl on macOS.
    #[cfg(target_os = "linux")]
    let free = unsafe { libc::sysconf(libc::_SC_AVPHYS_PAGES) };
    #[cfg(target_os = "macos")]
    let free = macos_free_pages();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let free: libc::c_long = 0;
    if pages <= 0 || size <= 0 {
        return None;
    }
    let total = pages as u64 * size as u64;
    // Linux overcommits: what is available is `MemAvailable`, not free pages.
    let free = meminfo_available().unwrap_or(free.max(0) as u64 * size as u64);
    Some(MemoryStatus {
        total_ram: total,
        commit_limit: total,
        commit_free: free,
        ram_free: free,
    })
}

/// `MemAvailable` of `/proc/meminfo`, in bytes (Linux only).
#[cfg(unix)]
fn meminfo_available() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text
        .lines()
        .find(|line| line.starts_with("MemAvailable:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

/// A process that tried to commit past its job's cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitHit {
    /// The job's key (`MemoryWatch::job`).
    pub key: u64,
    pub pid: u32,
    /// Executable file name, e.g. `node.exe`; empty when unknown (it had
    /// exited before the watch could hold it open).
    pub image: String,
    /// Peak commit of the process, else of the largest process in the job.
    pub peak_commit: u64,
    /// The job's cap when it was hit.
    pub limit: u64,
    /// Keys of this watch's other jobs that held the process when the hit
    /// was read, e.g. the pane job nested inside a budget job that was hit:
    /// known even when the process dies before anyone asks.
    pub within: Vec<u64>,
}

/// Receives the limit notifications of every job it made. Hits queue up
/// until `take_hits`; a hit is read on a thread as soon as it is posted,
/// and the thread holds every process of the jobs open from the moment it
/// joins, so the offending process's name and peak are known even if it
/// has died by then.
pub struct MemoryWatch {
    shared: Arc<Shared>,
}

struct Shared {
    #[cfg(windows)]
    port: std::os::windows::io::OwnedHandle,
    hits: Mutex<Vec<LimitHit>>,
    /// The handles of this watch's live jobs (as `usize`), by key, for
    /// `LimitHit::within`; the jobs of a [`HeavyJob`] share its key. A job
    /// leaves before its handle closes.
    #[cfg(windows)]
    jobs: Mutex<std::collections::HashMap<u64, Vec<usize>>>,
    /// The outer job handle (as `usize`) of each nested job, by key: every
    /// process joining it gets a handle to the outer job
    /// ([`MemoryWatch::nested_job`]). Leaves with its job, as `jobs`.
    #[cfg(windows)]
    keep: Mutex<std::collections::HashMap<u64, usize>>,
    /// Heavy jobs by the key of the pane job whose heavy processes move
    /// into them ([`MemoryWatch::heavy_job`]). Leaves with its heavy job.
    /// Lock order: `heavy`, then a group's `jobs`, then `jobs`.
    #[cfg(windows)]
    heavy: Mutex<std::collections::HashMap<u64, HeavyRoute>>,
    /// Panes (by pane job key) whose heavy process could not be moved
    /// into their heavy job, with the error: one each, the first.
    #[cfg(windows)]
    heavy_failures: Mutex<Vec<(u64, String)>>,
    /// The last flush the watch thread reached (`MemoryJob::settle`) and
    /// the last one asked for.
    #[cfg(windows)]
    flushed: (Mutex<u64>, std::sync::Condvar),
    #[cfg(windows)]
    flushes: std::sync::atomic::AtomicU64,
    /// Test seam: while true, the watch thread waits before reading a hit.
    #[cfg(all(windows, test))]
    held: (Mutex<bool>, std::sync::Condvar),
    /// Test seam: while true, the watch thread waits before it moves a
    /// heavy process.
    #[cfg(all(windows, test))]
    moves_held: (Mutex<bool>, std::sync::Condvar),
}

/// Where a pane job's heavy processes go.
#[cfg(windows)]
struct HeavyRoute {
    group: Arc<HeavyGroup>,
    /// The pane's root process: the first to join the pane job (it joins
    /// suspended, before anything it starts).
    root: Option<u32>,
    /// A move failed already (reported once).
    failed: bool,
}

/// The jobs of one pane's heavy processes ([`HeavyJob`]): one per heavy
/// process that started outside them, each made empty when it is moved in.
#[cfg(windows)]
struct HeavyGroup {
    key: u64,
    /// The cap of the next job made (0 = none), as of the last
    /// [`HeavyJob::set_limit`] ([`tier_caps`]). Changes under the `jobs` lock.
    next: std::sync::atomic::AtomicU64,
    /// The live jobs; one that ran empty goes when the next one is made or
    /// the group is sized.
    jobs: Mutex<Vec<MemoryJob>>,
}

/// A heavy job's cap never goes below this (nor below what it commits),
/// so small tools still start when nothing is left above the heavy floor;
/// also the least a job of a pane's heavy tier gets ([`tier_caps`]).
pub const MIN_HEAVY_LIMIT: u64 = 64 << 20;

/// Caps for the jobs of a pane's heavy tier capped at `limit` bytes (0 =
/// none) whose jobs commit `used` now, in that order, and the cap of the
/// next job made: each may grow by what the tier has left below `limit`,
/// and gets at least [`MIN_HEAVY_LIMIT`]. Jobs growing at once can go past
/// `limit` together until the next sizing, as idle heavy jobs can
/// (`heavy_limits` in the daemon).
pub fn tier_caps(limit: u64, used: &[u64]) -> (Vec<u64>, u64) {
    if limit == 0 {
        return (vec![0; used.len()], 0);
    }
    let room = limit.saturating_sub(used.iter().sum());
    let caps = used
        .iter()
        .map(|used| used.saturating_add(room).max(MIN_HEAVY_LIMIT))
        .collect();
    (caps, room.max(MIN_HEAVY_LIMIT))
}

/// Completion key that stops the watch thread.
#[cfg(windows)]
const STOP_KEY: usize = usize::MAX;

/// Completion key of a flush; its overlapped pointer is the flush number.
#[cfg(windows)]
const FLUSH_KEY: usize = usize::MAX - 1;

impl MemoryWatch {
    #[cfg(windows)]
    pub fn new() -> Result<Self, NativeError> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::IO::CreateIoCompletionPort;
        // SAFETY: a new port not bound to any file.
        let port =
            unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1) };
        if port.is_null() {
            return Err(io_err("CreateIoCompletionPort"));
        }
        // SAFETY: the handle was just created and is owned from here on.
        let port = unsafe { OwnedHandle::from_raw_handle(port as _) };
        let shared = Arc::new(Shared {
            port,
            hits: Mutex::new(Vec::new()),
            jobs: Mutex::new(std::collections::HashMap::new()),
            keep: Mutex::new(std::collections::HashMap::new()),
            heavy: Mutex::new(std::collections::HashMap::new()),
            heavy_failures: Mutex::new(Vec::new()),
            flushed: Default::default(),
            flushes: Default::default(),
            #[cfg(test)]
            held: Default::default(),
            #[cfg(test)]
            moves_held: Default::default(),
        });
        std::thread::Builder::new()
            .name("sambl-memory-watch".into())
            .spawn({
                let shared = Arc::clone(&shared);
                move || watch(&shared)
            })
            .map_err(NativeError::Io)?;
        Ok(Self { shared })
    }

    #[cfg(unix)]
    pub fn new() -> Result<Self, NativeError> {
        Ok(Self {
            shared: Arc::new(Shared {
                hits: Mutex::new(Vec::new()),
            }),
        })
    }

    /// A new job reporting to this watch as `key`, capped at `limit`
    /// bytes of commit (0 = no cap).
    #[cfg(windows)]
    pub fn job(&self, key: u64, limit: u64) -> Result<MemoryJob, NativeError> {
        new_job(&self.shared, key, limit)
    }

    #[cfg(unix)]
    pub fn job(&self, key: u64, limit: u64) -> Result<MemoryJob, NativeError> {
        Ok(MemoryJob {
            key,
            limit: std::sync::atomic::AtomicU64::new(limit),
            outer: None,
        })
    }

    /// A new job like [`Self::job`] whose processes join `outer` first, so
    /// it nests inside it: `outer` counts and caps them too.
    pub fn nested_job(
        &self,
        key: u64,
        limit: u64,
        outer: Arc<MemoryJob>,
    ) -> Result<MemoryJob, NativeError> {
        let mut job = self.job(key, limit)?;
        // A named outer job keeps its name only while someone holds a
        // handle to it: each process joining gets one (`join`), so after
        // the daemon dies the next one can still open it by name.
        #[cfg(windows)]
        if let Ok(mut keep) = self.shared.keep.lock() {
            keep.insert(key, raw(&outer.job) as usize);
        }
        job.outer = Some(outer);
        Ok(job)
    }

    /// The heavy tier of `pane` (a job of this watch), capped at `limit`
    /// bytes of commit (0 = no cap): from now on every process joining
    /// `pane` that [`classify`] calls [`Tier::Heavy`] is moved, as it
    /// joins, into a new empty job of its own, and its children start in
    /// it ([`HeavyJob`]). Windows nests that job inside the job the process
    /// sits in, so the pane's cap and the budget still count it, also when
    /// the process made a job of its own first (cargo does). A move that
    /// fails leaves that process in the agent tier and is reported once
    /// per pane ([`Self::take_heavy_failures`]). Off Windows only a cap.
    pub fn heavy_job(
        &self,
        key: u64,
        limit: u64,
        pane: &MemoryJob,
    ) -> Result<HeavyJob, NativeError> {
        #[cfg(windows)]
        {
            use std::sync::atomic::AtomicU64;
            let group = Arc::new(HeavyGroup {
                key,
                next: AtomicU64::new(tier_caps(limit, &[]).1),
                jobs: Mutex::new(Vec::new()),
            });
            if let Ok(mut heavy) = self.shared.heavy.lock() {
                heavy.insert(
                    pane.key,
                    HeavyRoute {
                        group: Arc::clone(&group),
                        root: None,
                        failed: false,
                    },
                );
            }
            Ok(HeavyJob {
                group,
                pane: pane.key,
                watch: Arc::downgrade(&self.shared),
            })
        }
        #[cfg(unix)]
        {
            let _ = pane;
            Ok(HeavyJob {
                key,
                limit: std::sync::atomic::AtomicU64::new(limit),
            })
        }
    }

    /// Panes (by pane job key) a heavy process of which could not be
    /// moved into their heavy job since the last call, with the error;
    /// each pane at most once.
    pub fn take_heavy_failures(&self) -> Vec<(u64, String)> {
        #[cfg(windows)]
        {
            self.shared
                .heavy_failures
                .lock()
                .map(|mut failures| std::mem::take(&mut *failures))
                .unwrap_or_default()
        }
        #[cfg(unix)]
        Vec::new()
    }

    /// Test seam: make the watch thread wait (`true`) before it reads the
    /// next hit, as a thread starved on a busy machine would, until `false`.
    #[cfg(all(windows, test))]
    pub(crate) fn hold_hits(&self, hold: bool) {
        let (held, release) = &self.shared.held;
        *held.lock().unwrap() = hold;
        release.notify_all();
    }

    /// Test seam: make the watch thread wait (`true`) before it moves the
    /// next heavy process, as a thread starved on a busy machine would,
    /// until `false`.
    #[cfg(all(windows, test))]
    pub(crate) fn hold_moves(&self, hold: bool) {
        let (held, release) = &self.shared.moves_held;
        *held.lock().unwrap() = hold;
        release.notify_all();
    }

    /// Hits reported since the last call, oldest first.
    pub fn take_hits(&self) -> Vec<LimitHit> {
        self.shared
            .hits
            .lock()
            .map(|mut hits| std::mem::take(&mut *hits))
            .unwrap_or_default()
    }
}

#[cfg(windows)]
impl Drop for MemoryWatch {
    fn drop(&mut self) {
        use windows_sys::Win32::System::IO::PostQueuedCompletionStatus;
        // SAFETY: posting to the port this watch owns; the thread holds its
        // own reference to it and closes it on the way out.
        unsafe {
            PostQueuedCompletionStatus(raw(&self.shared.port), 0, STOP_KEY, std::ptr::null())
        };
    }
}

/// A new job of `shared`'s watch reporting as `key`, capped at `limit`
/// bytes of commit (0 = no cap) ([`MemoryWatch::job`]).
#[cfg(windows)]
fn new_job(shared: &Arc<Shared>, key: u64, limit: u64) -> Result<MemoryJob, NativeError> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectAssociateCompletionPortInformation, SetInformationJobObject,
        JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
    };
    // SAFETY: anonymous job creation, then plain-data info on it.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(io_err("CreateJobObjectW"));
        }
        let job = MemoryJob {
            job: OwnedHandle::from_raw_handle(job as _),
            key,
            watch: Arc::downgrade(shared),
            outer: None,
        };
        if let Ok(mut jobs) = shared.jobs.lock() {
            jobs.entry(key).or_default().push(raw(&job.job) as usize);
        }
        let port = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: key as usize as *mut _,
            CompletionPort: raw(&shared.port),
        };
        if SetInformationJobObject(
            raw(&job.job),
            JobObjectAssociateCompletionPortInformation,
            &port as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32,
        ) == 0
        {
            return Err(io_err("SetInformationJobObject(completion port)"));
        }
        job.set_limit(limit)?;
        Ok(job)
    }
}

/// Job messages (`JOB_OBJECT_MSG_*`) the watch reads. Each one's
/// overlapped pointer is the id of the process it is about, except
/// `ACTIVE_PROCESS_ZERO`'s.
#[cfg(windows)]
const MSG_ACTIVE_PROCESS_ZERO: u32 = 4;
#[cfg(windows)]
const MSG_NEW_PROCESS: u32 = 6;
#[cfg(windows)]
const MSG_EXIT_PROCESS: u32 = 7;
#[cfg(windows)]
const MSG_ABNORMAL_EXIT_PROCESS: u32 = 8;
#[cfg(windows)]
const MSG_JOB_MEMORY_LIMIT: u32 = 10;

/// How often members that exited without an exit message are let go:
/// Windows does not promise to deliver job messages.
#[cfg(windows)]
const SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// A process of the watch's jobs, named and opened when it joined one and
/// kept open until it leaves, so its name and peak are known once it has
/// exited: the process that hits a cap typically fails its allocation and
/// quits at once, while on a busy machine the watch thread may get to the
/// hit only after that. (A process nobody holds open is gone for good, and
/// an exited one no longer tells its image name.)
#[cfg(windows)]
struct Member {
    process: std::os::windows::io::OwnedHandle,
    /// Executable file name, as read when it joined.
    image: String,
    /// Keys of the jobs that reported it joining and not yet leaving.
    keys: Vec<u64>,
    /// Seen exited by the last sweep.
    exited: bool,
    /// Given a handle to the outer job of a nested job it joined.
    keeps: bool,
}

#[cfg(windows)]
fn watch(shared: &Arc<Shared>) {
    use windows_sys::Win32::Foundation::{GetLastError, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    };
    use windows_sys::Win32::System::IO::{GetQueuedCompletionStatus, OVERLAPPED};
    // Mostly asleep; when a message comes, read it before the busy
    // processes of the jobs (often the one that just hit its cap) run on.
    // SAFETY: the pseudo handle of this thread.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    let mut members = std::collections::HashMap::<u32, Member>::new();
    let mut swept = std::time::Instant::now();
    loop {
        let mut message = 0u32;
        let mut key = 0usize;
        let mut overlapped: *mut OVERLAPPED = std::ptr::null_mut();
        // SAFETY: out-parameters only; job messages carry no real OVERLAPPED.
        let ok = unsafe {
            GetQueuedCompletionStatus(
                raw(&shared.port),
                &mut message,
                &mut key,
                &mut overlapped,
                SWEEP_EVERY.as_millis() as u32,
            )
        };
        // SAFETY: reads this thread's last error.
        let timed_out =
            ok == 0 && overlapped.is_null() && unsafe { GetLastError() } == WAIT_TIMEOUT;
        if (ok == 0 && !timed_out) || key == STOP_KEY {
            return;
        }
        if swept.elapsed() >= SWEEP_EVERY {
            sweep(&mut members);
            swept = std::time::Instant::now();
        }
        if timed_out {
            continue;
        }
        if key == FLUSH_KEY {
            let (flushed, reached) = &shared.flushed;
            if let Ok(mut flushed) = flushed.lock() {
                *flushed = (*flushed).max(overlapped as usize as u64);
            }
            reached.notify_all();
            continue;
        }
        let pid = overlapped as usize as u32;
        let key = key as u64;
        match message {
            MSG_NEW_PROCESS => {
                join(shared, &mut members, key, pid);
                #[cfg(test)]
                {
                    let (held, release) = &shared.moves_held;
                    let held = held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    drop(release.wait_while(held, |held| *held));
                }
                route_heavy(shared, &members, key, pid);
            }
            MSG_EXIT_PROCESS | MSG_ABNORMAL_EXIT_PROCESS => {
                if let Some(member) = members.get_mut(&pid) {
                    member.keys.retain(|joined| *joined != key);
                    if member.keys.is_empty() {
                        members.remove(&pid);
                    }
                }
            }
            MSG_ACTIVE_PROCESS_ZERO => members.retain(|_, member| {
                member.keys.retain(|joined| *joined != key);
                !member.keys.is_empty()
            }),
            MSG_JOB_MEMORY_LIMIT => {
                #[cfg(test)]
                {
                    let (held, release) = &shared.held;
                    let held = held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    drop(release.wait_while(held, |held| *held));
                }
                let opened;
                let (process, joined) = match members.get(&pid) {
                    Some(member) => (Some(&member.process), Some(&member.image)),
                    None => {
                        opened = open_process(pid);
                        (opened.as_ref(), None)
                    }
                };
                let (mut image, peak) = process.map(process_details).unwrap_or_default();
                if image.is_empty() {
                    image = joined.cloned().unwrap_or_default();
                }
                let hit = LimitHit {
                    key,
                    pid,
                    image,
                    peak_commit: peak.unwrap_or(0),
                    limit: 0,
                    within: process
                        .map(|process| jobs_holding(shared, key, process))
                        .unwrap_or_default(),
                };
                if let Ok(mut hits) = shared.hits.lock() {
                    hits.push(hit);
                }
            }
            _ => {}
        }
    }
}

/// Process `pid` joined job `key`: hold it open while it is in any job.
#[cfg(windows)]
fn join(shared: &Shared, members: &mut std::collections::HashMap<u32, Member>, key: u64, pid: u32) {
    // A member's id cannot be reused while it is held open.
    if let Some(member) = members.get_mut(&pid) {
        if !member.keys.contains(&key) {
            member.keys.push(key);
        }
        if !member.keeps {
            member.keeps = keep_outer(shared, key, pid);
        }
        return;
    }
    let Some(process) = open_process(pid) else {
        return;
    };
    // A late message may name an id already reused by a stranger.
    let inside = shared.jobs.lock().ok().is_some_and(|jobs| {
        jobs.get(&key).is_some_and(|handles| {
            // SAFETY: the job handles stay open while the registry lock is
            // held; the process handle is owned.
            handles
                .iter()
                .any(|job| unsafe { in_job(&process, *job as _) })
        })
    });
    if inside {
        let image = image_name(&process);
        members.insert(
            pid,
            Member {
                image,
                process,
                keys: vec![key],
                exited: false,
                keeps: keep_outer(shared, key, pid),
            },
        );
    }
}

/// Process `pid` joined job `key`: when `key` is a pane job with a heavy
/// tier and the process is heavy ([`classify`]), move it into a new job of
/// that tier ([`HeavyGroup::take_in`]). A process that already exited (no
/// member), or already sits in one of the tier's jobs (a heavy process's
/// child), is left alone.
#[cfg(windows)]
fn route_heavy(
    shared: &Arc<Shared>,
    members: &std::collections::HashMap<u32, Member>,
    key: u64,
    pid: u32,
) {
    let Ok(mut routes) = shared.heavy.lock() else {
        return;
    };
    let Some(route) = routes.get_mut(&key) else {
        return;
    };
    let root = *route.root.get_or_insert(pid);
    let Some(member) = members.get(&pid) else {
        return;
    };
    if classify(&member.image, pid == root) == Tier::Agent {
        return;
    }
    if let Err(error) = route.group.take_in(shared, &member.process, pid) {
        if !route.failed {
            route.failed = true;
            if let Ok(mut failures) = shared.heavy_failures.lock() {
                failures.push((key, format!("{} (pid {pid}): {error}", member.image)));
            }
        }
    }
}

#[cfg(windows)]
impl HeavyGroup {
    /// Move heavy process `pid` (held open as `process`, so `pid` is not
    /// reused) into a new, empty job of the group, unless it sits in one of
    /// the group's jobs already.
    ///
    /// A new job each time, because Windows nests an empty job inside the
    /// innermost job of the first process assigned to it, for good. cargo
    /// puts itself in a job of its own early in `main`. When it got there
    /// before the watch, one shared heavy job nested inside cargo's job,
    /// and the pane's later heavy processes moved into cargo's job with it;
    /// when the shared job held a process already, cargo could not be moved
    /// at all (access denied). Both seen on Windows 11, 2026-12-05.
    fn take_in(
        &self,
        shared: &Arc<Shared>,
        process: &std::os::windows::io::OwnedHandle,
        pid: u32,
    ) -> Result<(), NativeError> {
        use std::sync::atomic::Ordering;
        let mut jobs = self.jobs()?;
        // SAFETY: the jobs own their handles; `process` is owned.
        if jobs
            .iter()
            .any(|job| unsafe { in_job(process, raw(&job.job)) })
        {
            return Ok(());
        }
        jobs.retain(|job| job.processes().map_or(true, |count| count > 0));
        let job = new_job(shared, self.key, self.next.load(Ordering::Relaxed))?;
        job.adopt(pid)?;
        jobs.push(job);
        Ok(())
    }
}

/// Whether `process` is in `job` or a job nested inside it.
///
/// # Safety
/// `job` must be an open job handle.
#[cfg(windows)]
unsafe fn in_job(
    process: &std::os::windows::io::OwnedHandle,
    job: windows_sys::Win32::Foundation::HANDLE,
) -> bool {
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    let mut inside = 0;
    IsProcessInJob(raw(process), job, &mut inside) != 0 && inside != 0
}

/// Give process `pid`, which joined job `key`, a query-only handle to the
/// outer job of `key` (if it is a nested job), so the outer job keeps its
/// name while the process runs, whoever else closes theirs. The process
/// never sees it (not inheritable); it closes when the process exits.
/// True when given.
#[cfg(windows)]
fn keep_outer(shared: &Shared, key: u64, pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, DuplicateHandle};
    /// `JOB_OBJECT_QUERY` (winnt.h), not in windows-sys.
    const JOB_OBJECT_QUERY: u32 = 0x0004;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE,
    };
    let Ok(keep) = shared.keep.lock() else {
        return false;
    };
    let Some(outer) = keep.get(&key) else {
        return false;
    };
    // SAFETY: the outer job's handle stays open while the lock is held (a
    // nested job leaves `keep` before it drops its outer job); the target
    // process handle is closed here, the duplicate belongs to the target.
    unsafe {
        let target = OpenProcess(PROCESS_DUP_HANDLE, 0, pid);
        if target.is_null() {
            return false;
        }
        let mut copy = std::ptr::null_mut();
        let given = DuplicateHandle(
            GetCurrentProcess(),
            *outer as _,
            target,
            &mut copy,
            JOB_OBJECT_QUERY,
            0,
            0,
        ) != 0;
        CloseHandle(target);
        given
    }
}

/// Let go of members that had already exited at the previous sweep: any
/// hit of theirs was posted before they exited, so it has been read.
#[cfg(windows)]
fn sweep(members: &mut std::collections::HashMap<u32, Member>) {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    members.retain(|_, member| {
        if member.exited {
            return false;
        }
        // SAFETY: a zero-timeout wait on an owned process handle.
        member.exited = unsafe { WaitForSingleObject(raw(&member.process), 0) } == WAIT_OBJECT_0;
        true
    });
}

/// Process `pid` opened to query it, if it still exists.
#[cfg(windows)]
fn open_process(pid: u32) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle, when there is one, is owned from here on.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid);
        (!process.is_null()).then(|| OwnedHandle::from_raw_handle(process as _))
    }
}

/// Keys of `shared`'s jobs other than `hit_key` that hold `process`.
#[cfg(windows)]
fn jobs_holding(
    shared: &Shared,
    hit_key: u64,
    process: &std::os::windows::io::OwnedHandle,
) -> Vec<u64> {
    let Ok(jobs) = shared.jobs.lock() else {
        return Vec::new();
    };
    // SAFETY: the job handles stay open while the registry lock is held (a
    // job leaves the registry before its handle closes).
    let mut within: Vec<u64> = jobs
        .iter()
        .filter(|(key, _)| **key != hit_key)
        .filter(|(_, handles)| {
            handles
                .iter()
                .any(|job| unsafe { in_job(process, *job as _) })
        })
        .map(|(key, _)| *key)
        .collect();
    within.sort_unstable();
    within
}

/// Image file name and peak commit of a process; once it has exited
/// (while held open) only the peak.
#[cfg(windows)]
fn process_details(process: &std::os::windows::io::OwnedHandle) -> (String, Option<u64>) {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    // SAFETY: a plain-data out-parameter sized for the call.
    let peak = unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        (K32GetProcessMemoryInfo(raw(process), &mut counters, counters.cb) != 0)
            .then_some(counters.PeakPagefileUsage as u64)
    };
    (image_name(process), peak)
}

/// Executable file name of a live process, e.g. `node.exe`; empty when
/// unknown.
#[cfg(windows)]
fn image_name(process: &std::os::windows::io::OwnedHandle) -> String {
    use windows_sys::Win32::System::Threading::{QueryFullProcessImageNameW, PROCESS_NAME_WIN32};
    let mut name = vec![0u16; 1024];
    let mut len = name.len() as u32;
    // SAFETY: the buffer and its length match.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            raw(process),
            PROCESS_NAME_WIN32,
            name.as_mut_ptr(),
            &mut len,
        )
    };
    if ok == 0 {
        return String::new();
    }
    let path = String::from_utf16_lossy(&name[..len as usize]);
    std::path::Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or(path)
}

/// One pane's process tree. Dropping it leaves the processes running.
#[derive(Debug)]
pub struct MemoryJob {
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
    #[cfg(unix)]
    limit: std::sync::atomic::AtomicU64,
    key: u64,
    /// The watch whose registry lists this job (`LimitHit::within`); none
    /// for a named job.
    #[cfg(windows)]
    watch: std::sync::Weak<Shared>,
    /// The job every process joins before this one ([`MemoryWatch::nested_job`]).
    outer: Option<Arc<MemoryJob>>,
}

#[cfg(windows)]
impl Drop for MemoryJob {
    fn drop(&mut self) {
        // Leave the registry before the handle closes (after this runs).
        if let Some(shared) = self.watch.upgrade() {
            if let Ok(mut jobs) = shared.jobs.lock() {
                let own = raw(&self.job) as usize;
                if let Some(handles) = jobs.get_mut(&self.key) {
                    handles.retain(|job| *job != own);
                    if handles.is_empty() {
                        jobs.remove(&self.key);
                        if let Ok(mut keep) = shared.keep.lock() {
                            keep.remove(&self.key);
                        }
                    }
                }
            }
        }
    }
}

/// Commit use of a job, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JobMemory {
    /// The cap; 0 = none.
    pub limit: u64,
    /// Peak commit of the whole tree at once.
    pub peak_job: u64,
    /// Peak commit of its largest process.
    pub peak_process: u64,
}

impl MemoryJob {
    pub fn key(&self) -> u64 {
        self.key
    }

    /// The job named `name` (`Local\...`: this session's namespace),
    /// opened when one by that name exists (its processes stay in it), else
    /// made; true when it was opened. It has no watch, and keeps whatever
    /// cap it had. Its name goes with its last handle, even while it holds
    /// processes: nest a watched job in it to hand them handles.
    #[cfg(windows)]
    pub fn open_named(name: &str) -> Result<(MemoryJob, bool), NativeError> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::JobObjects::CreateJobObjectW;
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: a NUL-terminated name; the handle is owned from here on.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), wide.as_ptr());
            if job.is_null() {
                return Err(io_err("CreateJobObjectW(named)"));
            }
            let opened = GetLastError() == ERROR_ALREADY_EXISTS;
            let job = MemoryJob {
                job: OwnedHandle::from_raw_handle(job as _),
                key: 0,
                watch: std::sync::Weak::new(),
                outer: None,
            };
            Ok((job, opened))
        }
    }

    /// Off Windows nothing outlives the daemon: always a new, empty job.
    #[cfg(unix)]
    pub fn open_named(_name: &str) -> Result<(MemoryJob, bool), NativeError> {
        let job = MemoryJob {
            key: 0,
            limit: std::sync::atomic::AtomicU64::new(0),
            outer: None,
        };
        Ok((job, false))
    }

    /// The job this one nests inside ([`MemoryWatch::nested_job`]).
    pub fn outer(&self) -> Option<&MemoryJob> {
        self.outer.as_deref()
    }

    /// Put a started process (and its future children) in the job, after
    /// its outer job if it has one. It nests inside any job the process is
    /// already in.
    #[cfg(windows)]
    pub fn adopt(&self, pid: u32) -> Result<(), NativeError> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };
        if let Some(outer) = &self.outer {
            outer.adopt(pid)?;
        }
        // SAFETY: the process handle is owned and closed on return.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE | PROCESS_SET_QUOTA, 0, pid);
            if process.is_null() {
                return Err(io_err("OpenProcess"));
            }
            let process = OwnedHandle::from_raw_handle(process as _);
            if AssignProcessToJobObject(raw(&self.job), raw(&process)) == 0 {
                return Err(io_err("AssignProcessToJobObject"));
            }
        }
        Ok(())
    }

    /// Not enforced off Windows.
    #[cfg(unix)]
    pub fn adopt(&self, _pid: u32) -> Result<(), NativeError> {
        Ok(())
    }

    /// Change the cap; 0 removes it. Running processes keep what they
    /// already committed.
    #[cfg(windows)]
    pub fn set_limit(&self, limit: u64) -> Result<(), NativeError> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_JOB_MEMORY,
        };
        // SAFETY: plain data, zeroed then filled, on the job this owns.
        unsafe {
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            if limit > 0 {
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_JOB_MEMORY;
                limits.JobMemoryLimit = usize::try_from(limit).unwrap_or(usize::MAX);
            }
            if SetInformationJobObject(
                raw(&self.job),
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(io_err("SetInformationJobObject(memory limit)"));
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn set_limit(&self, limit: u64) -> Result<(), NativeError> {
        self.limit
            .store(limit, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// The cap and peaks as Windows accounts them.
    #[cfg(windows)]
    pub fn memory(&self) -> Result<JobMemory, NativeError> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectExtendedLimitInformation, QueryInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_JOB_MEMORY,
        };
        // SAFETY: plain-data out-parameter of the queried size.
        unsafe {
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            if QueryInformationJobObject(
                raw(&self.job),
                JobObjectExtendedLimitInformation,
                &mut limits as *mut _ as *mut _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(io_err("QueryInformationJobObject(memory)"));
            }
            let capped = limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_JOB_MEMORY != 0;
            Ok(JobMemory {
                limit: if capped {
                    limits.JobMemoryLimit as u64
                } else {
                    0
                },
                peak_job: limits.PeakJobMemoryUsed as u64,
                peak_process: limits.PeakProcessMemoryUsed as u64,
            })
        }
    }

    #[cfg(unix)]
    pub fn memory(&self) -> Result<JobMemory, NativeError> {
        Ok(JobMemory {
            limit: self.limit.load(std::sync::atomic::Ordering::Relaxed),
            ..JobMemory::default()
        })
    }

    /// Memory the job's processes have committed right now, in bytes.
    #[cfg(windows)]
    pub fn commit(&self) -> Result<u64, NativeError> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectLimitViolationInformation, QueryInformationJobObject,
            JOBOBJECT_LIMIT_VIOLATION_INFORMATION,
        };
        // SAFETY: plain-data out-parameter of the queried size.
        unsafe {
            let mut info: JOBOBJECT_LIMIT_VIOLATION_INFORMATION = std::mem::zeroed();
            if QueryInformationJobObject(
                raw(&self.job),
                JobObjectLimitViolationInformation,
                &mut info as *mut _ as *mut _,
                std::mem::size_of::<JOBOBJECT_LIMIT_VIOLATION_INFORMATION>() as u32,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(io_err("QueryInformationJobObject(commit)"));
            }
            Ok(info.JobMemory)
        }
    }

    /// Not tracked off Windows.
    #[cfg(unix)]
    pub fn commit(&self) -> Result<u64, NativeError> {
        Ok(0)
    }

    /// How many processes run in the job now, nested jobs' included.
    #[cfg(windows)]
    pub fn processes(&self) -> Result<u32, NativeError> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicAccountingInformation, QueryInformationJobObject,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        };
        // SAFETY: plain-data out-parameter of the queried size.
        unsafe {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            if QueryInformationJobObject(
                raw(&self.job),
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as *mut _,
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(io_err("QueryInformationJobObject(processes)"));
            }
            Ok(info.ActiveProcesses)
        }
    }

    /// Unix jobs hold no processes.
    #[cfg(unix)]
    pub fn processes(&self) -> Result<u32, NativeError> {
        Ok(0)
    }

    /// Wait, at most `timeout`, until the watch has read every message its
    /// jobs posted so far, so a hit of a command that has exited is in
    /// `MemoryWatch::take_hits`; false when it did not get there in time.
    #[cfg(windows)]
    pub fn settle(&self, timeout: std::time::Duration) -> bool {
        use std::sync::atomic::Ordering;
        use windows_sys::Win32::System::IO::PostQueuedCompletionStatus;
        let Some(shared) = self.watch.upgrade() else {
            return true;
        };
        let flush = shared.flushes.fetch_add(1, Ordering::Relaxed) + 1;
        // SAFETY: posting to the watch's own port, which `shared` keeps
        // open; a flush carries its number, not a real OVERLAPPED.
        let posted = unsafe {
            PostQueuedCompletionStatus(raw(&shared.port), 0, FLUSH_KEY, flush as usize as _)
        };
        if posted == 0 {
            return false;
        }
        let (flushed, reached) = &shared.flushed;
        let Ok(flushed) = flushed.lock() else {
            return false;
        };
        reached
            .wait_timeout_while(flushed, timeout, |flushed| *flushed < flush)
            .is_ok_and(|(_, wait)| !wait.timed_out())
    }

    /// Nothing to wait for off Windows.
    #[cfg(unix)]
    pub fn settle(&self, _timeout: std::time::Duration) -> bool {
        true
    }

    /// CPU time (user + kernel, milliseconds) used by every process that
    /// ran in the job, the exited ones included. One cheap query.
    #[cfg(windows)]
    pub fn cpu_time_ms(&self) -> Result<u64, NativeError> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicAccountingInformation, QueryInformationJobObject,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        };
        // SAFETY: plain-data out-parameter of the queried size.
        unsafe {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            if QueryInformationJobObject(
                raw(&self.job),
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as *mut _,
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(io_err("QueryInformationJobObject(accounting)"));
            }
            // 100 ns units.
            let total = info.TotalUserTime.max(0) as u64 + info.TotalKernelTime.max(0) as u64;
            Ok(total / 10_000)
        }
    }

    /// Not measured off Windows.
    #[cfg(unix)]
    pub fn cpu_time_ms(&self) -> Result<u64, NativeError> {
        Err(NativeError::Io(std::io::Error::other(
            "job CPU time is Windows only",
        )))
    }

    /// Kill every process of the tree, those whose parent already exited
    /// included: the way to stop a pane (`kill::kill_tree` only finds
    /// descendants through their living ancestors).
    #[cfg(windows)]
    pub fn terminate(&self) -> Result<(), NativeError> {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: terminating the job this owns.
        if unsafe { TerminateJobObject(raw(&self.job), 1) } == 0 {
            return Err(io_err("TerminateJobObject"));
        }
        Ok(())
    }

    /// Unix jobs hold no processes: callers kill the process group.
    #[cfg(unix)]
    pub fn terminate(&self) -> Result<(), NativeError> {
        Err(NativeError::Io(std::io::Error::other(
            "job termination is Windows only",
        )))
    }

    /// Whether process `pid` is in this job or a job nested inside it;
    /// false when it cannot be opened (it is gone), and off Windows.
    #[cfg(windows)]
    pub fn contains(&self, pid: u32) -> bool {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::IsProcessInJob;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: the process handle is owned and closed on return; the
        // result is a plain out-parameter.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return false;
            }
            let process = OwnedHandle::from_raw_handle(process as _);
            let mut inside = 0;
            IsProcessInJob(raw(&process), raw(&self.job), &mut inside) != 0 && inside != 0
        }
    }

    #[cfg(unix)]
    pub fn contains(&self, _pid: u32) -> bool {
        false
    }

    /// The jobs a new process joins, outermost first.
    #[cfg(windows)]
    pub(crate) fn handles(&self) -> Vec<windows_sys::Win32::Foundation::HANDLE> {
        let mut handles = self
            .outer
            .as_ref()
            .map_or_else(Vec::new, |outer| outer.handles());
        handles.push(raw(&self.job));
        handles
    }
}

/// One pane's heavy tier ([`MemoryWatch::heavy_job`]): the jobs its heavy
/// processes were moved into, one per heavy process that started outside
/// them, all reporting as [`Self::key`] and capped together
/// ([`Self::set_limit`]). Dropping it stops the moves; the processes run
/// on in their jobs.
pub struct HeavyJob {
    #[cfg(windows)]
    group: Arc<HeavyGroup>,
    /// The pane job's key: the route this tier leaves on drop.
    #[cfg(windows)]
    pane: u64,
    #[cfg(windows)]
    watch: std::sync::Weak<Shared>,
    #[cfg(unix)]
    key: u64,
    #[cfg(unix)]
    limit: std::sync::atomic::AtomicU64,
}

#[cfg(windows)]
impl HeavyJob {
    pub fn key(&self) -> u64 {
        self.group.key
    }

    /// Cap the tier at `limit` bytes of commit (0 = no cap), split between
    /// its jobs and the next one made by [`tier_caps`]. Jobs that ran empty
    /// go.
    pub fn set_limit(&self, limit: u64) -> Result<(), NativeError> {
        use std::sync::atomic::Ordering;
        let mut jobs = self.group.jobs()?;
        jobs.retain(|job| job.processes().map_or(true, |count| count > 0));
        let used: Vec<u64> = jobs.iter().map(|job| job.commit().unwrap_or(0)).collect();
        let (caps, next) = tier_caps(limit, &used);
        self.group.next.store(next, Ordering::Relaxed);
        let mut result = Ok(());
        for (job, cap) in jobs.iter().zip(caps) {
            if job.memory().is_ok_and(|memory| memory.limit == cap) {
                continue;
            }
            if let Err(error) = job.set_limit(cap) {
                result = Err(error);
            }
        }
        result
    }

    /// Memory the tier's processes have committed right now, in bytes.
    pub fn commit(&self) -> Result<u64, NativeError> {
        self.group.jobs()?.iter().map(MemoryJob::commit).sum()
    }

    /// The cap a heavy process of the tier runs under (the largest of its
    /// jobs' caps; with no job, the next job's) and the largest peaks.
    pub fn memory(&self) -> Result<JobMemory, NativeError> {
        use std::sync::atomic::Ordering;
        let jobs = self.group.jobs()?;
        if jobs.is_empty() {
            return Ok(JobMemory {
                limit: self.group.next.load(Ordering::Relaxed),
                ..JobMemory::default()
            });
        }
        let mut most = JobMemory::default();
        for job in jobs.iter() {
            let memory = job.memory()?;
            most.limit = most.limit.max(memory.limit);
            most.peak_job = most.peak_job.max(memory.peak_job);
            most.peak_process = most.peak_process.max(memory.peak_process);
        }
        Ok(most)
    }

    /// The cap and peaks of the job holding process `pid`, else
    /// [`Self::memory`].
    fn memory_of(&self, pid: u32) -> Result<JobMemory, NativeError> {
        let holder = self
            .group
            .jobs()?
            .iter()
            .find(|job| job.contains(pid))
            .map(MemoryJob::memory);
        holder.unwrap_or_else(|| self.memory())
    }

    /// How many processes run in the tier now.
    pub fn processes(&self) -> Result<u32, NativeError> {
        self.group.jobs()?.iter().map(MemoryJob::processes).sum()
    }

    /// Whether process `pid` is in one of the tier's jobs.
    pub fn contains(&self, pid: u32) -> bool {
        self.group
            .jobs()
            .is_ok_and(|jobs| jobs.iter().any(|job| job.contains(pid)))
    }

    /// How many jobs the tier has now: one per heavy process that started
    /// outside them, until it runs empty.
    pub fn jobs(&self) -> usize {
        self.group.jobs().map_or(0, |jobs| jobs.len())
    }
}

#[cfg(windows)]
impl HeavyGroup {
    fn jobs(&self) -> Result<std::sync::MutexGuard<'_, Vec<MemoryJob>>, NativeError> {
        self.jobs
            .lock()
            .map_err(|_| NativeError::Io(std::io::Error::other("heavy jobs lock poisoned")))
    }
}

#[cfg(windows)]
impl Drop for HeavyJob {
    fn drop(&mut self) {
        if let Some(shared) = self.watch.upgrade() {
            if let Ok(mut heavy) = shared.heavy.lock() {
                let ours = heavy
                    .get(&self.pane)
                    .is_some_and(|route| Arc::ptr_eq(&route.group, &self.group));
                if ours {
                    heavy.remove(&self.pane);
                }
            }
        }
    }
}

/// Off Windows only the cap is kept: nothing is moved or enforced.
#[cfg(unix)]
impl HeavyJob {
    pub fn key(&self) -> u64 {
        self.key
    }

    pub fn set_limit(&self, limit: u64) -> Result<(), NativeError> {
        self.limit
            .store(limit, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    pub fn commit(&self) -> Result<u64, NativeError> {
        Ok(0)
    }

    pub fn memory(&self) -> Result<JobMemory, NativeError> {
        Ok(JobMemory {
            limit: self.limit.load(std::sync::atomic::Ordering::Relaxed),
            ..JobMemory::default()
        })
    }

    fn memory_of(&self, _pid: u32) -> Result<JobMemory, NativeError> {
        self.memory()
    }

    pub fn processes(&self) -> Result<u32, NativeError> {
        Ok(0)
    }

    pub fn contains(&self, _pid: u32) -> bool {
        false
    }

    pub fn jobs(&self) -> usize {
        0
    }
}

/// Fill in what the watch thread cannot know: the cap, and a peak when the
/// process was gone before it could be read.
pub fn complete_hit(hit: LimitHit, job: &MemoryJob) -> LimitHit {
    fill_hit(hit, job.memory())
}

/// [`complete_hit`] for a hit of a heavy tier: the cap of the job that
/// holds the process, else the tier's.
pub fn complete_heavy_hit(hit: LimitHit, tier: &HeavyJob) -> LimitHit {
    let memory = tier.memory_of(hit.pid);
    fill_hit(hit, memory)
}

fn fill_hit(mut hit: LimitHit, memory: Result<JobMemory, NativeError>) -> LimitHit {
    if let Ok(memory) = memory {
        hit.limit = memory.limit;
        if hit.peak_commit == 0 {
            hit.peak_commit = memory.peak_process;
        }
    }
    hit
}

#[cfg(windows)]
fn raw(handle: &std::os::windows::io::OwnedHandle) -> windows_sys::Win32::Foundation::HANDLE {
    use std::os::windows::io::AsRawHandle;
    handle.as_raw_handle() as _
}

#[cfg(windows)]
fn io_err(op: &str) -> NativeError {
    NativeError::Io(std::io::Error::other(format!(
        "{op}: {}",
        std::io::Error::last_os_error()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_biggest_processes_come_largest_first_without_the_skipped() {
        let own = std::process::id();
        let all = biggest_processes(5, |_| false);
        assert!(!all.is_empty());
        assert!(all.windows(2).all(|pair| pair[0].commit >= pair[1].commit));
        assert!(all.iter().all(|process| !process.image.is_empty()));
        let without = biggest_processes(usize::MAX, |pid| pid == own);
        assert!(without.iter().all(|process| process.pid != own));
        assert!(kernel_paged_pool().is_some_and(|pool| pool > 0));
    }

    #[test]
    fn default_limit_is_half_the_commit_limit_at_most_the_ram() {
        let gib = 1u64 << 30;
        let status = |ram, commit| MemoryStatus {
            total_ram: ram * gib,
            commit_limit: commit * gib,
            commit_free: 0,
            ram_free: 0,
        };
        // The machine of 2026-09-28: 13.9 GB RAM, 40.7 GB commit limit.
        assert_eq!(status(14, 40).default_tree_limit(), 14 * gib);
        assert_eq!(status(16, 20).default_tree_limit(), 10 * gib);
        // Workers get a quarter of the commit limit; all trees together
        // three quarters.
        assert_eq!(status(14, 40).default_worker_limit(), 10 * gib);
        assert_eq!(status(8, 40).default_worker_limit(), 8 * gib);
        assert_eq!(status(14, 40).default_budget(), 30 * gib);
        assert!(memory_status()
            .is_some_and(|s| s.total_ram > 0 && s.commit_limit > 0 && s.ram_free > 0));
    }

    #[test]
    fn the_root_and_light_images_are_agents_everything_else_heavy() {
        // The pane's root is the agent CLI, whatever its name.
        assert_eq!(classify("node.exe", true), Tier::Agent);
        for light in [
            "claude.exe",
            "bash.exe",
            "Bash.EXE",
            "sambl.exe",
            "conhost.exe",
            "OpenConsole.exe",
            "git.exe",
            "git-remote-https.exe",
            r"C:\Program Files\Git\usr\bin\sh.exe",
            "tasklist",
            "where.exe",
        ] {
            assert_eq!(classify(light, false), Tier::Agent, "{light}");
        }
        for heavy in [
            "cargo.exe",
            "rustc.exe",
            "node.exe",
            "NODE.EXE",
            "npm",
            "python3.exe",
            "docker.exe",
            "ping.exe",
            "git-",
            "bash.cmd",
            "",
        ] {
            assert_eq!(classify(heavy, false), Tier::Heavy, "{heavy}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn heavy_processes_of_a_pane_move_into_its_heavy_job_light_ones_stay() {
        use std::os::windows::process::CommandExt;
        use std::time::{Duration, Instant};
        let watch = MemoryWatch::new().unwrap();
        let pane = watch.job(21, 0).unwrap();
        let heavy = watch.heavy_job(22, 0, &pane).unwrap();
        // The root (a light shell here) starts a light shell, which starts
        // a heavy ping.
        let mut root = std::process::Command::new("cmd")
            .args(["/c", "cmd /c ping -n 30 127.0.0.1 >nul"])
            .creation_flags(crate::job::CREATE_SUSPENDED)
            .spawn()
            .unwrap();
        pane.adopt(root.id()).unwrap();
        crate::job::resume(root.id()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while heavy.processes().unwrap() == 0 {
            assert!(Instant::now() < deadline, "the ping never moved");
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(heavy.processes().unwrap(), 1, "only the ping");
        assert!(
            pane.processes().unwrap() >= 3,
            "the heavy job nests inside the pane"
        );
        assert!(!heavy.contains(root.id()));
        assert!(pane.contains(root.id()));
        assert!(watch.take_heavy_failures().is_empty());
        pane.terminate().unwrap();
        let _ = root.wait();
    }

    #[test]
    fn a_heavy_tier_cap_lets_each_job_grow_by_what_the_tier_has_left() {
        let mib = 1u64 << 20;
        // No cap: no job is capped, nor the next.
        assert_eq!(tier_caps(0, &[300 * mib]), (vec![0], 0));
        // Nothing running: the next job gets the whole cap.
        assert_eq!(tier_caps(1024 * mib, &[]), (vec![], 1024 * mib));
        // 1 GiB, 300 + 200 MiB committed: 524 MiB left for each, and for a
        // job made before the next sizing.
        assert_eq!(
            tier_caps(1024 * mib, &[300 * mib, 200 * mib]),
            (vec![824 * mib, 724 * mib], 524 * mib)
        );
        // Past the cap: each keeps what it commits, every job at least the
        // smallest heavy cap.
        assert_eq!(
            tier_caps(64 * mib, &[900 * mib, 10 * mib]),
            (vec![900 * mib, MIN_HEAVY_LIMIT], MIN_HEAVY_LIMIT)
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_heavy_process_in_a_job_of_its_own_does_not_take_the_tier_with_it() {
        use std::time::{Duration, Instant};
        let ping = || {
            std::process::Command::new("ping")
                .args(["-n", "60", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        };
        let wait_for = |what: &str, done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done() {
                assert!(Instant::now() < deadline, "{what}");
                std::thread::sleep(Duration::from_millis(25));
            }
        };
        let watch = MemoryWatch::new().unwrap();
        let pane = watch.job(41, 0).unwrap();
        let tier = watch.heavy_job(42, 0, &pane).unwrap();
        let mut root = ping();
        pane.adopt(root.id()).unwrap();
        // cargo puts itself in a job of its own before the watch gets to it.
        watch.hold_moves(true);
        let own = watch.job(43, 0).unwrap();
        let mut cargo = ping();
        pane.adopt(cargo.id()).unwrap();
        own.adopt(cargo.id()).unwrap();
        watch.hold_moves(false);
        wait_for("cargo never moved", &|| tier.contains(cargo.id()));
        // A later heavy process of the pane still moves, into a job beside
        // cargo's, not into it.
        let mut later = ping();
        pane.adopt(later.id()).unwrap();
        wait_for("the later process never moved", &|| {
            tier.contains(later.id())
        });
        assert_eq!(tier.jobs(), 2);
        assert!(!own.contains(later.id()), "it stays out of cargo's job");
        assert!(!tier.contains(root.id()));
        assert_eq!(tier.processes().unwrap(), 2);
        assert!(watch.take_heavy_failures().is_empty());
        // Both run under the tier's cap.
        tier.set_limit(1 << 30).unwrap();
        for job in tier.group.jobs().unwrap().iter() {
            let cap = job.memory().unwrap().limit;
            assert!((MIN_HEAVY_LIMIT..=1 << 30).contains(&cap), "{cap}");
        }
        // cargo ends: its job goes at the next sizing, and the next heavy
        // process gets a new one with the room left.
        let _ = cargo.kill();
        let _ = cargo.wait();
        wait_for("cargo's job never went", &|| {
            tier.set_limit(1 << 30).unwrap();
            tier.jobs() == 1
        });
        let mut next = ping();
        pane.adopt(next.id()).unwrap();
        wait_for("the next process never moved", &|| tier.contains(next.id()));
        assert_eq!(tier.jobs(), 2);
        let cap = tier.memory().unwrap().limit;
        assert!((MIN_HEAVY_LIMIT..=1 << 30).contains(&cap), "{cap}");
        pane.terminate().unwrap();
        for child in [&mut root, &mut later, &mut next] {
            let _ = child.wait();
        }
    }

    #[cfg(windows)]
    #[test]
    fn job_limit_round_trips_and_zero_clears_it() {
        let watch = MemoryWatch::new().unwrap();
        let job = watch.job(7, 256 << 20).unwrap();
        assert_eq!(job.key(), 7);
        assert_eq!(job.memory().unwrap().limit, 256 << 20);
        job.set_limit(0).unwrap();
        assert_eq!(job.memory().unwrap().limit, 0);
        assert!(watch.take_hits().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn commit_counts_the_live_processes_of_the_job() {
        let watch = MemoryWatch::new().unwrap();
        let job = watch.job(8, 0).unwrap();
        assert_eq!(job.commit().unwrap(), 0, "an empty job commits nothing");
        let mut ping = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        job.adopt(ping.id()).unwrap();
        let commit = job.commit().unwrap();
        let _ = ping.kill();
        let _ = ping.wait();
        assert!(commit > 0, "a live ping commits some memory");
        assert!(commit < 1 << 30, "{commit}");
    }

    #[cfg(windows)]
    #[test]
    fn a_named_job_is_reopened_with_the_trees_it_holds_and_nests_a_watched_job() {
        let name = format!(
            "Local\\sambl-test-named-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let ping = || {
            std::process::Command::new("ping")
                .args(["-n", "60", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        };
        // A first owner puts a tree in a job nested in the named one, then
        // goes away without killing it (no kill-on-close).
        let (outer, opened) = MemoryJob::open_named(&name).unwrap();
        assert!(!opened, "a new name makes a new job");
        let watch = MemoryWatch::new().unwrap();
        let first = watch.nested_job(1, 0, Arc::new(outer)).unwrap();
        let mut left = ping();
        first.adopt(left.id()).unwrap();
        assert!(first.outer().unwrap().contains(left.id()));
        // Once the watch read the join, the tree holds the named job's
        // name: closing every handle of the first owner keeps it.
        assert!(first.settle(std::time::Duration::from_secs(10)));
        drop(first);
        drop(watch);

        // The next owner opens the same job: the tree is still in it.
        let (outer, opened) = MemoryJob::open_named(&name).unwrap();
        assert!(
            opened,
            "the job outlived its handles while it held a process"
        );
        assert!(outer.contains(left.id()));
        assert_eq!(outer.processes().unwrap(), 1);
        let left_commit = outer.commit().unwrap();
        assert!(left_commit > 0);
        // Another name is another job.
        let (other, opened) = MemoryJob::open_named(&format!("{name}-other")).unwrap();
        assert!(!opened);
        assert!(!other.contains(left.id()));
        assert_eq!(
            (other.processes().unwrap(), other.commit().unwrap()),
            (0, 0)
        );

        // A watched job nested in the reopened one counts in it, and its cap
        // reports to the new watch (the reopened job's own port is gone).
        let outer = Arc::new(outer);
        let watch = MemoryWatch::new().unwrap();
        let second = watch.nested_job(2, 0, Arc::clone(&outer)).unwrap();
        let mut own = ping();
        second.adopt(own.id()).unwrap();
        assert!(second.contains(own.id()) && outer.contains(own.id()));
        assert!(!second.contains(left.id()));
        assert_eq!(outer.processes().unwrap(), 2);
        assert!(outer.commit().unwrap() > second.commit().unwrap());
        let handles = second.handles();
        assert_eq!(handles.len(), 2, "the outer job first, then its own");
        assert_eq!(handles[0], raw(&outer.job));

        outer.terminate().unwrap();
        let _ = left.wait();
        let _ = own.wait();
    }

    #[cfg(windows)]
    #[test]
    fn terminating_the_job_kills_children_of_an_exited_parent() {
        use std::os::windows::process::CommandExt;
        use std::time::{Duration, Instant};
        // `cmd` starts a `ping` and exits: the ping is an orphan only the
        // job still knows.
        let watch = MemoryWatch::new().unwrap();
        let job = watch.job(9, 0).unwrap();
        let reap = crate::job::ReapJob::new().unwrap();
        let mut cmd = std::process::Command::new("cmd")
            .args(["/c", "start /b ping -n 60 127.0.0.1 >nul"])
            .creation_flags(crate::job::CREATE_SUSPENDED)
            .spawn()
            .unwrap();
        reap.adopt(cmd.id()).unwrap();
        job.adopt(cmd.id()).unwrap();
        crate::job::resume(cmd.id()).unwrap();
        assert!(cmd.wait().unwrap().success());
        let deadline = Instant::now() + Duration::from_secs(10);
        while reap.live().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "the ping never showed up");
            std::thread::sleep(Duration::from_millis(25));
        }
        job.terminate().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !reap.live().unwrap().is_empty() {
            assert!(
                Instant::now() < deadline,
                "the orphaned ping outlived its job"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}
