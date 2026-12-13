//! Outline helpers: ATX headings, front matter and plain text from inline Markdown.

use std::ops::Range;

/// An ATX heading (`# …`) outside code fences and front matter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub level: u8,
    /// Plain text, inline markup removed.
    pub text: String,
    /// 0-based line number.
    pub line: usize,
    /// Byte range of the heading line, without its line ending.
    pub range: Range<usize>,
}

/// Lines of `src` as (line number, byte range without the line ending).
pub fn lines(src: &str) -> impl Iterator<Item = (usize, Range<usize>)> + '_ {
    let mut start = 0;
    let mut line = 0;
    std::iter::from_fn(move || {
        if start >= src.len() {
            return None;
        }
        let (end, next) = match src[start..].find('\n') {
            Some(i) => (start + i, start + i + 1),
            None => (src.len(), src.len()),
        };
        let content_end = if end > start && src.as_bytes()[end - 1] == b'\r' {
            end - 1
        } else {
            end
        };
        let item = (line, start..content_end);
        start = next;
        line += 1;
        Some(item)
    })
}

/// Byte length of a leading front-matter block (`---` … `---`/`...`), including the
/// closing line's line ending. 0 when there is none.
pub fn front_matter_len(src: &str) -> usize {
    let mut it = lines(src);
    let Some((_, first)) = it.next() else {
        return 0;
    };
    if src[first].trim_end() != "---" {
        return 0;
    }
    for (_, r) in it {
        let line = src[r.clone()].trim_end();
        if line == "---" || line == "..." {
            let rest = &src[r.end..];
            let eol = if rest.starts_with("\r\n") {
                2
            } else if rest.starts_with('\n') {
                1
            } else {
                0
            };
            return r.end + eol;
        }
    }
    0
}

/// Headings in document order.
pub fn headings(src: &str) -> Vec<Heading> {
    let skip = front_matter_len(src);
    let mut out = Vec::new();
    let mut fence = None;
    for (line, range) in lines(src) {
        if range.start < skip {
            continue;
        }
        let text = &src[range.clone()];
        if let Some((ch, len)) = fence {
            if is_fence_close(text, ch, len) {
                fence = None;
            }
            continue;
        }
        if let Some(open) = fence_open(text) {
            fence = Some(open);
            continue;
        }
        if let Some((level, raw)) = atx_heading(text) {
            let plain = strip_inline(raw);
            let plain = plain.trim();
            if !plain.is_empty() {
                out.push(Heading {
                    level,
                    text: plain.to_string(),
                    line,
                    range,
                });
            }
        }
    }
    out
}

/// The line without its indentation, if indented by at most 3 spaces.
fn indent_ok(line: &str) -> Option<&str> {
    let n = line.bytes().take_while(|&b| b == b' ').count();
    (n <= 3).then(|| &line[n..])
}

/// An opening code fence: (marker byte, run length).
pub fn fence_open(line: &str) -> Option<(u8, usize)> {
    let rest = indent_ok(line)?;
    let ch = *rest.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = rest.bytes().take_while(|&b| b == ch).count();
    if len < 3 || (ch == b'`' && rest[len..].contains('`')) {
        return None;
    }
    Some((ch, len))
}

/// Whether `line` closes a fence opened with `len` × `ch`.
pub fn is_fence_close(line: &str, ch: u8, len: usize) -> bool {
    indent_ok(line).is_some_and(|rest| {
        let n = rest.bytes().take_while(|&b| b == ch).count();
        n >= len && rest[n..].trim().is_empty()
    })
}

fn atx_heading(line: &str) -> Option<(u8, &str)> {
    let rest = indent_ok(line)?;
    let level = rest.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let after = &rest[level..];
    if !(after.is_empty() || after.starts_with([' ', '\t'])) {
        return None;
    }
    let text = after.trim();
    let open = text.trim_end_matches('#');
    let text = if open.len() == text.len() {
        text
    } else if open.is_empty() {
        ""
    } else if open.ends_with([' ', '\t']) {
        open.trim_end()
    } else {
        text
    };
    Some((level as u8, text))
}

/// Plain text of inline Markdown: emphasis, code, links, images and HTML tags removed.
pub fn strip_inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(c) = s[i..].chars().next() {
        let rest = &s[i..];
        match c {
            '\\' => {
                if let Some(n) = rest[1..].chars().next().filter(char::is_ascii_punctuation) {
                    out.push(n);
                    i += 1 + n.len_utf8();
                    continue;
                }
            }
            '!' if rest[1..].starts_with('[') => {
                if let Some((_, len)) = parse_link(&rest[1..]) {
                    i += 1 + len;
                    continue;
                }
            }
            '[' => {
                if let Some(inner) = rest
                    .strip_prefix("[[")
                    .and_then(|r| r.find("]]").map(|end| &r[..end]))
                {
                    out.push_str(inner.rsplit('|').next().unwrap_or(inner).trim());
                    i += inner.len() + 4;
                    continue;
                }
                if let Some((text, len)) = parse_link(rest) {
                    out.push_str(&strip_inline(text));
                    i += len;
                    continue;
                }
            }
            '<' => {
                if let Some(end) = rest.find('>') {
                    let inner = &rest[1..end];
                    if is_autolink(inner) {
                        out.push_str(inner);
                        i += end + 1;
                        continue;
                    }
                    if is_html_tag(inner) {
                        i += end + 1;
                        continue;
                    }
                }
            }
            '`' => {
                let n = rest.bytes().take_while(|&b| b == b'`').count();
                match closing_backticks(&rest[n..], n) {
                    Some(at) => {
                        let code = &rest[n..n + at];
                        let code = match code.strip_prefix(' ').and_then(|c| c.strip_suffix(' ')) {
                            Some(inner) if !inner.trim().is_empty() => inner,
                            _ => code,
                        };
                        out.push_str(code);
                        i += n + at + n;
                    }
                    None => {
                        out.push_str(&rest[..n]);
                        i += n;
                    }
                }
                continue;
            }
            '*' => {
                i += 1;
                continue;
            }
            '_' => {
                // Keep intraword underscores (snake_case), drop emphasis markers.
                let n = rest.bytes().take_while(|&b| b == b'_').count();
                let before = s[..i]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric);
                let after = rest[n..].chars().next().is_some_and(char::is_alphanumeric);
                if before && after {
                    out.push_str(&rest[..n]);
                }
                i += n;
                continue;
            }
            '~' | '=' => {
                let marker = if c == '~' { "~~" } else { "==" };
                if let Some(body) = rest.strip_prefix(marker)
                    && let Some(end) = body.find(marker)
                {
                    let inner = &body[..end];
                    if !inner.is_empty()
                        && !inner.starts_with(char::is_whitespace)
                        && !inner.ends_with(char::is_whitespace)
                    {
                        out.push_str(&strip_inline(inner));
                        i += end + 4;
                        continue;
                    }
                }
            }
            _ => {}
        }
        out.push(c);
        i += c.len_utf8();
    }
    out
}

fn closing_backticks(body: &str, n: usize) -> Option<usize> {
    let mut from = 0;
    while let Some(p) = body[from..].find('`') {
        let at = from + p;
        let run = body[at..].bytes().take_while(|&b| b == b'`').count();
        if run == n {
            return Some(at);
        }
        from = at + run;
    }
    None
}

fn is_autolink(inner: &str) -> bool {
    !inner.contains(char::is_whitespace) && (inner.contains("://") || inner.starts_with("mailto:"))
}

fn is_html_tag(inner: &str) -> bool {
    inner.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!')
}

/// Index of the byte closing the bracket at `s[0]`, honoring nesting and escapes.
pub fn matching(s: &str, open: u8, close: u8) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' => {
                i += 2;
                continue;
            }
            x if x == open => depth += 1,
            x if x == close => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// `[text](dest)` or `[text][ref]` at the start of `s` → (text, byte length).
fn parse_link(s: &str) -> Option<(&str, usize)> {
    let close = matching(s, b'[', b']')?;
    let after = &s[close + 1..];
    let end = match after.as_bytes().first()? {
        b'(' => matching(after, b'(', b')')?,
        b'[' => matching(after, b'[', b']')?,
        _ => return None,
    };
    Some((&s[1..close], close + 1 + end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_atx_headings() {
        let src = "# 标题\n\n```md\n# 不是标题\n```\n    # 缩进代码\n###不是\n\n## 二级 ##\n#\n####### 七级\n#### **粗** 体\n";
        let h = headings(src);
        let got: Vec<_> = h
            .iter()
            .map(|h| (h.level, h.text.as_str(), h.line))
            .collect();
        assert_eq!(got, [(1, "标题", 0), (2, "二级", 8), (4, "粗 体", 11)]);
        assert_eq!(&src[h[0].range.clone()], "# 标题");
    }

    #[test]
    fn skips_front_matter_and_longer_fences() {
        let src = "---\ntitle: x\n# 不算\n---\n# 一\n````\n```\n# 二\n```\n````\n# 三\r\n";
        let h = headings(src);
        let got: Vec<_> = h.iter().map(|h| h.text.as_str()).collect();
        assert_eq!(got, ["一", "三"]);
        assert_eq!(front_matter_len(src), "---\ntitle: x\n# 不算\n---\n".len());
        assert_eq!(&src[h[1].range.clone()], "# 三");
    }

    #[test]
    fn unterminated_front_matter_is_text() {
        assert_eq!(front_matter_len("---\n# a\n"), 0);
        assert_eq!(headings("---\n# a\n").len(), 1);
    }

    #[test]
    fn strips_inline_markup() {
        assert_eq!(
            strip_inline("**粗** _斜_ `code` ~~删~~ ==高亮=="),
            "粗 斜 code 删 高亮"
        );
        assert_eq!(
            strip_inline("[链接](http://a.b/(c)) ![图](x.png) [[页面|别名]] [[页面]]"),
            "链接  别名 页面"
        );
        assert_eq!(
            strip_inline("snake_case \\*星号\\* <b>粗</b> <https://x.y>"),
            "snake_case *星号* 粗 https://x.y"
        );
        assert_eq!(strip_inline("a == b < c"), "a == b < c");
    }
}
