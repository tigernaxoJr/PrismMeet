//! Simulates an hour-long meeting and prints how big its recording gets.
//!
//!   meeting_size <speech-16k.pcm> [minutes=60] [noise dBFS=-55] [separate=16] [people...]
//!
//! Everyone keeps the mic on and they take 20 s turns, so one person speaks at a time. Each
//! mic carries steady room noise at the given level; the speaker's mic also carries the speech
//! clip (16 kHz mono s16le, looped, e.g. from tools/recorder-bench/speech.ps1). As in the app,
//! the first `separate` people get a file each and the rest share one mixed file.

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use meetp2p_recorder::{FRAME_SAMPLES, Frame, TrackConfig, TrackRecorder};

    const TURN_FRAMES: usize = 1000; // 20 s.

    let args: Vec<String> = std::env::args().skip(1).collect();
    let speech_path = args.first().ok_or("usage: meeting_size <speech-16k.pcm> [minutes] [noise dBFS] [separate] [people...]")?;
    let minutes: usize = args.get(1).map_or(Ok(60), |s| s.parse())?;
    let noise_db: f64 = args.get(2).map_or(Ok(-55.0), |s| s.parse())?;
    let separate: usize = args.get(3).map_or(Ok(16), |s| s.parse())?;
    let people: Vec<usize> = if args.len() > 4 {
        args[4..].iter().map(|s| s.parse()).collect::<Result<_, _>>()?
    } else {
        vec![2, 5, 10, 16, 20, 30, 50]
    };

    let raw = std::fs::read(speech_path)?;
    let speech: Vec<Frame> = raw
        .as_chunks::<{ FRAME_SAMPLES * 2 }>()
        .0
        .iter()
        .map(|c| std::array::from_fn(|i| i16::from_le_bytes([c[2 * i], c[2 * i + 1]])))
        .collect();
    if speech.is_empty() {
        return Err("the speech clip is shorter than one frame".into());
    }
    let frames = minutes * 60 * 50;
    // Uniform noise in [-a, a] has an RMS of a / sqrt(3).
    let amplitude = 32768.0 * 10f64.powf(noise_db / 20.0) * 3f64.sqrt();

    println!("{minutes} min, mics on, 20 s turns, room noise {noise_db} dBFS, {separate} separate files");
    println!("| people | files | total MB | per separate file MB | mixed file MB | encoder ran |");
    println!("|---:|---:|---:|---:|---:|---:|");
    for &n in &people {
        // A track is either one person or the mix of people `separate..n`.
        let tracks: Vec<Vec<usize>> = (0..n.min(separate))
            .map(|p| vec![p])
            .chain((n > separate).then(|| (separate..n).collect()))
            .collect();
        let results: Vec<(usize, u64)> = std::thread::scope(|scope| {
            let handles: Vec<_> = tracks
                .iter()
                .enumerate()
                .map(|(index, members)| {
                    let speech = &speech;
                    scope.spawn(move || {
                        let mut recorder = TrackRecorder::new(Vec::new(), TrackConfig::default()).unwrap();
                        let mut seed = 0x9e37_79b9u32 ^ (index as u32 + 1).wrapping_mul(0x85eb_ca6b);
                        // Independent noise from several mics adds up in power.
                        let level = amplitude * (members.len() as f64).sqrt();
                        for f in 0..frames {
                            let speaker = (f / TURN_FRAMES) % n;
                            let voice = members.contains(&speaker).then(|| &speech[(f % TURN_FRAMES) % speech.len()]);
                            let frame: Frame = std::array::from_fn(|i| {
                                seed ^= seed << 13;
                                seed ^= seed >> 17;
                                seed ^= seed << 5;
                                let noise = (f64::from(seed) / f64::from(u32::MAX) * 2.0 - 1.0) * level;
                                let sample = noise + voice.map_or(0.0, |v| f64::from(v[i]));
                                sample.clamp(-32768.0, 32767.0) as i16
                            });
                            recorder.push(&frame).unwrap();
                        }
                        let done = recorder.finish().unwrap();
                        (done.writer.len(), done.stats.encoded_frames)
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let mb = |bytes: usize| bytes as f64 / 1e6;
        let total: usize = results.iter().map(|r| r.0).sum();
        let singles = &results[..n.min(separate)];
        let per_single = singles.iter().map(|r| r.0).sum::<usize>() as f64 / singles.len() as f64;
        let mixed = if n > separate { format!("{:.2}", mb(results.last().unwrap().0)) } else { "-".into() };
        let encoded: u64 = results.iter().map(|r| r.1).sum();
        let encoded_pct = encoded as f64 / (frames * results.len()) as f64 * 100.0;
        println!(
            "| {n} | {} | {:.1} | {:.2} | {mixed} | {encoded_pct:.0}% |",
            results.len(),
            mb(total),
            per_single / 1e6
        );
    }
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn main() {}
