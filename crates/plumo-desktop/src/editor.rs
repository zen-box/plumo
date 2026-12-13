//! Tab bar, source editor, split view, Markdown preview (with code copy,
//! clickable images + captions, audio/video cards), floating outline, and
//! status bar rendering for [`Workspace`].

use std::path::Path;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, ClipboardItem, Context, FontWeight, ImageSource,
    ObjectFit, Pixels, SharedString, SharedUri, Window, div, img, point, px, relative,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme, Icon, Selectable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Editor, Enter, Escape, MoveDown, MoveUp, Paste},
    menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
    notification::Notification,
    resizable::{h_resizable, resizable_panel},
    scroll::ScrollableElement,
    status_bar::StatusBar,
    tab::{Tab, TabBar},
    text::{MarkdownNode, MarkdownParseContext, TaskToggleEvent, TextView},
    v_flex,
};
use markdown::mdast;
use plumo_core::paths::local_path;

use crate::{
    app::Workspace,
    audio::format_duration,
    commands::editor_context_menu,
    media::{MediaKind, classify_media, resolve_image},
    state::ViewMode,
};

const TOC_WIDTH: f32 = 208.;
/// Right padding that keeps text clear of the floating outline.
pub(crate) const TOC_GUTTER: f32 = 232.;
const MEDIA_NODE_NAME: &str = "plumo-media";

#[derive(Debug, Clone, PartialEq)]
struct StandaloneMediaData {
    url: SharedUri,
    alt: SharedString,
    kind: MediaKind,
}

fn parse_standalone_media(
    node: &mdast::Node,
    cx: &MarkdownParseContext<'_>,
) -> Option<MarkdownNode> {
    let mdast::Node::Paragraph(p) = node else {
        return None;
    };
    if p.children.len() != 1 {
        return None;
    }
    let mdast::Node::Image(image) = &p.children[0] else {
        return None;
    };
    let kind = classify_media(&image.url);
    let data = StandaloneMediaData {
        url: SharedUri::from(image.url.clone()),
        alt: SharedString::from(image.alt.clone()),
        kind,
    };
    Some(
        MarkdownNode::new(MEDIA_NODE_NAME, data)
            .text(image.alt.clone())
            .markdown(cx.node_source(node).unwrap_or("")),
    )
}

// RenderOnce sees the live viewport, unlike the persisted window bounds.
#[derive(gpui::IntoElement)]
struct AdaptiveBar(Box<dyn FnOnce(f32) -> AnyElement>);

impl RenderOnce for AdaptiveBar {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        (self.0)(f32::from(window.viewport_size().width))
    }
}

impl Workspace {
    pub(crate) fn render_main(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(active) = self.active.filter(|&ix| ix < self.docs.len()) else {
            return self.render_empty(cx);
        };
        let locale = self.locale;
        let close_tip = self
            .app_state
            .shortcut_hint(locale.t("关闭标签页", "Close Tab"), "close_tab");
        let tabs: Vec<Tab> = self
            .docs
            .iter()
            .enumerate()
            .map(|(ix, doc)| {
                let label: SharedString = if doc.dirty {
                    format!("{} •", doc.title).into()
                } else {
                    doc.title.clone()
                };
                Tab::new().label(label).suffix(
                    Button::new(("close-tab", ix))
                        .ghost()
                        .xsmall()
                        .icon(Lucide::X)
                        .tooltip(close_tip.clone())
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(ix, window, cx);
                        })),
                )
            })
            .collect();

        let sidebar = if self.sidebar_visible {
            self.sidebar_width
        } else {
            0.
        };
        let modes = [
            (
                ViewMode::Live,
                Lucide::NotebookPen,
                locale.t("所见", "Live"),
                locale.t("块级所见即所得（点击块编辑）", "Block Live Preview"),
            ),
            (
                ViewMode::Source,
                Lucide::Code,
                locale.t("源码", "Source"),
                locale.t("源码编辑", "Source Editor"),
            ),
            (
                ViewMode::Split,
                Lucide::Columns2,
                locale.t("分屏", "Split"),
                locale.t("左源码右预览", "Split View"),
            ),
            (
                ViewMode::Preview,
                Lucide::Eye,
                locale.t("预览", "Preview"),
                locale.t("预览", "Preview"),
            ),
        ]
        .map(|(mode, icon, label, tip)| {
            let button = Button::new(("mode", mode as usize))
                .ghost()
                .xsmall()
                .icon(icon)
                .selected(self.view_mode == mode)
                .tooltip(if mode == ViewMode::Preview {
                    self.app_state.shortcut_hint(tip, "toggle_preview")
                } else {
                    tip.to_owned()
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.set_view_mode(mode, window, cx)
                }));
            (button, label)
        });
        let border = cx.theme().border;
        let mode_switcher = AdaptiveBar(Box::new(move |width| {
            h_flex()
                .flex_none()
                .items_center()
                .gap_0p5()
                .p_0p5()
                .rounded_md()
                .border_1()
                .border_color(border)
                .children(modes.into_iter().map(|(button, label)| {
                    button.when(width - sidebar >= 780., |b| b.label(label))
                }))
                .into_any_element()
        }));

        let body = match self.view_mode {
            ViewMode::Live => self.render_live(active, true, cx),
            ViewMode::Source => self.render_source(active, true, cx),
            ViewMode::Preview => self.render_preview(active, true, cx),
            ViewMode::Split => self.render_split(active, cx),
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                TabBar::new("tabs")
                    .underline()
                    .px_3()
                    .selected_index(active)
                    .suffix(mode_switcher)
                    .on_click(
                        cx.listener(|this, ix: &usize, window, cx| this.activate(*ix, window, cx)),
                    )
                    .children(tabs),
            )
            .child(div().flex_1().min_h_0().w_full().child(body))
            .into_any_element()
    }

    fn render_split(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let left = self.render_source(ix, false, cx);
        let right = self.render_preview(ix, false, cx);
        h_resizable("editor-split")
            .child(resizable_panel().child(left))
            .child(resizable_panel().child(right))
            .into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let locale = self.locale;
        v_flex()
            .flex_1()
            .h_full()
            .items_center()
            .justify_center()
            .gap_4()
            .child(Icon::new(Lucide::BookOpen).size_12().text_color(muted))
            .child(
                div()
                    .text_color(muted)
                    .child(locale.t("还没有打开的笔记", "No open notes")),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("empty-new")
                            .primary()
                            .icon(Lucide::FilePlus)
                            .label(locale.t("新建笔记", "New Note"))
                            .tooltip(
                                self.app_state
                                    .shortcut_hint(locale.t("新建笔记", "New Note"), "new_note"),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.new_note(window, cx)
                            })),
                    )
                    .child(
                        Button::new("empty-open")
                            .outline()
                            .icon(Lucide::FolderOpen)
                            .label(locale.t("打开文件夹", "Open Folder"))
                            .tooltip(self.app_state.shortcut_hint(
                                locale.t("打开文件夹", "Open Folder"),
                                "open_folder",
                            ))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.open_folder(window, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_preview(&self, ix: usize, allow_toc: bool, cx: &mut Context<Self>) -> AnyElement {
        let doc = &self.docs[ix];
        let dir = doc
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.vault.root.clone());
        let weak = cx.weak_entity();
        let preview_id = doc.preview.entity_id();
        let scroll = doc.scroll.clone();
        let locale = self.locale;
        let stt = self.speech_menu().1;

        let audio_snap = self.audio.snapshot();
        let video_snap = self.video.snapshot();
        let view = TextView::new(&doc.preview)
            .selectable(true)
            .scrollable(false)
            .markdown_extensions(self.md_ext.clone())
            .code_block_actions(move |code, _window: &mut Window, cx: &mut App| {
                let lang = code.lang().unwrap_or_else(|| "text".into());
                let raw = code.code().to_string();
                let muted = cx.theme().muted_foreground;
                let copy_label = locale.t("复制", "Copy");
                let copied_msg = locale.t("已复制代码", "Code copied");
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(div().text_xs().text_color(muted).child(lang))
                    .child(
                        Button::new(SharedString::from(format!("copy-code-{}", raw.len())))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Copy)
                            .label(copy_label)
                            .on_click(move |_: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                cx.write_to_clipboard(ClipboardItem::new_string(raw.clone()));
                                window.push_notification(Notification::info(copied_msg), cx);
                            }),
                    )
            })
            .markdown_block_parser(parse_standalone_media)
            .markdown_block_renderer(MEDIA_NODE_NAME, {
                let dir = dir.clone();
                let weak = weak.clone();
                let audio_snap = audio_snap.clone();
                let video_snap = video_snap.clone();
                move |node: &MarkdownNode, _window: &mut Window, cx: &mut App| {
                    let data = node
                        .data::<StandaloneMediaData>()
                        .expect("plumo-media node data");
                    let theme = cx.theme();
                    let (border, bg, fg, muted, accent) = (
                        theme.border,
                        theme.secondary.opacity(0.45),
                        theme.foreground,
                        theme.muted_foreground,
                        theme.info,
                    );
                    match data.kind {
                        MediaKind::Image => {
                            let source = resolve_image(&dir, &data.url);
                            let click_source = source.clone();
                            let caption = data.alt.clone();
                            let show_caption = !caption.is_empty();
                            let weak = weak.clone();
                            let id = SharedString::from(format!("md-img-{}", data.url.as_ref()));
                            v_flex()
                                .id(id)
                                .my_2()
                                .gap_1()
                                .items_center()
                                .cursor_pointer()
                                .on_click(move |_: &ClickEvent, window, cx| {
                                    cx.stop_propagation();
                                    let src = click_source.clone();
                                    let cap = caption.clone();
                                    let w = weak.clone();
                                    window.defer(cx, move |_, cx| {
                                        w.update(cx, |this, cx| this.open_lightbox(src, cap, cx))
                                            .ok();
                                    });
                                })
                                .child(
                                    img(source)
                                        .id(SharedString::from(format!(
                                            "img-el-{}",
                                            data.url.as_ref()
                                        )))
                                        .max_w_full()
                                        .rounded_md()
                                        .object_fit(ObjectFit::ScaleDown),
                                )
                                .when(show_caption, |box_| {
                                    box_.child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(data.alt.clone()),
                                    )
                                })
                                .into_any_element()
                        }
                        MediaKind::Audio => {
                            let file_path = local_path(&dir, data.url.as_ref());
                            let is_this = audio_snap.path.as_deref() == Some(file_path.as_path());
                            let is_playing = is_this && audio_snap.playing;
                            let pos = if is_this {
                                audio_snap.position
                            } else {
                                std::time::Duration::ZERO
                            };
                            let dur = if is_this {
                                audio_snap.duration
                            } else {
                                std::time::Duration::ZERO
                            };
                            let progress = if !dur.is_zero() {
                                (pos.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let eff_vol = if audio_snap.muted {
                                0.0
                            } else {
                                audio_snap.volume
                            };
                            let time_str = if !dur.is_zero() {
                                format!("{} / {}", format_duration(pos), format_duration(dur))
                            } else {
                                "00:00".to_string()
                            };
                            let title = if !data.alt.is_empty() {
                                data.alt.clone()
                            } else {
                                SharedString::from(data.url.as_ref().to_string())
                            };
                            let id = SharedString::from(format!("md-audio-{}", data.url.as_ref()));
                            let p_toggle = file_path.clone();
                            let w_toggle = weak.clone();
                            let w_mute = weak.clone();

                            // 40-step seamless clickable progress bar
                            let mut progress_steps = Vec::with_capacity(40);
                            for step in 0..40usize {
                                let ratio = (step as f32 + 0.5) / 40.0;
                                let filled = ratio <= progress && progress > 0.0;
                                let p_seek = file_path.clone();
                                let w_seek = weak.clone();
                                progress_steps.push(
                                    div()
                                        .id(SharedString::from(format!(
                                            "aseek-{}-{step}",
                                            data.url.as_ref()
                                        )))
                                        .flex_1()
                                        .h(px(6.))
                                        .cursor_pointer()
                                        .bg(if filled {
                                            accent
                                        } else {
                                            border.opacity(0.8)
                                        })
                                        .hover(|s| s.bg(accent.opacity(0.85)))
                                        .on_click(move |_: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            let p = p_seek.clone();
                                            let w = w_seek.clone();
                                            window.defer(cx, move |window, cx| {
                                                w.update(cx, |this, cx| {
                                                    this.audio_seek(&p, ratio, window, cx)
                                                })
                                                .ok();
                                            });
                                        }),
                                );
                            }

                            // 10-step clickable volume bar
                            let mut vol_steps = Vec::with_capacity(10);
                            for step in 0..10usize {
                                let target_vol = (step as f32 + 1.0) / 10.0;
                                let filled = eff_vol >= target_vol - 0.05;
                                let w_vol = weak.clone();
                                vol_steps.push(
                                    div()
                                        .id(SharedString::from(format!(
                                            "avol-{}-{step}",
                                            data.url.as_ref()
                                        )))
                                        .w(px(5.))
                                        .h(px(6.))
                                        .cursor_pointer()
                                        .bg(if filled {
                                            accent
                                        } else {
                                            border.opacity(0.8)
                                        })
                                        .hover(|s| s.bg(accent.opacity(0.85)))
                                        .on_click(move |_: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            let w = w_vol.clone();
                                            window.defer(cx, move |_, cx| {
                                                w.update(cx, |this, cx| {
                                                    this.audio_set_volume(target_vol, cx)
                                                })
                                                .ok();
                                            });
                                        }),
                                );
                            }

                            v_flex()
                                .id(id)
                                .my_2()
                                .px_4()
                                .py_3()
                                .gap_2()
                                .rounded_lg()
                                .border_1()
                                .border_color(border)
                                .bg(bg)
                                .child(
                                    h_flex()
                                        .gap_2p5()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .items_center()
                                                .child(
                                                    Button::new(SharedString::from(format!(
                                                        "play-audio-{}",
                                                        data.url.as_ref()
                                                    )))
                                                    .primary()
                                                    .small()
                                                    .icon(if is_playing {
                                                        Lucide::Pause
                                                    } else {
                                                        Lucide::Play
                                                    })
                                                    .tooltip(if is_playing {
                                                        locale.t("暂停", "Pause")
                                                    } else {
                                                        locale.t("播放", "Play")
                                                    })
                                                    .on_click(move |_: &ClickEvent, window, cx| {
                                                        cx.stop_propagation();
                                                        let p = p_toggle.clone();
                                                        let w = w_toggle.clone();
                                                        window.defer(cx, move |window, cx| {
                                                            w.update(cx, |this, cx| {
                                                                this.audio_toggle(&p, window, cx)
                                                            })
                                                            .ok();
                                                        });
                                                    }),
                                                )
                                                .when(stt, |row| {
                                                    let workspace = weak.clone();
                                                    let path = file_path.clone();
                                                    row.child(Button::new(SharedString::from(format!("stt-{}", data.url.as_ref())))
                                                        .small().label(locale.t("转写", "Transcribe"))
                                                        .on_click(move |_: &ClickEvent, window, cx| {
                                                            cx.stop_propagation();
                                                            let w = workspace.clone();
                                                            let p = path.clone();
                                                            window.defer(cx, move |_, cx| {
                                                                w.update(cx, |this, cx| this.offer_transcription(p, cx)).ok();
                                                            });
                                                        }))
                                                })
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(fg)
                                                        .child(title),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_1p5()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(muted)
                                                        .child(time_str),
                                                )
                                                .child(
                                                    Button::new(SharedString::from(format!(
                                                        "mute-audio-{}",
                                                        data.url.as_ref()
                                                    )))
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(if audio_snap.muted || eff_vol <= 0.01 {
                                                        Lucide::VolumeX
                                                    } else {
                                                        Lucide::Volume2
                                                    })
                                                    .tooltip(locale.t("静音 / 取消静音", "Mute / Unmute"))
                                                    .on_click(move |_: &ClickEvent, window, cx| {
                                                        cx.stop_propagation();
                                                        let w = w_mute.clone();
                                                        window.defer(cx, move |_, cx| {
                                                            w.update(cx, |this, cx| {
                                                                this.audio_toggle_mute(cx)
                                                            })
                                                            .ok();
                                                        });
                                                    }),
                                                )
                                                .child(
                                                    h_flex()
                                                        .rounded_full()
                                                        .overflow_hidden()
                                                        .children(vol_steps),
                                                ),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .w_full()
                                        .rounded_full()
                                        .overflow_hidden()
                                        .children(progress_steps),
                                )
                                .into_any_element()
                        }
                        MediaKind::Video => {
                            let file_path = local_path(&dir, data.url.as_ref());
                            let is_this = video_snap.path.as_deref() == Some(file_path.as_path());
                            let is_playing = is_this && video_snap.playing;
                            let frame = if is_this {
                                video_snap.frame.clone()
                            } else {
                                None
                            };
                            let pos = if is_this {
                                video_snap.position
                            } else {
                                std::time::Duration::ZERO
                            };
                            let dur = if is_this {
                                video_snap.duration
                            } else {
                                std::time::Duration::ZERO
                            };
                            let progress = if !dur.is_zero() {
                                (pos.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let eff_vol = if video_snap.muted {
                                0.0
                            } else {
                                video_snap.volume
                            };
                            let time_str = if !dur.is_zero() {
                                format!("{} / {}", format_duration(pos), format_duration(dur))
                            } else {
                                "00:00".to_string()
                            };
                            let title = if !data.alt.is_empty() {
                                data.alt.clone()
                            } else {
                                SharedString::from(data.url.as_ref().to_string())
                            };
                            let hint = locale.t("点击页内播放视频", "Click to play video inline");
                            let id = SharedString::from(format!("md-video-{}", data.url.as_ref()));

                            let p_surface = file_path.clone();
                            let w_surface = weak.clone();
                            let p_btn = file_path.clone();
                            let w_btn = weak.clone();
                            let w_mute = weak.clone();
                            let p_ext = file_path.clone();
                            let p_fs = file_path.clone();
                            let w_fs = weak.clone();

                            // 40-step clickable progress bar
                            let mut v_progress = Vec::with_capacity(40);
                            for step in 0..40usize {
                                let ratio = (step as f32 + 0.5) / 40.0;
                                let filled = ratio <= progress && progress > 0.0;
                                let p_seek = file_path.clone();
                                let w_seek = weak.clone();
                                v_progress.push(
                                    div()
                                        .id(SharedString::from(format!(
                                            "vseek-{}-{step}",
                                            data.url.as_ref()
                                        )))
                                        .flex_1()
                                        .h(px(6.))
                                        .cursor_pointer()
                                        .bg(if filled {
                                            accent
                                        } else {
                                            gpui::white().opacity(0.25)
                                        })
                                        .hover(|s| s.bg(accent.opacity(0.9)))
                                        .on_click(move |_: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            let p = p_seek.clone();
                                            let w = w_seek.clone();
                                            window.defer(cx, move |window, cx| {
                                                w.update(cx, |this, cx| {
                                                    this.video_seek(&p, ratio, window, cx)
                                                })
                                                .ok();
                                            });
                                        }),
                                );
                            }

                            // 10-step clickable volume bar
                            let mut v_vol = Vec::with_capacity(10);
                            for step in 0..10usize {
                                let target_vol = (step as f32 + 1.0) / 10.0;
                                let filled = eff_vol >= target_vol - 0.05;
                                let w_v = weak.clone();
                                v_vol.push(
                                    div()
                                        .id(SharedString::from(format!(
                                            "vvol-{}-{step}",
                                            data.url.as_ref()
                                        )))
                                        .w(px(5.))
                                        .h(px(6.))
                                        .cursor_pointer()
                                        .bg(if filled {
                                            accent
                                        } else {
                                            gpui::white().opacity(0.25)
                                        })
                                        .hover(|s| s.bg(accent.opacity(0.9)))
                                        .on_click(move |_: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            let w = w_v.clone();
                                            window.defer(cx, move |_, cx| {
                                                w.update(cx, |this, cx| {
                                                    this.video_set_volume(target_vol, cx)
                                                })
                                                .ok();
                                            });
                                        }),
                                );
                            }

                            v_flex()
                                .id(id)
                                .my_2()
                                .w_full()
                                .rounded_lg()
                                .overflow_hidden()
                                .border_1()
                                .border_color(border)
                                .bg(gpui::black())
                                // Video canvas surface (click to play/pause)
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "vcanvas-{}",
                                            data.url.as_ref()
                                        )))
                                        .relative()
                                        .w_full()
                                        .h(px(320.))
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .justify_center()
                                        .gap_2()
                                        .cursor_pointer()
                                        .on_click(move |_: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            if p_surface.is_file() {
                                                let p = p_surface.clone();
                                                let w = w_surface.clone();
                                                window.defer(cx, move |window, cx| {
                                                    w.update(cx, |this, cx| {
                                                        this.video_toggle(&p, window, cx)
                                                    })
                                                    .ok();
                                                });
                                            } else {
                                                window.push_notification(
                                                    Notification::warning(locale.t(
                                                        "找不到视频文件",
                                                        "Video file not found",
                                                    )),
                                                    cx,
                                                );
                                            }
                                        })
                                        .when_some(frame, |surface, f| {
                                            surface.child(
                                                img(ImageSource::Render(f))
                                                    .id(SharedString::from(format!(
                                                        "vframe-{}",
                                                        data.url.as_ref()
                                                    )))
                                                    .size_full()
                                                    .object_fit(ObjectFit::Contain),
                                            )
                                        })
                                        .when(!is_this || video_snap.frame.is_none(), |surface| {
                                            surface
                                                .child(
                                                    div()
                                                        .size_12()
                                                        .rounded_full()
                                                        .bg(gpui::white().opacity(0.18))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .child(
                                                            Icon::new(Lucide::Play)
                                                                .text_color(gpui::white()),
                                                        ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .gap_1p5()
                                                        .items_center()
                                                        .child(
                                                            Icon::new(Lucide::Film)
                                                                .small()
                                                                .text_color(
                                                                    gpui::white().opacity(0.8),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(gpui::white())
                                                                .child(title.clone()),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(gpui::white().opacity(0.65))
                                                        .child(hint),
                                                )
                                        }),
                                )
                                // Bottom video control bar
                                .child(
                                    v_flex()
                                        .w_full()
                                        .px_3()
                                        .py_2()
                                        .gap_1p5()
                                        .bg(gpui::black().opacity(0.85))
                                        .child(
                                            h_flex()
                                                .w_full()
                                                .rounded_full()
                                                .overflow_hidden()
                                                .children(v_progress),
                                        )
                                        .child(
                                            h_flex()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    h_flex()
                                                        .gap_2()
                                                        .items_center()
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "vplay-{}",
                                                                    data.url.as_ref()
                                                                )))
                                                                .px_2()
                                                                .py_0p5()
                                                                .rounded_md()
                                                                .cursor_pointer()
                                                                .bg(gpui::white().opacity(0.15))
                                                                .hover(|s| {
                                                                    s.bg(gpui::white()
                                                                        .opacity(0.28))
                                                                })
                                                                .on_click(
                                                                    move |_: &ClickEvent,
                                                                          window,
                                                                          cx| {
                                                                        cx.stop_propagation();
                                                                        let p = p_btn.clone();
                                                                        let w = w_btn.clone();
                                                                        window.defer(
                                                                            cx,
                                                                            move |window, cx| {
                                                                                w.update(
                                                                                    cx,
                                                                                    |this, cx| {
                                                                                        this.video_toggle(
                                                                                            &p,
                                                                                            window,
                                                                                            cx,
                                                                                        )
                                                                                    },
                                                                                )
                                                                                .ok();
                                                                            },
                                                                        );
                                                                    },
                                                                )
                                                                .child(
                                                                    Icon::new(if is_playing {
                                                                        Lucide::Pause
                                                                    } else {
                                                                        Lucide::Play
                                                                    })
                                                                    .xsmall()
                                                                    .text_color(gpui::white()),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(
                                                                    gpui::white().opacity(0.85),
                                                                )
                                                                .child(time_str),
                                                        ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .gap_1p5()
                                                        .items_center()
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "vmute-{}",
                                                                    data.url.as_ref()
                                                                )))
                                                                .p_1()
                                                                .rounded_md()
                                                                .cursor_pointer()
                                                                .hover(|s| {
                                                                    s.bg(gpui::white()
                                                                        .opacity(0.18))
                                                                })
                                                                .on_click(
                                                                    move |_: &ClickEvent,
                                                                          window,
                                                                          cx| {
                                                                        cx.stop_propagation();
                                                                        let w = w_mute.clone();
                                                                        window.defer(
                                                                            cx,
                                                                            move |_, cx| {
                                                                                w.update(
                                                                                    cx,
                                                                                    |this, cx| {
                                                                                        this.video_toggle_mute(
                                                                                            cx,
                                                                                        )
                                                                                    },
                                                                                )
                                                                                .ok();
                                                                            },
                                                                        );
                                                                    },
                                                                )
                                                                .child(
                                                                    Icon::new(
                                                                        if video_snap.muted
                                                                            || eff_vol <= 0.01
                                                                        {
                                                                            Lucide::VolumeX
                                                                        } else {
                                                                            Lucide::Volume2
                                                                        },
                                                                    )
                                                                    .xsmall()
                                                                    .text_color(gpui::white()),
                                                                ),
                                                        )
                                                        .child(
                                                            h_flex()
                                                                .rounded_full()
                                                                .overflow_hidden()
                                                                .children(v_vol),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "vfs-{}",
                                                                    data.url.as_ref()
                                                                )))
                                                                .p_1()
                                                                .rounded_md()
                                                                .cursor_pointer()
                                                                .hover(|s| {
                                                                    s.bg(gpui::white()
                                                                        .opacity(0.18))
                                                                })
                                                                .on_click(
                                                                    move |_: &ClickEvent,
                                                                          window,
                                                                          cx| {
                                                                        cx.stop_propagation();
                                                                        let p = p_fs.clone();
                                                                        let w = w_fs.clone();
                                                                        window.defer(
                                                                            cx,
                                                                            move |window, cx| {
                                                                                w.update(
                                                                                    cx,
                                                                                    |this, cx| {
                                                                                        this.open_video_fullscreen(
                                                                                            p,
                                                                                            window,
                                                                                            cx,
                                                                                        )
                                                                                    },
                                                                                )
                                                                                .ok();
                                                                            },
                                                                        );
                                                                    },
                                                                )
                                                                .child(
                                                                    Icon::new(Lucide::Maximize2)
                                                                        .xsmall()
                                                                        .text_color(
                                                                            gpui::white()
                                                                                .opacity(0.85),
                                                                        ),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "vext-{}",
                                                                    data.url.as_ref()
                                                                )))
                                                                .p_1()
                                                                .rounded_md()
                                                                .cursor_pointer()
                                                                .hover(|s| {
                                                                    s.bg(gpui::white()
                                                                        .opacity(0.18))
                                                                })
                                                                .on_click(
                                                                    move |_: &ClickEvent,
                                                                          _,
                                                                          cx| {
                                                                        cx.stop_propagation();
                                                                        if p_ext.is_file() {
                                                                            cx.open_with_system(
                                                                                &p_ext,
                                                                            );
                                                                        }
                                                                    },
                                                                )
                                                                .child(
                                                                    Icon::new(Lucide::ExternalLink)
                                                                        .xsmall()
                                                                        .text_color(
                                                                            gpui::white()
                                                                                .opacity(0.8),
                                                                        ),
                                                                ),
                                                        ),
                                                ),
                                        ),
                                )
                                .into_any_element()
                        }
                    }
                }
            })
            .image_source({
                let dir = dir.clone();
                move |uri: &SharedUri| resolve_image(&dir, uri)
            })
            .on_link_click({
                let weak = weak.clone();
                move |url: &SharedString, _: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let (weak, dir, url) = (weak.clone(), dir.clone(), url.to_string());
                    window.defer(cx, move |window, cx| {
                        weak.update(cx, |this, cx| this.open_link(&url, &dir, window, cx))
                            .ok();
                    });
                }
            })
            .on_task_toggle(
                move |event: &TaskToggleEvent, window: &mut Window, cx: &mut App| {
                    let (weak, marker, checked) =
                        (weak.clone(), event.marker_range(), event.checked());
                    window.defer(cx, move |window, cx| {
                        weak.update(cx, |this, cx| {
                            this.toggle_task(preview_id, marker, checked, window, cx)
                        })
                        .ok();
                    });
                },
            )
            .on_reveal(
                move |target: Bounds<Pixels>, window: &mut Window, _: &mut App| {
                    let viewport = scroll.bounds();
                    let offset = scroll.offset();
                    let lowest = -scroll.max_offset().y.max(px(0.));
                    let y = offset.y - (target.origin.y - viewport.origin.y) + px(24.);
                    scroll.set_offset(point(offset.x, y.max(lowest).min(px(0.))));
                    window.refresh();
                },
            );

        let is_empty = doc.editor.read(cx).value().trim().is_empty();
        let muted = cx.theme().muted_foreground;
        let toc = (allow_toc && self.show_toc && !doc.headings.is_empty())
            .then(|| self.render_toc(ix, cx));
        let preview_entity = doc.preview.clone();
        let editor_entity = doc.editor.clone();
        let weak_menu = cx.weak_entity();
        div()
            .id("preview-pane")
            .relative()
            .size_full()
            .child(
                div()
                    .id("preview")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&doc.scroll)
                    .when(toc.is_some(), |pane| pane.pr(px(TOC_GUTTER)))
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        if event.click_count() == 2 && this.view_mode == ViewMode::Preview {
                            this.set_view_mode(ViewMode::Source, window, cx);
                        }
                    }))
                    .context_menu(move |menu: PopupMenu, _window, cx| {
                        let selected = preview_entity.read(cx).selected_text();
                        let has_sel = !selected.is_empty();
                        let full_md = editor_entity.read(cx).value().to_string();
                        let w_edit = weak_menu.clone();
                        let w_split = weak_menu.clone();
                        menu.item(
                            PopupMenuItem::new(locale.t("复制", "Copy"))
                                .icon(Lucide::Copy)
                                .disabled(!has_sel)
                                .on_click(move |_, _window, cx| {
                                    if !selected.is_empty() {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            selected.clone(),
                                        ));
                                    }
                                }),
                        )
                        .item(
                            PopupMenuItem::new(locale.t("复制全文 Markdown", "Copy Full Markdown"))
                                .icon(Lucide::FileText)
                                .on_click(move |_, _window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        full_md.clone(),
                                    ));
                                }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new(
                                locale.t("编辑此笔记（或双击）", "Edit Note (or Double-click)"),
                            )
                            .icon(Lucide::Pencil)
                            .on_click(move |_, window, cx| {
                                w_edit
                                    .update(cx, |this, cx| {
                                        this.set_view_mode(ViewMode::Source, window, cx)
                                    })
                                    .ok();
                            }),
                        )
                        .item(
                            PopupMenuItem::new(locale.t("分屏对照", "Split View"))
                                .icon(Lucide::Columns2)
                                .on_click(move |_, window, cx| {
                                    w_split
                                        .update(cx, |this, cx| {
                                            this.set_view_mode(ViewMode::Split, window, cx)
                                        })
                                        .ok();
                                }),
                        )
                    })
                    .child(
                        h_flex().w_full().justify_center().child(
                            v_flex()
                                .w_full()
                                .max_w(px(760.))
                                .px_8()
                                .py_6()
                                .when(is_empty, |box_| {
                                    box_.child(
                                        div()
                                            .id("preview-empty-hint")
                                            .cursor_text()
                                            .text_color(muted)
                                            .child(locale.t(
                                                "空白笔记，点击开始写作…",
                                                "Empty note, click to start writing…",
                                            ))
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, window, cx| {
                                                    if this.view_mode == ViewMode::Preview {
                                                        this.set_view_mode(
                                                            ViewMode::Source,
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                },
                                            )),
                                    )
                                })
                                .when(!is_empty, |box_| box_.child(view)),
                        ),
                    ),
            )
            .vertical_scrollbar(&doc.scroll)
            .children(toc)
            .into_any_element()
    }

    fn render_source(&self, ix: usize, allow_toc: bool, cx: &mut Context<Self>) -> AnyElement {
        let doc = &self.docs[ix];
        let toc = (allow_toc && self.show_toc && !doc.headings.is_empty())
            .then(|| self.render_toc(ix, cx));
        let slash_popup = self
            .slash_menu
            .as_ref()
            .filter(|m| m.doc_ix == ix)
            .and_then(|_| self.render_slash_menu(ix, cx));
        let bubble = slash_popup
            .is_none()
            .then(|| self.render_bubble_toolbar(ix, cx))
            .flatten();
        let locale = self.locale;
        let speech = self.speech_menu();

        div()
            .relative()
            .size_full()
            .capture_action(cx.listener(|this, _: &Paste, window, cx| {
                if this.try_paste_image(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.slash_move(-1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if this.slash_move(1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.slash_dismiss(cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                if this.slash_confirm(window, cx) || this.try_continue_list(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(
                h_flex()
                    .size_full()
                    .justify_center()
                    .when(toc.is_some(), |pane| pane.pr(px(TOC_GUTTER)))
                    .child(
                        div().h_full().w_full().max_w(px(820.)).px_6().py_4().child(
                            Editor::new(&doc.editor)
                                .bordered(false)
                                .appearance(false)
                                .context_menu(move |_, _, _| editor_context_menu(locale, speech))
                                .h_full(),
                        ),
                    ),
            )
            .children(toc)
            .children(slash_popup)
            .children(bubble)
            .into_any_element()
    }

    /// The floating outline in the top-right corner of the document.
    pub(crate) fn render_toc(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (popover, border, fg, muted, hover) = (
            theme.popover,
            theme.border,
            theme.foreground,
            theme.muted_foreground,
            theme.list_hover,
        );
        let items: Vec<AnyElement> = self.docs[ix]
            .headings
            .iter()
            .enumerate()
            .map(|(i, heading)| {
                let indent = 8. + 12. * f32::from(heading.level.saturating_sub(1));
                div()
                    .id(("toc", i))
                    .py_1()
                    .pr_2()
                    .pl(px(indent))
                    .rounded_md()
                    .cursor_pointer()
                    .text_sm()
                    .truncate()
                    .text_color(if heading.level > 2 { muted } else { fg })
                    .hover(|style| style.bg(hover))
                    .child(heading.text.clone())
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.jump_to(i, window, cx)
                    }))
                    .into_any_element()
            })
            .collect();
        v_flex()
            .id("toc")
            .absolute()
            .top_4()
            .right_4()
            .w(px(TOC_WIDTH))
            .max_h(relative(0.85))
            .overflow_y_scroll()
            .p_2()
            .bg(popover)
            .border_1()
            .border_color(border)
            .rounded_lg()
            .shadow_sm()
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(self.locale.t("目录", "Outline")),
            )
            .children(items)
            .into_any_element()
    }

    pub(crate) fn render_status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let locale = self.locale;
        let label = move |text: String| {
            div()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(muted)
                .child(text)
        };
        let ready = self.is_sync_ready();
        let sync = (ready || self.settings.sync_indicator.has_error()).then(|| {
            let pending = self.sync_pending_push || self.docs.iter().any(|d| d.dirty);
            let (status, detail) = self.settings.sync_indicator.status(locale, pending);
            let action = if ready {
                locale.t("立即同步", "Sync Now")
            } else {
                locale.t("同步与加密", "Sync & E2EE")
            };
            Button::new("status-sync")
                .ghost()
                .xsmall()
                .icon(if self.settings.sync_indicator.has_error() {
                    Lucide::CircleAlert
                } else {
                    Lucide::RefreshCw
                })
                .label(status)
                .tooltip(format!("{detail}\n{action}"))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if ready {
                        this.run_sync_background(false, window, cx);
                    } else {
                        this.open_settings_page(
                            crate::settings::SettingsTab::Sync,
                            crate::app::SettingsPage::Main,
                            window,
                            cx,
                        );
                    }
                }))
        });
        let Some(doc) = self.active.and_then(|ix| self.docs.get(ix)) else {
            let mut bar = StatusBar::new()
                .left(label(self.vault.root.display().to_string()).max_w(relative(0.6)));
            if let Some(sync) = sync {
                bar = bar.right(sync);
            }
            return bar.into_any_element();
        };
        let rel = doc
            .path
            .strip_prefix(&self.vault.root)
            .unwrap_or(&doc.path)
            .display()
            .to_string();
        let (mode_icon, mode_label) = match self.view_mode {
            ViewMode::Live => (Lucide::NotebookPen, locale.t("所见", "Live")),
            ViewMode::Source => (Lucide::Code, locale.t("源码", "Source")),
            ViewMode::Split => (Lucide::Columns2, locale.t("分屏", "Split")),
            ViewMode::Preview => (Lucide::Eye, locale.t("预览", "Preview")),
        };
        let save_text = if doc.dirty {
            locale.t("未保存", "Unsaved")
        } else {
            locale.t("已保存", "Saved")
        };
        let words_text = format!("{} {}", doc.words, locale.t("字", "words"));
        let plugin_nodes: Vec<AnyElement> = if !self.app_state.enabled_plugins.is_empty() {
            let text = doc.editor.read(cx).value();
            let lines = text.bytes().filter(|&b| b == b'\n').count() + 1;
            let ctx = plumo_core::plugin::NoteContext {
                path: rel.clone(),
                title: doc.title.to_string(),
                words: doc.words,
                chars: text.chars().count(),
                lines,
                headings: doc.headings.len(),
                reading_minutes: (doc.words / 250).max(1),
                is_dirty: doc.dirty,
            };
            crate::plugins::evaluate_plugins(
                &self.vault.root,
                &self.app_state.enabled_plugins,
                &ctx,
            )
            .into_iter()
            .filter_map(|out| out.status_bar)
            .map(|node| crate::plugins::render_ui_node(&node, cx))
            .collect()
        } else {
            Vec::new()
        };
        let toc = Button::new("toggle-toc")
            .ghost()
            .xsmall()
            .icon(Lucide::ListTree)
            .selected(self.show_toc)
            .tooltip(locale.t("目录", "Outline"))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.show_toc = !this.show_toc;
                this.persist_state(None, cx);
                cx.notify();
            }));
        let mode = Button::new("toggle-mode")
            .ghost()
            .xsmall()
            .icon(mode_icon)
            .tooltip(self.app_state.shortcut_hint(
                locale.t("切换视图模式", "Cycle View Mode"),
                "toggle_preview",
            ))
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.toggle_preview(window, cx)),
            );
        AdaptiveBar(Box::new(move |width| {
            let compact = width < 960.;
            let mut bar = StatusBar::new()
                .left(label(rel).max_w(px(width * if compact { 0.24 } else { 0.32 })));
            if width >= 1120. && !plugin_nodes.is_empty() {
                bar = bar.right(
                    h_flex()
                        .gap_2()
                        .max_w(px(width * 0.18))
                        .overflow_hidden()
                        .children(plugin_nodes),
                );
            }
            if let Some(sync) = sync {
                bar = bar.right(sync);
            }
            bar.right(label(save_text.into()))
                .right(label(words_text))
                .right(toc)
                .right(mode.when(!compact, |b| b.label(mode_label)))
                .into_any_element()
        }))
        .into_any_element()
    }

    /// Fullscreen theater overlay for in-page video playback (Esc or button to exit).
    pub(crate) fn render_video_fullscreen(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let path = self.video_fullscreen.as_ref()?.clone();
        let snap = self.video.snapshot();
        let is_this = snap.path.as_deref() == Some(path.as_path());
        let is_playing = is_this && snap.playing;
        let frame = if is_this { snap.frame.clone() } else { None };
        let pos = if is_this {
            snap.position
        } else {
            std::time::Duration::ZERO
        };
        let dur = if is_this {
            snap.duration
        } else {
            std::time::Duration::ZERO
        };
        let progress = if !dur.is_zero() {
            (pos.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let eff_vol = if snap.muted { 0.0 } else { snap.volume };
        let time_str = if !dur.is_zero() {
            format!("{} / {}", format_duration(pos), format_duration(dur))
        } else {
            "00:00".to_string()
        };
        let accent = cx.theme().info;
        let locale = self.locale;
        let err_msg = if is_this { snap.error.clone() } else { None };

        let p_toggle = path.clone();
        let p_btn = path.clone();
        let p_ext = path.clone();

        let mut progress_steps = Vec::with_capacity(40);
        for step in 0..40usize {
            let ratio = (step as f32 + 0.5) / 40.0;
            let filled = ratio <= progress && progress > 0.0;
            let p_seek = path.clone();
            progress_steps.push(
                div()
                    .id(("vfs-seek", step))
                    .flex_1()
                    .h(px(6.))
                    .cursor_pointer()
                    .bg(if filled {
                        accent
                    } else {
                        gpui::white().opacity(0.25)
                    })
                    .hover(|s| s.bg(accent.opacity(0.9)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.video_seek(&p_seek, ratio, window, cx);
                    })),
            );
        }

        let mut vol_steps = Vec::with_capacity(10);
        for step in 0..10usize {
            let target_vol = (step as f32 + 1.0) / 10.0;
            let filled = eff_vol >= target_vol - 0.05;
            vol_steps.push(
                div()
                    .id(("vfs-vol", step))
                    .w(px(6.))
                    .h(px(6.))
                    .cursor_pointer()
                    .bg(if filled {
                        accent
                    } else {
                        gpui::white().opacity(0.25)
                    })
                    .hover(|s| s.bg(accent.opacity(0.9)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.video_set_volume(target_vol, cx);
                    })),
            );
        }

        Some(
            div()
                .id("video-fullscreen")
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .p_6()
                .bg(gpui::black().opacity(0.92))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_video_fullscreen(cx);
                }))
                .child(
                    div()
                        .id("vfs-close-top")
                        .absolute()
                        .top_4()
                        .right_4()
                        .size_9()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .cursor_pointer()
                        .bg(gpui::white().opacity(0.16))
                        .border_1()
                        .border_color(gpui::white().opacity(0.25))
                        .hover(|s| s.bg(gpui::white().opacity(0.30)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.close_video_fullscreen(cx);
                        }))
                        .child(Icon::new(Lucide::X).small().text_color(gpui::white())),
                )
                .child(
                    div()
                        .id("vfs-stage")
                        .w(relative(0.92))
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.video_toggle(&p_toggle, window, cx);
                        }))
                        .when_some(frame, |stage, f| {
                            stage.child(
                                img(ImageSource::Render(f))
                                    .id("vfs-frame")
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            )
                        })
                        .when_some(err_msg, |stage, msg| {
                            stage.child(
                                div()
                                    .text_sm()
                                    .text_color(gpui::white().opacity(0.85))
                                    .child(msg),
                            )
                        }),
                )
                .child(
                    v_flex()
                        .id("vfs-controls")
                        .w(relative(0.86))
                        .max_w(px(900.))
                        .px_4()
                        .py_2p5()
                        .gap_2()
                        .rounded_xl()
                        .bg(gpui::black().opacity(0.75))
                        .border_1()
                        .border_color(gpui::white().opacity(0.18))
                        .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
                        .child(
                            h_flex()
                                .w_full()
                                .rounded_full()
                                .overflow_hidden()
                                .children(progress_steps),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    h_flex()
                                        .gap_2p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .id("vfs-play")
                                                .px_2p5()
                                                .py_1()
                                                .rounded_md()
                                                .cursor_pointer()
                                                .bg(gpui::white().opacity(0.16))
                                                .hover(|s| s.bg(gpui::white().opacity(0.28)))
                                                .on_click(cx.listener(
                                                    move |this, _: &ClickEvent, window, cx| {
                                                        cx.stop_propagation();
                                                        this.video_toggle(&p_btn, window, cx);
                                                    },
                                                ))
                                                .child(
                                                    Icon::new(if is_playing {
                                                        Lucide::Pause
                                                    } else {
                                                        Lucide::Play
                                                    })
                                                    .small()
                                                    .text_color(gpui::white()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(gpui::white().opacity(0.9))
                                                .child(time_str),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .id("vfs-mute")
                                                .p_1()
                                                .rounded_md()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(gpui::white().opacity(0.18)))
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, _, cx| {
                                                        cx.stop_propagation();
                                                        this.video_toggle_mute(cx);
                                                    },
                                                ))
                                                .child(
                                                    Icon::new(if snap.muted || eff_vol <= 0.01 {
                                                        Lucide::VolumeX
                                                    } else {
                                                        Lucide::Volume2
                                                    })
                                                    .small()
                                                    .text_color(gpui::white()),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .rounded_full()
                                                .overflow_hidden()
                                                .children(vol_steps),
                                        )
                                        .child(
                                            div()
                                                .id("vfs-ext")
                                                .p_1()
                                                .rounded_md()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(gpui::white().opacity(0.18)))
                                                .on_click(move |_: &ClickEvent, _, cx| {
                                                    cx.stop_propagation();
                                                    if p_ext.is_file() {
                                                        cx.open_with_system(&p_ext);
                                                    }
                                                })
                                                .child(
                                                    Icon::new(Lucide::ExternalLink)
                                                        .small()
                                                        .text_color(gpui::white().opacity(0.85)),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id("vfs-exit")
                                                .px_2()
                                                .py_1()
                                                .rounded_md()
                                                .cursor_pointer()
                                                .text_xs()
                                                .text_color(gpui::white())
                                                .bg(gpui::white().opacity(0.16))
                                                .hover(|s| s.bg(gpui::white().opacity(0.28)))
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, _, cx| {
                                                        cx.stop_propagation();
                                                        this.close_video_fullscreen(cx);
                                                    },
                                                ))
                                                .child(locale.t("退出全屏", "Exit")),
                                        ),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
