//! The notes folder: scanning, note metadata, reading and safe writing.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::outline::{self, fence_open, front_matter_len, is_fence_close, strip_inline};

/// One Markdown file in the vault.
#[derive(Debug, Clone)]
pub struct Note {
    pub path: PathBuf,
    /// Path relative to the vault root, `/`-separated.
    pub rel: String,
    /// First H1, else the file name.
    pub title: String,
    pub excerpt: String,
    pub modified: SystemTime,
    /// Lower-cased title, path and text, for filtering.
    haystack: String,
}

impl Note {
    pub fn new(root: &Path, path: PathBuf, text: &str, modified: SystemTime) -> Self {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path.as_path())
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let title = outline::headings(text)
            .into_iter()
            .find(|h| h.level == 1)
            .map(|h| h.text)
            .unwrap_or_else(|| file_stem(&path));
        let excerpt = excerpt(text, 80);
        let haystack = format!("{title}\n{rel}\n{text}").to_lowercase();
        Self {
            path,
            rel,
            title,
            excerpt,
            modified,
            haystack,
        }
    }

    pub fn load(root: &Path, path: PathBuf) -> io::Result<Self> {
        Self::load_with_key(root, path, None)
    }

    pub fn load_with_key(
        root: &Path,
        path: PathBuf,
        local_key: Option<&[u8; 32]>,
    ) -> io::Result<Self> {
        let raw = fs::read(&path)?;
        let modified = fs::metadata(&path)?.modified()?;
        let text = if crate::local_vault::is_encrypted_bytes(&raw) {
            match local_key
                .and_then(|k| crate::local_vault::decrypt_local_bytes(k, &raw).ok())
                .and_then(|b| String::from_utf8(b).ok())
            {
                Some(t) => t,
                None => "🔒 已加密笔记".to_string(),
            }
        } else {
            String::from_utf8(raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
        };
        Ok(Self::new(root, path, &text, modified))
    }

    /// True when every lower-cased term occurs in the note.
    pub fn matches(&self, terms: &[String]) -> bool {
        terms.iter().all(|t| self.haystack.contains(t.as_str()))
    }
}

/// A folder of Markdown notes.
pub struct Vault {
    pub root: PathBuf,
    /// Most recently modified first.
    pub notes: Vec<Note>,
    /// Non-hidden relative subdirectories (`/`-separated), sorted.
    pub folders: Vec<String>,
}

impl Vault {
    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = std::path::absolute(root.as_ref())?;
        fs::create_dir_all(&root)?;
        let mut vault = Self {
            root,
            notes: Vec::new(),
            folders: Vec::new(),
        };
        vault.rescan();
        Ok(vault)
    }

    pub fn name(&self) -> String {
        self.root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root.display().to_string())
    }

    pub fn rescan(&mut self) {
        self.rescan_with_key(None);
    }

    pub fn rescan_with_key(&mut self, local_key: Option<&[u8; 32]>) {
        let mut paths = Vec::new();
        let mut folders = Vec::new();
        collect_entries(&self.root, &self.root, &mut paths, &mut folders);
        folders.sort();
        self.folders = folders;
        self.notes = paths
            .into_iter()
            .filter_map(|p| Note::load_with_key(&self.root, p, local_key).ok())
            .collect();
        self.sort();
    }

    fn sort(&mut self) {
        self.notes
            .sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.rel.cmp(&b.rel)));
    }

    /// Indices of notes containing every whitespace-separated term of `query`.
    pub fn filter(&self, query: &str) -> Vec<usize> {
        let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        (0..self.notes.len())
            .filter(|&i| self.notes[i].matches(&terms))
            .collect()
    }

    pub fn index_of(&self, path: &Path) -> Option<usize> {
        self.notes.iter().position(|n| n.path.as_path() == path)
    }

    /// Refreshes a note's metadata after its text changed on disk.
    pub fn update(&mut self, path: &Path, text: &str) {
        let modified = fs::metadata(path)
            .and_then(|m| m.modified())
            .unwrap_or_else(|_| SystemTime::now());
        let note = Note::new(&self.root, path.to_path_buf(), text, modified);
        match self.index_of(path) {
            Some(i) => self.notes[i] = note,
            None => self.notes.push(note),
        }
        self.sort();
    }

    /// Creates an empty `未命名.md` (or `未命名 N.md`) in the vault root.
    pub fn create_note(&mut self) -> io::Result<PathBuf> {
        let root = self.root.clone();
        self.create_note_in(&root)
    }

    /// Creates an empty `未命名.md` (or `未命名 N.md`) inside `dir`.
    pub fn create_note_in(&mut self, dir: &Path) -> io::Result<PathBuf> {
        fs::create_dir_all(dir)?;
        for n in 1..10_000 {
            let name = if n == 1 {
                "未命名.md".to_string()
            } else {
                format!("未命名 {n}.md")
            };
            let path = dir.join(name);
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => {
                    self.update(&path, "");
                    return Ok(path);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("no free file name"))
    }

    /// Creates a subdirectory `name` inside `parent`.
    pub fn create_folder(&mut self, parent: &Path, name: &str) -> io::Result<PathBuf> {
        let name = validate_entry_name(name)?;
        let path = parent.join(name);
        if path.exists() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "文件夹已存在"));
        }
        fs::create_dir_all(&path)?;
        self.rescan();
        Ok(path)
    }

    /// Renames a Markdown note within its directory. Appends `.md` if omitted.
    pub fn rename_note(&mut self, old: &Path, new_name: &str) -> io::Result<PathBuf> {
        let clean = validate_entry_name(new_name)?;
        let file_name = if clean.to_ascii_lowercase().ends_with(".md")
            || clean.to_ascii_lowercase().ends_with(".markdown")
        {
            clean.to_string()
        } else {
            format!("{clean}.md")
        };
        let parent = old.parent().unwrap_or(&self.root);
        let new_path = parent.join(&file_name);
        if new_path == old {
            return Ok(new_path);
        }
        if new_path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "同名笔记已存在",
            ));
        }
        fs::rename(old, &new_path)?;
        self.rescan();
        Ok(new_path)
    }
}

fn validate_entry_name(raw: &str) -> io::Result<&str> {
    let name = raw.trim();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "名称不能为空且不能包含非法字符",
        ));
    }
    Ok(name)
}

fn collect_entries(
    root: &Path,
    dir: &Path,
    notes_out: &mut Vec<PathBuf>,
    folders_out: &mut Vec<String>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "node_modules" || name == "assets" {
            continue;
        }
        // `DirEntry::file_type` does not follow symlinks, so links are skipped.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            if let Ok(rel) = path.strip_prefix(root) {
                let rel_str = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                if !rel_str.is_empty() {
                    folders_out.push(rel_str);
                }
            }
            collect_entries(root, &path, notes_out, folders_out);
        } else if kind.is_file() && is_markdown(&path) {
            notes_out.push(path);
        }
    }
}

pub fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"))
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Reads a note as UTF-8, dropping a byte-order mark.
pub fn read_note(path: &Path) -> io::Result<String> {
    let text = fs::read_to_string(path)?;
    Ok(match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_string(),
        None => text,
    })
}

/// Writes through a temporary file, so a crash never leaves a half-written note.
pub fn write_note(path: &Path, text: &str) -> io::Result<()> {
    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".plumo-tmp");
    let tmp = path.with_file_name(tmp_name);
    fs::write(&tmp, text)?;
    if fs::rename(&tmp, path).is_err() {
        // E.g. another program holds the file open without delete sharing.
        let _ = fs::remove_file(&tmp);
        fs::write(path, text)?;
    }
    Ok(())
}

/// One-line plain-text preview: front matter, headings, code and markup removed.
pub fn excerpt(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut fence = None;
    for line in text[front_matter_len(text)..].lines() {
        if let Some((ch, len)) = fence {
            if is_fence_close(line, ch, len) {
                fence = None;
            }
            continue;
        }
        if let Some(open) = fence_open(line) {
            fence = Some(open);
            continue;
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || is_rule(line) || is_table_rule(line) {
            continue;
        }
        let plain = strip_inline(strip_block_markers(line)).replace('|', " ");
        for word in plain.split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
        if out.chars().count() > max_chars {
            break;
        }
    }
    match out.char_indices().nth(max_chars) {
        Some((i, _)) => format!("{}…", out[..i].trim_end()),
        None => out,
    }
}

fn is_rule(line: &str) -> bool {
    let marks: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).collect();
    marks.len() >= 3 && matches!(marks[0], '-' | '*' | '_') && marks.iter().all(|&c| c == marks[0])
}

fn is_table_rule(line: &str) -> bool {
    line.contains('-')
        && line.contains('|')
        && line
            .chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

/// Drops quote, list, task and callout markers from the start of a line.
fn strip_block_markers(mut line: &str) -> &str {
    loop {
        let before = line;
        line = line.trim_start();
        if let Some(rest) = line.strip_prefix('>') {
            line = rest;
            continue;
        }
        for marker in ["- ", "* ", "+ "] {
            if let Some(rest) = line.strip_prefix(marker) {
                line = rest;
            }
        }
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        if (1..=9).contains(&digits) {
            let after = &line[digits..];
            if let Some(rest) = after
                .strip_prefix(". ")
                .or_else(|| after.strip_prefix(") "))
            {
                line = rest;
            }
        }
        for marker in ["[ ] ", "[x] ", "[X] "] {
            if let Some(rest) = line.strip_prefix(marker) {
                line = rest;
            }
        }
        if line.starts_with("[!")
            && let Some(end) = line.find(']')
        {
            line = &line[end + 1..];
        }
        if line == before {
            return line;
        }
    }
}

/// "刚刚", "5 分钟前", "3 天前" …
pub fn relative_time(t: SystemTime) -> String {
    let secs = SystemTime::now()
        .duration_since(t)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    relative_secs(secs)
}

pub fn relative_secs(s: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    const MONTH: u64 = 30 * DAY;
    const YEAR: u64 = 365 * DAY;
    match s {
        0..MINUTE => "刚刚".to_string(),
        MINUTE..HOUR => format!("{} 分钟前", s / MINUTE),
        HOUR..DAY => format!("{} 小时前", s / HOUR),
        DAY..MONTH => format!("{} 天前", s / DAY),
        MONTH..YEAR => format!("{} 个月前", s / MONTH),
        _ => format!("{} 年前", s / YEAR),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("plumo-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn relative_times() {
        assert_eq!(relative_secs(0), "刚刚");
        assert_eq!(relative_secs(59), "刚刚");
        assert_eq!(relative_secs(60), "1 分钟前");
        assert_eq!(relative_secs(3599), "59 分钟前");
        assert_eq!(relative_secs(3600), "1 小时前");
        assert_eq!(relative_secs(86_400 * 2), "2 天前");
        assert_eq!(relative_secs(86_400 * 60), "2 个月前");
        assert_eq!(relative_secs(86_400 * 800), "2 年前");
    }

    #[test]
    fn excerpt_skips_markup() {
        let text = "---\ntags: [a]\n---\n# 标题\n\n> 引用 **粗体** 和 [链接](http://x)\n\n```rust\nlet x = 1;\n```\n- [ ] 任务\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        assert_eq!(excerpt(text, 80), "引用 粗体 和 链接 任务 a b 1 2");
        assert_eq!(excerpt("一二三四五六", 4), "一二三四…");
    }

    #[test]
    fn title_and_rel() {
        let root = Path::new("/vault");
        let a = Note::new(
            root,
            root.join("x/笔记.md"),
            "前言\n\n# 真标题\n",
            SystemTime::now(),
        );
        assert_eq!(a.title, "真标题");
        assert_eq!(a.rel, "x/笔记.md");
        let b = Note::new(root, root.join("x/笔记.md"), "没有标题", SystemTime::now());
        assert_eq!(b.title, "笔记");
    }

    #[test]
    fn create_filter_and_rescan() {
        let dir = temp_dir("create");
        let mut vault = Vault::open(&dir).unwrap();
        assert!(vault.notes.is_empty());
        let a = vault.create_note().unwrap();
        let b = vault.create_note().unwrap();
        assert_eq!(a.file_name().unwrap(), "未命名.md");
        assert_eq!(b.file_name().unwrap(), "未命名 2.md");

        let text = "# 苹果\n红色的 Fruit";
        write_note(&a, text).unwrap();
        vault.update(&a, text);
        assert_eq!(vault.filter("苹果").len(), 1);
        assert_eq!(vault.filter("红色 fruit").len(), 1);
        assert_eq!(vault.filter("香蕉").len(), 0);
        assert_eq!(vault.filter("  ").len(), 2);

        vault.rescan();
        assert_eq!(vault.notes.len(), 2);
        assert_eq!(read_note(&a).unwrap(), text);

        // Folder creation, nested note, and rename
        let sub = vault.create_folder(&dir, "日记").unwrap();
        assert!(vault.folders.contains(&"日记".to_string()));
        let nested = vault.create_note_in(&sub).unwrap();
        let renamed = vault.rename_note(&nested, "2026-12-13").unwrap();
        assert_eq!(renamed.file_name().unwrap(), "2026-12-13.md");
        assert!(vault.rename_note(&renamed, "../bad").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
