//! Voice gate timing: which frames to keep, given a per-frame voice decision.
//!
//! A frame is kept when speech occurs anywhere from `hangover` frames before it to `preroll`
//! frames after it. Looking ahead needs a delay line of `preroll` frames; that delay is how the
//! first syllable survives even though the detector only fires once speech has started.
//! Dropped frames become digital silence so Opus DTX takes over, and the timeline keeps its
//! length: one frame out for every frame in.

use std::collections::VecDeque;

use crate::{FRAME_MS, FRAME_SAMPLES, Frame};

#[derive(Clone, Copy, Debug)]
pub struct GateConfig {
    /// WebRTC VAD aggressiveness, 0–3.
    pub mode: u8,
    pub preroll_ms: u32,
    pub hangover_ms: u32,
}

impl Default for GateConfig {
    fn default() -> Self {
        Self { mode: 2, preroll_ms: 300, hangover_ms: 400 }
    }
}

pub struct GateOut {
    pub frame: Frame,
    pub kept: bool,
}

pub struct GateWindow {
    preroll: usize,
    hangover: usize,
    queue: VecDeque<(Frame, bool)>,
    voiced_in_queue: usize,
    /// Frames since the last voiced frame that left the queue.
    since_voice: usize,
    was_kept: bool,
}

impl GateWindow {
    pub fn new(config: &GateConfig) -> Self {
        let preroll = (config.preroll_ms / FRAME_MS) as usize;
        Self {
            preroll,
            hangover: (config.hangover_ms / FRAME_MS) as usize,
            queue: VecDeque::with_capacity(preroll + 1),
            voiced_in_queue: 0,
            since_voice: usize::MAX,
            was_kept: false,
        }
    }

    /// Takes the next frame; returns the frame `preroll` frames earlier once the line is full.
    pub fn push(&mut self, frame: Frame, voiced: bool) -> Option<GateOut> {
        self.queue.push_back((frame, voiced));
        self.voiced_in_queue += usize::from(voiced);
        (self.queue.len() > self.preroll).then(|| self.pop())
    }

    /// How many frames output lags input.
    pub fn delay(&self) -> usize {
        self.preroll
    }

    /// Releases the frames still in the delay line at the end of the recording.
    pub fn drain(&mut self) -> impl Iterator<Item = GateOut> + '_ {
        std::iter::from_fn(|| (!self.queue.is_empty()).then(|| self.pop()))
    }

    fn pop(&mut self) -> GateOut {
        let (mut frame, voiced) = self.queue.pop_front().expect("pop on a non-empty queue");
        if voiced {
            self.voiced_in_queue -= 1;
            self.since_voice = 0;
        } else {
            self.since_voice = self.since_voice.saturating_add(1);
        }
        // What is left in the queue are exactly the next `preroll` frames.
        let kept = voiced || self.voiced_in_queue > 0 || self.since_voice <= self.hangover;
        match (kept, self.was_kept) {
            (true, false) => ramp(&mut frame, true),
            (false, true) => ramp(&mut frame, false),
            (false, false) => frame = [0; FRAME_SAMPLES],
            (true, true) => {}
        }
        self.was_kept = kept;
        GateOut { frame, kept }
    }
}

/// Linear fade across one frame, so cutting to silence or back does not click.
fn ramp(frame: &mut Frame, rising: bool) {
    for (i, sample) in frame.iter_mut().enumerate() {
        let t = i as f32 / FRAME_SAMPLES as f32;
        let gain = if rising { t } else { 1.0 - t };
        *sample = (f32::from(*sample) * gain) as i16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOUD: Frame = [1000; FRAME_SAMPLES];

    /// Runs `voiced` decisions through the gate and returns the kept flags in timeline order.
    fn run(config: GateConfig, voiced: &[bool]) -> Vec<bool> {
        let mut gate = GateWindow::new(&config);
        let mut kept: Vec<bool> = voiced
            .iter()
            .filter_map(|&v| gate.push(LOUD, v))
            .map(|out| out.kept)
            .collect();
        kept.extend(gate.drain().map(|out| out.kept));
        kept
    }

    fn config(preroll_frames: u32, hangover_frames: u32) -> GateConfig {
        GateConfig { mode: 2, preroll_ms: preroll_frames * FRAME_MS, hangover_ms: hangover_frames * FRAME_MS }
    }

    #[test]
    fn keeps_preroll_before_speech_onset() {
        let mut voiced = vec![false; 20];
        voiced[10] = true;
        let kept = run(config(3, 0), &voiced);
        let kept_at: Vec<_> = (0..20).filter(|&i| kept[i]).collect();
        assert_eq!(kept_at, vec![7, 8, 9, 10]);
    }

    #[test]
    fn keeps_hangover_after_speech_ends() {
        let mut voiced = vec![false; 20];
        voiced[5] = true;
        let kept = run(config(0, 4), &voiced);
        let kept_at: Vec<_> = (0..20).filter(|&i| kept[i]).collect();
        assert_eq!(kept_at, vec![5, 6, 7, 8, 9]);
    }

    #[test]
    fn timeline_length_is_unchanged() {
        for frames in [0, 1, 14, 15, 16, 500] {
            let voiced: Vec<_> = (0..frames).map(|i| i % 37 == 0).collect();
            assert_eq!(run(GateConfig::default(), &voiced).len(), frames);
        }
    }

    #[test]
    fn unvoiced_audio_becomes_digital_silence() {
        let mut gate = GateWindow::new(&GateConfig::default());
        let mut outs: Vec<_> = (0..100).filter_map(|_| gate.push(LOUD, false)).collect();
        outs.extend(gate.drain());
        assert_eq!(outs.len(), 100);
        assert!(outs.iter().all(|o| !o.kept && o.frame.iter().all(|&s| s == 0)));
    }

    #[test]
    fn fades_at_gate_edges() {
        let mut voiced = [false; 40];
        voiced[20] = true;
        let mut gate = GateWindow::new(&config(2, 2));
        let mut outs: Vec<_> = voiced.iter().filter_map(|&v| gate.push(LOUD, v)).collect();
        outs.extend(gate.drain());
        // First kept frame (18) rises from silence; first dropped frame (23) falls to silence.
        assert_eq!(outs[18].frame[0], 0);
        assert!(outs[18].frame[FRAME_SAMPLES - 1] > 900);
        assert_eq!(outs[19].frame, LOUD);
        assert!(outs[23].frame[0] > 900 && !outs[23].kept);
        assert!(outs[23].frame[FRAME_SAMPLES - 1] < 10);
        assert!(outs[24].frame.iter().all(|&s| s == 0));
    }
}
