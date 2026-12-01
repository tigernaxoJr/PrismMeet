//! Hits the real OS audio stack; run with `cargo test -p meetp2p-capture -- --ignored`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use meetp2p_capture::system_audio::{CHANNELS, CHUNK_FRAMES};
use meetp2p_capture::{start_system_audio, system_audio_support};

#[test]
#[ignore = "needs a real audio device"]
fn captures_system_audio_for_a_moment() {
    let support = system_audio_support();
    if !support.supported {
        eprintln!("skipped: {:?}", support.reason);
        return;
    }

    let chunks = Arc::new(AtomicUsize::new(0));
    let peak_bits = Arc::new(AtomicUsize::new(0));
    let (c, p) = (chunks.clone(), peak_bits.clone());
    let capture = start_system_audio(
        Box::new(move |s| {
            assert_eq!(s.len(), CHUNK_FRAMES * CHANNELS as usize);
            c.fetch_add(1, Ordering::SeqCst);
            let peak = s.iter().fold(0f32, |m, v| m.max(v.abs()));
            p.fetch_max((peak * 1_000_000.0) as usize, Ordering::SeqCst);
        }),
        Box::new(|msg| panic!("capture ended unexpectedly: {msg}")),
    )
    .expect("start system audio");

    std::thread::sleep(Duration::from_millis(1500));
    capture.stop();
    eprintln!(
        "chunks={} peak={:.4} (0 chunks is normal when nothing is playing)",
        chunks.load(Ordering::SeqCst),
        peak_bits.load(Ordering::SeqCst) as f32 / 1_000_000.0
    );
}
