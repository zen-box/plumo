use super::*;
use plumo_core::{plugin::scan_plugins, theme::load_vault_themes};
use serde_json::json;
use std::{collections::HashMap, fs, io::Cursor, path::PathBuf};

struct Vault(PathBuf);
impl Vault {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("plumo-registry-{:x}", rand::random::<u128>()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Vault {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const TREE: &str = "abcdef0123456789abcdef0123456789abcdef01";
const PLUGINS: &str = "https://github.com/zen-box/plumo_plugins";
const THEMES: &str = "https://github.com/zen-box/plumo_themes";

// Use the exact files shipped in the upload templates, served only at immutable URLs.
fn fixture(name: &str, directory: &str, indexed: bool) -> HashMap<String, Vec<u8>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../repositories")
        .join(name);
    let mut files = HashMap::new();
    if indexed {
        files.insert(
            "index.json".to_owned(),
            fs::read(root.join("index.json")).unwrap(),
        );
    }
    for file in fs::read_dir(root.join(directory)).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        let key = if indexed {
            format!("{directory}/{name}")
        } else {
            name.to_owned()
        };
        files.insert(key, fs::read(path).unwrap());
    }
    files
}

fn mock<'a>(
    repo: &'a str,
    files: &'a HashMap<String, Vec<u8>>,
    mode: &'a str,
) -> impl Fn(&str, usize) -> Result<Vec<u8>, String> + 'a {
    let repo = repo.strip_prefix("https://github.com/").unwrap();
    let api = format!("https://api.github.com/repos/{repo}");
    move |url, limit| {
        let data = if url == api {
            json!({"default_branch":"main"}).to_string().into_bytes()
        } else if url == format!("{api}/branches/main") {
            json!({"commit":{"sha":SHA,"commit":{"tree":{"sha":TREE}}}})
                .to_string()
                .into_bytes()
        } else if url == format!("{api}/git/trees/{TREE}?recursive=1") {
            let tree: Vec<_> = files.iter().map(|(path, bytes)| json!({"path":path,"size":bytes.len(),"mode":if path.ends_with("main.js") {mode} else {"100644"}})).collect();
            json!({"tree":tree,"truncated":false})
                .to_string()
                .into_bytes()
        } else {
            let path = url
                .strip_prefix(&format!("https://raw.githubusercontent.com/{repo}/{SHA}/"))
                .unwrap();
            assert!(!path.ends_with("README.md") && !path.ends_with(".svg"));
            files[path].clone()
        };
        assert!(data.len() <= limit);
        Ok(data)
    }
}

#[test]
fn official_templates_install_disabled_and_never_overwrite() {
    let vault = Vault::new();
    for (url, name, directory) in [
        (PLUGINS, "plumo_plugins", "draft-meter"),
        (THEMES, "plumo_themes", "evening-tide"),
    ] {
        let files = fixture(name, directory, true);
        let fetch = mock(url, &files, "100644");
        let entry = browse_with(url, &fetch).unwrap().remove(0);
        assert!(entry.official && entry.source.contains(directory));
        let direct = browse_with(&format!("{url}/tree/main/{directory}"), &fetch)
            .unwrap()
            .remove(0);
        assert!(direct.official);
        assert_eq!(
            direct.readme(),
            format!("{url}/blob/{SHA}/{directory}/README.md")
        );
        assert_eq!(direct.readme(), entry.readme());
        assert_eq!(direct.package.meta, entry.package.meta);
        let download = download_with(&direct, &fetch).unwrap();
        let other = Vault::new();
        assert!(!other.0.join(".plumo").exists());
        download.publish(&other.0).unwrap();
        assert_eq!(
            entry.preview_url(),
            format!("{url}/blob/{SHA}/{directory}/preview.png")
        );
        assert!(preview_with(&entry, &fetch).is_ok());
        let mut svg = entry.clone();
        svg.package.meta.preview = "preview.svg".into();
        assert!(preview_with(&svg, &|_, _| panic!("unexpected SVG request")).is_err());
        install_with(&vault.0, &entry, &fetch).unwrap();
        assert!(install_with(&vault.0, &entry, &fetch).is_err());
    }
    let plugins = scan_plugins(&vault.0, &Default::default());
    assert_eq!(plugins.len(), 1);
    assert!(!plugins[0].enabled && plugins[0].error.is_none());
    assert_eq!(fs::read_dir(&plugins[0].dir).unwrap().count(), 2);
    let themes = load_vault_themes(&vault.0);
    let tide = themes.iter().find(|t| t.id == "evening-tide").unwrap();
    assert_eq!(tide.accent, (115, 222, 205, 255));
    fs::rename(
        tide.file_path.as_ref().unwrap(),
        vault.0.join(".plumo/themes/alias.json"),
    )
    .unwrap();
    assert!(store::publish(&vault.0, "evening-tide", b"{}", None).is_err());
}

#[test]
fn standalone_root_and_nested_directory_bypass_index() {
    let repo = "https://github.com/another/repo";
    for prefix in ["", "extensions/my-package/"] {
        let mut files: HashMap<_, _> = fixture("plumo_plugins", "draft-meter", false)
            .into_iter()
            .map(|(k, v)| (format!("{prefix}{k}"), v))
            .collect();
        let mut url = repo.to_owned();
        if !prefix.is_empty() {
            files.insert("index.json".into(), b"invalid".to_vec());
            url.push_str(&format!("/tree/main/{prefix}"));
        }
        let fetch = mock(repo, &files, "100644");
        let entry = browse_with(&url, &fetch).unwrap().remove(0);
        assert!(!entry.official);
        install_with(&Vault::new().0, &entry, &fetch).unwrap();
    }
}

#[test]
fn rejects_unsafe_sources_and_links() {
    for url in [
        "http://github.com/o/r",
        "https://github.com@foo/o/r",
        "https://github.com/o/r/tree/main/..",
        "https://github.com/o/r/tree/main/%2f",
        "https://github.com/o/r?x",
        "https://github.com/o/r/tree/main/a\\b",
    ] {
        assert!(browse_with(url, &|_, _| panic!("unexpected request")).is_err());
    }
    let files = fixture("plumo_plugins", "draft-meter", true);
    assert!(browse_with(PLUGINS, &mock(PLUGINS, &files, "120000")).is_err());
}

#[test]
fn rejects_extra_code_invalid_definitions_and_mismatched_metadata_before_writing() {
    let vault = Vault::new();
    for (name, package, file, from, to) in [
        (
            "plumo_plugins",
            "draft-meter",
            "main.js",
            "});",
            "});alert(1);",
        ),
        (
            "plumo_plugins",
            "draft-meter",
            "main.js",
            "progress\"",
            "unknown\"",
        ),
        (
            "plumo_plugins",
            "draft-meter",
            "manifest.json",
            "main.js",
            "../main.js",
        ),
        (
            "plumo_plugins",
            "draft-meter",
            "manifest.json",
            "notes:read",
            "notes:write",
        ),
        (
            "plumo_plugins",
            "draft-meter",
            "plumo.json",
            "1.0.0",
            "2.0.0",
        ),
        (
            "plumo_themes",
            "evening-tide",
            "theme.json",
            "#73DECD",
            "#0汉ab",
        ),
        (
            "plumo_themes",
            "evening-tide",
            "theme.json",
            "\"colors\"",
            "\"script\":true,\"colors\"",
        ),
    ] {
        let repo = if name == "plumo_plugins" {
            PLUGINS
        } else {
            THEMES
        };
        let mut files = fixture(name, package, true);
        let data = files.get_mut(&format!("{package}/{file}")).unwrap();
        *data = std::str::from_utf8(data)
            .unwrap()
            .replace(from, to)
            .into_bytes();
        let fetch = mock(repo, &files, "100644");
        let entry = browse_with(repo, &fetch).unwrap().remove(0);
        assert!(
            install_with(&vault.0, &entry, &fetch).is_err(),
            "{file} / {to}"
        );
        assert!(!vault.0.join(".plumo").exists());
    }
}

#[test]
fn refuses_linked_local_directory() {
    let vault = Vault::new();
    let other = Vault::new();
    let path = vault.0.join(".plumo");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&other.0, &path).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_dir(&other.0, &path) {
        if e.raw_os_error() == Some(1314) {
            return;
        }
        panic!("{e}");
    }
    assert!(store::publish(&vault.0, "custom", b"{}", None).is_err());
    assert!(!other.0.join("themes").exists());
}

#[test]
fn empty_source_and_non_release_branch() {
    let empty = HashMap::from([(
        "index.json".into(),
        br#"{"schema":1,"entries":[]}"#.to_vec(),
    )]);
    assert!(
        browse_with(THEMES, &mock(THEMES, &empty, "100644"))
            .unwrap()
            .is_empty()
    );
    let files = fixture("plumo_themes", "evening-tide", true);
    let fetch = mock(THEMES, &files, "100644");
    let entries = browse_with(&format!("{THEMES}/tree/next"), &|url, limit| {
        fetch(&url.replace("/branches/next", "/branches/main"), limit)
    })
    .unwrap();
    assert!(!entries[0].official);
}

fn encoded_preview(width: u32, format: image::ImageFormat) -> Vec<u8> {
    let pixels = image::RgbImage::from_pixel(width, 1, image::Rgb([20, 40, 60]));
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(pixels)
        .write_to(&mut bytes, format)
        .unwrap();
    bytes.into_inner()
}

#[test]
fn previews_fetch_registered_rasters_at_the_pinned_commit_on_request() {
    let mut files = fixture("plumo_plugins", "draft-meter", true);
    let index = std::str::from_utf8(&files["index.json"])
        .unwrap()
        .to_owned();
    for (name, format) in [
        ("preview.png", image::ImageFormat::Png),
        ("preview.jpg", image::ImageFormat::Jpeg),
        ("preview.webp", image::ImageFormat::WebP),
    ] {
        let path = format!("draft-meter/{name}");
        files.insert(
            "index.json".into(),
            index.replace("preview.png", name).into_bytes(),
        );
        files.insert(path.clone(), encoded_preview(2, format));
        let fetch = mock(PLUGINS, &files, "100644");
        let entry = browse_with(PLUGINS, &|url, limit| {
            assert!(!url.ends_with(name), "preview fetched while browsing");
            fetch(url, limit)
        })
        .unwrap()
        .remove(0);
        let raw = format!("https://raw.githubusercontent.com/zen-box/plumo_plugins/{SHA}/{path}");
        let requested = std::cell::Cell::new(false);
        let result = preview_with(&entry, &|url, limit| {
            assert!(!requested.replace(true));
            assert_eq!(url, raw.as_str());
            assert_eq!(limit, PREVIEW_LIMIT);
            fetch(url, limit)
        });
        assert!(result.is_ok());
        assert!(requested.get());
        assert_eq!(entry.preview_url(), format!("{PLUGINS}/blob/{SHA}/{path}"));
    }
}

#[test]
fn previews_reject_oversized_mismatched_and_invalid_images() {
    let mut files = fixture("plumo_plugins", "draft-meter", true);
    let index = std::str::from_utf8(&files["index.json"]).unwrap();
    assert!(index.contains("preview.png"));
    files.insert(
        "draft-meter/preview.png".into(),
        encoded_preview(1, image::ImageFormat::Png),
    );
    let entry = browse_with(PLUGINS, &mock(PLUGINS, &files, "100644"))
        .unwrap()
        .remove(0);
    let oversized = encoded_preview(PREVIEW_DIMENSION + 1, image::ImageFormat::Png);
    assert!(oversized.len() <= PREVIEW_LIMIT);
    for rejected in [
        oversized,
        vec![0; PREVIEW_LIMIT + 1],
        encoded_preview(1, image::ImageFormat::Jpeg),
        b"\x89PNG\r\n\x1a\n".to_vec(),
    ] {
        assert!(preview_with(&entry, &|_, _| Ok(rejected.clone())).is_err());
    }
}
