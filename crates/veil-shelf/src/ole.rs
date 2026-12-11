use std::marker::PhantomData;

use tracing::debug;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};

use crate::error::ShelfError;

/// Thread-affine RAII guard that initializes OLE in Single-Threaded Apartment (STA)
/// mode via `OleInitialize` and guarantees matching `OleUninitialize` on drop.
///
/// Both `RegisterDragDrop` and `DoDragDrop` MUST run on the STA thread that owns
/// the target `HWND`. Because `OleUninitialize` must execute on the same thread as
/// `OleInitialize`, this guard is intentionally `!Send` and `!Sync`.
pub struct OleStaGuard {
    should_uninit: bool,
    _not_send_sync: PhantomData<*const ()>,
}

impl OleStaGuard {
    /// Initializes OLE STA on the calling thread.
    pub fn init() -> Result<Self, ShelfError> {
        // SAFETY: `OleInitialize(None)` initializes the OLE/COM STA apartment on the
        // calling thread; `Ok(())` covers both `S_OK` and `S_FALSE`, both of which
        // increment the per-thread OLE refcount and require a paired `OleUninitialize`.
        match unsafe { OleInitialize(None) } {
            Ok(()) => {
                debug!("OLE STA initialized on window thread");
                Ok(Self {
                    should_uninit: true,
                    _not_send_sync: PhantomData,
                })
            }
            Err(err) if err.code() == RPC_E_CHANGED_MODE => Err(ShelfError::ApartmentMismatch),
            Err(err) => Err(ShelfError::OleInit(err)),
        }
    }
}

impl Drop for OleStaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Matches the successful `OleInitialize(None)` on this exact STA thread
            // (`!Send + !Sync`). Callers must revoke drop targets and drop COM pointers
            // prior to dropping this guard.
            unsafe {
                OleUninitialize();
            }
            debug!("OLE STA uninitialized on window thread");
        }
    }
}
