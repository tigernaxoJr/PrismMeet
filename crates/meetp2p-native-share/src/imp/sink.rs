//! Where captured frames enter libwebrtc, whatever OS capturer produced them.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use libwebrtc::native::yuv_helper;
use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use libwebrtc::video_source::native::NativeVideoSource;

use crate::{CaptureStats, EventSink, ShareEvent};

/// Re-send the last frame this often while the screen is static. WGC/SCK only deliver frames on
/// change; without this a viewer that joins (or loses a keyframe) during a still slide would wait
/// for the next screen change to see anything.
const REFRESH_EVERY: Duration = Duration::from_millis(1000);
const PREVIEW_MAX_W: u32 = 320;
const PREVIEW_MAX_H: u32 = 180;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(66);

#[derive(Default)]
struct PreviewState {
    last_sample: Option<Instant>,
    seq: u32,
    bmp_scratch: Vec<u8>,
    data_url: String,
}

pub(crate) enum FirstResult {
    Frame,
    Failed(String),
}

#[derive(Default)]
struct Counters {
    width: AtomicU64,
    height: AtomicU64,
    frames: AtomicU64,
    skipped: AtomicU64,
    temp_errors: AtomicU64,
    convert_ns: AtomicU64,
    readback_ns: AtomicU64,
    readbacks: AtomicU64,
}

pub(crate) struct FrameSink {
    source: NativeVideoSource,
    events: EventSink,
    counters: Counters,
    min_interval: Duration,
    last_push: Mutex<Option<Instant>>,
    /// Start of the next frame slot for the fps cap.
    next_due: Mutex<Option<Instant>>,
    last_frame: Mutex<Option<VideoFrame<I420Buffer>>>,
    first_tx: Mutex<Option<std_mpsc::SyncSender<FirstResult>>>,
    preview: Mutex<PreviewState>,
    ended: AtomicBool,
    started_at: Instant,
}

impl FrameSink {
    pub(crate) fn new(
        source: NativeVideoSource,
        events: EventSink,
        max_fps: u32,
        first_tx: std_mpsc::SyncSender<FirstResult>,
    ) -> Arc<Self> {
        Arc::new(Self {
            source,
            events,
            counters: Counters::default(),
            min_interval: Duration::from_secs_f64(1.0 / max_fps.clamp(1, 60) as f64),
            last_push: Mutex::new(None),
            next_due: Mutex::new(None),
            last_frame: Mutex::new(None),
            first_tx: Mutex::new(Some(first_tx)),
            preview: Mutex::new(PreviewState::default()),
            ended: AtomicBool::new(false),
            started_at: Instant::now(),
        })
    }

    /// Frame-rate cap / backpressure: true if a frame arriving now should be dropped *before* any
    /// GPU readback or conversion is spent on it.
    ///
    /// Slot-based pacing: time is cut into 1/max_fps slots and the first frame arriving in each
    /// slot is kept. Unlike "time since the last kept frame", irregular arrivals (WGC only fires
    /// when something changed) still yield the full target rate whenever the source offers it.
    pub(crate) fn should_skip(&self) -> bool {
        let now = Instant::now();
        let slack = self.min_interval / 10;
        let mut due = self.next_due.lock().unwrap();
        if let Some(d) = *due
            && now + slack < d
        {
            self.counters.skipped.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        *due = Some(match *due {
            // On time: keep the cadence.
            Some(d) if now < d + self.min_interval => d + self.min_interval,
            // First frame, or the source went quiet: restart the cadence from now.
            _ => now + self.min_interval,
        });
        false
    }

    pub(crate) fn note_readback(&self, took: Duration) {
        self.counters.readback_ns.fetch_add(took.as_nanos() as u64, Ordering::Relaxed);
        self.counters.readbacks.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn note_temporary_error(&self) {
        self.counters.temp_errors.fetch_add(1, Ordering::Relaxed);
    }

    /// Converts one BGRA frame (`stride` bytes per row) to I420 and hands it to libwebrtc.
    ///
    /// One libyuv pass writes straight into a fresh I420 buffer that libwebrtc then owns (it is
    /// shared with the encoder, so it can't be reused for the next frame). No other copy is made
    /// on our side.
    pub(crate) fn push_bgra(&self, data: &[u8], stride: u32, width: u32, height: u32) {
        if width == 0 || height == 0 || self.ended.load(Ordering::SeqCst) {
            return;
        }
        let t0 = Instant::now();
        let mut buf = I420Buffer::new(width, height);
        let (sy, su, sv) = buf.strides();
        let (dy, du, dv) = buf.data_mut();
        // libyuv "ARGB" is B,G,R,A in memory: the layout of BGRA8 capture buffers.
        yuv_helper::argb_to_i420(data, stride, dy, sy, du, su, dv, sv, width as i32, height as i32);
        let frame = VideoFrame::new(VideoRotation::VideoRotation0, buf);
        self.counters.convert_ns.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
        self.counters.width.store(width as u64, Ordering::Relaxed);
        self.counters.height.store(height as u64, Ordering::Relaxed);
        self.counters.frames.fetch_add(1, Ordering::Relaxed);

        self.source.capture_frame(&frame);
        *self.last_push.lock().unwrap() = Some(Instant::now());
        *self.last_frame.lock().unwrap() = Some(frame);
        self.maybe_sample_preview(data, stride, width, height);

        if let Some(tx) = self.first_tx.lock().unwrap().take() {
            let _ = tx.try_send(FirstResult::Frame);
            (self.events)(ShareEvent::Started { width, height });
        }
    }

    /// The source is gone for good (closed window, unplugged display, revoked permission).
    pub(crate) fn end(&self, reason: String) {
        if self.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(tx) = self.first_tx.lock().unwrap().take() {
            let _ = tx.try_send(FirstResult::Failed(reason.clone()));
        }
        (self.events)(ShareEvent::Ended { reason });
    }

    /// User-initiated stop: silence the "source ended" path for the capture teardown.
    pub(crate) fn close(&self) {
        self.ended.store(true, Ordering::SeqCst);
    }

    fn refresh_if_idle(&self) {
        let idle = self.last_push.lock().unwrap().is_some_and(|t| t.elapsed() >= REFRESH_EVERY);
        if idle && !self.ended.load(Ordering::SeqCst) {
            if let Some(frame) = self.last_frame.lock().unwrap().as_ref() {
                self.source.capture_frame(frame);
            }
            *self.last_push.lock().unwrap() = Some(Instant::now());
        }
    }

    pub(crate) fn stats(&self) -> CaptureStats {
        let c = &self.counters;
        let frames = c.frames.load(Ordering::Relaxed);
        let readbacks = c.readbacks.load(Ordering::Relaxed);
        let secs = self.started_at.elapsed().as_secs_f64().max(0.001);
        CaptureStats {
            width: c.width.load(Ordering::Relaxed) as u32,
            height: c.height.load(Ordering::Relaxed) as u32,
            frames_captured: frames,
            frames_skipped: c.skipped.load(Ordering::Relaxed),
            temporary_errors: c.temp_errors.load(Ordering::Relaxed),
            avg_convert_ms: if frames > 0 { c.convert_ns.load(Ordering::Relaxed) as f64 / frames as f64 / 1e6 } else { 0.0 },
            avg_capture_ms: if readbacks > 0 {
                c.readback_ns.load(Ordering::Relaxed) as f64 / readbacks as f64 / 1e6
            } else {
                0.0
            },
            capture_fps: frames as f64 / secs,
        }
    }

    fn maybe_sample_preview(&self, data: &[u8], stride: u32, width: u32, height: u32) {
        let Ok(mut state) = self.preview.try_lock() else { return };
        if state.last_sample.is_some_and(|t| t.elapsed() < PREVIEW_INTERVAL) {
            return;
        }
        let mut scratch = std::mem::take(&mut state.bmp_scratch);
        let ok = sample_bgra_to_bmp(data, stride, width, height, &mut scratch);
        if ok {
            state.data_url.clear();
            state.data_url.push_str("data:image/bmp;base64,");
            append_base64(&scratch, &mut state.data_url);
            state.seq = state.seq.wrapping_add(1).max(1);
            state.last_sample = Some(Instant::now());
        }
        state.bmp_scratch = scratch;
    }

    pub(crate) fn preview_frame(&self, after_seq: u32) -> Option<(u32, String)> {
        let state = self.preview.lock().unwrap();
        if state.seq == 0 || state.seq == after_seq || state.data_url.is_empty() {
            return None;
        }
        Some((state.seq, state.data_url.clone()))
    }
}

fn sample_bgra_to_bmp(data: &[u8], stride: u32, width: u32, height: u32, bmp: &mut Vec<u8>) -> bool {
    if width == 0 || height == 0 || (stride as usize) < (width as usize * 4) {
        return false;
    }
    let needed = (height as usize - 1) * stride as usize + width as usize * 4;
    if data.len() < needed {
        return false;
    }
    let scale = (PREVIEW_MAX_W as f64 / width as f64)
        .min(PREVIEW_MAX_H as f64 / height as f64)
        .min(1.0);
    let tw = ((width as f64 * scale).round() as u32).max(1);
    let th = ((height as f64 * scale).round() as u32).max(1);
    let dst_stride = (tw as usize * 3 + 3) & !3;
    let pixel_bytes = dst_stride * th as usize;
    let file_size = 54 + pixel_bytes;

    bmp.clear();
    bmp.reserve(file_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(file_size as u32).to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&54u32.to_le_bytes());
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(tw as i32).to_le_bytes());
    bmp.extend_from_slice(&(-(th as i32)).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    bmp.extend_from_slice(&[0u8; 16]);
    bmp.resize(file_size, 0);

    let pixels = &mut bmp[54..];
    for y in 0..th {
        let sy = (y as u64 * height as u64 / th as u64) as usize;
        let row = &data[sy * stride as usize..];
        let dst_row = y as usize * dst_stride;
        for x in 0..tw {
            let sx = (x as u64 * width as u64 / tw as u64) as usize * 4;
            let dst = dst_row + x as usize * 3;
            pixels[dst] = row[sx];
            pixels[dst + 1] = row[sx + 1];
            pixels[dst + 2] = row[sx + 2];
        }
    }
    true
}

fn append_base64(input: &[u8], out: &mut String) {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    out.reserve(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) & 63] as char);
        out.push(TABLE[(n >> 12) & 63] as char);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[n & 63] as char } else { '=' });
    }
}

/// Background ticker that keeps static content flowing at a trickle (see [`REFRESH_EVERY`]).
pub(crate) struct Refresher {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Refresher {
    pub(crate) fn spawn(sink: Arc<FrameSink>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let handle = std::thread::Builder::new()
            .name("native-share-refresh".into())
            .spawn(move || {
                while !s.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(250));
                    sink.refresh_if_idle();
                }
            })
            .ok();
        Self { stop, handle }
    }
}

impl Drop for Refresher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_bgra_to_bmp_scales_and_writes_header() {
        let mut src = vec![0u8; 4 * 2 * 4];
        src[0..4].copy_from_slice(&[10, 20, 30, 0]);
        let mut bmp = Vec::new();
        assert!(sample_bgra_to_bmp(&src, 16, 4, 2, &mut bmp));
        assert_eq!(&bmp[0..2], b"BM");
        // 4px * 3 = 12 bytes/row (4-byte aligned), 2 rows => 54 + 24 = 78 bytes
        assert_eq!(bmp.len(), 78);
        assert_eq!(&bmp[54..57], &[10, 20, 30]);

        let big = vec![0u8; 1920 * 1080 * 4];
        assert!(sample_bgra_to_bmp(&big, 1920 * 4, 1920, 1080, &mut bmp));
        // 320x180 24-bit BGR => 54 + 320 * 3 * 180 = 172,854 bytes
        assert_eq!(bmp.len(), 54 + 320 * 3 * 180);
    }
}
