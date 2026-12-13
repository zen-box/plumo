//! Lightweight BYOK OpenAI-compatible AI writing assistant client.
//!
//! Works with DeepSeek, SiliconFlow, Qwen, Kimi, OpenAI, OpenRouter, and
//! offline local Ollama (`http://localhost:11434/v1`) with zero extra dependencies.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiPromptPreset {
    pub id: String,
    pub name: String,
    pub instruction: String,
    /// When `true`, output is appended after the selection instead of replacing it.
    #[serde(default)]
    pub append: bool,
    #[serde(default)]
    pub is_builtin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AiConfig {
    pub enabled: bool,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub prompts: Vec<AiPromptPreset>,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key: String::new(),
            model: "deepseek-chat".to_string(),
            prompts: default_ai_prompts(),
        }
    }
}

pub fn default_ai_prompts() -> Vec<AiPromptPreset> {
    vec![
        AiPromptPreset {
            id: "format".into(),
            name: "整理排版".into(),
            instruction: "请将以下内容整理成结构清晰、规范的 Markdown 格式（合理使用标题、列表、加粗或表格），保持原意，只输出整理后的 Markdown 正文，不要附加任何解释。".into(),
            append: false,
            is_builtin: true,
        },
        AiPromptPreset {
            id: "polish".into(),
            name: "润色句子".into(),
            instruction: "请润色以下文字，使其更通顺、自然、精炼，保留原意和原有 Markdown 语法，只输出润色后的正文，不要附加解释。".into(),
            append: false,
            is_builtin: true,
        },
        AiPromptPreset {
            id: "summarize".into(),
            name: "提炼摘要".into(),
            instruction: "请将以下内容提炼为 3–5 条简明扼要的 Markdown 无序列表要点，只输出要点列表。".into(),
            append: true,
            is_builtin: true,
        },
        AiPromptPreset {
            id: "translate".into(),
            name: "中英互译".into(),
            instruction: "如果以下内容以中文为主请翻译为地道自然的英文，如果以英文为主请翻译为流畅自然的中文；保留 Markdown 格式，只输出译文。".into(),
            append: false,
            is_builtin: true,
        },
        AiPromptPreset {
            id: "continue".into(),
            name: "继续续写".into(),
            instruction: "请根据以下内容的上下文与语气，自然地续写一段高质量的后续内容，只输出新续写的部分，不要重复原文。".into(),
            append: true,
            is_builtin: true,
        },
    ]
}

fn chat_completions_url(base_url: &str) -> Result<String, String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err("API Base URL 必须以 http:// 或 https:// 开头".into());
    }
    if trimmed.ends_with("/chat/completions") {
        Ok(trimmed.to_string())
    } else {
        Ok(format!("{trimmed}/chat/completions"))
    }
}

/// Calls an OpenAI-compatible `/chat/completions` endpoint synchronously.
pub fn ai_complete(cfg: &AiConfig, instruction: &str, text: &str) -> Result<String, String> {
    let url = chat_completions_url(&cfg.base_url)?;
    let model = cfg.model.trim();
    if model.is_empty() {
        return Err("请先填写模型名称（如 deepseek-chat / gpt-4o-mini / qwen2.5）".into());
    }
    let body = serde_json::json!({
        "model": model,
        "messages": [
            { "role": "system", "content": instruction },
            { "role": "user", "content": text }
        ],
        "temperature": 0.4
    });

    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| crate::net::agent_builder().redirects(0).build());
    let mut req = agent.post(&url).set("Content-Type", "application/json");
    let key = cfg.api_key.trim();
    if !key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {key}"));
    }

    let resp = req.send_json(body).map_err(|e| match e {
        ureq::Error::Status(code, r) => {
            let detail = r.into_string().unwrap_or_default();
            let short: String = detail.chars().take(160).collect();
            format!("AI 接口返回 HTTP {code}: {short}")
        }
        ureq::Error::Transport(t) => format!("AI 网络请求失败: {t}"),
    })?;

    let val: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("解析 AI 返回 JSON 失败: {e}"))?;
    let content = val
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|first| first.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|s| s.as_str())
        .ok_or_else(|| "AI 返回内容为空或格式不兼容".to_string())?;
    Ok(content.trim().to_string())
}

/// Tests connectivity to the configured AI endpoint and returns round-trip ms.
pub fn ai_test_connection(cfg: &AiConfig) -> Result<u128, String> {
    let t0 = std::time::Instant::now();
    let _ = ai_complete(cfg, "Reply with OK only.", "ping")?;
    Ok(t0.elapsed().as_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_chat_url_and_builds_default_prompts() {
        assert_eq!(
            chat_completions_url("https://api.deepseek.com/v1/").unwrap(),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("http://localhost:11434/v1/chat/completions").unwrap(),
            "http://localhost:11434/v1/chat/completions"
        );
        assert!(chat_completions_url("not-a-url").is_err());
        assert_eq!(default_ai_prompts().len(), 5);
    }
}
