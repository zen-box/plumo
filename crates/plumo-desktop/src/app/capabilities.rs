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
    confirm: Option<PathBuf>,
    result: Option<String>,
    health_request: Option<Arc<()>>,
    transcription_health: Option<speech::TranscriptionHealth>,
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
                Reader => self.reading = None,
                Transcript => {
                    self.recognizing = None;
                    self.result = None;
                    self.confirm = None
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
                    "选区或全文 → Windows 系统语音 · 扬声器",
                    "Selection or note → Windows SAPI · speakers",
                ),
            ),
            (
                Transcript,
                l.t("语音转写", "Transcription"),
                l.t(
                    "经确认的音频 → 本机 whisper.cpp · 127.0.0.1:8080/inference",
                    "Confirmed audio → local whisper.cpp · 127.0.0.1:8080/inference",
                ),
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
                    .when(feature == Reader, |card| card.child(div().text_xs().text_color(muted).child(l.t(
                        "使用 Windows 已安装的语音包，无需安装模型或填写 API Key。",
                        "Uses installed Windows voices. No model download or API key is required.",
                    ))))
                    .when(feature == Transcript, |card| card.child(div().text_xs().text_color(muted).child(l.t(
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
                    .when(feature == Transcript, |card| {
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
            "启用后从编辑器右键「工具」或命令面板打开。请使用可信的本机服务。",
            "Open enabled tools from the editor context menu or Command Palette. Use trusted local services.",
        )));
        let mut actions = h_flex().gap_2().flex_wrap();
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
        let text = if selected.is_empty() {
            editor.value().to_string()
        } else {
            selected
        };
        let token = Arc::new(());
        let run = Arc::downgrade(&token);
        self.capabilities.reading = Some(token);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let worker = run.clone();
            let result = cx
                .background_executor()
                .spawn(async move { speech::speak(&text, worker) })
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
        if self.speech_menu().1 && self.capabilities.recognizing.is_none() {
            self.capabilities.confirm = Some(path);
            cx.notify();
        }
    }
    fn start_transcription(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.speech_menu().1 {
            return;
        }
        let Some(path) = self.capabilities.confirm.take() else {
            return;
        };
        let token = Arc::new(());
        let run = Arc::downgrade(&token);
        self.capabilities.recognizing = Some(token);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let worker = run.clone();
            let result = cx
                .background_executor()
                .spawn(async move { speech::transcribe(&path, worker) })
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
        if let Some(path) = &c.confirm {
            body = body.child(path.display().to_string()).child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("stt-go")
                            .small()
                            .primary()
                            .label(l.t("确认发送至本机 whisper.cpp", "Send to local whisper.cpp"))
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
        } else if c.reading.is_none() {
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
