use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use veil_core::{ClipboardKind, IslandEvent};
use tokio::sync::mpsc;
use tracing::{debug, info, trace, warn};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, PostMessageW, RegisterClassW, SetWindowLongPtrW, TranslateMessage,
    GWLP_USERDATA, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLIPBOARDUPDATE,
    WM_QUIT, WNDCLASSW,
};

use crate::dib::{decode_dib_to_rgba, encode_rgba_to_dib, load_png_as_rgba};
use crate::error::ClipboardError;
use crate::store::{ClipboardStore, MAX_CLIPBOARD_BYTES};

const CLIPBOARD_WINDOW_CLASS: PCWSTR = w!("VeilXClipboardMsgWindow");
const WM_APP_PROCESS_COMMANDS: u32 = WM_APP + 1;
const OPEN_CLIPBOARD_RETRIES: usize = 3;
const OPEN_CLIPBOARD_BACKOFF: Duration = Duration::from_millis(15);
const MAX_CLIPBOARD_DIB_BYTES: usize = 140 * 1024 * 1024;

enum ClipboardPayload {
    Text(String),
    Image {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    Files(Vec<PathBuf>),
}

/// Internal command messages delivered to the Win32 `HWND_MESSAGE` thread.
#[derive(Debug)]
pub enum WorkerCommand {
    CopyItem(i64),
    TogglePin(i64),
    DeleteItem(i64),
    ClearUnpinned,
}

/// Registered Windows privacy / password-manager exclusion clipboard format IDs.
#[derive(Debug, Clone, Copy)]
struct PrivacyFormats {
    exclude_monitor: u32,
    can_include_history: u32,
    viewer_ignore: u32,
}

impl PrivacyFormats {
    fn register() -> Self {
        // SAFETY: `RegisterClipboardFormatW` safely registers or retrieves standard named
        // Windows clipboard formats using static null-terminated UTF-16 literals.
        unsafe {
            Self {
                exclude_monitor: RegisterClipboardFormatW(w!(
                    "ExcludeClipboardContentFromMonitorProcessing"
                )),
                can_include_history: RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
                viewer_ignore: RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")),
            }
        }
    }
}

/// RAII guard for Win32 `OpenClipboard` / `CloseClipboard` with short retry backoff.
struct ClipboardLockGuard;

impl ClipboardLockGuard {
    fn acquire(owner: HWND) -> Result<Self, ClipboardError> {
        let mut last_err = None;
        for attempt in 0..OPEN_CLIPBOARD_RETRIES {
            // SAFETY: `owner` is our thread's live `HWND_MESSAGE` window; paired with
            // `CloseClipboard` in `Drop`.
            match unsafe { OpenClipboard(Some(owner)) } {
                Ok(()) => return Ok(Self),
                Err(err) => {
                    last_err = Some(err);
                    if attempt + 1 < OPEN_CLIPBOARD_RETRIES {
                        thread::sleep(OPEN_CLIPBOARD_BACKOFF);
                    }
                }
            }
        }
        Err(ClipboardError::WindowsApi {
            context: "OpenClipboard",
            source: last_err.unwrap_or_else(windows::core::Error::from_thread),
        })
    }
}

impl Drop for ClipboardLockGuard {
    fn drop(&mut self) {
        // SAFETY: Releases the clipboard lock previously acquired by `OpenClipboard`.
        if let Err(err) = unsafe { CloseClipboard() } {
            trace!(error = %err, "CloseClipboard returned an error");
        }
    }
}

/// RAII guard for Win32 `GlobalLock` / `GlobalUnlock`.
struct GlobalLockGuard {
    hglobal: HGLOBAL,
    ptr: *mut c_void,
}

impl GlobalLockGuard {
    fn lock(hglobal: HGLOBAL) -> Option<Self> {
        if hglobal.0.is_null() {
            return None;
        }
        // SAFETY: `hglobal` is a non-null global memory handle retrieved from clipboard or `GlobalAlloc`.
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return None;
        }
        Some(Self { hglobal, ptr })
    }

    fn as_ptr(&self) -> *const c_void {
        self.ptr
    }

    fn as_mut_ptr(&mut self) -> *mut c_void {
        self.ptr
    }
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        // SAFETY: Unlocks the global handle locked by `GlobalLock` in `GlobalLockGuard::lock`.
        let _ = unsafe { GlobalUnlock(self.hglobal) };
    }
}

/// RAII guard owning an allocated `HGLOBAL` until ownership transfers to Windows via `SetClipboardData`.
struct OwnedHGlobal {
    hglobal: Option<HGLOBAL>,
}

impl OwnedHGlobal {
    fn alloc_moveable(bytes: usize) -> Result<Self, ClipboardError> {
        // SAFETY: `GlobalAlloc(GMEM_MOVEABLE, bytes)` allocates movable heap memory for clipboard transfer.
        let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }.map_err(|source| {
            ClipboardError::WindowsApi {
                context: "GlobalAlloc(GMEM_MOVEABLE)",
                source,
            }
        })?;
        Ok(Self {
            hglobal: Some(hglobal),
        })
    }

    fn handle(&self) -> Option<HGLOBAL> {
        self.hglobal
    }

    /// Consumes ownership without freeing (call ONLY after `SetClipboardData` succeeds).
    fn release_to_clipboard(mut self) {
        self.hglobal = None;
    }
}

impl Drop for OwnedHGlobal {
    fn drop(&mut self) {
        if let Some(hglobal) = self.hglobal.take() {
            // SAFETY: Ownership was NOT transferred to the clipboard, so we must free `hglobal`.
            let _ = unsafe { GlobalFree(Some(hglobal)) };
        }
    }
}

/// Thread-owned runtime context accessed strictly on the `HWND_MESSAGE` thread inside `clipboard_wnd_proc`.
struct ListenerContext {
    store: ClipboardStore,
    event_tx: mpsc::Sender<IslandEvent>,
    worker_rx: std_mpsc::Receiver<WorkerCommand>,
    privacy: PrivacyFormats,
    self_writing: AtomicBool,
    last_self_seq: AtomicU32,
}

impl ListenerContext {
    fn publish_list(&self) {
        match self.store.list() {
            Ok(items) => {
                if let Err(err) = self.event_tx.try_send(IslandEvent::ClipboardUpdated(items)) {
                    trace!(error = %err, "failed to publish ClipboardUpdated event");
                }
            }
            Err(err) => {
                warn!(error = %err, "failed to list clipboard history from SQLite");
            }
        }
    }

    fn handle_clipboard_update(&mut self, hwnd: HWND) {
        if self.self_writing.load(Ordering::Acquire) {
            trace!("ignoring WM_CLIPBOARDUPDATE triggered during own write");
            return;
        }

        // SAFETY: `GetClipboardSequenceNumber` is a thread-safe read-only OS counter query.
        let seq = unsafe { GetClipboardSequenceNumber() };
        let last_self = self.last_self_seq.load(Ordering::Acquire);
        if last_self != 0 && seq == last_self {
            trace!(seq, "ignoring WM_CLIPBOARDUPDATE matching own write sequence");
            return;
        }

        let payload = match read_clipboard_payload_if_allowed(hwnd, self.privacy) {
            Ok(Some(payload)) => payload,
            Ok(None) => return,
            Err(err) => {
                debug!(error = %err, "skipping clipboard update after Win32/DIB read error");
                return;
            }
        };

        let now_ms = current_unix_ms();
        let persisted = match payload {
            ClipboardPayload::Text(text) => self.store.insert_or_bump(&text, now_ms),
            ClipboardPayload::Image {
                width,
                height,
                rgba,
            } => self
                .store
                .insert_or_bump_image(width, height, &rgba, now_ms),
            ClipboardPayload::Files(paths) => self.store.insert_or_bump_files(&paths, now_ms),
        };
        match persisted {
            Ok(true) => self.publish_list(),
            Ok(false) => {}
            Err(err) => warn!(error = %err, "failed to persist clipboard entry in SQLite"),
        }
    }

    fn drain_commands(&mut self, hwnd: HWND) {
        while let Ok(cmd) = self.worker_rx.try_recv() {
            match cmd {
                WorkerCommand::CopyItem(id) => match self.store.get_item(id) {
                    Ok(Some(item)) => match item.kind {
                        ClipboardKind::Text => {
                            self.self_writing.store(true, Ordering::Release);
                            let write_res = write_unicode_text(hwnd, &item.content);
                            if write_res.is_ok() {
                                // SAFETY: Captures the clipboard sequence number resulting from our write
                                // so the ensuing `WM_CLIPBOARDUPDATE` notification is ignored cleanly.
                                let seq = unsafe { GetClipboardSequenceNumber() };
                                self.last_self_seq.store(seq, Ordering::Release);
                            }
                            self.self_writing.store(false, Ordering::Release);

                            if let Err(err) = write_res {
                                warn!(id, error = %err, "failed to write text item back to Windows clipboard");
                            } else {
                                debug!(id, "wrote clipboard text entry back to system clipboard");
                            }
                        }
                        ClipboardKind::Image => {
                            let Some(path_str) = item.image_path.as_deref() else {
                                warn!(id, "image clipboard entry is missing image_path");
                                continue;
                            };
                            let dib_bytes = match load_png_as_rgba(PathBuf::from(path_str).as_path())
                                .and_then(|(w, h, rgba)| encode_rgba_to_dib(w, h, &rgba))
                            {
                                Ok(bytes) => bytes,
                                Err(err) => {
                                    warn!(id, path = path_str, error = %err, "failed to load/encode PNG for clipboard copy");
                                    continue;
                                }
                            };

                            self.self_writing.store(true, Ordering::Release);
                            let write_res = write_dib_image(hwnd, &dib_bytes);
                            if write_res.is_ok() {
                                // SAFETY: Captures the clipboard sequence number resulting from our DIB write
                                // so the ensuing `WM_CLIPBOARDUPDATE` notification is ignored cleanly.
                                let seq = unsafe { GetClipboardSequenceNumber() };
                                self.last_self_seq.store(seq, Ordering::Release);
                            }
                            self.self_writing.store(false, Ordering::Release);

                            if let Err(err) = write_res {
                                warn!(id, error = %err, "failed to write CF_DIB image back to Windows clipboard");
                            } else {
                                debug!(id, "wrote clipboard image back to system clipboard as CF_DIB");
                            }
                        }
                        ClipboardKind::Files => {
                            trace!(id, "file clipboard copy handled via veil-win32 CF_HDROP writer");
                        }
                    },
                    Ok(None) => trace!(id, "clipboard copy requested for missing item id"),
                    Err(err) => warn!(id, error = %err, "failed to query clipboard item"),
                },
                WorkerCommand::TogglePin(id) => match self.store.toggle_pin(id) {
                    Ok(true) => self.publish_list(),
                    Ok(false) => {}
                    Err(err) => warn!(id, error = %err, "failed to toggle clipboard pin"),
                },
                WorkerCommand::DeleteItem(id) => match self.store.delete(id) {
                    Ok(true) => self.publish_list(),
                    Ok(false) => {}
                    Err(err) => warn!(id, error = %err, "failed to delete clipboard item"),
                },
                WorkerCommand::ClearUnpinned => match self.store.clear_unpinned() {
                    Ok(removed) => {
                        if removed > 0 {
                            self.publish_list();
                        }
                    }
                    Err(err) => warn!(error = %err, "failed to clear unpinned clipboard items"),
                },
            }
        }
    }
}

/// Checks password-manager / privacy exclusion clipboard formats BEFORE reading any text.
fn is_clipboard_excluded_by_privacy(privacy: PrivacyFormats) -> bool {
    if privacy.exclude_monitor != 0 {
        // SAFETY: `IsClipboardFormatAvailable` is a read-only check while clipboard is open.
        if unsafe { IsClipboardFormatAvailable(privacy.exclude_monitor) }.is_ok() {
            debug!("skipping clipboard item marked ExcludeClipboardContentFromMonitorProcessing");
            return true;
        }
    }

    if privacy.viewer_ignore != 0 {
        // SAFETY: `IsClipboardFormatAvailable` is a read-only check while clipboard is open.
        if unsafe { IsClipboardFormatAvailable(privacy.viewer_ignore) }.is_ok() {
            debug!("skipping clipboard item marked Clipboard Viewer Ignore");
            return true;
        }
    }

    if privacy.can_include_history != 0 {
        // SAFETY: `IsClipboardFormatAvailable` checks whether `CanIncludeInClipboardHistory` is present.
        if unsafe { IsClipboardFormatAvailable(privacy.can_include_history) }.is_ok() {
            // SAFETY: Clipboard is currently open; `GetClipboardData` returns the OS-owned handle
            // for `CanIncludeInClipboardHistory` (a 4-byte DWORD where 0 = exclude from history).
            if let Ok(handle) = unsafe { GetClipboardData(privacy.can_include_history) } {
                let hglobal = HGLOBAL(handle.0);
                // SAFETY: `GlobalSize` queries the byte length of the OS-owned clipboard handle.
                let size = unsafe { GlobalSize(hglobal) };
                if size >= 4 {
                    if let Some(lock) = GlobalLockGuard::lock(hglobal) {
                        // SAFETY: Verified `size >= 4` and `lock.as_ptr()` is a non-null locked buffer.
                        let flag = unsafe { ptr::read_unaligned(lock.as_ptr().cast::<u32>()) };
                        if flag == 0 {
                            debug!("skipping clipboard item with CanIncludeInClipboardHistory == 0");
                            return true;
                        }
                    }
                }
            }
        }
    }

    false
}

/// Opens the clipboard safely, enforces privacy filters, and reads `CF_UNICODETEXT` first,
/// falling back to `CF_DIBV5` / `CF_DIB` screenshot/image data decoded outside the clipboard lock.
fn read_clipboard_payload_if_allowed(
    owner: HWND,
    privacy: PrivacyFormats,
) -> Result<Option<ClipboardPayload>, ClipboardError> {
    let raw_dib = {
        let _clip_lock = ClipboardLockGuard::acquire(owner)?;

        if is_clipboard_excluded_by_privacy(privacy) {
            return Ok(None);
        }

        if let Some(files) = try_read_drop_files()? {
            return Ok(Some(ClipboardPayload::Files(files)));
        }

        if let Some(text) = try_read_unicode_text()? {
            return Ok(Some(ClipboardPayload::Text(text)));
        }

        let dibv5_fmt = u32::from(CF_DIBV5.0);
        let dib_fmt = u32::from(CF_DIB.0);
        if let Some(bytes) = try_read_dib_bytes(dibv5_fmt, "GetClipboardData(CF_DIBV5)")? {
            bytes
        } else if let Some(bytes) = try_read_dib_bytes(dib_fmt, "GetClipboardData(CF_DIB)")? {
            bytes
        } else {
            return Ok(None);
        }
    };

    let (width, height, rgba) = decode_dib_to_rgba(&raw_dib)?;
    Ok(Some(ClipboardPayload::Image {
        width,
        height,
        rgba,
    }))
}

fn try_read_drop_files() -> Result<Option<Vec<PathBuf>>, ClipboardError> {
    let hdrop_fmt = u32::from(CF_HDROP.0);
    // SAFETY: `IsClipboardFormatAvailable` inspects whether `CF_HDROP` is present.
    if unsafe { IsClipboardFormatAvailable(hdrop_fmt) }.is_err() {
        return Ok(None);
    }

    // SAFETY: Clipboard is open and `CF_HDROP` is available; `GetClipboardData` returns
    // an OS-owned `HDROP` handle valid until `CloseClipboard`.
    let handle = unsafe { GetClipboardData(hdrop_fmt) }.map_err(|source| {
        ClipboardError::WindowsApi {
            context: "GetClipboardData(CF_HDROP)",
            source,
        }
    })?;
    if handle.0.is_null() {
        return Ok(None);
    }

    let hdrop = HDROP(handle.0);
    // SAFETY: Passing `u32::MAX` and `None` queries the number of copied files in `hdrop`.
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    if count == 0 {
        return Ok(None);
    }

    let mut paths = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
    for idx in 0..count {
        // SAFETY: Passing `None` queries the UTF-16 character length (excluding NUL) for entry `idx`.
        let char_len = unsafe { DragQueryFileW(hdrop, idx, None) };
        if char_len == 0 {
            continue;
        }
        let buf_len = usize::try_from(char_len).unwrap_or(0).saturating_add(1);
        let mut buf = vec![0u16; buf_len];
        // SAFETY: `buf` has space for `char_len + 1` UTF-16 code units including the NUL terminator.
        let written = unsafe { DragQueryFileW(hdrop, idx, Some(&mut buf)) };
        if written == 0 {
            continue;
        }
        let written_usize = usize::try_from(written).unwrap_or(0).min(buf.len());
        let os_str = OsString::from_wide(&buf[..written_usize]);
        if !os_str.is_empty() {
            paths.push(PathBuf::from(os_str));
        }
    }

    if paths.is_empty() {
        Ok(None)
    } else {
        Ok(Some(paths))
    }
}

fn try_read_unicode_text() -> Result<Option<String>, ClipboardError> {
    let unicode_fmt = u32::from(CF_UNICODETEXT.0);
    // SAFETY: `IsClipboardFormatAvailable` inspects whether `CF_UNICODETEXT` is present.
    if unsafe { IsClipboardFormatAvailable(unicode_fmt) }.is_err() {
        return Ok(None);
    }

    // SAFETY: Caller holds `ClipboardLockGuard`; `GetClipboardData` returns an OS-owned `HGLOBAL`.
    let handle = unsafe { GetClipboardData(unicode_fmt) }.map_err(|source| {
        ClipboardError::WindowsApi {
            context: "GetClipboardData(CF_UNICODETEXT)",
            source,
        }
    })?;
    let hglobal = HGLOBAL(handle.0);

    // SAFETY: `GlobalSize` returns the allocated byte capacity of `hglobal` while clipboard is open.
    let byte_len = unsafe { GlobalSize(hglobal) };
    let max_utf16_bytes = (MAX_CLIPBOARD_BYTES * 2) + 2;
    if byte_len < 2 || byte_len > max_utf16_bytes {
        return Ok(None);
    }

    let Some(lock) = GlobalLockGuard::lock(hglobal) else {
        return Ok(None);
    };

    let max_units = byte_len / 2;
    // SAFETY: `lock.as_ptr()` is valid for at least `max_units * 2` bytes while `lock` lives.
    let slice = unsafe { std::slice::from_raw_parts(lock.as_ptr().cast::<u16>(), max_units) };
    let nul_pos = slice.iter().position(|&unit| unit == 0).unwrap_or(slice.len());
    if nul_pos == 0 {
        return Ok(None);
    }

    let text = String::from_utf16_lossy(&slice[..nul_pos]);
    if text.trim().is_empty() || text.len() > MAX_CLIPBOARD_BYTES {
        return Ok(None);
    }

    Ok(Some(text))
}

fn try_read_dib_bytes(
    format: u32,
    context: &'static str,
) -> Result<Option<Vec<u8>>, ClipboardError> {
    // SAFETY: `IsClipboardFormatAvailable` inspects whether the DIB format is present.
    if unsafe { IsClipboardFormatAvailable(format) }.is_err() {
        return Ok(None);
    }

    // SAFETY: Caller holds `ClipboardLockGuard`; `GetClipboardData` returns an OS-owned `HGLOBAL`.
    let handle = unsafe { GetClipboardData(format) }
        .map_err(|source| ClipboardError::WindowsApi { context, source })?;
    let hglobal = HGLOBAL(handle.0);

    // SAFETY: `GlobalSize` queries the exact allocated byte length of the locked DIB handle.
    let byte_len = unsafe { GlobalSize(hglobal) };
    if !(40..=MAX_CLIPBOARD_DIB_BYTES).contains(&byte_len) {
        return Ok(None);
    }

    let Some(lock) = GlobalLockGuard::lock(hglobal) else {
        return Ok(None);
    };

    // SAFETY: `GlobalSize` verified at least `byte_len` bytes are valid for reading while `lock`
    // and the outer `ClipboardLockGuard` are held.
    let slice = unsafe { std::slice::from_raw_parts(lock.as_ptr().cast::<u8>(), byte_len) };
    Ok(Some(slice.to_vec()))
}

/// Writes UTF-8 `text` to the Windows clipboard (`CF_UNICODETEXT`) without requiring a caller `HWND`.
pub fn copy_text_to_clipboard(text: &str) -> Result<(), ClipboardError> {
    write_unicode_text(HWND::default(), text)
}

/// Writes `text` as UTF-16LE (`CF_UNICODETEXT`) to the Windows clipboard using RAII guards.
pub fn write_unicode_text(owner: HWND, text: &str) -> Result<(), ClipboardError> {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len().saturating_mul(2);

    let _clip_lock = ClipboardLockGuard::acquire(owner)?;

    // SAFETY: Clipboard is locked by `_clip_lock`; `EmptyClipboard` clears previous formats before writing.
    unsafe { EmptyClipboard() }.map_err(|source| ClipboardError::WindowsApi {
        context: "EmptyClipboard",
        source,
    })?;

    let owned = OwnedHGlobal::alloc_moveable(byte_len)?;
    let Some(hglobal) = owned.handle() else {
        return Ok(());
    };

    {
        let Some(mut lock) = GlobalLockGuard::lock(hglobal) else {
            return Err(ClipboardError::WindowsApi {
                context: "GlobalLock(write_unicode_text)",
                source: windows::core::Error::from_thread(),
            });
        };
        // SAFETY: `owned` was allocated with exactly `byte_len == utf16.len() * 2` bytes, and
        // `lock` unlocks before `SetClipboardData` is invoked.
        unsafe {
            ptr::copy_nonoverlapping(
                utf16.as_ptr().cast::<u8>(),
                lock.as_mut_ptr().cast::<u8>(),
                byte_len,
            );
        }
    }

    // SAFETY: `hglobal` is unlocked and valid; upon `Ok`, Windows takes ownership of `hglobal`.
    unsafe { SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(hglobal.0))) }.map_err(
        |source| ClipboardError::WindowsApi {
            context: "SetClipboardData(CF_UNICODETEXT)",
            source,
        },
    )?;

    owned.release_to_clipboard();
    Ok(())
}

/// Writes a `CF_DIB` buffer (header + pixels) to the Windows clipboard using RAII guards.
pub fn write_dib_image(owner: HWND, dib_bytes: &[u8]) -> Result<(), ClipboardError> {
    if dib_bytes.len() < 40 || dib_bytes.len() > MAX_CLIPBOARD_DIB_BYTES {
        return Err(ClipboardError::InvalidImage(format!(
            "CF_DIB payload length {} out of bounds",
            dib_bytes.len()
        )));
    }

    let _clip_lock = ClipboardLockGuard::acquire(owner)?;

    // SAFETY: Clipboard is locked by `_clip_lock`; `EmptyClipboard` clears previous formats before writing.
    unsafe { EmptyClipboard() }.map_err(|source| ClipboardError::WindowsApi {
        context: "EmptyClipboard",
        source,
    })?;

    let owned = OwnedHGlobal::alloc_moveable(dib_bytes.len())?;
    let Some(hglobal) = owned.handle() else {
        return Ok(());
    };

    {
        let Some(mut lock) = GlobalLockGuard::lock(hglobal) else {
            return Err(ClipboardError::WindowsApi {
                context: "GlobalLock(write_dib_image)",
                source: windows::core::Error::from_thread(),
            });
        };
        // SAFETY: `owned` was allocated with `dib_bytes.len()` bytes, and `lock` unlocks
        // before `SetClipboardData` takes ownership.
        unsafe {
            ptr::copy_nonoverlapping(
                dib_bytes.as_ptr(),
                lock.as_mut_ptr().cast::<u8>(),
                dib_bytes.len(),
            );
        }
    }

    // SAFETY: `hglobal` is unlocked and valid; upon `Ok`, Windows takes ownership of `hglobal`.
    unsafe { SetClipboardData(u32::from(CF_DIB.0), Some(HANDLE(hglobal.0))) }.map_err(|source| {
        ClipboardError::WindowsApi {
            context: "SetClipboardData(CF_DIB)",
            source,
        }
    })?;

    owned.release_to_clipboard();
    Ok(())
}

// SAFETY: Win32 window procedure invoked synchronously by `DispatchMessageW` on the
// `HWND_MESSAGE` thread while `ListenerContext` is alive on the stack of `run_listener_thread`.
unsafe extern "system" fn clipboard_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GetWindowLongPtrW(hwnd, GWLP_USERDATA)` reads the pointer stored during startup.
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if raw != 0 {
        let ctx_ptr = raw as *mut ListenerContext;
        match msg {
            WM_CLIPBOARDUPDATE => {
                // SAFETY: `ctx_ptr` is valid for the entire message loop on this thread.
                unsafe { (*ctx_ptr).handle_clipboard_update(hwnd) };
                return LRESULT(0);
            }
            WM_APP_PROCESS_COMMANDS => {
                // SAFETY: `ctx_ptr` is valid for the entire message loop on this thread.
                unsafe { (*ctx_ptr).drain_commands(hwnd) };
                return LRESULT(0);
            }
            _ => {}
        }
    }

    // SAFETY: Forward unhandled messages to default Win32 window procedure.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Running Win32 clipboard listener thread handle with RAII shutdown.
pub struct Win32ClipboardWorker {
    hwnd_raw: Arc<AtomicIsize>,
    worker_tx: std_mpsc::Sender<WorkerCommand>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Win32ClipboardWorker {
    /// Spawns the zero-polling `HWND_MESSAGE` clipboard listener thread and opens SQLite at `db_path`.
    pub fn start(
        db_path: PathBuf,
        event_tx: mpsc::Sender<IslandEvent>,
    ) -> Result<Self, ClipboardError> {
        let (worker_tx, worker_rx) = std_mpsc::channel::<WorkerCommand>();
        let (init_tx, init_rx) = std_mpsc::sync_channel::<Result<isize, ClipboardError>>(1);
        let hwnd_raw = Arc::new(AtomicIsize::new(0));
        let hwnd_slot = Arc::clone(&hwnd_raw);

        let thread = thread::Builder::new()
            .name("veil-clipboard".to_owned())
            .spawn(move || {
                run_listener_thread(db_path, event_tx, worker_rx, hwnd_slot, init_tx);
            })
            .map_err(ClipboardError::ThreadSpawn)?;

        let init_result = init_rx.recv().map_err(|_| ClipboardError::InitAborted)?;
        match init_result {
            Ok(_) => Ok(Self {
                hwnd_raw,
                worker_tx,
                thread: Mutex::new(Some(thread)),
            }),
            Err(err) => {
                let _ = thread.join();
                Err(err)
            }
        }
    }

    /// Enqueues a worker command and wakes the `HWND_MESSAGE` thread immediately.
    pub fn send_command(&self, cmd: WorkerCommand) {
        if self.worker_tx.send(cmd).is_ok() {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = HWND(raw as *mut c_void);
                // SAFETY: `PostMessageW` is thread-safe and wakes `GetMessageW` to process commands.
                let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_PROCESS_COMMANDS, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    /// Posts `WM_QUIT` to the invisible message window and joins the listener thread cleanly.
    pub fn stop(&self) {
        self.request_quit();
        let handle = match self.thread.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        if let Some(handle) = handle {
            if let Err(err) = handle.join() {
                warn!(?err, "clipboard listener thread panicked during shutdown");
            }
        }
    }

    fn request_quit(&self) {
        let raw = self.hwnd_raw.swap(0, Ordering::AcqRel);
        if raw != 0 {
            let hwnd = HWND(raw as *mut c_void);
            // SAFETY: Posting `WM_QUIT` to our live message-only window unblocks `GetMessageW` cleanly.
            if let Err(err) = unsafe { PostMessageW(Some(hwnd), WM_QUIT, WPARAM(0), LPARAM(0)) } {
                trace!(error = %err, "PostMessageW(WM_QUIT) failed on clipboard window");
            }
        }
    }
}

impl Drop for Win32ClipboardWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_listener_thread(
    db_path: PathBuf,
    event_tx: mpsc::Sender<IslandEvent>,
    worker_rx: std_mpsc::Receiver<WorkerCommand>,
    hwnd_slot: Arc<AtomicIsize>,
    init_tx: std_mpsc::SyncSender<Result<isize, ClipboardError>>,
) {
    let store = match ClipboardStore::open(&db_path) {
        Ok(store) => store,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    let hwnd = match create_message_window() {
        Ok(hwnd) => hwnd,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    let mut ctx = Box::new(ListenerContext {
        store,
        event_tx,
        worker_rx,
        privacy: PrivacyFormats::register(),
        self_writing: AtomicBool::new(false),
        last_self_seq: AtomicU32::new(0),
    });

    let ctx_ptr: *mut ListenerContext = &mut *ctx;
    // SAFETY: `ctx` lives on this thread's stack until after `DestroyWindow` and `GWLP_USERDATA` clear.
    unsafe {
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr as isize);
    }

    // SAFETY: Registers `hwnd` with Windows to receive `WM_CLIPBOARDUPDATE` events with zero polling.
    if let Err(source) = unsafe { AddClipboardFormatListener(hwnd) } {
        // SAFETY: Clear user pointer and destroy window before freeing `ctx`.
        unsafe {
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(hwnd);
        }
        let _ = init_tx.send(Err(ClipboardError::WindowsApi {
            context: "AddClipboardFormatListener",
            source,
        }));
        return;
    }

    let raw_hwnd = hwnd.0 as isize;
    hwnd_slot.store(raw_hwnd, Ordering::Release);
    info!(db_path = %db_path.display(), "Win32 clipboard listener started (zero-polling)");

    // Publish existing SQLite history immediately on startup.
    ctx.publish_list();
    let _ = init_tx.send(Ok(raw_hwnd));

    let mut msg = MSG::default();
    loop {
        // SAFETY: Blocking `GetMessageW` consumes 0% CPU until `WM_CLIPBOARDUPDATE`, command, or `WM_QUIT`.
        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if status.0 == 0 {
            debug!("clipboard listener received WM_QUIT");
            break;
        }
        if status.0 == -1 {
            warn!("GetMessageW returned -1 on clipboard listener thread; exiting");
            break;
        }
        // SAFETY: Standard Win32 message dispatch for our thread-owned `HWND_MESSAGE`.
        unsafe {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }

    hwnd_slot.store(0, Ordering::Release);

    // SAFETY: Unregister clipboard listener, clear user data pointer, and destroy `hwnd` before `ctx` drops.
    unsafe {
        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
    }
    debug!("Win32 clipboard listener stopped cleanly");
}

fn create_message_window() -> Result<HWND, ClipboardError> {
    // SAFETY: `GetModuleHandleW(None)` retrieves the current process module handle.
    let hmodule = unsafe { GetModuleHandleW(None) }.map_err(|source| ClipboardError::WindowsApi {
        context: "GetModuleHandleW",
        source,
    })?;
    let hinstance = HINSTANCE(hmodule.0);

    let wc = WNDCLASSW {
        lpfnWndProc: Some(clipboard_wnd_proc),
        hInstance: hinstance,
        lpszClassName: CLIPBOARD_WINDOW_CLASS,
        ..Default::default()
    };

    // SAFETY: Registers our minimal message-only window class (idempotent if already registered).
    let _ = unsafe { RegisterClassW(&wc) };

    // SAFETY: Creates an invisible message-only window (`HWND_MESSAGE`) owned by the current thread.
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLIPBOARD_WINDOW_CLASS,
            w!("VeilXClipboard"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinstance),
            None,
        )
    }
    .map_err(|source| ClipboardError::WindowsApi {
        context: "CreateWindowExW(HWND_MESSAGE)",
        source,
    })
}

fn current_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|dur| i64::try_from(dur.as_millis()).ok())
        .unwrap_or(0)
}
