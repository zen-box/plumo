//! Pure-Rust native GPUI Mermaid renderer supporting:
//! - Flowcharts / Graphs (`TD`, `TB`, `LR`, `RL`, shapes, edge labels, `subgraph`)
//! - Sequence Diagrams (`participant`, `->>`, `-->>`, `Note`)
//! - State Diagrams (`stateDiagram`, `stateDiagram-v2`, `[*]`, transitions)
//! - Pie Charts (`pie title ...`, proportional stacked bar + legend)
//! - Gantt Charts (`gantt`, `section`, task bars)

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, Hsla, SharedString, Window, div, px, relative};
use gpui_kit::component::{
    ActiveTheme, h_flex,
    text::{MarkdownNode, MarkdownParseContext, MarkdownPlugin},
    v_flex,
};
use markdown::mdast;

#[derive(Debug, Clone, PartialEq)]
enum NodeShape {
    Rect,
    Rounded,
    Diamond,
    Circle,
}

#[derive(Debug, Clone, PartialEq)]
struct FlowNode {
    label: SharedString,
    shape: NodeShape,
}

#[derive(Debug, Clone, PartialEq)]
struct FlowEdge {
    nodes: Vec<(FlowNode, Option<SharedString>)>, // (node, outgoing edge label)
    group: Option<SharedString>,
}

#[derive(Debug, Clone, PartialEq)]
struct SeqMsg {
    from: SharedString,
    to: SharedString,
    label: SharedString,
    dashed: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct StateEdge {
    from: SharedString,
    to: SharedString,
    label: Option<SharedString>,
}

#[derive(Debug, Clone, PartialEq)]
struct PieSlice {
    label: SharedString,
    value: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct GanttTask {
    section: SharedString,
    label: SharedString,
    meta: SharedString,
}

#[derive(Debug, Clone, PartialEq)]
enum MermaidDiagram {
    Flowchart {
        vertical: bool,
        chains: Vec<FlowEdge>,
    },
    Sequence {
        participants: Vec<SharedString>,
        messages: Vec<SeqMsg>,
    },
    State {
        edges: Vec<StateEdge>,
    },
    Pie {
        title: Option<SharedString>,
        slices: Vec<PieSlice>,
    },
    Gantt {
        title: Option<SharedString>,
        tasks: Vec<GanttTask>,
    },
    Raw(SharedString),
}

fn parse_flow_node(token: &str) -> FlowNode {
    let t = token.trim();
    if let Some(i) = t.find("((")
        && let Some(j) = t.rfind("))")
        && j > i + 1
    {
        return FlowNode {
            label: t[i + 2..j].trim().trim_matches('"').to_string().into(),
            shape: NodeShape::Circle,
        };
    }
    if let Some(i) = t.find('{')
        && let Some(j) = t.rfind('}')
        && j > i
    {
        return FlowNode {
            label: t[i + 1..j].trim().trim_matches('"').to_string().into(),
            shape: NodeShape::Diamond,
        };
    }
    if let Some(i) = t.find('(')
        && let Some(j) = t.rfind(')')
        && j > i
    {
        return FlowNode {
            label: t[i + 1..j].trim().trim_matches('"').to_string().into(),
            shape: NodeShape::Rounded,
        };
    }
    if let Some(i) = t.find('[')
        && let Some(j) = t.rfind(']')
        && j > i
    {
        return FlowNode {
            label: t[i + 1..j].trim().trim_matches('"').to_string().into(),
            shape: NodeShape::Rect,
        };
    }
    FlowNode {
        label: t.trim_matches('"').to_string().into(),
        shape: NodeShape::Rect,
    }
}

fn parse_mermaid(code: &str) -> MermaidDiagram {
    let lines: Vec<&str> = code
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("%%"))
        .collect();
    let first = lines.first().copied().unwrap_or("");

    // 1. Sequence diagram
    if first.starts_with("sequenceDiagram") {
        let mut participants: Vec<SharedString> = Vec::new();
        let mut aliases: Vec<(String, SharedString)> = Vec::new();
        let mut messages = Vec::new();

        let resolve = |id: &str, aliases: &[(String, SharedString)]| -> SharedString {
            aliases
                .iter()
                .find(|(k, _)| k == id)
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| SharedString::from(id.to_string()))
        };

        for &line in &lines[1..] {
            if let Some(rest) = line
                .strip_prefix("participant ")
                .or_else(|| line.strip_prefix("actor "))
            {
                if let Some((id, name)) = rest.split_once(" as ") {
                    let display = SharedString::from(name.trim().to_string());
                    aliases.push((id.trim().to_string(), display.clone()));
                    if !participants.contains(&display) {
                        participants.push(display);
                    }
                } else {
                    let display = SharedString::from(rest.trim().to_string());
                    if !participants.contains(&display) {
                        participants.push(display);
                    }
                }
                continue;
            }
            for (arrow, dashed) in [("-->>", true), ("-->", true), ("->>", false), ("->", false)] {
                if let Some((lhs, rhs)) = line.split_once(arrow) {
                    let (target, label) = rhs
                        .split_once(':')
                        .map(|(t, l)| (t.trim(), l.trim()))
                        .unwrap_or((rhs.trim(), ""));
                    let from = resolve(lhs.trim(), &aliases);
                    let to = resolve(target, &aliases);
                    if !participants.contains(&from) {
                        participants.push(from.clone());
                    }
                    if !participants.contains(&to) {
                        participants.push(to.clone());
                    }
                    messages.push(SeqMsg {
                        from,
                        to,
                        label: SharedString::from(label.to_string()),
                        dashed,
                    });
                    break;
                }
            }
        }
        if !messages.is_empty() {
            return MermaidDiagram::Sequence {
                participants,
                messages,
            };
        }
    }

    // 2. State diagram
    if first.starts_with("stateDiagram") {
        let mut edges = Vec::new();
        for &line in &lines[1..] {
            if let Some((lhs, rhs)) = line.split_once("-->") {
                let (to, label) = rhs
                    .split_once(':')
                    .map(|(t, l)| (t.trim(), Some(SharedString::from(l.trim().to_string()))))
                    .unwrap_or((rhs.trim(), None));
                edges.push(StateEdge {
                    from: SharedString::from(lhs.trim().to_string()),
                    to: SharedString::from(to.to_string()),
                    label,
                });
            }
        }
        if !edges.is_empty() {
            return MermaidDiagram::State { edges };
        }
    }

    // 3. Pie chart
    if first.starts_with("pie") {
        let mut title = first
            .strip_prefix("pie")
            .and_then(|r| r.trim().strip_prefix("title "))
            .map(|t| SharedString::from(t.trim().to_string()));
        let mut slices = Vec::new();
        for &line in &lines[1..] {
            if let Some(t) = line.strip_prefix("title ") {
                title = Some(SharedString::from(t.trim().to_string()));
            } else if let Some((k, v)) = line.split_once(':')
                && let Ok(val) = v.trim().parse::<f64>()
                && val > 0.0
            {
                slices.push(PieSlice {
                    label: SharedString::from(k.trim().trim_matches('"').to_string()),
                    value: val,
                });
            }
        }
        if !slices.is_empty() {
            return MermaidDiagram::Pie { title, slices };
        }
    }

    // 4. Gantt chart
    if first.starts_with("gantt") {
        let mut title = None;
        let mut section = SharedString::from("默认");
        let mut tasks = Vec::new();
        for &line in &lines[1..] {
            if let Some(t) = line.strip_prefix("title ") {
                title = Some(SharedString::from(t.trim().to_string()));
            } else if let Some(s) = line.strip_prefix("section ") {
                section = SharedString::from(s.trim().to_string());
            } else if line.starts_with("dateFormat") || line.starts_with("axisFormat") {
                continue;
            } else if let Some((name, meta)) = line.split_once(':') {
                tasks.push(GanttTask {
                    section: section.clone(),
                    label: SharedString::from(name.trim().to_string()),
                    meta: SharedString::from(meta.trim().to_string()),
                });
            }
        }
        if !tasks.is_empty() {
            return MermaidDiagram::Gantt { title, tasks };
        }
    }

    // 5. Flowchart / Graph
    if first.starts_with("flowchart") || first.starts_with("graph") {
        let vertical = first.contains("TD") || first.contains("TB") || first.contains("BT");
        let mut group: Option<SharedString> = None;
        let mut chains = Vec::new();
        for &line in &lines[1..] {
            if let Some(sub) = line.strip_prefix("subgraph ") {
                group = Some(SharedString::from(sub.trim().trim_matches('"').to_string()));
                continue;
            }
            if line == "end" {
                group = None;
                continue;
            }
            if line.contains("-->") || line.contains("---") {
                let delim = if line.contains("-->") { "-->" } else { "---" };
                let parts: Vec<&str> = line.split(delim).collect();
                let mut nodes: Vec<(FlowNode, Option<SharedString>)> = Vec::new();
                for (i, raw) in parts.iter().enumerate() {
                    let s = raw.trim();
                    let (edge_label, node_str) = if let Some(rest) = s.strip_prefix('|')
                        && let Some((lbl, after)) = rest.split_once('|')
                    {
                        (
                            Some(SharedString::from(lbl.trim().to_string())),
                            after.trim(),
                        )
                    } else {
                        (None, s)
                    };
                    if i > 0
                        && let Some(prev) = nodes.last_mut()
                    {
                        prev.1 = edge_label;
                    }
                    let node = parse_flow_node(node_str);
                    if !node.label.is_empty() {
                        nodes.push((node, None));
                    }
                }
                if nodes.len() >= 2 {
                    chains.push(FlowEdge {
                        nodes,
                        group: group.clone(),
                    });
                }
            }
        }
        if !chains.is_empty() {
            return MermaidDiagram::Flowchart { vertical, chains };
        }
    }

    MermaidDiagram::Raw(SharedString::from(code.to_string()))
}

fn render_flow_node(
    node: &FlowNode,
    card_bg: Hsla,
    accent: Hsla,
    warn: Hsla,
    fg: Hsla,
) -> AnyElement {
    let base = div()
        .px_3()
        .py_1p5()
        .bg(card_bg)
        .border_1()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(node.label.clone());
    match node.shape {
        NodeShape::Rect => base
            .rounded_md()
            .border_color(accent.opacity(0.65))
            .into_any_element(),
        NodeShape::Rounded => base
            .rounded_full()
            .border_color(accent.opacity(0.75))
            .into_any_element(),
        NodeShape::Diamond => base
            .rounded_sm()
            .border_color(warn.opacity(0.85))
            .bg(warn.opacity(0.10))
            .into_any_element(),
        NodeShape::Circle => base
            .rounded_full()
            .px_4()
            .border_2()
            .border_color(accent)
            .into_any_element(),
    }
}

pub(crate) struct MermaidBlockPlugin;

impl MarkdownPlugin for MermaidBlockPlugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "plumo-mermaid"
    }

    fn parse(&self, node: &mdast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let mdast::Node::Code(code) = node else {
            return None;
        };
        if !code
            .lang
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case("mermaid"))
        {
            return None;
        }
        let parsed = parse_mermaid(&code.value);
        Some(
            MarkdownNode::new(self.name(), parsed)
                .text(code.value.clone())
                .markdown(cx.node_source(node).unwrap_or(&code.value)),
        )
    }

    fn render(&self, node: &MarkdownNode, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let diagram = node.data::<MermaidDiagram>().expect("mermaid data");
        let theme = cx.theme();
        let (border, bg, card_bg, accent, success, warn, magenta, fg, muted) = (
            theme.border,
            theme.secondary.opacity(0.35),
            theme.background,
            theme.info,
            theme.success,
            theme.warning,
            theme.magenta,
            theme.foreground,
            theme.muted_foreground,
        );
        let palette = [accent, success, warn, magenta, theme.danger];

        let kind_badge = match diagram {
            MermaidDiagram::Flowchart { .. } => "Mermaid · Flowchart",
            MermaidDiagram::Sequence { .. } => "Mermaid · Sequence",
            MermaidDiagram::State { .. } => "Mermaid · State",
            MermaidDiagram::Pie { .. } => "Mermaid · Pie",
            MermaidDiagram::Gantt { .. } => "Mermaid · Gantt",
            MermaidDiagram::Raw(_) => "Mermaid",
        };

        let body: AnyElement =
            match diagram {
                MermaidDiagram::Flowchart { vertical, chains } => v_flex()
                    .gap_3()
                    .children(chains.iter().map(|chain| {
                        let items: Vec<AnyElement> = chain
                            .nodes
                            .iter()
                            .enumerate()
                            .flat_map(|(idx, (node, out_lbl))| {
                                let mut els = Vec::new();
                                els.push(render_flow_node(node, card_bg, accent, warn, fg));
                                if idx + 1 < chain.nodes.len() {
                                    let arrow = if *vertical { "↓" } else { "→" };
                                    els.push(
                                        h_flex()
                                            .gap_1()
                                            .items_center()
                                            .when_some(out_lbl.clone(), |r, lbl| {
                                                r.child(
                                                    div()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded_sm()
                                                        .bg(card_bg)
                                                        .text_xs()
                                                        .text_color(muted)
                                                        .child(lbl),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(muted)
                                                    .child(arrow),
                                            )
                                            .into_any_element(),
                                    );
                                }
                                els
                            })
                            .collect();

                        let flow_box: AnyElement = if *vertical {
                            v_flex()
                                .gap_1p5()
                                .items_center()
                                .children(items)
                                .into_any_element()
                        } else {
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .children(items)
                                .into_any_element()
                        };

                        if let Some(grp) = &chain.group {
                            v_flex()
                                .p_3()
                                .gap_2()
                                .rounded_md()
                                .border_1()
                                .border_color(border)
                                .bg(card_bg.opacity(0.5))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(muted)
                                        .child(grp.clone()),
                                )
                                .child(flow_box)
                                .into_any_element()
                        } else {
                            flow_box
                        }
                    }))
                    .into_any_element(),

                MermaidDiagram::Sequence {
                    participants,
                    messages,
                } => v_flex()
                    .gap_3()
                    .child(h_flex().gap_3().flex_wrap().children(
                        participants.iter().enumerate().map(|(i, p)| {
                            let c = palette[i % palette.len()];
                            div()
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .bg(c.opacity(0.14))
                                .border_1()
                                .border_color(c.opacity(0.6))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child(p.clone())
                        }),
                    ))
                    .child(v_flex().gap_1p5().children(messages.iter().map(|m| {
                        h_flex()
                            .gap_2()
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .bg(card_bg)
                            .border_1()
                            .border_color(border)
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(accent)
                                    .child(m.from.clone()),
                            )
                            .child(div().text_xs().text_color(muted).child(if m.dashed {
                                "⇢"
                            } else {
                                "→"
                            }))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(success)
                                    .child(m.to.clone()),
                            )
                            .when(!m.label.is_empty(), |r| {
                                r.child(div().text_xs().text_color(muted).child("："))
                                    .child(div().text_xs().text_color(fg).child(m.label.clone()))
                            })
                    })))
                    .into_any_element(),

                MermaidDiagram::State { edges } => v_flex()
                    .gap_2()
                    .children(edges.iter().map(|e| {
                        let render_state = |name: &SharedString| -> AnyElement {
                            if name.as_ref() == "[*]" {
                                div().size_3().rounded_full().bg(fg).into_any_element()
                            } else {
                                div()
                                    .px_3()
                                    .py_1()
                                    .rounded_full()
                                    .bg(card_bg)
                                    .border_1()
                                    .border_color(accent.opacity(0.65))
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(fg)
                                    .child(name.clone())
                                    .into_any_element()
                            }
                        };
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(render_state(&e.from))
                            .child(div().text_xs().text_color(muted).child("→"))
                            .when_some(e.label.clone(), |r, lbl| {
                                r.child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(card_bg)
                                        .text_xs()
                                        .text_color(muted)
                                        .child(lbl),
                                )
                                .child(div().text_xs().text_color(muted).child("→"))
                            })
                            .child(render_state(&e.to))
                    }))
                    .into_any_element(),

                MermaidDiagram::Pie { title, slices } => {
                    let total: f64 = slices.iter().map(|s| s.value).sum::<f64>().max(1e-9);
                    v_flex()
                        .gap_2p5()
                        .when_some(title.clone(), |b, t| {
                            b.child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(fg)
                                    .child(t),
                            )
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .h_5()
                                .rounded_full()
                                .overflow_hidden()
                                .children(slices.iter().enumerate().map(|(i, s)| {
                                    let frac = (s.value / total) as f32;
                                    div()
                                        .h_full()
                                        .w(relative(frac))
                                        .bg(palette[i % palette.len()])
                                })),
                        )
                        .child(h_flex().gap_4().flex_wrap().children(
                            slices.iter().enumerate().map(|(i, s)| {
                                let pct = (s.value / total) * 100.0;
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .size_2p5()
                                            .rounded_full()
                                            .bg(palette[i % palette.len()]),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(fg)
                                            .child(format!("{} ({:.1}%)", s.label, pct)),
                                    )
                            }),
                        ))
                        .into_any_element()
                }

                MermaidDiagram::Gantt { title, tasks } => v_flex()
                    .gap_2()
                    .when_some(title.clone(), |b, t| {
                        b.child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child(t),
                        )
                    })
                    .children(tasks.iter().enumerate().map(|(i, task)| {
                        let c = palette[i % palette.len()];
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .w(px(72.))
                                    .text_xs()
                                    .text_color(muted)
                                    .truncate()
                                    .child(task.section.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(c.opacity(0.18))
                                    .border_l_4()
                                    .border_color(c)
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(fg)
                                                    .child(task.label.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(task.meta.clone()),
                                            ),
                                    ),
                            )
                    }))
                    .into_any_element(),

                MermaidDiagram::Raw(raw) => div()
                    .p_2()
                    .rounded_md()
                    .bg(card_bg)
                    .text_xs()
                    .text_color(muted)
                    .child(raw.clone())
                    .into_any_element(),
            };

        v_flex()
            .my_2()
            .p_4()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(bg)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(kind_badge),
            )
            .child(body)
    }
}
