//! Markdown rendering extensions: frontmatter, callouts, `==highlight==`,
//! LaTeX math (display + inline), and multi-diagram Mermaid support.

use gpui::prelude::*;
use gpui::{App, FontWeight, Hsla, SharedString, Window, div, px};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, Theme, h_flex,
    text::{
        FrontmatterPlugin, MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    },
    v_flex,
};
use markdown::mdast;

use crate::{
    math::{InlineMathPlugin, MathBlockPlugin},
    mermaid::MermaidBlockPlugin,
};

/// A GitHub-style `> [!NAME]` callout.
fn callout(
    ext: MarkdownExtensions,
    name: &'static str,
    title: &'static str,
    icon: Lucide,
    color: fn(&Theme) -> Hsla,
) -> MarkdownExtensions {
    ext.block_surface(name, move |_window: &mut Window, cx: &mut App| {
        let c = color(cx.theme());
        v_flex()
            .gap_1()
            .my_2()
            .px_4()
            .py_3()
            .rounded_md()
            .border_l_4()
            .border_color(c)
            .bg(c.opacity(0.08))
            .child(
                h_flex()
                    .gap_2()
                    .text_color(c)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(Icon::new(icon).small())
                    .child(title),
            )
    })
}

#[derive(Debug, Clone, PartialEq)]
struct HighlightSegments(Vec<(bool, SharedString)>);

struct HighlightPlugin;

fn split_highlights(text: &str) -> Option<Vec<(bool, SharedString)>> {
    if !text.contains("==") {
        return None;
    }
    let mut parts = Vec::new();
    let mut rest = text;
    let mut found = false;
    while let Some(start) = rest.find("==") {
        let after_start = &rest[start + 2..];
        let Some(end) = after_start.find("==") else {
            break;
        };
        if end == 0 {
            break;
        }
        if start > 0 {
            parts.push((false, SharedString::from(rest[..start].to_string())));
        }
        parts.push((true, SharedString::from(after_start[..end].to_string())));
        found = true;
        rest = &after_start[end + 2..];
    }
    if !found {
        return None;
    }
    if !rest.is_empty() {
        parts.push((false, SharedString::from(rest.to_string())));
    }
    Some(parts)
}

impl MarkdownPlugin for HighlightPlugin {
    fn is_block(&self) -> bool {
        false
    }

    fn name(&self) -> &str {
        "plumo-highlight"
    }

    fn parse(&self, node: &mdast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let mdast::Node::Text(t) = node else {
            return None;
        };
        let parts = split_highlights(&t.value)?;
        let plain: String = parts.iter().map(|(_, s)| s.as_ref()).collect();
        Some(
            MarkdownNode::new(self.name(), HighlightSegments(parts))
                .text(plain)
                .markdown(cx.node_source(node).unwrap_or(&t.value)),
        )
    }

    fn render(&self, node: &MarkdownNode, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let segs = node
            .data::<HighlightSegments>()
            .expect("highlight segments");
        let mark_bg = cx.theme().warning.opacity(0.28);
        let fg = cx.theme().foreground;
        h_flex()
            .items_center()
            .flex_wrap()
            .children(segs.0.iter().map(|(is_hl, text)| {
                if *is_hl {
                    div()
                        .px_1()
                        .rounded_sm()
                        .bg(mark_bg)
                        .text_color(fg)
                        .child(text.clone())
                } else {
                    div().child(text.clone())
                }
            }))
    }
}

type RgbaBytes = (u8, u8, u8, u8);

#[derive(Debug, Clone, PartialEq)]
struct StyledRun {
    text: SharedString,
    color: Option<RgbaBytes>,
    bg: Option<RgbaBytes>,
    font_family: Option<SharedString>,
    font_size: Option<f32>,
    bold: bool,
    italic: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct StyledParagraphData(Vec<StyledRun>);

struct StyledSpanPlugin;

fn parse_inline_style(
    style: &str,
) -> (
    Option<RgbaBytes>,
    Option<RgbaBytes>,
    Option<SharedString>,
    Option<f32>,
) {
    let mut color = None;
    let mut bg = None;
    let mut family = None;
    let mut size = None;
    for decl in style.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "color" => color = plumo_core::theme::parse_hex_color(val),
            "background" | "background-color" => bg = plumo_core::theme::parse_hex_color(val),
            "font-family" => {
                let clean = val.trim_matches(|c| c == '\'' || c == '"').trim();
                if !clean.is_empty() {
                    family = Some(SharedString::from(clean.to_string()));
                }
            }
            "font-size" => {
                let num = val.trim_end_matches("px").trim();
                if let Ok(px_val) = num.parse::<f32>() {
                    size = Some(px_val.clamp(10.0, 48.0));
                }
            }
            _ => {}
        }
    }
    (color, bg, family, size)
}

fn parse_styled_paragraph(src: &str) -> Option<Vec<StyledRun>> {
    if !src.contains("<span") || !src.contains("</span>") {
        return None;
    }
    let mut runs = Vec::new();
    let mut rest = src;
    let mut found = false;
    while let Some(open) = rest.find("<span") {
        let after_open = &rest[open..];
        let Some(gt) = after_open.find('>') else {
            break;
        };
        let tag = &after_open[..=gt];
        let body_start = &after_open[gt + 1..];
        let Some(close) = body_start.find("</span>") else {
            break;
        };
        if open > 0 {
            runs.push(StyledRun {
                text: SharedString::from(rest[..open].to_string()),
                color: None,
                bg: None,
                font_family: None,
                font_size: None,
                bold: false,
                italic: false,
            });
        }
        let style_str = tag
            .find("style=\"")
            .and_then(|s| {
                let rem = &tag[s + 7..];
                rem.find('"').map(|e| &rem[..e])
            })
            .or_else(|| {
                tag.find("style='").and_then(|s| {
                    let rem = &tag[s + 7..];
                    rem.find('\'').map(|e| &rem[..e])
                })
            })
            .unwrap_or("");
        let (color, bg, font_family, font_size) = parse_inline_style(style_str);
        let inner = &body_start[..close];
        runs.push(StyledRun {
            text: SharedString::from(inner.to_string()),
            color,
            bg,
            font_family,
            font_size,
            bold: false,
            italic: false,
        });
        found = true;
        rest = &body_start[close + 7..];
    }
    if !found {
        return None;
    }
    if !rest.is_empty() {
        runs.push(StyledRun {
            text: SharedString::from(rest.to_string()),
            color: None,
            bg: None,
            font_family: None,
            font_size: None,
            bold: false,
            italic: false,
        });
    }
    Some(runs)
}

impl MarkdownPlugin for StyledSpanPlugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "plumo-styled-span"
    }

    fn parse(&self, node: &mdast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let mdast::Node::Paragraph(_) = node else {
            return None;
        };
        let src = cx.node_source(node)?;
        let runs = parse_styled_paragraph(src)?;
        let plain: String = runs.iter().map(|r| r.text.as_ref()).collect();
        Some(
            MarkdownNode::new(self.name(), StyledParagraphData(runs))
                .text(plain)
                .markdown(src),
        )
    }

    fn render(&self, node: &MarkdownNode, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let data = node
            .data::<StyledParagraphData>()
            .expect("styled paragraph data");
        let fg = cx.theme().foreground;
        h_flex()
            .flex_wrap()
            .items_baseline()
            .my_1()
            .children(data.0.iter().map(|r| {
                let mut el = div().text_color(fg);
                if let Some(c) = r.color {
                    el = el.text_color(crate::plugins::rgba_to_hsla(c));
                }
                if let Some(b) = r.bg {
                    el = el.px_1().rounded_sm().bg(crate::plugins::rgba_to_hsla(b));
                }
                if let Some(f) = &r.font_family {
                    el = el.font_family(f.clone());
                }
                if let Some(sz) = r.font_size {
                    el = el.text_size(px(sz));
                }
                if r.bold {
                    el = el.font_weight(FontWeight::BOLD);
                }
                if r.italic {
                    el = el.italic();
                }
                el.child(r.text.clone())
            }))
    }
}

pub(crate) fn markdown_extensions() -> MarkdownExtensions {
    let ext = MarkdownExtensions::default()
        .frontmatter()
        .plugin(FrontmatterPlugin::new())
        .plugin(StyledSpanPlugin)
        .plugin(HighlightPlugin)
        .plugin(InlineMathPlugin)
        .plugin(MathBlockPlugin)
        .plugin(MermaidBlockPlugin);
    let ext = callout(ext, "note", "备注", Lucide::Info, |t: &Theme| t.info);
    let ext = callout(ext, "tip", "提示", Lucide::Lightbulb, |t: &Theme| {
        t.success
    });
    let ext = callout(
        ext,
        "important",
        "重要",
        Lucide::MessageSquareWarning,
        |t: &Theme| t.magenta,
    );
    let ext = callout(
        ext,
        "warning",
        "警告",
        Lucide::TriangleAlert,
        |t: &Theme| t.warning,
    );
    callout(
        ext,
        "caution",
        "注意",
        Lucide::OctagonAlert,
        |t: &Theme| t.danger,
    )
}
