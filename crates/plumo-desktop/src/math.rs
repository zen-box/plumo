//! Pure-Rust LaTeX math parser & GPUI box-layout renderer supporting:
//! - Display math (`$$...$$`) and inline math (`$...$`)
//! - Matrices & aligned environments (`pmatrix`, `bmatrix`, `vmatrix`, `Bmatrix`, `matrix`, `cases`, `aligned`)
//! - Stacked fractions (`\frac{a}{b}`)
//! - Raised superscripts (`^`) and lowered subscripts (`_`)
//! - Square roots (`\sqrt{x}`) with overline bar
//! - Rich Greek/operator/relation/arrow symbol table

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, Hsla, SharedString, Window, div, px};
use gpui_kit::component::{
    ActiveTheme, h_flex,
    text::{MarkdownNode, MarkdownParseContext, MarkdownPlugin},
    v_flex,
};
use markdown::mdast;

#[derive(Debug, Clone, PartialEq)]
enum MathExpr {
    Text(String),
    Row(Vec<MathExpr>),
    Frac(Box<MathExpr>, Box<MathExpr>),
    Sqrt(Box<MathExpr>),
    Script {
        base: Box<MathExpr>,
        sup: Option<Box<MathExpr>>,
        sub: Option<Box<MathExpr>>,
    },
    Matrix {
        left: &'static str,
        right: &'static str,
        rows: Vec<Vec<MathExpr>>,
    },
    Styled {
        bold: bool,
        inner: Box<MathExpr>,
    },
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.rest().chars().next() {
            if c.is_whitespace() {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
    }

    fn parse_seq(&mut self, stop_at: &[&str]) -> MathExpr {
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            if self.pos >= self.src.len() {
                break;
            }
            if stop_at.iter().any(|s| self.rest().starts_with(s)) {
                break;
            }
            if let Some(mut atom) = self.parse_atom() {
                // Attach any trailing `^` / `_` scripts to this atom.
                let mut sup = None;
                let mut sub = None;
                loop {
                    self.skip_ws();
                    if self.rest().starts_with('^') {
                        self.pos += 1;
                        sup = self.parse_arg().map(Box::new);
                    } else if self.rest().starts_with('_') {
                        self.pos += 1;
                        sub = self.parse_arg().map(Box::new);
                    } else {
                        break;
                    }
                }
                if sup.is_some() || sub.is_some() {
                    atom = MathExpr::Script {
                        base: Box::new(atom),
                        sup,
                        sub,
                    };
                }
                items.push(atom);
            } else {
                break;
            }
        }
        if items.len() == 1 {
            items.pop().unwrap()
        } else {
            MathExpr::Row(items)
        }
    }

    fn parse_arg(&mut self) -> Option<MathExpr> {
        self.skip_ws();
        if self.rest().starts_with('{') {
            self.pos += 1;
            let inner = self.parse_seq(&["}"]);
            if self.rest().starts_with('}') {
                self.pos += 1;
            }
            Some(inner)
        } else {
            self.parse_atom()
        }
    }

    fn parse_braced_str(&mut self) -> Option<String> {
        self.skip_ws();
        if !self.rest().starts_with('{') {
            return None;
        }
        self.pos += 1;
        let start = self.pos;
        let mut depth = 1usize;
        while let Some(c) = self.rest().chars().next() {
            if c == '{' {
                depth += 1;
            } else if c == '}' {
                depth -= 1;
                if depth == 0 {
                    let s = self.src[start..self.pos].to_string();
                    self.pos += 1;
                    return Some(s);
                }
            }
            self.pos += c.len_utf8();
        }
        Some(self.src[start..self.pos].to_string())
    }

    fn parse_atom(&mut self) -> Option<MathExpr> {
        self.skip_ws();
        let rest = self.rest();
        let ch = rest.chars().next()?;
        if ch == '}' {
            return None;
        }
        if ch == '{' {
            self.pos += 1;
            let inner = self.parse_seq(&["}"]);
            if self.rest().starts_with('}') {
                self.pos += 1;
            }
            return Some(inner);
        }
        if ch == '\\' {
            self.pos += 1;
            if let Some(next) = self.rest().chars().next()
                && !next.is_ascii_alphabetic()
            {
                self.pos += next.len_utf8();
                let s = match next {
                    ',' | ';' | ':' | ' ' => " ".to_string(),
                    '{' | '}' | '|' | '%' => next.to_string(),
                    _ => next.to_string(),
                };
                return Some(MathExpr::Text(s));
            }
            let cmd_start = self.pos;
            while let Some(c) = self.rest().chars().next() {
                if c.is_ascii_alphabetic() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let cmd = &self.src[cmd_start..self.pos];
            return Some(self.handle_command(cmd));
        }

        // Plain token: group digits or single operator/letter for clean spacing.
        self.pos += ch.len_utf8();
        let s = match ch {
            '-' => " − ".to_string(),
            '+' => " + ".to_string(),
            '=' => " = ".to_string(),
            '<' => " < ".to_string(),
            '>' => " > ".to_string(),
            ',' => ", ".to_string(),
            _ => ch.to_string(),
        };
        Some(MathExpr::Text(s))
    }

    fn handle_command(&mut self, cmd: &str) -> MathExpr {
        match cmd {
            "frac" | "dfrac" | "tfrac" => {
                let num = self.parse_arg().unwrap_or(MathExpr::Text(String::new()));
                let den = self.parse_arg().unwrap_or(MathExpr::Text(String::new()));
                MathExpr::Frac(Box::new(num), Box::new(den))
            }
            "sqrt" => {
                // Skip optional `[n]` root degree
                self.skip_ws();
                if self.rest().starts_with('[')
                    && let Some(end) = self.rest().find(']')
                {
                    self.pos += end + 1;
                }
                let inner = self.parse_arg().unwrap_or(MathExpr::Text(String::new()));
                MathExpr::Sqrt(Box::new(inner))
            }
            "text" | "mathrm" | "operatorname" => {
                let txt = self.parse_braced_str().unwrap_or_default();
                MathExpr::Text(txt)
            }
            "mathbf" | "boldsymbol" => {
                let inner = self.parse_arg().unwrap_or(MathExpr::Text(String::new()));
                MathExpr::Styled {
                    bold: true,
                    inner: Box::new(inner),
                }
            }
            "mathbb" => {
                let txt = self.parse_braced_str().unwrap_or_default();
                let mapped: String = txt
                    .chars()
                    .map(|c| match c {
                        'R' => 'ℝ',
                        'N' => 'ℕ',
                        'Z' => 'ℤ',
                        'Q' => 'ℚ',
                        'C' => 'ℂ',
                        'E' => '𝔼',
                        'P' => 'ℙ',
                        other => other,
                    })
                    .collect();
                MathExpr::Text(mapped)
            }
            "begin" => {
                let env = self.parse_braced_str().unwrap_or_default();
                self.parse_environment(&env)
            }
            "left" | "right" => {
                self.skip_ws();
                if let Some(c) = self.rest().chars().next() {
                    if c == '.' {
                        self.pos += 1;
                        return MathExpr::Text(String::new());
                    }
                    if c == '\\' {
                        self.pos += 1;
                        if let Some(d) = self.rest().chars().next() {
                            self.pos += d.len_utf8();
                            return MathExpr::Text(d.to_string());
                        }
                    }
                    self.pos += c.len_utf8();
                    return MathExpr::Text(c.to_string());
                }
                MathExpr::Text(String::new())
            }
            "quad" => MathExpr::Text("   ".into()),
            "qquad" => MathExpr::Text("     ".into()),
            _ => MathExpr::Text(latex_symbol(cmd).to_string()),
        }
    }

    fn parse_environment(&mut self, env: &str) -> MathExpr {
        let end_tag = format!("\\end{{{env}}}");
        let (left, right) = match env {
            "pmatrix" => ("(", ")"),
            "bmatrix" => ("[", "]"),
            "Bmatrix" => ("{", "}"),
            "vmatrix" => ("|", "|"),
            "Vmatrix" => ("‖", "‖"),
            "cases" => ("{", ""),
            _ => ("", ""),
        };

        let mut rows: Vec<Vec<MathExpr>> = Vec::new();
        let mut current_row: Vec<MathExpr> = Vec::new();
        loop {
            let cell = self.parse_seq(&["&", "\\\\", &end_tag]);
            current_row.push(cell);
            self.skip_ws();
            if self.rest().starts_with('&') {
                self.pos += 1;
            } else if self.rest().starts_with("\\\\") {
                self.pos += 2;
                rows.push(std::mem::take(&mut current_row));
            } else if self.rest().starts_with(&end_tag) {
                self.pos += end_tag.len();
                if !current_row.is_empty() {
                    rows.push(current_row);
                }
                break;
            } else {
                if !current_row.is_empty() {
                    rows.push(current_row);
                }
                break;
            }
        }
        MathExpr::Matrix { left, right, rows }
    }
}

fn latex_symbol(cmd: &str) -> &str {
    match cmd {
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" | "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" | "vartheta" => "θ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" => "π",
        "rho" => "ρ",
        "sigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" | "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "iint" => "∬",
        "oint" => "∮",
        "infty" => "∞",
        "partial" => "∂",
        "nabla" => "∇",
        "pm" => " ± ",
        "mp" => " ∓ ",
        "times" => " × ",
        "cdot" => " · ",
        "div" => " ÷ ",
        "leq" | "le" => " ≤ ",
        "geq" | "ge" => " ≥ ",
        "neq" | "ne" => " ≠ ",
        "approx" => " ≈ ",
        "equiv" => " ≡ ",
        "sim" => " ∼ ",
        "propto" => " ∝ ",
        "to" | "rightarrow" => " → ",
        "leftarrow" => " ← ",
        "leftrightarrow" => " ↔ ",
        "Rightarrow" | "implies" => " ⇒ ",
        "Leftarrow" => " ⇐ ",
        "Leftrightarrow" | "iff" => " ⇔ ",
        "mapsto" => " ↦ ",
        "forall" => "∀",
        "exists" => "∃",
        "in" => " ∈ ",
        "notin" => " ∉ ",
        "subset" => " ⊂ ",
        "subseteq" => " ⊆ ",
        "cup" => " ∪ ",
        "cap" => " ∩ ",
        "emptyset" | "varnothing" => "∅",
        "dots" | "ldots" => "…",
        "cdots" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "log" => "log",
        "ln" => "ln",
        "exp" => "exp",
        "lim" => "lim",
        "max" => "max",
        "min" => "min",
        "det" => "det",
        "deg" => "°",
        other => other,
    }
}

fn parse_math(src: &str) -> MathExpr {
    let mut p = Parser::new(src);
    p.parse_seq(&[])
}

fn render_expr(expr: &MathExpr, size: f32, fg: Hsla) -> AnyElement {
    match expr {
        MathExpr::Text(t) => div()
            .text_size(px(size))
            .text_color(fg)
            .child(t.clone())
            .into_any_element(),
        MathExpr::Row(items) => h_flex()
            .items_center()
            .children(items.iter().map(|it| render_expr(it, size, fg)))
            .into_any_element(),
        MathExpr::Styled { bold, inner } => {
            let el = render_expr(inner, size, fg);
            if *bold {
                div()
                    .font_weight(FontWeight::BOLD)
                    .child(el)
                    .into_any_element()
            } else {
                el
            }
        }
        MathExpr::Frac(num, den) => {
            let sub_sz = (size * 0.84).max(11.0);
            v_flex()
                .mx_1()
                .items_center()
                .justify_center()
                .child(div().px_1().child(render_expr(num, sub_sz, fg)))
                .child(div().w_full().h(px(1.2)).my(px(1.)).bg(fg.opacity(0.85)))
                .child(div().px_1().child(render_expr(den, sub_sz, fg)))
                .into_any_element()
        }
        MathExpr::Sqrt(inner) => h_flex()
            .items_center()
            .mx_0p5()
            .child(div().text_size(px(size * 1.1)).text_color(fg).child("√"))
            .child(
                div()
                    .border_t_1()
                    .border_color(fg.opacity(0.85))
                    .px_1()
                    .child(render_expr(inner, size, fg)),
            )
            .into_any_element(),
        MathExpr::Script { base, sup, sub } => {
            let script_sz = (size * 0.68).max(10.0);
            let is_big_op = matches!(
                base.as_ref(),
                MathExpr::Text(s) if matches!(s.as_str(), "∑" | "∏" | "∫" | "lim")
            );
            if is_big_op {
                v_flex()
                    .mx_1()
                    .items_center()
                    .justify_center()
                    .when_some(sup.as_ref(), |col, s| {
                        col.child(render_expr(s, script_sz, fg))
                    })
                    .child(render_expr(base, size * 1.35, fg))
                    .when_some(sub.as_ref(), |col, s| {
                        col.child(render_expr(s, script_sz, fg))
                    })
                    .into_any_element()
            } else {
                h_flex()
                    .items_center()
                    .child(render_expr(base, size, fg))
                    .child(
                        v_flex()
                            .justify_between()
                            .pl(px(1.))
                            .when_some(sup.as_ref(), |col, s| {
                                col.child(div().mb(px(2.)).child(render_expr(s, script_sz, fg)))
                            })
                            .when_some(sub.as_ref(), |col, s| {
                                col.child(div().mt(px(2.)).child(render_expr(s, script_sz, fg)))
                            }),
                    )
                    .into_any_element()
            }
        }
        MathExpr::Matrix { left, right, rows } => {
            let row_count = rows.len().max(1);
            let bracket_h = px((row_count as f32) * (size * 1.65));
            let grid = v_flex().gap_1().px_2().children(rows.iter().map(|row| {
                h_flex()
                    .gap_4()
                    .items_center()
                    .justify_center()
                    .children(row.iter().map(|cell| {
                        div()
                            .min_w(px(22.))
                            .flex()
                            .justify_center()
                            .child(render_expr(cell, size * 0.94, fg))
                    }))
            }));

            let make_bracket = |sym: &'static str| -> Option<AnyElement> {
                if sym.is_empty() {
                    return None;
                }
                let el = match sym {
                    "[" => div()
                        .w(px(6.))
                        .h(bracket_h)
                        .border_l_2()
                        .border_t_2()
                        .border_b_2()
                        .border_color(fg.opacity(0.85))
                        .into_any_element(),
                    "]" => div()
                        .w(px(6.))
                        .h(bracket_h)
                        .border_r_2()
                        .border_t_2()
                        .border_b_2()
                        .border_color(fg.opacity(0.85))
                        .into_any_element(),
                    "(" => div()
                        .w(px(8.))
                        .h(bracket_h)
                        .border_l_2()
                        .rounded_l_full()
                        .border_color(fg.opacity(0.85))
                        .into_any_element(),
                    ")" => div()
                        .w(px(8.))
                        .h(bracket_h)
                        .border_r_2()
                        .rounded_r_full()
                        .border_color(fg.opacity(0.85))
                        .into_any_element(),
                    "|" => div()
                        .w(px(2.))
                        .h(bracket_h)
                        .bg(fg.opacity(0.85))
                        .into_any_element(),
                    "{" => div()
                        .text_size(px((size * 1.45).max(22.)))
                        .text_color(fg.opacity(0.85))
                        .child("{")
                        .into_any_element(),
                    "}" => div()
                        .text_size(px((size * 1.45).max(22.)))
                        .text_color(fg.opacity(0.85))
                        .child("}")
                        .into_any_element(),
                    other => div()
                        .text_size(px(size * 1.2))
                        .text_color(fg)
                        .child(other)
                        .into_any_element(),
                };
                Some(el)
            };

            h_flex()
                .items_center()
                .mx_1()
                .children(make_bracket(left))
                .child(grid)
                .children(make_bracket(right))
                .into_any_element()
        }
    }
}

// ---------------------------------------------------------------------------
// Plugins

#[derive(Debug, Clone, PartialEq)]
struct ParsedMath(MathExpr, SharedString);

pub(crate) struct MathBlockPlugin;

impl MarkdownPlugin for MathBlockPlugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "plumo-math"
    }

    fn parse(&self, node: &mdast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let mdast::Node::Math(math) = node else {
            return None;
        };
        let expr = parse_math(&math.value);
        Some(
            MarkdownNode::new(
                self.name(),
                ParsedMath(expr, SharedString::from(math.value.clone())),
            )
            .text(math.value.clone())
            .markdown(cx.node_source(node).unwrap_or(&math.value)),
        )
    }

    fn render(&self, node: &MarkdownNode, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let parsed = node.data::<ParsedMath>().expect("math data");
        let theme = cx.theme();
        v_flex()
            .my_2()
            .px_5()
            .py_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary.opacity(0.45))
            .items_center()
            .justify_center()
            .overflow_x_hidden()
            .child(render_expr(&parsed.0, 17.0, theme.foreground))
    }
}

pub(crate) struct InlineMathPlugin;

impl MarkdownPlugin for InlineMathPlugin {
    fn is_block(&self) -> bool {
        false
    }

    fn name(&self) -> &str {
        "plumo-inline-math"
    }

    fn parse(&self, node: &mdast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let mdast::Node::InlineMath(math) = node else {
            return None;
        };
        let expr = parse_math(&math.value);
        Some(
            MarkdownNode::new(
                self.name(),
                ParsedMath(expr, SharedString::from(math.value.clone())),
            )
            .text(math.value.clone())
            .markdown(cx.node_source(node).unwrap_or(&math.value)),
        )
    }

    fn render(&self, node: &MarkdownNode, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let parsed = node.data::<ParsedMath>().expect("inline math data");
        let theme = cx.theme();
        div()
            .px_1()
            .rounded_sm()
            .bg(theme.secondary.opacity(0.4))
            .child(render_expr(&parsed.0, 14.5, theme.foreground))
    }
}
