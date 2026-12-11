use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use veil_core::{HotkeyModifiers, HotkeySpec, IslandCommand};
use tokio::sync::mpsc;
use tracing::{debug, info, trace, warn};
use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_HOTKEY, WM_QUIT,
};

use crate::error::Win32Error;

/// Win32 hotkey identifier for global microphone mute toggling.
pub const HOTKEY_ID_MIC_MUTE: i32 = 1;

/// Ordered fallback shortcuts tried when the preferred shortcut is already registered.
const FALLBACK_MIC_MUTE_HOTKEYS: [&str; 3] = ["Alt+Shift+M", "Ctrl+Shift+M", "Ctrl+Alt+M"];

/// RAII global hotkey listener backed strictly by Win32 `RegisterHotKey` + blocking
/// `GetMessageW` (zero CPU at idle; no `WH_KEYBOARD_LL` hook is ever installed).
pub struct HotkeyWatcher {
    thread_id: Arc<AtomicU32>,
    active_label: Option<String>,
    handle: Option<JoinHandle<()>>,
}

impl HotkeyWatcher {
    /// Spawns a lightweight thread that tries registering `preferred_hotkey` first, then
    /// falls back sequentially through `Alt+Shift+M`, `Ctrl+Shift+M`, and `Ctrl+Alt+M`
    /// whenever `ERROR_HOTKEY_ALREADY_REGISTERED` (`0x80070581`) occurs.
    ///
    /// Never fails startup when shortcuts are occupied; if every candidate is taken, logs
    /// a warning and returns `Ok` with [`HotkeyWatcher::active_hotkey_label`] equal to `None`.
    pub fn start(
        command_tx: mpsc::Sender<IslandCommand>,
        preferred_hotkey: &str,
    ) -> Result<Self, Win32Error> {
        let candidates = build_candidate_specs(preferred_hotkey);
        let thread_id = Arc::new(AtomicU32::new(0));
        let worker_tid = Arc::clone(&thread_id);
        let (init_tx, init_rx) = std_mpsc::sync_channel::<Option<String>>(1);

        let handle = thread::Builder::new()
            .name("island-hotkey".to_owned())
            .spawn(move || {
                run_hotkey_loop(command_tx, candidates, worker_tid, init_tx);
            })
            .map_err(|source| Win32Error::ThreadSpawn {
                name: "island-hotkey",
                source,
            })?;

        let active_label = init_rx.recv().unwrap_or(None);
        Ok(Self {
            thread_id,
            active_label,
            handle: Some(handle),
        })
    }

    /// Returns the canonical label of the registered global hotkey (e.g. `Some("Alt+Shift+M")`),
    /// or `None` if all candidates were unavailable.
    pub fn active_hotkey_label(&self) -> Option<&str> {
        self.active_label.as_deref()
    }

    /// Returns `true` when a global microphone mute hotkey was successfully registered.
    pub const fn is_registered(&self) -> bool {
        self.active_label.is_some()
    }

    /// Posts `WM_QUIT` to the hotkey thread, unregisters the hotkey, and joins the thread.
    pub fn stop(mut self) {
        self.request_stop();
        if let Some(handle) = self.handle.take() {
            if let Err(err) = handle.join() {
                warn!(?err, "hotkey thread panicked during shutdown");
            }
        }
    }

    fn request_stop(&self) {
        let tid = self.thread_id.swap(0, Ordering::AcqRel);
        if tid != 0 {
            // SAFETY: `tid` is the live OS thread ID of our hotkey thread whose Win32 message
            // queue was created prior to publishing `tid`; `PostThreadMessageW(WM_QUIT)` wakes
            // its blocking `GetMessageW` call cleanly.
            if let Err(err) = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) } {
                trace!(error = %err, tid, "PostThreadMessageW(WM_QUIT) failed (hotkey thread likely exited)");
            }
        }
    }
}

impl Drop for HotkeyWatcher {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn build_candidate_specs(preferred: &str) -> Vec<HotkeySpec> {
    let mut candidates: Vec<HotkeySpec> = Vec::with_capacity(4);

    match HotkeySpec::parse(preferred) {
        Ok(spec) => candidates.push(spec),
        Err(err) => {
            warn!(
                configured = preferred,
                error = %err,
                "invalid mic_mute_hotkey in config.toml; falling back to default shortcut list"
            );
        }
    }

    for fallback in FALLBACK_MIC_MUTE_HOTKEYS {
        if let Ok(spec) = HotkeySpec::parse(fallback) {
            if !candidates.contains(&spec) {
                candidates.push(spec);
            }
        }
    }

    candidates
}

fn to_win32_modifiers(modifiers: HotkeyModifiers) -> HOT_KEY_MODIFIERS {
    let mut flags = MOD_NOREPEAT;
    if modifiers.ctrl {
        flags |= MOD_CONTROL;
    }
    if modifiers.alt {
        flags |= MOD_ALT;
    }
    if modifiers.shift {
        flags |= MOD_SHIFT;
    }
    if modifiers.win {
        flags |= MOD_WIN;
    }
    flags
}

fn run_hotkey_loop(
    command_tx: mpsc::Sender<IslandCommand>,
    candidates: Vec<HotkeySpec>,
    thread_id_slot: Arc<AtomicU32>,
    init_tx: std_mpsc::SyncSender<Option<String>>,
) {
    // Force creation of this thread's Win32 message queue before exposing its thread ID.
    let mut dummy = MSG::default();
    // SAFETY: `PeekMessageW` with `PM_NOREMOVE` and a valid `MSG` creates the thread message queue.
    let _ = unsafe { PeekMessageW(&mut dummy, None, 0, 0, PM_NOREMOVE) };

    let already_registered_hr = ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult();
    let mut registered_label: Option<String> = None;

    for spec in &candidates {
        let Some(vk) = spec.virtual_key_code() else {
            continue;
        };
        let mods = to_win32_modifiers(spec.modifiers);
        let label = spec.label();

        // SAFETY: Registers a thread-associated global hotkey via Win32 `RegisterHotKey`
        // (zero keyboard hooks). Paired with `UnregisterHotKey` before this thread exits.
        match unsafe { RegisterHotKey(None, HOTKEY_ID_MIC_MUTE, mods, vk) } {
            Ok(()) => {
                registered_label = Some(label);
                break;
            }
            Err(err) if err.code() == already_registered_hr => {
                warn!(
                    hotkey = %label,
                    error = %err,
                    "global hotkey already registered by another app; trying next fallback"
                );
            }
            Err(err) => {
                warn!(
                    hotkey = %label,
                    error = %err,
                    "RegisterHotKey failed; trying next fallback"
                );
            }
        }
    }

    let Some(active_label) = registered_label else {
        warn!("all global microphone mute hotkey candidates are unavailable; continuing without global shortcut");
        let _ = init_tx.send(None);
        return;
    };

    // SAFETY: `GetCurrentThreadId` is a thread-safe read-only OS query.
    let tid = unsafe { GetCurrentThreadId() };
    thread_id_slot.store(tid, Ordering::Release);
    info!(tid, hotkey = %active_label, "registered global microphone mute hotkey");
    let _ = init_tx.send(Some(active_label.clone()));

    let mut msg = MSG::default();
    loop {
        // SAFETY: Blocking `GetMessageW` consumes 0% CPU until `WM_HOTKEY` or `WM_QUIT` arrives.
        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if status.0 == 0 {
            debug!("hotkey thread received WM_QUIT");
            break;
        }
        if status.0 == -1 {
            warn!("GetMessageW returned -1 on hotkey thread; stopping");
            break;
        }

        if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == HOTKEY_ID_MIC_MUTE {
            debug!(hotkey = %active_label, "global microphone mute hotkey triggered");
            if let Err(err) = command_tx.try_send(IslandCommand::ToggleMicMute) {
                warn!(error = %err, "failed to forward ToggleMicMute from hotkey thread");
            }
        }
    }

    thread_id_slot.store(0, Ordering::Release);

    // SAFETY: Unregisters the hotkey previously registered on this exact thread.
    if let Err(err) = unsafe { UnregisterHotKey(None, HOTKEY_ID_MIC_MUTE) } {
        trace!(error = %err, "UnregisterHotKey returned error on thread exit");
    } else {
        debug!(hotkey = %active_label, "unregistered global microphone mute hotkey");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_candidate_specs_prioritizes_preferred_and_deduplicates_fallbacks() {
        let custom = build_candidate_specs("Win+Alt+M");
        let labels: Vec<String> = custom.iter().map(HotkeySpec::label).collect();
        assert_eq!(
            labels,
            vec!["Win+Alt+M", "Alt+Shift+M", "Ctrl+Shift+M", "Ctrl+Alt+M"]
        );

        let default_dup = build_candidate_specs("ctrl + shift + m");
        let labels_dup: Vec<String> = default_dup.iter().map(HotkeySpec::label).collect();
        assert_eq!(
            labels_dup,
            vec!["Ctrl+Shift+M", "Alt+Shift+M", "Ctrl+Alt+M"]
        );

        let invalid = build_candidate_specs("not-a-hotkey");
        let labels_invalid: Vec<String> = invalid.iter().map(HotkeySpec::label).collect();
        assert_eq!(
            labels_invalid,
            vec!["Alt+Shift+M", "Ctrl+Shift+M", "Ctrl+Alt+M"]
        );
    }

    #[test]
    fn hotkey_watcher_starts_and_stops_cleanly() -> Result<(), Win32Error> {
        let (cmd_tx, _cmd_rx) = mpsc::channel(4);
        let watcher = HotkeyWatcher::start(cmd_tx, "Alt+Shift+M")?;
        watcher.stop();
        Ok(())
    }
}
