use std::ffi::c_void;
use std::marker::PhantomData;

use tracing::debug;
use windows::core::PWSTR;
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPVARIANT};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
};

use crate::error::AudioError;

/// Thread-affine RAII guard managing COM Multi-Threaded Apartment (MTA) lifetime
/// for the dedicated Windows Core Audio worker thread.
pub(crate) struct ComMtaGuard {
    should_uninitialize: bool,
    _not_send_sync: PhantomData<*const ()>,
}

impl ComMtaGuard {
    /// Initializes COM MTA (`COINIT_MULTITHREADED`) on the calling thread.
    pub(crate) fn init() -> Result<Self, AudioError> {
        // SAFETY: `CoInitializeEx(None, COINIT_MULTITHREADED)` initializes COM MTA for the
        // current thread; `CoUninitialize` is paired in `Drop` when `S_OK` or `S_FALSE`.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            debug!("initialized COM MTA for Core Audio worker thread");
            Ok(Self {
                should_uninitialize: true,
                _not_send_sync: PhantomData,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            debug!("COM already initialized with different concurrency mode on audio thread");
            Ok(Self {
                should_uninitialize: false,
                _not_send_sync: PhantomData,
            })
        } else {
            Err(AudioError::ComInit(windows::core::Error::from_hresult(hr)))
        }
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.should_uninitialize {
            // SAFETY: Matches the successful `CoInitializeEx` on this exact thread. All COM
            // interfaces (`ActiveEndpoint`, `EnumeratorSubscription`) are dropped before this guard.
            unsafe {
                CoUninitialize();
            }
            debug!("uninitialized COM MTA on Core Audio worker thread");
        }
    }
}

/// RAII wrapper ensuring a Win32 `PROPVARIANT` returned by `IPropertyStore::GetValue`
/// is always freed via `PropVariantClear` on scope exit.
pub(crate) struct PropVariantGuard(pub(crate) PROPVARIANT);

impl Drop for PropVariantGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an owned `PROPVARIANT` allocated by `IPropertyStore::GetValue`
        // and cleared exactly once via `PropVariantClear`.
        let _ = unsafe { PropVariantClear(&mut self.0) };
    }
}

/// RAII wrapper ensuring a `PWSTR` allocated by COM (`IMMDevice::GetId`) is always freed
/// via `CoTaskMemFree` on scope exit.
pub(crate) struct CoTaskMemStrGuard(pub(crate) PWSTR);

impl Drop for CoTaskMemStrGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated on the COM task allocator by `IMMDevice::GetId`
            // and is freed exactly once on drop.
            unsafe {
                CoTaskMemFree(Some(self.0 .0.cast::<c_void>()));
            }
        }
    }
}
