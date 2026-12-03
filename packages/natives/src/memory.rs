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
//! Unix: not capped (a cgroup is not reliably available to a user daemon);
//! jobs exist so callers need no platform `if`, and never report a hit.

use super::NativeError;
use std::sync::{Arc, Mutex};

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
    /// `LimitHit::within`. A job leaves before its handle closes.
    #[cfg(windows)]
    jobs: Mutex<std::collections::HashMap<u64, usize>>,
    /// The outer job handle (as `usize`) of each nested job, by key: every
    /// process joining it gets a handle to the outer job
    /// ([`MemoryWatch::nested_job`]). Leaves with its job, as `jobs`.
    #[cfg(windows)]
    keep: Mutex<std::collections::HashMap<u64, usize>>,
    /// The last flush the watch thread reached (`MemoryJob::settle`) and
    /// the last one asked for.
    #[cfg(windows)]
    flushed: (Mutex<u64>, std::sync::Condvar),
    #[cfg(windows)]
    flushes: std::sync::atomic::AtomicU64,
    /// Test seam: while true, the watch thread waits before reading a hit.
    #[cfg(all(windows, test))]
    held: (Mutex<bool>, std::sync::Condvar),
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
            flushed: Default::default(),
            flushes: Default::default(),
            #[cfg(test)]
            held: Default::default(),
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
                watch: Arc::downgrade(&self.shared),
                outer: None,
            };
            if let Ok(mut jobs) = self.shared.jobs.lock() {
                jobs.insert(key, raw(&job.job) as usize);
            }
            let port = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
                CompletionKey: key as usize as *mut _,
                CompletionPort: raw(&self.shared.port),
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

    /// Test seam: make the watch thread wait (`true`) before it reads the
    /// next hit, as a thread starved on a busy machine would, until `false`.
    #[cfg(all(windows, test))]
    pub(crate) fn hold_hits(&self, hold: bool) {
        let (held, release) = &self.shared.held;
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
fn watch(shared: &Shared) {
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
            MSG_NEW_PROCESS => join(shared, &mut members, key, pid),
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
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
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
        jobs.get(&key).is_some_and(|job| {
            let mut inside = 0;
            // SAFETY: the job handle stays open while the registry lock is
            // held; the process handle is owned.
            unsafe { IsProcessInJob(raw(&process), *job as _, &mut inside) != 0 && inside != 0 }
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
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    let Ok(jobs) = shared.jobs.lock() else {
        return Vec::new();
    };
    // SAFETY: the job handles stay open while the registry lock is held (a
    // job leaves the registry before its handle closes).
    let mut within: Vec<u64> = jobs
        .iter()
        .filter(|(key, _)| **key != hit_key)
        .filter(|(_, job)| unsafe {
            let mut inside = 0;
            IsProcessInJob(raw(process), **job as _, &mut inside) != 0 && inside != 0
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
                if jobs.get(&self.key) == Some(&(raw(&self.job) as usize)) {
                    jobs.remove(&self.key);
                    if let Ok(mut keep) = shared.keep.lock() {
                        keep.remove(&self.key);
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

/// Fill in what the watch thread cannot know: the cap, and a peak when the
/// process was gone before it could be read.
pub fn complete_hit(mut hit: LimitHit, job: &MemoryJob) -> LimitHit {
    if let Ok(memory) = job.memory() {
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
