//! Per-participant meeting audio recording: 16 kHz mono PCM in, gated Ogg Opus out.
//!
//! Pipeline per track: 20 ms frame -> WebRTC VAD -> voice gate -> Opus (DTX) -> Ogg.
//! Opus DTX alone only engages on digital silence, so room tone would still cost full bitrate;
//! the gate turns non-speech into digital silence first. Every output file keeps the full
//! timeline, so participants' files line up sample for sample.
#![cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]

mod gate;
mod opus;
mod vad;

use std::ffi::c_int;
use std::io::{self, Write};

use libwebrtc as _; // The workspace's patched webrtc-sys links libopus and the VAD from webrtc.lib.

pub use gate::{GateConfig, GateOut, GateWindow};
pub use opus::{OggOpus, OpusConfig, opus_version};
pub use vad::Vad;

pub const SAMPLE_RATE: usize = 16_000;
pub const FRAME_MS: u32 = 20;
pub const FRAME_SAMPLES: usize = SAMPLE_RATE * FRAME_MS as usize / 1000;

pub type Frame = [i16; FRAME_SAMPLES];

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0} returned Opus error {1}")]
    Opus(&'static str, c_int),
    #[error("{0} returned VAD error {1}")]
    Vad(&'static str, c_int),
    #[error("invalid Opus lookahead of {0} samples")]
    Lookahead(c_int),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Clone, Copy, Debug)]
pub struct TrackConfig {
    pub opus: OpusConfig,
    /// `None` encodes everything as is (DTX then only helps on digital silence).
    pub gate: Option<GateConfig>,
}

impl Default for TrackConfig {
    /// The meeting settings: 16 kbps Opus with DTX behind the voice gate.
    fn default() -> Self {
        Self { opus: OpusConfig::default(), gate: Some(GateConfig::default()) }
    }
}

/// One encoded frame, reported in timeline order (the gate delays output by its preroll).
#[derive(Clone, Copy, Debug)]
pub struct Encoded {
    pub payload_bytes: usize,
    pub kept: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TrackStats {
    pub frames: u64,
    pub kept_frames: u64,
    pub payload_bytes: u64,
    /// Frames that ran the Opus encoder; silence in DTX is written without it.
    pub encoded_frames: u64,
}

pub struct Finished<W> {
    pub stats: TrackStats,
    /// Frames still in the gate's delay line at the end, in timeline order.
    pub tail: Vec<Encoded>,
    pub writer: W,
}

pub struct TrackRecorder<W: Write> {
    gate: Option<(Vad, GateWindow)>,
    ogg: OggOpus<W>,
    stats: TrackStats,
}

impl<W: Write> TrackRecorder<W> {
    pub fn new(writer: W, config: TrackConfig) -> Result<Self, Error> {
        let gate = match config.gate {
            Some(gate) => Some((Vad::new(gate.mode)?, GateWindow::new(&gate))),
            None => None,
        };
        Ok(Self { gate, ogg: OggOpus::new(writer, config.opus)?, stats: TrackStats::default() })
    }

    pub fn push(&mut self, frame: &Frame) -> Result<Option<Encoded>, Error> {
        let out = match &mut self.gate {
            None => Some(GateOut { frame: *frame, kept: true }),
            Some((vad, window)) => {
                let voiced = vad.is_voice(frame)?;
                window.push(*frame, voiced)
            }
        };
        out.map(|out| self.encode(out)).transpose()
    }

    /// Appends `frames` of digital silence, as when a participant has no audio for a while.
    ///
    /// Silence runs through the normal path until the gate's delay line holds nothing else and
    /// libopus has switched to DTX; the rest is written as DTX packets without encoding, so an
    /// hour of silence costs milliseconds instead of seconds.
    pub fn push_silence(&mut self, frames: u64) -> Result<(), Error> {
        const ZERO: Frame = [0; FRAME_SAMPLES];
        let settle = self.gate.as_ref().map_or(0, |(_, window)| window.delay()) as u64;
        let mut left = frames;
        let mut pushed = 0;
        while left > 0 {
            if pushed >= settle
                && let Some(bytes) = self.ogg.write_dtx_frames(left)?
            {
                self.stats.frames += left;
                self.stats.payload_bytes += bytes as u64;
                return Ok(());
            }
            self.push(&ZERO)?;
            pushed += 1;
            left -= 1;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<Finished<W>, Error> {
        let drained: Vec<_> = match &mut self.gate {
            Some((_, window)) => window.drain().collect(),
            None => Vec::new(),
        };
        let tail = drained.into_iter().map(|out| self.encode(out)).collect::<Result<_, _>>()?;
        self.stats.payload_bytes += self.ogg.flush_dtx()? as u64;
        self.stats.encoded_frames = self.ogg.encoded_frames();
        let writer = self.ogg.finish()?;
        Ok(Finished { stats: self.stats, tail, writer })
    }

    fn encode(&mut self, out: GateOut) -> Result<Encoded, Error> {
        let payload_bytes = self.ogg.write_frame(&out.frame)?;
        self.stats.frames += 1;
        self.stats.kept_frames += u64::from(out.kept);
        self.stats.payload_bytes += payload_bytes as u64;
        Ok(Encoded { payload_bytes, kept: out.kept })
    }
}

#[cfg(test)]
mod tests {
    use ogg::reading::PacketReader;

    use super::*;

    fn encode(frames: &[Frame], config: TrackConfig) -> (TrackStats, Vec<u8>) {
        let mut recorder = TrackRecorder::new(Vec::new(), config).unwrap();
        let mut reported = 0;
        for frame in frames {
            reported += usize::from(recorder.push(frame).unwrap().is_some());
        }
        let done = recorder.finish().unwrap();
        assert_eq!(reported + done.tail.len(), frames.len());
        (done.stats, done.writer)
    }

    /// What a file holds when read back: audio packets (OpusHead, OpusTags and the encoder-delay
    /// tail left out), the 20 ms frames they carry, and the pre-skip the final granule implies.
    struct Timeline {
        packets: u64,
        frames: u64,
        pre_skip: u64,
    }

    fn read_timeline(bytes: Vec<u8>) -> Timeline {
        let mut reader = PacketReader::new(io::Cursor::new(bytes));
        let (mut packets, mut frames) = (0, 0);
        let mut last = None;
        for _ in 0..2 {
            reader.read_packet().unwrap().unwrap();
        }
        while let Some(packet) = reader.read_packet().unwrap() {
            if packet.last_in_stream() {
                last = Some(packet);
                break;
            }
            // RFC 6716 §3.2: the TOC's last two bits say how many frames follow; code 3 counts
            // them in the next byte. An Opus packet holds at most 120 ms.
            let count = match packet.data[0] & 0b11 {
                0 => 1,
                1 | 2 => 2,
                _ => u64::from(packet.data[1] & 0x3f),
            };
            assert!((1..=6).contains(&count), "{count} frames in one packet");
            packets += 1;
            frames += count;
            if packet.last_in_page() {
                assert_eq!(packet.absgp_page(), frames * 960, "page ends off the timeline");
            }
        }
        let last = last.expect("no end of stream");
        assert!(reader.read_packet().unwrap().is_none());
        Timeline { packets, frames, pre_skip: last.absgp_page() - frames * 960 }
    }

    #[test]
    fn ogg_timeline_matches_frames() {
        let frames = vec![[0; FRAME_SAMPLES]; 400];
        let (_, bytes) = encode(&frames, TrackConfig::default());
        let timeline = read_timeline(bytes);
        assert_eq!(timeline.frames, 400);
        assert!(timeline.pre_skip > 0 && timeline.pre_skip < 960, "pre-skip {}", timeline.pre_skip);
        // Past the few frames libopus needs to enter DTX, silence goes six frames to a packet.
        assert!(timeline.packets < 400 / 6 + 20, "{} packets", timeline.packets);
    }

    #[test]
    fn silence_keeps_the_timeline_without_encoding_it() {
        let speech: Vec<Frame> = (0..100)
            .map(|n| std::array::from_fn(|i| (((n * FRAME_SAMPLES + i) as f32 * 0.11).sin() * 6000.0) as i16))
            .collect();
        let mut recorder = TrackRecorder::new(Vec::new(), TrackConfig::default()).unwrap();
        for frame in &speech {
            recorder.push(frame).unwrap();
        }
        let started = std::time::Instant::now();
        recorder.push_silence(180_000).unwrap(); // An hour.
        let elapsed = started.elapsed();
        for frame in &speech {
            recorder.push(frame).unwrap();
        }
        let done = recorder.finish().unwrap();
        assert_eq!(done.stats.frames, 180_200);
        assert!(elapsed.as_secs_f64() < 2.0, "an hour of silence took {elapsed:?}");
        let size = done.writer.len();
        assert_eq!(done.stats.payload_bytes, payload_of(&done.writer));

        let timeline = read_timeline(done.writer);
        assert_eq!(timeline.frames, 180_200);
        assert!(timeline.pre_skip > 0 && timeline.pre_skip < 960, "pre-skip {}", timeline.pre_skip);
        // 3 bytes per 120 ms (a 2-byte packet and its lacing byte) plus page headers: about
        // 110 KB for the hour, against 380 KB at one packet per frame.
        assert!(size < 130_000, "an hour of silence took {size} bytes");
    }

    /// Opus payload bytes in a file, OpusHead, OpusTags and the encoder-delay tail left out.
    fn payload_of(bytes: &[u8]) -> u64 {
        let mut reader = PacketReader::new(io::Cursor::new(bytes));
        let mut sizes: Vec<u64> = Vec::new();
        while let Some(packet) = reader.read_packet().unwrap() {
            sizes.push(packet.data.len() as u64);
        }
        sizes[2..sizes.len() - 1].iter().sum()
    }

    #[test]
    fn vad_rejects_silence() {
        let mut vad = Vad::new(2).unwrap();
        assert!(!vad.is_voice(&[0; FRAME_SAMPLES]).unwrap());
    }

    #[test]
    fn gated_silence_costs_almost_nothing() {
        // 10 s of hiss around -47 dBFS: without the gate Opus spends real bits on it; with the gate it is
        // digital silence and DTX packets are 1–2 bytes.
        let mut seed = 0x1234_5678u32;
        let frames: Vec<Frame> = (0..500)
            .map(|_| {
                std::array::from_fn(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    (seed >> 23) as i16 - 256
                })
            })
            .collect();
        let plain = TrackConfig { gate: None, ..TrackConfig::default() };
        let (plain, _) = encode(&frames, plain);
        let (gated, _) = encode(&frames, TrackConfig { gate: Some(GateConfig::default()), ..TrackConfig::default() });
        assert_eq!(gated.frames, 500);
        assert!(gated.payload_bytes * 5 < plain.payload_bytes, "gated {gated:?} vs plain {plain:?}");
        // Gated hiss is digital silence: past the first few frames, libopus is not even called.
        assert!(gated.encoded_frames < 50, "gated {gated:?}");
        assert_eq!(plain.encoded_frames, 500);
    }
}
