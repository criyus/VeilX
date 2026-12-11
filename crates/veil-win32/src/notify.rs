use tracing::debug;
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{
    PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_PURGE,
};

/// Plays a static in-memory RIFF/WAVE PCM buffer asynchronously without blocking the UI thread.
///
/// Accepting `&'static [u8]` guarantees the audio buffer remains valid in memory for the entire
/// duration of Windows' asynchronous `SND_MEMORY | SND_ASYNC` playback.
pub fn play_timer_alarm_wav(wav_bytes: &'static [u8]) {
    if wav_bytes.len() < 44 {
        return;
    }
    // SAFETY: `wav_bytes` has `'static` lifetime and at least 44 bytes (valid RIFF/WAVE buffer),
    // so the pointer passed under `SND_MEMORY | SND_ASYNC | SND_NODEFAULT` remains valid and
    // immutable for the lifetime of asynchronous playback.
    let ok = unsafe {
        PlaySoundW(
            PCWSTR(wav_bytes.as_ptr().cast::<u16>()),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        )
    };
    if !ok.as_bool() {
        debug!("PlaySoundW failed to start timer alarm WAV playback");
    }
}

/// Immediately silences any currently playing asynchronous timer alarm started by [`play_timer_alarm_wav`].
pub fn stop_timer_alarm() {
    // SAFETY: Calling `PlaySoundW` with a null `PCWSTR` and `SND_PURGE` stops any asynchronous
    // sound associated with the calling process without dereferencing any pointer.
    let _ = unsafe { PlaySoundW(PCWSTR::null(), None, SND_PURGE) };
}
