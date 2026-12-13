// Release builds are GUI-only: no console window on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// GPUI's macros (`actions!`, derives) expand to `gpui::…` paths.
extern crate gpui_kit as gpui;

mod app;
mod audio;
mod commands;
mod editor;
mod fonts;
mod i18n;
mod keystore;
mod lightbox;
mod live;
mod markdown;
mod math;
mod media;
mod mermaid;
mod palette;
mod plugins;
mod qr;
mod settings;
mod sidebar;
mod slash;
mod state;
mod trash;
mod video;

use std::{borrow::Cow, path::PathBuf};

use gpui::prelude::*;
use gpui::{App, AssetSource, Bounds, SharedString, WindowBounds, WindowOptions, point, px, size};
use gpui_kit::component::{Theme, ThemeMode, TitleBar};

use crate::state::AppState;

// Icons beyond GPUI Kit's default set, embedded from the full Lucide catalog.
gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        Code,
        Check,
        CircleAlert,
        Clock,
        Link,
        Minus,
        Star,
        Tag,
        Network,
        Table,
        Calendar,
        Columns3,
        LayoutGrid,
        Users,
        ChevronLeft,
        ArrowUpDown,
        ArrowUpRight,
        ListTree,
        NotebookPen,
        FilePlus,
        Lightbulb,
        OctagonAlert,
        MessageSquareWarning,
        PanelLeft,
        PanelLeftClose,
        Eye,
        Moon,
        Sun,
        FolderOpen,
        FileText,
        BookOpen,
        Search,
        Plus,
        Close,
        Info,
        TriangleAlert,
        X,
        Trash,
        Pencil,
        FolderPlus,
        Folder,
        ChevronRight,
        ChevronDown,
        Columns2,
        List,
        FolderTree,
        ExternalLink,
        Copy,
        Play,
        Pause,
        Volume2,
        VolumeX,
        Film,
        Languages,
        Maximize2,
        Minimize2,
        Settings,
        Shield,
        RefreshCw,
        Keyboard,
        Palette,
        Puzzle,
        Smartphone,
        Sparkles,
        TextSearch,
        RotateCcwClock,
        Wrench
    ]
);

/// GPUI Kit's assets plus [`ExtraIcons`].
struct PlumoAssets;

impl AssetSource for PlumoAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        // The default set errors on unknown paths, so ask ours first.
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[test]
fn navigation_icons_are_embedded_even_in_debug_builds() {
    use gpui_kit::assets::IconName::*;
    for icon in [
        Star,
        Clock,
        Tag,
        Link,
        NotebookPen,
        Check,
        Minus,
        CircleAlert,
        Network,
        Table,
        Calendar,
        Columns3,
        LayoutGrid,
        Users,
        Puzzle,
        Sparkles,
        ChevronLeft,
        ChevronRight,
        ArrowUpDown,
        ArrowUpRight,
        TextSearch,
        RotateCcwClock,
        Wrench,
    ] {
        let path = icon.path();
        let data = PlumoAssets.load(&path).unwrap().unwrap();
        assert!(matches!(data, Cow::Borrowed(_)), "not embedded: {path}");
        assert!(
            std::str::from_utf8(&data).unwrap().contains("<svg"),
            "{path}"
        );
    }
}

/// Preferred UI fonts, first installed one wins: LXGW WenKai, then the system's.
const FONTS: &[&str] = &[
    "LXGW WenKai",
    "LXGW WenKai Screen",
    "霞鹜文楷",
    "Microsoft YaHei UI",
];

fn main() {
    let app_state = AppState::load();
    let cli_root = std::env::args_os().nth(1).map(PathBuf::from);
    let root = cli_root
        .or_else(|| app_state.last_vault.clone().filter(|p| p.is_dir()))
        .unwrap_or_else(|| PathBuf::from("notes"));

    gpui_kit::application()
        .with_assets(PlumoAssets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            app_state.locale.apply();

            if app_state.dark_mode {
                Theme::change(ThemeMode::Dark, None, cx);
            }

            let installed = cx.text_system().all_font_names();
            let font = FONTS
                .iter()
                .find(|f| installed.iter().any(|n| n.as_str() == **f))
                .map(|f| SharedString::from(*f));
            if let Some(font) = font.clone() {
                Theme::update(cx, |theme| theme.font_family = font);
            }

            settings::apply_keybindings(&app_state, cx);

            let win_size = size(px(app_state.window_width), px(app_state.window_height));
            let bounds = match (app_state.window_x, app_state.window_y) {
                (Some(x), Some(y)) => Bounds::new(point(px(x), px(y)), win_size),
                _ => Bounds::centered(None, win_size, cx),
            };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(480.))),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| app::Workspace::new(root, font, app_state, window, cx))
            })
            .detach_and_log_err(cx);

            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
}
