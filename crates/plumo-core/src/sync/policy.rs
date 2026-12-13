//! Vault-local preferences. Never publish the policy as part of a sync.
use super::{check_rel, local_path, path_blocked, read_plain, split_name, write_atomic};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    sync::RwLock,
};

const POLICY_PATH: &str = ".plumo/sync/attachment-policy.json";
static DEFAULT_POLICY: RwLock<Option<AttachmentPolicy>> = RwLock::new(None);

/// The fallback for vaults without their own policy. Not persisted by the core.
pub fn set_default_attachment_policy(policy: AttachmentPolicy) {
    *DEFAULT_POLICY.write().unwrap_or_else(|e| e.into_inner()) = Some(policy);
}

/// Attachment type and size defaults plus vault-relative note and file overrides.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AttachmentPolicy {
    pub videos: bool,
    pub images: bool,
    pub audio: bool,
    pub documents: bool,
    pub archives: bool,
    pub other: bool,
    /// Inclusive per-file limit in bytes; zero means unlimited.
    pub max_bytes: u64,
    /// `all`: include linked files, `text`: note only, `local`: neither.
    pub notes: BTreeMap<String, String>,
    /// Attachments kept only on this device, even when linked by an `all` note.
    pub local_files: BTreeSet<String>,
}

impl Default for AttachmentPolicy {
    fn default() -> Self {
        Self {
            videos: true,
            images: true,
            audio: true,
            documents: true,
            archives: true,
            other: true,
            max_bytes: 0,
            notes: BTreeMap::new(),
            local_files: BTreeSet::new(),
        }
    }
}

impl AttachmentPolicy {
    fn validate(&self) -> Result<(), String> {
        for (path, mode) in &self.notes {
            if !check_rel(path)
                || !is_note(path)
                || !matches!(mode.as_str(), "all" | "text" | "local")
            {
                return Err(format!("无效的笔记附件同步策略：{path}（{mode}）"));
            }
        }
        for path in &self.local_files {
            let internal = path
                .split('/')
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case(".plumo"));
            if !check_rel(path) || is_note(path) || internal {
                return Err(format!("无效的仅本地附件路径：{path}"));
            }
        }
        Ok(())
    }

    pub fn save(&self, root: &Path) -> Result<(), String> {
        self.validate()?;
        if let Some(reason) = path_blocked(root, POLICY_PATH) {
            return Err(reason);
        }
        let path = local_path(root, POLICY_PATH);
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        fs::create_dir_all(root.join(super::SCRATCH_DIR))
            .and_then(|_| write_atomic(&path, &bytes))
            .map_err(|e| format!("保存附件同步策略失败：{e}"))
    }

    pub fn load(root: &Path) -> Result<Self, String> {
        if let Some(reason) = path_blocked(root, POLICY_PATH) {
            return Err(reason);
        }
        let policy: Self = match fs::read(local_path(root, POLICY_PATH)) {
            Ok(raw) => {
                serde_json::from_slice(&raw).map_err(|e| format!("解析附件同步策略失败：{e}"))?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => DEFAULT_POLICY
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .unwrap_or_default(),
            Err(e) => return Err(format!("读取附件同步策略失败：{e}")),
        };
        policy.validate()?;
        Ok(policy)
    }

    fn type_enabled(&self, rel: &str) -> bool {
        let ext = split_name(rel)
            .1
            .rsplit_once('.')
            .map_or("", |(_, ext)| ext);
        match ext.to_ascii_lowercase().as_str() {
            "mp4" | "m4v" | "mkv" | "mov" | "webm" | "avi" | "wmv" | "flv" | "mpg" | "mpeg"
            | "3gp" | "ogv" | "ts" | "m2ts" | "vob" | "rm" | "rmvb" => self.videos,
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "avif" | "svg" | "ico" | "heic"
            | "heif" | "tif" | "tiff" | "apng" | "jxl" | "psd" => self.images,
            "mp3" | "m4a" | "aac" | "flac" | "wav" | "ogg" | "oga" | "opus" | "wma" | "aif"
            | "aiff" | "mid" | "midi" | "amr" => self.audio,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp"
            | "rtf" | "txt" | "csv" | "epub" | "mobi" | "pages" | "numbers" | "key" => {
                self.documents
            }
            "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "lz" | "lzma"
            | "cab" | "iso" => self.archives,
            _ => self.other,
        }
    }
}

pub(super) fn is_note(rel: &str) -> bool {
    crate::vault::is_markdown(Path::new(rel))
}

// Among note rules, any explicit inclusion wins, then any inheriting note.
#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
enum Rule {
    Exclude,
    Inherit,
    Include,
}

pub(super) struct Selection {
    policy: AttachmentPolicy,
    linked: BTreeMap<String, Rule>,
    has_includes: bool,
}

impl Selection {
    pub fn load(root: &Path) -> Result<Self, String> {
        let policy = AttachmentPolicy::load(root)?;
        let has_includes = policy.notes.values().any(|mode| mode == "all");
        Ok(Self {
            policy,
            linked: BTreeMap::new(),
            has_includes,
        })
    }

    pub fn has_note_overrides(&self) -> bool {
        !self.policy.notes.is_empty()
    }

    // Called after note downloads, so a newly downloaded note can exclude
    // its attachments in the same run. Read only paths found by the scanner.
    pub fn index<'a>(
        &mut self,
        root: &Path,
        notes: impl Iterator<Item = &'a String>,
        key: Option<&[u8; 32]>,
    ) -> Result<(), String> {
        self.linked.clear();
        if !self.has_note_overrides() {
            return Ok(());
        }
        for note in notes.filter(|s| is_note(s)) {
            let mode = match self.policy.notes.get(note).map(String::as_str) {
                Some("all") => Rule::Include,
                Some(_) => Rule::Exclude,
                None => Rule::Inherit,
            };
            if let Some(reason) = path_blocked(root, note) {
                return Err(reason);
            }
            let Some(data) = read_plain(&local_path(root, note), key)? else {
                continue;
            };
            let text = String::from_utf8_lossy(&data);
            for path in references(&text).filter_map(|link| resolve(note, link)) {
                self.linked
                    .entry(path)
                    .and_modify(|r| *r = (*r).max(mode))
                    .or_insert(mode);
            }
        }
        Ok(())
    }

    // Keep excluded paths in the inventory but avoid hashing large disabled media.
    pub fn needs_hash(&self, rel: &str, size: u64) -> bool {
        // An `all` note may override type and size after indexing, but not local_files.
        if self.has_includes && !is_note(rel) {
            return !self.policy.local_files.contains(rel);
        }
        self.allows(rel, size)
    }

    pub fn allows(&self, rel: &str, size: u64) -> bool {
        if rel.starts_with(".plumo/") {
            return true;
        }
        if is_note(rel) {
            return !self
                .policy
                .notes
                .get(rel)
                .is_some_and(|mode| mode == "local");
        }
        if self.policy.local_files.contains(rel) {
            return false;
        }
        match self.linked.get(rel) {
            Some(Rule::Include) => true,
            Some(Rule::Exclude) => false,
            _ => {
                (self.policy.max_bytes == 0 || size <= self.policy.max_bytes)
                    && self.policy.type_enabled(rel)
            }
        }
    }
}

fn references(text: &str) -> impl Iterator<Item = &str> {
    let markdown = text.split("](").skip(1).filter_map(|tail| {
        let tail = tail.trim_start();
        if let Some(rest) = tail.strip_prefix('<') {
            return rest.split_once('>').map(|(url, _)| url);
        }
        let mut depth = 0;
        for (i, c) in tail.char_indices() {
            match c {
                '(' => depth += 1,
                ')' if depth == 0 => return Some(tail[..i].split(" \"").next()?.trim()),
                ')' => depth -= 1,
                '\r' | '\n' => break,
                _ => {}
            }
        }
        None
    });
    let wiki = text.split("[[").skip(1).filter_map(|tail| {
        tail.split_once("]] ".trim_end())?
            .0
            .split('|')
            .next()
            .map(str::trim)
    });
    markdown.chain(wiki)
}

fn resolve(note: &str, url: &str) -> Option<String> {
    let raw = url.split(['?', '#']).next()?;
    if raw.is_empty() || raw.starts_with("//") || raw.contains(':') {
        return None;
    }
    let mut bytes = raw.bytes();
    let mut decoded = Vec::with_capacity(raw.len());
    while let Some(b) = bytes.next() {
        decoded.push(if b == b'%' {
            let hi = (bytes.next()? as char).to_digit(16)?;
            let lo = (bytes.next()? as char).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else {
            b
        });
    }
    let path = String::from_utf8(decoded).ok()?.replace('\\', "/");
    let mut parts: Vec<_> = if path.starts_with('/') {
        Vec::new()
    } else {
        split_name(note)
            .0
            .split('/')
            .filter(|s| !s.is_empty())
            .collect()
    };
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    let rel = parts.join("/");
    check_rel(&rel).then_some(rel)
}
