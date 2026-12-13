//! Only fixed loopback endpoints. Never include server-provided errors in the UI.
use super::{Locale, plan::Request};
use serde_json::{Value, json};
use std::{io::Read, sync::Weak, time::Duration};

const TAGS: &str = "http://127.0.0.1:11434/api/tags";
const SHOW: &str = "http://127.0.0.1:11434/api/show";
const GENERATE: &str = "http://127.0.0.1:11434/api/generate";
const LIMIT: u64 = 1024 * 1024;

type Result<T> = std::result::Result<T, &'static str>;

fn agent(seconds: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .try_proxy_from_env(false)
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(seconds))
        .build()
}

fn response(result: std::result::Result<ureq::Response, ureq::Error>, l: Locale) -> Result<Value> {
    let invalid = l.t(
        "Ollama 响应无效或过大。",
        "Invalid or oversized Ollama response.",
    );
    let res = match result {
        Ok(res) if res.status() == 200 => res,
        Err(ureq::Error::Transport(_)) => {
            return Err(l.t(
                "连接失败或超时，请检查本机 Ollama。",
                "Connection failed or timed out. Check local Ollama.",
            ));
        }
        _ => {
            return Err(l.t(
                "本机请求失败，请检查模型和 Ollama 版本。",
                "Local request failed. Check the model and Ollama version.",
            ));
        }
    };
    let mut body = Vec::new();
    res.into_reader()
        .take(LIMIT + 1)
        .read_to_end(&mut body)
        .map_err(|_| invalid)?;
    if body.len() as u64 > LIMIT {
        return Err(invalid);
    }
    serde_json::from_slice(&body).map_err(|_| invalid)
}

fn local(model: &Value) -> bool {
    ["remote_model", "remote_host"].iter().all(|key| {
        let value = &model[*key];
        value.is_null() || value == ""
    }) && model["details"]["format"] == "gguf"
}

fn names(data: &Value, l: Locale) -> Result<Vec<String>> {
    let mut models = Vec::new();
    let tags = data["models"]
        .as_array()
        .ok_or(l.t("模型列表无效。", "Invalid model list."))?;
    for tag in tags {
        if let Some(name) = tag["name"].as_str()
            && !name.is_empty()
            && name.len() <= 80
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
            && !name.to_ascii_lowercase().contains("cloud")
            && local(tag)
            && tag["size"].as_u64().is_some_and(|size| size >= LIMIT)
        {
            models.push(name.to_owned());
        }
    }
    models.sort_unstable();
    models.dedup();
    if models.is_empty() {
        return Err(l.t(
            "未找到可用的本地 GGUF 模型。",
            "No eligible local GGUF models found.",
        ));
    }
    Ok(models)
}

pub(super) fn models(l: Locale) -> Result<Vec<String>> {
    names(&response(agent(10).get(TAGS).call(), l)?, l)
}

pub(super) fn generate(model: &str, req: Request, run: &Weak<()>, l: Locale) -> Result<String> {
    let cancelled = l.t("已取消", "Cancelled");
    if run.strong_count() == 0 {
        return Err(cancelled);
    }
    // Ollama can proxy cloud models. Check again before each prompt, not just at discovery.
    let info = response(agent(15).post(SHOW).send_json(json!({"model": model})), l)?;
    if !local(&info)
        || info["model_info"]["general.architecture"]
            .as_str()
            .is_none_or(str::is_empty)
    {
        return Err(l.t(
            "无法确认本地模型，未发送本步正文。",
            "Could not verify a local model. Step input withheld.",
        ));
    }
    let payload = json!({
        "model": model, "stream": false, "think": false,
        "system": req.system, "prompt": req.input,
        "options": { "temperature": 0.1, "num_ctx": 8192, "num_predict": 512 }
    });
    if run.strong_count() == 0 {
        return Err(cancelled);
    }
    let data = response(agent(120).post(GENERATE).send_json(payload), l)?;
    output(&data, l)
}

fn output(data: &Value, l: Locale) -> Result<String> {
    let text = data["response"].as_str().unwrap_or_default().trim();
    if data["done"] != true
        || data["done_reason"] == "length"
        || text.is_empty()
        || text.chars().count() > 1500
    {
        return Err(l.t(
            "模型输出为空、过长或不完整，请更换模型。",
            "Empty, long or incomplete output. Try another model.",
        ));
    }
    Ok(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_remote_tags_and_reject_remote_alias() {
        let mut tag = json!({"name":"sample:latest", "size":2*LIMIT, "details":{"format":"gguf"}});
        let mut tags = vec![tag.clone()];
        tag["name"] = json!("sample:cloud");
        tags.push(tag.clone());
        tag["name"] = json!("alias");
        tag["remote_host"] = json!("example.invalid");
        assert!(!local(&tag));
        tags.push(tag);
        assert_eq!(
            names(&json!({"models":tags}), Locale::En).unwrap(),
            ["sample:latest"]
        );
    }

    #[test]
    fn never_echo_errors_or_accept_partial_output() {
        for data in [
            json!({"error":"private"}),
            json!({"response":"private", "done":false}),
            json!({"response":"private", "done":true, "done_reason":"length"}),
        ] {
            assert!(!output(&data, Locale::En).unwrap_err().contains("private"));
        }
    }
}
