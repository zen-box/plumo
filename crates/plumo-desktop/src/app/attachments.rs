//! Attachment imports are staged outside the sync tree. Only the final publish and
//! editor change happen on the UI thread, after revalidating the destination.
use super::*;
use crate::commands::*;
use plumo_core::sync::AttachmentPolicy;
use std::{fs, io};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Image,
    Audio,
    Video,
    File,
}
impl Kind {
    fn accepts(self, path: &Path) -> bool {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match self {
            Self::Image => matches!(
                ext.as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" | "tiff"
            ),
            Self::Audio => matches!(ext.as_str(), "mp3" | "wav" | "m4a" | "ogg" | "flac" | "aac"),
            Self::Video => matches!(ext.as_str(), "mp4" | "mov" | "webm" | "mkv" | "avi"),
            Self::File => true,
        }
    }
}
pub(super) struct Target {
    id: EntityId,
    note: PathBuf,
    prefix: String,
}
impl Target {
    fn matches(&self, id: EntityId, path: &Path, text: &str) -> bool {
        self.id == id && self.note == path && text.starts_with(&self.prefix)
    }
}
pub(super) struct Import {
    target: Target,
    path: PathBuf,
    kind: Kind,
    recording: bool,
}
#[derive(Default)]
pub(super) enum MediaJob {
    #[default]
    Idle,
    Choosing(u128),
    Ready(Import),
    Copying(u128),
    Recording(Target, capture::Capture, bool),
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.:".contains(&b) {
            out.push(b as char)
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
fn snippet(kind: Kind, path: &Path, link: &str) -> String {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .replace(
            ['[', ']', '\n', '\r', '\\', '*', '`', '<', '>', '!', '_'],
            " ",
        );
    let url = encode(link);
    if kind == Kind::File {
        format!("[{name}]({url})")
    } else {
        format!("\n\n![{name}]({url})\n\n")
    }
}
fn safe_dir(root: &Path, path: &Path) -> io::Result<()> {
    if !path.starts_with(root) {
        return Err(io::Error::other("Outside vault"));
    }
    if let Err(e) = fs::create_dir(path)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    if !fs::symlink_metadata(path)?.is_dir()
        || !path.canonicalize()?.starts_with(root.canonicalize()?)
    {
        return Err(io::Error::other("Invalid attachment directory"));
    }
    Ok(())
}
struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn stage(root: &Path, source: &Path) -> io::Result<Stage> {
    let dir = root.join(".plumo");
    safe_dir(root, &dir)?;
    let path = dir.join(format!("import-{:032x}.part", rand::random::<u128>()));
    let mut input = fs::File::open(source)?;
    let info = input.metadata()?;
    if !info.is_file() {
        return Err(io::Error::other("Select a regular file"));
    }
    let mut output = fs::File::create_new(&path)?;
    let staged = Stage(path);
    let result = io::copy(&mut input, &mut output).and_then(|size| {
        if size != info.len() || input.metadata()?.modified()? != info.modified()? {
            return Err(io::Error::other("Source file changed"));
        }
        output.sync_all()
    });
    drop(output);
    result?;
    Ok(staged)
}
fn publish(
    root: &Path,
    note: &Path,
    source: &Path,
    staged: Stage,
    local: bool,
) -> Result<String, String> {
    let parent = note.parent().ok_or("Missing note directory")?;
    let ioerr = |e: io::Error| e.to_string();
    if !fs::symlink_metadata(note).map_err(ioerr)?.is_file()
        || !parent.starts_with(root)
        || !parent
            .canonicalize()
            .map_err(ioerr)?
            .starts_with(root.canonicalize().map_err(ioerr)?)
    {
        return Err("笔记路径无效".into());
    }
    let dir = parent.join("assets");
    safe_dir(root, &dir).map_err(ioerr)?;
    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && s.len() < 24 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or("bin");
    if vault::is_markdown(source) {
        return Err("Markdown 请使用引用原文件，避免绕过笔记加密".into());
    }
    let name = format!("file-{:032x}.{ext}", rand::random::<u128>());
    let dest = dir.join(&name);
    let mut rollback = None;
    if local {
        let rel = dest
            .strip_prefix(root)
            .ok()
            .and_then(|s| s.to_str())
            .ok_or("Invalid destination")?
            .replace('\\', "/");
        let mut policy = AttachmentPolicy::load(root)?;
        if !policy.local_files.insert(rel.clone()) {
            return Err("Attachment ID already reserved".into());
        }
        policy.save(root)?;
        rollback = Some((policy, rel));
    }
    // hard_link is atomic and fails instead of clobbering an existing name.
    if let Err(e) = fs::hard_link(&staged.0, &dest) {
        if let Some((mut policy, rel)) = rollback {
            policy.local_files.remove(&rel);
            policy.save(root)?;
        }
        return Err(ioerr(e));
    }
    Ok(format!("assets/{name}"))
}

macro_rules! chooser {
    ($method:ident,$action:ty,$kind:ident) => {
        pub(super) fn $method(&mut self, _: &$action, w: &mut Window, cx: &mut Context<Self>) {
            self.choose_file(Kind::$kind, w, cx)
        }
    };
}
impl Workspace {
    chooser!(insert_image, InsertImage, Image);
    chooser!(insert_audio, InsertAudio, Audio);
    chooser!(insert_video, InsertVideo, Video);
    chooser!(insert_file, InsertFile, File);
    pub(super) fn media_busy(&self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if matches!(self.media_job, MediaJob::Idle) {
            return false;
        }
        w.push_notification(
            Notification::info(self.locale.t(
                "请先完成录音或附件操作",
                "Finish recording or importing first",
            )),
            cx,
        );
        true
    }
    fn target(&self, w: &mut Window, cx: &mut Context<Self>) -> Option<Target> {
        if self.locked_screen
            || self.view_mode == ViewMode::Preview
            || self.storage_busy(w, cx)
            || self.media_busy(w, cx)
        {
            return None;
        }
        let ix = self.active?;
        let doc = self.docs.get(ix)?;
        let ed = doc.editor.read(cx);
        let end = if self.view_mode == ViewMode::Live {
            let live = self.live_edit.as_ref().filter(|l| l.doc_ix == ix)?;
            live.range.start + live.editor.read(cx).selected_range().end
        } else {
            ed.selected_range().end
        };
        Some(Target {
            id: doc.editor.entity_id(),
            note: doc.path.clone(),
            prefix: ed.value().get(..end)?.to_owned(),
        })
    }
    fn destination(&self, target: &Target, cx: &App) -> Result<usize, String> {
        self.active
            .filter(|&i| {
                !self.locked_screen
                    && self.view_mode != ViewMode::Preview
                    && self.docs.get(i).is_some_and(|d| {
                        target.matches(d.editor.entity_id(), &d.path, &d.editor.read(cx).value())
                    })
            })
            .ok_or_else(|| {
                self.locale
                    .t(
                        "笔记或插入点已变化，请回到原笔记或恢复录音。",
                        "Note or insertion point changed. Return to the note or recover the recording.",
                    )
                    .to_string()
            })
    }
    fn choose_file(&mut self, kind: Kind, w: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target(w, cx) else {
            return;
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.locale.t("选择附件", "Choose attachment").into()),
        });
        let job = rand::random();
        self.media_job = MediaJob::Choosing(job);
        cx.spawn_in(w, async move |this, cx| {
            let result = paths.await;
            this.update_in(cx, |this, w, cx| {
                if !matches!(this.media_job, MediaJob::Choosing(id) if id == job) {
                    return;
                }
                this.media_job = MediaJob::Idle;
                if let Ok(Ok(Some(mut paths))) = result
                    && let Some(path) = paths.pop()
                    && !this.locked_screen
                {
                    if !kind.accepts(&path) || !path.is_file() {
                        w.push_notification(
                            Notification::error(this.locale.t(
                                "文件类型不匹配，可改用文件附件",
                                "Unexpected format. Try Attachment instead.",
                            )),
                            cx,
                        );
                    } else if let Err(e) = this.destination(&target, cx) {
                        w.push_notification(Notification::warning(e), cx);
                    } else {
                        this.media_job = MediaJob::Ready(Import {
                            target,
                            path,
                            kind,
                            recording: false,
                        });
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    pub(super) fn record_audio(&mut self, _: &RecordAudio, w: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target(w, cx) else {
            return;
        };
        match capture::Capture::start(&self.vault.root) {
            Ok(rec) => {
                self.media_job = MediaJob::Recording(target, rec, true);
                cx.notify();
                cx.spawn_in(w, async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(160))
                            .await;
                        if this
                            .update(cx, |this, cx| {
                                if matches!(this.media_job, MediaJob::Recording(..)) {
                                    cx.notify();
                                    true
                                } else {
                                    false
                                }
                            })
                            .ok()
                            != Some(true)
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(e) => {
                w.push_notification(Notification::error(e), cx);
            }
        }
    }
    pub(super) fn recover_audio(
        &mut self,
        _: &RecoverAudio,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.target(w, cx) else {
            return;
        };
        match capture::recover_latest(&self.vault.root) {
            Ok(path) => {
                self.media_job = MediaJob::Ready(Import {
                    target,
                    path,
                    recording: true,
                    kind: Kind::Audio,
                });
                cx.notify()
            }
            Err(e) => {
                w.push_notification(Notification::error(e), cx);
            }
        }
    }
    fn finish_recording(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let MediaJob::Recording(target, rec, local) = std::mem::take(&mut self.media_job) {
            match rec.finish() {
                Ok(path) => {
                    self.media_job = MediaJob::Ready(Import {
                        target,
                        path,
                        recording: true,
                        kind: Kind::Audio,
                    });
                    self.import(local, false, w, cx)
                }
                Err(e) => {
                    w.push_notification(Notification::error(e), cx);
                }
            }
            cx.notify();
        }
    }
    fn import(&mut self, local: bool, external: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen || self.storage_busy(w, cx) {
            return;
        }
        let MediaJob::Ready(item) = &self.media_job else {
            return;
        };
        if let Err(e) = self.destination(&item.target, cx) {
            w.push_notification(Notification::warning(e), cx);
            return;
        }
        let job = rand::random();
        let MediaJob::Ready(item) = std::mem::replace(&mut self.media_job, MediaJob::Copying(job))
        else {
            unreachable!()
        };
        let root = self.vault.root.clone();
        let path = item.path.clone();
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let staged = if external {
                Ok(None)
            } else {
                cx.background_executor()
                    .spawn(async move { stage(&root, &path).map(Some).map_err(|e| e.to_string()) })
                    .await
            };
            this.update_in(cx, |this, w, cx| {
                if !matches!(this.media_job, MediaJob::Copying(id) if id == job) {
                    return;
                }
                let result = (|| -> Result<(), String> {
                    let ix = this.destination(&item.target, cx)?;
                    if this.storage_busy(w, cx) {
                        return Err(this.locale.t("请稍后重试", "Please retry later").into());
                    }
                    let link = match staged? {
                        Some(stage) => publish(
                            &this.vault.root,
                            &item.target.note,
                            &item.path,
                            stage,
                            local,
                        )?,
                        None => {
                            let path = item.path.to_str().ok_or("Invalid path")?.replace('\\', "/");
                            if cfg!(windows) {
                                format!("file:///{path}")
                            } else {
                                format!("file://{path}")
                            }
                        }
                    };
                    if !external {
                        this.invalidate_protection_usage(w, cx);
                    }
                    let insert = snippet(item.kind, &item.path, &link);
                    let offset = item.target.prefix.len();
                    let editor = this.docs[ix].editor.clone();
                    let sel = editor.read(cx).selected_range();
                    this.live_edit = None;
                    if sel.is_empty() && sel.start == offset {
                        editor.update(cx, |ed, cx| ed.insert(insert, w, cx));
                    } else {
                        let mut text = editor.read(cx).value().to_string();
                        text.insert_str(offset, &insert);
                        this.replace_text(ix, &text, w, cx);
                    }
                    if item.recording {
                        if let Err(err) = this.save_doc(ix, cx) {
                            w.push_notification(Notification::error(err), cx);
                            return Ok(());
                        }
                        if let Err(err) = capture::remove_saved(&item.path) {
                            w.push_notification(Notification::warning(err), cx);
                        }
                    }
                    this.sync_pending_push = true;
                    this.schedule_debounced_sync(w, cx);
                    Ok(())
                })();
                this.media_job = match result {
                    Ok(()) => MediaJob::Idle,
                    Err(e) => {
                        w.push_notification(Notification::error(e), cx);
                        MediaJob::Ready(item)
                    }
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    pub(super) fn render_media_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let l = self.locale;
        let mut bar = h_flex()
            .w_full()
            .px_3()
            .py_1()
            .gap_2()
            .flex_wrap()
            .text_sm()
            .bg(cx.theme().secondary);
        match &self.media_job {
            MediaJob::Idle | MediaJob::Choosing(_) => return None,
            MediaJob::Copying(_) => {
                return Some(
                    bar.child(l.t("正在导入附件…", "Importing attachment…"))
                        .into_any_element(),
                );
            }
            MediaJob::Ready(item) => {
                let name = item
                    .path
                    .file_name()?
                    .to_string_lossy()
                    .chars()
                    .take(32)
                    .collect::<String>();
                bar = bar.child(name);
                for (i, label) in [
                    l.t("复制到库", "Copy to vault"),
                    l.t("仅本地副本", "Local copy only"),
                    l.t(
                        "引用原文件（绝对路径可能随正文同步）",
                        "Link original (absolute path may sync with note)",
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    if i == 2 && item.recording {
                        continue;
                    }
                    bar = bar.child(
                        Button::new(("import", i))
                            .small()
                            .label(label)
                            .when(i == usize::from(item.recording), |b| b.primary())
                            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                this.import(i == 1, i == 2, w, cx)
                            })),
                    );
                }
            }
            MediaJob::Recording(_, rec, local) => {
                let sec = rec.seconds();
                let level = (rec.level().clamp(0., 1.) * 10.) as usize;
                bar = bar
                    .child(format!(
                        "● {:02}:{:02} {}{}",
                        sec / 60,
                        sec % 60,
                        "▮".repeat(level),
                        "·".repeat(10 - level)
                    ))
                    .child(
                        Button::new("rec-pause")
                            .small()
                            .label(if rec.paused() {
                                l.t("继续", "Resume")
                            } else {
                                l.t("暂停", "Pause")
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                if let MediaJob::Recording(_, rec, _) = &mut this.media_job {
                                    rec.toggle();
                                    cx.notify()
                                }
                            })),
                    )
                    .child(
                        Button::new("rec-local")
                            .small()
                            .label(if *local {
                                l.t("仅本地", "Local only")
                            } else {
                                l.t("跟随同步规则", "Use sync rules")
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                if let MediaJob::Recording(_, _, local) = &mut this.media_job {
                                    *local = !*local;
                                    cx.notify()
                                }
                            })),
                    )
                    .child(
                        Button::new("rec-done")
                            .small()
                            .primary()
                            .label(l.t("完成", "Finish"))
                            .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                this.finish_recording(w, cx)
                            })),
                    );
                if let Some(error) = rec.error() {
                    bar = bar.child(error);
                }
            }
        }
        Some(
            bar.child(
                Button::new("media-cancel")
                    .small()
                    .ghost()
                    .label(l.t("取消", "Cancel"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let MediaJob::Recording(_, rec, _) = std::mem::take(&mut this.media_job)
                        {
                            rec.cancel()
                        }
                        cx.notify()
                    })),
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_markdown_and_relative_media() {
        let path = Path::new("声]音 (1)#.wav");
        let text = snippet(Kind::Audio, path, "assets/声]音 (1)#.wav");
        assert_eq!(text.matches("](").count(), 1);
        let link = text
            .split_once("](")
            .unwrap()
            .1
            .trim_end_matches(['\n', ')']);
        assert_eq!(
            local_path(Path::new("assets").parent().unwrap(), link),
            Path::new("assets").join(path)
        );
        assert!(Kind::Audio.accepts(path));
        assert!(!Kind::Image.accepts(path));
    }
    #[test]
    fn target_keeps_selected_text_and_rejects_a_changed_prefix_or_path() {
        let target = Target {
            id: EntityId::default(),
            note: "n.md".into(),
            prefix: "正文选区".into(),
        };
        assert!(target.matches(target.id, &target.note, "正文选区后来写的内容"));
        assert!(!target.matches(target.id, &target.note, "开头正文选区"));
        assert!(!target.matches(target.id, Path::new("other.md"), "正文选区"));
    }
    #[test]
    fn failed_publish_releases_only_its_own_reservation() {
        let root =
            std::env::temp_dir().join(format!("plumo-failed-import-{}", rand::random::<u64>()));
        fs::create_dir_all(&root).unwrap();
        let note = root.join("n.md");
        let source = root.join("recording.wav");
        fs::write(&note, b"note").unwrap();
        fs::write(&source, b"recording").unwrap();
        let mut policy = AttachmentPolicy::default();
        policy.local_files.insert("existing.wav".into());
        policy.save(&root).unwrap();
        let temp = stage(&root, &source).unwrap();
        fs::remove_file(&temp.0).unwrap();
        assert!(publish(&root, &note, &source, temp, true).is_err());
        assert_eq!(
            AttachmentPolicy::load(&root).unwrap().local_files,
            policy.local_files
        );
        assert_eq!(fs::read(&source).unwrap(), b"recording");
        assert_eq!(fs::read_dir(root.join("assets")).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn import_stages_outside_sync_then_publishes_unique_local_files() {
        let root = std::env::temp_dir().join(format!("plumo-import-{}", rand::random::<u64>()));
        fs::create_dir_all(root.join("nested")).unwrap();
        let source = root.join("source.wav");
        let note = root.join("nested/n.md");
        fs::write(&note, b"note").unwrap();
        fs::write(&source, b"fake").unwrap();
        for _ in 0..2 {
            let temp = stage(&root, &source).unwrap();
            let raw = temp.0.clone();
            assert!(raw.starts_with(root.join(".plumo")));
            let link = publish(&root, &note, &source, temp, true).unwrap();
            assert!(!raw.exists());
            assert_eq!(fs::read(root.join("nested").join(&link)).unwrap(), b"fake");
            assert!(
                AttachmentPolicy::load(&root)
                    .unwrap()
                    .local_files
                    .contains(&format!("nested/{link}"))
            );
        }
        assert_eq!(AttachmentPolicy::load(&root).unwrap().local_files.len(), 2);
        assert!(publish(&root, &note, &note, stage(&root, &note).unwrap(), false).is_err());
        assert_eq!(fs::read(&note).unwrap(), b"note");
        fs::remove_dir_all(root).unwrap();
    }
}
