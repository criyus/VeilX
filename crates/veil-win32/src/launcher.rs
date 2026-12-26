//! Safe Win32 helpers for VeilX's Launcher tab: screen capture, snipping tool,
//! screen recording hotkey, native file picker dialog, shell launching, and icon extraction.

use std::ffi::{c_void, OsString};
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    GetObjectW, ReleaseDC, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, FILE_FLAGS_AND_ATTRIBUTES};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_NODEREFERENCELINKS,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_LWIN, VK_MENU,
};
use windows::Win32::UI::Shell::{
    SHGetFileInfoW, ShellExecuteW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, GetSystemMetrics, HICON, ICONINFO, SM_CXSCREEN, SM_CYSCREEN,
    SW_SHOWNORMAL,
};

struct ScreenDcGuard(HDC);

impl ScreenDcGuard {
    fn acquire() -> Option<Self> {
        // SAFETY: `GetDC(None)` retrieves the screen device context; released in `Drop`.
        let hdc = unsafe { GetDC(None) };
        if hdc.0.is_null() {
            None
        } else {
            Some(Self(hdc))
        }
    }

    fn hdc(&self) -> HDC {
        self.0
    }
}

impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        // SAFETY: Releases the screen DC acquired by `GetDC(None)`.
        let _ = unsafe { ReleaseDC(None, self.0) };
    }
}

struct MemDcGuard(HDC);

impl MemDcGuard {
    fn create_compatible(source: HDC) -> Option<Self> {
        // SAFETY: `source` is a valid live DC; created memory DC is deleted in `Drop`.
        let hdc = unsafe { CreateCompatibleDC(Some(source)) };
        if hdc.0.is_null() {
            None
        } else {
            Some(Self(hdc))
        }
    }

    fn hdc(&self) -> HDC {
        self.0
    }
}

impl Drop for MemDcGuard {
    fn drop(&mut self) {
        // SAFETY: Deletes the memory DC created by `CreateCompatibleDC`.
        let _ = unsafe { DeleteDC(self.0) };
    }
}

struct GdiObjectGuard(HGDIOBJ);

impl GdiObjectGuard {
    fn from_bitmap(hbmp: HBITMAP) -> Option<Self> {
        if hbmp.0.is_null() {
            None
        } else {
            Some(Self(HGDIOBJ(hbmp.0)))
        }
    }

    fn as_bitmap(&self) -> HBITMAP {
        HBITMAP(self.0 .0)
    }

    fn as_obj(&self) -> HGDIOBJ {
        self.0
    }
}

impl Drop for GdiObjectGuard {
    fn drop(&mut self) {
        // SAFETY: Deletes an owned GDI bitmap handle not currently selected into any DC.
        let _ = unsafe { DeleteObject(self.0) };
    }
}

struct IconGuard(HICON);

impl IconGuard {
    fn new(hicon: HICON) -> Option<Self> {
        if hicon.0.is_null() {
            None
        } else {
            Some(Self(hicon))
        }
    }

    fn handle(&self) -> HICON {
        self.0
    }
}

impl Drop for IconGuard {
    fn drop(&mut self) {
        // SAFETY: Destroys the icon handle returned by `SHGetFileInfoW(SHGFI_ICON)`.
        let _ = unsafe { DestroyIcon(self.0) };
    }
}

fn encode_wide_nul(text: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    wide
}

fn encode_path_wide_nul(path: &Path) -> Vec<u16> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    wide
}

fn key_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Launches the Windows Snipping Tool capture overlay via the `ms-screenclip:` URI scheme.
pub fn launch_snipping_tool() -> Result<(), String> {
    // SAFETY: `ShellExecuteW` is called with static null-terminated UTF-16 literals for verb
    // and URI; no borrowed pointers outlive the call.
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-screenclip:"),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = res.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW(ms-screenclip:) failed with code {code}"))
    }
}

/// Triggers Windows built-in screen recording (`Win + Alt + R`) via `SendInput`.
pub fn trigger_screen_recording() -> Result<(), String> {
    let vk_r = VIRTUAL_KEY(u16::from(b'R'));
    let inputs = [
        key_input(VK_LWIN, false),
        key_input(VK_MENU, false),
        key_input(vk_r, false),
        key_input(vk_r, true),
        key_input(VK_MENU, true),
        key_input(VK_LWIN, true),
    ];

    let cb_size = i32::try_from(size_of::<INPUT>()).unwrap_or(40);
    // SAFETY: `inputs` is a valid contiguous array of `INPUT` structs with exact `size_of::<INPUT>()`.
    let sent = unsafe { SendInput(&inputs, cb_size) };
    if usize::try_from(sent).unwrap_or(0) == inputs.len() {
        Ok(())
    } else {
        Err(format!(
            "SendInput(Win+Alt+R) sent {sent}/{} events",
            inputs.len()
        ))
    }
}

/// Captures the primary display at full resolution into a top-down 32-bit BGRA buffer.
pub fn capture_fullscreen_bgra() -> Result<(u32, u32, Vec<u8>), String> {
    // SAFETY: `GetSystemMetrics` is a thread-safe read-only OS metric query.
    let width_i32 = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    // SAFETY: `GetSystemMetrics` is a thread-safe read-only OS metric query.
    let height_i32 = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    if width_i32 <= 0 || height_i32 <= 0 {
        return Err("GetSystemMetrics returned non-positive screen dimensions".to_owned());
    }

    let width = u32::try_from(width_i32).map_err(|_| "invalid screen width".to_owned())?;
    let height = u32::try_from(height_i32).map_err(|_| "invalid screen height".to_owned())?;
    let byte_len = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "screen buffer size overflow".to_owned())?;

    let screen_dc = ScreenDcGuard::acquire()
        .ok_or_else(|| "GetDC(None) returned null".to_owned())?;
    let mem_dc = MemDcGuard::create_compatible(screen_dc.hdc())
        .ok_or_else(|| "CreateCompatibleDC failed".to_owned())?;
    // SAFETY: `screen_dc` is a valid screen DC and dimensions are positive.
    let raw_bmp = unsafe { CreateCompatibleBitmap(screen_dc.hdc(), width_i32, height_i32) };
    let bmp = GdiObjectGuard::from_bitmap(raw_bmp)
        .ok_or_else(|| "CreateCompatibleBitmap failed".to_owned())?;

    // SAFETY: Selects our owned compatible bitmap into `mem_dc`; restored immediately after BitBlt.
    let old_obj = unsafe { SelectObject(mem_dc.hdc(), bmp.as_obj()) };
    if old_obj.0.is_null() {
        return Err("SelectObject(mem_dc, bmp) failed".to_owned());
    }

    // SAFETY: Copies the primary screen rectangle into `mem_dc` with matching dimensions.
    let blit_res = unsafe {
        BitBlt(
            mem_dc.hdc(),
            0,
            0,
            width_i32,
            height_i32,
            Some(screen_dc.hdc()),
            0,
            0,
            SRCCOPY,
        )
    };
    // SAFETY: Restores the original GDI object before calling `GetDIBits` and before `Drop` deletes `bmp`.
    let _ = unsafe { SelectObject(mem_dc.hdc(), old_obj) };
    blit_res.map_err(|err| format!("BitBlt(SRCCOPY) failed: {err}"))?;

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: u32::try_from(size_of::<BITMAPINFOHEADER>()).unwrap_or(40),
            biWidth: width_i32,
            biHeight: -height_i32, // Top-down scanlines
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [Default::default()],
    };

    let mut bgra = vec![0u8; byte_len];
    // SAFETY: `bmp` is not selected into any DC, `bmi` describes a 32bpp top-down bitmap
    // matching `width * height * 4`, and `bgra` has exact `byte_len` capacity.
    let lines = unsafe {
        GetDIBits(
            mem_dc.hdc(),
            bmp.as_bitmap(),
            0,
            height,
            Some(bgra.as_mut_ptr().cast::<c_void>()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return Err("GetDIBits returned 0 scanlines".to_owned());
    }

    // GDI BitBlt leaves alpha bytes as 0; mark every pixel fully opaque.
    for px in bgra.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }

    Ok((width, height, bgra))
}

/// Opens the native Windows file picker filtered for applications (`.exe`, `.lnk`) and returns
/// the selected path, or `None` if cancelled.
pub fn pick_application_dialog(owner_hwnd: isize) -> Option<PathBuf> {
    let filter: Vec<u16> = "Uygulamalar (*.exe;*.lnk)\0*.exe;*.lnk\0Tüm Dosyalar (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title = encode_wide_nul("Uygulama Seç");
    let mut file_buf = vec![0u16; 4096];

    let owner = if owner_hwnd != 0 {
        HWND(owner_hwnd as *mut c_void)
    } else {
        HWND(std::ptr::null_mut())
    };

    let mut ofn = OPENFILENAMEW {
        lStructSize: u32::try_from(size_of::<OPENFILENAMEW>()).unwrap_or(0),
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: u32::try_from(file_buf.len()).unwrap_or(4096),
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_NODEREFERENCELINKS,
        ..Default::default()
    };

    // SAFETY: All pointers inside `ofn` (`filter`, `file_buf`, `title`) remain alive and pinned
    // on the stack for the full duration of `GetOpenFileNameW`.
    let accepted = unsafe { GetOpenFileNameW(&mut ofn) }.as_bool();
    if !accepted {
        return None;
    }

    let nul_pos = file_buf
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(file_buf.len());
    if nul_pos == 0 {
        return None;
    }
    let os = OsString::from_wide(&file_buf[..nul_pos]);
    if os.is_empty() {
        None
    } else {
        Some(PathBuf::from(os))
    }
}

/// Opens the native Windows file picker filtered for local image files (`.png`, `.jpg`, `.jpeg`,
/// `.webp`, `.bmp`, `.gif`) for the Photo widget and returns the selected path, or `None` if cancelled.
pub fn pick_image_file_dialog(owner_hwnd: isize) -> Option<PathBuf> {
    let filter: Vec<u16> =
        "Görseller (*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif)\0*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif\0Tüm Dosyalar (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
    let title = encode_wide_nul("Fotoğraf Seç");
    let mut file_buf = vec![0u16; 4096];

    let owner = if owner_hwnd != 0 {
        HWND(owner_hwnd as *mut c_void)
    } else {
        HWND(std::ptr::null_mut())
    };

    let mut ofn = OPENFILENAMEW {
        lStructSize: u32::try_from(size_of::<OPENFILENAMEW>()).unwrap_or(0),
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: u32::try_from(file_buf.len()).unwrap_or(4096),
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    // SAFETY: All pointers inside `ofn` (`filter`, `file_buf`, `title`) remain alive and pinned
    // on the stack for the full duration of `GetOpenFileNameW`.
    let accepted = unsafe { GetOpenFileNameW(&mut ofn) }.as_bool();
    if !accepted {
        return None;
    }

    let nul_pos = file_buf
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(file_buf.len());
    if nul_pos == 0 {
        return None;
    }
    let os = OsString::from_wide(&file_buf[..nul_pos]);
    if os.is_empty() {
        None
    } else {
        Some(PathBuf::from(os))
    }
}

/// Opens the native Windows file picker filtered for local GGUF model files (`*.gguf`) and
/// returns the selected path, or `None` if cancelled.
pub fn pick_gguf_file_dialog(owner_hwnd: isize) -> Option<PathBuf> {
    let filter: Vec<u16> = "GGUF Modelleri (*.gguf)\0*.gguf\0Tüm Dosyalar (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title = encode_wide_nul("GGUF Model Dosyası Seç");
    let mut file_buf = vec![0u16; 4096];

    let owner = if owner_hwnd != 0 {
        HWND(owner_hwnd as *mut c_void)
    } else {
        HWND(std::ptr::null_mut())
    };

    let mut ofn = OPENFILENAMEW {
        lStructSize: u32::try_from(size_of::<OPENFILENAMEW>()).unwrap_or(0),
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: u32::try_from(file_buf.len()).unwrap_or(4096),
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    // SAFETY: All pointers inside `ofn` (`filter`, `file_buf`, `title`) remain alive and pinned
    // on the stack for the full duration of `GetOpenFileNameW`.
    let accepted = unsafe { GetOpenFileNameW(&mut ofn) }.as_bool();
    if !accepted {
        return None;
    }

    let nul_pos = file_buf
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(file_buf.len());
    if nul_pos == 0 {
        return None;
    }
    let os = OsString::from_wide(&file_buf[..nul_pos]);
    if os.is_empty() {
        None
    } else {
        Some(PathBuf::from(os))
    }
}

/// Returns the available free disk space in bytes on the volume hosting `path` (walking up to
/// the nearest existing ancestor directory if `path` does not exist yet).
pub fn available_disk_space_bytes(path: &Path) -> Option<u64> {
    let mut probe = path;
    while !probe.exists() {
        probe = probe.parent()?;
    }
    let wide = encode_path_wide_nul(probe);
    let mut free_bytes_available: u64 = 0;
    // SAFETY: `wide` is a NUL-terminated UTF-16 path to an existing directory, and
    // `free_bytes_available` is a valid aligned `u64` output pointer.
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_bytes_available),
            None,
            None,
        )
    }
    .ok()?;
    Some(free_bytes_available)
}

/// Extracts the real 32-bit RGBA application icon for an `.exe`, `.lnk`, or file path via
/// `SHGetFileInfoW` + `GetIconInfo` + `GetDIBits`.
pub fn extract_file_icon_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let wide_path = encode_path_wide_nul(path);
    let mut sfi = SHFILEINFOW::default();
    let sfi_size = u32::try_from(size_of::<SHFILEINFOW>()).ok()?;

    // SAFETY: `wide_path` is NUL-terminated UTF-16 and `sfi` has exact struct size; any returned
    // `hIcon` is immediately wrapped in `IconGuard` for guaranteed `DestroyIcon`.
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide_path.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            sfi_size,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if res == 0 {
        return None;
    }
    let icon = IconGuard::new(sfi.hIcon)?;

    let mut icon_info = ICONINFO::default();
    // SAFETY: `icon.handle()` is a valid `HICON`; `GetIconInfo` populates newly allocated GDI
    // bitmaps (`hbmColor`, `hbmMask`) which we immediately wrap in `GdiObjectGuard`.
    unsafe { GetIconInfo(icon.handle(), &mut icon_info) }.ok()?;
    let color_bmp = GdiObjectGuard::from_bitmap(icon_info.hbmColor);
    let mask_bmp = GdiObjectGuard::from_bitmap(icon_info.hbmMask);

    let color_guard = color_bmp.as_ref()?;
    let mut bmp_meta = BITMAP::default();
    let bmp_size = i32::try_from(size_of::<BITMAP>()).ok()?;
    // SAFETY: Queries dimensions of the live `hbmColor` handle into `bmp_meta`.
    let got_meta = unsafe {
        GetObjectW(
            color_guard.as_obj(),
            bmp_size,
            Some((&raw mut bmp_meta).cast::<c_void>()),
        )
    };
    if got_meta == 0 || bmp_meta.bmWidth <= 0 || bmp_meta.bmHeight <= 0 {
        return None;
    }

    let width = u32::try_from(bmp_meta.bmWidth).ok()?;
    let height = u32::try_from(bmp_meta.bmHeight).ok()?;
    let byte_len = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)?;

    let screen_dc = ScreenDcGuard::acquire()?;
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: u32::try_from(size_of::<BITMAPINFOHEADER>()).unwrap_or(40),
            biWidth: bmp_meta.bmWidth,
            biHeight: -bmp_meta.bmHeight, // Top-down scanlines
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [Default::default()],
    };

    let mut pixels = vec![0u8; byte_len];
    // SAFETY: `color_guard` is an unselected bitmap matching `width * height * 4` bytes.
    let lines = unsafe {
        GetDIBits(
            screen_dc.hdc(),
            color_guard.as_bitmap(),
            0,
            height,
            Some(pixels.as_mut_ptr().cast::<c_void>()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return None;
    }

    // Legacy non-32bpp icons return all-zero alpha; reconstruct transparency from `hbmMask`.
    let has_alpha = pixels.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    if !has_alpha {
        if let Some(mask_guard) = mask_bmp.as_ref() {
            let mut mask_pixels = vec![0u8; byte_len];
            let mut mask_bmi = bmi;
            // SAFETY: Reads top-down 32bpp mask bitmap matching the color bitmap dimensions.
            let mask_lines = unsafe {
                GetDIBits(
                    screen_dc.hdc(),
                    mask_guard.as_bitmap(),
                    0,
                    height,
                    Some(mask_pixels.as_mut_ptr().cast::<c_void>()),
                    &mut mask_bmi,
                    DIB_RGB_COLORS,
                )
            };
            if mask_lines != 0 {
                for (px, mask) in pixels
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(mask_pixels.as_chunks::<4>().0.iter())
                {
                    px[3] = if mask[0] == 0 { 255 } else { 0 };
                }
            } else {
                for px in pixels.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
        } else {
            for px in pixels.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
        }
    }

    // Convert BGRA -> RGBA for Slint `SharedPixelBuffer<Rgba8Pixel>`.
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }

    Some((width, height, pixels))
}

/// Launches an application, shortcut (`.lnk`), or file via `ShellExecuteW("open")`.
pub fn launch_target_path(path: &Path) -> Result<(), String> {
    let wide_path = encode_path_wide_nul(path);
    // SAFETY: `wide_path` is a NUL-terminated UTF-16 buffer alive for the duration of `ShellExecuteW`.
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = res.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!(
            "ShellExecuteW(open, {}) failed with code {code}",
            path.display()
        ))
    }
}

/// Opens the built-in Windows Camera app via the `microsoft.windows.camera:` protocol URI.
pub fn open_windows_camera() -> Result<(), String> {
    let wide_uri = encode_wide_nul("microsoft.windows.camera:");
    // SAFETY: `wide_uri` is a valid NUL-terminated UTF-16 buffer alive for `ShellExecuteW`.
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide_uri.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = res.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!(
            "ShellExecuteW(microsoft.windows.camera:) failed with code {code}"
        ))
    }
}

/// Opens a validated `http://` or `https://` URL in the user's default browser.
pub fn open_external_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err("Yalnızca http:// veya https:// bağlantıları açılabilir.".to_owned());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("Bağlantı adresi boşluk içeremez.".to_owned());
    }
    let wide_url = encode_wide_nul(trimmed);
    // SAFETY: `wide_url` is a valid NUL-terminated UTF-16 buffer alive for `ShellExecuteW`.
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide_url.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = res.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!(
            "ShellExecuteW(url) failed with code {code}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_wide_helpers_append_single_nul() {
        let wide = encode_wide_nul("VeilX");
        assert_eq!(wide.last(), Some(&0));
        assert_eq!(wide.len(), 6);

        let path_wide = encode_path_wide_nul(Path::new(r"C:\test.exe"));
        assert_eq!(path_wide.last(), Some(&0));
        assert_eq!(path_wide.len(), 12);
    }

    #[test]
    fn extract_icon_on_nonexistent_path_returns_none() {
        let missing = Path::new(r"C:\__veilx_no_such_app_8f3c__\ghost.exe");
        assert!(extract_file_icon_rgba(missing).is_none());
    }
}
