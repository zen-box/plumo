//! Per-vault, memory-only workflows. Rendering never initiates I/O.
use super::*;
use gpui::ClipboardItem;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use plan::{Plan, Task};
use std::sync::Arc;

mod ollama;
mod plan;

#[derive(Default)]
pub(super) struct Workflows {
    enabled: bool,
    models: Vec<String>,
    selected: usize,
    phase: Phase,
    from_transcript: bool,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Confirm {
        note: Option<(EntityId, u64)>,
        title: SharedString,
        plan: Plan,
    },
    // The phase owns the only strong reference. Cancel/reset invalidates all callbacks.
    Busy(Arc<()>, String),
    Preview {
        source: String,
        text: String,
        copied: bool,
    },
    Message(&'static str),
}

impl Workflows {
    pub(super) fn clear_transcript(&mut self) {
        if self.from_transcript {
            self.phase = Phase::Idle;
            self.from_transcript = false;
        }
    }
}

impl Workspace {
    fn load_local_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_enabled() || matches!(self.workflows.phase, Phase::Busy(..)) {
            return;
        }
        let l = self.locale;
        let token = Arc::new(());
        let run = Arc::downgrade(&token);
        self.workflows = Workflows {
            enabled: true,
            phase: Phase::Busy(
                token,
                l.t("正在读取本地模型…", "Reading local models…").into(),
            ),
            ..Default::default()
        };
        cx.notify();
        let check = run.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if check.strong_count() == 0 {
                        return Err("Cancelled");
                    }
                    ollama::models(l)
                })
                .await;
            this.update(cx, |this, cx| {
                if run.strong_count() == 0 {
                    return;
                }
                if !this.ai_enabled() {
                    this.workflows = Workflows::default();
                } else {
                    this.workflows.phase = match result {
                        Ok(models) => {
                            this.workflows.models = models;
                            Phase::Idle
                        }
                        Err(message) => Phase::Message(message),
                    };
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn prepare_workflow(&mut self, task: Task, transcript: bool, cx: &mut Context<Self>) {
        let l = self.locale;
        if !self.ai_enabled()
            || !self.workflows.enabled
            || matches!(self.workflows.phase, Phase::Busy(..))
        {
            return;
        }
        self.workflows.from_transcript = transcript;
        self.workflows.phase = if transcript {
            let Some(text) = self.capabilities.transcript() else {
                return;
            };
            match Plan::new(task, text, l) {
                Ok(plan) => Phase::Confirm {
                    note: None,
                    title: l.t("语音转写", "Transcript").into(),
                    plan,
                },
                Err(e) => Phase::Message(e),
            }
        } else {
            match self.active.and_then(|i| self.docs.get(i)) {
                None => Phase::Message(l.t("请先打开一篇笔记。", "Open a note first.")),
                Some(doc) => match Plan::new(task, &doc.editor.read(cx).value(), l) {
                    Ok(plan) => Phase::Confirm {
                        note: Some((doc.editor.entity_id(), doc.revision)),
                        title: doc.title.clone(),
                        plan,
                    },
                    Err(e) => Phase::Message(e),
                },
            }
        };
        cx.notify();
    }

    fn confirm_workflow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_enabled() {
            return;
        }
        let state = &mut self.workflows;
        if !state.enabled || !matches!(state.phase, Phase::Confirm { .. }) {
            return;
        }
        let Phase::Confirm { note, title, plan } = std::mem::take(&mut state.phase) else {
            return;
        };
        let Some(model) = state.models.get(state.selected) else {
            return;
        };
        let valid = match note {
            Some((editor, revision)) => {
                self.active
                    .and_then(|i| self.docs.get(i))
                    .is_some_and(|doc| {
                        doc.editor.entity_id() == editor
                            && doc.revision == revision
                            && doc.title == title
                    })
            }
            None => self.capabilities.transcript().is_some(),
        };
        if !valid {
            state.phase = Phase::Message(self.locale.t(
                "笔记已变化，请重新选择任务。",
                "Note changed. Select the task again.",
            ));
            cx.notify();
            return;
        }
        let source = format!("{} · {} · {}", title, plan.task.label(self.locale), model);
        self.workflow_step(plan, source, window, cx);
    }

    fn workflow_step(
        &mut self,
        mut plan: Plan,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ai_enabled()
            || (self.workflows.from_transcript && self.capabilities.transcript().is_none())
        {
            return;
        }
        let l = self.locale;
        let state = &mut self.workflows;
        let model = state.models[state.selected].clone();
        let stage = if plan.merging {
            l.t("合并与复核", "Consolidating")
        } else {
            l.t("分段处理", "Processing sections")
        };
        let status = format!("{stage}  {}/{} · {source}", plan.step, plan.total);
        let token = Arc::new(());
        let run = Arc::downgrade(&token);
        state.phase = Phase::Busy(token, status);
        cx.notify();
        let request = plan.request();
        cx.spawn_in(window, async move |this, cx| {
            let check = run.clone();
            let result = cx
                .background_executor()
                .spawn(async move { ollama::generate(&model, request, &check, l) })
                .await;
            this.update_in(cx, |this, window, cx| {
                if run.strong_count() == 0 {
                    return;
                }
                if !this.ai_enabled() {
                    this.workflows = Workflows::default();
                } else {
                    match result {
                        Err(e) => this.workflows.phase = Phase::Message(e),
                        Ok(reply) => match plan.accept(reply) {
                            Some(text) => {
                                this.workflows.phase = Phase::Preview {
                                    source,
                                    text,
                                    copied: false,
                                }
                            }
                            None => return this.workflow_step(plan, source, window, cx),
                        },
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn render_workflows(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.locked_screen {
            return div().into_any_element();
        }
        let l = self.locale;
        if !self.ai_enabled() {
            return v_flex()
                .gap_2()
                .items_start()
                .child(l.t(
                    "请先在「设置 → AI 与语音 → 语音与本机模型」授权 AI 摘要与待办。",
                    "Allow AI summaries and tasks in Settings → AI & Voice → Voice & local models first.",
                ))
                .child(
                    Button::new("wf-grant")
                        .small()
                        .primary()
                        .icon(Lucide::Settings)
                        .label(l.t("前往授权", "Open settings"))
                        .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                            this.open_settings_page(
                                crate::settings::SettingsTab::Ai,
                                SettingsPage::Local,
                                w,
                                cx,
                            )
                        })),
                )
                .into_any_element();
        }
        let state = &self.workflows;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let pending = matches!(state.phase, Phase::Busy(..) | Phase::Confirm { .. });
        let mut header = h_flex()
            .gap_2()
            .flex_wrap()
            .child("Ollama · 127.0.0.1:11434");
        if !pending {
            let label = if state.enabled {
                l.t("刷新模型", "Refresh models")
            } else {
                l.t("启用并读取本地模型", "Enable and list local models")
            };
            header = header.child(
                Button::new("wf-connect")
                    .small()
                    .icon(Lucide::RefreshCw)
                    .label(label)
                    .when(!state.enabled, |b| b.primary())
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, w, cx| this.load_local_models(w, cx)),
                    ),
            );
        }
        if state.enabled {
            header = header.child(
                Button::new("wf-off")
                    .small()
                    .icon(Lucide::X)
                    .label(l.t("关闭并清空", "Disable and clear"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.workflows = Workflows::default();
                        cx.notify();
                    })),
            );
        }
        let mut body = v_flex().w_full().gap_3().text_sm().child(header);
        if !state.enabled {
            return body.child(div().text_color(muted).child(l.t(
                "已关闭。读取模型列表不发送笔记。请仅使用可信、已禁用云功能的本机 Ollama。",
                "Off. Listing models sends no note data. Use a trusted local Ollama with cloud features disabled.",
            ))).into_any_element();
        }
        if !pending && !state.models.is_empty() {
            let weak = cx.weak_entity();
            let names = state.models.clone();
            let selected = state.selected;
            body = body.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .items_center()
                    .child(l.t("本地模型", "Local model"))
                    .child(
                        Button::new("wf-model-select")
                            .outline()
                            .small()
                            .icon(Lucide::ChevronDown)
                            .child(
                                div()
                                    .max_w(px(215.))
                                    .truncate()
                                    .child(names.get(selected).cloned().unwrap_or_default()),
                            )
                            .dropdown_menu(move |mut menu, _, _| {
                                menu = menu.scrollable(true).max_h(px(280.));
                                for (i, name) in names.iter().cloned().enumerate() {
                                    let weak = weak.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(name.clone())
                                            .checked(i == selected)
                                            .on_click(move |_, _, cx| {
                                                weak.update(cx, |this, cx| {
                                                    if this.ai_enabled()
                                                        && this.workflows.models.get(i)
                                                            == Some(&name)
                                                        && !matches!(
                                                            this.workflows.phase,
                                                            Phase::Busy(..) | Phase::Confirm { .. }
                                                        )
                                                    {
                                                        this.workflows.selected = i;
                                                        cx.notify();
                                                    }
                                                })
                                                .ok();
                                            }),
                                    );
                                }
                                menu
                            }),
                    ),
            );
            let note = self
                .active
                .and_then(|i| self.docs.get(i))
                .map(|d| format!("{} · {}", l.t("当前笔记", "Current note"), d.title));
            let transcript = self.capabilities.transcript().map(|s| {
                format!(
                    "{} · {}",
                    l.t("语音转写", "Transcript"),
                    s.chars().take(60).collect::<String>()
                )
            });
            if note.is_none() && transcript.is_none() {
                body = body.child(l.t(
                    "请先打开笔记或转写音频。",
                    "Open a note or transcribe audio first.",
                ));
            }
            for (from_transcript, label) in [(false, note), (true, transcript)] {
                let Some(label) = label else {
                    continue;
                };
                let mut actions = h_flex().gap_2().flex_wrap();
                for (i, (task, icon)) in [
                    (Task::Summary, Lucide::FileText),
                    (Task::Todos, Lucide::List),
                ]
                .into_iter()
                .enumerate()
                {
                    actions = actions.child(
                        Button::new(("wf-task", i + 2 * usize::from(from_transcript)))
                            .small()
                            .icon(icon)
                            .label(task.label(l))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.prepare_workflow(task, from_transcript, cx)
                            })),
                    );
                }
                body = body
                    .child(div().text_color(muted).child(label))
                    .child(actions);
            }
        }
        let section = v_flex().gap_2().border_t_1().border_color(border).pt_3();
        let cancel = Button::new("wf-cancel")
            .small()
            .icon(Lucide::X)
            .label(l.t("取消", "Cancel"))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.workflows.phase = Phase::Message(this.locale.t("已取消", "Cancelled"));
                cx.notify();
            }));
        match &state.phase {
            Phase::Idle => {}
            Phase::Message(message) => body = body.child(section.child(*message)),
            Phase::Busy(_token, progress) => {
                body = body.child(
                    section
                        .child(progress.clone())
                        .child(h_flex().child(cancel)),
                );
            }
            Phase::Confirm { title, plan, .. } => {
                let summary = format!(
                    "{} · {} · {} · {} {} · {} {}",
                    title,
                    plan.task.label(l),
                    state.models[state.selected],
                    plan.sections(),
                    l.t("段", "sections"),
                    plan.total,
                    l.t("步", "steps")
                );
                let consent = if state.from_transcript {
                    l.t("将转写文字及中间结果发送给本机 Ollama？不发送音频，仅预览结果。", "Send transcript text and intermediate results to local Ollama? No audio. Preview only.")
                } else {
                    l.t(
                    "将当前笔记正文（含未保存修改）及中间结果发送给本机 Ollama？仅预览，不改原文。",
                    "Send the note text, including unsaved edits, and intermediate results to local Ollama? Preview only. The note stays unchanged.",
                )
                };
                body = body.child(
                    section.child(summary).child(consent).child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("wf-run")
                                    .small()
                                    .primary()
                                    .icon(Lucide::Play)
                                    .label(l.t("确认发送并运行", "Confirm and run"))
                                    .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                        this.confirm_workflow(w, cx)
                                    })),
                            )
                            .child(cancel),
                    ),
                );
            }
            Phase::Preview {
                source,
                text,
                copied,
            } => {
                let copy = Button::new("wf-copy")
                    .small()
                    .icon(Lucide::Copy)
                    .label(if *copied {
                        l.t("已复制", "Copied")
                    } else {
                        l.t("复制结果", "Copy result")
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if this.ai_enabled()
                            && let Phase::Preview { text, copied, .. } = &mut this.workflows.phase
                        {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                            *copied = true;
                            cx.notify();
                        }
                    }));
                let clear = Button::new("wf-clear")
                    .small()
                    .icon(Lucide::Trash)
                    .label(l.t("清空预览", "Clear preview"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.workflows.phase = Phase::Idle;
                        cx.notify();
                    }));
                // Plain text only: never resolve model-generated links, embeds or commands.
                body = body.child(
                    section
                        .child(
                            h_flex()
                                .gap_2()
                                .child(l.t("结果预览", "Preview"))
                                .child(copy)
                                .child(clear),
                        )
                        .child(div().text_color(muted).child(source.clone()))
                        .child(div().w_full().child(text.clone())),
                );
            }
        }
        body.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_and_vault_reset_invalidate_pending_callbacks() {
        let mut state = Workflows::default();
        assert!(!state.enabled);
        for reset in [false, true] {
            let owner = Arc::new(());
            let callback = Arc::downgrade(&owner);
            state.phase = Phase::Busy(owner, String::new());
            assert_eq!(callback.strong_count(), 1);
            if reset {
                state = Workflows::default();
            } else {
                state.phase = Phase::Idle;
            }
            assert!(matches!(state.phase, Phase::Idle));
            assert_eq!(callback.strong_count(), 0);
        }
    }
    #[test]
    fn replacing_transcript_cancels_only_dependent_tasks() {
        let mut state = Workflows {
            phase: Phase::Busy(Arc::new(()), String::new()),
            ..Default::default()
        };
        state.clear_transcript();
        let Phase::Busy(token, _) = &state.phase else {
            panic!()
        };
        let callback = Arc::downgrade(token);
        state.from_transcript = true;
        state.clear_transcript();
        assert_eq!(callback.strong_count(), 0);
        assert!(matches!(state.phase, Phase::Idle));
    }
}
