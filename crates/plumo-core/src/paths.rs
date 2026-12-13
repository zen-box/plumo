//! Resolving the links and image paths written inside notes.

use std::path::{Component, Path, PathBuf};

/// Resolves a link or image path written in a note against the note's folder.
///
/// Accepts relative and absolute paths, `file://` URLs and percent-encoded
/// names. `.` and `..` are removed without touching the file system.
pub fn local_path(base: &Path, link: &str) -> PathBuf {
    let mut s = link.strip_prefix("file://").unwrap_or(link);
    let b = s.as_bytes();
    // `file:///C:/x` → `C:/x`
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        s = &s[1..];
    }
    let decoded = percent_decode(s);
    let p = Path::new(&decoded);
    normalize(&if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    })
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Removes `.` and `..` without touching the file system.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_note_relative_paths() {
        let base = Path::new("/vault/notes");
        assert_eq!(
            local_path(base, "img/a.png"),
            PathBuf::from("/vault/notes/img/a.png")
        );
        assert_eq!(
            local_path(base, "../b%20c.md"),
            PathBuf::from("/vault/b c.md")
        );
        assert_eq!(
            local_path(base, "./x.md"),
            PathBuf::from("/vault/notes/x.md")
        );
    }

    #[test]
    fn decodes_percent_escapes() {
        assert_eq!(percent_decode("a%41"), "aA");
        assert_eq!(percent_decode("%E4%B8%AD%E6%96%87"), "中文");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }
}
