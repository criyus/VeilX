use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};

use tracing::{debug, trace};
use windows::Win32::Foundation::{
    DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS,
    DV_E_DVASPECT, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED, E_INVALIDARG, E_NOTIMPL, E_POINTER,
    GlobalFree, HGLOBAL, OLE_E_ADVISENOTSUPPORTED, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{
    IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA,
    DATADIR_GET, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY,
    DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_RBUTTON, MODIFIERKEYS_FLAGS};
use windows_core::{implement, BOOL, Error, HRESULT, Ref};

use crate::drop_target::cf_hdrop_formatetc;
use crate::dropfiles::encode_dropfiles_bytes;
use crate::error::ShelfError;

static DEFAULT_DRAGGING_OUT: LazyLock<Arc<AtomicBool>> =
    LazyLock::new(|| Arc::new(AtomicBool::new(false)));

/// Returns the process-default shared `is_dragging_out` flag used when callers invoke
/// [`start_drag_out`] and [`crate::register_drop_target`] without passing an explicit flag.
pub(crate) fn default_dragging_out_flag() -> Arc<AtomicBool> {
    Arc::clone(&DEFAULT_DRAGGING_OUT)
}

/// RAII guard that marks an active self-initiated `DoDragDrop` operation (`true`) and
/// guarantees resetting the flag to `false` on drop, even on early errors or panics.
pub struct DragOutGuard {
    flag: Arc<AtomicBool>,
}

impl DragOutGuard {
    /// Sets `flag` to `true` (`Release`) and returns an RAII guard that resets it on drop.
    pub fn enter(flag: Arc<AtomicBool>) -> Self {
        flag.store(true, Ordering::Release);
        Self { flag }
    }
}

impl Drop for DragOutGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

/// Result of an OLE [`start_drag_out`] (`DoDragDrop`) session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutOutcome {
    /// Target accepted the dragged files with `DROPEFFECT_COPY`.
    DroppedCopy,
    /// Target accepted the dragged files with `DROPEFFECT_MOVE`.
    DroppedMove,
    /// Target accepted the dragged files with `DROPEFFECT_LINK`.
    DroppedLink,
    /// Target accepted the drop with another non-zero effect mask.
    DroppedOther(u32),
    /// User cancelled the drag (Escape / right-click) or dropped on a non-accepting target.
    Cancelled,
}

/// Initiates a native Windows OLE drag-and-drop operation (`DoDragDrop`) carrying `paths`
/// as `CF_HDROP`, automatically suppressing self-drops against [`crate::register_drop_target`].
///
/// MUST be invoked on an STA thread initialized via [`crate::OleStaGuard::init`].
pub fn start_drag_out(paths: &[PathBuf]) -> Result<DragOutOutcome, ShelfError> {
    start_drag_out_with_flag(paths, default_dragging_out_flag())
}

/// Initiates a native Windows OLE `DoDragDrop` operation while raising `is_dragging_out`
/// via [`DragOutGuard`] for the lifetime of the drag so matching drop targets reject self-drops.
///
/// MUST be invoked on an STA thread initialized via [`crate::OleStaGuard::init`].
pub fn start_drag_out_with_flag(
    paths: &[PathBuf],
    is_dragging_out: Arc<AtomicBool>,
) -> Result<DragOutOutcome, ShelfError> {
    if !paths.iter().any(|p| !p.as_os_str().is_empty()) {
        return Err(ShelfError::EmptyDragPaths);
    }

    let _drag_guard = DragOutGuard::enter(is_dragging_out);

    let data_object: IDataObject = FileListDataObject::new(paths.to_vec()).into();
    let drop_source: IDropSource = ShelfDropSource::new().into();
    let allowed_effects = DROPEFFECT_COPY | DROPEFFECT_LINK;
    let mut final_effect = DROPEFFECT_NONE;

    debug!(count = paths.len(), "starting OLE DoDragDrop session");

    // SAFETY: `data_object` and `drop_source` are valid COM interfaces implementing
    // `IDataObject` and `IDropSource`, `final_effect` is a valid mutable `DROPEFFECT`,
    // and the caller guarantees an initialized STA apartment on the current thread.
    let hr = unsafe { DoDragDrop(&data_object, &drop_source, allowed_effects, &mut final_effect) };

    if hr == DRAGDROP_S_DROP {
        let outcome = match final_effect {
            DROPEFFECT_NONE => DragOutOutcome::Cancelled,
            DROPEFFECT_COPY => DragOutOutcome::DroppedCopy,
            DROPEFFECT_MOVE => DragOutOutcome::DroppedMove,
            DROPEFFECT_LINK => DragOutOutcome::DroppedLink,
            other => DragOutOutcome::DroppedOther(other.0),
        };
        debug!(?outcome, "OLE DoDragDrop finished with drop");
        Ok(outcome)
    } else if hr == DRAGDROP_S_CANCEL || hr == S_OK {
        debug!("OLE DoDragDrop cancelled");
        Ok(DragOutOutcome::Cancelled)
    } else if hr.is_err() {
        Err(ShelfError::WindowsApi {
            context: "DoDragDrop",
            source: Error::from(hr),
        })
    } else {
        Ok(DragOutOutcome::Cancelled)
    }
}

/// RAII guard for an owned `HGLOBAL` that calls `GlobalFree` unless ownership is
/// explicitly transferred via [`HGlobalGuard::into_raw`].
struct HGlobalGuard {
    handle: Option<HGLOBAL>,
}

impl HGlobalGuard {
    fn new(handle: HGLOBAL) -> Self {
        Self {
            handle: Some(handle),
        }
    }

    fn raw(&self) -> HGLOBAL {
        self.handle.unwrap_or(HGLOBAL(ptr::null_mut()))
    }

    fn into_raw(mut self) -> HGLOBAL {
        self.handle.take().unwrap_or(HGLOBAL(ptr::null_mut()))
    }
}

impl Drop for HGlobalGuard {
    fn drop(&mut self) {
        if let Some(hmem) = self.handle.take() {
            if !hmem.0.is_null() {
                // SAFETY: `hmem` was allocated by `GlobalAlloc` and ownership was never
                // transferred out of this guard, so freeing it prevents any heap leak.
                // Note: Win32 `GlobalFree` returns NULL on success; we ignore the wrapper result.
                let _ = unsafe { GlobalFree(Some(hmem)) };
            }
        }
    }
}

/// RAII guard guaranteeing a paired `GlobalUnlock` for a locked `HGLOBAL`.
struct GlobalLockGuard {
    handle: HGLOBAL,
    ptr: *mut c_void,
}

impl GlobalLockGuard {
    fn lock(handle: HGLOBAL) -> Result<Self, ShelfError> {
        // SAFETY: `handle` is a valid movable `HGLOBAL` returned by `GlobalAlloc`.
        let ptr = unsafe { GlobalLock(handle) };
        if ptr.is_null() {
            return Err(ShelfError::GlobalLockFailed);
        }
        Ok(Self { handle, ptr })
    }

    const fn as_mut_bytes(&self) -> *mut u8 {
        self.ptr.cast::<u8>()
    }
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        // SAFETY: Pairs with the successful `GlobalLock(self.handle)` above. Win32 returns
        // FALSE (`NO_ERROR`) when lock count drops to zero, which is normal success.
        let _ = unsafe { GlobalUnlock(self.handle) };
    }
}

/// Allocates a movable, zero-initialized `HGLOBAL` containing the `CF_HDROP` `DROPFILES`
/// header and double-null-terminated UTF-16 path payload.
pub(crate) fn allocate_hdrop_hglobal(paths: &[PathBuf]) -> Result<HGLOBAL, ShelfError> {
    let bytes = encode_dropfiles_bytes(paths)?;

    // SAFETY: Allocates `bytes.len()` bytes with `GMEM_MOVEABLE | GMEM_ZEROINIT` as required
    // by Win32 OLE `TYMED_HGLOBAL` clipboard/drag transfers.
    let raw_hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()) }.map_err(
        |source| ShelfError::WindowsApi {
            context: "GlobalAlloc",
            source,
        },
    )?;

    let guard = HGlobalGuard::new(raw_hglobal);
    {
        let locked = GlobalLockGuard::lock(guard.raw())?;
        // SAFETY: `locked.as_mut_bytes()` points to at least `bytes.len()` writable bytes
        // exclusively owned by this fresh allocation, non-overlapping with `bytes`.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), locked.as_mut_bytes(), bytes.len());
        }
    }

    Ok(guard.into_raw())
}

fn validate_hdrop_format(pformatetc: *const FORMATETC) -> HRESULT {
    if pformatetc.is_null() {
        return E_POINTER;
    }

    // SAFETY: Caller verified `pformatetc` is non-null; COM guarantees a valid `FORMATETC`
    // pointer for the duration of `QueryGetData` / `GetData`.
    let fmt = unsafe { &*pformatetc };

    if fmt.cfFormat != CF_HDROP.0 {
        return DV_E_FORMATETC;
    }
    if fmt.dwAspect != DVASPECT_CONTENT.0 {
        return DV_E_DVASPECT;
    }
    if fmt.lindex != -1 {
        return DV_E_LINDEX;
    }
    if (fmt.tymed & TYMED_HGLOBAL.0.cast_unsigned()) == 0 {
        return DV_E_TYMED;
    }

    S_OK
}

#[implement(IDataObject)]
pub(crate) struct FileListDataObject {
    paths: Vec<PathBuf>,
}

impl FileListDataObject {
    pub(crate) fn new(paths: Vec<PathBuf>) -> Self {
        Self { paths }
    }
}

impl IDataObject_Impl for FileListDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows_core::Result<STGMEDIUM> {
        let validation = validate_hdrop_format(pformatetcin);
        if validation != S_OK {
            return Err(Error::from(validation));
        }

        let hglobal = allocate_hdrop_hglobal(&self.paths).map_err(|err| {
            trace!(error = %err, "failed to allocate CF_HDROP HGLOBAL in IDataObject::GetData");
            Error::from(DV_E_FORMATETC)
        })?;

        // Ownership of `hglobal` transfers to the caller (`pUnkForRelease = None`),
        // which releases it via `ReleaseStgMedium`.
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0.cast_unsigned(),
            u: STGMEDIUM_0 { hGlobal: hglobal },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *mut STGMEDIUM,
    ) -> windows_core::Result<()> {
        Err(Error::from(E_NOTIMPL))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        validate_hdrop_format(pformatetc)
    }

    fn GetCanonicalFormatEtc(
        &self,
        pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        if pformatetcout.is_null() {
            return E_POINTER;
        }
        if !pformatectin.is_null() {
            // SAFETY: Both pointers were validated non-null and belong to the COM call frame.
            unsafe {
                let mut canonical = *pformatectin;
                canonical.ptd = ptr::null_mut();
                *pformatetcout = canonical;
            }
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *const STGMEDIUM,
        _frelease: BOOL,
    ) -> windows_core::Result<()> {
        Err(Error::from(E_NOTIMPL))
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> windows_core::Result<IEnumFORMATETC> {
        if dwdirection == DATADIR_GET.0.cast_unsigned() {
            Ok(FormatEtcEnumerator::new(vec![cf_hdrop_formatetc()], 0).into())
        } else {
            Err(Error::from(E_NOTIMPL))
        }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Ref<IAdviseSink>,
    ) -> windows_core::Result<u32> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> windows_core::Result<()> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn EnumDAdvise(&self) -> windows_core::Result<IEnumSTATDATA> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }
}

#[implement(IEnumFORMATETC)]
struct FormatEtcEnumerator {
    formats: Vec<FORMATETC>,
    index: AtomicUsize,
}

impl FormatEtcEnumerator {
    fn new(formats: Vec<FORMATETC>, initial_index: usize) -> Self {
        Self {
            formats,
            index: AtomicUsize::new(initial_index),
        }
    }
}

impl IEnumFORMATETC_Impl for FormatEtcEnumerator_Impl {
    fn Next(&self, celt: u32, rgelt: *mut FORMATETC, pceltfetched: *mut u32) -> HRESULT {
        if celt == 0 {
            if !pceltfetched.is_null() {
                // SAFETY: Non-null caller-supplied output counter.
                unsafe {
                    *pceltfetched = 0;
                }
            }
            return S_OK;
        }
        if rgelt.is_null() {
            return E_POINTER;
        }
        if celt > 1 && pceltfetched.is_null() {
            return E_INVALIDARG;
        }

        let requested = usize::try_from(celt).unwrap_or(0);
        let current = self.index.load(Ordering::Relaxed);
        let available = self.formats.len().saturating_sub(current);
        let to_copy = requested.min(available);

        for offset in 0..to_copy {
            let item = self.formats[current + offset];
            // SAFETY: COM guarantees `rgelt` points to an array of at least `celt` `FORMATETC`
            // entries, and `offset < to_copy <= celt`.
            unsafe {
                ptr::write(rgelt.add(offset), item);
            }
        }

        self.index.store(current + to_copy, Ordering::Relaxed);

        if !pceltfetched.is_null() {
            let fetched_u32 = u32::try_from(to_copy).unwrap_or(u32::MAX);
            // SAFETY: Non-null caller-supplied output counter.
            unsafe {
                *pceltfetched = fetched_u32;
            }
        }

        if to_copy == requested {
            S_OK
        } else {
            S_FALSE
        }
    }

    fn Skip(&self, celt: u32) -> windows_core::Result<()> {
        let step = usize::try_from(celt).unwrap_or(usize::MAX);
        let current = self.index.load(Ordering::Relaxed);
        let next = current.saturating_add(step);
        if next <= self.formats.len() {
            self.index.store(next, Ordering::Relaxed);
            Ok(())
        } else {
            self.index.store(self.formats.len(), Ordering::Relaxed);
            Err(Error::from(S_FALSE))
        }
    }

    fn Reset(&self) -> windows_core::Result<()> {
        self.index.store(0, Ordering::Relaxed);
        Ok(())
    }

    fn Clone(&self) -> windows_core::Result<IEnumFORMATETC> {
        let current = self.index.load(Ordering::Relaxed);
        Ok(FormatEtcEnumerator::new(self.formats.clone(), current).into())
    }
}

#[implement(IDropSource)]
pub(crate) struct ShelfDropSource;

impl ShelfDropSource {
    pub(crate) const fn new() -> Self {
        Self
    }
}

impl IDropSource_Impl for ShelfDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: BOOL,
        grfkeystate: MODIFIERKEYS_FLAGS,
    ) -> HRESULT {
        if fescapepressed.as_bool() || (grfkeystate.0 & MK_RBUTTON.0) != 0 {
            return DRAGDROP_S_CANCEL;
        }
        if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Ole::ReleaseStgMedium;

    use super::*;
    use crate::dropfiles::decode_dropfiles_bytes;

    #[test]
    fn data_object_serves_valid_cf_hdrop_and_enumerates_format() -> Result<(), ShelfError> {
        let paths = vec![
            PathBuf::from(r"C:\Temp\first.txt"),
            PathBuf::from(r"C:\Temp\second.png"),
        ];
        let data_obj: IDataObject = FileListDataObject::new(paths.clone()).into();
        let format = cf_hdrop_formatetc();

        // SAFETY: `data_obj` is a valid in-process COM object and `format` is valid.
        assert!(unsafe { data_obj.QueryGetData(&format) }.is_ok());

        // SAFETY: `GetData` returns an owned `STGMEDIUM` which we release via `ReleaseStgMedium`.
        let mut medium = unsafe { data_obj.GetData(&format) }.map_err(|source| {
            ShelfError::WindowsApi {
                context: "IDataObject::GetData",
                source,
            }
        })?;

        assert_eq!(medium.tymed, TYMED_HGLOBAL.0.cast_unsigned());
        // SAFETY: `tymed == TYMED_HGLOBAL` guarantees `medium.u.hGlobal` is valid.
        let hglobal = unsafe { medium.u.hGlobal };
        let expected_len = encode_dropfiles_bytes(&paths)?.len();

        let decoded = {
            let locked = GlobalLockGuard::lock(hglobal)?;
            // SAFETY: `allocate_hdrop_hglobal` wrote `expected_len` bytes into this `HGLOBAL`.
            let slice = unsafe { std::slice::from_raw_parts(locked.as_mut_bytes(), expected_len) };
            decode_dropfiles_bytes(slice)
        };

        // SAFETY: Release the `STGMEDIUM` returned by `GetData` after unlocking `hglobal`.
        unsafe {
            ReleaseStgMedium(&mut medium);
        }

        assert_eq!(decoded, Some(paths));

        // Verify IEnumFORMATETC yields CF_HDROP once, then S_FALSE.
        // SAFETY: `EnumFormatEtc(DATADIR_GET)` returns a valid COM enumerator.
        let enumerator = unsafe { data_obj.EnumFormatEtc(DATADIR_GET.0.cast_unsigned()) }.map_err(
            |source| ShelfError::WindowsApi {
                context: "IDataObject::EnumFormatEtc",
                source,
            },
        )?;

        let mut fetched_fmt = [FORMATETC::default(); 2];
        let mut fetched_count = 0u32;
        // SAFETY: `fetched_fmt` holds 2 elements and `fetched_count` is a valid out-pointer.
        let hr = unsafe { enumerator.Next(&mut fetched_fmt, Some(&mut fetched_count)) };
        assert_eq!(hr, S_FALSE);
        assert_eq!(fetched_count, 1);
        assert_eq!(fetched_fmt[0].cfFormat, CF_HDROP.0);
        Ok(())
    }

    #[test]
    fn drop_source_handles_continue_drop_and_cancel_states() {
        let source: IDropSource = ShelfDropSource::new().into();

        // SAFETY: In-process COM calls on `IDropSource` with pure value arguments.
        unsafe {
            assert_eq!(source.QueryContinueDrag(false, MK_LBUTTON), S_OK);
            assert_eq!(
                source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                DRAGDROP_S_DROP
            );
            assert_eq!(source.QueryContinueDrag(true, MK_LBUTTON), DRAGDROP_S_CANCEL);
            assert_eq!(
                source.QueryContinueDrag(false, MK_LBUTTON | MK_RBUTTON),
                DRAGDROP_S_CANCEL
            );
            assert_eq!(
                source.GiveFeedback(DROPEFFECT_COPY),
                DRAGDROP_S_USEDEFAULTCURSORS
            );
        }
    }

    #[test]
    fn drag_out_guard_sets_and_resets_flag_on_drop() {
        let flag = Arc::new(AtomicBool::new(false));
        assert!(!flag.load(Ordering::Acquire));

        {
            let _guard = DragOutGuard::enter(Arc::clone(&flag));
            assert!(flag.load(Ordering::Acquire));
        }

        assert!(!flag.load(Ordering::Acquire));
    }

    #[test]
    fn drag_out_guard_resets_flag_on_panic_unwind() {
        let flag = Arc::new(AtomicBool::new(false));
        let flag_for_panic = Arc::clone(&flag);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = DragOutGuard::enter(Arc::clone(&flag_for_panic));
            assert!(flag_for_panic.load(Ordering::Acquire));
            panic!("simulated DoDragDrop unwind");
        }));

        assert!(result.is_err());
        assert!(!flag.load(Ordering::Acquire));
    }
}
