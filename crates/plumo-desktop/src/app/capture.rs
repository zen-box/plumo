//! Explicit microphone capture. The worker owns the stream and drains queued audio on stop.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::{
    fs::File,
    io::BufWriter,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const BLOCK: usize = 1024;
const QUEUE: usize = 128;
const CHECKPOINT: Duration = Duration::from_secs(1);
const MAX_FRAMES: u32 = (u32::MAX - 36) / 2; // RIFF size includes 36 bytes before PCM.

struct Block {
    samples: [i16; BLOCK],
    len: usize,
}

#[derive(Default)]
struct State {
    paused: AtomicBool,
    stop: AtomicBool,
    frames: AtomicU32,
    peak: AtomicU32,
    error: OnceLock<String>,
}

struct Input {
    state: Arc<State>,
    tx: SyncSender<Block>,
}

impl Input {
    fn push<T: cpal::Sample>(&self, data: &[T], channels: usize)
    where
        f32: cpal::FromSample<T>,
    {
        let state = &self.state;
        for chunk in data.chunks(BLOCK * channels) {
            if state.stop.load(Relaxed) || state.paused.load(Relaxed) || state.error.get().is_some()
            {
                return;
            }
            let mut block = Block {
                samples: [0; BLOCK],
                len: chunk.len() / channels,
            };
            let mut peak = 0u16;
            for (out, frame) in block.samples.iter_mut().zip(chunk.chunks_exact(channels)) {
                let sample =
                    frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / channels as f32;
                *out = (sample.clamp(-1.0, 1.0) * 32768.0) as i16;
                peak = peak.max(out.unsigned_abs());
            }
            let len = block.len;
            if self.tx.try_send(block).is_err() {
                state
                    .error
                    .get_or_init(|| "录音写入队列已满或关闭，已停止录音".into());
                return;
            }
            state.frames.fetch_add(len as u32, Relaxed);
            state.peak.store(peak.into(), Relaxed);
        }
    }

    fn open<T: cpal::SizedSample>(
        self,
        device: &cpal::Device,
        config: &cpal::StreamConfig,
    ) -> Result<cpal::Stream, String>
    where
        f32: cpal::FromSample<T>,
    {
        let state = self.state.clone();
        let channels = config.channels as usize;
        let stream = device
            .build_input_stream(
                config,
                move |data: &[T], _| self.push(data, channels),
                move |e| {
                    let _ = state.error.set(format!("麦克风输入中断：{e}"));
                },
                None,
            )
            .map_err(|e| format!("无法打开麦克风，请检查录音权限：{e}"))?;
        stream.play().map_err(|e| format!("无法启动录音：{e}"))?;
        Ok(stream)
    }
}

pub(super) struct Capture {
    state: Arc<State>,
    rate: u32,
    path: PathBuf,
    worker: Option<JoinHandle<()>>,
}

impl Capture {
    pub(super) fn start(root: &Path) -> Result<Self, String> {
        let device = cpal::default_host()
            .default_input_device()
            .ok_or("找不到默认麦克风")?;
        let supported = device
            .default_input_config()
            .map_err(|e| format!("无法读取麦克风配置：{e}"))?;
        let config = supported.config();
        if config.channels == 0 || config.sample_rate.0 == 0 || config.sample_rate.0 > u32::MAX / 2
        {
            return Err("麦克风配置无效".into());
        }
        use cpal::SampleFormat::*;
        Self::begin(root, config.sample_rate.0, move |input| {
            match supported.sample_format() {
                I8 => input.open::<i8>(&device, &config),
                I16 => input.open::<i16>(&device, &config),
                I32 => input.open::<i32>(&device, &config),
                I64 => input.open::<i64>(&device, &config),
                U8 => input.open::<u8>(&device, &config),
                U16 => input.open::<u16>(&device, &config),
                U32 => input.open::<u32>(&device, &config),
                U64 => input.open::<u64>(&device, &config),
                F32 => input.open::<f32>(&device, &config),
                F64 => input.open::<f64>(&device, &config),
                format => Err(format!("不支持的麦克风格式：{format}")),
            }
        })
    }

    fn begin<S>(
        root: &Path,
        rate: u32,
        open: impl FnOnce(Input) -> Result<S, String> + Send + 'static,
    ) -> Result<Self, String> {
        let (path, file) = storage::create(root)?;
        let state = Arc::new(State::default());
        let shared = state.clone();
        let (ready, wait) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("plumo-capture".into())
            .spawn(move || {
                let result = record(file, rate, &shared, open, ready);
                if let Err(e) = result {
                    let _ = shared.error.set(e);
                }
            })
            .map_err(|e| {
                storage::remove(&path);
                format!("无法启动录音线程：{e}")
            })?;
        let mut capture = Self {
            state,
            rate,
            path,
            worker: Some(worker),
        };
        if wait.recv().is_err() {
            capture.stop();
            storage::remove(&capture.path);
            return Err(capture.error().unwrap_or_else(|| "无法启动录音".into()));
        }
        Ok(capture)
    }

    pub(super) fn paused(&self) -> bool {
        self.state.paused.load(Relaxed)
    }

    pub(super) fn toggle(&mut self) {
        self.state.peak.store(0, Relaxed);
        self.state.paused.fetch_xor(true, Relaxed);
    }

    pub(super) fn seconds(&self) -> u64 {
        u64::from(self.state.frames.load(Relaxed) / self.rate)
    }

    pub(super) fn level(&self) -> f32 {
        if self.paused() || self.state.error.get().is_some() {
            return 0.0;
        }
        self.state.peak.load(Relaxed) as f32 / 32768.0
    }

    pub(super) fn error(&self) -> Option<String> {
        self.state.error.get().cloned().or_else(|| {
            self.worker
                .as_ref()
                .filter(|w| w.is_finished())
                .map(|_| "录音线程意外停止".into())
        })
    }

    fn stop(&mut self) {
        self.state.stop.store(true, Relaxed);
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            let _ = self.state.error.set("录音线程异常退出".into());
        }
    }

    pub(super) fn finish(mut self) -> Result<PathBuf, String> {
        self.stop();
        if let Some(e) = self.error() {
            return Err(e);
        }
        if self.state.frames.load(Relaxed) == 0 {
            storage::remove(&self.path);
            return Err("未录到音频".into());
        }
        storage::validate(&self.path)?;
        Ok(self.path.clone())
    }

    pub(super) fn cancel(mut self) {
        self.stop();
        storage::remove(&self.path);
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn remove_saved(path: &Path) -> Result<(), String> {
    storage::remove_checked(path)
}

pub(super) fn recover_latest(root: &Path) -> Result<PathBuf, String> {
    storage::latest(root)
}

fn record<S>(
    file: File,
    rate: u32,
    state: &Arc<State>,
    open: impl FnOnce(Input) -> Result<S, String>,
    ready: SyncSender<()>,
) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(BufWriter::new(&file), spec).map_err(write_error)?;
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    let stream = open(Input {
        state: state.clone(),
        tx,
    })?;
    ready.send(()).map_err(|_| "录音已取消")?;
    let mut checkpoint = Instant::now();
    let mut dirty = false;
    while !state.stop.load(Relaxed) && state.error.get().is_none() {
        match rx.recv_timeout(Duration::from_millis(40)) {
            Ok(block) => {
                append(&mut writer, block)?;
                dirty = true;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("麦克风输入已关闭".into()),
        }
        if dirty && checkpoint.elapsed() >= CHECKPOINT {
            writer.flush().map_err(write_error)?;
            file.sync_all().map_err(write_error)?;
            dirty = false;
            checkpoint = Instant::now();
        }
    }
    drop(stream);
    for block in rx.try_iter() {
        append(&mut writer, block)?;
    }
    writer.finalize().map_err(write_error)?;
    file.sync_all().map_err(write_error)
}

fn append(writer: &mut hound::WavWriter<BufWriter<&File>>, block: Block) -> Result<(), String> {
    if writer.len() + block.len as u32 > MAX_FRAMES {
        return Err("录音达到 WAV 大小上限".into());
    }
    for &sample in &block.samples[..block.len] {
        writer.write_sample(sample).map_err(write_error)?;
    }
    Ok(())
}

fn write_error(e: impl std::fmt::Display) -> String {
    format!("录音写入失败：{e}")
}

mod storage {
    use super::*;
    use std::{
        fs::{self, Metadata, OpenOptions},
        io::{ErrorKind, Read},
        time::SystemTime,
    };

    fn err(e: impl std::fmt::Display) -> String {
        format!("无法访问录音文件：{e}")
    }

    fn linked(meta: &Metadata) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                // FILE_ATTRIBUTE_REPARSE_POINT
                return true;
            }
        }
        meta.is_symlink()
    }

    fn directory(root: &Path, create: bool) -> Result<PathBuf, String> {
        let mut dir = root.to_owned();
        for name in ["", ".plumo", "recordings"] {
            if !name.is_empty() {
                dir.push(name);
                if create
                    && let Err(e) = fs::create_dir(&dir)
                    && e.kind() != ErrorKind::AlreadyExists
                {
                    return Err(err(e));
                }
            }
            let meta = fs::symlink_metadata(&dir).map_err(err)?;
            if !meta.is_dir() || linked(&meta) {
                return Err("录音目录无效或包含链接".into());
            }
        }
        Ok(dir)
    }

    pub(super) fn create(root: &Path) -> Result<(PathBuf, File), String> {
        let dir = directory(root, true)?;
        let path = dir.join(format!("capture-{:032x}.wav", rand::random::<u128>()));
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(&path).map_err(err)?;
        if let Err(e) = file.try_lock() {
            drop(file);
            remove(&path);
            return Err(err(e));
        }
        Ok((path, file))
    }

    fn check_path(path: &Path) -> Result<Metadata, String> {
        let root = path.ancestors().nth(3).ok_or("录音路径无效")?;
        if path.parent() != Some(directory(root, false)?.as_path()) {
            return Err("录音目录已更改".into());
        }
        let meta = fs::symlink_metadata(path).map_err(err)?;
        if !meta.is_file() || linked(&meta) {
            return Err("录音文件无效或包含链接".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 {
                return Err("录音文件包含硬链接".into());
            }
        }
        Ok(meta)
    }

    pub(super) fn remove(path: &Path) {
        let _ = remove_checked(path);
    }

    pub(super) fn remove_checked(path: &Path) -> Result<(), String> {
        check_path(path)?;
        fs::remove_file(path).map_err(err)
    }

    // Read only the fixed PCM header emitted by our writer. Uncommitted bytes after
    // the last data chunk are harmless and must not be interpreted as more samples.
    pub(super) fn validate(path: &Path) -> Result<SystemTime, String> {
        let meta = check_path(path)?;
        let mut file = File::open(path).map_err(err)?;
        file.try_lock_shared().map_err(err)?;
        let mut header = [0; 44];
        file.read_exact(&mut header).map_err(err)?;
        let word = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
        let rate = word(24);
        let bytes = word(40);
        if &header[..4] != b"RIFF"
            || &header[8..16] != b"WAVEfmt "
            || word(16) != 16
            || word(20) != 0x00010001
            || rate == 0
            || rate.checked_mul(2) != Some(word(28))
            || word(32) != 0x00100002
            || &header[36..40] != b"data"
            || bytes == 0
            || bytes % 2 != 0
            || bytes.checked_add(36) != Some(word(4))
            || u64::from(bytes) + 44 > meta.len()
            || meta.len() > u64::from(u32::MAX) + 8
        {
            return Err("录音不完整或 WAV 格式无效".into());
        }
        meta.modified().map_err(err)
    }

    pub(super) fn latest(root: &Path) -> Result<PathBuf, String> {
        let dir = directory(root, false)?;
        let mut best: Option<(SystemTime, PathBuf)> = None;
        for item in fs::read_dir(dir).map_err(err)? {
            let path = item.map_err(err)?.path();
            let Some(id) = path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("capture-"))
                .and_then(|s| s.strip_suffix(".wav"))
            else {
                continue;
            };
            if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            if let Ok(time) = validate(&path) {
                let candidate = (time, path);
                if best.as_ref().is_none_or(|old| &candidate > old) {
                    best = Some(candidate);
                }
            }
        }
        best.map(|(_, path)| path)
            .ok_or_else(|| "没有可恢复的录音".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    struct Root(PathBuf);

    impl Root {
        fn new() -> Self {
            let dir =
                std::env::temp_dir().join(format!("plumo-capture-{:032x}", rand::random::<u128>()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        // Keep a sender alive on the worker as CPAL would. No device enumeration.
        fn capture(&self) -> (Capture, Input) {
            let (tx, rx) = mpsc::sync_channel(1);
            let capture = Capture::begin(&self.0, 8000, move |input| {
                let keep = input.tx.clone();
                tx.send(input).unwrap();
                Ok(keep)
            })
            .unwrap();
            (capture, rx.recv().unwrap())
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn mix_pause_and_drain() {
        let root = Root::new();
        let (mut capture, input) = root.capture();
        input.push(&[0.5_f32; 16000], 2);
        assert_eq!(capture.seconds(), 1);
        assert_eq!(capture.level(), 0.5);
        capture.toggle();
        assert!(capture.paused());
        input.push(&[1_i16; 8000], 1);
        assert_eq!(capture.seconds(), 1);
        assert_eq!(capture.level(), 0.0);
        capture.toggle();
        input.push(&[1.0_f32, -1.0, -2.0, -2.0, 1.0, 1.0], 2);
        assert_eq!(capture.level(), 1.0);
        assert!(capture.error().is_none());
        let path = capture.finish().unwrap();
        assert_eq!(path.parent().unwrap(), root.0.join(".plumo/recordings"));
        let mut wav = hound::WavReader::open(path).unwrap();
        assert_eq!(wav.spec().sample_rate, 8000);
        assert_eq!(wav.duration(), 8003);
        let samples: Vec<i16> = wav.samples().map(Result::unwrap).collect();
        assert!(samples[..8000].iter().all(|&x| x == 16384));
        assert_eq!(samples[8000..], [0, i16::MIN, i16::MAX]);
    }

    #[test]
    fn failed_start_empty_finish_and_cancel_leave_no_file() {
        let root = Root::new();
        let result = Capture::begin::<()>(&root.0, 8000, |_| Err("synthetic".into()));
        assert!(matches!(result, Err(e) if e == "synthetic"));
        let (empty, _) = root.capture();
        assert!(empty.finish().is_err());
        let (capture, input) = root.capture();
        input.push(&[123_i16], 1);
        capture.cancel();
        assert_eq!(
            fs::read_dir(root.0.join(".plumo/recordings"))
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn drop_preserves_latest_and_recovery_skips_active_and_truncated() {
        let root = Root::new();
        let (first, input) = root.capture();
        input.push(&[1_i16], 1);
        let old = first.finish().unwrap();
        File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000))
            .unwrap();
        let (second, input) = root.capture();
        let path = second.path.clone();
        assert_ne!(path, old);
        input.push(&[2_i16], 1);
        drop(second);
        let lock = File::options().write(true).open(&path).unwrap();
        lock.try_lock().unwrap();
        assert_eq!(recover_latest(&root.0).unwrap(), old);
        drop(lock);
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&[4, 0])
            .unwrap();
        assert_eq!(recover_latest(&root.0).unwrap(), path);
        assert_eq!(hound::WavReader::open(&path).unwrap().duration(), 1);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(45)
            .unwrap();
        assert_eq!(recover_latest(&root.0).unwrap(), old);
        let (cancelled, _) = root.capture();
        cancelled.cancel();
        assert!(old.exists() && path.exists());
    }

    #[test]
    fn paused_audio_reaches_checkpoint_before_stop() {
        let root = Root::new();
        let (mut capture, input) = root.capture();
        input.push(&[42_i16; 100], 1);
        capture.toggle();
        let deadline = Instant::now() + Duration::from_secs(5);
        while fs::metadata(&capture.path).unwrap().len() < 244 {
            assert!(Instant::now() < deadline, "checkpoint timeout");
            thread::sleep(Duration::from_millis(30));
        }
        assert!(recover_latest(&root.0).is_err());
        drop(capture);
        assert!(recover_latest(&root.0).is_ok());
    }

    #[test]
    fn full_queue_is_reported_without_waiting() {
        let (tx, _rx) = mpsc::sync_channel(1);
        let input = Input {
            tx,
            state: Arc::default(),
        };
        input.push(&[0_i16; BLOCK + 1], 1);
        assert!(input.state.error.get().is_some());
        assert_eq!(input.state.frames.load(Relaxed), BLOCK as u32);
    }

    #[test]
    fn refuses_redirected_storage() {
        let root = Root::new();
        let other = Root::new();
        let link = root.0.join(".plumo");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other.0, &link).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_dir(&other.0, &link) {
            // Unprivileged Windows hosts may disallow creating symlinks.
            assert_eq!(e.raw_os_error(), Some(1314));
            fs::write(&link, b"not a directory").unwrap();
        }
        assert!(storage::create(&root.0).is_err());
        assert!(recover_latest(&root.0).is_err());
        assert!(!other.0.join("recordings").exists());
    }
}
