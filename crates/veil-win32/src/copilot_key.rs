//! Anti-cheat-friendly voice trigger (`Alt+Shift+V` via `RegisterHotKey`) and optional
//! hardware Copilot key (`LWIN + LSHIFT + VK_F23`) handler with automatic physical unhooking
//! (`UnhookWindowsHookEx`) during fullscreen applications and `GameStrip` games.
//!
//! Safety & anti-cheat invariants:
//! - `WH_KEYBOARD_LL` is NEVER installed by default (`copilot_key_enabled = false`,
//!   `copilot_key_suppress_hook = false`).
//! - Even when Copilot key is enabled, `RegisterHotKey(MOD_WIN | MOD_SHIFT | MOD_NOREPEAT, VK_F23)`
//!   is always tried first; the low-level hook is ONLY installed if Windows returns
//!   `ERROR_HOTKEY_ALREADY_REGISTERED` AND `copilot_key_suppress_hook == true` AND the hook
//!   is NOT suspended.
//! - Calling [`VoiceTriggerWatcher::set_hook_suspended(true)`] physically removes the hook
//!   from Windows via `UnhookWindowsHookEx` (never merely ignores events).
//! - The hook callback performs ZERO logging, ZERO I/O, ZERO mutex locking, and ZERO heap
//!   allocation — only a single lock-free `try_send(())` and immediate return.

use std::cell::Cell;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};

use tokio::sync::mpsc;
use tracing::{debug, info, trace, warn};
use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    VK_LSHIFT, VK_LWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PeekMessageW, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT,
    MSG, PM_NOREMOVE, WH_KEYBOARD_LL, WM_APP, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_QUIT,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::error::Win32Error;

/// Win32 hotkey ID for standard `Alt+Shift+V` manual voice trigger.
pub const HOTKEY_ID_VOICE_ALT_SHIFT_V: i32 = 10;
/// Win32 hotkey ID for hardware Copilot key (`Win+Shift+F23`) when not claimed by Windows.
pub const HOTKEY_ID_VOICE_COPILOT: i32 = 11;

/// Virtual key code for `'V'` (`0x56`).
pub const VK_V_CODE: u32 = 0x56;
/// Virtual key code for `VK_F23` (`0x86`), emitted by the Windows Copilot hardware key chord.
pub const VK_F23_CODE: u32 = 0x86;

const WM_APP_RECONFIGURE: u32 = WM_APP + 20;
const WM_APP_SET_SUSPENDED: u32 = WM_APP + 21;

/// Runtime configuration controlling manual voice triggers and optional Copilot key suppression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceTriggerConfig {
    /// Register standard `Alt+Shift+V` (`RegisterHotKey`, 0 hooks, 100% anti-cheat safe).
    pub voice_hotkey_enabled: bool,
    /// Listen for hardware Copilot key (`Win+Shift+F23`).
    pub copilot_key_enabled: bool,
    /// Permit `WH_KEYBOARD_LL` suppression ONLY when Windows already claims `Win+Shift+F23`.
    pub copilot_key_suppress_hook: bool,
}

impl Default for VoiceTriggerConfig {
    fn default() -> Self {
        Self {
            voice_hotkey_enabled: true,
            copilot_key_enabled: false,
            copilot_key_suppress_hook: false,
        }
    }
}

/// Pure decision function for [`copilot_ll_keyboard_proc`] (unit-tested without OS hooks).
///
/// Returns `(swallow_event, emit_trigger, next_f23_held)`.
#[must_use]
pub const fn classify_copilot_hook_event(
    vk_code: u32,
    msg: u32,
    lwin_down: bool,
    lshift_down: bool,
    f23_held: bool,
) -> (bool, bool, bool) {
    if vk_code != VK_F23_CODE {
        return (false, false, f23_held);
    }

    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if lwin_down && lshift_down {
                if !f23_held {
                    (true, true, true)
                } else {
                    // Ignore key auto-repeat while still swallowing the held Copilot chord.
                    (true, false, true)
                }
            } else {
                (false, false, f23_held)
            }
        }
        WM_KEYUP | WM_SYSKEYUP => {
            if f23_held {
                (true, false, false)
            } else {
                (false, false, false)
            }
        }
        _ => (false, false, f23_held),
    }
}

struct HookThreadState {
    trigger_tx: mpsc::Sender<()>,
    f23_held: bool,
}

thread_local! {
    static COPILOT_HOOK_STATE: Cell<*mut HookThreadState> = const { Cell::new(ptr::null_mut()) };
}

// SAFETY: `copilot_ll_keyboard_proc` is a Win32 `WH_KEYBOARD_LL` callback invoked synchronously
// on the exact thread that called `SetWindowsHookExW`. `COPILOT_HOOK_STATE` points to a
// stack/thread-owned `HookThreadState` installed before hooking and cleared immediately after
// `UnhookWindowsHookEx`. When `code == HC_ACTION` (`>= 0`), `lparam` points to a valid
// `KBDLLHOOKSTRUCT` provided by Windows for the duration of this call. Zero I/O, zero locks,
// zero logging, and zero allocations occur inside this callback.
unsafe extern "system" fn copilot_ll_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code < 0 || code != HC_ACTION as i32 {
        // SAFETY: Standard Win32 hook chain pass-through for non-action codes.
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let kb_ptr = lparam.0 as *const KBDLLHOOKSTRUCT;
    if kb_ptr.is_null() {
        // SAFETY: Standard Win32 hook chain pass-through when struct pointer is null.
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    // SAFETY: Windows guarantees `kb_ptr` is valid for `HC_ACTION` in `WH_KEYBOARD_LL`.
    let vk_code = unsafe { (*kb_ptr).vkCode };
    if vk_code != VK_F23_CODE {
        // Fast path: every non-F23 key passes through untouched in sub-microsecond time.
        // SAFETY: Standard Win32 hook chain pass-through.
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let msg = wparam.0 as u32;
    // SAFETY: `GetAsyncKeyState` is a non-blocking read-only query of key down state.
    let lwin_down = unsafe { GetAsyncKeyState(i32::from(VK_LWIN.0)) < 0 };
    // SAFETY: `GetAsyncKeyState` is a non-blocking read-only query of key down state.
    let lshift_down = unsafe { GetAsyncKeyState(i32::from(VK_LSHIFT.0)) < 0 };

    let state_ptr = COPILOT_HOOK_STATE.with(Cell::get);
    if state_ptr.is_null() {
        // SAFETY: Standard Win32 hook chain pass-through when state is absent.
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    // SAFETY: `state_ptr` is owned exclusively by this hook thread while the hook is installed.
    let state = unsafe { &mut *state_ptr };
    let (swallow, emit_trigger, next_held) =
        classify_copilot_hook_event(vk_code, msg, lwin_down, lshift_down, state.f23_held);
    state.f23_held = next_held;

    if emit_trigger {
        // Lock-free, allocation-free bounded `try_send` — never blocks the Windows input queue.
        let _ = state.trigger_tx.try_send(());
    }

    if swallow {
        LRESULT(1)
    } else {
        // SAFETY: Standard Win32 hook chain pass-through.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// RAII voice trigger watcher managing `Alt+Shift+V` (`RegisterHotKey`), optional Copilot key
/// (`Win+Shift+F23`), and anti-cheat-safe physical hook suspension during fullscreen/games.
pub struct VoiceTriggerWatcher {
    thread_id: Arc<AtomicU32>,
    config: Arc<Mutex<VoiceTriggerConfig>>,
    suspended: Arc<AtomicBool>,
    hook_installed: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl VoiceTriggerWatcher {
    /// Spawns a lightweight Win32 message-loop thread for voice triggers (0% idle CPU).
    pub fn start(
        trigger_tx: mpsc::Sender<()>,
        initial_config: VoiceTriggerConfig,
    ) -> Result<Self, Win32Error> {
        let thread_id = Arc::new(AtomicU32::new(0));
        let config = Arc::new(Mutex::new(initial_config));
        let suspended = Arc::new(AtomicBool::new(false));
        let hook_installed = Arc::new(AtomicBool::new(false));

        let worker_tid = Arc::clone(&thread_id);
        let worker_cfg = Arc::clone(&config);
        let worker_suspended = Arc::clone(&suspended);
        let worker_hook_flag = Arc::clone(&hook_installed);
        let (init_tx, init_rx) = std_mpsc::sync_channel::<()>(1);

        let handle = thread::Builder::new()
            .name("veil-voice-trigger".to_owned())
            .spawn(move || {
                run_voice_trigger_loop(
                    trigger_tx,
                    worker_cfg,
                    worker_suspended,
                    worker_hook_flag,
                    worker_tid,
                    init_tx,
                );
            })
            .map_err(|source| Win32Error::ThreadSpawn {
                name: "veil-voice-trigger",
                source,
            })?;

        let _ = init_rx.recv();
        Ok(Self {
            thread_id,
            config,
            suspended,
            hook_installed,
            handle: Some(handle),
        })
    }

    /// Updates voice hotkey / Copilot key settings live without restarting the thread.
    pub fn update_config(&self, next: VoiceTriggerConfig) {
        {
            let mut guard = lock_unpoisoned(&self.config);
            if *guard == next {
                return;
            }
            *guard = next;
        }
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            // SAFETY: `tid` is our live watcher thread ID whose message queue exists.
            let _ = unsafe { PostThreadMessageW(tid, WM_APP_RECONFIGURE, WPARAM(0), LPARAM(0)) };
        }
    }

    /// Suspends (`true`) or resumes (`false`) the optional `WH_KEYBOARD_LL` Copilot hook.
    ///
    /// When `suspended == true` (e.g. fullscreen game / `GameStrip`), the watcher thread
    /// physically removes the hook from Windows via `UnhookWindowsHookEx`.
    pub fn set_hook_suspended(&self, suspended: bool) {
        let prev = self.suspended.swap(suspended, Ordering::AcqRel);
        if prev == suspended {
            return;
        }
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            // SAFETY: `tid` is our live watcher thread ID whose message queue exists.
            let _ = unsafe {
                PostThreadMessageW(
                    tid,
                    WM_APP_SET_SUSPENDED,
                    WPARAM(usize::from(suspended)),
                    LPARAM(0),
                )
            };
        }
    }

    /// Returns `true` when the optional `WH_KEYBOARD_LL` hook is currently installed.
    #[must_use]
    pub fn is_hook_installed(&self) -> bool {
        self.hook_installed.load(Ordering::Acquire)
    }

    /// Posts `WM_QUIT`, unhooks/unregisters everything cleanly, and joins the watcher thread.
    pub fn stop(mut self) {
        self.request_stop();
        if let Some(handle) = self.handle.take() {
            if let Err(err) = handle.join() {
                warn!(?err, "voice trigger thread panicked during shutdown");
            }
        }
    }

    fn request_stop(&self) {
        let tid = self.thread_id.swap(0, Ordering::AcqRel);
        if tid != 0 {
            // SAFETY: `tid` is our live watcher thread ID; `WM_QUIT` wakes `GetMessageW`.
            if let Err(err) = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) } {
                trace!(error = %err, tid, "PostThreadMessageW(WM_QUIT) failed on voice trigger thread");
            }
        }
    }
}

impl Drop for VoiceTriggerWatcher {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct RegisteredTriggers {
    alt_shift_v: bool,
    copilot_hotkey: bool,
    copilot_hook: Option<HHOOK>,
}

impl RegisteredTriggers {
    fn new() -> Self {
        Self {
            alt_shift_v: false,
            copilot_hotkey: false,
            copilot_hook: None,
        }
    }

    fn unhook_copilot(&mut self, hook_flag: &AtomicBool, hook_state: &mut HookThreadState) {
        if let Some(hhook) = self.copilot_hook.take() {
            // SAFETY: `hhook` was returned by `SetWindowsHookExW` on this exact thread.
            if let Err(err) = unsafe { UnhookWindowsHookEx(hhook) } {
                warn!(error = %err, "UnhookWindowsHookEx failed for Copilot key hook");
            } else {
                info!("physically unhooked Copilot WH_KEYBOARD_LL hook (anti-cheat safe)");
            }
            COPILOT_HOOK_STATE.with(|slot| slot.set(ptr::null_mut()));
            hook_state.f23_held = false;
            hook_flag.store(false, Ordering::Release);
        }
    }

    fn apply(
        &mut self,
        cfg: VoiceTriggerConfig,
        suspended: bool,
        hook_flag: &AtomicBool,
        hook_state: &mut HookThreadState,
    ) {
        let already_registered_hr = ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult();

        // 1. Standard `Alt+Shift+V` via `RegisterHotKey` (0 hooks, 100% anti-cheat safe).
        if cfg.voice_hotkey_enabled && !self.alt_shift_v {
            // SAFETY: Thread-associated `RegisterHotKey`, paired with `UnregisterHotKey`.
            match unsafe {
                RegisterHotKey(
                    None,
                    HOTKEY_ID_VOICE_ALT_SHIFT_V,
                    MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                    VK_V_CODE,
                )
            } {
                Ok(()) => {
                    self.alt_shift_v = true;
                    info!("registered global voice shortcut Alt+Shift+V");
                }
                Err(err) => {
                    warn!(error = %err, "failed to register global voice shortcut Alt+Shift+V");
                }
            }
        } else if !cfg.voice_hotkey_enabled && self.alt_shift_v {
            // SAFETY: Matches prior `RegisterHotKey` on this exact thread.
            let _ = unsafe { UnregisterHotKey(None, HOTKEY_ID_VOICE_ALT_SHIFT_V) };
            self.alt_shift_v = false;
            debug!("unregistered global voice shortcut Alt+Shift+V");
        }

        // 2. Hardware Copilot Key (`Win+Shift+F23`): prefer `RegisterHotKey`, fall back to
        //    anti-cheat-suspendable `WH_KEYBOARD_LL` ONLY when explicitly permitted.
        if !cfg.copilot_key_enabled {
            if self.copilot_hotkey {
                // SAFETY: Matches prior `RegisterHotKey` on this exact thread.
                let _ = unsafe { UnregisterHotKey(None, HOTKEY_ID_VOICE_COPILOT) };
                self.copilot_hotkey = false;
                debug!("unregistered Copilot key RegisterHotKey");
            }
            self.unhook_copilot(hook_flag, hook_state);
            return;
        }

        // If `RegisterHotKey` is not yet held and no hook is active, try `RegisterHotKey` first.
        let mut occupied_by_os = false;
        if !self.copilot_hotkey && self.copilot_hook.is_none() {
            // SAFETY: Thread-associated `RegisterHotKey` for `Win+Shift+F23` (zero hooks).
            match unsafe {
                RegisterHotKey(
                    None,
                    HOTKEY_ID_VOICE_COPILOT,
                    MOD_WIN | MOD_SHIFT | MOD_NOREPEAT,
                    VK_F23_CODE,
                )
            } {
                Ok(()) => {
                    self.copilot_hotkey = true;
                    info!("registered Copilot key (Win+Shift+F23) via RegisterHotKey (no hook needed)");
                }
                Err(err) if err.code() == already_registered_hr => {
                    occupied_by_os = true;
                    debug!("Copilot key (Win+Shift+F23) is already registered by Windows");
                }
                Err(err) => {
                    warn!(error = %err, "RegisterHotKey failed for Copilot key (Win+Shift+F23)");
                }
            }
        } else if !self.copilot_hotkey {
            occupied_by_os = true;
        }

        if self.copilot_hotkey {
            self.unhook_copilot(hook_flag, hook_state);
            return;
        }

        let want_hook = occupied_by_os && cfg.copilot_key_suppress_hook && !suspended;
        if want_hook && self.copilot_hook.is_none() {
            hook_state.f23_held = false;
            COPILOT_HOOK_STATE.with(|slot| slot.set(hook_state as *mut HookThreadState));
            // SAFETY: Installs a thread-local-backed `WH_KEYBOARD_LL` hook on this dedicated
            // message-loop thread. `hook_state` outlives the hook (cleared on `UnhookWindowsHookEx`),
            // and `copilot_ll_keyboard_proc` is strictly non-blocking and lock-free.
            match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(copilot_ll_keyboard_proc), None, 0) }
            {
                Ok(hhook) => {
                    self.copilot_hook = Some(hhook);
                    hook_flag.store(true, Ordering::Release);
                    info!("installed anti-cheat-suspendable Copilot WH_KEYBOARD_LL suppression hook");
                }
                Err(err) => {
                    COPILOT_HOOK_STATE.with(|slot| slot.set(ptr::null_mut()));
                    hook_flag.store(false, Ordering::Release);
                    warn!(error = %err, "SetWindowsHookExW(WH_KEYBOARD_LL) failed for Copilot key");
                }
            }
        } else if !want_hook && self.copilot_hook.is_some() {
            self.unhook_copilot(hook_flag, hook_state);
        }
    }

    fn teardown(&mut self, hook_flag: &AtomicBool, hook_state: &mut HookThreadState) {
        self.unhook_copilot(hook_flag, hook_state);
        if self.alt_shift_v {
            // SAFETY: Unregisters hotkey created on this exact thread.
            let _ = unsafe { UnregisterHotKey(None, HOTKEY_ID_VOICE_ALT_SHIFT_V) };
            self.alt_shift_v = false;
        }
        if self.copilot_hotkey {
            // SAFETY: Unregisters hotkey created on this exact thread.
            let _ = unsafe { UnregisterHotKey(None, HOTKEY_ID_VOICE_COPILOT) };
            self.copilot_hotkey = false;
        }
    }
}

fn run_voice_trigger_loop(
    trigger_tx: mpsc::Sender<()>,
    config: Arc<Mutex<VoiceTriggerConfig>>,
    suspended_flag: Arc<AtomicBool>,
    hook_flag: Arc<AtomicBool>,
    thread_id_slot: Arc<AtomicU32>,
    init_tx: std_mpsc::SyncSender<()>,
) {
    // Force creation of this thread's Win32 message queue before exposing its thread ID.
    let mut dummy = MSG::default();
    // SAFETY: `PeekMessageW` with `PM_NOREMOVE` initializes the thread message queue.
    let _ = unsafe { PeekMessageW(&mut dummy, None, 0, 0, PM_NOREMOVE) };

    // SAFETY: `GetCurrentThreadId` is a thread-safe read-only OS query.
    let tid = unsafe { GetCurrentThreadId() };
    thread_id_slot.store(tid, Ordering::Release);

    let mut hook_state = HookThreadState {
        trigger_tx: trigger_tx.clone(),
        f23_held: false,
    };
    let mut triggers = RegisteredTriggers::new();
    let initial_cfg = *lock_unpoisoned(&config);
    let initial_suspended = suspended_flag.load(Ordering::Acquire);
    triggers.apply(initial_cfg, initial_suspended, &hook_flag, &mut hook_state);

    let _ = init_tx.send(());

    let mut msg = MSG::default();
    loop {
        // SAFETY: Blocking `GetMessageW` consumes 0% CPU until hotkey, control message, hook
        // callback dispatch, or `WM_QUIT` arrives.
        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if status.0 == 0 {
            debug!("voice trigger thread received WM_QUIT");
            break;
        }
        if status.0 == -1 {
            warn!("GetMessageW returned -1 on voice trigger thread; stopping");
            break;
        }

        match msg.message {
            WM_HOTKEY => {
                let id = msg.wParam.0 as i32;
                if id == HOTKEY_ID_VOICE_ALT_SHIFT_V || id == HOTKEY_ID_VOICE_COPILOT {
                    debug!(hotkey_id = id, "voice trigger hotkey pressed");
                    let _ = trigger_tx.try_send(());
                }
            }
            WM_APP_RECONFIGURE => {
                let next_cfg = *lock_unpoisoned(&config);
                let is_suspended = suspended_flag.load(Ordering::Acquire);
                triggers.apply(next_cfg, is_suspended, &hook_flag, &mut hook_state);
            }
            WM_APP_SET_SUSPENDED => {
                let next_cfg = *lock_unpoisoned(&config);
                let is_suspended = suspended_flag.load(Ordering::Acquire);
                triggers.apply(next_cfg, is_suspended, &hook_flag, &mut hook_state);
            }
            _ => {
                // SAFETY: Standard Win32 message dispatch on this thread's queue.
                unsafe {
                    let _ = TranslateMessage(&msg);
                    let _ = DispatchMessageW(&msg);
                }
            }
        }
    }

    thread_id_slot.store(0, Ordering::Release);
    triggers.teardown(&hook_flag, &mut hook_state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_copilot_hook_event_swallows_only_lwin_lshift_f23_and_blocks_repeat() {
        // Non-F23 keys ALWAYS pass through untouched.
        assert_eq!(
            classify_copilot_hook_event(VK_V_CODE, WM_KEYDOWN, true, true, false),
            (false, false, false)
        );
        // F23 without both LWIN + LSHIFT passes through.
        assert_eq!(
            classify_copilot_hook_event(VK_F23_CODE, WM_KEYDOWN, true, false, false),
            (false, false, false)
        );
        assert_eq!(
            classify_copilot_hook_event(VK_F23_CODE, WM_KEYDOWN, false, true, false),
            (false, false, false)
        );
        // Initial LWIN + LSHIFT + F23 keydown: swallow, emit once, mark held.
        assert_eq!(
            classify_copilot_hook_event(VK_F23_CODE, WM_KEYDOWN, true, true, false),
            (true, true, true)
        );
        // Auto-repeat while held: swallow, do NOT re-emit.
        assert_eq!(
            classify_copilot_hook_event(VK_F23_CODE, WM_KEYDOWN, true, true, true),
            (true, false, true)
        );
        assert_eq!(
            classify_copilot_hook_event(VK_F23_CODE, WM_SYSKEYDOWN, true, true, true),
            (true, false, true)
        );
        // Key-up after held: swallow orphan key-up and clear held flag.
        assert_eq!(
            classify_copilot_hook_event(VK_F23_CODE, WM_KEYUP, true, true, true),
            (true, false, false)
        );
        // Subsequent press triggers again cleanly.
        assert_eq!(
            classify_copilot_hook_event(VK_F23_CODE, WM_KEYDOWN, true, true, false),
            (true, true, true)
        );
    }

    #[test]
    fn voice_trigger_watcher_defaults_never_install_ll_hook_and_stop_cleanly(
    ) -> Result<(), Win32Error> {
        let (tx, _rx) = mpsc::channel(4);
        let watcher = VoiceTriggerWatcher::start(tx, VoiceTriggerConfig::default())?;
        assert!(!watcher.is_hook_installed());
        watcher.set_hook_suspended(true);
        watcher.set_hook_suspended(false);
        assert!(!watcher.is_hook_installed());
        watcher.stop();
        Ok(())
    }
}
