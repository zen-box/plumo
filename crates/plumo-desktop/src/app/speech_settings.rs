//! Separate settings for the two optional online speech services.
use super::*;
use gpui_kit::component::Selectable;

pub(super) struct SpeechDraft {
    reading: bool,
    address: Entity<InputState>,
    key: Entity<InputState>,
    model: Entity<InputState>,
    voice: Entity<InputState>,
    speed: f32,
    error: Option<String>,
}

impl Workspace {
    pub(crate) fn discard_speech_settings(&mut self) {
        self.speech_settings = None;
    }

    pub(super) fn speech_service(&self, reading: bool) -> &SpeechService {
        if reading {
            &self.app_state.speech_reader
        } else {
            &self.app_state.speech_transcript
        }
    }

    fn configure_speech(&mut self, reading: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen {
            return;
        }
        let current = self.speech_service(reading).clone();
        let input = |value, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let key = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(self.locale.t(
                "留空以保留同一地址的密钥",
                "Leave blank to keep the key for this URL",
            ));
            input.set_masked(true, window, cx);
            input
        });
        self.speech_settings = Some(SpeechDraft {
            reading,
            address: input(current.base_url, window, cx),
            key,
            model: input(current.model, window, cx),
            voice: input(current.voice, window, cx),
            speed: if (0.25..=4.0).contains(&current.speed) {
                current.speed
            } else {
                1.0
            },
            error: None,
        });
        cx.notify();
    }

    fn save_speech_service(
        &mut self,
        reading: bool,
        local: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked_screen {
            return;
        }
        let previous = self.speech_service(reading).clone();
        let next = if local {
            SpeechService {
                enabled: false,
                api_key: String::new(),
                ..previous.clone()
            }
        } else {
            let Some(draft) = self
                .speech_settings
                .as_ref()
                .filter(|draft| draft.reading == reading)
            else {
                return;
            };
            let read = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
            let base_url = read(&draft.address);
            let mut api_key = read(&draft.key);
            if api_key.is_empty()
                && base_url.trim_end_matches('/') == previous.base_url.trim_end_matches('/')
            {
                api_key.clone_from(&previous.api_key);
            }
            let next = SpeechService {
                enabled: true,
                base_url,
                api_key,
                model: read(&draft.model),
                voice: read(&draft.voice),
                speed: draft.speed,
            };
            if let Err(error) = speech::online_service(&next, reading) {
                self.speech_settings.as_mut().unwrap().error = Some(error);
                cx.notify();
                return;
            }
            next
        };
        if reading {
            self.app_state.speech_reader = next;
        } else {
            self.app_state.speech_transcript = next;
        }
        if let Err(error) = self.app_state.try_save() {
            if reading {
                self.app_state.speech_reader = previous;
            } else {
                self.app_state.speech_transcript = previous;
            }
            if let Some(draft) = &mut self.speech_settings {
                draft.error = Some(error);
            } else {
                window.push_notification(Notification::error(error), cx);
            }
            cx.notify();
            return;
        }
        self.speech_service_changed(reading);
        self.speech_settings = None;
        cx.notify();
    }

    pub(super) fn render_speech_service(
        &self,
        reading: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let l = self.locale;
        let color = cx.theme().muted_foreground;
        let mode = self.speech_service(reading);
        let mut body = v_flex().gap_2();
        let domain = if mode.enabled {
            speech::online_service(mode, reading).unwrap_or_else(|_| {
                l.t("检查在线语音配置", "Check online speech settings")
                    .into()
            })
        } else if reading {
            l.t("本机 · Windows 系统语音", "Local · Windows voices")
                .into()
        } else {
            l.t("本机 · whisper.cpp", "Local · whisper.cpp").into()
        };
        body = body.child(div().text_xs().text_color(color).child(domain));
        body = body.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new(("speech-local", usize::from(reading)))
                        .small()
                        .outline()
                        .label(if mode.enabled && !mode.api_key.is_empty() {
                            l.t("切回本机并清除密钥", "Use local and clear API key")
                        } else {
                            l.t("使用本机", "Use local")
                        })
                        .selected(!mode.enabled)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            if this.speech_service(reading).enabled {
                                this.save_speech_service(reading, true, window, cx);
                            } else {
                                this.speech_settings = None;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    Button::new(("speech-online", usize::from(reading)))
                        .small()
                        .outline()
                        .label(l.t("配置在线 API", "Configure online API"))
                        .selected(mode.enabled)
                        .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                            this.configure_speech(reading, w, cx)
                        })),
                ),
        );
        if let Some(draft) = self
            .speech_settings
            .as_ref()
            .filter(|draft| draft.reading == reading)
        {
            let field = |name, input: &Entity<InputState>| {
                v_flex()
                    .gap_1()
                    .child(div().text_xs().text_color(color).child(name))
                    .child(Input::new(input).small())
            };
            let form = v_flex()
                .gap_2()
                .p_2()
                .rounded_md()
                .bg(cx.theme().secondary.opacity(0.45))
                .child(
                    h_flex().child(
                        Button::new(("speech-openai", usize::from(reading)))
                            .small()
                            .outline()
                            .label(l.t("填入 OpenAI 示例", "Fill OpenAI defaults"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                if let Some(draft) = this
                                    .speech_settings
                                    .as_mut()
                                    .filter(|draft| draft.reading == reading)
                                {
                                    draft.address.update(cx, |field, cx| {
                                        field.set_value("https://api.openai.com/v1", w, cx)
                                    });
                                    draft.model.update(cx, |field, cx| {
                                        field.set_value(
                                            if reading {
                                                "gpt-4o-mini-tts"
                                            } else {
                                                "whisper-1"
                                            },
                                            w,
                                            cx,
                                        )
                                    });
                                    if reading {
                                        draft.voice.update(cx, |field, cx| {
                                            field.set_value("alloy", w, cx)
                                        });
                                    }
                                    draft.key.update(cx, |field, cx| field.set_value("", w, cx));
                                    cx.notify();
                                }
                            })),
                    ),
                )
                .child(field(
                    l.t("HTTPS API 基础地址", "HTTPS API base URL"),
                    &draft.address,
                ))
                .child(field(l.t("模型", "Model"), &draft.model))
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(color)
                                .child(l.t("此地址的 API 密钥", "API key for this URL")),
                        )
                        .child(Input::new(&draft.key).small().mask_toggle()),
                )
                .when(reading, |form| {
                    form.child(field(l.t("声音 ID", "Voice ID"), &draft.voice))
                        .child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .child(l.t("语速", "Speed"))
                                .children([0.75, 1.0, 1.25, 1.5].into_iter().enumerate().map(
                                    |(i, speed)| {
                                        Button::new(("speech-rate", i))
                                            .small()
                                            .ghost()
                                            .label(format!("{speed}×"))
                                            .selected(speed == draft.speed)
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, _, cx| {
                                                    if let Some(draft) = &mut this.speech_settings {
                                                        draft.speed = speed;
                                                        cx.notify();
                                                    }
                                                },
                                            ))
                                    },
                                )),
                        )
                })
                .child(div().text_xs().text_color(color).child(l.t(
                    "更换地址时请填写对应密钥，每次发送前都会确认。",
                    "Use the key for this URL. Each request asks before sending content.",
                )))
                .when_some(draft.error.clone(), |form, error| {
                    form.child(div().text_xs().text_color(cx.theme().danger).child(error))
                })
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("speech-save-api")
                                .small()
                                .primary()
                                .label(l.t("保存并使用在线 API", "Save and use online API"))
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.save_speech_service(reading, false, window, cx)
                                })),
                        )
                        .child(
                            Button::new("speech-cancel-api")
                                .small()
                                .ghost()
                                .label(l.t("取消", "Cancel"))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.speech_settings = None;
                                    cx.notify();
                                })),
                        ),
                );
            body = body.child(form);
        }
        body.into_any_element()
    }
}
