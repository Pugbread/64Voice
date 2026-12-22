//! Plays the start, stop and error sounds.

use std::sync::OnceLock;

use voice_core::audio::chime::{self, Sound};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::core::PCWSTR;

pub fn play(sound: Sound) {
    // They keep playing after the call returns, so the data has to stay where it is.
    static WAVES: OnceLock<[Vec<u8>; 3]> = OnceLock::new();
    let waves = WAVES.get_or_init(|| [Sound::Start, Sound::Stop, Sound::Error].map(chime::wav));
    let wave = &waves[sound as usize];
    // SAFETY: with SND_MEMORY the "name" is a pointer to a complete WAV file, which is never freed.
    unsafe {
        let _ = PlaySoundW(PCWSTR(wave.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}
