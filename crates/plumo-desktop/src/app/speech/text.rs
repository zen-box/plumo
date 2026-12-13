use markdown::{ParseOptions, mdast::Node, to_mdast};
fn render(node: &Node, out: &mut String) {
    match node {
        Node::Text(t) => {
            for word in t.value.split_whitespace() {
                if !word.contains("://") && !word.starts_with("www.") {
                    out.push_str(word);
                    out.push(' ');
                }
            }
        }
        Node::Code(_)
        | Node::InlineCode(_)
        | Node::Html(_)
        | Node::Image(_)
        | Node::Definition(_) => {}
        _ => {
            if let Some(children) = node.children() {
                for child in children {
                    render(child, out);
                }
                if matches!(node, Node::Paragraph(_) | Node::Heading(_)) {
                    out.push('\n');
                }
            }
        }
    }
}
pub(super) fn plain_text(text: &str) -> Result<String, String> {
    if text.len() > 1024 * 1024 {
        return Err("请选取较短的朗读内容".into());
    }
    let root = to_mdast(text, &ParseOptions::gfm()).map_err(|_| "解析 Markdown 失败")?;
    let mut out = String::new();
    render(&root, &mut out);
    if out.trim().is_empty() {
        return Err("没有可朗读的文字".into());
    }
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skips_code_and_urls() {
        let out = plain_text(
            "# 标题\n\n[正文](https://example.org) `ignored` https://example.org\n\n```\nskip\n```",
        )
        .unwrap();
        assert!(out.contains("标题") && out.contains("正文"));
        assert!(!out.contains("ignored") && !out.contains("skip") && !out.contains("https"));
    }
}
