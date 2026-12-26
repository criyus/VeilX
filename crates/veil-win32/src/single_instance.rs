use std::marker::PhantomData;

use tracing::debug;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;

use crate::error::Win32Error;

/// Default named Win32 mutex preventing multiple concurrent VeilX instances.
/// Must match `AppMutex` in `installer/VeilX.iss` verbatim.
pub const VEILX_SINGLE_INSTANCE_MUTEX_NAME: &str = r"Local\VeilX_SingleInstance_Mutex";

const VEILX_MUTEX_WIDE: PCWSTR = w!(r"Local\VeilX_SingleInstance_Mutex");

/// RAII guard owning the named Win32 mutex for single-instance enforcement.
///
/// The mutex handle is automatically closed when this guard is dropped.
pub struct SingleInstanceGuard {
    handle: HANDLE,
    _not_send_sync: PhantomData<*const ()>,
}

impl SingleInstanceGuard {
    /// Acquires the `Local\VeilX_SingleInstance_Mutex` named Win32 mutex.
    ///
    /// Returns `Ok(guard)` if this process is the primary instance, or
    /// `Err(Win32Error::AlreadyRunning)` if another VeilX instance is already running.
    pub fn acquire() -> Result<Self, Win32Error> {
        Self::acquire_pcwstr(VEILX_MUTEX_WIDE, VEILX_SINGLE_INSTANCE_MUTEX_NAME)
    }

    /// Explicitly releases and closes the Win32 mutex handle immediately (e.g. right before
    /// launching the Inno Setup updater so its `AppMutex` check does not block).
    pub fn release(self) {
        drop(self);
    }

    /// Acquires a custom named Win32 mutex (used by unit tests).
    pub fn acquire_named(name: &str) -> Result<Self, Win32Error> {
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        wide.push(0);
        Self::acquire_pcwstr(PCWSTR(wide.as_ptr()), name)
    }

    fn acquire_pcwstr(wide_name: PCWSTR, label: &str) -> Result<Self, Win32Error> {
        // SAFETY: `wide_name` is a valid null-terminated UTF-16 string that outlives `CreateMutexW`.
        let handle = unsafe { CreateMutexW(None, false, wide_name) }.map_err(|source| {
            Win32Error::WindowsApi {
                context: "CreateMutexW",
                source,
            }
        })?;

        // SAFETY: `GetLastError` reads the calling thread's last error immediately after
        // `CreateMutexW` to distinguish opening an existing mutex from creating a fresh one.
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            // SAFETY: `handle` is an open mutex handle returned by `CreateMutexW`; we close it
            // immediately because another VeilX instance already owns the singleton mutex.
            let _ = unsafe { CloseHandle(handle) };
            debug!(mutex = label, "single-instance mutex already held");
            return Err(Win32Error::AlreadyRunning);
        }

        debug!(mutex = label, "acquired single-instance mutex");
        Ok(Self {
            handle,
            _not_send_sync: PhantomData,
        })
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() && !self.handle.0.is_null() {
            // SAFETY: `self.handle` was created by `CreateMutexW` and is closed exactly once on drop.
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_blocks_duplicate_until_dropped() -> Result<(), Win32Error> {
        let unique_name = format!(r"Local\VeilXUnitTestMutex_{}", std::process::id());
        let first = SingleInstanceGuard::acquire_named(&unique_name)?;

        let second = SingleInstanceGuard::acquire_named(&unique_name);
        assert!(matches!(second, Err(Win32Error::AlreadyRunning)));

        drop(first);

        let _reacquired = SingleInstanceGuard::acquire_named(&unique_name)?;
        Ok(())
    }
}
