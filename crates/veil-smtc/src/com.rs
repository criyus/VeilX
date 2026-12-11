use tracing::debug;
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use crate::error::SmtcError;

/// RAII guard that initializes COM in Multi-Threaded Apartment (MTA) mode for the
/// current thread and guarantees matching `CoUninitialize` on drop.
pub struct ComMtaGuard {
    should_uninit: bool,
}

impl ComMtaGuard {
    /// Initializes COM with `COINIT_MULTITHREADED` on the calling thread.
    pub fn init() -> Result<Self, SmtcError> {
        // SAFETY: `CoInitializeEx` is called with `None` reserved pointer and
        // `COINIT_MULTITHREADED` on a dedicated worker thread; the returned `HRESULT`
        // is inspected before tracking whether `CoUninitialize` must run on drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };

        if hr == S_OK || hr == S_FALSE {
            debug!(hresult = ?hr, "COM MTA initialized for SMTC worker thread");
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Err(SmtcError::ComApartmentMismatch)
        } else {
            Err(SmtcError::ComInit(windows::core::Error::from(hr)))
        }
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Matches the successful `CoInitializeEx` call on the same thread;
            // callers drop all thread-owned WinRT/COM interfaces before this guard drops.
            unsafe {
                CoUninitialize();
            }
            debug!("COM MTA uninitialized for SMTC worker thread");
        }
    }
}
