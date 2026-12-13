//! Fullscreen image lightbox with scroll-wheel / button / keyboard zoom.

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, ImageSource, ObjectFit, ScrollDelta, ScrollEvent,
    SharedString, div, img, px, relative,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{Icon, Sizable, h_flex};

use crate::app::Workspace;

/// Fullscreen image lightbox state.
#[derive(Clone)]
pub(crate) struct LightboxImage {
    pub(crate) source: ImageSource,
    pub(crate) caption: SharedString,
    pub(crate) zoom: f32,
}

impl Workspace {
    pub(crate) fn open_lightbox(
        &mut self,
        source: ImageSource,
        caption: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.lightbox = Some(LightboxImage {
            source,
            caption,
            zoom: 1.0,
        });
        cx.notify();
    }

    pub(crate) fn zoom_lightbox(&mut self, delta: f32, cx: &mut Context<Self>) {
        if let Some(lb) = self.lightbox.as_mut() {
            lb.zoom = (lb.zoom + delta).clamp(0.25, 4.0);
            cx.notify();
        }
    }

    pub(crate) fn reset_lightbox_zoom(&mut self, cx: &mut Context<Self>) {
        if let Some(lb) = self.lightbox.as_mut() {
            lb.zoom = 1.0;
            cx.notify();
        }
    }

    pub(crate) fn close_lightbox(&mut self, cx: &mut Context<Self>) {
        if self.lightbox.take().is_some() {
            cx.notify();
        }
    }

    /// Fullscreen dark lightbox overlay for inspecting clicked images with zoom & close controls.
    pub(crate) fn render_lightbox(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lb = self.lightbox.as_ref()?;
        let source = lb.source.clone();
        let caption = lb.caption.clone();
        let zoom = lb.zoom;
        let pct = format!("{}%", (zoom * 100.0).round() as u32);
        let box_w = px(760. * zoom);
        let box_h = px(480. * zoom);
        let close_label = self.locale.t("关闭", "Close");

        let pill_btn = |id: &'static str, text: &'static str| {
            div()
                .id(id)
                .px_2p5()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(gpui::white())
                .hover(|s| s.bg(gpui::white().opacity(0.18)))
                .child(text)
        };

        Some(
            div()
                .id("image-lightbox")
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .p_8()
                .bg(gpui::black().opacity(0.84))
                .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                    let dy = match event.delta {
                        ScrollDelta::Lines(delta) => delta.y,
                        ScrollDelta::Pixels(delta) => f32::from(delta.y) / 40.0,
                    };
                    if dy > 0.0 {
                        this.zoom_lightbox(0.15, cx);
                    } else if dy < 0.0 {
                        this.zoom_lightbox(-0.15, cx);
                    }
                    cx.stop_propagation();
                }))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_lightbox(cx);
                }))
                .child(
                    div()
                        .id("lightbox-close-top")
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
                        .text_color(gpui::white())
                        .hover(|s| s.bg(gpui::white().opacity(0.30)))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.close_lightbox(cx);
                        }))
                        .child(Icon::new(Lucide::X).small().text_color(gpui::white())),
                )
                .child(
                    div()
                        .id("lightbox-img-box")
                        .max_w(relative(0.94))
                        .max_h(relative(0.78))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
                        .child(
                            img(source)
                                .id("lightbox-img")
                                .w(box_w)
                                .h(box_h)
                                .rounded_lg()
                                .shadow_lg()
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .when(!caption.is_empty(), |overlay| {
                    overlay.child(
                        div()
                            .text_sm()
                            .text_color(gpui::white().opacity(0.85))
                            .child(caption),
                    )
                })
                .child(
                    h_flex()
                        .id("lightbox-toolbar")
                        .px_2()
                        .py_1()
                        .gap_1()
                        .items_center()
                        .rounded_full()
                        .bg(gpui::black().opacity(0.65))
                        .border_1()
                        .border_color(gpui::white().opacity(0.2))
                        .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
                        .child(pill_btn("lb-zoom-out", "−").on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.zoom_lightbox(-0.25, cx);
                            },
                        )))
                        .child(
                            div()
                                .id("lb-zoom-reset")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .cursor_pointer()
                                .text_xs()
                                .text_color(gpui::white().opacity(0.9))
                                .hover(|s| s.bg(gpui::white().opacity(0.18)))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.reset_lightbox_zoom(cx);
                                }))
                                .child(pct),
                        )
                        .child(pill_btn("lb-zoom-in", "+").on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.zoom_lightbox(0.25, cx);
                            },
                        )))
                        .child(div().w(px(1.)).h_4().mx_1().bg(gpui::white().opacity(0.25)))
                        .child(pill_btn("lb-close", close_label).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.close_lightbox(cx);
                            },
                        ))),
                )
                .into_any_element(),
        )
    }
}
