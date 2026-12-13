//! Word count that counts each CJK character as one word, like most Chinese editors.

use std::borrow::Cow;

use crate::outline::{fence_open, front_matter_len, is_fence_close, matching};

pub fn count_words(src: &str) -> usize {
    let mut count = 0;
    let mut fence = None;
    for line in src[front_matter_len(src)..].lines() {
        if let Some((ch, len)) = fence {
            if is_fence_close(line, ch, len) {
                fence = None;
            } else {
                count += count_line(line);
            }
            continue;
        }
        if let Some(open) = fence_open(line) {
            fence = Some(open);
            continue;
        }
        count += count_line(&strip_link_targets(line));
    }
    count
}

/// `[text](target)` → `[text]`, so URLs are not counted.
fn strip_link_targets(line: &str) -> Cow<'_, str> {
    if !line.contains("](") {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(p) = rest.find("](") {
        out.push_str(&rest[..=p]);
        let after = &rest[p + 1..];
        rest = match matching(after, b'(', b')') {
            Some(end) => &after[end + 1..],
            None => after,
        };
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn count_line(line: &str) -> usize {
    let mut n = 0;
    let mut word = false; // current run contains a letter or digit
    for c in line.chars() {
        if is_cjk(c) || is_separator(c) {
            n += usize::from(word) + usize::from(is_cjk(c));
            word = false;
        } else if c.is_alphanumeric() {
            word = true;
        }
    }
    n + usize::from(word)
}

fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || ('\u{3000}'..='\u{303F}').contains(&c)
        || ('\u{2000}'..='\u{206F}').contains(&c)
        || (('\u{FF00}'..='\u{FFEF}').contains(&c) && !c.is_alphanumeric())
}

fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{4E00}'..='\u{9FFF}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{20000}'..='\u{323AF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{3040}'..='\u{309F}'
        | '\u{30A0}'..='\u{30FF}')
}

#[cfg(test)]
mod tests {
    use super::count_words;

    #[test]
    fn counts_mixed_text() {
        assert_eq!(count_words(""), 0);
        assert_eq!(count_words("hello world"), 2);
        assert_eq!(count_words("你好，世界！"), 4);
        assert_eq!(count_words("用 Rust 写一个 app"), 6);
        assert_eq!(count_words("## 标题\n\n- [ ] 任务 one"), 5);
        assert_eq!(count_words("[链接](https://example.com/a?b=1) v1.2.3"), 3);
        assert_eq!(count_words("```rust\nfn main() {}\n```"), 2);
        assert_eq!(count_words("---\ntitle: 很多字\n---\n正文"), 2);
    }
}
