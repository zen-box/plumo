//! Explicit, same-machine collaboration. Never register the draft as an OpenDoc.
mod wire;

use super::*;
use gpui::ClipboardItem;
use gpui_kit::component::input::Editor;
use std::sync::{atomic::Ordering, mpsc::TryRecvError};
use wire::{Frame, LIMIT, Link};

#[derive(Default)]
pub(super) struct Session {
    link: Option<Link>,
    invite: Option<String>,
    draft: Option<Entity<EditorState>>,
    replica: Replica,
    oversized: bool,
}

#[derive(Default)]
struct Replica {
    rev: u64,
    // Host: last committed snapshot. Guest: last received or submitted snapshot.
    shadow: String,
    other: Option<String>,
}

impl Replica {
    fn host(&mut self, request: Frame, local: String) -> Frame {
        if self.rev == 0 || self.shadow != local {
            self.rev += 1;
            self.shadow = local;
        }
        if let Some(proposed) = request.text
            && proposed != self.shadow
        {
            if request.rev != self.rev {
                self.other = Some(proposed);
            } else {
                self.rev += 1;
                self.shadow = proposed;
            }
        }
        Frame {
            rev: self.rev,
            text: (request.rev != self.rev || self.other.is_some()).then(|| self.shadow.clone()),
            conflict: self.other.is_some(),
        }
    }

    fn guest(&mut self, reply: Frame, local: String) -> Option<Frame> {
        if reply.conflict {
            self.other = reply.text;
            return None;
        }
        let edited = local != self.shadow;
        if let Some(remote) = reply.text {
            if !edited || remote == local {
                self.shadow = remote;
                self.rev = reply.rev;
            } else if remote == self.shadow {
                // Acknowledgement of our previous submission; more typing is pending.
                self.rev = reply.rev;
            }
            // A different remote edit arrived during typing: submit against the OLD
            // revision so the host retains both versions instead of overwriting either.
        }
        let text = (edited && local != self.shadow).then(|| {
            self.shadow.clone_from(&local);
            local
        });
        Some(Frame {
            rev: self.rev,
            text,
            conflict: false,
        })
    }
}

impl Session {
    fn end(&mut self) {
        self.link = None;
        self.invite = None;
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Workspace>) {
        let Some(link) = &self.link else { return };
        let frame = match link.incoming.try_recv() {
            Ok(frame) => frame,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.end();
                cx.notify();
                return;
            }
        };
        let local = self
            .draft
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        if local.len() > LIMIT {
            self.oversized = true;
            self.replica.other = frame.text;
            self.end();
            cx.notify();
            return;
        }
        let old_rev = self.replica.rev;
        let reply = if self.invite.is_some() {
            Some(self.replica.host(frame, local.clone()))
        } else {
            self.replica.guest(frame, local.clone())
        };
        let text = &self.replica.shadow;
        if self.replica.other.is_none() && self.replica.rev != 0 {
            if let Some(editor) = &self.draft {
                if *text != local {
                    editor.update(cx, |ed, cx| ed.set_value(text.clone(), window, cx));
                }
            } else {
                self.draft = Some(draft_editor(text.clone(), window, cx));
            }
        }
        if reply.is_none_or(|f| link.outgoing.send(f).is_err()) || self.replica.other.is_some() {
            self.end();
        }
        if self.link.is_none() || self.replica.rev != old_rev {
            cx.notify();
        }
    }
}

fn draft_editor(
    text: String,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<EditorState> {
    cx.new(|cx| {
        EditorState::new(window, cx)
            .line_number(false)
            .soft_wrap(true)
            .default_value(text)
    })
}

impl Workspace {
    fn begin_collab(&mut self, host: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen || self.collab.link.is_some() || self.collab.draft.is_some() {
            return;
        }
        let l = self.locale;
        let mut session = Session::default();
        let link = if host {
            let Some(doc) = self.active.and_then(|ix| self.docs.get(ix)) else {
                return;
            };
            let text = doc.editor.read(cx).value().to_string();
            if text.len() > LIMIT {
                window.push_notification(
                    Notification::error(
                        l.t("草稿不能超过 512 KiB", "Drafts cannot exceed 512 KiB"),
                    ),
                    cx,
                );
                return;
            }
            let Ok((code, link)) = Link::host() else {
                window.push_notification(
                    Notification::error(l.t("无法创建本机会话", "Could not start local session")),
                    cx,
                );
                return;
            };
            session.invite = Some(code);
            session.draft = Some(draft_editor(text, window, cx));
            link
        } else {
            let code = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default();
            let Ok(link) = Link::join(&code) else {
                window.push_notification(
                    Notification::error(l.t(
                        "请先复制有效的本机邀请码",
                        "Copy a valid local invite first",
                    )),
                    cx,
                );
                return;
            };
            link
        };
        let stop = link.stop.clone();
        session.link = Some(link);
        self.collab = session;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                if stop.load(Ordering::Acquire) {
                    break;
                }
                if this
                    .update_in(cx, |this, window, cx| {
                        if this.locked_screen {
                            this.collab.end();
                        } else {
                            this.collab.tick(window, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn render_collab(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale;
        let s = &self.collab;
        let muted = cx.theme().muted_foreground;
        let mut panel = v_flex().w_full().gap_3().text_sm()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(l.t("本机双人草稿", "Two-person local draft")))
            .child(div().text_xs().text_color(muted).child(l.t(
                "仅在内存中共享正文，不改原笔记。切库或退出前请复制草稿。",
                "Text only. The original stays unchanged. Copy before switching vaults or quitting.",
            )));
        if s.link.is_none() && s.draft.is_none() {
            let mut actions = h_flex().gap_2();
            if let Some(doc) = self.active.and_then(|ix| self.docs.get(ix)) {
                panel = panel.child(div().truncate().child(doc.title.clone()));
                actions = actions.child(
                    Button::new("collab-host")
                        .primary()
                        .icon(Lucide::Plus)
                        .label(l.t("用当前笔记发起", "Start from current note"))
                        .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                            this.begin_collab(true, w, cx)
                        })),
                );
            } else {
                panel = panel.child(l.t(
                    "打开一篇笔记后可发起协作。",
                    "Open a note to start a session.",
                ));
            }
            return panel
                .child(
                    actions.child(
                        Button::new("collab-join")
                            .label(l.t("从剪贴板加入", "Join from clipboard"))
                            .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                this.begin_collab(false, w, cx)
                            })),
                    ),
                )
                .into_any_element();
        }
        let status = if s.oversized {
            l.t("超过 512 KiB，已停止同步", "Over 512 KiB. Sync stopped.")
        } else if s.replica.other.is_some() {
            l.t(
                "版本冲突，已停止同步。两份草稿均保留。",
                "Conflict. Sync stopped. Both drafts retained.",
            )
        } else if s.link.is_none() {
            l.t("已断开 · 仅本地编辑", "Disconnected · Local edits only")
        } else if s.replica.rev > 0 {
            l.t("已连接 · 2 人", "Connected · 2 participants")
        } else if s.invite.is_some() {
            l.t(
                "等待加入 · 仅向可信的人提供邀请码",
                "Waiting · Share the invite only with a trusted person",
            )
        } else {
            l.t("正在连接…", "Connecting…")
        };
        let mut row = h_flex().gap_2().justify_between().child(status);
        if s.link.is_some() {
            row = row.child(
                Button::new("collab-stop")
                    .small()
                    .icon(Lucide::X)
                    .label(l.t("结束会话", "End session"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.collab.end();
                        cx.notify();
                    })),
            );
        } else {
            row = row.child(
                Button::new("collab-clear")
                    .small()
                    .label(l.t("丢弃草稿", "Discard drafts"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.collab = Session::default();
                        cx.notify();
                    })),
            );
        }
        panel = panel.child(row);
        let copy = |id: &'static str, label: &'static str, which: CopyTarget| {
            Button::new(id)
                .small()
                .icon(Lucide::Copy)
                .label(label)
                .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                    let s = &this.collab;
                    let text = match which {
                        CopyTarget::Invite => s.invite.clone(),
                        CopyTarget::Local => {
                            s.draft.as_ref().map(|e| e.read(cx).value().to_string())
                        }
                        CopyTarget::Other => s.replica.other.clone(),
                    };
                    if let Some(text) = text {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        w.push_notification(Notification::success(l.t("已复制", "Copied")), cx);
                    }
                }))
        };
        let mut tools = h_flex().gap_2();
        if s.invite.is_some() && s.replica.rev == 0 {
            tools = tools.child(copy(
                "collab-invite",
                l.t("复制邀请码", "Copy invite"),
                CopyTarget::Invite,
            ));
        }
        if let Some(editor) = &s.draft {
            tools = tools.child(copy(
                "collab-copy",
                l.t("复制草稿", "Copy draft"),
                CopyTarget::Local,
            ));
            if s.replica.other.is_some() {
                tools = tools.child(copy(
                    "collab-other",
                    l.t("复制对方稿", "Copy peer draft"),
                    CopyTarget::Other,
                ));
            }
            if s.replica.rev != 0 {
                tools = tools.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("v{}", s.replica.rev)),
                );
            }
            panel = panel.child(tools).child(
                div()
                    .w_full()
                    .h(px(310.))
                    .flex_shrink_0()
                    .child(Editor::new(editor).h_full()),
            );
        }
        panel.into_any_element()
    }
}

#[derive(Clone, Copy)]
enum CopyTarget {
    Invite,
    Local,
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_during_a_remote_update_preserves_both_versions() {
        let (mut host, mut guest) = (Replica::default(), Replica::default());
        let initial = host.host(Frame::default(), "base".into());
        let poll = guest.guest(initial, String::new()).unwrap();
        let update = host.host(poll, "发起人".into());
        let stale = guest.guest(update, "加入者".into()).unwrap();
        assert_eq!(guest.shadow, "加入者");
        let conflict = host.host(stale, "发起人".into());
        assert!(conflict.conflict);
        assert_eq!(host.shadow, "发起人");
        assert_eq!(host.other.as_deref(), Some("加入者"));
        assert!(guest.guest(conflict, "加入者".into()).is_none());
        assert_eq!(guest.other.as_deref(), Some("发起人"));
    }

    #[test]
    fn guest_can_keep_typing_while_waiting_for_ack() {
        let (mut host, mut guest) = (Replica::default(), Replica::default());
        let mut reply = host.host(Frame::default(), String::new());
        for text in ["", "a", "ab", "abc", ""] {
            let proposal = guest.guest(reply, text.into()).unwrap();
            reply = host.host(proposal, host.shadow.clone());
            assert!(!reply.conflict);
            assert_eq!(host.shadow, text);
        }
    }
}
