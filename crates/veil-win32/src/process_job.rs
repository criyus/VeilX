//! Windows Job Object guard ensuring child helper processes (such as `whisper-server.exe`)
//! are terminated immediately by the kernel whenever the guard is dropped or `VeilX.exe` exits
//! or crashes (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).

use std::ffi::c_void;
use std::mem::size_of;
use std::process::Child;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Memory::{
    SetProcessWorkingSetSizeEx, SETPROCESSWORKINGSETSIZEEX_FLAGS,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};

use crate::error::Win32Error;

/// RAII wrapper around an anonymous Windows Job Object configured with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
///
/// Any child process assigned to this guard is guaranteed by Windows to be terminated
/// immediately when either [`JobGuard`] is dropped or the parent `VeilX.exe` process exits
/// unexpectedly.
#[derive(Debug)]
pub struct JobGuard {
    /// Stored as `isize` so `JobGuard` is naturally `Send + Sync` without `unsafe impl`.
    raw_handle: isize,
}

impl JobGuard {
    /// Creates a new anonymous Windows Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    pub fn new() -> Result<Self, Win32Error> {
        // SAFETY: `CreateJobObjectW` with default security attributes (`None`) and an anonymous
        // name (`PCWSTR::null()`) is safe to invoke from any thread and returns an owned kernel
        // handle on success.
        let handle = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(|source| {
            Win32Error::WindowsApi {
                context: "CreateJobObjectW",
                source,
            }
        })?;

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        let info_len = u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).unwrap_or(0);

        // SAFETY: `handle` is a valid job object handle returned by `CreateJobObjectW`, and
        // `info` is a properly initialized `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` struct whose
        // exact byte size is passed in `info_len`.
        let set_res = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                info_len,
            )
        };

        if let Err(source) = set_res {
            // SAFETY: `handle` is owned by this function and has not been closed yet.
            let _ = unsafe { CloseHandle(handle) };
            return Err(Win32Error::WindowsApi {
                context: "SetInformationJobObject(KILL_ON_JOB_CLOSE)",
                source,
            });
        }

        Ok(Self {
            raw_handle: handle.0 as isize,
        })
    }

    /// Creates a [`JobGuard`] and immediately assigns `child` to it.
    pub fn for_child(child: &Child) -> Result<Self, Win32Error> {
        let guard = Self::new()?;
        guard.assign_child(child)?;
        Ok(guard)
    }

    /// Assigns an active [`std::process::Child`] to this job object.
    pub fn assign_child(&self, child: &Child) -> Result<(), Win32Error> {
        self.assign_pid(child.id())
    }

    /// Assigns a process by PID to this job object.
    pub fn assign_pid(&self, pid: u32) -> Result<(), Win32Error> {
        // SAFETY: `OpenProcess` with `PROCESS_SET_QUOTA | PROCESS_TERMINATE` requests the exact
        // minimum permissions required by `AssignProcessToJobObject` and returns an owned handle.
        let proc_handle = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) }
            .map_err(|source| Win32Error::WindowsApi {
                context: "OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE)",
                source,
            })?;

        let job_handle = HANDLE(self.raw_handle as *mut c_void);

        // SAFETY: Both `job_handle` (owned by `self` until `Drop`) and `proc_handle` (just opened
        // with `PROCESS_SET_QUOTA | PROCESS_TERMINATE`) are valid kernel handles.
        let assign_res = unsafe { AssignProcessToJobObject(job_handle, proc_handle) };

        // SAFETY: `proc_handle` is owned locally and must be closed regardless of assignment result.
        let _ = unsafe { CloseHandle(proc_handle) };

        assign_res.map_err(|source| Win32Error::WindowsApi {
            context: "AssignProcessToJobObject",
            source,
        })
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if self.raw_handle != 0 {
            let handle = HANDLE(self.raw_handle as *mut c_void);
            self.raw_handle = 0;
            // SAFETY: `handle` was created by `CreateJobObjectW` and owned exclusively by `self`.
            // Closing it releases the job object and instructs Windows to terminate any still-running
            // assigned child processes (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
            let _ = unsafe { CloseHandle(handle) };
        }
    }
}

/// Hints Windows to trim unused pages from the current process working set (e.g. right after
/// lazily dropping `SettingsWindow` and its Skia/WGPU surfaces) so idle RAM falls promptly.
pub fn trim_process_working_set() {
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle that is always valid for the lifetime of
    // this process and must not be closed. Passing `(usize::MAX, usize::MAX)` with zero flags to
    // `SetProcessWorkingSetSizeEx` is the documented Win32 call to trim the working set safely.
    unsafe {
        let current = GetCurrentProcess();
        let _ = SetProcessWorkingSetSizeEx(
            current,
            usize::MAX,
            usize::MAX,
            SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[test]
    fn job_guard_creates_and_drops_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let guard = JobGuard::new()?;
        drop(guard);
        Ok(())
    }

    #[test]
    fn job_guard_terminates_assigned_child_on_drop() -> Result<(), Box<dyn std::error::Error>> {
        let mut child = Command::new("cmd.exe")
            .args(["/C", "ping", "-n", "20", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;

        let guard = JobGuard::for_child(&child)?;
        drop(guard);

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut exited = false;
        while Instant::now() < deadline {
            if child.try_wait()?.is_some() {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if !exited {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(
            exited,
            "child assigned to JobGuard must exit promptly when JobGuard is dropped"
        );
        Ok(())
    }
}
