use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};

use veil_core::{is_fullscreen_ignored_overlay, FullscreenKind, IslandEvent};
use tokio::sync::mpsc;
use tracing::{debug, trace, warn};
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    SetThreadPriority, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetMessageW,
    GetShellWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, KillTimer, PostThreadMessageW, SetTimer, EVENT_SYSTEM_FOREGROUND, GWL_STYLE,
    MSG, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT, WM_TIMER,
};

use crate::error::Win32Error;
use crate::geometry::{is_fullscreen_rect, ScreenRect};
use crate::monitor::monitor_device_for_window;

const FULLSCREEN_POLL_INTERVAL_MS: u32 = 250;
const SHELL_CLASS_NAMES: [&str; 4] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
];

/// Fullscreen non-game executables (browsers, media players, editors, shell/chat/capture tools)
/// that must hide the island rather than opening `GameStrip`.
const NON_GAME_BLACKLIST: [&str; 15] = [
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "opera_gx.exe",
    "vivaldi.exe",
    "vlc.exe",
    "mpv.exe",
    "potplayermini64.exe",
    "code.exe",
    "explorer.exe",
    "discord.exe",
    "spotify.exe",
    "obs64.exe",
];

/// Known game launcher / library directory fragments (lowercase, Windows backslash form).
const KNOWN_GAME_DIR_FRAGMENTS: [&str; 10] = [
    r"\steamapps\",
    r"\epic games\",
    r"\riot games\",
    r"\xboxgames\",
    r"\windowsapps\",
    r"\fivem",
    r"\battle.net\",
    r"\ubisoft\",
    r"\ea games\",
    r"\gog galaxy\",
];

/// RAII wrapper around a Win32 `HANDLE` guaranteeing `CloseHandle` on scope exit.
struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned valid process handle opened via `OpenProcess`.
            if let Err(err) = unsafe { CloseHandle(self.0) } {
                trace!(error = %err, "CloseHandle failed on process query handle");
            }
        }
    }
}

/// Pure, OS-independent classifier deciding whether a fullscreen process image path belongs
/// to a game (`FullscreenKind::Game { pid, monitor_device }`) or a non-game application
/// (`FullscreenKind::NonGame { monitor_device }`).
pub fn classify_fullscreen_process(
    exe_path: &str,
    custom_games: &[String],
    pid: u32,
    monitor_device: &str,
) -> FullscreenKind {
    let device = monitor_device.to_owned();
    if pid == 0 {
        return FullscreenKind::NonGame {
            monitor_device: device,
        };
    }

    let normalized_path = exe_path.trim().replace('/', "\\").to_ascii_lowercase();
    if normalized_path.is_empty() {
        return FullscreenKind::NonGame {
            monitor_device: device,
        };
    }

    let exe_name = normalized_path
        .rsplit('\\')
        .next()
        .unwrap_or(normalized_path.as_str());

    if custom_games.iter().any(|entry| {
        let candidate = entry.trim().to_ascii_lowercase();
        if candidate.is_empty() {
            return false;
        }
        let candidate_name = candidate
            .replace('/', "\\")
            .rsplit('\\')
            .next()
            .unwrap_or(candidate.as_str())
            .to_owned();
        exe_name == candidate_name
            || (!candidate_name.ends_with(".exe") && exe_name == format!("{candidate_name}.exe"))
    }) {
        return FullscreenKind::Game {
            pid,
            monitor_device: device,
        };
    }

    if NON_GAME_BLACKLIST.contains(&exe_name) {
        return FullscreenKind::NonGame {
            monitor_device: device,
        };
    }

    if KNOWN_GAME_DIR_FRAGMENTS
        .iter()
        .any(|fragment| normalized_path.contains(fragment))
    {
        return FullscreenKind::Game {
            pid,
            monitor_device: device,
        };
    }

    FullscreenKind::NonGame {
        monitor_device: device,
    }
}

/// Detects whether an exclusive Direct3D or borderless fullscreen window is currently active
/// and classifies its foreground process as [`FullscreenKind::Game`] or [`FullscreenKind::NonGame`].
pub fn detect_fullscreen_kind(overlay_hwnd: HWND, custom_games: &[String]) -> FullscreenKind {
    // SAFETY: `SHQueryUserNotificationState` takes no borrowed inputs and returns
    // the shell notification state enum by value.
    let d3d_fullscreen = match unsafe { SHQueryUserNotificationState() } {
        Ok(state) if state == QUNS_RUNNING_D3D_FULL_SCREEN => {
            trace!("detected QUNS_RUNNING_D3D_FULL_SCREEN");
            true
        }
        Ok(_) => false,
        Err(err) => {
            trace!(error = %err, "SHQueryUserNotificationState query failed");
            false
        }
    };

    // SAFETY: `GetForegroundWindow`, `GetDesktopWindow`, and `GetShellWindow` are
    // thread-safe read-only Win32 queries requiring no arguments.
    let (fg, desktop, shell) = unsafe {
        (
            GetForegroundWindow(),
            GetDesktopWindow(),
            GetShellWindow(),
        )
    };

    if fg.0.is_null() || fg == overlay_hwnd || fg == desktop || fg == shell {
        return if d3d_fullscreen {
            FullscreenKind::NonGame {
                monitor_device: String::new(),
            }
        } else {
            FullscreenKind::None
        };
    }

    let fg_class = query_window_class_name(fg);
    let mut pid: u32 = 0;
    // SAFETY: `GetWindowThreadProcessId` writes the owning process ID into `pid` for any HWND.
    let _ = unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) };
    let exe_path = if pid != 0 {
        query_process_image_path(pid)
    } else {
        None
    };

    if is_fullscreen_ignored_overlay(exe_path.as_deref(), fg_class.as_deref()) {
        trace!(
            pid,
            class = fg_class.as_deref().unwrap_or(""),
            exe = exe_path.as_deref().unwrap_or(""),
            "ignoring Windows system/snipping overlay for fullscreen detection"
        );
        return FullscreenKind::None;
    }

    let is_fullscreen = d3d_fullscreen || is_window_rect_fullscreen(fg, fg_class.as_deref());
    if !is_fullscreen {
        return FullscreenKind::None;
    }

    let monitor_device = monitor_device_for_window(fg).unwrap_or_default();
    if pid == 0 {
        return FullscreenKind::NonGame { monitor_device };
    }

    match exe_path {
        Some(path) => classify_fullscreen_process(&path, custom_games, pid, &monitor_device),
        None => {
            debug!(pid, "unable to query fullscreen foreground image path; classifying as NonGame");
            FullscreenKind::NonGame { monitor_device }
        }
    }
}

/// Legacy boolean helper returning `true` when any fullscreen app or game is active.
pub fn is_fullscreen_active(overlay_hwnd: HWND) -> bool {
    detect_fullscreen_kind(overlay_hwnd, &[]) != FullscreenKind::None
}

fn query_process_image_path(pid: u32) -> Option<String> {
    // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` opens a read-only handle
    // suitable for image path lookup and is wrapped immediately in RAII `HandleGuard`.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let guard = HandleGuard(handle);

    let mut buf = [0u16; 1024];
    let mut len = u32::try_from(buf.len()).unwrap_or(1024);
    // SAFETY: `guard.0` is a valid open process handle, `buf` is a writable UTF-16 buffer
    // of length `len`, and `QueryFullProcessImageNameW` writes at most `len` code units.
    unsafe {
        QueryFullProcessImageNameW(
            guard.0,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;

    let written = usize::try_from(len).ok()?.min(buf.len());
    if written == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..written]))
}

fn is_window_rect_fullscreen(fg: HWND, fg_class: Option<&str>) -> bool {
    // SAFETY: `IsWindowVisible` and `IsIconic` safely inspect window state for any HWND.
    let (visible, minimized) = unsafe { (IsWindowVisible(fg).as_bool(), IsIconic(fg).as_bool()) };
    if !visible || minimized {
        return false;
    }

    if is_windows_shell_class(fg_class) {
        return false;
    }

    let mut fg_rect = RECT::default();
    // SAFETY: `fg_rect` is a valid mutable `RECT` for the duration of `GetWindowRect`.
    if unsafe { GetWindowRect(fg, &mut fg_rect) }.is_err() {
        return false;
    }

    // SAFETY: `MonitorFromWindow` safely resolves the monitor for `fg`.
    let monitor = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) };
    let mut monitor_info = MONITORINFO {
        cbSize: u32::try_from(size_of::<MONITORINFO>()).unwrap_or(40),
        ..Default::default()
    };

    // SAFETY: `monitor_info` has its `cbSize` initialized and stays valid across the call.
    if !unsafe { GetMonitorInfoW(monitor, &mut monitor_info) }.as_bool() {
        return false;
    }

    // SAFETY: `GetWindowLongW` with `GWL_STYLE` is a read-only window property lookup.
    let style = unsafe { GetWindowLongW(fg, GWL_STYLE) }.cast_unsigned();

    let window_rect = ScreenRect::new(fg_rect.left, fg_rect.top, fg_rect.right, fg_rect.bottom);
    let mon = monitor_info.rcMonitor;
    let monitor_rect = ScreenRect::new(mon.left, mon.top, mon.right, mon.bottom);

    is_fullscreen_rect(window_rect, monitor_rect, style)
}

fn query_window_class_name(hwnd: HWND) -> Option<String> {
    let mut class_buf = [0u16; 128];
    // SAFETY: `class_buf` is a valid writable UTF-16 slice whose exact length is passed
    // to `GetClassNameW`.
    let len = unsafe { GetClassNameW(hwnd, &mut class_buf) };
    if len <= 0 {
        return None;
    }

    let slice_len = usize::try_from(len).ok()?.min(class_buf.len());
    Some(String::from_utf16_lossy(&class_buf[..slice_len]))
}

fn is_windows_shell_class(class_name: Option<&str>) -> bool {
    let Some(class_name) = class_name else {
        return false;
    };
    SHELL_CLASS_NAMES
        .iter()
        .any(|shell_class| class_name.eq_ignore_ascii_case(shell_class))
}

struct ForegroundHookContext {
    overlay_hwnd: HWND,
    event_tx: mpsc::Sender<IslandEvent>,
    last_device: Option<String>,
}

thread_local! {
    static FOREGROUND_HOOK_CTX: RefCell<Option<ForegroundHookContext>> = const { RefCell::new(None) };
}

struct WinEventHookGuard(HWINEVENTHOOK);

impl Drop for WinEventHookGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was returned by `SetWinEventHook` on this exact thread.
            let _ = unsafe { UnhookWinEvent(self.0) };
        }
    }
}

struct ThreadTimerGuard(usize);

impl Drop for ThreadTimerGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: `self.0` was created by `SetTimer(None, 0, ...)` on this exact thread.
            let _ = unsafe { KillTimer(None, self.0) };
        }
    }
}

struct ThreadLocalCtxGuard;

impl Drop for ThreadLocalCtxGuard {
    fn drop(&mut self) {
        FOREGROUND_HOOK_CTX.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
}

fn emit_active_monitor_if_changed(ctx: &mut ForegroundHookContext, hwnd: HWND) {
    if hwnd.0.is_null() || hwnd == ctx.overlay_hwnd {
        return;
    }
    let Some(device) = monitor_device_for_window(hwnd) else {
        return;
    };
    if device.is_empty() {
        return;
    }
    if ctx
        .last_device
        .as_deref()
        .is_some_and(|prev| prev.eq_ignore_ascii_case(&device))
    {
        return;
    }
    ctx.last_device = Some(device.clone());
    debug!(monitor_device = %device, "active foreground window monitor changed");
    if let Err(err) = ctx
        .event_tx
        .try_send(IslandEvent::ActiveMonitorChanged(device))
    {
        trace!(error = %err, "failed to send ActiveMonitorChanged event");
    }
}

// SAFETY: Out-of-context Win32 `WINEVENTPROC` invoked synchronously inside `DispatchMessageW`
// on the exact thread that installed `SetWinEventHook`.
unsafe extern "system" fn foreground_win_event_proc(
    _h_win_event_hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND {
        return;
    }
    FOREGROUND_HOOK_CTX.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(ctx) = guard.as_mut() {
                emit_active_monitor_if_changed(ctx, hwnd);
            }
        }
    });
}

/// Posts `WM_QUIT` to the fullscreen monitor thread so its `GetMessageW` loop wakes immediately.
pub(crate) fn post_quit_to_monitor_thread(thread_id: u32) {
    if thread_id == 0 {
        return;
    }
    // SAFETY: `PostThreadMessageW` with `WM_QUIT` safely wakes the target message loop.
    let _ = unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
}

/// Spawns a low-priority background thread that monitors fullscreen transitions using
/// the built-in game/non-game classifier and emits [`IslandEvent::FullscreenChanged`] on edges,
/// plus zero-polling [`IslandEvent::ActiveMonitorChanged`] via `SetWinEventHook`.
pub fn spawn_fullscreen_monitor(
    overlay_hwnd_raw: isize,
    event_tx: mpsc::Sender<IslandEvent>,
    shutdown: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, Win32Error> {
    spawn_fullscreen_monitor_with_games(overlay_hwnd_raw, event_tx, Vec::new(), shutdown)
}

/// Spawns a low-priority background thread that monitors fullscreen transitions with
/// optional user-configured `custom_games` executable names.
pub fn spawn_fullscreen_monitor_with_games(
    overlay_hwnd_raw: isize,
    event_tx: mpsc::Sender<IslandEvent>,
    custom_games: Vec<String>,
    shutdown: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, Win32Error> {
    spawn_fullscreen_monitor_shared(
        overlay_hwnd_raw,
        event_tx,
        Arc::new(RwLock::new(custom_games)),
        shutdown,
    )
}

/// Spawns a low-priority background thread that monitors fullscreen transitions reading
/// `custom_games` dynamically on each tick so `game_processes` edits take effect live.
pub fn spawn_fullscreen_monitor_shared(
    overlay_hwnd_raw: isize,
    event_tx: mpsc::Sender<IslandEvent>,
    custom_games: Arc<RwLock<Vec<String>>>,
    shutdown: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, Win32Error> {
    let tid_slot = Arc::new(AtomicU32::new(0));
    spawn_fullscreen_monitor_with_tid(overlay_hwnd_raw, event_tx, custom_games, shutdown, tid_slot)
}

/// Spawns the fullscreen & zero-polling active-monitor watcher thread and publishes its
/// Win32 thread ID into `thread_id_slot` so callers can wake it cleanly via `WM_QUIT`.
pub(crate) fn spawn_fullscreen_monitor_with_tid(
    overlay_hwnd_raw: isize,
    event_tx: mpsc::Sender<IslandEvent>,
    custom_games: Arc<RwLock<Vec<String>>>,
    shutdown: Arc<AtomicBool>,
    thread_id_slot: Arc<AtomicU32>,
) -> Result<JoinHandle<()>, Win32Error> {
    thread::Builder::new()
        .name("island-fullscreen-monitor".to_owned())
        .spawn(move || {
            // SAFETY: `GetCurrentThread` returns a pseudo-handle valid for this thread;
            // lowering its priority avoids competing with foreground games or apps.
            if let Err(err) =
                unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) }
            {
                warn!(error = %err, "failed to lower fullscreen monitor thread priority");
            }

            // SAFETY: `GetCurrentThreadId` is a thread-safe Win32 query returning this thread's ID.
            let tid = unsafe { GetCurrentThreadId() };
            thread_id_slot.store(tid, Ordering::Release);

            let overlay_hwnd = HWND(overlay_hwnd_raw as *mut c_void);
            let mut last_kind = FullscreenKind::None;
            let initial_count = match custom_games.read() {
                Ok(guard) => guard.len(),
                Err(poisoned) => poisoned.into_inner().len(),
            };

            let _ctx_guard = ThreadLocalCtxGuard;
            FOREGROUND_HOOK_CTX.with(|cell| {
                let mut ctx = ForegroundHookContext {
                    overlay_hwnd,
                    event_tx: event_tx.clone(),
                    last_device: None,
                };
                // SAFETY: `GetForegroundWindow` is a read-only query of the current foreground HWND.
                let initial_fg = unsafe { GetForegroundWindow() };
                emit_active_monitor_if_changed(&mut ctx, initial_fg);
                *cell.borrow_mut() = Some(ctx);
            });

            // SAFETY: `WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS` installs an asynchronous
            // out-of-context foreground hook dispatched on this thread's message loop and freed
            // via RAII `WinEventHookGuard` before thread exit.
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(foreground_win_event_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            let _hook_guard = WinEventHookGuard(hook);
            if hook.is_invalid() {
                warn!("SetWinEventHook(EVENT_SYSTEM_FOREGROUND) failed; ActiveWindow monitor tracking disabled");
            }

            // SAFETY: Creates a thread-local 250 ms timer for fullscreen state edge detection,
            // cleaned up by RAII `ThreadTimerGuard`.
            let timer_id = unsafe { SetTimer(None, 0, FULLSCREEN_POLL_INTERVAL_MS, None) };
            let _timer_guard = ThreadTimerGuard(timer_id);
            if timer_id == 0 {
                warn!("SetTimer failed on fullscreen monitor thread");
            }

            debug!(
                custom_game_count = initial_count,
                win_event_hook_active = !hook.is_invalid(),
                "fullscreen + active-monitor thread started"
            );

            let mut msg = MSG::default();
            while !shutdown.load(Ordering::Relaxed) {
                // SAFETY: `GetMessageW` blocks cleanly until a 250 ms `WM_TIMER`, a
                // zero-polling `EVENT_SYSTEM_FOREGROUND` delivery, or `WM_QUIT` arrives.
                let status = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
                if status <= 0 {
                    break;
                }

                if msg.message == WM_TIMER && msg.wParam.0 == timer_id {
                    let games_snapshot = match custom_games.read() {
                        Ok(guard) => guard.clone(),
                        Err(poisoned) => poisoned.into_inner().clone(),
                    };
                    let current = detect_fullscreen_kind(overlay_hwnd, &games_snapshot);
                    if current != last_kind {
                        last_kind = current.clone();
                        debug!(?current, "fullscreen state changed");
                        if let Err(err) = event_tx.try_send(IslandEvent::FullscreenChanged(current))
                        {
                            warn!(error = %err, "failed to send FullscreenChanged event");
                        }
                    }
                }

                // SAFETY: Dispatches WinEvent callbacks and standard thread messages.
                unsafe {
                    let _ = DispatchMessageW(&msg);
                }
            }

            thread_id_slot.store(0, Ordering::Release);
            debug!("fullscreen + active-monitor thread stopped");
        })
        .map_err(|source| Win32Error::ThreadSpawn {
            name: "island-fullscreen-monitor",
            source,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON1: &str = r"\\.\DISPLAY1";

    #[test]
    fn classify_fullscreen_process_blocks_browsers_players_and_tools() {
        assert_eq!(
            classify_fullscreen_process(
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                &[],
                1001,
                MON1
            ),
            FullscreenKind::NonGame {
                monitor_device: MON1.to_owned()
            }
        );
        assert_eq!(
            classify_fullscreen_process(r"C:\Program Files\VideoLAN\VLC\vlc.exe", &[], 1002, MON1),
            FullscreenKind::NonGame {
                monitor_device: MON1.to_owned()
            }
        );
        assert_eq!(
            classify_fullscreen_process(
                r"C:\Users\User\AppData\Local\Programs\Microsoft VS Code\Code.exe",
                &[],
                1003,
                MON1
            ),
            FullscreenKind::NonGame {
                monitor_device: MON1.to_owned()
            }
        );
        assert_eq!(
            classify_fullscreen_process(
                r"C:\Program Files\obs-studio\bin\64bit\obs64.exe",
                &[],
                1004,
                MON1
            ),
            FullscreenKind::NonGame {
                monitor_device: MON1.to_owned()
            }
        );
    }

    #[test]
    fn classify_fullscreen_process_detects_known_game_directories_case_insensitively() {
        assert_eq!(
            classify_fullscreen_process(
                r"D:\SteamLibrary\steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe",
                &[],
                2001,
                MON1
            ),
            FullscreenKind::Game {
                pid: 2001,
                monitor_device: MON1.to_owned()
            }
        );
        assert_eq!(
            classify_fullscreen_process(
                r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe",
                &[],
                2002,
                MON1
            ),
            FullscreenKind::Game {
                pid: 2002,
                monitor_device: MON1.to_owned()
            }
        );
        assert_eq!(
            classify_fullscreen_process(
                r"C:\Users\User\AppData\Local\FiveM\FiveM.app\FiveM_GTAProcess.exe",
                &[],
                2003,
                MON1
            ),
            FullscreenKind::Game {
                pid: 2003,
                monitor_device: MON1.to_owned()
            }
        );
        assert_eq!(
            classify_fullscreen_process(
                r"C:\Program Files\Epic Games\Fortnite\FortniteClient-Win64-Shipping.exe",
                &[],
                2004,
                MON1
            ),
            FullscreenKind::Game {
                pid: 2004,
                monitor_device: MON1.to_owned()
            }
        );
    }

    #[test]
    fn classify_fullscreen_process_honors_custom_games_and_defaults_unknown_to_non_game() {
        let custom = vec!["EldenRing.exe".to_owned(), "minecraft".to_owned()];

        assert_eq!(
            classify_fullscreen_process(r"E:\Games\EldenRing\eldenring.exe", &custom, 3001, MON1),
            FullscreenKind::Game {
                pid: 3001,
                monitor_device: MON1.to_owned()
            }
        );
        assert_eq!(
            classify_fullscreen_process(r"C:\Custom\Minecraft.exe", &custom, 3002, MON1),
            FullscreenKind::Game {
                pid: 3002,
                monitor_device: MON1.to_owned()
            }
        );
        // Unknown fullscreen app outside game directories defaults safely to NonGame.
        assert_eq!(
            classify_fullscreen_process(
                r"C:\Program Files\SomeViewer\viewer.exe",
                &custom,
                3003,
                MON1
            ),
            FullscreenKind::NonGame {
                monitor_device: MON1.to_owned()
            }
        );
        // Blacklisted browser inside a weird path stays NonGame unless explicitly added to custom_games.
        assert_eq!(
            classify_fullscreen_process(r"D:\steamapps\common\Tool\chrome.exe", &[], 3004, MON1),
            FullscreenKind::NonGame {
                monitor_device: MON1.to_owned()
            }
        );
        // PID 0 is never classified as a game.
        assert_eq!(
            classify_fullscreen_process(r"D:\steamapps\common\Game\game.exe", &custom, 0, MON1),
            FullscreenKind::NonGame {
                monitor_device: MON1.to_owned()
            }
        );
    }

    #[test]
    fn shared_custom_games_list_updates_classification_live() {
        let shared = Arc::new(RwLock::new(vec!["eldenring.exe".to_owned()]));
        let exe_path = r"E:\CustomGames\MyIndieGame.exe";

        let before = match shared.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        assert_eq!(
            classify_fullscreen_process(exe_path, &before, 4242, MON1),
            FullscreenKind::NonGame {
                monitor_device: MON1.to_owned()
            }
        );

        match shared.write() {
            Ok(mut guard) => *guard = vec!["myindiegame.exe".to_owned()],
            Err(poisoned) => *poisoned.into_inner() = vec!["myindiegame.exe".to_owned()],
        }

        let after_add = match shared.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        assert_eq!(
            classify_fullscreen_process(exe_path, &after_add, 4242, MON1),
            FullscreenKind::Game {
                pid: 4242,
                monitor_device: MON1.to_owned()
            }
        );

        match shared.write() {
            Ok(mut guard) => guard.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }

        let after_remove = match shared.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        assert_eq!(
            classify_fullscreen_process(exe_path, &after_remove, 4242, MON1),
            FullscreenKind::NonGame {
                monitor_device: MON1.to_owned()
            }
        );
    }
}
