use super::*;
use rodio::{Decoder, Source, source::UniformSourceIterator};
use std::{
    fs::File,
    io::{BufReader, Cursor},
};

pub(super) fn load(path: &Path, alive: &Weak<()>) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let info = file.metadata().map_err(|e| e.to_string())?;
    if !info.is_file() || info.len() > 256 * 1024 * 1024 {
        return Err("请选择不超过 256 MiB 的音频文件".into());
    }
    let source =
        Decoder::new(BufReader::new(file)).map_err(|_| "无法解码音频，请尝试 WAV 或 MP3")?;
    if source.channels() == 0 || source.sample_rate() == 0 {
        return Err("音频格式无效".into());
    }
    let mut out = Cursor::new(Vec::new());
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(&mut out, spec).map_err(|e| e.to_string())?;
    let mut count = 0;
    for sample in UniformSourceIterator::<_, i16>::new(source, 1, 16000) {
        if count >= 16000 * 3600 {
            return Err("每段音频最多 60 分钟".into());
        }
        if count % 16000 == 0 {
            check_alive(alive)?;
        }
        writer.write_sample(sample).map_err(|e| e.to_string())?;
        count += 1;
    }
    if count == 0 {
        return Err("音频为空".into());
    }
    writer.finalize().map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn synthesized_stereo_becomes_mono() {
        let path = std::env::temp_dir().join(format!("plumo-{}.wav", rand::random::<u64>()));
        let mut w = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 2,
                sample_rate: 48000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..9600 {
            w.write_sample(100i16).unwrap();
        }
        w.finalize().unwrap();
        let run = Arc::new(());
        let wav = load(&path, &Arc::downgrade(&run)).unwrap();
        std::fs::remove_file(path).unwrap();
        let r = hound::WavReader::new(Cursor::new(wav)).unwrap();
        assert_eq!(r.spec().channels, 1);
        assert_eq!(r.spec().sample_rate, 16000);
        assert!((1599..=1602).contains(&r.duration()));
    }
}
