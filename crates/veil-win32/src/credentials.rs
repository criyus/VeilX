//! Encrypted per-profile API key storage backed by Windows Credential Manager
//! (`CredWriteW` / `CredReadW` / `CredDeleteW`).
//!
//! Secret values are NEVER written to `config.toml`, tracing logs, or stdout/stderr.

use std::ffi::c_void;
use std::ptr;

use veil_core::AssistantProviderPreset;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};

use crate::Win32Error;

struct CredFreeGuard(*mut CREDENTIALW);

impl Drop for CredFreeGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by a successful `CredReadW` call and has not been
            // freed yet; `CredFree` releases the OS-allocated `CREDENTIALW` buffer exactly once.
            unsafe {
                CredFree(self.0 as *const c_void);
            }
        }
    }
}

fn encode_wide_nul(s: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    wide.push(0);
    wide
}

/// Stores or overwrites an API key securely in Windows Credential Manager under `target`.
pub fn store_assistant_api_key(target: &str, api_key: &str) -> Result<(), Win32Error> {
    let target_trimmed = target.trim();
    let key_trimmed = api_key.trim();
    if target_trimmed.is_empty() {
        return Ok(());
    }
    if key_trimmed.is_empty() {
        return delete_assistant_api_key(target_trimmed);
    }

    let mut target_w = encode_wide_nul(target_trimmed);
    let mut user_w = encode_wide_nul("VeilX");
    let mut blob = key_trimmed.as_bytes().to_vec();
    let blob_len = u32::try_from(blob.len()).map_err(|_| Win32Error::WindowsApi {
        context: "CredWriteW(blob_size)",
        source: windows::core::Error::empty(),
    })?;

    let cred = CREDENTIALW {
        Flags: windows::Win32::Security::Credentials::CRED_FLAGS(0),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target_w.as_mut_ptr()),
        Comment: PWSTR::null(),
        LastWritten: Default::default(),
        CredentialBlobSize: blob_len,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: ptr::null_mut(),
        TargetAlias: PWSTR::null(),
        UserName: PWSTR(user_w.as_mut_ptr()),
    };

    // SAFETY: `cred` points to valid, live null-terminated UTF-16 strings (`target_w`, `user_w`)
    // and a live byte slice (`blob`) whose exact length is passed in `CredentialBlobSize` for the
    // full duration of the synchronous `CredWriteW` call.
    let res = unsafe { CredWriteW(&cred, 0) };

    // Scrub transient secret buffer from process heap memory before returning.
    blob.fill(0);

    res.map_err(|source| Win32Error::WindowsApi {
        context: "CredWriteW",
        source,
    })
}

/// Loads a stored API key from Windows Credential Manager (`Ok(None)` when absent).
pub fn load_assistant_api_key(target: &str) -> Result<Option<String>, Win32Error> {
    let target_trimmed = target.trim();
    if target_trimmed.is_empty() {
        return Ok(None);
    }
    let target_w = encode_wide_nul(target_trimmed);
    let mut raw_ptr: *mut CREDENTIALW = ptr::null_mut();

    // SAFETY: `target_w` is a valid null-terminated UTF-16 string and `raw_ptr` is a valid out
    // pointer; Windows allocates the returned `CREDENTIALW` which is freed by `CredFreeGuard`.
    let res = unsafe { CredReadW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, Some(0), &mut raw_ptr) };

    if let Err(err) = res {
        if err.code() == ERROR_NOT_FOUND.to_hresult() {
            return Ok(None);
        }
        return Err(Win32Error::WindowsApi {
            context: "CredReadW",
            source: err,
        });
    }

    let _guard = CredFreeGuard(raw_ptr);
    if raw_ptr.is_null() {
        return Ok(None);
    }

    // SAFETY: `CredReadW` succeeded and returned a non-null `CREDENTIALW` pointer whose
    // `CredentialBlob` buffer (when non-null) is valid for `CredentialBlobSize` bytes.
    let secret = unsafe {
        let cred = &*raw_ptr;
        if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
            None
        } else {
            let bytes = std::slice::from_raw_parts(
                cred.CredentialBlob,
                usize::try_from(cred.CredentialBlobSize).unwrap_or(0),
            );
            let decoded = String::from_utf8_lossy(bytes).trim().to_owned();
            if decoded.is_empty() {
                None
            } else {
                Some(decoded)
            }
        }
    };

    Ok(secret)
}

/// Deletes a stored API key from Windows Credential Manager (no-op if not present).
pub fn delete_assistant_api_key(target: &str) -> Result<(), Win32Error> {
    let target_trimmed = target.trim();
    if target_trimmed.is_empty() {
        return Ok(());
    }
    let target_w = encode_wide_nul(target_trimmed);

    // SAFETY: `target_w` is a valid null-terminated UTF-16 string passed to `CredDeleteW`.
    let res = unsafe { CredDeleteW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, Some(0)) };
    if let Err(err) = res {
        if err.code() == ERROR_NOT_FOUND.to_hresult() {
            return Ok(());
        }
        return Err(Win32Error::WindowsApi {
            context: "CredDeleteW",
            source: err,
        });
    }
    Ok(())
}

/// Returns `true` if a non-empty API key is stored in Windows Credential Manager for `target`.
pub fn has_assistant_api_key(target: &str) -> bool {
    matches!(load_assistant_api_key(target), Ok(Some(key)) if !key.is_empty())
}

/// Returns the isolated Windows Credential Manager target name for `preset`
/// (`VeilX_Assistant_provider_<credential_key>`).
pub fn provider_credential_target(preset: AssistantProviderPreset) -> String {
    preset.credential_target_name()
}

/// Stores or overwrites an API key strictly for `preset` without touching other providers.
pub fn store_provider_api_key(
    preset: AssistantProviderPreset,
    api_key: &str,
) -> Result<(), Win32Error> {
    store_assistant_api_key(&provider_credential_target(preset), api_key)
}

/// Loads the API key stored strictly for `preset` (`Ok(None)` when absent).
pub fn load_provider_api_key(preset: AssistantProviderPreset) -> Result<Option<String>, Win32Error> {
    load_assistant_api_key(&provider_credential_target(preset))
}

/// Deletes the API key stored strictly for `preset`, leaving all other providers untouched.
pub fn delete_provider_api_key(preset: AssistantProviderPreset) -> Result<(), Win32Error> {
    delete_assistant_api_key(&provider_credential_target(preset))
}

/// Returns `true` if a non-empty API key is stored strictly for `preset`.
pub fn has_provider_api_key(preset: AssistantProviderPreset) -> bool {
    has_assistant_api_key(&provider_credential_target(preset))
}

/// Windows Credential Manager target name for the voice engine's cloud STT API key.
pub const VOICE_STT_CREDENTIAL_TARGET: &str = "VeilX_Voice_SttApiKey";

/// Stores or overwrites the voice cloud STT API key in Windows Credential Manager.
pub fn store_voice_stt_api_key(api_key: &str) -> Result<(), Win32Error> {
    store_assistant_api_key(VOICE_STT_CREDENTIAL_TARGET, api_key)
}

/// Loads the voice cloud STT API key from Windows Credential Manager (`Ok(None)` when absent).
pub fn load_voice_stt_api_key() -> Result<Option<String>, Win32Error> {
    load_assistant_api_key(VOICE_STT_CREDENTIAL_TARGET)
}

/// Deletes the voice cloud STT API key from Windows Credential Manager (no-op if absent).
pub fn delete_voice_stt_api_key() -> Result<(), Win32Error> {
    delete_assistant_api_key(VOICE_STT_CREDENTIAL_TARGET)
}

/// Returns `true` if a non-empty voice cloud STT API key is stored in Windows Credential Manager.
pub fn has_voice_stt_api_key() -> bool {
    has_assistant_api_key(VOICE_STT_CREDENTIAL_TARGET)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_manager_roundtrip_write_read_delete() {
        let target = format!("VeilX_Assistant_Test_{}", std::process::id());
        let _ = delete_assistant_api_key(&target);

        assert!(!has_assistant_api_key(&target));
        assert!(store_assistant_api_key(&target, "sk-veilx-test-token").is_ok());
        assert!(has_assistant_api_key(&target));
        assert_eq!(
            load_assistant_api_key(&target).ok().flatten().as_deref(),
            Some("sk-veilx-test-token")
        );

        assert!(delete_assistant_api_key(&target).is_ok());
        assert!(!has_assistant_api_key(&target));
        assert_eq!(load_assistant_api_key(&target).ok().flatten(), None);
    }

    #[test]
    fn provider_credential_targets_are_isolated_per_provider() {
        assert_eq!(
            provider_credential_target(AssistantProviderPreset::OpenAi),
            "VeilX_Assistant_provider_openai"
        );
        assert_eq!(
            provider_credential_target(AssistantProviderPreset::Gemini),
            "VeilX_Assistant_provider_gemini"
        );
        assert_eq!(
            provider_credential_target(AssistantProviderPreset::Groq),
            "VeilX_Assistant_provider_groq"
        );
        assert_ne!(
            provider_credential_target(AssistantProviderPreset::Groq),
            provider_credential_target(AssistantProviderPreset::Gemini)
        );

        let pid = std::process::id();
        let target_a = format!("VeilX_Assistant_Test_provider_groq_{pid}");
        let target_b = format!("VeilX_Assistant_Test_provider_gemini_{pid}");
        let _ = delete_assistant_api_key(&target_a);
        let _ = delete_assistant_api_key(&target_b);

        assert!(store_assistant_api_key(&target_a, "sk-groq-test").is_ok());
        assert!(store_assistant_api_key(&target_b, "sk-gemini-test").is_ok());
        assert!(delete_assistant_api_key(&target_a).is_ok());

        assert!(!has_assistant_api_key(&target_a));
        assert_eq!(
            load_assistant_api_key(&target_b).ok().flatten().as_deref(),
            Some("sk-gemini-test")
        );
        let _ = delete_assistant_api_key(&target_b);
    }
}
