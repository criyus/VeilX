use std::mem::size_of;

use veil_core::{CoreError, DeckInputEvent, InputInjector, MediaKeyKind, MouseButton};
use tracing::trace;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, MOUSEINPUT, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_WHEEL, VIRTUAL_KEY, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK,
    VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
};

/// Win32 [`InputInjector`] implementation backed by `SendInput`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Win32InputInjector;

impl Win32InputInjector {
    /// Creates a new Win32 `SendInput` injector.
    pub const fn new() -> Self {
        Self
    }
}

impl InputInjector for Win32InputInjector {
    fn inject(&self, event: DeckInputEvent) -> Result<(), CoreError> {
        let inputs = build_win32_inputs(event);
        if inputs.is_empty() {
            return Ok(());
        }

        let cb_size = i32::try_from(size_of::<INPUT>()).map_err(|_| {
            CoreError::InputInjectionFailed("INPUT struct size overflowed i32".to_owned())
        })?;

        // SAFETY: `inputs` is a non-empty contiguous slice of initialized Win32 `INPUT`
        // structures and `cb_size` equals `size_of::<INPUT>()`.
        let sent = unsafe { SendInput(&inputs, cb_size) };
        let expected = u32::try_from(inputs.len()).unwrap_or(u32::MAX);

        if sent != expected {
            let os_err = windows::core::Error::from_thread();
            return Err(CoreError::InputInjectionFailed(format!(
                "SendInput injected {sent}/{expected} events: {os_err}"
            )));
        }

        trace!(?event, injected = sent, "Win32 SendInput succeeded");
        Ok(())
    }
}

pub(crate) fn build_win32_inputs(event: DeckInputEvent) -> Vec<INPUT> {
    match event {
        DeckInputEvent::MouseMove { dx, dy } => vec![mouse_input(dx, dy, 0, MOUSEEVENTF_MOVE)],
        DeckInputEvent::MouseClick { button, pressed } => {
            let flags = match (button, pressed) {
                (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
                (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
                (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
                (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
                (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
                (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
            };
            vec![mouse_input(0, 0, 0, flags)]
        }
        DeckInputEvent::MouseScroll { delta } => {
            vec![mouse_input(0, 0, delta.cast_unsigned(), MOUSEEVENTF_WHEEL)]
        }
        DeckInputEvent::MediaKey(kind) => {
            let vk = map_media_vk(kind);
            vec![
                keyboard_input(vk, KEYBD_EVENT_FLAGS(0)),
                keyboard_input(vk, KEYEVENTF_KEYUP),
            ]
        }
    }
}

const fn map_media_vk(kind: MediaKeyKind) -> VIRTUAL_KEY {
    match kind {
        MediaKeyKind::PlayPause => VK_MEDIA_PLAY_PAUSE,
        MediaKeyKind::Next => VK_MEDIA_NEXT_TRACK,
        MediaKeyKind::Previous => VK_MEDIA_PREV_TRACK,
        MediaKeyKind::VolumeUp => VK_VOLUME_UP,
        MediaKeyKind::VolumeDown => VK_VOLUME_DOWN,
        MediaKeyKind::VolumeMute => VK_VOLUME_MUTE,
    }
}

fn mouse_input(
    dx: i32,
    dy: i32,
    mouse_data: u32,
    flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn keyboard_input(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_inputs_for_mouse_move_click_and_scroll() {
        let mv = build_win32_inputs(DeckInputEvent::MouseMove { dx: -12, dy: 24 });
        assert_eq!(mv.len(), 1);
        assert_eq!(mv[0].r#type, INPUT_MOUSE);
        // SAFETY: `r#type == INPUT_MOUSE` ensures the `mi` union member is active.
        let mi_move = unsafe { mv[0].Anonymous.mi };
        assert_eq!(mi_move.dx, -12);
        assert_eq!(mi_move.dy, 24);
        assert_eq!(mi_move.dwFlags, MOUSEEVENTF_MOVE);

        let click = build_win32_inputs(DeckInputEvent::MouseClick {
            button: MouseButton::Right,
            pressed: true,
        });
        assert_eq!(click.len(), 1);
        // SAFETY: `r#type == INPUT_MOUSE` ensures the `mi` union member is active.
        let mi_click = unsafe { click[0].Anonymous.mi };
        assert_eq!(mi_click.dwFlags, MOUSEEVENTF_RIGHTDOWN);

        let scroll = build_win32_inputs(DeckInputEvent::MouseScroll { delta: -120 });
        assert_eq!(scroll.len(), 1);
        // SAFETY: `r#type == INPUT_MOUSE` ensures the `mi` union member is active.
        let mi_scroll = unsafe { scroll[0].Anonymous.mi };
        assert_eq!(mi_scroll.dwFlags, MOUSEEVENTF_WHEEL);
        assert_eq!(mi_scroll.mouseData, (-120i32).cast_unsigned());
    }

    #[test]
    fn build_inputs_for_media_keys_emits_press_and_release() {
        let cases = [
            (MediaKeyKind::PlayPause, VK_MEDIA_PLAY_PAUSE),
            (MediaKeyKind::Next, VK_MEDIA_NEXT_TRACK),
            (MediaKeyKind::Previous, VK_MEDIA_PREV_TRACK),
            (MediaKeyKind::VolumeUp, VK_VOLUME_UP),
            (MediaKeyKind::VolumeDown, VK_VOLUME_DOWN),
            (MediaKeyKind::VolumeMute, VK_VOLUME_MUTE),
        ];

        for (kind, expected_vk) in cases {
            let inputs = build_win32_inputs(DeckInputEvent::MediaKey(kind));
            assert_eq!(inputs.len(), 2);
            assert_eq!(inputs[0].r#type, INPUT_KEYBOARD);
            assert_eq!(inputs[1].r#type, INPUT_KEYBOARD);

            // SAFETY: `r#type == INPUT_KEYBOARD` ensures the `ki` union member is active.
            let down = unsafe { inputs[0].Anonymous.ki };
            // SAFETY: `r#type == INPUT_KEYBOARD` ensures the `ki` union member is active.
            let up = unsafe { inputs[1].Anonymous.ki };

            assert_eq!(down.wVk, expected_vk);
            assert_eq!(down.dwFlags, KEYBD_EVENT_FLAGS(0));
            assert_eq!(up.wVk, expected_vk);
            assert_eq!(up.dwFlags, KEYEVENTF_KEYUP);
        }
    }
}
