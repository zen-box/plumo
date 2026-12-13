//! Desktop JSON theme applicator & declarative `UiNode` plugin renderer.

use std::{collections::BTreeMap, path::Path};

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, Hsla, SharedString, Window, div, px, rgb};
use gpui_kit::component::{ActiveTheme, Theme, ThemeMode, h_flex, v_flex};
use plumo_core::{
    plugin::{
        BuiltinScriptEngine, NoteContext, PluginOutput, UiNode, run_enabled_plugins, scan_plugins,
    },
    theme::{Appearance, ResolvedTheme, builtin_themes, load_vault_themes},
};

/// Convert an `(r, g, b, a)` tuple from `plumo-core` into a GPUI `Hsla`.
pub(crate) fn rgba_to_hsla((r, g, b, a): (u8, u8, u8, u8)) -> Hsla {
    let hex = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
    let mut color: Hsla = rgb(hex).into();
    color.a = a as f32 / 255.0;
    color
}

/// Look up `theme_id` in built-in + vault JSON themes and apply it to GPUI's `Theme`.
pub(crate) fn apply_theme_by_id(
    vault_root: &Path,
    theme_id: &str,
    fallback_dark: bool,
    font: Option<SharedString>,
    font_size: f32,
    window: Option<&mut Window>,
    cx: &mut App,
) -> ResolvedTheme {
    let themes = load_vault_themes(vault_root);
    let resolved = themes
        .into_iter()
        .find(|t| t.id == theme_id)
        .unwrap_or_else(|| {
            let fallback_id = if fallback_dark {
                "plumo-dark"
            } else {
                "plumo-light"
            };
            builtin_themes()
                .into_iter()
                .find(|t| t.id == fallback_id)
                .unwrap_or_else(|| builtin_themes().into_iter().next().unwrap())
        });

    let mode = match resolved.appearance {
        Appearance::Light => ThemeMode::Light,
        Appearance::Dark => ThemeMode::Dark,
    };
    Theme::change(mode, window, cx);

    let bg = rgba_to_hsla(resolved.background);
    let sidebar = rgba_to_hsla(resolved.sidebar);
    let fg = rgba_to_hsla(resolved.foreground);
    let muted = rgba_to_hsla(resolved.muted);
    let accent = rgba_to_hsla(resolved.accent);
    let border = rgba_to_hsla(resolved.border);

    Theme::update(cx, |theme| {
        theme.background = bg;
        theme.sidebar = sidebar;
        theme.foreground = fg;
        theme.muted_foreground = muted;
        theme.border = border;
        theme.info = accent;
        theme.list_active = accent.opacity(0.14);
        theme.list_hover = fg.opacity(0.06);
        theme.font_size = px(font_size);
        if let Some(f) = font {
            theme.font_family = f;
        }
    });

    resolved
}

/// Evaluate all enabled plugins for the active note context.
pub(crate) fn evaluate_plugins(
    vault_root: &Path,
    trusted_hashes: &BTreeMap<String, String>,
    ctx: &NoteContext,
) -> Vec<PluginOutput> {
    if trusted_hashes.is_empty() {
        return Vec::new();
    }
    let installed = scan_plugins(vault_root, trusted_hashes);
    run_enabled_plugins(&installed, ctx, &BuiltinScriptEngine)
}

/// Render a cross-platform declarative [`UiNode`] into a native GPUI element.
pub(crate) fn render_ui_node(node: &UiNode, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (fg, muted, border, accent, success, warning, danger, surface) = (
        theme.foreground,
        theme.muted_foreground,
        theme.border,
        theme.info,
        theme.success,
        theme.warning,
        theme.danger,
        theme.secondary,
    );

    match node {
        UiNode::Text { text, style } => {
            let mut el = div().text_xs().child(text.clone());
            match style.as_deref() {
                Some("muted") => el = el.text_color(muted),
                Some("accent") => el = el.text_color(accent).font_weight(FontWeight::MEDIUM),
                Some("bold") => el = el.text_color(fg).font_weight(FontWeight::SEMIBOLD),
                _ => el = el.text_color(fg),
            }
            el.into_any_element()
        }
        UiNode::Markdown { content } => div()
            .text_xs()
            .text_color(fg)
            .child(content.clone())
            .into_any_element(),
        UiNode::Row { gap, children } => {
            let mut row = h_flex().items_center().gap(px(gap.unwrap_or(6.0)));
            for child in children {
                row = row.child(render_ui_node(child, cx));
            }
            row.into_any_element()
        }
        UiNode::Column { gap, children } => {
            let mut col = v_flex().gap(px(gap.unwrap_or(4.0)));
            for child in children {
                col = col.child(render_ui_node(child, cx));
            }
            col.into_any_element()
        }
        UiNode::Badge { text, tone } => {
            let (bg_c, fg_c) = match tone.as_deref() {
                Some("success") => (success.opacity(0.16), success),
                Some("info") => (accent.opacity(0.16), accent),
                Some("warning") => (warning.opacity(0.16), warning),
                Some("danger") => (danger.opacity(0.16), danger),
                _ => (surface, muted),
            };
            div()
                .px_1p5()
                .py(px(1.))
                .rounded_sm()
                .bg(bg_c)
                .text_xs()
                .text_color(fg_c)
                .child(text.clone())
                .into_any_element()
        }
        UiNode::Divider => div().h(px(1.)).w_full().bg(border).into_any_element(),
        UiNode::Progress { value, label } => {
            let clamped = value.clamp(0.0, 1.0);
            let bar_w = 64.0f32;
            let fill_w = (bar_w * clamped).round();
            h_flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .w(px(bar_w))
                        .h(px(6.))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(border)
                        .child(
                            div()
                                .h_full()
                                .w(px(fill_w))
                                .rounded_full()
                                .bg(if clamped >= 1.0 { success } else { accent }),
                        ),
                )
                .when_some(label.clone(), |r, lbl| {
                    r.child(div().text_xs().text_color(muted).child(lbl))
                })
                .into_any_element()
        }
        UiNode::Button { label, .. } => div()
            .px_2()
            .py(px(2.))
            .rounded_sm()
            .border_1()
            .border_color(border)
            .text_xs()
            .text_color(fg)
            .child(label.clone())
            .into_any_element(),
        UiNode::List { items } => {
            let mut col = v_flex().gap_1();
            for item in items {
                col = col.child(render_ui_node(item, cx));
            }
            col.into_any_element()
        }
    }
}
