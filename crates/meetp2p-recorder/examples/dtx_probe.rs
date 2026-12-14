//! Compares recording settings on one input and prints per-segment bitrates.
//!
//!   dtx_probe                          synthetic 60 s: silence / -55 dBFS noise / TTS speech
//!                                      (needs speech-16k.pcm in $RECORDER_SPIKE_OUT)
//!   dtx_probe --input mic.wav [--split 20]
//!                                      a 16 kHz recording; segments split at the given seconds
//!
//! Each variant's .opus is written next to the input so it can be listened to.

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::fs::{self, File};
    use std::io::BufWriter;
    use std::path::PathBuf;

    use meetp2p_recorder::{
        FRAME_SAMPLES, Frame, GateConfig, OpusConfig, SAMPLE_RATE, TrackConfig, TrackRecorder,
        opus_version,
    };

    let mut args = std::env::args().skip(1);
    let mut input: Option<PathBuf> = None;
    let mut split: Option<Vec<f64>> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input = Some(args.next().ok_or("--input needs a path")?.into()),
            "--split" => {
                let list = args.next().ok_or("--split needs seconds, e.g. 20,40")?;
                split = Some(list.split(',').map(str::parse).collect::<Result<_, _>>()?);
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }

    let (samples, out, stem, split, labels) = match input {
        Some(path) => {
            let samples = read_wav_16k_mono(&path)?;
            let out = path.parent().map(PathBuf::from).unwrap_or_default();
            let stem = path.file_stem().ok_or("input has no file name")?.to_string_lossy().into_owned();
            let split = split.unwrap_or_else(|| vec![20.0]);
            let labels = if split == [20.0] {
                vec!["安靜(0-20s)".to_owned(), "說話(20s-)".to_owned()]
            } else {
                segment_labels(&split)
            };
            (samples, out, stem, split, labels)
        }
        None => {
            let out = std::env::var_os("RECORDER_SPIKE_OUT")
                .map(PathBuf::from)
                .ok_or("set RECORDER_SPIKE_OUT to a directory with speech-16k.pcm, or pass --input")?;
            let (samples, labels) = synthetic(&out)?;
            (samples, out, "synthetic".to_owned(), vec![20.0, 40.0], labels)
        }
    };

    let frames: Vec<Frame> = samples
        .chunks(FRAME_SAMPLES)
        .map(|chunk| {
            let mut frame = [0; FRAME_SAMPLES];
            frame[..chunk.len()].copy_from_slice(chunk);
            frame
        })
        .collect();
    let seconds = frames.len() as f64 * FRAME_SAMPLES as f64 / SAMPLE_RATE as f64;
    let bounds: Vec<usize> = std::iter::once(0)
        .chain(split.iter().map(|s| ((s * 50.0) as usize).min(frames.len())))
        .chain(std::iter::once(frames.len()))
        .collect();

    let gate = |mode| Some(GateConfig { mode, ..GateConfig::default() });
    let variants: [(&str, TrackConfig); 5] = [
        ("24k DTX (第一輪)", TrackConfig { opus: OpusConfig { bitrate: 24_000, complexity: 10, dtx: true }, gate: None }),
        ("16k DTX", TrackConfig { opus: OpusConfig::default(), gate: None }),
        ("16k 閘門 模式1", TrackConfig { opus: OpusConfig::default(), gate: gate(1) }),
        ("16k 閘門 模式2", TrackConfig { opus: OpusConfig::default(), gate: gate(2) }),
        ("16k 閘門 模式3", TrackConfig { opus: OpusConfig::default(), gate: gate(3) }),
    ];

    println!("Opus: {}  輸入: {seconds:.1} 秒", opus_version().to_string_lossy());
    let header: Vec<String> = labels.iter().map(|l| format!("{l} kbps")).collect();
    println!("| 設定 | 檔案 KB | 每小時 MB | {} | 保留比例 | 檔名 |", header.join(" | "));
    println!("|---|---:|---:|{}---:|---|", "---:|".repeat(labels.len()));
    for (index, (name, config)) in variants.into_iter().enumerate() {
        let path = out.join(format!("{stem}.v{}.opus", index + 1));
        let mut recorder = TrackRecorder::new(BufWriter::new(File::create(&path)?), config)?;
        let mut per_frame = Vec::with_capacity(frames.len());
        for frame in &frames {
            per_frame.extend(recorder.push(frame)?);
        }
        let done = recorder.finish()?;
        per_frame.extend(done.tail);
        drop(done.writer);
        let file_bytes = fs::metadata(&path)?.len();

        let segment_kbps: Vec<String> = bounds
            .windows(2)
            .map(|w| {
                let bytes: usize = per_frame[w[0]..w[1]].iter().map(|e| e.payload_bytes).sum();
                let secs = (w[1] - w[0]) as f64 / 50.0;
                if secs > 0.0 { format!("{:.2}", bytes as f64 * 8.0 / secs / 1000.0) } else { "-".into() }
            })
            .collect();
        let kept = done.stats.kept_frames as f64 / done.stats.frames.max(1) as f64 * 100.0;
        let per_hour = file_bytes as f64 / seconds * 3600.0 / 1e6;
        println!(
            "| {name} | {:.1} | {per_hour:.1} | {} | {kept:.0}% | {} |",
            file_bytes as f64 / 1000.0,
            segment_kbps.join(" | "),
            path.file_name().unwrap().to_string_lossy(),
        );
    }
    println!("檔案 KB 含 Ogg 封裝；各段 kbps 只算 Opus 封包。保留比例 = 閘門判定為說話（含前後保留）的比例。");
    Ok(())
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn segment_labels(split: &[f64]) -> Vec<String> {
    let mut edges = vec!["0".to_owned()];
    edges.extend(split.iter().map(|s| format!("{s}")));
    edges.push(String::new());
    edges.windows(2).map(|w| format!("{}-{}s", w[0], w[1])).collect()
}

/// 60 s: 20 s digital silence, 20 s of -55 dBFS white noise, 20 s of TTS speech.
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn synthetic(out: &std::path::Path) -> Result<(Vec<i16>, Vec<String>), Box<dyn std::error::Error>> {
    use meetp2p_recorder::SAMPLE_RATE;
    const SEGMENT: usize = SAMPLE_RATE * 20;
    let speech = std::fs::read(out.join("speech-16k.pcm"))?;
    if speech.len() != SEGMENT * 2 {
        return Err("expected 20 seconds of 16 kHz mono s16le speech in speech-16k.pcm".into());
    }
    let mut samples = vec![0i16; SEGMENT];
    let mut seed = 0x8b97_c123u32;
    samples.extend((0..SEGMENT).map(|_| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let uniform = f64::from(seed) / f64::from(u32::MAX) * 2.0 - 1.0;
        // Uniform noise has RMS = peak / sqrt(3). Target -55 dBFS RMS.
        (uniform * 32768.0 * 10f64.powf(-55.0 / 20.0) * 3f64.sqrt()).round() as i16
    }));
    samples.extend(speech.as_chunks::<2>().0.iter().map(|&s| i16::from_le_bytes(s)));
    let labels = ["無聲", "底噪-55dB", "語音"].map(String::from).to_vec();
    Ok((samples, labels))
}

/// Reads a 16 kHz WAV (16-bit PCM or 32-bit float, any channel count) as mono i16.
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn read_wav_16k_mono(path: &std::path::Path) -> Result<Vec<i16>, Box<dyn std::error::Error>> {
    let bytes = std::fs::read(path)?;
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let u16_at = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let (mut format, mut channels, mut rate, mut bits, mut data) = (0, 0, 0, 0, None);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let size = u32_at(at + 4) as usize;
        let body = at + 8;
        let end = (body + size).min(bytes.len());
        match &bytes[at..at + 4] {
            b"fmt " if size >= 16 => {
                format = u16_at(body);
                channels = u16_at(body + 2) as usize;
                rate = u32_at(body + 4);
                bits = u16_at(body + 14);
                if format == 0xFFFE && size >= 26 {
                    format = u16_at(body + 24); // WAVE_FORMAT_EXTENSIBLE sub-format.
                }
            }
            b"data" => data = Some(&bytes[body..end]),
            _ => {}
        }
        at = body + size + (size & 1);
    }
    let data = data.ok_or("no data chunk")?;
    if rate != 16_000 || channels == 0 {
        return Err(format!(
            "need 16 kHz audio, got {rate} Hz / {channels} ch; convert with: ffmpeg -i in.wav -ar 16000 -ac 1 out.wav"
        )
        .into());
    }
    let frame_values: Vec<f32> = match (format, bits) {
        (1, 16) => data.as_chunks::<2>().0.iter().map(|&s| f32::from(i16::from_le_bytes(s)) / 32768.0).collect(),
        (3, 32) => data.as_chunks::<4>().0.iter().map(|&s| f32::from_le_bytes(s)).collect(),
        _ => return Err(format!("unsupported WAV format {format} / {bits} bit").into()),
    };
    Ok(frame_values
        .chunks_exact(channels)
        .map(|c| (c.iter().sum::<f32>() / channels as f32 * 32767.0).clamp(-32768.0, 32767.0) as i16)
        .collect())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn main() {
    eprintln!("This example needs the desktop libwebrtc prebuilt.");
}
