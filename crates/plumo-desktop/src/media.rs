//! Image decoding, caching and path resolution for Markdown notes.

use std::{
    collections::HashMap,
    fs, io,
    path::Path,
    sync::{Arc, LazyLock, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use data_url::DataUrl;
use gpui::{Image, ImageFormat, ImageSource, SharedUri};
use plumo_core::paths::local_path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaKind {
    Image,
    Audio,
    Video,
}

pub(crate) fn classify_media(url: &str) -> MediaKind {
    let clean = url.split(['?', '#']).next().unwrap_or(url);
    let lower = clean.to_ascii_lowercase();
    if [".mp3", ".wav", ".m4a", ".ogg", ".flac", ".aac"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        MediaKind::Audio
    } else if [".mp4", ".mov", ".webm", ".mkv", ".avi"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        MediaKind::Video
    } else {
        MediaKind::Image
    }
}

/// Saves a clipboard image into `<note_dir>/assets/img-<ts>.<ext>` and returns
/// the Markdown image snippet `![](assets/...)`.
pub(crate) fn save_clipboard_image(note_dir: &Path, image: &Image) -> io::Result<String> {
    let ext = match image.format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Ico => "ico",
        ImageFormat::Pnm => "pnm",
    };
    let assets_dir = note_dir.join("assets");
    fs::create_dir_all(&assets_dir)?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut file_name = format!("img-{ts}.{ext}");
    let mut dest = assets_dir.join(&file_name);
    let mut suffix = 1u32;
    while dest.exists() {
        file_name = format!("img-{ts}-{suffix}.{ext}");
        dest = assets_dir.join(&file_name);
        suffix += 1;
    }
    fs::write(&dest, &image.bytes)?;
    Ok(format!("![](assets/{file_name})"))
}

/// Decoded `data:` images, so a render doesn't decode (and re-upload) them again.
static DATA_IMAGES: LazyLock<Mutex<HashMap<String, Arc<Image>>>> = LazyLock::new(Default::default);

fn data_url_image(url: &str) -> Option<Arc<Image>> {
    let data_url = DataUrl::process(url).ok()?;
    let mime = data_url.mime_type();
    let format = ImageFormat::from_mime_type(&format!("{}/{}", mime.type_, mime.subtype))?;
    let (bytes, _fragment) = data_url.decode_to_vec().ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

fn cached_data_image(url: &str) -> Option<Arc<Image>> {
    let mut cache = DATA_IMAGES.lock().ok()?;
    if let Some(image) = cache.get(url) {
        return Some(image.clone());
    }
    let image = data_url_image(url)?;
    if cache.len() >= 64 {
        cache.clear();
    }
    cache.insert(url.to_owned(), image.clone());
    Some(image)
}

/// Where an image in a note comes from: embedded data, the web, or a file
/// relative to the note's folder.
pub(crate) fn resolve_image(note_dir: &Path, uri: &SharedUri) -> ImageSource {
    let s: &str = uri;
    if s.starts_with("data:") {
        return match cached_data_image(s) {
            Some(image) => ImageSource::Image(image),
            None => ImageSource::from(s),
        };
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        return ImageSource::from(s);
    }
    ImageSource::from(local_path(note_dir, s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_data_urls() {
        // 1×1 transparent PNG.
        let url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
        assert!(data_url_image(url).is_some());
        assert!(data_url_image("data:text/plain,hi").is_none());
    }
}
