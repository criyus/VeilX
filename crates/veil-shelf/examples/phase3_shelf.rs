use std::error::Error;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

use veil_core::{IslandCommand, IslandEvent, IslandState, ShelfItem, StateMachine};
use veil_shelf::{
    register_drop_target_with_flag, start_drag_out_with_flag, DropTargetRegistration, OleStaGuard,
};
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect,
    SetBkMode, SetTextColor, UpdateWindow, DT_CENTER, DT_VCENTER, DT_WORDBREAK, HGDIOBJ,
    PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SetWindowLongPtrW, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_HREDRAW,
    CS_VREDRAW, CW_USEDEFAULT, GWLP_USERDATA, IDC_ARROW, MSG, SM_CXDRAG, SM_CYDRAG, SW_SHOW,
    WM_APP, WM_DESTROY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY,
    WM_PAINT, WNDCLASSEXW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

const WINDOW_CLASS: PCWSTR = w!("OpenNotchPhase3ShelfDemo");
const WINDOW_TITLE: PCWSTR = w!("OpenNotch Phase 3 — OLE File Shelf (Drop In / Drag Out)");
const WM_SHELF_REDRAW: u32 = WM_APP + 10;

const BG_NORMAL: COLORREF = COLORREF(0x001E_1A1A);
const BG_DROP_ZONE: COLORREF = COLORREF(0x0038_261E);
const TEXT_WHITE: COLORREF = COLORREF(0x00F2_EFEF);

#[derive(Default)]
struct SharedUiState {
    fsm_state: Option<IslandState>,
    items: Vec<ShelfItem>,
}

struct WindowData {
    shared: Arc<Mutex<SharedUiState>>,
    is_dragging_out: Arc<AtomicBool>,
    drop_target: Option<DropTargetRegistration>,
    drag_origin: Option<(i32, i32)>,
    drag_active: bool,
}

fn main() -> Result<(), Box<dyn Error>> {
    init_tracing();

    info!("starting Phase 3 OLE File Shelf prototype");
    info!("1) Drag & drop files from Desktop/Explorer onto the window");
    info!("2) Hold left-click on the window and drag OUT to Explorer/Discord/Chrome");

    // OLE STA MUST be initialized on the window thread before creating/registering HWND.
    let _ole_guard = OleStaGuard::init()?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let state_machine = StateMachine::new();
    let mut state_rx = state_machine.subscribe_state();
    let mut event_rx_log = state_machine.subscribe_events();
    let command_tx = state_machine.command_sender();
    let (event_tx, event_rx_in) = mpsc::channel::<IslandEvent>(64);

    let shared_ui = Arc::new(Mutex::new(SharedUiState {
        fsm_state: Some(state_machine.current_state()),
        items: Vec::new(),
    }));

    let fsm_task = runtime.spawn(state_machine.run(event_rx_in));

    // SAFETY: `GetModuleHandleW(None)` returns the current executable module handle.
    let hmodule = unsafe { GetModuleHandleW(None) }?;
    let hinstance: HINSTANCE = hmodule.into();
    register_class(hinstance)?;

    let is_dragging_out = Arc::new(AtomicBool::new(false));
    let next_item_id = Arc::new(AtomicU64::new(1));

    let window_data = Box::new(WindowData {
        shared: Arc::clone(&shared_ui),
        is_dragging_out: Arc::clone(&is_dragging_out),
        drop_target: None,
        drag_origin: None,
        drag_active: false,
    });
    let data_ptr = Box::into_raw(window_data);

    // SAFETY: `CreateWindowExW` stores `data_ptr` in `GWLP_USERDATA` during `WM_NCCREATE`.
    let create_res = unsafe {
        CreateWindowExW(
            Default::default(),
            WINDOW_CLASS,
            WINDOW_TITLE,
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            480,
            240,
            None,
            None,
            Some(hinstance),
            Some(data_ptr.cast::<c_void>()),
        )
    };

    let hwnd = match create_res {
        Ok(hwnd) => hwnd,
        Err(err) => {
            // SAFETY: Window creation failed prior to teardown; reclaim allocated `WindowData`.
            unsafe {
                drop(Box::from_raw(data_ptr));
            }
            return Err(Box::new(err));
        }
    };

    let registration =
        register_drop_target_with_flag(hwnd.0 as isize, event_tx, next_item_id, is_dragging_out)?;
    if let Some(state) = window_data_mut(hwnd) {
        state.drop_target = Some(registration);
    }

    // SAFETY: `hwnd` is a valid window owned by this STA thread.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
    }

    let hwnd_raw = hwnd.0 as isize;
    let ui_for_events = Arc::clone(&shared_ui);
    let event_logger = runtime.spawn(async move {
        while let Ok(event) = event_rx_log.recv().await {
            match event {
                IslandEvent::DragHoverStarted => {
                    info!("event: DragHoverStarted -> entering DropZone");
                }
                IslandEvent::DragHoverEnded => {
                    info!("event: DragHoverEnded -> leaving DropZone");
                }
                IslandEvent::ShelfFilesDropped(items) => {
                    for item in &items {
                        info!(
                            id = item.id,
                            file_name = %item.file_name,
                            size_bytes = item.size_bytes,
                            is_dir = item.is_dir,
                            path = %item.path.display(),
                            "dropped file stored on shelf"
                        );
                    }
                    if let Ok(mut guard) = ui_for_events.lock() {
                        guard.items.extend(items);
                    }
                    post_redraw(hwnd_raw);
                }
                other => {
                    info!(?other, "island event");
                }
            }
        }
    });

    let ui_for_state = Arc::clone(&shared_ui);
    let state_logger = runtime.spawn(async move {
        while state_rx.changed().await.is_ok() {
            let next = state_rx.borrow_and_update().clone();
            info!(state = ?next, "FSM state updated");
            if let Ok(mut guard) = ui_for_state.lock() {
                guard.fsm_state = Some(next);
            }
            post_redraw(hwnd_raw);
        }
    });

    run_message_loop();

    let _ = command_tx.try_send(IslandCommand::Shutdown);
    runtime.block_on(async move {
        if let Err(err) = fsm_task.await {
            error!(error = %err, "state machine task failed");
        }
        event_logger.abort();
        state_logger.abort();
    });

    info!("Phase 3 OLE File Shelf prototype exited cleanly");
    Ok(())
}

fn register_class(hinstance: HINSTANCE) -> windows_core::Result<()> {
    // SAFETY: `IDC_ARROW` loads a predefined system cursor.
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }?;
    let wc = WNDCLASSEXW {
        cbSize: u32::try_from(size_of::<WNDCLASSEXW>()).unwrap_or(80),
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance,
        hCursor: cursor,
        lpszClassName: WINDOW_CLASS,
        ..Default::default()
    };

    // SAFETY: `wc` is fully initialized with a static class name and `wnd_proc`.
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err(windows_core::Error::from_thread());
    }
    Ok(())
}

fn run_message_loop() {
    let mut msg = MSG::default();
    loop {
        // SAFETY: Standard STA Win32 message pump on the window-owning thread.
        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if status.0 <= 0 {
            break;
        }
        // SAFETY: Dispatches the message returned by `GetMessageW`.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn post_redraw(hwnd_raw: isize) {
    let hwnd = HWND(hwnd_raw as *mut c_void);
    // SAFETY: `PostMessageW` safely notifies the window thread to invalidate and repaint.
    let _ = unsafe { PostMessageW(Some(hwnd), WM_SHELF_REDRAW, WPARAM(0), LPARAM(0)) };
}

fn window_data_mut<'a>(hwnd: HWND) -> Option<&'a mut WindowData> {
    // SAFETY: `GWLP_USERDATA` holds either 0 or our `Box<WindowData>` on the UI thread.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowData;
    if ptr.is_null() {
        None
    } else {
        // SAFETY: Non-null pointer is owned by `hwnd` and accessed exclusively on the UI thread.
        Some(unsafe { &mut *ptr })
    }
}

fn paint_window(hwnd: HWND, state: &SharedUiState) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: Paired with `EndPaint` below.
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.0.is_null() {
        return;
    }

    let mut rect = RECT::default();
    // SAFETY: Queries client area of `hwnd`.
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
        let is_drop_zone = matches!(state.fsm_state, Some(IslandState::DropZone));
        let bg_color = if is_drop_zone { BG_DROP_ZONE } else { BG_NORMAL };

        let message = if is_drop_zone {
            "DROP FILES HERE\r\n(FSM: DropZone)".to_owned()
        } else if let Some(last) = state.items.last() {
            format!(
                "Shelf ({} item(s)) — Last dropped:\r\n{} ({} bytes)\r\n\r\nHold LEFT click & drag OUT to Explorer / Discord / Chrome",
                state.items.len(),
                last.file_name,
                last.size_bytes
            )
        } else {
            "Drop files here from Desktop or Explorer.\r\n\r\nThen hold LEFT click & drag OUT to Explorer / Discord."
                .to_owned()
        };

        let mut wide_text: Vec<u16> = message.encode_utf16().collect();

        // SAFETY: GDI brush is deleted before returning; `DrawTextW` draws inside `rect`.
        unsafe {
            let brush = CreateSolidBrush(bg_color);
            if !brush.0.is_null() {
                let _ = FillRect(hdc, &rect, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
            let _ = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(hdc, TEXT_WHITE);
            let mut text_rect = RECT {
                left: rect.left + 16,
                top: rect.top + 36,
                right: rect.right - 16,
                bottom: rect.bottom - 16,
            };
            let _ = DrawTextW(
                hdc,
                &mut wide_text,
                &mut text_rect,
                DT_CENTER | DT_VCENTER | DT_WORDBREAK,
            );
        }
    }

    // SAFETY: Closes `BeginPaint` session on `hwnd`.
    let _ = unsafe { EndPaint(hwnd, &ps) };
}

// SAFETY: Win32 window procedure executed synchronously on the STA window-owning thread.
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let create = lparam.0 as *const CREATESTRUCTW;
            if !create.is_null() {
                // SAFETY: `CREATESTRUCTW.lpCreateParams` holds our `Box<WindowData>`.
                let ptr = unsafe { (*create).lpCreateParams as isize };
                // SAFETY: Persists pointer in `GWLP_USERDATA`.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
                }
            }
            // SAFETY: Delegate non-client creation to default procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_SHELF_REDRAW => {
            // SAFETY: Marks client area dirty for repainting updated shelf state.
            let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
            LRESULT(0)
        }

        WM_LBUTTONDOWN => {
            if let Some(data) = window_data_mut(hwnd) {
                let x = i32::from((lparam.0 & 0xFFFF) as i16);
                let y = i32::from(((lparam.0 >> 16) & 0xFFFF) as i16);
                data.drag_origin = Some((x, y));
            }
            LRESULT(0)
        }

        WM_LBUTTONUP => {
            if let Some(data) = window_data_mut(hwnd) {
                data.drag_origin = None;
            }
            LRESULT(0)
        }

        WM_MOUSEMOVE => {
            let maybe_paths: Option<Vec<PathBuf>> = if let Some(data) = window_data_mut(hwnd) {
                if !data.drag_active {
                    if let Some((ox, oy)) = data.drag_origin {
                        let x = i32::from((lparam.0 & 0xFFFF) as i16);
                        let y = i32::from(((lparam.0 >> 16) & 0xFFFF) as i16);
                        // SAFETY: `GetSystemMetrics` is a read-only system query.
                        let (dx_min, dy_min) = unsafe {
                            (
                                GetSystemMetrics(SM_CXDRAG).max(4),
                                GetSystemMetrics(SM_CYDRAG).max(4),
                            )
                        };
                        if (x - ox).abs() >= dx_min || (y - oy).abs() >= dy_min {
                            data.drag_origin = None;
                            data.drag_active = true;
                            let last_path = data
                                .shared
                                .lock()
                                .ok()
                                .and_then(|s| s.items.last().map(|item| vec![item.path.clone()]));
                            last_path
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(paths) = maybe_paths {
                let drag_flag = window_data_mut(hwnd).map(|d| Arc::clone(&d.is_dragging_out));
                if let Some(flag) = drag_flag {
                    info!(path = %paths[0].display(), "initiating OLE drag-out via DoDragDrop");
                    match start_drag_out_with_flag(&paths, flag) {
                        Ok(outcome) => info!(?outcome, "drag-out completed"),
                        Err(err) => warn!(error = %err, "drag-out failed"),
                    }
                }
                if let Some(data) = window_data_mut(hwnd) {
                    data.drag_active = false;
                }
            } else if let Some(data) = window_data_mut(hwnd) {
                if data.drag_active {
                    // Nothing dropped on shelf yet; reset flag so future drags work.
                    data.drag_active = false;
                }
            }

            LRESULT(0)
        }

        WM_PAINT => {
            if let Some(data) = window_data_mut(hwnd) {
                if let Ok(guard) = data.shared.lock() {
                    paint_window(hwnd, &guard);
                }
            }
            LRESULT(0)
        }

        WM_DESTROY => {
            // Revoke OLE drop target while `hwnd` is still valid, before posting quit.
            if let Some(data) = window_data_mut(hwnd) {
                if let Some(mut reg) = data.drop_target.take() {
                    reg.revoke();
                }
            }
            // SAFETY: Exits the STA message loop cleanly.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }

        WM_NCDESTROY => {
            // SAFETY: Reclaims `Box<WindowData>` exactly once during final window teardown.
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowData;
            if !ptr.is_null() {
                // SAFETY: Clears `GWLP_USERDATA` before dropping `WindowData`.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
            }
            // SAFETY: Delegate final teardown to default window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        // SAFETY: Forward all other messages to default window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}
