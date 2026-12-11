use std::path::Path;

use tracing::{debug, trace};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
    REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};

use crate::error::Win32Error;

const RUN_SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE_NAME: PCWSTR = w!("VeilX");
const REG_EXPAND_SZ_RAW: u32 = 2;

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            // SAFETY: `self.0` is an open HKEY acquired via `RegCreateKeyExW` or `RegOpenKeyExW`
            // and closed once on drop.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }
}

/// Enables or disables automatic launch at Windows sign-in for the current executable
/// using `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\VeilX` (no admin required).
pub fn set_autostart(enabled: bool) -> Result<(), Win32Error> {
    let exe_path = std::env::current_exe().map_err(Win32Error::CurrentExeUnavailable)?;
    set_autostart_for_exe(enabled, &exe_path)
}

/// Writes or removes the Windows `Run` registry entry pointing to `exe_path`.
pub fn set_autostart_for_exe(enabled: bool, exe_path: &Path) -> Result<(), Win32Error> {
    if enabled {
        let mut hkey = HKEY::default();
        // SAFETY: `RUN_SUBKEY` is a static null-terminated UTF-16 string and `hkey` receives
        // the opened/created `HKCU\...\Run` handle.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN_SUBKEY,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(Win32Error::RegistryError {
                context: "RegCreateKeyExW(Run)",
                code: status.0,
            });
        }
        let key_guard = RegKeyGuard(hkey);

        let command = format_autostart_command(exe_path);
        let bytes = encode_utf16le_nul(&command);

        // SAFETY: `key_guard.0` is a valid key handle, `VALUE_NAME` is a static null-terminated
        // UTF-16 string, and `bytes` holds valid null-terminated UTF-16LE `REG_SZ` data.
        let write_status =
            unsafe { RegSetValueExW(key_guard.0, VALUE_NAME, None, REG_SZ, Some(&bytes)) };
        if write_status != ERROR_SUCCESS {
            return Err(Win32Error::RegistryError {
                context: "RegSetValueExW(VeilX)",
                code: write_status.0,
            });
        }

        debug!(command = %command, "enabled Windows HKCU autostart");
        Ok(())
    } else {
        let mut hkey = HKEY::default();
        // SAFETY: `RUN_SUBKEY` is a static null-terminated UTF-16 string and `hkey` receives the
        // opened registry handle if it exists.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                RUN_SUBKEY,
                None,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            trace!("HKCU Run key absent while disabling autostart");
            return Ok(());
        }
        if status != ERROR_SUCCESS {
            return Err(Win32Error::RegistryError {
                context: "RegOpenKeyExW(Run delete)",
                code: status.0,
            });
        }
        let key_guard = RegKeyGuard(hkey);

        // SAFETY: `key_guard.0` is a valid key opened with `KEY_SET_VALUE` and `VALUE_NAME` is a
        // static null-terminated UTF-16 string.
        let del_status = unsafe { RegDeleteValueW(key_guard.0, VALUE_NAME) };
        if del_status != ERROR_SUCCESS && del_status != ERROR_FILE_NOT_FOUND {
            return Err(Win32Error::RegistryError {
                context: "RegDeleteValueW(VeilX)",
                code: del_status.0,
            });
        }

        debug!("disabled Windows HKCU autostart");
        Ok(())
    }
}

/// Checks whether the `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\VeilX` value exists.
pub fn is_autostart_enabled() -> Result<bool, Win32Error> {
    let mut hkey = HKEY::default();
    // SAFETY: `RUN_SUBKEY` is a static null-terminated UTF-16 string and `hkey` receives the
    // opened read-only key handle.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_SUBKEY,
            None,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    if status != ERROR_SUCCESS {
        return Err(Win32Error::RegistryError {
            context: "RegOpenKeyExW(Run query)",
            code: status.0,
        });
    }
    let key_guard = RegKeyGuard(hkey);

    let mut value_type = REG_VALUE_TYPE::default();
    let mut byte_len: u32 = 0;
    // SAFETY: Querying size only (`lpdata = None`) with valid `value_type` and `byte_len` pointers.
    let query_status = unsafe {
        RegQueryValueExW(
            key_guard.0,
            VALUE_NAME,
            None,
            Some(&mut value_type),
            None,
            Some(&mut byte_len),
        )
    };

    if query_status == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    if query_status != ERROR_SUCCESS {
        return Err(Win32Error::RegistryError {
            context: "RegQueryValueExW(VeilX)",
            code: query_status.0,
        });
    }

    let is_string_type = value_type == REG_SZ || value_type.0 == REG_EXPAND_SZ_RAW;
    Ok(is_string_type && byte_len > 2)
}

fn format_autostart_command(exe_path: &Path) -> String {
    format!("\"{}\"", exe_path.display())
}

fn encode_utf16le_nul(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((text.len() + 1) * 2);
    for unit in text.encode_utf16().chain(std::iter::once(0u16)) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn autostart_command_quotes_paths_with_spaces() {
        let path = PathBuf::from(r"C:\Program Files\VeilX\VeilX.exe");
        assert_eq!(
            format_autostart_command(&path),
            "\"C:\\Program Files\\VeilX\\VeilX.exe\""
        );
    }

    #[test]
    fn utf16le_encoding_appends_null_terminator() {
        let encoded = encode_utf16le_nul("AB");
        assert_eq!(encoded, vec![b'A', 0, b'B', 0, 0, 0]);
    }
}
