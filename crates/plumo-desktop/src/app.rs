//! Plumo's main workspace state, document lifecycle, and core actions.
mod attachments;
mod capabilities;
mod capture;
mod catalog;
mod collab;
mod explore;
mod extensions;
mod font_picker;
pub(crate) mod protection;
mod registry;
mod speech;
mod speech_settings;
mod theme_editor;
mod update;
mod workflows;
pub(crate) use extensions::SettingsPage;
pub(crate) use speech::SpeechService;

use std::{
    collections::HashSet,
    ops::Range,
    path::{Path, PathBuf},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardEntry, Context, Entity, EntityId, FocusHandle,
    FontWeight, PathPromptOptions, ScrollEvent, ScrollHandle, SharedString, Subscription, Window,
    actions, div, point, px,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{EditorState, Input, InputEvent, InputState, Position},
    notification::Notification,
    resizable::{h_resizable, resizable_panel},
    text::{MarkdownExtensions, TextViewState},
    v_flex,
};

use plumo_core::{
    edit::{ListEnterAction, list_enter_action},
    local_vault::{LocalSecurityMode, derive_local_password_key, read_note_with_key},
    outline::{self, Heading},
    paths::local_path,
    sync::SyncBackendConfig,
    vault::{self, Vault},
    wordcount::count_words,
};

use crate::{
    audio::AudioPlayer,
    i18n::Locale,
    lightbox::LightboxImage,
    live::LiveEditState,
    markdown::markdown_extensions,
    media::save_clipboard_image,
    palette::{PaletteMode, PaletteState},
    settings::SettingsState,
    slash::SlashMenuState,
    state::{AppState, ViewMode},
    trash::move_to_trash,
    video::VideoPlayer,
};

actions!(
    plumo,
    [
        Save,
        CloseTab,
        TogglePreview,
        ToggleSidebar,
        ToggleFocus,
        ToggleTheme,
        OpenFolder,
        NewNote,
        FocusFilter,
        OpenSettings,
        OpenSearch,
        OpenPalette,
        OpenHistory,
        OpenAiSummary,
        OpenCollab
    ]
);

/// Key context of the workspace; app key bindings are scoped to it.
pub const CONTEXT: &str = "Plumo";
/// Idle time after the last edit before a note is written to disk.
const AUTOSAVE: Duration = Duration::from_millis(700);

/// Inline prompt active at the top of the sidebar (rename note or create folder).
#[derive(Debug, Clone)]
pub(crate) enum SidebarPrompt {
    RenameNote {
        path: PathBuf,
        original_name: String,
    },
    NewFolder {
        parent: PathBuf,
        parent_label: String,
    },
}

/// A note open in a tab.
pub(crate) struct OpenDoc {
    pub(crate) path: PathBuf,
    pub(crate) title: SharedString,
    pub(crate) editor: Entity<EditorState>,
    pub(crate) preview: Entity<TextViewState>,
    /// The text as last read from or written to disk.
    pub(crate) saved_text: String,
    pub(crate) dirty: bool,
    /// The preview lags behind the editor (it is only re-parsed when shown).
    pub(crate) stale: bool,
    /// Bumped on every edit; a pending autosave only runs if it is unchanged.
    pub(crate) revision: u64,
    draft_pending: bool,
    pub(crate) words: usize,
    pub(crate) headings: Vec<Heading>,
    pub(crate) scroll: ScrollHandle,
    _subscription: Subscription,
}

pub struct Workspace {
    protection: protection::Panel,
    explorer: explore::Explorer,
    catalog: catalog::Catalog,
    workflows: workflows::Workflows,
    media_job: attachments::MediaJob,
    capabilities: capabilities::Capabilities,
    extensions: extensions::Extensions,
    update: update::UpdateState,
    speech_settings: Option<speech_settings::SpeechDraft>,
    theme_editor: theme_editor::ThemeEditor,
    font_picker: Option<font_picker::FontPicker>,
    recent_fonts: Vec<String>,
    collab: collab::Session,
    focus_mode: bool,
    pub(crate) library_view: crate::sidebar::LibraryView,
    pub(crate) vault: Vault,
    pub(crate) filter: Entity<InputState>,
    /// Indices into `vault.notes` matching the filter.
    pub(crate) filtered: Vec<usize>,
    pub(crate) docs: Vec<OpenDoc>,
    pub(crate) active: Option<usize>,
    pub(crate) view_mode: ViewMode,
    pub(crate) locale: Locale,
    pub(crate) sidebar_visible: bool,
    pub(crate) sidebar_width: f32,
    pub(crate) sidebar_tree_mode: bool,
    pub(crate) collapsed_dirs: HashSet<String>,
    pub(crate) sidebar_prompt: Option<SidebarPrompt>,
    pub(crate) prompt_input: Entity<InputState>,
    pub(crate) slash_menu: Option<SlashMenuState>,
    pub(crate) lightbox: Option<LightboxImage>,
    pub(crate) audio: AudioPlayer,
    pub(crate) audio_ticking: bool,
    pub(crate) video: VideoPlayer,
    pub(crate) video_ticking: bool,
    pub(crate) video_fullscreen: Option<PathBuf>,
    pub(crate) live_edit: Option<LiveEditState>,
    pub(crate) settings: SettingsState,
    pub(crate) palette: PaletteState,
    pub(crate) imported_fonts: Vec<String>,
    pub(crate) local_unlock_key: Option<[u8; 32]>,
    pub(crate) locked_screen: bool,
    pub(crate) lock_pw_input: Entity<InputState>,
    pub(crate) sync_pending_push: bool,
    pub(crate) sync_debounce_gen: u64,
    pub(crate) show_toc: bool,
    pub(crate) font: Option<SharedString>,
    pub(crate) md_ext: MarkdownExtensions,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) list_scroll: ScrollHandle,
    pub(crate) app_state: AppState,
    /// Set after a failed save on close, so a second close goes through.
    close_anyway: bool,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(
        root: PathBuf,
        font: Option<SharedString>,
        mut app_state: AppState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let locale = app_state.locale;
        let (mut vault, open_error) = match Vault::open(&root) {
            Ok(vault) => (vault, None),
            Err(err) => (
                Vault {
                    root: root.clone(),
                    notes: Vec::new(),
                    folders: Vec::new(),
                },
                Some(format!("无法打开 {}：{err}", root.display())),
            ),
        };

        let same_vault = app_state.last_vault.as_deref() == Some(vault.root.as_path());
        let restore_tabs = if same_vault {
            app_state.open_tabs.clone()
        } else {
            Vec::new()
        };
        let restore_active = if same_vault {
            app_state.active_tab.clone()
        } else {
            None
        };
        app_state.record_vault(&vault.root);
        app_state.save();

        let filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder(locale.t("筛选笔记…", "Filter notes…"))
        });
        let prompt_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(locale.t("输入名称…", "Enter name…"))
        });
        let lock_pw_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .placeholder(locale.t("输入本地解锁密码…", "Enter local unlock password…"));
            s.set_masked(true, window, cx);
            s
        });
        let imported_fonts = crate::fonts::load_vault_fonts(&vault.root, cx);
        let (local_unlock_key, locked_screen) = match app_state.local_security_mode {
            LocalSecurityMode::Plaintext => (None, false),
            LocalSecurityMode::AutoEncrypted => {
                let k = app_state
                    .local_enc_key_b64
                    .as_deref()
                    .and_then(|b| B64.decode(b).ok())
                    .and_then(|v| v.try_into().ok());
                (k, false)
            }
            LocalSecurityMode::PasswordLocked => (None, true),
        };
        let palette = PaletteState::new(window, cx);
        let palette_input = palette.input.clone();
        let mut subscriptions = vec![
            cx.subscribe_in(
                &palette_input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    this.on_palette_input_event(event, window, cx);
                },
            ),
            cx.subscribe_in(
                &filter,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.refilter(cx),
                    InputEvent::PressEnter { .. } => this.confirm_sidebar_filter(window, cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &prompt_input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.confirm_sidebar_prompt(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &lock_pw_input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.unlock_local_screen(window, cx);
                    }
                },
            ),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.sync_from_disk(window, cx);
                }
            }),
        ];

        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.should_close(window, cx))
                .unwrap_or(true)
        });

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        window.set_window_title("Plumo");

        cx.defer_in(window, move |this: &mut Self, window, cx| {
            this.apply_current_theme(Some(window), cx);
            if let Some(message) = open_error {
                window.push_notification(Notification::error(message), cx);
            }
            if !this.locked_screen {
                let mut opened = false;
                for path in restore_tabs {
                    if path.is_file() {
                        this.open_note(path, window, cx);
                        opened = true;
                    }
                }
                if let Some(active_path) = restore_active
                    && let Some(ix) = this.docs.iter().position(|d| d.path == active_path)
                {
                    this.activate(ix, window, cx);
                } else if !opened && let Some(note) = this.vault.notes.first() {
                    let path = note.path.clone();
                    this.open_note(path, window, cx);
                }
            }
            this.start_auto_sync_loop(window, cx);
            this.launch_backup_timer(window, cx);
            if this.app_state.auto_sync_interval_secs != 0 && this.is_sync_ready() {
                this.run_sync_background(true, window, cx);
            }
        });

        if local_unlock_key.is_some() {
            vault.rescan_with_key(local_unlock_key.as_ref());
        }
        let filtered = vault.filter("");
        let view_mode = app_state.view_mode;
        let sidebar_visible = app_state.sidebar_visible;
        let sidebar_width = app_state.sidebar_width;
        let sidebar_tree_mode = app_state.sidebar_tree_mode;
        let show_toc = app_state.show_toc;
        let settings = SettingsState::new(&app_state, &vault.root, window, cx);
        subscriptions.push(cx.subscribe(
            &settings.shortcut_filter,
            |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        ));
        let capabilities = if locked_screen {
            Default::default()
        } else {
            capabilities::Capabilities::for_vault(&vault.root)
        };

        Self {
            protection: protection::Panel::default(),
            explorer: Default::default(),
            catalog: Default::default(),
            workflows: Default::default(),
            media_job: Default::default(),
            capabilities,
            extensions: Default::default(),
            update: Default::default(),
            speech_settings: None,
            theme_editor: Default::default(),
            collab: Default::default(),
            focus_mode: false,
            library_view: Default::default(),
            vault,
            filter,
            filtered,
            docs: Vec::new(),
            active: None,
            view_mode,
            locale,
            sidebar_visible,
            sidebar_width,
            sidebar_tree_mode,
            collapsed_dirs: HashSet::new(),
            sidebar_prompt: None,
            prompt_input,
            slash_menu: None,
            lightbox: None,
            audio: AudioPlayer::new(),
            audio_ticking: false,
            video: VideoPlayer::new(),
            video_ticking: false,
            video_fullscreen: None,
            live_edit: None,
            settings,
            palette,
            imported_fonts,
            font_picker: None,
            recent_fonts: Vec::new(),
            local_unlock_key,
            locked_screen,
            lock_pw_input,
            sync_pending_push: false,
            sync_debounce_gen: 0,
            show_toc,
            font,
            md_ext: markdown_extensions(),
            focus_handle,
            list_scroll: ScrollHandle::new(),
            app_state,
            close_anyway: false,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn persist_state(&mut self, window: Option<&Window>, cx: &App) {
        self.app_state.record_vault(&self.vault.root);
        self.app_state.open_tabs = self.docs.iter().map(|d| d.path.clone()).collect();
        self.app_state.active_tab = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .map(|d| d.path.clone());
        self.app_state.dark_mode = cx.theme().is_dark();
        self.app_state.locale = self.locale;
        self.app_state.view_mode = self.view_mode;
        self.app_state.sidebar_visible = self.sidebar_visible;
        self.app_state.sidebar_width = self.sidebar_width;
        self.app_state.sidebar_tree_mode = self.sidebar_tree_mode;
        self.app_state.show_toc = self.show_toc;
        if let Some(window) = window {
            let bounds = window.bounds();
            self.app_state.window_width = f32::from(bounds.size.width);
            self.app_state.window_height = f32::from(bounds.size.height);
            self.app_state.window_x = Some(f32::from(bounds.origin.x));
            self.app_state.window_y = Some(f32::from(bounds.origin.y));
        }
        self.app_state.save();
    }

    /// F8: hide the rail, sidebar and status bar around the editor.
    pub(crate) fn toggle_focus_mode(&mut self, cx: &mut Context<Self>) {
        self.focus_mode = !self.focus_mode;
        cx.notify();
    }

    /// Closes every full-window overlay so only one is open at a time.
    pub(crate) fn close_overlays(&mut self, cx: &mut Context<Self>) {
        if self.settings.open {
            self.close_settings(cx);
        }
        if self.palette.mode.is_some() {
            self.close_palette(cx);
        }
        self.protection.open = false;
        cx.notify();
    }

    pub(crate) fn toggle_locale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_locale(self.locale.toggle(), window, cx);
    }

    pub(crate) fn set_locale(
        &mut self,
        locale: Locale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.locale = locale;
        locale.apply();
        self.persist_state(Some(window), cx);
        self.filter.update(cx, |input, cx| {
            input.set_placeholder(locale.t("筛选笔记…", "Filter notes…"), window, cx)
        });
        self.settings.shortcut_filter.update(cx, |input, cx| {
            input.set_placeholder(locale.t("搜索快捷键…", "Search shortcuts…"), window, cx)
        });
        window.refresh();
        cx.notify();
    }

    pub(crate) fn audio_toggle(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.audio.toggle(path) {
            Ok(playing) => {
                if playing {
                    self.ensure_audio_ticker(window, cx);
                }
                cx.notify();
            }
            Err(err) => {
                window.push_notification(Notification::error(err), cx);
            }
        }
    }

    pub(crate) fn audio_seek(
        &mut self,
        path: &Path,
        ratio: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self.audio.seek_ratio(path, ratio) {
            window.push_notification(Notification::error(err), cx);
        } else {
            self.ensure_audio_ticker(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn audio_set_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        self.audio.set_volume(volume);
        cx.notify();
    }

    pub(crate) fn audio_toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.audio.toggle_mute();
        cx.notify();
    }

    pub(crate) fn video_toggle(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.video.toggle(path);
        self.ensure_video_ticker(window, cx);
        cx.notify();
    }

    pub(crate) fn video_seek(
        &mut self,
        path: &Path,
        ratio: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.video.seek_ratio(path, ratio);
        self.ensure_video_ticker(window, cx);
        cx.notify();
    }

    pub(crate) fn video_set_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        self.video.set_volume(volume);
        cx.notify();
    }

    pub(crate) fn video_toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.video.toggle_mute();
        cx.notify();
    }

    pub(crate) fn open_video_fullscreen(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snap = self.video.snapshot();
        if snap.path.as_deref() != Some(path.as_path()) {
            self.video.toggle(&path);
            self.ensure_video_ticker(window, cx);
        }
        self.video_fullscreen = Some(path);
        cx.notify();
    }

    pub(crate) fn close_video_fullscreen(&mut self, cx: &mut Context<Self>) {
        if self.video_fullscreen.take().is_some() {
            cx.notify();
        }
    }

    fn ensure_video_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.video_ticking {
            return;
        }
        self.video_ticking = true;
        cx.spawn_in(window, async move |this, cx| {
            let mut idle_ticks = 0u8;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        if this.video.is_playing() {
                            idle_ticks = 0;
                            true
                        } else {
                            // Keep ticking briefly (~300ms) so the first decoded frame / pause state paints.
                            idle_ticks += 1;
                            if idle_ticks < 10 {
                                true
                            } else {
                                this.video_ticking = false;
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn ensure_audio_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.audio_ticking {
            return;
        }
        self.audio_ticking = true;
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        if this.audio.is_playing() {
                            true
                        } else {
                            this.audio_ticking = false;
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value();
        self.filtered = self.vault.filter(&query);
        cx.notify();
    }

    fn doc_ix(&self, editor: EntityId) -> Option<usize> {
        self.docs
            .iter()
            .position(|d| d.editor.entity_id() == editor)
    }

    fn title_for(&self, path: &Path) -> SharedString {
        match self.vault.index_of(path) {
            Some(i) => self.vault.notes[i].title.clone().into(),
            None => path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
                .into(),
        }
    }

    pub(crate) fn open_note(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.docs.iter().position(|d| d.path == path) {
            self.activate(ix, window, cx);
            return;
        }
        let text = match read_note_with_key(&path, self.local_unlock_key.as_ref()) {
            Ok(text) => text,
            Err(err) => {
                let message = format!("无法打开 {}：{err}", path.display());
                window.push_notification(Notification::error(message), cx);
                return;
            }
        };
        let ph = self.locale.t(
            "输入 # 标题，或直接开始记录…",
            "Type # Heading or start writing…",
        );
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("markdown")
                .line_number(false)
                .soft_wrap(true)
                .searchable(true)
                .replaceable(true)
                .placeholder(ph)
                .default_value(text.clone())
        });
        let preview = cx.new(|cx| TextViewState::markdown(&text, cx));
        let subscription = cx.subscribe_in(
            &editor,
            window,
            |this, editor, event: &InputEvent, window, cx| {
                if let InputEvent::Change = event {
                    this.on_doc_changed(editor.entity_id(), window, cx);
                }
            },
        );
        self.docs.push(OpenDoc {
            draft_pending: false,
            title: self.title_for(&path),
            path,
            editor,
            preview,
            words: count_words(&text),
            headings: outline::headings(&text),
            saved_text: text,
            dirty: false,
            stale: false,
            revision: 0,
            scroll: ScrollHandle::new(),
            _subscription: subscription,
        });
        self.activate(self.docs.len() - 1, window, cx);
    }

    pub(crate) fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.docs.len() {
            return;
        }
        self.active = Some(ix);
        self.record_recent();
        self.slash_menu = None;
        self.live_edit = None;
        match self.view_mode {
            ViewMode::Live => {
                self.focus_handle.focus(window, cx);
            }
            ViewMode::Preview => {
                self.sync_preview(ix, cx);
                self.focus_handle.focus(window, cx);
            }
            ViewMode::Split => {
                self.sync_preview(ix, cx);
                let editor = self.docs[ix].editor.clone();
                editor.update(cx, |editor, cx| editor.focus(window, cx));
            }
            ViewMode::Source => {
                let editor = self.docs[ix].editor.clone();
                editor.update(cx, |editor, cx| editor.focus(window, cx));
            }
        }
        window.set_window_title(&format!("{} — Plumo", self.docs[ix].title));
        self.persist_state(Some(window), cx);
        cx.notify();
    }

    /// Re-parses the preview if edits were made while it was hidden.
    fn sync_preview(&mut self, ix: usize, cx: &mut Context<Self>) {
        let doc = &mut self.docs[ix];
        if !doc.stale {
            return;
        }
        doc.stale = false;
        let text = doc.editor.read(cx).value();
        doc.preview
            .update(cx, |preview, cx| preview.set_text(&text, cx));
    }

    /// Proportionally syncs the preview scroll position with the editor cursor line in Split mode.
    pub(crate) fn sync_split_scroll(&self, ix: usize, cx: &App) {
        if self.view_mode != ViewMode::Split || ix >= self.docs.len() {
            return;
        }
        let doc = &self.docs[ix];
        let ed = doc.editor.read(cx);
        let text = ed.value();
        let total_lines = text.bytes().filter(|&b| b == b'\n').count().max(1);
        let cur_line = ed.cursor_position().line as usize;
        let ratio = (cur_line as f32 / total_lines as f32).clamp(0.0, 1.0);
        let max_y = f32::from(doc.scroll.max_offset().y).max(0.0);
        if max_y > 0.0 {
            doc.scroll.set_offset(point(px(0.), px(-max_y * ratio)));
        }
    }

    fn on_doc_changed(&mut self, editor: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(editor) else {
            return;
        };
        let preview_visible = matches!(self.view_mode, ViewMode::Preview | ViewMode::Split)
            && self.active == Some(ix);
        let doc = &mut self.docs[ix];
        let text = doc.editor.read(cx).value();
        let sel = doc.editor.read(cx).selected_range();
        doc.words = count_words(&text);
        doc.headings = outline::headings(&text);
        doc.dirty = text.as_ref() != doc.saved_text;
        self.close_anyway = false;
        doc.revision += 1;
        if preview_visible {
            doc.preview
                .update(cx, |preview, cx| preview.set_text(&text, cx));
            doc.stale = false;
        } else {
            doc.stale = true;
        }
        let dirty = doc.dirty;
        let revision = doc.revision;
        if self.active == Some(ix) && self.view_mode != ViewMode::Preview {
            self.update_slash_menu(ix, &text, sel);
            if self.view_mode == ViewMode::Split {
                self.sync_split_scroll(ix, cx);
            }
        } else {
            self.slash_menu = None;
        }
        if dirty && !self.docs[ix].draft_pending {
            self.docs[ix].draft_pending = true;
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                this.update_in(cx, |this, window, cx| {
                    let Some(ix) = this.doc_ix(editor) else {
                        return;
                    };
                    this.docs[ix].draft_pending = false;
                    let doc = &this.docs[ix];
                    if doc.dirty {
                        let text = doc.editor.read(cx).value();
                        let result = protection::write_key(
                            this.app_state.local_security_mode,
                            this.local_unlock_key.as_ref(),
                        )
                        .and_then(|key| {
                            protection::archive(&this.vault.root, &doc.path, &text, key, "draft")
                        });
                        if let Err(err) = result {
                            window.push_notification(Notification::error(err), cx);
                        }
                    }
                })
                .ok();
            })
            .detach();
        }
        if dirty {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(AUTOSAVE).await;
                this.update_in(cx, |this, window, cx| {
                    let Some(ix) = this.doc_ix(editor) else {
                        return;
                    };
                    let doc = &this.docs[ix];
                    if doc.revision == revision
                        && doc.dirty
                        && !this.settings.sync_indicator.running
                        && !this.backup_busy()
                    {
                        match this.save_doc(ix, cx) {
                            Ok(()) => this.schedule_debounced_sync(window, cx),
                            Err(err) => window.push_notification(Notification::error(err), cx),
                        }
                    }
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    fn save_doc(&mut self, ix: usize, cx: &mut Context<Self>) -> Result<(), String> {
        let copying = self.backup_busy();
        let doc = &mut self.docs[ix];
        let text = doc.editor.read(cx).value().to_string();
        let enc_key = protection::write_key(
            self.app_state.local_security_mode,
            self.local_unlock_key.as_ref(),
        )?;
        if self.settings.sync_indicator.running || copying {
            protection::archive(&self.vault.root, &doc.path, &text, enc_key, "draft")?;
            return Err(self
                .locale
                .t(
                    "已暂存草稿，后台操作结束后将重试保存",
                    "Draft saved. Saving will resume after the background operation.",
                )
                .into());
        }
        protection::guarded_save(&self.vault.root, &doc.path, &doc.saved_text, &text, enc_key)
            .map_err(|err| format!("保存失败：{}：{err}", doc.title))?;
        self.close_anyway = false;
        doc.dirty = false;
        self.sync_pending_push = true;
        let path = doc.path.clone();
        self.vault.update(&path, &text);
        self.docs[ix].saved_text = text;
        self.docs[ix].title = self.title_for(&path);
        self.refilter(cx);
        Ok(())
    }

    /// Saves every modified note; returns the errors.
    pub(crate) fn save_all(&mut self, cx: &mut Context<Self>) -> Vec<String> {
        let mut errors = Vec::new();
        for ix in 0..self.docs.len() {
            if self.docs[ix].dirty
                && let Err(err) = self.save_doc(ix, cx)
            {
                errors.push(err);
            }
        }
        errors
    }

    pub(crate) fn storage_busy(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.extensions.installing {
            window.push_notification(
                Notification::info(self.locale.t("正在安装扩展", "Installing extension")),
                cx,
            );
            return true;
        }
        let message = if self.backup_busy() {
            self.locale.t(
                "请等待备份或恢复完成",
                "Wait for backup or restore to finish",
            )
        } else if self.settings.sync_busy {
            self.locale
                .t("请等待同步操作完成", "Wait for sync to finish")
        } else {
            return false;
        };
        window.push_notification(Notification::info(message), cx);
        true
    }

    pub(crate) fn resume_pending_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.docs.iter().any(|d| d.dirty) {
            return;
        }
        let errors = self.save_all(cx);
        if errors.is_empty() {
            self.schedule_debounced_sync(window, cx);
        } else {
            window.push_notification(Notification::error(errors.join("；")), cx);
        }
    }

    fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.media_busy(window, cx) {
            return false;
        }
        if self.storage_busy(window, cx) {
            return false;
        }
        self.persist_state(Some(window), cx);
        if self.close_anyway {
            return true;
        }
        let errors = self.save_all(cx);
        if !errors.is_empty() {
            self.close_anyway = true;
            let message = format!("{}（再次关闭将放弃这些修改）", errors.join("；"));
            window.push_notification(Notification::error(message), cx);
            return false;
        }
        // Graceful flush on close: if there are unsynced local edits, try a fast
        // push with a 2.5s timeout so closing immediately after typing still syncs
        // without hanging when offline.
        if self.sync_pending_push
            && self.app_state.auto_sync_interval_secs != 0
            && self.is_sync_ready()
            && self.validate_backend(&self.app_state.sync_backend).is_ok()
            && let Ok(mut job) = self.sync_job()
        {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let result = job.run(false);
                let _ = tx.send((result, job));
            });
            if let Ok((result, job)) = rx.recv_timeout(Duration::from_millis(2500)) {
                job.commit(&mut self.app_state);
                self.sync_pending_push = result.is_err();
                self.app_state.save();
            }
        }
        true
    }

    pub(crate) fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.docs.len() {
            return;
        }
        if self.docs[ix].dirty
            && let Err(err) = self.save_doc(ix, cx)
        {
            window.push_notification(Notification::error(err), cx);
            return;
        }
        self.docs.remove(ix);
        let next = match self.active {
            _ if self.docs.is_empty() => None,
            Some(active) if active > ix => Some(active - 1),
            Some(active) if active == ix => Some(ix.min(self.docs.len() - 1)),
            other => other,
        };
        self.active = None;
        match next {
            Some(next) => self.activate(next, window, cx),
            None => {
                window.set_window_title("Plumo");
                self.focus_handle.focus(window, cx);
                self.persist_state(Some(window), cx);
                cx.notify();
            }
        }
    }

    /// Replaces a document's text (e.g. after a task toggle or an outside change).
    pub(crate) fn replace_text(
        &mut self,
        ix: usize,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = self.docs[ix].editor.clone();
        editor.update(cx, |editor, cx| editor.set_value(text, window, cx));
        self.on_doc_changed(editor.entity_id(), window, cx);
    }

    /// Picks up notes added, removed or edited outside Plumo.
    pub(crate) fn sync_from_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.vault.rescan_with_key(self.local_unlock_key.as_ref());
        self.refilter(cx);
        for ix in 0..self.docs.len() {
            if self.docs[ix].dirty {
                continue;
            }
            let Ok(text) = read_note_with_key(&self.docs[ix].path, self.local_unlock_key.as_ref())
            else {
                continue;
            };
            if text != self.docs[ix].saved_text {
                self.docs[ix].saved_text = text.clone();
                self.replace_text(ix, &text, window, cx);
            }
        }
    }

    pub(crate) fn toggle_task(
        &mut self,
        preview: EntityId,
        marker: Range<usize>,
        checked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self
            .docs
            .iter()
            .position(|d| d.preview.entity_id() == preview)
        else {
            return;
        };
        let mut text = self.docs[ix].editor.read(cx).value().to_string();
        if !matches!(text.get(marker.clone()), Some("[ ]" | "[x]" | "[X]")) {
            return;
        }
        text.replace_range(marker, if checked { "[x]" } else { "[ ]" });
        self.replace_text(ix, &text, window, cx);
        if let Err(err) = self.save_doc(ix, cx) {
            window.push_notification(Notification::error(err), cx);
        }
    }

    pub(crate) fn jump_to(&mut self, heading: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let Some(heading) = self.docs[ix].headings.get(heading).cloned() else {
            return;
        };
        if self.view_mode == ViewMode::Preview {
            self.sync_preview(ix, cx);
            let preview = self.docs[ix].preview.clone();
            let range = preview
                .read(cx)
                .rendered_text()
                .range_for_source(heading.range.clone());
            if let Some(range) = range {
                preview.update(cx, |preview, cx| {
                    let _ = preview.reveal_range(range, cx);
                });
            }
        } else {
            let editor = self.docs[ix].editor.clone();
            editor.update(cx, |editor, cx| {
                editor.set_cursor_position(Position::new(heading.line as u32, 0), window, cx);
                editor.focus(window, cx);
            });
            self.sync_split_scroll(ix, cx);
        }
    }

    pub(crate) fn switch_vault(
        &mut self,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.media_busy(window, cx) {
            return;
        }
        if self.locked_screen || self.storage_busy(window, cx) {
            return;
        }
        let errors = self.save_all(cx);
        if !errors.is_empty() {
            window.push_notification(Notification::error(errors.join("；")), cx);
            return;
        }
        match Vault::open(&root) {
            Ok(vault) => {
                self.vault = vault;
                self.imported_fonts = crate::fonts::load_vault_fonts(&self.vault.root, cx);
                self.font_picker = None;
                self.speech_settings = None;
                self.protection = protection::Panel::default();
                self.explorer = Default::default();
                self.catalog = Default::default();
                self.workflows = Default::default();
                self.capabilities = capabilities::Capabilities::for_vault(&self.vault.root);
                self.settings.ai_request = None;
                self.settings.ai_status_msg = None;
                self.extensions = Default::default();
                self.theme_editor = Default::default();
                self.live_edit = None;
                self.collab = Default::default();
                self.library_view = Default::default();
                self.reset_sync_indicator();
                self.vault.rescan_with_key(self.local_unlock_key.as_ref());
                self.sync_pending_push = false;
                self.sync_debounce_gen = self.sync_debounce_gen.wrapping_add(1);
                self.docs.clear();
                self.active = None;
                self.collapsed_dirs.clear();
                self.sidebar_prompt = None;
                self.filter
                    .update(cx, |filter, cx| filter.set_value("", window, cx));
                self.refilter(cx);
                window.set_window_title("Plumo");
                if let Some(note) = self.vault.notes.first() {
                    let path = note.path.clone();
                    self.open_note(path, window, cx);
                } else {
                    self.persist_state(Some(window), cx);
                }
                cx.notify();
            }
            Err(err) => {
                let message = format!("无法打开 {}：{err}", root.display());
                window.push_notification(Notification::error(message), cx);
            }
        }
    }

    pub(crate) fn open_link(
        &mut self,
        url: &str,
        base: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let url = url.trim();
        if url.is_empty() || url.starts_with('#') {
            return;
        }
        let lower = url.to_ascii_lowercase();
        if ["http://", "https://", "mailto:"]
            .iter()
            .any(|scheme| lower.starts_with(scheme))
        {
            cx.open_url(url);
            return;
        }
        let link = url.split('#').next().unwrap_or(url);
        let path = local_path(base, link);
        if path.is_file() {
            if vault::is_markdown(&path) {
                self.open_note(path, window, cx);
            } else {
                cx.open_with_system(&path);
            }
        } else {
            window.push_notification(Notification::warning(format!("找不到链接：{url}")), cx);
        }
    }

    pub(crate) fn set_view_mode(
        &mut self,
        mode: ViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.view_mode == mode {
            return;
        }
        self.view_mode = mode;
        match self.active {
            Some(ix) => self.activate(ix, window, cx),
            None => {
                self.persist_state(Some(window), cx);
                cx.notify();
            }
        }
    }

    pub(crate) fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.view_mode.next();
        self.set_view_mode(next, window, cx);
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        self.persist_state(None, cx);
        cx.notify();
    }

    pub(crate) fn toggle_sidebar_tree_mode(&mut self, cx: &mut Context<Self>) {
        self.sidebar_tree_mode = !self.sidebar_tree_mode;
        self.persist_state(None, cx);
        cx.notify();
    }

    pub(crate) fn toggle_folder_collapsed(&mut self, rel: String, cx: &mut Context<Self>) {
        if !self.collapsed_dirs.remove(&rel) {
            self.collapsed_dirs.insert(rel);
        }
        cx.notify();
    }

    pub(crate) fn apply_current_theme(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let effective_font = self
            .app_state
            .custom_font_family
            .clone()
            .map(SharedString::from)
            .or_else(|| self.font.clone());
        let resolved = crate::plugins::apply_theme_by_id(
            &self.vault.root,
            &self.app_state.theme_id,
            self.app_state.dark_mode,
            effective_font,
            self.app_state.editor_font_size,
            window,
            cx,
        );
        self.app_state.theme_id = resolved.id;
        self.app_state.dark_mode = resolved.appearance == plumo_core::theme::Appearance::Dark;
    }

    pub(crate) fn is_sync_ready(&self) -> bool {
        if matches!(self.app_state.sync_backend, SyncBackendConfig::None) {
            return false;
        }
        if self.app_state.sync_e2ee_enabled {
            self.app_state
                .keyring_for(&self.app_state.sync_backend)
                .is_some()
        } else {
            true
        }
    }

    pub(crate) fn schedule_debounced_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_sync_ready() || self.app_state.auto_sync_interval_secs == 0 {
            return;
        }
        self.sync_debounce_gen = self.sync_debounce_gen.wrapping_add(1);
        let seq = self.sync_debounce_gen;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            this.update_in(cx, |this, window, cx| {
                if this.sync_debounce_gen == seq
                    && this.sync_pending_push
                    && !this.settings.sync_busy
                {
                    this.run_sync_background(true, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn start_auto_sync_loop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let secs = this
                    .update(cx, |this, _| this.app_state.auto_sync_interval_secs)
                    .unwrap_or(0);
                let sleep_secs = if secs == 0 { 60 } else { secs };
                cx.background_executor()
                    .timer(Duration::from_secs(sleep_secs))
                    .await;
                let keep_going = this
                    .update_in(cx, |this, window, cx| {
                        if this.app_state.auto_sync_interval_secs > 0
                            && this.is_sync_ready()
                            && !this.settings.sync_busy
                        {
                            this.run_sync_background(true, window, cx);
                        }
                    })
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn unlock_local_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pw = self.lock_pw_input.read(cx).value().to_string();
        let Some(salt_b64) = self.app_state.local_pw_salt_b64.as_deref() else {
            self.locked_screen = false;
            self.capabilities = capabilities::Capabilities::for_vault(&self.vault.root);
            cx.notify();
            return;
        };
        let Ok(salt_vec) = B64.decode(salt_b64) else {
            return;
        };
        let Ok(salt): Result<[u8; 16], _> = salt_vec.try_into() else {
            return;
        };
        match derive_local_password_key(&pw, &salt) {
            Ok(key) => {
                // Verify against stored verifier if present
                if let Some(ver_b64) = self.app_state.local_pw_verifier_b64.as_deref()
                    && let Ok(ver_bytes) = B64.decode(ver_b64)
                    && plumo_core::local_vault::decrypt_local_bytes(&key, &ver_bytes).is_err()
                {
                    window.push_notification(
                        Notification::error(
                            self.locale
                                .t("本地解锁密码错误", "Incorrect unlock password"),
                        ),
                        cx,
                    );
                    return;
                }
                self.local_unlock_key = Some(key);
                self.locked_screen = false;
                self.capabilities = capabilities::Capabilities::for_vault(&self.vault.root);
                self.vault.rescan_with_key(self.local_unlock_key.as_ref());
                self.refilter(cx);
                self.lock_pw_input
                    .update(cx, |inp, cx| inp.set_value("", window, cx));
                if self.docs.is_empty()
                    && let Some(note) = self.vault.notes.first()
                {
                    let p = note.path.clone();
                    self.open_note(p, window, cx);
                }
                cx.notify();
            }
            Err(err) => {
                window.push_notification(Notification::error(err), cx);
            }
        }
    }

    fn render_lock_screen(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.locked_screen {
            return None;
        }
        let locale = self.locale;
        let theme = cx.theme();
        let (bg, border, fg, muted) = (
            theme.background,
            theme.border,
            theme.foreground,
            theme.muted_foreground,
        );
        Some(
            div()
                .id("local-lock-screen")
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(bg)
                .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
                .child(
                    v_flex()
                        .w(px(360.))
                        .p_6()
                        .gap_4()
                        .rounded_xl()
                        .border_1()
                        .border_color(border)
                        .shadow_lg()
                        .items_center()
                        .child(Icon::new(Lucide::Shield).large().text_color(theme.info))
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(fg)
                                .child(
                                    locale.t("Plumo 本地加密库已锁定", "Plumo Local Vault Locked"),
                                ),
                        )
                        .child(div().text_xs().text_color(muted).child(locale.t(
                            "请输入本地解锁密码查看您的笔记",
                            "Enter your local unlock password to view notes",
                        )))
                        .child(
                            div()
                                .w_full()
                                .child(Input::new(&self.lock_pw_input).small().mask_toggle()),
                        )
                        .child(
                            Button::new("local-unlock-btn")
                                .primary()
                                .w_full()
                                .label(locale.t("解锁进入", "Unlock"))
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.unlock_local_screen(window, cx)
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn select_theme(
        &mut self,
        theme_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.app_state.theme_id = theme_id;
        self.apply_current_theme(Some(window), cx);
        self.persist_state(Some(window), cx);
        window.refresh();
    }

    pub(crate) fn set_font_size(&mut self, size: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.app_state.editor_font_size = size.clamp(12., 24.);
        self.apply_current_theme(Some(window), cx);
        self.persist_state(Some(window), cx);
        window.refresh();
    }

    pub(crate) fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_id = if cx.theme().is_dark() {
            "plumo-light".to_string()
        } else {
            "plumo-dark".to_string()
        };
        self.select_theme(next_id, window, cx);
    }

    pub(crate) fn open_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.locale.t("打开笔记文件夹", "Open Notes Folder");
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(root) = paths.pop()
            {
                this.update_in(cx, |this, window, cx| this.switch_vault(root, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    pub(crate) fn new_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.vault.root.clone();
        self.new_note_in(root, window, cx);
    }

    pub(crate) fn new_note_in(
        &mut self,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked_screen || self.storage_busy(window, cx) {
            return;
        }
        match self.vault.create_note_in(&dir) {
            Ok(path) => {
                self.sync_pending_push = true;
                self.schedule_debounced_sync(window, cx);
                self.refilter(cx);
                if self.view_mode == ViewMode::Preview {
                    self.view_mode = ViewMode::Source;
                }
                self.open_note(path, window, cx);
            }
            Err(err) => {
                window.push_notification(Notification::error(format!("新建笔记失败：{err}")), cx);
            }
        }
    }

    pub(crate) fn begin_rename_note(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.sidebar_visible = true;
        self.sidebar_prompt = Some(SidebarPrompt::RenameNote {
            path,
            original_name: stem.clone(),
        });
        self.prompt_input.update(cx, |input, cx| {
            input.set_value(&stem, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn begin_new_folder(
        &mut self,
        parent: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parent_label = parent
            .strip_prefix(&self.vault.root)
            .ok()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| self.vault.name());
        self.sidebar_visible = true;
        self.sidebar_prompt = Some(SidebarPrompt::NewFolder {
            parent,
            parent_label,
        });
        self.prompt_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn confirm_sidebar_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen || self.storage_busy(window, cx) {
            return;
        }
        let Some(prompt) = self.sidebar_prompt.take() else {
            return;
        };
        let value = self.prompt_input.read(cx).value().trim().to_string();
        if value.is_empty() {
            cx.notify();
            return;
        }
        match prompt {
            SidebarPrompt::RenameNote { path, .. } => {
                if let Some(ix) = self.docs.iter().position(|d| d.path == path)
                    && self.docs[ix].dirty
                    && let Err(err) = self.save_doc(ix, cx)
                {
                    window.push_notification(Notification::error(err), cx);
                    cx.notify();
                    return;
                }
                match protection::rename_with_policy(&mut self.vault, &path, &value) {
                    Ok(new_path) => {
                        self.vault.rescan_with_key(self.local_unlock_key.as_ref());
                        if let Some(ix) = self.docs.iter().position(|d| d.path == path) {
                            self.docs[ix].path = new_path.clone();
                            self.docs[ix].title = self.title_for(&new_path);
                            if self.active == Some(ix) {
                                window
                                    .set_window_title(&format!("{} — Plumo", self.docs[ix].title));
                            }
                        }
                        self.sync_pending_push = true;
                        self.schedule_debounced_sync(window, cx);
                        self.refilter(cx);
                        self.persist_state(Some(window), cx);
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(format!("重命名失败：{err}")),
                            cx,
                        );
                    }
                }
            }
            SidebarPrompt::NewFolder { parent, .. } => {
                match self.vault.create_folder(&parent, &value) {
                    Ok(_) => {
                        self.sidebar_tree_mode = true;
                        self.refilter(cx);
                        self.persist_state(Some(window), cx);
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(format!("新建文件夹失败：{err}")),
                            cx,
                        );
                    }
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn cancel_sidebar_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_prompt = None;
        if let Some(ix) = self.active {
            self.activate(ix, window, cx);
        } else {
            self.focus_handle.focus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn trash_note(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked_screen || self.storage_busy(window, cx) {
            return;
        }
        let open = self.docs.iter().position(|d| d.path == path);
        if let Some(ix) = open
            && self.docs[ix].dirty
            && let Err(err) = self.save_doc(ix, cx)
        {
            window.push_notification(Notification::error(err), cx);
            return;
        }
        let result = protection::write_key(
            self.app_state.local_security_mode,
            self.local_unlock_key.as_ref(),
        )
        .and_then(|key| protection::archive_deleted(&self.vault.root, &path, key, move_to_trash));
        match result {
            Ok(()) => {
                if let Some(ix) = open {
                    self.close_tab(ix, window, cx);
                }
                self.sync_pending_push = true;
                self.invalidate_protection_usage(window, cx);
                self.schedule_debounced_sync(window, cx);
                self.vault.rescan_with_key(self.local_unlock_key.as_ref());
                self.refilter(cx);
                self.persist_state(Some(window), cx);
                let msg = self.locale.t("已移入回收站", "Moved to Trash");
                window.push_notification(Notification::info(msg), cx);
            }
            Err(err) => {
                window.push_notification(Notification::error(format!("删除失败：{err}")), cx);
            }
        }
    }

    pub(crate) fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen {
            return;
        }
        self.close_overlays(cx);
        if self.explorer.open {
            self.close_explorer(window, cx);
        }
        self.focus_mode = false;
        self.sidebar_visible = true;
        self.filter
            .update(cx, |filter, cx| filter.focus(window, cx));
        cx.notify();
    }

    /// If the clipboard currently holds an image, saves it into `<note_dir>/assets/`
    /// and inserts a Markdown image link. Returns `true` when handled.
    pub(crate) fn try_paste_image(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.view_mode == ViewMode::Preview {
            return false;
        }
        let Some(ix) = self.active else {
            return false;
        };
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let image = item.entries.into_iter().find_map(|entry| match entry {
            ClipboardEntry::Image(img) => Some(img),
            _ => None,
        });
        let Some(image) = image else {
            return false;
        };
        if self.locked_screen || self.storage_busy(window, cx) {
            return true;
        }
        let note_dir = self.docs[ix]
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.vault.root.clone());
        match save_clipboard_image(&note_dir, &image) {
            Ok(snippet) => {
                let editor = self.docs[ix].editor.clone();
                editor.update(cx, |editor, cx| editor.insert(snippet, window, cx));
                true
            }
            Err(err) => {
                window.push_notification(Notification::error(format!("粘贴图片失败：{err}")), cx);
                true
            }
        }
    }

    /// Auto-continues or terminates a Markdown list item on Enter.
    pub(crate) fn try_continue_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.view_mode == ViewMode::Preview {
            return false;
        }
        let Some(ix) = self.active else {
            return false;
        };
        let editor = self.docs[ix].editor.clone();
        let action = {
            let ed = editor.read(cx);
            let sel = ed.selected_range();
            if !sel.is_empty() {
                return false;
            }
            let text = ed.value();
            let cursor = sel.start.min(text.len());
            if !text.is_char_boundary(cursor) {
                return false;
            }
            let line_start = text[..cursor].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let line_end = text[cursor..]
                .find('\n')
                .map(|i| cursor + i)
                .unwrap_or(text.len());
            let before = &text[line_start..cursor];
            let after = &text[cursor..line_end];
            list_enter_action(before, after).map(|act| (act, line_start, cursor))
        };
        let Some((action, line_start, cursor)) = action else {
            return false;
        };
        match action {
            ListEnterAction::Continue(prefix) => {
                editor.update(cx, |editor, cx| {
                    editor.insert(format!("\n{prefix}"), window, cx);
                });
                true
            }
            ListEnterAction::ClearMarker(_) => {
                let mut text = editor.read(cx).value().to_string();
                text.replace_range(line_start..cursor, "");
                self.replace_text(ix, &text, window, cx);
                editor.update(cx, |editor, cx| {
                    let line = text[..line_start].bytes().filter(|&b| b == b'\n').count();
                    editor.set_cursor_position(Position::new(line as u32, 0), window, cx);
                });
                true
            }
        }
    }

    // Core Actions ------------------------------------------------------------

    fn on_save(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active
            && let Err(err) = self.save_doc(ix, cx)
        {
            window.push_notification(Notification::error(err), cx);
        }
    }

    fn on_close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.close_tab(ix, window, cx);
        }
    }

    fn on_toggle_preview(
        &mut self,
        _: &TogglePreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_preview(window, cx);
    }

    fn on_toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_sidebar(cx);
    }

    fn on_toggle_focus(&mut self, _: &ToggleFocus, _: &mut Window, cx: &mut Context<Self>) {
        if !self.locked_screen
            && !self.settings.open
            && self.palette.mode.is_none()
            && !self.protection.open
            && self.font_picker.is_none()
            && self.lightbox.is_none()
            && self.video_fullscreen.is_none()
        {
            self.toggle_focus_mode(cx);
        }
    }

    fn on_toggle_theme(&mut self, _: &ToggleTheme, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_theme(window, cx);
    }

    fn on_open_folder(&mut self, _: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.open_folder(window, cx);
    }

    fn on_new_note(&mut self, _: &NewNote, window: &mut Window, cx: &mut Context<Self>) {
        self.new_note(window, cx);
    }

    fn on_focus_filter(&mut self, _: &FocusFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_filter(window, cx);
    }

    fn on_open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
    }

    fn on_open_search(&mut self, _: &OpenSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette_mode(PaletteMode::Search, window, cx);
    }

    fn on_open_palette(&mut self, _: &OpenPalette, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette_mode(PaletteMode::Commands, window, cx);
    }

    fn on_open_history(&mut self, _: &OpenHistory, window: &mut Window, cx: &mut Context<Self>) {
        self.open_protection(window, cx);
    }

    fn on_open_ai_summary(
        &mut self,
        _: &OpenAiSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_note_tool(false, window, cx);
    }

    fn on_open_collab(&mut self, _: &OpenCollab, window: &mut Window, cx: &mut Context<Self>) {
        self.open_note_tool(true, window, cx);
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.locked_screen {
            self.capabilities = Default::default();
            self.settings.ai_request = None;
            self.settings.ai_status_msg = None;
            self.workflows = Default::default();
            self.media_job = Default::default();
            self.extensions = Default::default();
            self.theme_editor = Default::default();
            self.font_picker = None;
            self.speech_settings = None;
        }
        let (bg, fg) = (cx.theme().background, cx.theme().foreground);
        let tools_open = self.note_tools_open();
        let explorer_open = self.explorer.open && !self.locked_screen && !tools_open;
        let viewport = f32::from(_window.viewport_size().width);
        let drawer_width = (viewport * 0.39).clamp(290., 460.);
        let mut explorer_panel = self.render_explorer(cx);
        let title_bar = self.render_title_bar(cx);
        let rail = self.render_rail(cx);
        let main = self.render_main(cx);
        let center = if explorer_open {
            explorer_panel.take().unwrap_or(main)
        } else {
            main
        };
        let status_bar = self.render_status_bar(cx);
        let lightbox = self.render_lightbox(cx);
        let video_fs = self.render_video_fullscreen(cx);
        let settings_modal = self.render_settings_modal(cx);
        let palette_modal = self.render_palette_modal(cx);
        let protection = self.render_protection(cx);
        let font_picker = self.render_font_picker(cx);
        let lock_screen = self.render_lock_screen(cx);
        let sidebar_room = viewport - if tools_open { drawer_width } else { 0. };
        let content: gpui::AnyElement = if !explorer_open
            && self.sidebar_visible
            && !self.focus_mode
            && (!tools_open || sidebar_room >= 820.)
        {
            let reserved = if self.view_mode == ViewMode::Split {
                680.
            } else {
                500.
            };
            let max_sidebar = (sidebar_room - reserved).clamp(180., 520.);
            let sidebar = self.render_sidebar(cx);
            let weak = cx.weak_entity();
            h_resizable("workspace-split")
                .on_resize(move |state, _window, cx| {
                    if let Some(&width) = state.read(cx).sizes().first() {
                        let w = f32::from(width).clamp(180., 520.);
                        weak.update(cx, |this, cx| {
                            this.sidebar_width = w;
                            this.persist_state(None, cx);
                        })
                        .ok();
                    }
                })
                .child(
                    resizable_panel()
                        .size(px(self.sidebar_width.clamp(180., max_sidebar)))
                        .size_range(px(180.)..px(max_sidebar.max(181.)))
                        .child(sidebar),
                )
                .child(resizable_panel().child(center))
                .into_any_element()
        } else {
            center
        };

        v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .when_some(self.font.clone(), |root, font| root.font_family(font))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.font_picker.is_some() {
                    if event.keystroke.key == "escape" {
                        this.close_font_picker(window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                if this.protection.open && event.keystroke.key == "escape" {
                    this.protection.open = false;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if this.handle_palette_keydown(event, window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if this.handle_settings_keydown(event, window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if this.explorer.open && event.keystroke.key == "escape" && !this.locked_screen {
                    this.close_explorer(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if this.focus_mode
                    && event.keystroke.key == "escape"
                    && !this.locked_screen
                    && this.lightbox.is_none()
                    && this.video_fullscreen.is_none()
                {
                    this.toggle_focus_mode(cx);
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "escape" && this.video_fullscreen.is_some() {
                    this.close_video_fullscreen(cx);
                    cx.stop_propagation();
                    return;
                }
                if this.lightbox.is_some() {
                    match event.keystroke.key.as_str() {
                        "escape" => {
                            this.close_lightbox(cx);
                            cx.stop_propagation();
                        }
                        "=" | "+" => {
                            this.zoom_lightbox(0.25, cx);
                            cx.stop_propagation();
                        }
                        "-" => {
                            this.zoom_lightbox(-0.25, cx);
                            cx.stop_propagation();
                        }
                        "0" => {
                            this.reset_lightbox_zoom(cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }
            }))
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_close_tab))
            .on_action(cx.listener(Self::on_toggle_preview))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(Self::on_toggle_focus))
            .on_action(cx.listener(Self::on_open_folder))
            .on_action(cx.listener(Self::on_new_note))
            .on_action(cx.listener(Self::on_focus_filter))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_open_search))
            .on_action(cx.listener(Self::on_open_palette))
            .on_action(cx.listener(Self::on_open_history))
            .on_action(cx.listener(Self::on_open_ai_summary))
            .on_action(cx.listener(Self::on_open_collab))
            .on_action(cx.listener(Self::on_format_bold))
            .on_action(cx.listener(Self::on_format_italic))
            .on_action(cx.listener(Self::on_format_strike))
            .on_action(cx.listener(Self::on_format_inline_code))
            .on_action(cx.listener(Self::on_format_link))
            .on_action(cx.listener(Self::on_format_highlight))
            .on_action(cx.listener(Self::on_insert_h1))
            .on_action(cx.listener(Self::on_insert_h2))
            .on_action(cx.listener(Self::on_insert_h3))
            .on_action(cx.listener(Self::on_insert_task))
            .on_action(cx.listener(Self::on_insert_bullet))
            .on_action(cx.listener(Self::on_insert_numbered))
            .on_action(cx.listener(Self::on_insert_table))
            .on_action(cx.listener(Self::on_insert_code_block))
            .on_action(cx.listener(Self::insert_image))
            .on_action(cx.listener(Self::insert_audio))
            .on_action(cx.listener(Self::insert_video))
            .on_action(cx.listener(Self::insert_file))
            .on_action(cx.listener(Self::record_audio))
            .on_action(cx.listener(Self::recover_audio))
            .on_action(cx.listener(Self::read_aloud))
            .on_action(cx.listener(Self::choose_transcription))
            .on_action(cx.listener(Self::on_insert_math_block))
            .on_action(cx.listener(Self::on_insert_mermaid_block))
            .on_action(cx.listener(Self::on_insert_quote))
            .on_action(cx.listener(Self::on_insert_callout_tip))
            .on_action(cx.listener(Self::on_insert_callout_note))
            .on_action(cx.listener(Self::on_insert_callout_warning))
            .on_action(cx.listener(Self::on_insert_divider))
            .child(title_bar)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(!self.focus_mode, |row| row.child(rail))
                    .child(div().flex_1().min_w_0().min_h_0().h_full().child(content))
                    .when_some(explorer_panel, |row, panel| {
                        row.child(
                            div()
                                .w(px(drawer_width))
                                .min_h_0()
                                .h_full()
                                .flex_none()
                                .child(panel),
                        )
                    }),
            )
            .children(self.render_media_bar(cx))
            .children(self.render_speech_bar(cx))
            .when(!self.focus_mode, |col| col.child(status_bar))
            .children(lightbox)
            .children(video_fs)
            .children(settings_modal)
            .children(palette_modal)
            .children(protection)
            .children(font_picker)
            .children(lock_screen)
            .into_any_element()
    }
}
