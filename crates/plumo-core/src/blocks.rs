//! Splits a Markdown document into editable logical blocks with exact UTF-8
//! byte ranges, powering block-level Live Preview (WYSIWYG).

use std::ops::Range;

use crate::outline::{fence_open, front_matter_len, is_fence_close};

/// One logical top-level Markdown block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdBlock {
    /// Exact byte range in the source document (excluding trailing blank-line separator).
    pub range: Range<usize>,
    /// Raw Markdown source of this block.
    pub source: String,
}

/// Splits `text` into contiguous logical Markdown blocks while keeping fenced
/// code blocks, `$$...$$` math blocks, YAML frontmatter, tables, blockquotes,
/// and lists intact as single blocks.
pub fn split_blocks(text: &str) -> Vec<MdBlock> {
    if text.is_empty() {
        return vec![MdBlock {
            range: 0..0,
            source: String::new(),
        }];
    }

    let mut blocks = Vec::new();
    let fm_len = front_matter_len(text);
    if fm_len > 0 {
        let trimmed_end = text[..fm_len].trim_end_matches(['\r', '\n']).len();
        if trimmed_end > 0 {
            blocks.push(MdBlock {
                range: 0..trimmed_end,
                source: text[..trimmed_end].to_string(),
            });
        }
    }

    let mut offset = fm_len;
    let mut block_start: Option<usize> = None;
    let mut block_end: usize = offset;
    let mut fence: Option<(u8, usize)> = None;
    let mut in_math = false;

    for raw_line in text[fm_len..].split_inclusive('\n') {
        let line_start = offset;
        offset += raw_line.len();
        let line_no_nl = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = line_no_nl.trim();

        // Inside fenced code block
        if let Some((ch, len)) = fence {
            block_end = line_start + line_no_nl.len();
            if is_fence_close(line_no_nl, ch, len) {
                fence = None;
                if let Some(s) = block_start.take() {
                    blocks.push(MdBlock {
                        range: s..block_end,
                        source: text[s..block_end].to_string(),
                    });
                }
            }
            continue;
        }

        // Inside $$ math block
        if in_math {
            block_end = line_start + line_no_nl.len();
            if trimmed == "$$" {
                in_math = false;
                if let Some(s) = block_start.take() {
                    blocks.push(MdBlock {
                        range: s..block_end,
                        source: text[s..block_end].to_string(),
                    });
                }
            }
            continue;
        }

        // Blank line closes the current block
        if trimmed.is_empty() {
            if let Some(s) = block_start.take() {
                blocks.push(MdBlock {
                    range: s..block_end,
                    source: text[s..block_end].to_string(),
                });
            }
            continue;
        }

        // Opening a fenced code block
        if let Some(open) = fence_open(line_no_nl) {
            if let Some(s) = block_start.take() {
                blocks.push(MdBlock {
                    range: s..block_end,
                    source: text[s..block_end].to_string(),
                });
            }
            fence = Some(open);
            block_start = Some(line_start);
            block_end = line_start + line_no_nl.len();
            continue;
        }

        // Opening a $$ display math block
        if trimmed == "$$" {
            if let Some(s) = block_start.take() {
                blocks.push(MdBlock {
                    range: s..block_end,
                    source: text[s..block_end].to_string(),
                });
            }
            in_math = true;
            block_start = Some(line_start);
            block_end = line_start + line_no_nl.len();
            continue;
        }

        // Single-line ATX heading is its own block
        if trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with([' ', '\t']) {
            if let Some(s) = block_start.take() {
                blocks.push(MdBlock {
                    range: s..block_end,
                    source: text[s..block_end].to_string(),
                });
            }
            let end = line_start + line_no_nl.len();
            blocks.push(MdBlock {
                range: line_start..end,
                source: text[line_start..end].to_string(),
            });
            continue;
        }

        if block_start.is_none() {
            block_start = Some(line_start);
        }
        block_end = line_start + line_no_nl.len();
    }

    if let Some(s) = block_start {
        blocks.push(MdBlock {
            range: s..block_end,
            source: text[s..block_end].to_string(),
        });
    }

    if blocks.is_empty() {
        blocks.push(MdBlock {
            range: 0..0,
            source: String::new(),
        });
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_headings_fences_math_and_paragraphs() {
        let doc = "# 标题\n\n第一段\n第二行\n\n```rust\nfn a() {}\n\nfn b() {}\n```\n\n$$\n\\begin{pmatrix}\n1 & 2 \\\\\n3 & 4\n\\end{pmatrix}\n$$\n\n尾段";
        let blocks = split_blocks(doc);
        assert_eq!(blocks.len(), 5);
        assert_eq!(blocks[0].source, "# 标题");
        assert_eq!(blocks[1].source, "第一段\n第二行");
        assert!(blocks[2].source.starts_with("```rust"));
        assert!(blocks[2].source.contains("fn b()"));
        assert!(blocks[3].source.starts_with("$$"));
        assert!(blocks[3].source.ends_with("$$"));
        assert_eq!(blocks[4].source, "尾段");
    }
}
