//! Blocking speech operations. The caller owns the only strong task token.
use std::{path::Path, sync::Weak};

mod audio;
mod online;
#[cfg(windows)]
mod sapi;
mod text;
mod whisper;
pub(crate) use online::SpeechService;
pub(crate) use online::{
    ONLINE_AUDIO_LIMIT, ONLINE_TEXT_LIMIT, online_service, speak_online, transcribe_online,
};
pub(super) use whisper::{Health as TranscriptionHealth, health as transcription_health};

fn check_alive(alive: &Weak<()>) -> Result<(), String> {
    if alive.strong_count() == 0 {
        Err("语音任务已取消".into())
    } else {
        Ok(())
    }
}

pub(super) fn speak(text: &str, alive: Weak<()>) -> Result<(), String> {
    check_alive(&alive)?;
    #[cfg(windows)]
    {
        let plain = text::plain_text(text)?;
        check_alive(&alive)?;
        sapi::read_aloud(&plain, &alive)
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        Err("本地朗读暂仅支持 Windows SAPI".into())
    }
}

pub(super) fn transcribe(path: &Path, alive: Weak<()>) -> Result<String, String> {
    check_alive(&alive)?;
    let wav = audio::load(path, &alive)?;
    let preview = whisper::infer(wav, &alive)?;
    check_alive(&alive)?;
    Ok(preview)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_before_any_io() {
        assert_eq!(speak("测试", Weak::new()).unwrap_err(), "语音任务已取消");
        assert_eq!(
            transcribe(Path::new("not-a-file"), Weak::new()).unwrap_err(),
            "语音任务已取消"
        );
    }
}
