//! Pure-Rust audio playback engine (`rodio`) with Play/Pause, Seek, Progress,
//! and Volume/Mute control for Markdown audio cards.

use std::{
    cell::RefCell,
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    time::Duration,
};

use rodio::{Decoder, OutputStream, Sink, Source};

struct ActiveTrack {
    path: PathBuf,
    _stream: OutputStream,
    sink: Sink,
    duration: Duration,
}

#[derive(Debug, Clone)]
pub(crate) struct AudioSnapshot {
    pub(crate) path: Option<PathBuf>,
    pub(crate) playing: bool,
    pub(crate) position: Duration,
    pub(crate) duration: Duration,
    pub(crate) volume: f32,
    pub(crate) muted: bool,
}

pub(crate) struct AudioPlayer {
    inner: RefCell<AudioInner>,
}

struct AudioInner {
    active: Option<ActiveTrack>,
    volume: f32,
    muted: bool,
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPlayer {
    pub(crate) fn new() -> Self {
        Self {
            inner: RefCell::new(AudioInner {
                active: None,
                volume: 0.8,
                muted: false,
            }),
        }
    }

    pub(crate) fn snapshot(&self) -> AudioSnapshot {
        let mut inner = self.inner.borrow_mut();
        let (path, playing, position, duration) = if let Some(track) = inner.active.as_ref() {
            if track.sink.empty() {
                (
                    Some(track.path.clone()),
                    false,
                    Duration::ZERO,
                    track.duration,
                )
            } else {
                let pos = track.sink.get_pos().min(track.duration);
                (
                    Some(track.path.clone()),
                    !track.sink.is_paused(),
                    pos,
                    track.duration,
                )
            }
        } else {
            (None, false, Duration::ZERO, Duration::ZERO)
        };
        if let Some(track) = inner.active.as_ref()
            && track.sink.empty()
        {
            inner.active = None;
        }
        AudioSnapshot {
            path,
            playing,
            position,
            duration,
            volume: inner.volume,
            muted: inner.muted,
        }
    }

    pub(crate) fn is_playing(&self) -> bool {
        let inner = self.inner.borrow();
        inner
            .active
            .as_ref()
            .is_some_and(|t| !t.sink.empty() && !t.sink.is_paused())
    }

    /// Toggles play/pause for `path`. If a different track is active, switches to `path`.
    pub(crate) fn toggle(&self, path: &Path) -> Result<bool, String> {
        let mut inner = self.inner.borrow_mut();
        if let Some(track) = inner.active.as_ref()
            && track.path == path
            && !track.sink.empty()
        {
            if track.sink.is_paused() {
                track.sink.play();
                return Ok(true);
            } else {
                track.sink.pause();
                return Ok(false);
            }
        }
        let vol = if inner.muted { 0.0 } else { inner.volume };
        let track = open_track(path, vol)?;
        inner.active = Some(track);
        Ok(true)
    }

    /// Seeks the active track (or starts `path` at `ratio` in `0.0..=1.0`).
    pub(crate) fn seek_ratio(&self, path: &Path, ratio: f32) -> Result<(), String> {
        let ratio = ratio.clamp(0.0, 1.0);
        let mut inner = self.inner.borrow_mut();
        let needs_open = inner
            .active
            .as_ref()
            .is_none_or(|t| t.path != path || t.sink.empty());
        if needs_open {
            let vol = if inner.muted { 0.0 } else { inner.volume };
            inner.active = Some(open_track(path, vol)?);
        }
        if let Some(track) = inner.active.as_ref()
            && !track.duration.is_zero()
        {
            let target = Duration::from_secs_f32(track.duration.as_secs_f32() * ratio);
            let _ = track.sink.try_seek(target);
        }
        Ok(())
    }

    pub(crate) fn set_volume(&self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        let mut inner = self.inner.borrow_mut();
        inner.volume = volume;
        inner.muted = volume <= 0.001;
        if let Some(track) = inner.active.as_ref() {
            track.sink.set_volume(volume);
        }
    }

    pub(crate) fn toggle_mute(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.muted = !inner.muted;
        let effective = if inner.muted { 0.0 } else { inner.volume };
        if let Some(track) = inner.active.as_ref() {
            track.sink.set_volume(effective);
        }
    }
}

fn open_track(path: &Path, volume: f32) -> Result<ActiveTrack, String> {
    let file = File::open(path).map_err(|e| format!("无法打开音频：{e}"))?;
    let source = Decoder::new(BufReader::new(file)).map_err(|e| format!("音频解码失败：{e}"))?;
    let duration = source.total_duration().unwrap_or(Duration::ZERO);
    let (stream, handle) =
        OutputStream::try_default().map_err(|e| format!("音频设备初始化失败：{e}"))?;
    let sink = Sink::try_new(&handle).map_err(|e| format!("音频播放失败：{e}"))?;
    sink.set_volume(volume);
    sink.append(source);
    sink.play();
    Ok(ActiveTrack {
        path: path.to_path_buf(),
        _stream: stream,
        sink,
        duration,
    })
}

pub(crate) fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    format!("{:02}:{:02}", secs / 60, secs % 60)
}
