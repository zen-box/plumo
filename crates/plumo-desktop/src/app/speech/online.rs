//! OpenAI-compatible speech requests to the HTTPS endpoint selected by the user.
use super::{check_alive, text};
use rodio::{Decoder, OutputStream, Sink};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, Metadata},
    io::{Cursor, Read},
    path::Path,
    sync::Weak,
    thread,
    time::{Duration, Instant, SystemTime},
};
use url::Url;

/// Maximum uploaded audio file size in bytes (25 MB).
pub(crate) const ONLINE_AUDIO_LIMIT: u64 = 25_000_000;
/// Maximum number of Unicode scalar values in the cleaned TTS input.
/// Longer text is rejected in full.
pub(crate) const ONLINE_TEXT_LIMIT: usize = 4096;
const SPEECH_RESPONSE_LIMIT: u64 = 32 * 1024 * 1024;
const TRANSCRIPT_RESPONSE_LIMIT: u64 = 1024 * 1024;
const PLAYBACK_LIMIT: Duration = Duration::from_secs(30 * 60);
const AUDIO_CHANGED: &str = "音频文件已更改，请重新确认";

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SpeechService {
    pub enabled: bool,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub voice: String,
    pub speed: f32,
}

impl std::fmt::Debug for SpeechService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpeechService")
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

/// Validate the service settings and return the exact URL used for the request.
pub(crate) fn online_service(config: &SpeechService, reading: bool) -> Result<String, String> {
    endpoint(config, reading).map(|url| url.to_string())
}

fn endpoint(config: &SpeechService, reading: bool) -> Result<Url, String> {
    if !config.enabled {
        return Err("在线语音服务未启用".into());
    }
    let base = config.base_url.trim();
    let invalid_url = "请输入 HTTPS 服务地址，且地址中不能包含凭据、查询或片段";
    let (scheme, address) = base.split_once("://").ok_or(invalid_url)?;
    let authority = address.split('/').next().unwrap_or_default();
    if base.len() > 4096
        || !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains('@')
        || base.contains('\\')
        || base.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid_url.into());
    }
    let mut url = Url::parse(base).map_err(|_| invalid_url)?;
    if url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid_url.into());
    }
    if !valid_option(config.model.trim()) {
        return Err("请输入有效的在线语音模型".into());
    }
    let key = config.api_key.trim();
    if key.len() > 4096 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("在线语音服务密钥格式无效".into());
    }
    if reading {
        if !valid_option(config.voice.trim()) {
            return Err("请输入有效的在线朗读音色".into());
        }
        if !(0.25..=4.0).contains(&config.speed) {
            return Err("在线朗读语速必须在 0.25 到 4 之间".into());
        }
    }
    url.path_segments_mut()
        .map_err(|_| invalid_url)?
        .pop_if_empty()
        .extend(["audio", if reading { "speech" } else { "transcriptions" }]);
    Ok(url)
}

fn valid_option(value: &str) -> bool {
    !value.is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control)
}

/// Prepare the complete cleaned text and play the returned WAV on the caller's worker.
pub(crate) fn speak_online(
    text: &str,
    config: &SpeechService,
    alive: Weak<()>,
) -> Result<(), String> {
    check_alive(&alive)?;
    let request = request(config, true, "application/json")?;
    let body = speech_body(text, config)?;
    let response = post(request, &body, &alive)?;
    let wav = read_response(response.into_reader(), SPEECH_RESPONSE_LIMIT, &alive)?;
    play_wav(wav, &alive)
}

fn speech_body(markdown: &str, config: &SpeechService) -> Result<Vec<u8>, String> {
    let plain = text::plain_text(markdown)?;
    let input = plain.trim();
    if input.chars().count() > ONLINE_TEXT_LIMIT {
        return Err(format!(
            "在线朗读最多支持 {ONLINE_TEXT_LIMIT} 个字符，请缩短选区"
        ));
    }
    serde_json::to_vec(&serde_json::json!({
        "model": config.model.trim(),
        "input": input,
        "voice": config.voice.trim(),
        "speed": config.speed,
        "response_format": "wav",
    }))
    .map_err(|_| "无法准备在线朗读请求".into())
}

fn play_wav(wav: Vec<u8>, alive: &Weak<()>) -> Result<(), String> {
    check_alive(alive)?;
    let source = wav_source(wav)?;
    check_alive(alive)?;
    let (_stream, handle) = OutputStream::try_default().map_err(|_| "无法打开音频输出设备")?;
    let sink = Sink::try_new(&handle).map_err(|_| "无法播放在线朗读音频")?;
    sink.pause();
    sink.append(source);
    check_alive(alive)?;
    sink.play();
    let start = Instant::now();
    while !sink.empty() {
        if let Err(error) = check_alive(alive) {
            sink.stop();
            return Err(error);
        }
        if start.elapsed() >= PLAYBACK_LIMIT {
            sink.stop();
            return Err("在线朗读音频时长超过上限".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    check_alive(alive)
}

fn wav_source(wav: Vec<u8>) -> Result<Decoder<Cursor<Vec<u8>>>, String> {
    let invalid = "在线朗读服务返回的 WAV 无效";
    {
        let reader = hound::WavReader::new(Cursor::new(&wav)).map_err(|_| invalid)?;
        let spec = reader.spec();
        if spec.channels == 0 || spec.sample_rate == 0 || reader.duration() == 0 {
            return Err(invalid.into());
        }
        let seconds = f64::from(reader.duration()) / f64::from(spec.sample_rate);
        if seconds > PLAYBACK_LIMIT.as_secs_f64() {
            return Err("在线朗读音频时长超过上限".into());
        }
    }
    Decoder::new_wav(Cursor::new(wav)).map_err(|_| invalid.into())
}

/// Upload the audio only when its size and modification time match the consent snapshot.
pub(crate) fn transcribe_online(
    path: &Path,
    config: &SpeechService,
    file_size: u64,
    modified: Option<SystemTime>,
    alive: Weak<()>,
) -> Result<String, String> {
    check_alive(&alive)?;
    let boundary = format!("plumo{:032x}", rand::random::<u128>());
    let content_type = format!("multipart/form-data; boundary={boundary}");
    let request = request(config, false, &content_type)?;
    let mut body = multipart_header(path, config.model.trim(), &boundary);
    append_consented_audio(&mut body, path, file_size, modified, &alive)?;
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let response = post(request, &body, &alive)?;
    drop(body);
    let data = read_response(response.into_reader(), TRANSCRIPT_RESPONSE_LIMIT, &alive)?;
    let result = transcript(&data)?;
    check_alive(&alive)?;
    Ok(result)
}

fn multipart_header(path: &Path, model: &str, boundary: &str) -> Vec<u8> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let (filename, mime) = match extension.to_ascii_lowercase().as_str() {
        "wav" => ("audio.wav", "audio/wav"),
        "mp3" => ("audio.mp3", "audio/mpeg"),
        "mpga" | "mpeg" => ("audio.mpeg", "audio/mpeg"),
        "m4a" => ("audio.m4a", "audio/mp4"),
        "mp4" => ("audio.mp4", "audio/mp4"),
        "ogg" => ("audio.ogg", "audio/ogg"),
        "opus" => ("audio.opus", "audio/ogg"),
        "flac" => ("audio.flac", "audio/flac"),
        "aac" => ("audio.aac", "audio/aac"),
        "webm" => ("audio.webm", "audio/webm"),
        _ => ("audio.bin", "application/octet-stream"),
    };
    // The upload uses a fixed name for each format to keep local file names private.
    format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\njson\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
         Content-Type: {mime}\r\n\r\n"
    )
    .into_bytes()
}

fn append_consented_audio(
    body: &mut Vec<u8>,
    path: &Path,
    file_size: u64,
    modified: Option<SystemTime>,
    alive: &Weak<()>,
) -> Result<(), String> {
    if file_size == 0 || file_size > ONLINE_AUDIO_LIMIT {
        return Err("请选择非空且不超过 25 MB 的音频文件".into());
    }
    let modified = modified.ok_or("无法核对音频文件修改时间，请重新选择")?;
    check_audio_metadata(fs::metadata(path), file_size, modified)?;
    let file = File::open(path).map_err(|_| "无法打开要转写的音频文件")?;
    check_audio_metadata(file.metadata(), file_size, modified)?;
    check_alive(alive)?;
    // Leave room for the multipart closing delimiter after reading the file.
    body.reserve(file_size as usize + 64);
    let read = (&file)
        .take(file_size + 1)
        .read_to_end(body)
        .map_err(|_| "无法读取要转写的音频文件")?;
    check_alive(alive)?;
    if read as u64 != file_size {
        return Err(AUDIO_CHANGED.into());
    }
    check_audio_metadata(file.metadata(), file_size, modified)?;
    check_audio_metadata(fs::metadata(path), file_size, modified)
}

fn check_audio_metadata(
    info: std::io::Result<Metadata>,
    file_size: u64,
    modified: SystemTime,
) -> Result<(), String> {
    let info = info.map_err(|_| AUDIO_CHANGED)?;
    if !info.is_file() || info.len() != file_size || info.modified().ok() != Some(modified) {
        return Err(AUDIO_CHANGED.into());
    }
    Ok(())
}

fn request(
    config: &SpeechService,
    reading: bool,
    content_type: &str,
) -> Result<ureq::Request, String> {
    let url = endpoint(config, reading)?;
    let agent = ureq::AgentBuilder::new()
        .try_proxy_from_env(false)
        .redirects(0)
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .build();
    let mut request = agent.post(url.as_str()).set("Content-Type", content_type);
    // Scope the configured bearer token to this request at the validated HTTPS URL.
    let key = config.api_key.trim();
    if !key.is_empty() {
        request = request.set("Authorization", &format!("Bearer {key}"));
    }
    Ok(request)
}

fn post(request: ureq::Request, body: &[u8], alive: &Weak<()>) -> Result<ureq::Response, String> {
    check_alive(alive)?;
    let result = request.send_bytes(body);
    // A blocking request may already have sent bytes when the caller revokes the token.
    check_alive(alive)?;
    match result {
        Ok(response) if (200..300).contains(&response.status()) => Ok(response),
        Ok(response) => Err(format!("在线语音服务请求失败 (HTTP {})", response.status())),
        Err(ureq::Error::Status(status, _)) => Err(format!("在线语音服务请求失败 (HTTP {status})")),
        Err(ureq::Error::Transport(_)) => Err("无法连接在线语音服务，请检查网络或服务设置".into()),
    }
}

fn read_response(reader: impl Read, limit: u64, alive: &Weak<()>) -> Result<Vec<u8>, String> {
    let mut reader = reader.take(limit + 1);
    let mut chunk = [0; 16 * 1024];
    let mut bytes = Vec::new();
    loop {
        check_alive(alive)?;
        let n = reader
            .read(&mut chunk)
            .map_err(|_| "读取在线语音服务响应失败")?;
        if n == 0 {
            break;
        }
        if (bytes.len() + n) as u64 > limit {
            return Err("在线语音服务响应过大".into());
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    check_alive(alive)?;
    Ok(bytes)
}

fn transcript(data: &[u8]) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Transcript {
        text: String,
    }
    let result: Transcript =
        serde_json::from_slice(data).map_err(|_| "在线转写服务返回无效数据")?;
    let trimmed = result.text.trim();
    if trimmed.is_empty() {
        return Err("未识别出语音".into());
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn config() -> SpeechService {
        SpeechService {
            enabled: true,
            base_url: "https://speech.example.org:8443/compat/v1/".into(),
            api_key: "test-key".into(),
            model: "custom-model".into(),
            voice: "alloy".into(),
            speed: 1.0,
        }
    }

    #[test]
    fn endpoints_preserve_the_api_prefix_and_reject_ambiguous_urls() {
        let mut config = config();
        assert_eq!(
            online_service(&config, true).unwrap(),
            "https://speech.example.org:8443/compat/v1/audio/speech"
        );
        assert_eq!(
            online_service(&config, false).unwrap(),
            "https://speech.example.org:8443/compat/v1/audio/transcriptions"
        );
        for invalid in [
            "http://speech.example.org/v1",
            "https:///speech.example.org",
            "https://user:secret@speech.example.org/v1",
            "https://@speech.example.org/v1",
            "https://speech.example.org/v1?",
            "https://speech.example.org/v1#",
            "https://speech.example.org\\v1",
        ] {
            config.base_url = invalid.into();
            let error = online_service(&config, false).unwrap_err();
            assert!(!error.contains(invalid));
        }
    }

    #[test]
    fn validates_shared_and_operation_specific_options() {
        let mut config = config();
        config.speed = f32::NAN;
        assert!(online_service(&config, true).is_err());
        assert!(online_service(&config, false).is_ok());
        config.api_key = "test\r\nX-Test: injected".into();
        assert!(online_service(&config, false).is_err());
        config.api_key.clear();
        assert!(online_service(&config, false).is_ok());
        config.enabled = false;
        assert!(online_service(&config, false).is_err());
    }

    #[test]
    fn authentication_is_an_optional_header_on_validated_requests() {
        let mut config = config();
        let authenticated = request(&config, true, "application/json").unwrap();
        assert_eq!(
            authenticated.header("Authorization"),
            Some("Bearer test-key")
        );
        config.api_key.clear();
        let unauthenticated = request(&config, true, "application/json").unwrap();
        assert_eq!(unauthenticated.header("Authorization"), None);
    }

    #[test]
    fn cleans_and_rejects_overlong_speech_without_truncating() {
        let config = config();
        let body = speech_body("# 标题\n\n[正文](https://example.org) `ignored`", &config).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["input"], "标题 \n正文");
        assert_eq!(body["model"], "custom-model");
        assert_eq!(body["voice"], "alloy");
        assert_eq!(body["speed"], 1.0);
        assert_eq!(body["response_format"], "wav");
        assert!(body.get("api_key").is_none());
        assert!(speech_body(&"你".repeat(ONLINE_TEXT_LIMIT), &config).is_ok());
        assert!(speech_body(&"你".repeat(ONLINE_TEXT_LIMIT + 1), &config).is_err());
        assert!(speech_body("`code`", &config).is_err());
    }

    #[test]
    fn multipart_uses_a_fixed_audio_name_and_validated_file_bytes() {
        let path =
            std::env::temp_dir().join(format!("plumo-private-{:032x}.WAV", rand::random::<u128>()));
        fs::write(&path, b"RIFF").unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let run = Arc::new(());
        let alive = Arc::downgrade(&run);
        let mut body = multipart_header(&path, "custom-model", "test");
        let result = append_consented_audio(&mut body, &path, 4, Some(modified), &alive);
        let changed_size =
            append_consented_audio(&mut Vec::new(), &path, 3, Some(modified), &alive);
        let changed_time = append_consented_audio(
            &mut Vec::new(),
            &path,
            4,
            Some(modified - Duration::from_secs(60)),
            &alive,
        );
        fs::remove_file(&path).unwrap();
        result.unwrap();
        assert_eq!(changed_size.unwrap_err(), AUDIO_CHANGED);
        assert_eq!(changed_time.unwrap_err(), AUDIO_CHANGED);
        let body = String::from_utf8(body).unwrap();
        assert!(body.contains("name=\"model\"\r\n\r\ncustom-model"));
        assert!(body.contains("name=\"response_format\"\r\n\r\njson"));
        assert!(body.contains("filename=\"audio.wav\"\r\nContent-Type: audio/wav"));
        assert!(!body.contains("plumo-private"));
        assert!(body.ends_with("\r\n\r\nRIFF"));
    }

    #[test]
    fn rejects_cancelled_tasks_before_request_or_file_io() {
        let config = config();
        assert_eq!(
            speak_online("text", &config, Weak::new()).unwrap_err(),
            "语音任务已取消"
        );
        assert_eq!(
            transcribe_online(Path::new("missing.wav"), &config, 4, None, Weak::new()).unwrap_err(),
            "语音任务已取消"
        );
    }

    #[test]
    fn response_size_is_bounded_before_use() {
        let run = Arc::new(());
        let alive = Arc::downgrade(&run);
        assert_eq!(
            read_response(&b"1234"[..], 4, &alive).unwrap().as_slice(),
            b"1234"
        );
        assert_eq!(
            read_response(&b"12345"[..], 4, &alive).unwrap_err(),
            "在线语音服务响应过大"
        );
    }

    #[test]
    fn rejects_invalid_wav_without_opening_audio_output() {
        assert!(wav_source(b"invalid".to_vec()).is_err());
        let mut wav = Cursor::new(Vec::new());
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::new(&mut wav, spec).unwrap();
        writer.write_sample(0i16).unwrap();
        writer.finalize().unwrap();
        assert!(wav_source(wav.into_inner()).is_ok());
    }

    #[test]
    fn decodes_only_nonempty_transcripts() {
        assert_eq!(transcript(br#"{"text":" hello "}"#).unwrap(), "hello");
        assert!(transcript(br#"{"text":" "}"#).is_err());
        assert!(transcript(br#"{"error":"private response body"}"#).is_err());
    }
}
