use std::sync::Weak;
use windows::{
    Win32::{
        Foundation::S_FALSE,
        Media::Speech::{ISpVoice, SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK, SpVoice},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
    },
    core::{Interface, PCWSTR},
};

use super::check_alive;

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // Paired with each successful CoInitializeEx (including S_FALSE) on this thread.
        unsafe { CoUninitialize() };
    }
}

pub(super) fn read_aloud(plain: &str, alive: &Weak<()>) -> Result<(), String> {
    let wide: Vec<_> = plain.encode_utf16().chain([0]).collect();
    let flags = (SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32;
    // The COM object never leaves this worker and is released before the apartment.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(|e| format!("无法初始化语音线程：{e}"))?;
        let _apartment = Apartment;
        let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("无法创建 Windows SAPI 语音：{e}"))?;
        check_alive(alive)?;
        voice
            .Speak(PCWSTR(wide.as_ptr()), flags, None)
            .map_err(|e| format!("无法朗读，请检查系统语音和音频设备：{e}"))?;
        loop {
            if let Err(cancelled) = check_alive(alive) {
                let _ = voice.Speak(PCWSTR::null(), flags | SPF_PURGEBEFORESPEAK.0 as u32, None);
                return Err(cancelled);
            }
            // The projected WaitUntilDone maps both S_FALSE (timeout) and S_OK to Ok(()).
            let result = (voice.vtable().WaitUntilDone)(voice.as_raw(), 50);
            if result != S_FALSE {
                return result.ok().map_err(|e| format!("朗读失败：{e}"));
            }
        }
    }
}
