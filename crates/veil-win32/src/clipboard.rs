//! Safe Win32 `CF_HDROP` clipboard helpers for reading and writing Windows Explorer file/folder lists.

use std::ffi::{c_void, OsString};
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::ptr;
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, POINT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP};
use windows::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};
use windows::core::BOOL;

use crate::error::Win32Error;

const OPEN_CLIPBOARD_RETRIES: usize = 3;
const OPEN_CLIPBOARD_BACKOFF: Duration = Duration::from_millis(15);

/// RAII guard for Win32 `OpenClipboard` / `CloseClipboard`.
struct ClipboardLockGuard;

impl ClipboardLockGuard {
    fn acquire() -> Result<Self, Win32Error> {
        let mut last_err = None;
        for attempt in 0..OPEN_CLIPBOARD_RETRIES {
            // SAFETY: `OpenClipboard(None)` opens the system clipboard associated with the
            // current task; paired with `CloseClipboard()` in `Drop`.
            match unsafe { OpenClipboard(None) } {
                Ok(()) => return Ok(Self),
                Err(err) => {
                    last_err = Some(err);
                    if attempt + 1 < OPEN_CLIPBOARD_RETRIES {
                        thread::sleep(OPEN_CLIPBOARD_BACKOFF);
                    }
                }
            }
        }
        Err(Win32Error::WindowsApi {
            context: "OpenClipboard",
            source: last_err.unwrap_or_else(windows::core::Error::from_thread),
        })
    }
}

impl Drop for ClipboardLockGuard {
    fn drop(&mut self) {
        // SAFETY: Closes the clipboard lock acquired in `ClipboardLockGuard::acquire`.
        let _ = unsafe { CloseClipboard() };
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
        // SAFETY: `hglobal` is a non-null global memory handle allocated via `GlobalAlloc`.
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return None;
        }
        Some(Self { hglobal, ptr })
    }

    fn as_mut_ptr(&mut self) -> *mut c_void {
        self.ptr
    }
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        // SAFETY: Releases the lock acquired by `GlobalLock` in `GlobalLockGuard::lock`.
        let _ = unsafe { GlobalUnlock(self.hglobal) };
    }
}

/// RAII owner for an allocated `HGLOBAL` until ownership transfers to Windows via `SetClipboardData`.
struct OwnedHGlobal {
    hglobal: Option<HGLOBAL>,
}

impl OwnedHGlobal {
    fn alloc_moveable_zeroed(bytes: usize) -> Result<Self, Win32Error> {
        // SAFETY: `GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes)` allocates zero-initialized
        // movable memory suitable for `SetClipboardData`.
        let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes) }.map_err(
            |source| Win32Error::WindowsApi {
                context: "GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT)",
                source,
            },
        )?;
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
            // SAFETY: Ownership was NOT transferred to Windows, so we must free `hglobal`.
            let _ = unsafe { GlobalFree(Some(hglobal)) };
        }
    }
}

/// Encodes a non-empty list of filesystem paths into a Win32 `CF_HDROP` (`DROPFILES` + wide
/// double-null-terminated path list) byte payload.
pub(crate) fn build_dropfiles_payload(paths: &[PathBuf]) -> Vec<u8> {
    let header_len = size_of::<DROPFILES>();
    let mut wide_units: Vec<u16> = Vec::new();
    for path in paths {
        wide_units.extend(path.as_os_str().encode_wide());
        wide_units.push(0);
    }
    // Trailing double-null terminator required by CF_HDROP.
    wide_units.push(0);

    let header = DROPFILES {
        pFiles: u32::try_from(header_len).unwrap_or(20),
        pt: POINT { x: 0, y: 0 },
        fNC: BOOL(0),
        fWide: BOOL(1),
    };

    let mut payload = Vec::with_capacity(header_len + wide_units.len() * size_of::<u16>());
    // SAFETY: `DROPFILES` is a plain-old-data C struct of integer fields with no padding invariants
    // violated by reading its initialized representation as bytes.
    let header_bytes = unsafe {
        std::slice::from_raw_parts((&raw const header).cast::<u8>(), header_len)
    };
    payload.extend_from_slice(header_bytes);
    for unit in wide_units {
        payload.extend_from_slice(&unit.to_le_bytes());
    }
    payload
}

/// Reads all copied file/folder paths from the Windows clipboard (`CF_HDROP`) if available.
///
/// Returns `Ok(None)` when `CF_HDROP` is not present or contains no valid paths.
pub fn read_clipboard_files() -> Result<Option<Vec<PathBuf>>, Win32Error> {
    let _clip_lock = ClipboardLockGuard::acquire()?;
    let hdrop_fmt = u32::from(CF_HDROP.0);

    // SAFETY: `IsClipboardFormatAvailable` is a read-only check while the clipboard is open.
    if unsafe { IsClipboardFormatAvailable(hdrop_fmt) }.is_err() {
        return Ok(None);
    }

    // SAFETY: Clipboard is open and `CF_HDROP` is available; `GetClipboardData` returns an
    // OS-owned `HDROP` handle valid until `CloseClipboard`.
    let handle = unsafe { GetClipboardData(hdrop_fmt) }.map_err(|source| {
        Win32Error::WindowsApi {
            context: "GetClipboardData(CF_HDROP)",
            source,
        }
    })?;
    if handle.0.is_null() {
        return Ok(None);
    }

    let hdrop = HDROP(handle.0);
    // SAFETY: Passing `iFile = u32::MAX` and `lpszFile = None` queries the total number of
    // dropped files without mutating or releasing `hdrop`.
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

/// Writes existing file/folder `paths` to the Windows clipboard as `CF_HDROP` so the user can
/// paste them in Windows Explorer or any app via `Ctrl+V`.
///
/// Filters out paths that no longer exist on disk. Returns `Ok(0)` without modifying the
/// clipboard if none of the paths exist.
pub fn set_clipboard_files(paths: &[PathBuf]) -> Result<usize, Win32Error> {
    let existing: Vec<PathBuf> = paths.iter().filter(|p| p.exists()).cloned().collect();
    if existing.is_empty() {
        return Ok(0);
    }

    let payload = build_dropfiles_payload(&existing);
    let owned = OwnedHGlobal::alloc_moveable_zeroed(payload.len())?;
    let Some(hglobal) = owned.handle() else {
        return Ok(0);
    };

    {
        let mut lock = GlobalLockGuard::lock(hglobal).ok_or_else(|| Win32Error::WindowsApi {
            context: "GlobalLock(CF_HDROP)",
            source: windows::core::Error::from_thread(),
        })?;
        // SAFETY: `owned` was allocated with `payload.len()` bytes and `lock` holds a valid
        // non-null writable pointer to that allocation.
        unsafe {
            ptr::copy_nonoverlapping(
                payload.as_ptr(),
                lock.as_mut_ptr().cast::<u8>(),
                payload.len(),
            );
        }
    }

    let _clip_lock = ClipboardLockGuard::acquire()?;
    // SAFETY: Clipboard is open; `EmptyClipboard` clears existing data and takes ownership.
    unsafe { EmptyClipboard() }.map_err(|source| Win32Error::WindowsApi {
        context: "EmptyClipboard",
        source,
    })?;

    // SAFETY: `hglobal` is unlocked and contains a valid `DROPFILES` + wide double-NUL payload;
    // on success, Windows takes ownership of `hglobal`.
    unsafe { SetClipboardData(u32::from(CF_HDROP.0), Some(HANDLE(hglobal.0))) }.map_err(
        |source| Win32Error::WindowsApi {
            context: "SetClipboardData(CF_HDROP)",
            source,
        },
    )?;

    owned.release_to_clipboard();
    Ok(existing.len())
}

/// Encodes a top-down 32-bit BGRA image into a standard bottom-up 40-byte `BITMAPINFOHEADER`
/// `CF_DIB` payload and writes it to the Windows clipboard.
pub fn set_clipboard_dib_bgra(
    width: u32,
    height: u32,
    top_down_bgra: &[u8],
) -> Result<(), Win32Error> {
    let row_bytes = usize::try_from(width)
        .ok()
        .and_then(|w| w.checked_mul(4))
        .unwrap_or(0);
    let expected = row_bytes
        .checked_mul(usize::try_from(height).unwrap_or(0))
        .unwrap_or(0);
    if width == 0 || height == 0 || expected == 0 || top_down_bgra.len() != expected {
        return Ok(());
    }

    let header_len: usize = 40;
    let total_len = header_len.saturating_add(expected);
    let mut dib = Vec::with_capacity(total_len);
    let bi_size_image = u32::try_from(expected).unwrap_or(0);
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&i32::try_from(width).unwrap_or(0).to_le_bytes()); // biWidth
    dib.extend_from_slice(&i32::try_from(height).unwrap_or(0).to_le_bytes()); // biHeight (+ = bottom-up)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
    dib.extend_from_slice(&bi_size_image.to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    for row in top_down_bgra.chunks_exact(row_bytes).rev() {
        dib.extend_from_slice(row);
    }

    let owned = OwnedHGlobal::alloc_moveable_zeroed(dib.len())?;
    let Some(hglobal) = owned.handle() else {
        return Ok(());
    };
    {
        let mut lock = GlobalLockGuard::lock(hglobal).ok_or_else(|| Win32Error::WindowsApi {
            context: "GlobalLock(CF_DIB)",
            source: windows::core::Error::from_thread(),
        })?;
        // SAFETY: `owned` was allocated with `dib.len()` bytes and `lock` holds a valid writable pointer.
        unsafe {
            ptr::copy_nonoverlapping(dib.as_ptr(), lock.as_mut_ptr().cast::<u8>(), dib.len());
        }
    }

    let _clip_lock = ClipboardLockGuard::acquire()?;
    // SAFETY: Clipboard is open; `EmptyClipboard` clears existing data before writing.
    unsafe { EmptyClipboard() }.map_err(|source| Win32Error::WindowsApi {
        context: "EmptyClipboard",
        source,
    })?;
    // SAFETY: `hglobal` is unlocked and contains a valid `CF_DIB` payload; Windows takes ownership on success.
    unsafe { SetClipboardData(u32::from(CF_DIB.0), Some(HANDLE(hglobal.0))) }.map_err(
        |source| Win32Error::WindowsApi {
            context: "SetClipboardData(CF_DIB)",
            source,
        },
    )?;

    owned.release_to_clipboard();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_dropfiles_payload_encodes_header_utf16_and_double_null() {
        let paths = vec![
            PathBuf::from(r"C:\Temp\a.pdf"),
            PathBuf::from(r"C:\Temp\folder"),
        ];
        let payload = build_dropfiles_payload(&paths);
        let header_len = size_of::<DROPFILES>();
        assert_eq!(header_len, 20);
        assert!(payload.len() > header_len + 4);

        let p_files = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        let f_wide = i32::from_le_bytes([payload[16], payload[17], payload[18], payload[19]]);
        assert_eq!(p_files, 20);
        assert_eq!(f_wide, 1);

        // Decode UTF-16 body and verify two NUL-terminated paths + final NUL terminator.
        let body = &payload[header_len..];
        assert_eq!(body.len() % 2, 0);
        let (chunks, remainder) = body.as_chunks::<2>();
        assert!(remainder.is_empty());
        let units: Vec<u16> = chunks
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        assert!(units.ends_with(&[0, 0]));

        let mut parts = units[..units.len() - 1].split(|&u| u == 0);
        let first = OsString::from_wide(parts.next().unwrap_or_default());
        let second = OsString::from_wide(parts.next().unwrap_or_default());
        assert_eq!(PathBuf::from(first), paths[0]);
        assert_eq!(PathBuf::from(second), paths[1]);
    }

    #[test]
    fn set_clipboard_files_returns_zero_when_paths_missing() -> Result<(), Win32Error> {
        let missing = vec![PathBuf::from(
            r"C:\__veilx_nonexistent_path_9f8a7b__\ghost.txt",
        )];
        assert_eq!(set_clipboard_files(&missing)?, 0);
        Ok(())
    }
}
