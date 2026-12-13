//! Native in-page video playback engine.
//!
//! - **Windows**: Hardware-accelerated decoding via Windows Media Foundation
//!   (`IMFSourceReader`) outputting BGRA8 frames directly into GPUI's
//!   `RenderImage`, with decoded PCM audio streamed to `rodio::Sink`.
//! - **macOS / Linux**: Graceful fallback (future AVFoundation / GStreamer).

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use gpui::RenderImage;

#[derive(Clone)]
pub(crate) struct VideoSnapshot {
    pub(crate) path: Option<PathBuf>,
    pub(crate) playing: bool,
    pub(crate) position: Duration,
    pub(crate) duration: Duration,
    pub(crate) volume: f32,
    pub(crate) muted: bool,
    pub(crate) frame: Option<Arc<RenderImage>>,
    pub(crate) error: Option<String>,
}

struct VideoShared {
    path: Option<PathBuf>,
    playing: bool,
    position: Duration,
    duration: Duration,
    volume: f32,
    muted: bool,
    frame: Option<Arc<RenderImage>>,
    error: Option<String>,
}

enum VideoCmd {
    Toggle(PathBuf),
    Seek(PathBuf, f32),
    SetVolume(f32),
    ToggleMute,
    #[allow(dead_code)]
    Stop,
}

pub(crate) struct VideoPlayer {
    shared: Arc<Mutex<VideoShared>>,
    tx: mpsc::Sender<VideoCmd>,
}

impl Default for VideoPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoPlayer {
    pub(crate) fn new() -> Self {
        let shared = Arc::new(Mutex::new(VideoShared {
            path: None,
            playing: false,
            position: Duration::ZERO,
            duration: Duration::ZERO,
            volume: 0.8,
            muted: false,
            frame: None,
            error: None,
        }));
        let (tx, rx) = mpsc::channel();
        let bg_shared = shared.clone();
        std::thread::Builder::new()
            .name("plumo-video".into())
            .spawn(move || worker_loop(rx, bg_shared))
            .ok();
        Self { shared, tx }
    }

    pub(crate) fn snapshot(&self) -> VideoSnapshot {
        let s = self.shared.lock().unwrap();
        VideoSnapshot {
            path: s.path.clone(),
            playing: s.playing,
            position: s.position,
            duration: s.duration,
            volume: s.volume,
            muted: s.muted,
            frame: s.frame.clone(),
            error: s.error.clone(),
        }
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.shared.lock().unwrap().playing
    }

    pub(crate) fn toggle(&self, path: &Path) {
        let _ = self.tx.send(VideoCmd::Toggle(path.to_path_buf()));
    }

    pub(crate) fn seek_ratio(&self, path: &Path, ratio: f32) {
        let _ = self
            .tx
            .send(VideoCmd::Seek(path.to_path_buf(), ratio.clamp(0.0, 1.0)));
    }

    pub(crate) fn set_volume(&self, volume: f32) {
        let _ = self.tx.send(VideoCmd::SetVolume(volume.clamp(0.0, 1.0)));
    }

    pub(crate) fn toggle_mute(&self) {
        let _ = self.tx.send(VideoCmd::ToggleMute);
    }
}

#[cfg(target_os = "windows")]
fn worker_loop(rx: mpsc::Receiver<VideoCmd>, shared: Arc<Mutex<VideoShared>>) {
    use std::time::Instant;

    use image::{Frame, ImageBuffer, Rgba};
    use rodio::{OutputStream, Sink, buffer::SamplesBuffer};
    use smallvec::smallvec;
    use windows::{
        Win32::{
            Media::MediaFoundation::*,
            System::Com::{
                COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
                StructuredStorage::PROPVARIANT,
            },
        },
        core::HSTRING,
    };

    struct ActiveVideo {
        path: PathBuf,
        reader: IMFSourceReader,
        width: u32,
        height: u32,
        stride: i32,
        duration: Duration,
        has_audio: bool,
        audio_channels: u16,
        audio_rate: u32,
        _audio_stream: Option<OutputStream>,
        audio_sink: Option<Sink>,
        playing: bool,
        play_origin_wall: Instant,
        play_origin_pts: Duration,
        last_pts: Duration,
        eof: bool,
    }

    fn open_mf(path: &Path, volume: f32) -> Result<ActiveVideo, String> {
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2).map_err(|e| format!("MF 属性失败: {e}"))?;
            let attrs = attrs.unwrap();
            let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);

            let url = HSTRING::from(path.as_os_str());
            let reader = MFCreateSourceReaderFromURL(&url, &attrs)
                .map_err(|e| format!("无法打开视频: {e}"))?;

            // Configure video stream to RGB32 (BGRA8 — matches GPUI RenderImage natively).
            let vtype: IMFMediaType =
                MFCreateMediaType().map_err(|e| format!("创建视频格式失败: {e}"))?;
            vtype
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("{e}"))?;
            vtype
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| format!("{e}"))?;
            reader
                .SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &vtype)
                .map_err(|e| format!("设置视频输出格式失败: {e}"))?;

            let actual = reader
                .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
                .map_err(|e| format!("读取视频格式失败: {e}"))?;
            let frame_size = actual
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map_err(|e| format!("读取分辨率失败: {e}"))?;
            let width = (frame_size >> 32) as u32;
            let height = (frame_size & 0xFFFF_FFFF) as u32;
            if width == 0 || height == 0 {
                return Err("视频分辨率无效".into());
            }
            let stride = actual
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|v| v as i32)
                .unwrap_or((width * 4) as i32);

            // Query total duration (in 100ns ticks).
            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .and_then(|pv| i64::try_from(&pv).ok())
                .filter(|&ticks| ticks > 0)
                .map(|ticks| Duration::from_nanos((ticks as u64) * 100))
                .unwrap_or(Duration::ZERO);

            // Optional audio stream -> PCM f32 -> rodio::Sink.
            let mut has_audio = false;
            let mut audio_channels = 2u16;
            let mut audio_rate = 44100u32;
            let mut audio_stream = None;
            let mut audio_sink = None;
            if let Ok(atype) = MFCreateMediaType() {
                let _ = atype.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
                let _ = atype.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float);
                if reader
                    .SetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, None, &atype)
                    .is_ok()
                    && let Ok(actual_a) =
                        reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32)
                {
                    audio_channels =
                        actual_a.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2) as u16;
                    audio_rate = actual_a
                        .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                        .unwrap_or(44100);
                    if let Ok((stream, handle)) = OutputStream::try_default()
                        && let Ok(sink) = Sink::try_new(&handle)
                    {
                        sink.set_volume(volume);
                        sink.play();
                        audio_stream = Some(stream);
                        audio_sink = Some(sink);
                        has_audio = true;
                    }
                }
            }

            Ok(ActiveVideo {
                path: path.to_path_buf(),
                reader,
                width,
                height,
                stride,
                duration,
                has_audio,
                audio_channels,
                audio_rate,
                _audio_stream: audio_stream,
                audio_sink,
                playing: true,
                play_origin_wall: Instant::now(),
                play_origin_pts: Duration::ZERO,
                last_pts: Duration::ZERO,
                eof: false,
            })
        }
    }

    fn pump_audio(v: &mut ActiveVideo) {
        if !v.has_audio {
            return;
        }
        let Some(sink) = v.audio_sink.as_ref() else {
            return;
        };
        // Keep ~3 decoded audio chunks buffered ahead in rodio.
        while sink.len() < 4 {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            let res = unsafe {
                v.reader.ReadSample(
                    MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut flags),
                    None,
                    Some(&mut sample),
                )
            };
            if res.is_err() || (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                break;
            }
            let Some(sample) = sample else {
                break;
            };
            unsafe {
                let Ok(buf) = sample.ConvertToContiguousBuffer() else {
                    break;
                };
                let mut ptr = std::ptr::null_mut();
                let mut len = 0u32;
                if buf.Lock(&mut ptr, None, Some(&mut len)).is_ok() {
                    let count = (len as usize) / 4;
                    if count > 0 && !ptr.is_null() {
                        let slice = std::slice::from_raw_parts(ptr as *const f32, count);
                        sink.append(SamplesBuffer::new(
                            v.audio_channels,
                            v.audio_rate,
                            slice.to_vec(),
                        ));
                    }
                    let _ = buf.Unlock();
                }
            }
        }
    }

    fn read_next_video_frame(v: &mut ActiveVideo) -> Option<(Duration, Arc<RenderImage>)> {
        loop {
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample: Option<IMFSample> = None;
            let res = unsafe {
                v.reader.ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample),
                )
            };
            if res.is_err() || (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                v.eof = true;
                return None;
            }
            let Some(sample) = sample else {
                continue;
            };
            let pts = if ts > 0 {
                Duration::from_nanos((ts as u64) * 100)
            } else {
                v.last_pts
            };
            let w = v.width as usize;
            let h = v.height as usize;
            let row_bytes = w * 4;
            let abs_stride = v.stride.unsigned_abs() as usize;
            let mut out = vec![0u8; row_bytes * h];

            unsafe {
                let Ok(buf) = sample.ConvertToContiguousBuffer() else {
                    continue;
                };
                let mut ptr = std::ptr::null_mut();
                let mut cur_len = 0u32;
                if buf.Lock(&mut ptr, None, Some(&mut cur_len)).is_err() {
                    continue;
                }
                let src = std::slice::from_raw_parts(ptr, cur_len as usize);
                let stride = if abs_stride >= row_bytes {
                    abs_stride
                } else {
                    row_bytes
                };
                for y in 0..h {
                    let src_y = if v.stride < 0 { h - 1 - y } else { y };
                    let src_off = src_y * stride;
                    let dst_off = y * row_bytes;
                    if src_off + row_bytes <= src.len() {
                        out[dst_off..dst_off + row_bytes]
                            .copy_from_slice(&src[src_off..src_off + row_bytes]);
                    }
                }
                let _ = buf.Unlock();
            }
            // Media Foundation RGB32 leaves alpha byte as 0; GPUI BGRA8 expects 0xFF.
            for px in out.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
            if let Some(img_buf) =
                ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(v.width, v.height, out)
            {
                let render_img = Arc::new(RenderImage::new(smallvec![Frame::new(img_buf)]));
                v.last_pts = pts;
                return Some((pts, render_img));
            }
        }
    }

    fn seek_mf(v: &mut ActiveVideo, target: Duration) {
        let ticks = (target.as_nanos() / 100) as i64;
        let pv = PROPVARIANT::from(ticks);
        unsafe {
            let _ = v
                .reader
                .SetCurrentPosition(&windows::core::GUID::zeroed(), &pv);
        }
        if let Some(sink) = v.audio_sink.as_ref() {
            sink.clear();
            if v.playing {
                sink.play();
            }
        }
        v.eof = false;
        v.last_pts = target;
        v.play_origin_pts = target;
        v.play_origin_wall = Instant::now();
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
    }

    let mut active: Option<ActiveVideo> = None;

    loop {
        let wait = if active.as_ref().is_some_and(|v| v.playing && !v.eof) {
            Duration::from_millis(8)
        } else {
            Duration::from_millis(60)
        };

        let cmd = rx.recv_timeout(wait);
        match cmd {
            Ok(VideoCmd::Toggle(path)) => {
                let (vol, muted) = {
                    let s = shared.lock().unwrap();
                    (s.volume, s.muted)
                };
                let eff_vol = if muted { 0.0 } else { vol };
                if let Some(v) = active.as_mut()
                    && v.path == path
                {
                    if v.eof {
                        seek_mf(v, Duration::ZERO);
                        v.playing = true;
                        if let Some(sink) = v.audio_sink.as_ref() {
                            sink.play();
                        }
                    } else if v.playing {
                        v.playing = false;
                        if let Some(sink) = v.audio_sink.as_ref() {
                            sink.pause();
                        }
                    } else {
                        v.playing = true;
                        v.play_origin_pts = v.last_pts;
                        v.play_origin_wall = Instant::now();
                        if let Some(sink) = v.audio_sink.as_ref() {
                            sink.play();
                        }
                    }
                    let mut s = shared.lock().unwrap();
                    s.playing = v.playing;
                } else {
                    match open_mf(&path, eff_vol) {
                        Ok(mut v) => {
                            let first = read_next_video_frame(&mut v);
                            pump_audio(&mut v);
                            let mut s = shared.lock().unwrap();
                            s.path = Some(path);
                            s.playing = true;
                            s.duration = v.duration;
                            s.position = first.as_ref().map(|(p, _)| *p).unwrap_or(Duration::ZERO);
                            s.frame = first.map(|(_, f)| f);
                            s.error = None;
                            active = Some(v);
                        }
                        Err(err) => {
                            let mut s = shared.lock().unwrap();
                            s.playing = false;
                            s.error = Some(err);
                        }
                    }
                }
            }
            Ok(VideoCmd::Seek(path, ratio)) => {
                let (vol, muted) = {
                    let s = shared.lock().unwrap();
                    (s.volume, s.muted)
                };
                let eff_vol = if muted { 0.0 } else { vol };
                if active.as_ref().is_none_or(|v| v.path != path)
                    && let Ok(v) = open_mf(&path, eff_vol)
                {
                    active = Some(v);
                }
                if let Some(v) = active.as_mut() {
                    let target = Duration::from_secs_f32(v.duration.as_secs_f32() * ratio);
                    seek_mf(v, target);
                    let frame = read_next_video_frame(v);
                    if v.playing {
                        pump_audio(v);
                    }
                    let mut s = shared.lock().unwrap();
                    s.path = Some(v.path.clone());
                    s.duration = v.duration;
                    s.position = target;
                    if let Some((_, f)) = frame {
                        s.frame = Some(f);
                    }
                    s.playing = v.playing;
                }
            }
            Ok(VideoCmd::SetVolume(vol)) => {
                let mut s = shared.lock().unwrap();
                s.volume = vol;
                s.muted = vol <= 0.001;
                if let Some(v) = active.as_ref()
                    && let Some(sink) = v.audio_sink.as_ref()
                {
                    sink.set_volume(vol);
                }
            }
            Ok(VideoCmd::ToggleMute) => {
                let mut s = shared.lock().unwrap();
                s.muted = !s.muted;
                let eff = if s.muted { 0.0 } else { s.volume };
                if let Some(v) = active.as_ref()
                    && let Some(sink) = v.audio_sink.as_ref()
                {
                    sink.set_volume(eff);
                }
            }
            Ok(VideoCmd::Stop) => {
                active = None;
                let mut s = shared.lock().unwrap();
                s.playing = false;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        if let Some(v) = active.as_mut()
            && v.playing
            && !v.eof
        {
            pump_audio(v);
            let target_pts = v.play_origin_pts + v.play_origin_wall.elapsed();
            if target_pts >= v.last_pts {
                if let Some((pts, frame)) = read_next_video_frame(v) {
                    let mut s = shared.lock().unwrap();
                    s.position = pts;
                    s.frame = Some(frame);
                } else {
                    v.playing = false;
                    let mut s = shared.lock().unwrap();
                    s.playing = false;
                    s.position = v.duration;
                }
            }
        }
    }

    drop(active);
    unsafe {
        let _ = MFShutdown();
        CoUninitialize();
    }
}

#[cfg(target_os = "macos")]
fn worker_loop(rx: mpsc::Receiver<VideoCmd>, shared: Arc<Mutex<VideoShared>>) {
    use std::{ffi::CString, os::raw::c_void, time::Instant};

    use image::{Frame, ImageBuffer, Rgba};
    use rodio::{OutputStream, Sink, buffer::SamplesBuffer};
    use smallvec::smallvec;

    unsafe extern "C" {
        fn plumo_av_open(
            path: *const std::os::raw::c_char,
            out_w: *mut u32,
            out_h: *mut u32,
            out_duration: *mut f64,
            out_audio_ch: *mut u32,
            out_audio_rate: *mut u32,
        ) -> *mut c_void;
        fn plumo_av_seek(ptr: *mut c_void, target_sec: f64) -> i32;
        fn plumo_av_read_video(
            ptr: *mut c_void,
            out_bgra: *mut u8,
            cap: usize,
            out_pts: *mut f64,
        ) -> i32;
        fn plumo_av_read_audio(ptr: *mut c_void, out_pcm: *mut f32, max_floats: usize) -> usize;
        fn plumo_av_close(ptr: *mut c_void);
    }

    struct ActiveMacVideo {
        path: PathBuf,
        handle: *mut c_void,
        width: u32,
        height: u32,
        duration: Duration,
        audio_channels: u16,
        audio_rate: u32,
        _audio_stream: Option<OutputStream>,
        audio_sink: Option<Sink>,
        playing: bool,
        play_origin_wall: Instant,
        play_origin_pts: Duration,
        last_pts: Duration,
        eof: bool,
    }

    impl Drop for ActiveMacVideo {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe { plumo_av_close(self.handle) };
                self.handle = std::ptr::null_mut();
            }
        }
    }

    fn open_av(path: &Path, volume: f32) -> Result<ActiveMacVideo, String> {
        let cpath = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| "视频路径包含无效字符".to_string())?;
        let (mut w, mut h, mut dur, mut ch, mut rate) = (0u32, 0u32, 0.0f64, 0u32, 0u32);
        let handle =
            unsafe { plumo_av_open(cpath.as_ptr(), &mut w, &mut h, &mut dur, &mut ch, &mut rate) };
        if handle.is_null() || w == 0 || h == 0 {
            return Err("AVFoundation 无法打开该视频".into());
        }
        let (mut audio_stream, mut audio_sink) = (None, None);
        if ch > 0 && rate > 0 {
            if let Ok((stream, out_handle)) = OutputStream::try_default()
                && let Ok(sink) = Sink::try_new(&out_handle)
            {
                sink.set_volume(volume);
                sink.play();
                audio_stream = Some(stream);
                audio_sink = Some(sink);
            }
        }
        Ok(ActiveMacVideo {
            path: path.to_path_buf(),
            handle,
            width: w,
            height: h,
            duration: Duration::from_secs_f64(dur.max(0.0)),
            audio_channels: ch as u16,
            audio_rate: rate,
            _audio_stream: audio_stream,
            audio_sink,
            playing: true,
            play_origin_wall: Instant::now(),
            play_origin_pts: Duration::ZERO,
            last_pts: Duration::ZERO,
            eof: false,
        })
    }

    fn pump_audio(v: &mut ActiveMacVideo) {
        let Some(sink) = v.audio_sink.as_ref() else {
            return;
        };
        let mut pcm = vec![0.0f32; 8192];
        while sink.len() < 4 {
            let n = unsafe { plumo_av_read_audio(v.handle, pcm.as_mut_ptr(), pcm.len()) };
            if n == 0 {
                break;
            }
            sink.append(SamplesBuffer::new(
                v.audio_channels,
                v.audio_rate,
                pcm[..n].to_vec(),
            ));
        }
    }

    fn read_frame(v: &mut ActiveMacVideo) -> Option<(Duration, Arc<RenderImage>)> {
        let cap = (v.width as usize) * (v.height as usize) * 4;
        let mut buf = vec![0u8; cap];
        let mut pts = 0.0f64;
        let ok = unsafe { plumo_av_read_video(v.handle, buf.as_mut_ptr(), cap, &mut pts) };
        if ok == 0 {
            v.eof = true;
            return None;
        }
        let d = Duration::from_secs_f64(pts.max(0.0));
        v.last_pts = d;
        ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(v.width, v.height, buf)
            .map(|ib| (d, Arc::new(RenderImage::new(smallvec![Frame::new(ib)]))))
    }

    let mut active: Option<ActiveMacVideo> = None;
    loop {
        let wait = if active.as_ref().is_some_and(|v| v.playing && !v.eof) {
            Duration::from_millis(8)
        } else {
            Duration::from_millis(60)
        };
        match rx.recv_timeout(wait) {
            Ok(VideoCmd::Toggle(path)) => {
                let (vol, muted) = {
                    let s = shared.lock().unwrap();
                    (s.volume, s.muted)
                };
                let eff = if muted { 0.0 } else { vol };
                if let Some(v) = active.as_mut()
                    && v.path == path
                {
                    if v.eof {
                        unsafe { plumo_av_seek(v.handle, 0.0) };
                        v.eof = false;
                        v.last_pts = Duration::ZERO;
                        v.play_origin_pts = Duration::ZERO;
                        v.play_origin_wall = Instant::now();
                        v.playing = true;
                        if let Some(sink) = v.audio_sink.as_ref() {
                            sink.clear();
                            sink.play();
                        }
                    } else if v.playing {
                        v.playing = false;
                        if let Some(sink) = v.audio_sink.as_ref() {
                            sink.pause();
                        }
                    } else {
                        v.playing = true;
                        v.play_origin_pts = v.last_pts;
                        v.play_origin_wall = Instant::now();
                        if let Some(sink) = v.audio_sink.as_ref() {
                            sink.play();
                        }
                    }
                    shared.lock().unwrap().playing = v.playing;
                } else {
                    match open_av(&path, eff) {
                        Ok(mut v) => {
                            let first = read_frame(&mut v);
                            pump_audio(&mut v);
                            let mut s = shared.lock().unwrap();
                            s.path = Some(path);
                            s.playing = true;
                            s.duration = v.duration;
                            s.position = first.as_ref().map(|(p, _)| *p).unwrap_or(Duration::ZERO);
                            s.frame = first.map(|(_, f)| f);
                            s.error = None;
                            active = Some(v);
                        }
                        Err(err) => {
                            let mut s = shared.lock().unwrap();
                            s.playing = false;
                            s.error = Some(err);
                        }
                    }
                }
            }
            Ok(VideoCmd::Seek(path, ratio)) => {
                let (vol, muted) = {
                    let s = shared.lock().unwrap();
                    (s.volume, s.muted)
                };
                let eff = if muted { 0.0 } else { vol };
                if active.as_ref().is_none_or(|v| v.path != path)
                    && let Ok(v) = open_av(&path, eff)
                {
                    active = Some(v);
                }
                if let Some(v) = active.as_mut() {
                    let target = Duration::from_secs_f32(v.duration.as_secs_f32() * ratio);
                    unsafe { plumo_av_seek(v.handle, target.as_secs_f64()) };
                    v.eof = false;
                    v.last_pts = target;
                    v.play_origin_pts = target;
                    v.play_origin_wall = Instant::now();
                    if let Some(sink) = v.audio_sink.as_ref() {
                        sink.clear();
                        if v.playing {
                            sink.play();
                        }
                    }
                    let frame = read_frame(v);
                    if v.playing {
                        pump_audio(v);
                    }
                    let mut s = shared.lock().unwrap();
                    s.path = Some(v.path.clone());
                    s.duration = v.duration;
                    s.position = target;
                    if let Some((_, f)) = frame {
                        s.frame = Some(f);
                    }
                    s.playing = v.playing;
                }
            }
            Ok(VideoCmd::SetVolume(vol)) => {
                let mut s = shared.lock().unwrap();
                s.volume = vol;
                s.muted = vol <= 0.001;
                if let Some(v) = active.as_ref()
                    && let Some(sink) = v.audio_sink.as_ref()
                {
                    sink.set_volume(vol);
                }
            }
            Ok(VideoCmd::ToggleMute) => {
                let mut s = shared.lock().unwrap();
                s.muted = !s.muted;
                let eff = if s.muted { 0.0 } else { s.volume };
                if let Some(v) = active.as_ref()
                    && let Some(sink) = v.audio_sink.as_ref()
                {
                    sink.set_volume(eff);
                }
            }
            Ok(VideoCmd::Stop) => {
                active = None;
                shared.lock().unwrap().playing = false;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        if let Some(v) = active.as_mut()
            && v.playing
            && !v.eof
        {
            pump_audio(v);
            let target_pts = v.play_origin_pts + v.play_origin_wall.elapsed();
            if target_pts >= v.last_pts {
                if let Some((pts, frame)) = read_frame(v) {
                    let mut s = shared.lock().unwrap();
                    s.position = pts;
                    s.frame = Some(frame);
                } else {
                    v.playing = false;
                    let mut s = shared.lock().unwrap();
                    s.playing = false;
                    s.position = v.duration;
                }
            }
        }
    }
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn worker_loop(rx: mpsc::Receiver<VideoCmd>, shared: Arc<Mutex<VideoShared>>) {
    use std::{
        io::Read,
        process::{Child, Command, Stdio},
        time::Instant,
    };

    use image::{Frame, ImageBuffer, Rgba};
    use smallvec::smallvec;

    struct ActiveLinuxVideo {
        path: PathBuf,
        child: Child,
        width: u32,
        height: u32,
        fps: f64,
        duration: Duration,
        playing: bool,
        start_pts: Duration,
        origin_wall: Instant,
        frame_idx: u64,
        eof: bool,
    }

    impl Drop for ActiveLinuxVideo {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn probe_linux(path: &Path) -> Result<(u32, u32, f64, Duration), String> {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=width,height,r_frame_rate:format=duration",
                "-of",
                "default=noprint_wrappers=1:nokey=1",
            ])
            .arg(path)
            .output()
            .map_err(|_| "Linux 页内视频播放需要系统安装 ffmpeg/ffprobe".to_string())?;
        if !out.status.success() {
            return Err("ffprobe 解析视频失败".into());
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.len() < 4 {
            return Err("无法读取视频元数据".into());
        }
        let w: u32 = lines[0].parse().unwrap_or(640);
        let h: u32 = lines[1].parse().unwrap_or(360);
        let fps = if let Some((a, b)) = lines[2].split_once('/') {
            let n: f64 = a.parse().unwrap_or(24.0);
            let d: f64 = b.parse().unwrap_or(1.0);
            if d > 0.0 {
                (n / d).clamp(1.0, 60.0)
            } else {
                24.0
            }
        } else {
            lines[2].parse().unwrap_or(24.0)
        };
        let dur_sec: f64 = lines[3].parse().unwrap_or(0.0);
        Ok((
            w.min(1280),
            h.min(720),
            fps,
            Duration::from_secs_f64(dur_sec.max(0.0)),
        ))
    }

    fn spawn_linux(path: &Path, start: Duration) -> Result<ActiveLinuxVideo, String> {
        let (w, h, fps, duration) = probe_linux(path)?;
        let scale = format!("scale={w}:{h}");
        let child = Command::new("ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-ss",
                &format!("{:.3}", start.as_secs_f64()),
                "-i",
            ])
            .arg(path)
            .args(["-vf", &scale, "-f", "rawvideo", "-pix_fmt", "bgra", "-"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Linux 页内视频播放需要系统安装 ffmpeg".to_string())?;
        Ok(ActiveLinuxVideo {
            path: path.to_path_buf(),
            child,
            width: w,
            height: h,
            fps,
            duration,
            playing: true,
            start_pts: start,
            origin_wall: Instant::now(),
            frame_idx: 0,
            eof: false,
        })
    }

    fn read_linux_frame(v: &mut ActiveLinuxVideo) -> Option<(Duration, Arc<RenderImage>)> {
        let stdout = v.child.stdout.as_mut()?;
        let cap = (v.width as usize) * (v.height as usize) * 4;
        let mut buf = vec![0u8; cap];
        if stdout.read_exact(&mut buf).is_err() {
            v.eof = true;
            return None;
        }
        v.frame_idx += 1;
        let pts = v.start_pts + Duration::from_secs_f64(v.frame_idx as f64 / v.fps);
        ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(v.width, v.height, buf)
            .map(|ib| (pts, Arc::new(RenderImage::new(smallvec![Frame::new(ib)]))))
    }

    let mut active: Option<ActiveLinuxVideo> = None;
    loop {
        let wait = if active.as_ref().is_some_and(|v| v.playing && !v.eof) {
            Duration::from_millis(12)
        } else {
            Duration::from_millis(60)
        };
        match rx.recv_timeout(wait) {
            Ok(VideoCmd::Toggle(path)) => {
                if let Some(v) = active.as_mut()
                    && v.path == path
                    && !v.eof
                {
                    v.playing = !v.playing;
                    if v.playing {
                        v.start_pts = shared.lock().unwrap().position;
                        v.origin_wall = Instant::now();
                        v.frame_idx = 0;
                    }
                    shared.lock().unwrap().playing = v.playing;
                } else {
                    match spawn_linux(&path, Duration::ZERO) {
                        Ok(mut v) => {
                            let first = read_linux_frame(&mut v);
                            let mut s = shared.lock().unwrap();
                            s.path = Some(path);
                            s.playing = true;
                            s.duration = v.duration;
                            s.position = first.as_ref().map(|(p, _)| *p).unwrap_or(Duration::ZERO);
                            s.frame = first.map(|(_, f)| f);
                            s.error = None;
                            active = Some(v);
                        }
                        Err(err) => {
                            let mut s = shared.lock().unwrap();
                            s.playing = false;
                            s.error = Some(err);
                        }
                    }
                }
            }
            Ok(VideoCmd::Seek(path, ratio)) => {
                let dur = active
                    .as_ref()
                    .filter(|v| v.path == path)
                    .map(|v| v.duration)
                    .or_else(|| probe_linux(&path).ok().map(|x| x.3))
                    .unwrap_or(Duration::ZERO);
                let target = Duration::from_secs_f32(dur.as_secs_f32() * ratio);
                if let Ok(mut v) = spawn_linux(&path, target) {
                    let first = read_linux_frame(&mut v);
                    let mut s = shared.lock().unwrap();
                    s.path = Some(path);
                    s.duration = v.duration;
                    s.position = target;
                    s.frame = first.map(|(_, f)| f);
                    s.playing = true;
                    s.error = None;
                    active = Some(v);
                }
            }
            Ok(VideoCmd::SetVolume(vol)) => {
                let mut s = shared.lock().unwrap();
                s.volume = vol;
                s.muted = vol <= 0.001;
            }
            Ok(VideoCmd::ToggleMute) => {
                let mut s = shared.lock().unwrap();
                s.muted = !s.muted;
            }
            Ok(VideoCmd::Stop) => {
                active = None;
                shared.lock().unwrap().playing = false;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        if let Some(v) = active.as_mut()
            && v.playing
            && !v.eof
        {
            let due = v.start_pts + v.origin_wall.elapsed();
            let cur = v.start_pts + Duration::from_secs_f64(v.frame_idx as f64 / v.fps);
            if due >= cur {
                if let Some((pts, frame)) = read_linux_frame(v) {
                    let mut s = shared.lock().unwrap();
                    s.position = pts;
                    s.frame = Some(frame);
                } else {
                    v.playing = false;
                    let mut s = shared.lock().unwrap();
                    s.playing = false;
                    s.position = v.duration;
                }
            }
        }
    }
}
