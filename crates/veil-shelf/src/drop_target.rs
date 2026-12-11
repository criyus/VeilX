use std::ffi::{c_void, OsString};
use std::marker::PhantomData;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use veil_core::{IslandEvent, ShelfItem};
use tokio::sync::mpsc;
use tracing::{debug, trace, warn};
use windows::Win32::Foundation::{DRAGDROP_E_ALREADYREGISTERED, HWND, POINTL};
use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop, CF_HDROP,
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows_core::{implement, Ref};

use crate::drag_out::default_dragging_out_flag;
use crate::error::ShelfError;

const DRAG_QUERY_FILE_COUNT: u32 = 0xFFFF_FFFF;

/// Builds the canonical `CF_HDROP` (`TYMED_HGLOBAL`, `DVASPECT_CONTENT`) `FORMATETC`.
pub(crate) fn cf_hdrop_formatetc() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0.cast_unsigned(),
    }
}

/// RAII wrapper guaranteeing `ReleaseStgMedium` runs on drop even on early error returns.
struct StgMediumGuard<'a>(&'a mut STGMEDIUM);

impl Drop for StgMediumGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.0` points to a valid `STGMEDIUM` populated by `IDataObject::GetData`;
        // `ReleaseStgMedium` releases the owned `HGLOBAL` / `pUnkForRelease` exactly once.
        unsafe {
            ReleaseStgMedium(self.0);
        }
    }
}

/// Thread-affine RAII handle for an active OLE `RegisterDragDrop` binding.
///
/// Automatically invokes `RevokeDragDrop` on drop to release COM references held by OLE.
pub struct DropTargetRegistration {
    hwnd: HWND,
    revoked: bool,
    is_dragging_out: Arc<AtomicBool>,
    _not_send_sync: PhantomData<*const ()>,
}

impl DropTargetRegistration {
    /// Returns the shared `is_dragging_out` flag protecting this drop target from self-drops.
    pub fn is_dragging_out_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.is_dragging_out)
    }

    /// Explicitly revokes OLE drag-and-drop registration before window destruction.
    pub fn revoke(&mut self) {
        if self.revoked {
            return;
        }
        self.revoked = true;
        // SAFETY: `self.hwnd` was successfully passed to `RegisterDragDrop` on this STA thread;
        // revoking once detaches the `IDropTarget` COM object cleanly.
        if let Err(err) = unsafe { RevokeDragDrop(self.hwnd) } {
            trace!(error = %err, "RevokeDragDrop returned error (window may already be destroyed)");
        } else {
            debug!("revoked OLE drop target registration");
        }
    }
}

impl Drop for DropTargetRegistration {
    fn drop(&mut self) {
        self.revoke();
    }
}

/// Registers an OLE `IDropTarget` accepting `CF_HDROP` files on `hwnd` using the
/// default shared self-drop guard flag.
///
/// MUST be called on the STA thread (after [`crate::OleStaGuard::init`]) that owns `hwnd`.
pub fn register_drop_target(
    hwnd: isize,
    event_tx: mpsc::Sender<IslandEvent>,
) -> Result<DropTargetRegistration, ShelfError> {
    let counter = Arc::new(AtomicU64::new(1));
    register_drop_target_with_counter(hwnd, event_tx, counter)
}

/// Registers an OLE `IDropTarget` using a caller-supplied monotonic [`ShelfItem`] ID counter
/// and the default shared self-drop guard flag.
pub fn register_drop_target_with_counter(
    hwnd: isize,
    event_tx: mpsc::Sender<IslandEvent>,
    next_item_id: Arc<AtomicU64>,
) -> Result<DropTargetRegistration, ShelfError> {
    register_drop_target_with_flag(hwnd, event_tx, next_item_id, default_dragging_out_flag())
}

/// Registers an OLE `IDropTarget` using an explicit item counter and shared `is_dragging_out`
/// flag for self-drop suppression.
pub fn register_drop_target_with_flag(
    hwnd: isize,
    event_tx: mpsc::Sender<IslandEvent>,
    next_item_id: Arc<AtomicU64>,
    is_dragging_out: Arc<AtomicBool>,
) -> Result<DropTargetRegistration, ShelfError> {
    if hwnd == 0 {
        return Err(ShelfError::InvalidHwnd);
    }

    let hwnd_win = HWND(hwnd as *mut c_void);
    let target: IDropTarget =
        ShelfDropTarget::new(event_tx, next_item_id, Arc::clone(&is_dragging_out)).into();

    // SAFETY: `hwnd_win` is a non-null HWND owned by the calling STA thread and `target`
    // is a valid COM `IDropTarget` whose lifetime is reference-counted by OLE until `RevokeDragDrop`.
    if let Err(err) = unsafe { RegisterDragDrop(hwnd_win, &target) } {
        if err.code() == DRAGDROP_E_ALREADYREGISTERED {
            debug!(
                hwnd,
                "HWND already has an OLE drop target; revoking existing target and re-registering"
            );
            // SAFETY: `hwnd_win` has an active drop target registered on this STA thread;
            // revoking it cleanly releases the prior target (e.g. winit's default handler).
            unsafe { RevokeDragDrop(hwnd_win) }.map_err(|source| ShelfError::WindowsApi {
                context: "RevokeDragDrop(takeover)",
                source,
            })?;
            // SAFETY: The previous drop target was revoked; re-register our `IDropTarget`.
            unsafe { RegisterDragDrop(hwnd_win, &target) }.map_err(|source| {
                ShelfError::WindowsApi {
                    context: "RegisterDragDrop(retry)",
                    source,
                }
            })?;
        } else {
            return Err(ShelfError::WindowsApi {
                context: "RegisterDragDrop",
                source: err,
            });
        }
    }

    debug!(hwnd, "registered OLE IDropTarget for CF_HDROP");
    Ok(DropTargetRegistration {
        hwnd: hwnd_win,
        revoked: false,
        is_dragging_out,
        _not_send_sync: PhantomData,
    })
}

#[implement(IDropTarget)]
struct ShelfDropTarget {
    event_tx: mpsc::Sender<IslandEvent>,
    next_item_id: Arc<AtomicU64>,
    accepting_drag: AtomicBool,
    is_dragging_out: Arc<AtomicBool>,
}

impl ShelfDropTarget {
    fn new(
        event_tx: mpsc::Sender<IslandEvent>,
        next_item_id: Arc<AtomicU64>,
        is_dragging_out: Arc<AtomicBool>,
    ) -> Self {
        Self {
            event_tx,
            next_item_id,
            accepting_drag: AtomicBool::new(false),
            is_dragging_out,
        }
    }

    fn emit_event(&self, event: IslandEvent) {
        if let Err(err) = self.event_tx.try_send(event) {
            warn!(error = %err, "failed to send OLE shelf event to veil-core");
        }
    }

    fn build_shelf_item(&self, path: PathBuf) -> ShelfItem {
        let id = self.next_item_id.fetch_add(1, Ordering::Relaxed);
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());

        let (is_dir, size_bytes) = match std::fs::metadata(&path) {
            Ok(meta) => {
                let dir = meta.is_dir();
                (dir, if dir { 0 } else { meta.len() })
            }
            Err(err) => {
                trace!(path = %path.display(), error = %err, "unable to inspect dropped path metadata");
                (false, 0)
            }
        };

        ShelfItem {
            id,
            path,
            file_name,
            size_bytes,
            is_dir,
        }
    }
}

impl IDropTarget_Impl for ShelfDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows_core::Result<()> {
        if self.is_dragging_out.load(Ordering::Acquire) {
            self.accepting_drag.store(false, Ordering::Relaxed);
            write_drop_effect(pdweffect, DROPEFFECT_NONE);
            trace!("ignoring self-initiated drag in OLE DragEnter");
            return Ok(());
        }

        let format = cf_hdrop_formatetc();
        let supported = match pdataobj.as_ref() {
            Some(data_obj) => {
                // SAFETY: `data_obj` is a valid borrowed COM `IDataObject` for the duration of
                // `DragEnter`, and `format` is a valid read-only `FORMATETC` on the stack.
                unsafe { data_obj.QueryGetData(&format) }.is_ok()
            }
            None => false,
        };

        self.accepting_drag.store(supported, Ordering::Relaxed);

        if !pdweffect.is_null() {
            // SAFETY: OLE guarantees `pdweffect` is a valid writable `DROPEFFECT` out-pointer
            // when non-null.
            unsafe {
                *pdweffect = if supported {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_NONE
                };
            }
        }

        if supported {
            debug!("OLE DragEnter accepted CF_HDROP payload");
            self.emit_event(IslandEvent::DragHoverStarted);
        } else {
            trace!("OLE DragEnter rejected payload (CF_HDROP not offered)");
        }

        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows_core::Result<()> {
        if self.is_dragging_out.load(Ordering::Acquire) {
            write_drop_effect(pdweffect, DROPEFFECT_NONE);
            return Ok(());
        }

        if !pdweffect.is_null() {
            let effect = if self.accepting_drag.load(Ordering::Relaxed) {
                DROPEFFECT_COPY
            } else {
                DROPEFFECT_NONE
            };
            // SAFETY: OLE guarantees `pdweffect` is a valid writable `DROPEFFECT` out-pointer
            // when non-null.
            unsafe {
                *pdweffect = effect;
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows_core::Result<()> {
        if self.is_dragging_out.load(Ordering::Acquire) {
            self.accepting_drag.store(false, Ordering::Relaxed);
            trace!("ignoring self-initiated drag in OLE DragLeave");
            return Ok(());
        }

        if self.accepting_drag.swap(false, Ordering::Relaxed) {
            debug!("OLE DragLeave ended active file drag hover");
            self.emit_event(IslandEvent::DragHoverEnded);
        }
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Ref<IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows_core::Result<()> {
        if self.is_dragging_out.load(Ordering::Acquire) {
            self.accepting_drag.store(false, Ordering::Relaxed);
            write_drop_effect(pdweffect, DROPEFFECT_NONE);
            trace!("ignoring self-initiated drag in OLE Drop");
            return Ok(());
        }

        let was_accepting = self.accepting_drag.swap(false, Ordering::Relaxed);
        let Some(data_obj) = pdataobj.as_ref() else {
            write_drop_effect(pdweffect, DROPEFFECT_NONE);
            if was_accepting {
                self.emit_event(IslandEvent::DragHoverEnded);
            }
            return Ok(());
        };

        let format = cf_hdrop_formatetc();
        // SAFETY: `data_obj` is valid for the duration of `Drop` and `format` is a valid
        // `CF_HDROP` descriptor; ownership of the returned `STGMEDIUM` passes to us and
        // is immediately wrapped in `StgMediumGuard` so `ReleaseStgMedium` always executes.
        let mut medium = match unsafe { data_obj.GetData(&format) } {
            Ok(medium) => medium,
            Err(err) => {
                warn!(error = %err, "IDataObject::GetData(CF_HDROP) failed during Drop");
                write_drop_effect(pdweffect, DROPEFFECT_NONE);
                if was_accepting {
                    self.emit_event(IslandEvent::DragHoverEnded);
                }
                return Ok(());
            }
        };

        let items = {
            let guard = StgMediumGuard(&mut medium);
            extract_hdrop_items(guard.0, |path| self.build_shelf_item(path))
        };

        if items.is_empty() {
            write_drop_effect(pdweffect, DROPEFFECT_NONE);
            if was_accepting {
                self.emit_event(IslandEvent::DragHoverEnded);
            }
        } else {
            debug!(count = items.len(), "OLE Drop extracted CF_HDROP items");
            write_drop_effect(pdweffect, DROPEFFECT_COPY);
            self.emit_event(IslandEvent::ShelfFilesDropped(items));
        }

        Ok(())
    }
}

fn write_drop_effect(pdweffect: *mut DROPEFFECT, effect: DROPEFFECT) {
    if !pdweffect.is_null() {
        // SAFETY: OLE guarantees non-null `pdweffect` points to a writable `DROPEFFECT`.
        unsafe {
            *pdweffect = effect;
        }
    }
}

fn extract_hdrop_items<F>(medium: &STGMEDIUM, mut make_item: F) -> Vec<ShelfItem>
where
    F: FnMut(PathBuf) -> ShelfItem,
{
    if medium.tymed != TYMED_HGLOBAL.0.cast_unsigned() {
        warn!(tymed = medium.tymed, "unexpected STGMEDIUM tymed for CF_HDROP");
        return Vec::new();
    }

    // SAFETY: `medium.tymed == TYMED_HGLOBAL` confirms the `hGlobal` union variant is active.
    let hglobal = unsafe { medium.u.hGlobal };
    if hglobal.0.is_null() {
        return Vec::new();
    }

    let hdrop = HDROP(hglobal.0);
    // SAFETY: `hdrop` wraps the valid `CF_HDROP` `HGLOBAL` whose lifetime extends past this
    // function (released afterwards by `StgMediumGuard`); `0xFFFF_FFFF` queries file count.
    let count = unsafe { DragQueryFileW(hdrop, DRAG_QUERY_FILE_COUNT, None) };
    let mut items = Vec::with_capacity(usize::try_from(count).unwrap_or(0));

    for index in 0..count {
        // SAFETY: Passing `None` queries the exact UTF-16 character length (excluding NUL).
        let char_len = unsafe { DragQueryFileW(hdrop, index, None) };
        if char_len == 0 {
            continue;
        }

        let Some(buf_len) = usize::try_from(char_len).ok().and_then(|n| n.checked_add(1)) else {
            continue;
        };
        let mut wide_buf = vec![0u16; buf_len];

        // SAFETY: `wide_buf` has capacity `char_len + 1` UTF-16 units for the path and NUL.
        let written = unsafe { DragQueryFileW(hdrop, index, Some(&mut wide_buf)) };
        if written == 0 {
            continue;
        }

        let written_usize = usize::try_from(written).unwrap_or(0).min(wide_buf.len());
        let os_path = OsString::from_wide(&wide_buf[..written_usize]);
        items.push(make_item(PathBuf::from(os_path)));
    }

    items
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::SystemServices::MK_LBUTTON;

    use super::*;
    use crate::drag_out::{DragOutGuard, FileListDataObject};

    #[test]
    fn drop_target_ignores_all_callbacks_and_emits_no_events_while_dragging_out(
    ) -> Result<(), windows_core::Error> {
        let (event_tx, mut event_rx) = mpsc::channel(16);
        let next_id = Arc::new(AtomicU64::new(1));
        let is_dragging_out = Arc::new(AtomicBool::new(false));

        let target: IDropTarget =
            ShelfDropTarget::new(event_tx, next_id, Arc::clone(&is_dragging_out)).into();
        let data_obj: IDataObject =
            FileListDataObject::new(vec![PathBuf::from(r"C:\Temp\self_drop_test.txt")]).into();

        {
            let _guard = DragOutGuard::enter(Arc::clone(&is_dragging_out));
            let pt = POINTL { x: 16, y: 16 };
            let mut effect = DROPEFFECT_COPY;

            // SAFETY: `target` and `data_obj` are valid in-process COM objects, and `effect`
            // is a valid mutable `DROPEFFECT`.
            unsafe {
                target.DragEnter(&data_obj, MK_LBUTTON, pt, &mut effect)?;
                assert_eq!(effect, DROPEFFECT_NONE);

                effect = DROPEFFECT_COPY;
                target.DragOver(MK_LBUTTON, pt, &mut effect)?;
                assert_eq!(effect, DROPEFFECT_NONE);

                target.DragLeave()?;

                effect = DROPEFFECT_COPY;
                target.Drop(&data_obj, MK_LBUTTON, pt, &mut effect)?;
                assert_eq!(effect, DROPEFFECT_NONE);
            }
        }

        assert!(event_rx.try_recv().is_err());

        // Once the guard drops, external drags are accepted again.
        let mut effect = DROPEFFECT_NONE;
        // SAFETY: `target` and `data_obj` remain valid in-process COM objects.
        unsafe {
            target.DragEnter(&data_obj, MK_LBUTTON, POINTL { x: 16, y: 16 }, &mut effect)?;
        }
        assert_eq!(effect, DROPEFFECT_COPY);
        assert_eq!(event_rx.try_recv(), Ok(IslandEvent::DragHoverStarted));
        Ok(())
    }
}
