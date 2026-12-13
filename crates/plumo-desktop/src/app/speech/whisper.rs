use super::*;
use serde_json::Value;
use std::{io::Read, time::Duration};
const ORIGIN: &str = "http://127.0.0.1:8080";
const LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(in crate::app) enum Health {
    Ready,
    Loading,
    Unreachable,
    Incompatible,
}

pub(in crate::app) fn health() -> Health {
    health_at(ORIGIN)
}

fn health_at(origin: &str) -> Health {
    let request = agent(Duration::from_secs(3))
        .get(&format!("{origin}/health"))
        .call();
    let response = match request {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(_)) => return Health::Unreachable,
    };
    let status = response.status();
    let mut data = Vec::new();
    if response
        .into_reader()
        .take(1025)
        .read_to_end(&mut data)
        .is_err()
        || data.len() > 1024
    {
        return Health::Incompatible;
    }
    match (
        status,
        serde_json::from_slice::<Value>(&data)
            .ok()
            .as_ref()
            .and_then(|v| v["status"].as_str()),
    ) {
        (200, Some("ok")) => Health::Ready,
        (503, Some("loading model")) => Health::Loading,
        _ => Health::Incompatible,
    }
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .try_proxy_from_env(false)
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(timeout)
        .build()
}
fn decode(raw: &[u8]) -> Result<String, String> {
    let data: Value = serde_json::from_slice(raw).map_err(|_| "识别服务返回无效数据")?;
    let mut lines = Vec::new();
    if let Some(segments) = data["segments"].as_array() {
        for s in segments {
            if let (Some(t), Some(text)) = (s["start"].as_f64(), s["text"].as_str())
                && t >= 0.
                && !text.trim().is_empty()
            {
                let sec = t as u64;
                lines.push(format!("[{:02}:{:02}] {}", sec / 60, sec % 60, text.trim()));
            }
        }
        if lines.len() == segments.len() && !lines.is_empty() {
            return Ok(lines.join("\n"));
        }
    }
    data["text"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .ok_or_else(|| "未识别出语音".into())
}
fn multipart(wav: &[u8], boundary: &str) -> Vec<u8> {
    let mut body=format!("--{boundary}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\nverbose_json\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nauto\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n").into_bytes();
    body.extend_from_slice(wav);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}
pub(super) fn infer(wav: Vec<u8>, alive: &Weak<()>) -> Result<String, String> {
    check_alive(alive)?;
    let boundary = format!("plumo{:032x}", rand::random::<u128>());
    let body = multipart(&wav, &boundary);
    drop(wav);
    let agent = agent(Duration::from_secs(300));
    check_alive(alive)?;
    let response = agent
        .post(&format!("{ORIGIN}/inference"))
        .set(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        )
        .send_bytes(&body)
        .map_err(|_| "请检查本机 whisper.cpp 服务、模型及 8080 端口")?;
    drop(body);
    check_alive(alive)?;
    if response.status() != 200 {
        return Err("识别请求失败".into());
    }
    let mut raw = Vec::new();
    response
        .into_reader()
        .take(LIMIT + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "读取识别结果失败")?;
    if raw.len() as u64 > LIMIT {
        return Err("识别结果超过 4 MiB".into());
    }
    decode(&raw)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_requests_status_without_audio() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        for (status, body, expected) in [
            ("200 OK", r#"{"status":"ok"}"#, 0),
            (
                "503 Service Unavailable",
                r#"{"status":"loading model"}"#,
                1,
            ),
            ("200 OK", r#"{"status":"different service"}"#, 2),
        ] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = format!("http://{}", server.local_addr().unwrap());
            let thread = std::thread::spawn(move || {
                let (mut socket, _) = server.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.trim_end(), "GET /health HTTP/1.1");
                loop {
                    line.clear();
                    let n = reader.read_line(&mut line).unwrap();
                    if n == 0 || line == "\r\n" {
                        break;
                    }
                    assert!(!line.to_ascii_lowercase().starts_with("content-length:"));
                }
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let actual = match health_at(&origin) {
                Health::Ready => 0,
                Health::Loading => 1,
                Health::Incompatible => 2,
                Health::Unreachable => 3,
            };
            thread.join().unwrap();
            assert_eq!(actual, expected);
        }
    }
    #[test]
    fn timestamps_and_fallback() {
        assert_eq!(
            decode(br#"{"segments":[{"start":65.1,"text":" hi"}]}"#).unwrap(),
            "[01:05] hi"
        );
        assert_eq!(decode(br#"{"text":"ok"}"#).unwrap(), "ok");
        assert!(decode(b"{}").is_err());
        let body = String::from_utf8(multipart(b"RIFF", "test")).unwrap();
        assert!(body.ends_with("RIFF\r\n--test--\r\n"));
        assert!(body.contains("verbose_json"));
    }
}
