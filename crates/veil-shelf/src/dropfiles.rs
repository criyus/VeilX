use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

use windows::Win32::UI::Shell::DROPFILES;

use crate::error::ShelfError;

/// Byte size of the Win32 `DROPFILES` header (`pFiles + POINT + fNC + fWide` = 20 bytes).
pub const DROPFILES_HEADER_BYTES: usize = size_of::<DROPFILES>();

/// Encodes `paths` as a double-null-terminated UTF-16 (`CF_HDROP` wide) sequence.
///
/// Each non-empty path is encoded in UTF-16 and terminated with `0x0000`, followed
/// by a final `0x0000` sentinel. Any embedded NUL units are filtered defensively.
pub fn encode_utf16_path_list(paths: &[PathBuf]) -> Vec<u16> {
    let mut wide = Vec::new();
    for path in paths {
        if path.as_os_str().is_empty() {
            continue;
        }
        wide.extend(path.as_os_str().encode_wide().filter(|&unit| unit != 0));
        wide.push(0);
    }
    if wide.is_empty() {
        wide.push(0);
    }
    wide.push(0);
    wide
}

/// Encodes `paths` into the exact binary layout expected in a `CF_HDROP` `HGLOBAL`:
/// a 20-byte `DROPFILES` header (`pFiles = 20`, `pt = (0, 0)`, `fNC = FALSE`,
/// `fWide = TRUE`) immediately followed by double-null-terminated UTF-16LE paths.
pub fn encode_dropfiles_bytes(paths: &[PathBuf]) -> Result<Vec<u8>, ShelfError> {
    let has_non_empty = paths.iter().any(|p| !p.as_os_str().is_empty());
    if !has_non_empty {
        return Err(ShelfError::EmptyDragPaths);
    }

    let wide = encode_utf16_path_list(paths);
    let payload_bytes = wide
        .len()
        .checked_mul(size_of::<u16>())
        .ok_or(ShelfError::BufferOverflow)?;
    let total_bytes = DROPFILES_HEADER_BYTES
        .checked_add(payload_bytes)
        .ok_or(ShelfError::BufferOverflow)?;

    let p_files = u32::try_from(DROPFILES_HEADER_BYTES).map_err(|_| ShelfError::BufferOverflow)?;

    let mut out = Vec::with_capacity(total_bytes);
    // DROPFILES layout (repr(C), 20 bytes total):
    //   pFiles: u32 (offset = 20)
    //   pt.x:   i32 (0)
    //   pt.y:   i32 (0)
    //   fNC:    i32 (0 / FALSE)
    //   fWide:  i32 (1 / TRUE)
    out.extend_from_slice(&p_files.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes());

    for unit in wide {
        out.extend_from_slice(&unit.to_le_bytes());
    }

    Ok(out)
}

/// Decodes a wide (`fWide != 0`) `DROPFILES` byte buffer back into its list of [`PathBuf`]s.
///
/// Returns `None` if the header is truncated, malformed, or not UTF-16 wide encoded.
pub fn decode_dropfiles_bytes(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    if bytes.len() < DROPFILES_HEADER_BYTES {
        return None;
    }

    let p_files = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let f_wide = i32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    if f_wide == 0 {
        return None;
    }

    let offset = usize::try_from(p_files).ok()?;
    if offset < DROPFILES_HEADER_BYTES || offset > bytes.len() {
        return None;
    }

    let payload = &bytes[offset..];
    if !payload.len().is_multiple_of(2) {
        return None;
    }

    let (chunks, _) = payload.as_chunks::<2>();
    let units: Vec<u16> = chunks.iter().map(|&chunk| u16::from_le_bytes(chunk)).collect();

    let mut paths = Vec::new();
    let mut start = 0;
    while start < units.len() {
        let rel_end = units[start..].iter().position(|&u| u == 0)?;
        if rel_end == 0 {
            // Reached the double-null sentinel.
            break;
        }
        let end = start + rel_end;
        let os = OsString::from_wide(&units[start..end]);
        paths.push(PathBuf::from(os));
        start = end + 1;
    }

    Some(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropfiles_header_size_matches_win32_spec() {
        assert_eq!(DROPFILES_HEADER_BYTES, 20);
    }

    #[test]
    fn encode_utf16_path_list_double_null_terminates_multiple_paths() {
        let paths = vec![
            PathBuf::from(r"C:\Users\Demo\a.txt"),
            PathBuf::from(r"D:\Türkçe Klasör\ödev_1.pdf"),
        ];

        let wide = encode_utf16_path_list(&paths);
        assert!(wide.len() >= 2);
        assert_eq!(wide[wide.len() - 1], 0);
        assert_eq!(wide[wide.len() - 2], 0);

        // Exactly one single NUL between the two paths, plus double NUL at the end.
        let nul_count = wide.iter().filter(|&&u| u == 0).count();
        assert_eq!(nul_count, 3);
    }

    #[test]
    fn encode_and_decode_dropfiles_roundtrip_preserves_unicode_paths() -> Result<(), ShelfError> {
        let paths = vec![
            PathBuf::from(r"C:\Users\User\Desktop\notlar.md"),
            PathBuf::from(r"E:\Medya\Şarkı — Özel Kapak.png"),
        ];

        let encoded = encode_dropfiles_bytes(&paths)?;
        // Verify header fields: pFiles = 20, fWide = 1.
        assert_eq!(&encoded[0..4], &20u32.to_le_bytes());
        assert_eq!(&encoded[16..20], &1i32.to_le_bytes());

        let decoded = decode_dropfiles_bytes(&encoded);
        assert_eq!(decoded, Some(paths));
        Ok(())
    }

    #[test]
    fn encode_dropfiles_rejects_empty_path_list() {
        let empty: Vec<PathBuf> = Vec::new();
        assert!(matches!(
            encode_dropfiles_bytes(&empty),
            Err(ShelfError::EmptyDragPaths)
        ));

        let blank_only = vec![PathBuf::new()];
        assert!(matches!(
            encode_dropfiles_bytes(&blank_only),
            Err(ShelfError::EmptyDragPaths)
        ));
    }
}
