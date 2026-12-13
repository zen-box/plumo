//! Pure-Rust Markdown editing helpers: list continuation on Enter.

/// Action to take when the user presses Enter inside a Markdown list line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListEnterAction {
    /// Insert `\n` followed by this prefix (e.g. `"- "`, `"  - [ ] "`, `"2. "`).
    Continue(String),
    /// The current line only contained an empty list marker; clear `bytes` bytes
    /// before the cursor instead of inserting a newline.
    ClearMarker(usize),
}

/// Inspects the text on the current line up to the cursor and decides whether
/// pressing Enter should continue or terminate a Markdown list item.
///
/// Only triggers when `after_cursor_on_line` is empty or whitespace (or when
/// continuing a non-empty list item mid-line).
pub fn list_enter_action(
    line_before_cursor: &str,
    line_after_cursor: &str,
) -> Option<ListEnterAction> {
    let indent_len = line_before_cursor
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let indent = &line_before_cursor[..indent_len];
    let rest = &line_before_cursor[indent_len..];

    // Task list: `- [ ] `, `- [x] `, `* [ ] `, `+ [ ] `
    for bullet in ["- ", "* ", "+ "] {
        if let Some(after_bullet) = rest.strip_prefix(bullet) {
            for check in ["[ ] ", "[x] ", "[X] "] {
                if let Some(content) = after_bullet.strip_prefix(check) {
                    if content.trim().is_empty() && line_after_cursor.trim().is_empty() {
                        return Some(ListEnterAction::ClearMarker(line_before_cursor.len()));
                    }
                    return Some(ListEnterAction::Continue(format!("{indent}{bullet}[ ] ")));
                }
            }
            if after_bullet.trim().is_empty() && line_after_cursor.trim().is_empty() {
                return Some(ListEnterAction::ClearMarker(line_before_cursor.len()));
            }
            return Some(ListEnterAction::Continue(format!("{indent}{bullet}")));
        }
    }

    // Ordered list: `1. ` or `1) `
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits) {
        let after_num = &rest[digits..];
        let sep = if let Some(content) = after_num.strip_prefix(". ") {
            Some((".", content))
        } else {
            after_num.strip_prefix(") ").map(|content| (")", content))
        };
        if let Some((delim, content)) = sep {
            if content.trim().is_empty() && line_after_cursor.trim().is_empty() {
                return Some(ListEnterAction::ClearMarker(line_before_cursor.len()));
            }
            if let Ok(num) = rest[..digits].parse::<u64>() {
                return Some(ListEnterAction::Continue(format!(
                    "{indent}{}{delim} ",
                    num.saturating_add(1)
                )));
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continues_and_clears_lists() {
        assert_eq!(
            list_enter_action("- 买菜", ""),
            Some(ListEnterAction::Continue("- ".into()))
        );
        assert_eq!(
            list_enter_action("  * 缩进项", ""),
            Some(ListEnterAction::Continue("  * ".into()))
        );
        assert_eq!(
            list_enter_action("- ", ""),
            Some(ListEnterAction::ClearMarker(2))
        );
        assert_eq!(
            list_enter_action("- [x] 完成", ""),
            Some(ListEnterAction::Continue("- [ ] ".into()))
        );
        assert_eq!(
            list_enter_action("  - [ ] ", ""),
            Some(ListEnterAction::ClearMarker(8))
        );
        assert_eq!(
            list_enter_action("1. 第一条", ""),
            Some(ListEnterAction::Continue("2. ".into()))
        );
        assert_eq!(
            list_enter_action("1. ", ""),
            Some(ListEnterAction::ClearMarker(3))
        );
        assert_eq!(list_enter_action("普通文字", ""), None);
    }
}
