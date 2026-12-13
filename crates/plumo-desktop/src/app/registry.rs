//! Public GitHub registries. Only opaque, pinned selections can reach the installer.
mod github;
mod store;
#[cfg(test)]
mod tests;
mod validate;

use gpui::RenderImage;
use image::{Frame, ImageFormat, ImageReader, Limits};
use serde::Deserialize;
use std::{collections::HashSet, io::Cursor, path::Path, sync::Arc};

#[derive(Clone, Debug)]
pub(super) struct Entry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub author: String,
    pub github: String,
    pub version: String,
    pub theme: bool,
    pub official: bool,
    pub source: String,
    pub permissions: String,
    package: Package,
}

impl Entry {
    pub(super) fn readme(&self) -> String {
        self.package.github_url("README.md")
    }

    pub(super) fn preview_url(&self) -> String {
        self.package.github_url(&self.package.meta.preview)
    }

    pub(super) fn preview_format(&self) -> Option<ImageFormat> {
        match self.package.meta.preview.as_str() {
            "preview.png" => Some(ImageFormat::Png),
            "preview.jpg" => Some(ImageFormat::Jpeg),
            "preview.webp" => Some(ImageFormat::WebP),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Package {
    repo: String,
    commit: String,
    path: String,
    meta: Metadata,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    schema: u32,
    entries: Vec<Metadata>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Metadata {
    id: String,
    kind: String,
    name: String,
    description: String,
    author: String,
    github: String,
    version: String,
    preview: String,
    permissions: Vec<String>,
}

impl Package {
    fn file(&self, name: &str) -> String {
        if self.path.is_empty() {
            name.into()
        } else {
            format!("{}/{name}", self.path)
        }
    }

    fn url(&self, name: &str) -> String {
        format!(
            "https://raw.githubusercontent.com/{}/{}/{}",
            self.repo,
            self.commit,
            self.file(name)
        )
    }

    fn github_url(&self, name: &str) -> String {
        format!(
            "https://github.com/{}/blob/{}/{}",
            self.repo,
            self.commit,
            self.file(name)
        )
    }
}

const LIMIT: usize = 32 * 1024;
const PREVIEW_LIMIT: usize = 1024 * 1024;
const PREVIEW_DIMENSION: u32 = 2048;
type Fetch<'a> = dyn Fn(&str, usize) -> Result<Vec<u8>, String> + 'a;

pub(super) fn browse(url: &str) -> Result<Vec<Entry>, String> {
    browse_with(url, &github::client())
}

fn browse_with(url: &str, fetch: &Fetch) -> Result<Vec<Entry>, String> {
    let snapshot = github::snapshot(url, fetch)?;
    let indexed = snapshot.path.is_empty() && snapshot.files.contains_key("index.json");
    let records = if indexed {
        snapshot.require("index.json", 256 * 1024)?;
        let index: Index = serde_json::from_slice(&fetch(&snapshot.url("index.json"), 256 * 1024)?)
            .map_err(|_| "Invalid index.json")?;
        if index.schema != 1 || index.entries.len() > 256 {
            return Err("Unsupported registry schema or too many extensions".into());
        }
        index.entries
    } else {
        let path = if snapshot.path.is_empty() {
            "plumo.json".into()
        } else {
            format!("{}/plumo.json", snapshot.path)
        };
        snapshot.require(&path, LIMIT)?;
        vec![
            serde_json::from_slice(&fetch(&snapshot.url(&path), LIMIT)?)
                .map_err(|_| "Invalid plumo.json")?,
        ]
    };
    let mut ids = HashSet::new();
    let mut entries = Vec::new();
    for meta in records {
        validate::metadata(&meta)?;
        let theme = meta.kind == "theme";
        if !ids.insert(meta.id.clone()) {
            return Err("Duplicate extension ID".into());
        }
        if snapshot.official_theme.is_some_and(|t| t != theme) {
            return Err("Incorrect extension type for this official registry".into());
        }
        let package = Package {
            repo: snapshot.repo.clone(),
            commit: snapshot.commit.clone(),
            path: if indexed {
                meta.id.clone()
            } else {
                snapshot.path.clone()
            },
            meta,
        };
        let m = &package.meta;
        for name in [
            "plumo.json",
            "README.md",
            if theme { "theme.json" } else { "manifest.json" },
        ] {
            snapshot.require(&package.file(name), LIMIT)?;
        }
        if !theme {
            snapshot.require(&package.file("main.js"), LIMIT)?;
        }
        snapshot.require(&package.file(&m.preview), PREVIEW_LIMIT)?;
        entries.push(Entry {
            id: m.id.clone(),
            name: m.name.clone(),
            description: m.description.clone(),
            author: m.author.clone(),
            github: m.github.clone(),
            version: m.version.clone(),
            theme,
            official: snapshot.official_theme.is_some(),
            source: format!(
                "{}/{} @ {}",
                package.repo,
                package.path,
                &package.commit[..12]
            ),
            permissions: m.permissions.join(", "),
            package,
        });
    }
    Ok(entries)
}

pub(super) fn load_preview(entry: &Entry) -> Result<Arc<RenderImage>, String> {
    preview_with(entry, &github::client())
}

fn preview_with(entry: &Entry, fetch: &Fetch) -> Result<Arc<RenderImage>, String> {
    let format = entry
        .preview_format()
        .ok_or("Open this preview on GitHub")?;
    let pkg = &entry.package;
    let bytes = fetch(&pkg.url(&pkg.meta.preview), PREVIEW_LIMIT)?;
    if bytes.len() > PREVIEW_LIMIT {
        return Err("Preview exceeds 1 MiB".into());
    }
    if image::guess_format(&bytes).ok() != Some(format) {
        return Err("Preview has the wrong image format".into());
    }

    let reader = || {
        let mut reader = ImageReader::with_format(Cursor::new(bytes.as_slice()), format);
        let mut limits = Limits::default();
        limits.max_image_width = Some(PREVIEW_DIMENSION);
        limits.max_image_height = Some(PREVIEW_DIMENSION);
        limits.max_alloc = Some(32 * 1024 * 1024);
        reader.limits(limits);
        reader
    };
    let invalid = "Invalid preview or image dimensions exceed 2048 × 2048";
    let (width, height) = reader().into_dimensions().map_err(|_| invalid)?;
    if !(1..=PREVIEW_DIMENSION).contains(&width) || !(1..=PREVIEW_DIMENSION).contains(&height) {
        return Err(invalid.into());
    }
    let mut pixels = reader().decode().map_err(|_| invalid)?.into_rgba8();
    for pixel in pixels.pixels_mut() {
        // GPUI RenderImage takes BGRA8 pixels.
        pixel.0.swap(0, 2);
    }
    let frames = smallvec::smallvec![Frame::new(pixels)];
    Ok(Arc::new(RenderImage::new(frames)))
}

/// Download and validate in a worker. Recheck the vault and grants before publishing.
pub(super) struct Download {
    id: String,
    definition: Vec<u8>,
    script: Option<Vec<u8>>,
}

impl Download {
    pub(super) fn publish(self, root: &Path) -> Result<(), String> {
        store::publish(root, &self.id, &self.definition, self.script.as_deref())
            .map_err(|e| format!("Installation failed: {e}"))
    }
}

pub(super) fn download(entry: &Entry) -> Result<Download, String> {
    download_with(entry, &github::client())
}

#[cfg(test)]
fn install_with(root: &Path, entry: &Entry, fetch: &Fetch) -> Result<(), String> {
    download_with(entry, fetch)?.publish(root)
}

fn download_with(entry: &Entry, fetch: &Fetch) -> Result<Download, String> {
    let package = &entry.package;
    let get = |name: &str| fetch(&package.url(name), LIMIT);
    let m: Metadata =
        serde_json::from_slice(&get("plumo.json")?).map_err(|_| "Invalid plumo.json")?;
    if m != package.meta || entry.id != m.id || entry.theme != (m.kind == "theme") {
        return Err("Extension metadata does not match the selection".into());
    }
    let (definition, script) = if entry.theme {
        (validate::theme(&m, &get("theme.json")?)?, None)
    } else {
        let (manifest, script) = validate::plugin(&m, &get("manifest.json")?, &get("main.js")?)?;
        (manifest, Some(script))
    };
    Ok(Download {
        id: m.id,
        definition,
        script,
    })
}
