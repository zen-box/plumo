//! Vault-scoped host capabilities. Declarative plugins cannot invoke these services.
use super::*;
use crate::commands::{ReadAloud, Transcribe};
use std::sync::Arc;

fn grants_path(root: &Path) -> Result<PathBuf, String> {
    let identity = root.canonicalize().map_err(|err| err.to_string())?;
    let id = plumo_core::plugin::sha256_hex(identity.as_os_str().as_encoded_bytes());
    let config = crate::state::config_home().ok_or("Missing application config directory")?;
    Ok(config.join("capabilities-v1").join(format!("{id}.json")))
}

fn read_grants(path: &Path) -> Result<[bool; 3], String> {
    use std::io::Read;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok([false; 3]),
        Err(err) => return Err(err.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(257)
        .read_to_end(&mut bytes)
        .map_err(|err| err.to_string())?;
    if bytes.len() > 256 {
        return Err("Capability settings exceed the size limit".into());
    }
    serde_json::from_slice(&bytes).map_err(|err| err.to_string())
}

fn save_grant(path: &Path, feature: Feature, remembered: bool) -> Result<(), String> {
    static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _writer = WRITES.lock().map_err(|err| err.to_string())?;
    let parent = path
        .parent()
        .ok_or("Missing capability settings directory")?;
    std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    let mut grants = read_grants(path)?;
    grants[feature as usize] = remembered;
    let bytes = serde_json::to_vec(&grants).map_err(|err| err.to_string())?;
    protection::replace(path, &bytes, || Ok(()))
}

#[derive(Clone, Copy, PartialEq)]
enum Feature {
    Reader,
    Transcript,
    Ai,
}
use Feature::*;
#[derive(Default)]
pub(super) struct Capabilities {
    grants: [bool; 3],
    remembered: [bool; 3],
    reading: Option<Arc<()>>,
    recognizing: Option<Arc<()>>,
    confirm: Option<TranscriptionRequest>,
    read_consent: Option<Arc<()>>,
    speech_error: Option<String>,
    result: Option<String>,
    health_request: Option<Arc<()>>,
    transcription_health: Option<speech::TranscriptionHealth>,
}

struct TranscriptionRequest {
    path: PathBuf,
    online: Option<(SpeechService, String, u64, Option<std::time::SystemTime>)>,
}
impl Capabilities {
    pub(super) fn for_vault(root: &Path) -> Self {
        let remembered = grants_path(root)
            .and_then(|path| read_grants(&path))
            .unwrap_or_default();
        Self {
            grants: remembered,
            remembered,
            ..Self::default()
        }
    }

    fn remember(&mut self, root: &Path, feature: Feature, remember: bool) -> Result<(), String> {
        save_grant(&grants_path(root)?, feature, remember)?;
        self.remembered[feature as usize] = remember;
        Ok(())
    }

    fn has(&self, feature: Feature) -> bool {
        self.grants[feature as usize]
    }
    fn toggle(&mut self, feature: Feature) {
        let value = !self.has(feature);
        self.grants[feature as usize] = value;
        if !value {
            match feature {
                Reader => {
                    self.reading = None;
                    self.read_consent = None;
                }
                Transcript => {
                    self.recognizing = None;
                    self.result = None;
                    self.confirm = None;
                    self.speech_error = None;
                }
                Ai => {}
            }
        }
    }
    pub(super) fn transcript(&self) -> Option<&str> {
        self.result.as_deref().filter(|_| self.has(Transcript))
    }
}
impl Workspace {
    pub(super) fn speech_service_changed(&mut self, reading: bool) {
        let c = &mut self.capabilities;
        if reading {
            c.reading = None;
            c.read_consent = None;
        } else {
            c.recognizing = None;
            c.confirm = None;
            c.speech_error = None;
        }
    }

    fn change_capability(
        &mut self,
        feature: Feature,
        remember_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked_screen {
            return;
        }
        let enabled = self.capabilities.has(feature);
        let remembered = self.capabilities.remembered[feature as usize];
        if remember_only && !enabled {
            return;
        }
        if (remember_only || remembered)
            && let Err(err) =
                self.capabilities
                    .remember(&self.vault.root, feature, remember_only && !remembered)
        {
            window.push_notification(Notification::error(err), cx);
            return;
        }
        if !remember_only {
            self.capabilities.toggle(feature);
            match feature {
                Ai => self.workflows = Default::default(),
                Transcript if enabled => self.workflows.clear_transcript(),
                _ => {}
            }
        }
        cx.notify();
    }

    pub(crate) fn speech_menu(&self) -> (bool, bool) {
        (
            !self.locked_screen && self.capabilities.has(Reader),
            !self.locked_screen && self.capabilities.has(Transcript),
        )
    }
    pub(super) fn ai_enabled(&self) -> bool {
        !self.locked_screen && self.capabilities.has(Ai)
    }
    fn check_transcription_service(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen || self.capabilities.health_request.is_some() {
            return;
        }
        let token = Arc::new(());
        let ticket = Arc::downgrade(&token);
        self.capabilities.health_request = Some(token);
        self.capabilities.transcription_health = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let health = cx
                .background_executor()
                .spawn(async { speech::transcription_health() })
                .await;
            this.update(cx, |this, cx| {
                if ticket.strong_count() != 0 && !this.locked_screen {
                    this.capabilities.health_request = None;
                    this.capabilities.transcription_health = Some(health);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_capabilities(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale;
        let muted = cx.theme().muted_foreground;
        let mut body = v_flex().gap_2().child(div().text_xs().text_color(muted).child(l.t(
            "授权默认仅本次会话有效。记住后，此笔记库下次解锁时会恢复授权。",
            "Grants last for the session by default. Remembered grants return when this vault is unlocked.",
        )));
        for (i, (feature, title, access)) in [
            (
                Reader,
                l.t("笔记朗读", "Read aloud"),
                l.t(
                    "朗读所选文字或当前笔记。",
                    "Read selected text or the current note.",
                ),
            ),
            (
                Transcript,
                l.t("语音转写", "Transcription"),
                l.t("把所选音频转成文字。", "Convert selected audio to text."),
            ),
            (
                Ai,
                l.t("AI 摘要与待办", "AI summaries and tasks"),
                l.t(
                    "确认后发送正文或转写结果 → 本机 Ollama · 127.0.0.1:11434",
                    "Confirmed note or transcript → local Ollama · 127.0.0.1:11434",
                ),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let enabled = self.capabilities.has(feature);
            let remembered = self.capabilities.remembered[feature as usize];
            body = body.child(
                v_flex()
                    .w_full()
                    .p_3()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_1()
                            .child(title)
                            .child(div().text_xs().text_color(muted).child(access)),
                    )
                    .when(feature != Ai, |card| card.child(self.render_speech_service(feature == Reader, cx)))
                    .when(feature == Reader && !self.speech_service(true).enabled, |card| card.child(div().text_xs().text_color(muted).child(l.t(
                        "使用 Windows 已安装的语音包，无需安装模型或填写 API Key。",
                        "Uses installed Windows voices. No model download or API key is required.",
                    ))))
                    .when(feature == Transcript && !self.speech_service(false).enabled, |card| card.child(div().text_xs().text_color(muted).child(l.t(
                        "请安装 whisper.cpp 和多语言 Whisper 模型，启动本机 8080 端口的服务。音频转写使用本机服务。",
                        "Install whisper.cpp and a multilingual Whisper model, then run the local server on port 8080. Transcription uses the local server.",
                    ))))
                    .when(feature == Ai, |card| card.child(div().text_xs().text_color(muted).child(l.t(
                        "需要自行安装 Ollama 和文本模型。写作助手的服务地址单独配置。",
                        "Install Ollama and a text model separately. The Writing Assistant has its own service settings.",
                    ))))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new(("grant", i))
                                    .small()
                                    .label(if enabled {
                                        l.t("停用并清空", "Disable & clear")
                                    } else {
                                        l.t("授权并启用", "Allow & enable")
                                    })
                                    .when(enabled, |b| b.primary())
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.change_capability(feature, false, window, cx);
                                        },
                                    )),
                            )
                            .when(enabled, |row| {
                                row.child(
                                    Button::new(("remember-grant", i))
                                        .small()
                                        .ghost()
                                        .label(if remembered {
                                            l.t("仅本次会话", "Keep for this session only")
                                        } else {
                                            l.t("记住此笔记库", "Remember for this vault")
                                        })
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, window, cx| {
                                                this.change_capability(feature, true, window, cx);
                                            },
                                        )),
                                )
                            }),
                    )
                    .when(feature == Transcript && !self.speech_service(false).enabled, |card| {
                        let status = self.capabilities.transcription_health.map(|status| match status {
                            speech::TranscriptionHealth::Ready => l.t("服务及模型已就绪", "Service and model are ready"),
                            speech::TranscriptionHealth::Loading => l.t("服务正在加载模型", "The service is loading its model"),
                            speech::TranscriptionHealth::Unreachable => l.t("无法连接本机服务。请先启动 whisper-server。", "Local service unreachable. Start whisper-server first."),
                            speech::TranscriptionHealth::Incompatible => l.t("本机端口已响应，未能确认 whisper.cpp 状态。请检查服务版本。", "The local port responded, but its whisper.cpp status could not be verified. Check the server version."),
                        });
                        let checking = self.capabilities.health_request.is_some();
                        card.child(h_flex().gap_2().flex_wrap()
                            .child(Button::new("check-stt-service").outline().small()
                                .icon(Lucide::RefreshCw)
                                .label(if checking { l.t("正在检查…", "Checking…") } else {
                                    l.t("检查本机转写服务", "Check local transcription service")
                                })
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.check_transcription_service(window, cx))))
                            .child(Button::new("stt-setup-guide").ghost().small().icon(Lucide::ExternalLink)
                                .label(l.t("打开 whisper.cpp 安装说明", "whisper.cpp setup guide"))
                                .on_click(|_: &ClickEvent, _, cx| cx.open_url("https://github.com/ggml-org/whisper.cpp#quick-start"))))
                            .when_some(status, |card, text| card.child(div().text_xs().text_color(muted).child(text)))
                    }),
            );
        }
        body = body.child(div().text_xs().text_color(muted).child(l.t(
            "启用后从编辑器右键「工具」或命令面板打开。",
            "Open enabled tools from the editor context menu or Command Palette.",
        )));
        let mut actions = h_flex().gap_2().flex_wrap();
        if self.speech_menu().0 && self.speech_service(true).enabled {
            actions = actions.child(
                Button::new("preview-online-voice")
                    .small()
                    .label(l.t("试听在线声音", "Preview online voice"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        let l = this.locale;
                        this.confirm_online_reading(
                            l.t(
                                "你好，这是一段 Plumo 语音试听。",
                                "Hello, this is a Plumo voice preview.",
                            )
                            .into(),
                            l.t("固定试听文字", "Fixed preview text"),
                            window,
                            cx,
                        );
                    })),
            );
        }
        if self.speech_menu().1 {
            actions = actions.child(
                Button::new("pick-stt")
                    .small()
                    .label(l.t("选择音频转写…", "Choose audio…"))
                    .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                        this.choose_transcription(&Transcribe, w, cx)
                    })),
            );
        }
        if self.ai_enabled() {
            actions =
                actions.child(
                    Button::new("open-ai-summary")
                        .small()
                        .icon(Lucide::Sparkles)
                        .label(l.t("打开 AI 摘要与待办", "Open AI summary & tasks"))
                        .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                            this.open_note_tool(false, w, cx)
                        })),
                );
        }
        body.child(actions).into_any_element()
    }
    pub(super) fn read_aloud(&mut self, _: &ReadAloud, w: &mut Window, cx: &mut Context<Self>) {
        if !self.speech_menu().0 {
            return;
        }
        let Some(i) = self.active else { return };
        let editor = self.docs[i].editor.read(cx);
        let selected = if self.view_mode == ViewMode::Live {
            self.live_edit
                .as_ref()
                .filter(|x| x.doc_ix == i)
                .map(|x| x.editor.read(cx).selected_value().to_string())
                .unwrap_or_default()
        } else {
            editor.selected_value().to_string()
        };
        let whole = selected.trim().is_empty();
        let text = if whole {
            editor.value().to_string()
        } else {
            selected
        };
        if self.speech_service(true).enabled {
            let l = self.locale;
            let scope = if whole {
                l.t("整篇笔记", "Entire note")
            } else {
                l.t("所选文字", "Selected text")
            };
            self.confirm_online_reading(text, scope, w, cx);
        } else {
            self.start_reading(text, None, w, cx);
        }
    }

    fn confirm_online_reading(
        &mut self,
        text: String,
        scope: &'static str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.speech_menu().0 || self.capabilities.read_consent.is_some() {
            return;
        }
        let config = self.speech_service(true).clone();
        let endpoint = match speech::online_service(&config, true) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                w.push_notification(Notification::error(error), cx);
                return;
            }
        };
        let l = self.locale;
        let detail = format!(
            "{scope}\n{endpoint}\n\n{}",
            l.t(
                "Plumo 将发送这段文字，并播放服务返回的音频。朗读最多 {limit} 字符。",
                "Plumo will send this text and play the returned audio. Limit: {limit} characters.",
            )
            .replace("{limit}", &speech::ONLINE_TEXT_LIMIT.to_string())
        );
        let consent = w.prompt(
            gpui::PromptLevel::Warning,
            l.t("发送文字进行在线朗读？", "Send text for online reading?"),
            Some(&detail),
            &[
                gpui::PromptButton::ok(l.t("发送并播放", "Send and play")),
                gpui::PromptButton::cancel(l.t("取消", "Cancel")),
            ],
            cx,
        );
        let token = Arc::new(());
        let ticket = Arc::downgrade(&token);
        self.capabilities.read_consent = Some(token);
        cx.spawn_in(w, async move |this, cx| {
            let accepted = consent.await == Ok(0);
            this.update_in(cx, |this, window, cx| {
                if ticket.strong_count() == 0 {
                    return;
                }
                this.capabilities.read_consent = None;
                if accepted && this.speech_menu().0 && this.speech_service(true) == &config {
                    this.start_reading(text, Some(config), window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn start_reading(
        &mut self,
        text: String,
        online: Option<SpeechService>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let token = Arc::new(());
        let run = Arc::downgrade(&token);
        self.capabilities.reading = Some(token);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let worker = run.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    if let Some(config) = online {
                        speech::speak_online(&text, &config, worker)
                    } else {
                        speech::speak(&text, worker)
                    }
                })
                .await;
            this.update_in(cx, |this, w, cx| {
                if run.strong_count() == 0 {
                    return;
                }
                this.capabilities.reading = None;
                if let Err(e) = result {
                    w.push_notification(Notification::error(e), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    pub(super) fn choose_transcription(
        &mut self,
        _: &Transcribe,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.speech_menu().1 {
            return;
        }
        let root = self.vault.root.clone();
        let files = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.locale.t("选择音频", "Choose audio").into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = files.await
                && let Some(path) = paths.pop()
            {
                this.update(cx, |this, cx| {
                    if this.vault.root == root {
                        this.offer_transcription(path, cx)
                    }
                })
                .ok();
            }
        })
        .detach();
    }
    pub(crate) fn offer_transcription(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.speech_menu().1 || self.capabilities.recognizing.is_some() {
            return;
        }
        let config = self.speech_service(false);
        let online = if config.enabled {
            let result = speech::online_service(config, false).and_then(|endpoint| {
                let metadata = std::fs::metadata(&path)
                    .map_err(|_| "Cannot read the selected audio file".to_owned())?;
                if !metadata.is_file()
                    || metadata.len() == 0
                    || metadata.len() > speech::ONLINE_AUDIO_LIMIT
                {
                    return Err(self
                        .locale
                        .t(
                            "在线转写文件必须小于或等于 25 MB，且不能为空。",
                            "Online transcription requires a non-empty file of at most 25 MB.",
                        )
                        .into());
                }
                Ok((
                    config.clone(),
                    endpoint,
                    metadata.len(),
                    metadata.modified().ok(),
                ))
            });
            match result {
                Ok(remote) => Some(remote),
                Err(error) => {
                    self.capabilities.confirm = None;
                    self.capabilities.speech_error = Some(error);
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        self.capabilities.speech_error = None;
        self.capabilities.confirm = Some(TranscriptionRequest { path, online });
        cx.notify();
    }
    fn start_transcription(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.speech_menu().1 {
            return;
        }
        let Some(request) = self.capabilities.confirm.take() else {
            return;
        };
        let current_online = self.speech_service(false);
        if match &request.online {
            Some((config, ..)) => current_online != config,
            None => current_online.enabled,
        } {
            cx.notify();
            return;
        }
        let token = Arc::new(());
        let run = Arc::downgrade(&token);
        self.capabilities.recognizing = Some(token);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let worker = run.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    if let Some((config, _, len, modified)) = request.online {
                        speech::transcribe_online(&request.path, &config, len, modified, worker)
                    } else {
                        speech::transcribe(&request.path, worker)
                    }
                })
                .await;
            this.update_in(cx, |this, w, cx| {
                if run.strong_count() == 0 || !this.speech_menu().1 {
                    return;
                }
                this.capabilities.recognizing = None;
                match result {
                    Ok(text) => {
                        this.workflows.clear_transcript();
                        this.capabilities.result = Some(text);
                    }
                    Err(e) => {
                        w.push_notification(Notification::error(e), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    pub(super) fn render_speech_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let l = self.locale;
        let c = &self.capabilities;
        let mut body = v_flex()
            .text_sm()
            .w_full()
            .gap_1()
            .px_3()
            .py_1()
            .bg(cx.theme().secondary);
        if c.reading.is_some() {
            body = body.child(
                Button::new("stop-sapi")
                    .small()
                    .label(l.t("停止朗读", "Stop reading"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.capabilities.reading = None;
                        cx.notify()
                    })),
            );
        }
        if let Some(error) = &c.speech_error {
            body = body.child(
                h_flex().gap_2().flex_wrap().child(error.clone()).child(
                    Button::new("dismiss-speech-error")
                        .small()
                        .ghost()
                        .label(l.t("关闭", "Close"))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.capabilities.speech_error = None;
                            cx.notify();
                        })),
                ),
            );
        }
        if let Some(request) = &c.confirm {
            if let Some((_, endpoint, bytes, _)) = &request.online {
                body = body
                    .child(format!(
                        "{} · {:.2} MB",
                        request
                            .path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy(),
                        *bytes as f64 / 1_000_000.
                    ))
                    .child(format!(
                        "{} {endpoint}",
                        l.t("上传音频至", "Upload audio to")
                    ));
            } else {
                body = body.child(request.path.display().to_string());
            }
            body = body.child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("stt-go")
                            .small()
                            .primary()
                            .label(if request.online.is_some() {
                                l.t("确认上传并转写", "Confirm upload and transcribe")
                            } else {
                                l.t("确认发送至本机 whisper.cpp", "Send to local whisper.cpp")
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                this.start_transcription(w, cx)
                            })),
                    )
                    .child(
                        Button::new("stt-no")
                            .small()
                            .label(l.t("取消", "Cancel"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.capabilities.confirm = None;
                                cx.notify()
                            })),
                    ),
            );
        } else if c.recognizing.is_some() {
            body = body.child(
                Button::new("stop-stt")
                    .small()
                    .label(l.t("转写中 · 取消", "Transcribing · Cancel"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.capabilities.recognizing = None;
                        cx.notify()
                    })),
            );
        } else if let Some(text) = c.transcript() {
            body = body
                .child(
                    div()
                        .id("transcript")
                        .max_h(px(100.))
                        .overflow_y_scroll()
                        .child(text.to_owned()),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("copy-stt")
                                .small()
                                .label(l.t("复制转写", "Copy transcript"))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    if let Some(text) = this.capabilities.transcript() {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            text.into(),
                                        ));
                                    }
                                })),
                        )
                        .child(
                            Button::new("clear-stt")
                                .small()
                                .label(l.t("清空", "Clear"))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.workflows.clear_transcript();
                                    this.capabilities.result = None;
                                    cx.notify()
                                })),
                        )
                        .when(self.ai_enabled(), |row| {
                            row.child(l.t(
                                "探索 → AI 可提取摘要和待办",
                                "Explore → AI for summaries and tasks",
                            ))
                        }),
                );
        } else if c.reading.is_none() && c.speech_error.is_none() {
            return None;
        }
        Some(body.into_any_element())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grants_are_off_and_revocable() {
        let mut c = Capabilities::default();
        assert_eq!(c.grants, [false; 3]);
        c.toggle(Transcript);
        c.toggle(Reader);
        let t = Arc::new(());
        let run = Arc::downgrade(&t);
        c.recognizing = Some(t);
        c.result = Some("synthetic".into());
        c.toggle(Transcript);
        assert!(c.has(Reader));
        assert!(c.transcript().is_none());
        assert_eq!(run.strong_count(), 0);
    }

    #[test]
    fn remembered_grants_are_independent_and_corrupted_files_fail_closed() {
        let root =
            std::env::temp_dir().join(format!("plumo-grants-{:032x}", rand::random::<u128>()));
        let first = root.join("vault-a.json");
        let second = root.join("vault-b.json");
        assert_eq!(read_grants(&first).unwrap(), [false; 3]);
        save_grant(&first, Reader, true).unwrap();
        save_grant(&first, Ai, true).unwrap();
        assert_eq!(read_grants(&first).unwrap(), [true, false, true]);
        assert_eq!(read_grants(&second).unwrap(), [false; 3]);
        save_grant(&first, Reader, false).unwrap();
        assert_eq!(read_grants(&first).unwrap(), [false, false, true]);
        std::fs::write(&first, b"[true, true]").unwrap();
        assert!(read_grants(&first).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
