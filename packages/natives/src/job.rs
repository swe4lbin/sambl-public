//! Reaping job: every process adopted into it, and everything those spawn,
//! dies when the job is terminated or its owner goes away. Test daemons put
//! each agent they launch into one so no child outlives its test.
//!
//! Windows: a Job Object with `KILL_ON_JOB_CLOSE`. Closing the last handle,
//! including when the owning process exits or crashes, kills the members.
//! Unix: the adopted children lead their own process group (the PTY child
//! calls `setsid`); terminating kills each group. A crashed owner leaves
//! them running, which the Windows job does not.

use super::NativeError;
use std::time::{Duration, Instant};

pub struct ReapJob {
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
    #[cfg(unix)]
    groups: std::sync::Mutex<Vec<u32>>,
}

impl ReapJob {
    #[cfg(windows)]
    pub fn new() -> Result<Self, NativeError> {
        Ok(Self {
            job: kill_on_close_job()?,
        })
    }

    #[cfg(unix)]
    pub fn new() -> Result<Self, NativeError> {
        Ok(Self {
            groups: std::sync::Mutex::new(Vec::new()),
        })
    }

    /// Put `pid` (and its future children) in the job.
    #[cfg(windows)]
    pub fn adopt(&self, pid: u32) -> Result<(), NativeError> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::FALSE;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };
        // SAFETY: the process handle is owned and closed on return.
        unsafe {
            let proc = OpenProcess(PROCESS_TERMINATE | PROCESS_SET_QUOTA, FALSE, pid);
            if proc.is_null() {
                return Err(io_err("OpenProcess"));
            }
            let proc = OwnedHandle::from_raw_handle(proc as _);
            if AssignProcessToJobObject(raw(&self.job), raw(&proc)) == FALSE {
                return Err(io_err("AssignProcessToJobObject"));
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn adopt(&self, pid: u32) -> Result<(), NativeError> {
        self.groups
            .lock()
            .map_err(|_| NativeError::Io(std::io::Error::other("reap job poisoned")))?
            .push(pid);
        Ok(())
    }

    #[cfg(windows)]
    pub(crate) fn handle(&self) -> windows_sys::Win32::Foundation::HANDLE {
        raw(&self.job)
    }

    /// Processes of the job that are still running.
    #[cfg(windows)]
    pub fn live(&self) -> Result<Vec<u32>, NativeError> {
        use windows_sys::Win32::Foundation::FALSE;
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicProcessIdList, QueryInformationJobObject,
        };
        // JOBOBJECT_BASIC_PROCESS_ID_LIST: two u32 counts, then usize ids.
        const IDS: usize = 1024;
        let mut buffer = vec![0usize; IDS + 1];
        // SAFETY: the buffer is large enough for the header plus IDS ids
        // and is only read up to the count the call reports.
        unsafe {
            let rc = QueryInformationJobObject(
                raw(&self.job),
                JobObjectBasicProcessIdList,
                buffer.as_mut_ptr() as *mut _,
                (buffer.len() * std::mem::size_of::<usize>()) as u32,
                std::ptr::null_mut(),
            );
            if rc == FALSE {
                return Err(io_err("QueryInformationJobObject"));
            }
            let listed = *(buffer.as_ptr() as *const u32).add(1) as usize;
            Ok(buffer[1..=listed.min(IDS)]
                .iter()
                .map(|&pid| pid as u32)
                .collect())
        }
    }

    /// Adopted process groups that still have a member (zombies count
    /// until their parent waits for them).
    #[cfg(unix)]
    pub fn live(&self) -> Result<Vec<u32>, NativeError> {
        let groups = self
            .groups
            .lock()
            .map_err(|_| NativeError::Io(std::io::Error::other("reap job poisoned")))?;
        Ok(groups
            .iter()
            .copied()
            .filter(|&pid| unsafe { libc::kill(-(pid as libc::pid_t), 0) } == 0)
            .collect())
    }

    /// Peak commit of all its members at once since it was made, in bytes
    /// (Windows accounts it for every job); `None` off Windows or when
    /// Windows does not say.
    #[cfg(windows)]
    pub fn peak_commit(&self) -> Option<u64> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectExtendedLimitInformation, QueryInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        };
        // SAFETY: plain-data out-parameter of the queried size.
        unsafe {
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            (QueryInformationJobObject(
                raw(&self.job),
                JobObjectExtendedLimitInformation,
                &mut limits as *mut _ as *mut _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            ) != 0)
                .then_some(limits.PeakJobMemoryUsed as u64)
        }
    }

    #[cfg(unix)]
    pub fn peak_commit(&self) -> Option<u64> {
        None
    }

    /// Kill every member now.
    #[cfg(windows)]
    pub fn terminate(&self) -> Result<(), NativeError> {
        use windows_sys::Win32::Foundation::FALSE;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: terminating the job this struct owns.
        if unsafe { TerminateJobObject(raw(&self.job), 1) } == FALSE {
            return Err(io_err("TerminateJobObject"));
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn terminate(&self) -> Result<(), NativeError> {
        for pid in self.live()? {
            unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
        }
        Ok(())
    }

    /// Wait for adopted children of this process that already exited, so
    /// their zombies stop counting as live.
    #[cfg(unix)]
    fn collect_zombies(&self) {
        if let Ok(groups) = self.groups.lock() {
            for &pid in groups.iter() {
                unsafe { libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), libc::WNOHANG) };
            }
        }
    }

    /// Terminate, then wait up to `within` for the members to go away.
    /// Returns the ones still running. `between` runs on every poll, so a
    /// caller can reap its own zombies.
    pub fn reap(
        &self,
        within: Duration,
        mut between: impl FnMut(),
    ) -> Result<Vec<u32>, NativeError> {
        self.terminate()?;
        let deadline = Instant::now() + within;
        loop {
            between();
            #[cfg(unix)]
            self.collect_zombies();
            let live = self.live()?;
            if live.is_empty() || Instant::now() >= deadline {
                return Ok(live);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// `CREATE_SUSPENDED`, for `CommandExt::creation_flags`: a command
/// started with it runs nothing until [`resume`], so it can join a job
/// first and none of its children can start outside it.
#[cfg(windows)]
pub const CREATE_SUSPENDED: u32 = windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

/// Let a process started with [`CREATE_SUSPENDED`] run: resume its
/// threads (a new process has one).
#[cfg(windows)]
pub fn resume(pid: u32) -> Result<(), NativeError> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    let mut resumed = 0;
    // SAFETY: the snapshot and thread handles are owned and closed on
    // return; the entry is plain data with its size set.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Err(io_err("CreateToolhelp32Snapshot"));
        }
        let snap = OwnedHandle::from_raw_handle(snap as _);
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(raw(&snap), &mut entry) != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if thread.is_null() {
                    return Err(io_err("OpenThread"));
                }
                let thread = OwnedHandle::from_raw_handle(thread as _);
                if ResumeThread(raw(&thread)) == u32::MAX {
                    return Err(io_err("ResumeThread"));
                }
                resumed += 1;
            }
            more = Thread32Next(raw(&snap), &mut entry) != 0;
        }
    }
    if resumed == 0 {
        return Err(NativeError::Io(std::io::Error::other(format!(
            "no thread of process {pid} to resume"
        ))));
    }
    Ok(())
}

/// A new anonymous job whose members die when its last handle closes.
#[cfg(windows)]
fn kill_on_close_job() -> Result<std::os::windows::io::OwnedHandle, NativeError> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    // SAFETY: anonymous job creation; the handle is owned right away.
    let job = unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(io_err("CreateJobObjectW"));
        }
        OwnedHandle::from_raw_handle(job as _)
    };
    set_limit_flags(&job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
    Ok(job)
}

#[cfg(windows)]
fn set_limit_flags(job: &std::os::windows::io::OwnedHandle, flags: u32) -> Result<(), NativeError> {
    use windows_sys::Win32::Foundation::FALSE;
    use windows_sys::Win32::System::JobObjects::{
        JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    };
    // SAFETY: a limit update on a live job handle; the struct is plain
    // data, zeroed then filled.
    unsafe {
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = flags;
        let rc = SetInformationJobObject(
            raw(job),
            JobObjectExtendedLimitInformation,
            &limits as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if rc == FALSE {
            return Err(io_err("SetInformationJobObject"));
        }
    }
    Ok(())
}

/// Kills a child created suspended if its launcher dies before resuming it.
///
/// A suspended process runs nothing, so it never sees its console close: a
/// daemon that died between `CreateProcessW` and `ResumeThread` would leave
/// it suspended for good, holding its working folder. The child joins this
/// job last (so it is the innermost one) while suspended, with
/// `KILL_ON_JOB_CLOSE` armed; once the child runs, `disarm` clears it, so a
/// running pane never dies with the daemon's handle (see `memory`).
#[cfg(windows)]
pub(crate) struct LaunchGuard {
    job: std::os::windows::io::OwnedHandle,
}

#[cfg(windows)]
impl LaunchGuard {
    pub(crate) fn new() -> Result<Self, NativeError> {
        Ok(Self {
            job: kill_on_close_job()?,
        })
    }

    pub(crate) fn handle(&self) -> windows_sys::Win32::Foundation::HANDLE {
        raw(&self.job)
    }

    /// The child runs: closing the guard no longer kills it.
    pub(crate) fn disarm(self) -> Result<(), NativeError> {
        set_limit_flags(&self.job, 0)
    }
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dropping_the_job_kills_its_members() {
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "ping -n 60 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        let job = ReapJob::new().unwrap();
        job.adopt(child.id()).unwrap();
        // cmd plus the ping it started.
        let deadline = Instant::now() + Duration::from_secs(5);
        while job.live().unwrap().len() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(job.live().unwrap().contains(&child.id()));
        drop(job);
        let deadline = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "job close did not kill cmd");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn the_job_tells_the_peak_commit_of_its_members() {
        let mut child = ping();
        let job = ReapJob::new().unwrap();
        job.adopt(child.id()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while job.live().unwrap().len() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        // cmd and ping commit something, and it stays the peak once they end.
        let peak = job.peak_commit().expect("a peak");
        assert!(peak > 0);
        job.terminate().unwrap();
        let _ = child.wait();
        assert!(job.peak_commit().unwrap() >= peak);
    }

    fn ping() -> std::process::Child {
        std::process::Command::new("cmd")
            .args(["/c", "ping -n 60 127.0.0.1 >nul"])
            .spawn()
            .unwrap()
    }

    fn join(guard: &LaunchGuard, child: &std::process::Child) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        // SAFETY: both handles are live for the call.
        let rc = unsafe { AssignProcessToJobObject(guard.handle(), child.as_raw_handle() as _) };
        assert_ne!(rc, 0, "{}", std::io::Error::last_os_error());
    }

    #[test]
    fn an_armed_launch_guard_kills_its_child_when_closed() {
        let mut child = ping();
        let guard = LaunchGuard::new().unwrap();
        join(&guard, &child);
        // The launcher died before `disarm`: its handle closes.
        drop(guard);
        let deadline = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            assert!(
                Instant::now() < deadline,
                "closing an armed guard did not kill cmd"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn a_disarmed_launch_guard_leaves_its_child_running() {
        use std::io::{Read, Write};
        use std::process::Stdio;
        // Echoes stdin to stdout until stdin closes.
        let mut child = std::process::Command::new("findstr")
            .arg("^")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let outer = ReapJob::new().unwrap();
        outer.adopt(child.id()).unwrap();
        // Joined last, nested inside the job above, as under the pane jobs.
        let guard = LaunchGuard::new().unwrap();
        join(&guard, &child);
        guard.disarm().unwrap();
        // Alive after the disarm: it still takes input and answers, and
        // exits on its own with 0 rather than killed.
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"alive\r\n").unwrap();
        drop(stdin);
        let mut out = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        assert_eq!(out.trim(), "alive", "a disarmed guard killed its child");
        assert!(child.wait().unwrap().success());
        assert!(outer
            .reap(Duration::from_secs(5), || {})
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_suspended_command_starts_nothing_until_resumed_in_its_job() {
        use std::os::windows::process::CommandExt;
        let scratch = crate::scratch::TempGuard::unique("suspended");
        let marker = scratch.join("ran");
        // Writes the marker, then starts a ping that outlives it.
        let mut child = std::process::Command::new("cmd")
            .args([
                "/c",
                &format!(
                    "echo x>{} & start /b ping -n 60 127.0.0.1 >nul",
                    marker.display()
                ),
            ])
            .creation_flags(CREATE_SUSPENDED)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!marker.exists(), "a suspended command ran");
        let job = ReapJob::new().unwrap();
        job.adopt(child.id()).unwrap();
        resume(child.id()).unwrap();
        assert!(child.wait().unwrap().success());
        assert!(marker.exists(), "the resumed command never ran");
        // Its child started inside the job, so the job reaps it.
        let deadline = Instant::now() + Duration::from_secs(10);
        while job.live().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "the ping never showed up");
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(job.reap(Duration::from_secs(5), || {}).unwrap().is_empty());
    }

    #[test]
    fn reap_reports_no_survivors() {
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "ping -n 60 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        let job = ReapJob::new().unwrap();
        job.adopt(child.id()).unwrap();
        assert!(job.reap(Duration::from_secs(5), || {}).unwrap().is_empty());
        assert!(child.wait().is_ok());
    }
}
