//! Linux capture through libwebrtc's DesktopCapturer (X11 / PipeWire).
//!
//! Hardware encoding (VAAPI / NVENC) is automatically enabled by `webrtc-sys` when built with
//! `libva-dev` / CUDA headers and matching runtime drivers, falling back to software VP9/VP8.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use libwebrtc::desktop_capturer::{
    CaptureError, CaptureSource, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions,
};

use super::sink::FrameSink;
use crate::{NativeShareError, NativeSource, SourceKind};

const SCREEN_PREFIX: &str = "screen:";
const WINDOW_PREFIX: &str = "window:";

fn make_capturer(source_type: DesktopCaptureSourceType) -> Result<DesktopCapturer, NativeShareError> {
    let mut opts = DesktopCapturerOptions::new(source_type);
    opts.set_include_cursor(true);
    DesktopCapturer::new(opts).ok_or_else(|| {
        NativeShareError::CaptureInit("無法建立 Linux 螢幕擷取器（請確認 X11 或 PipeWire Portal 可用）".into())
    })
}

pub(crate) fn preview_source(_kind: SourceKind, _source_id: Option<&str>) -> Option<String> {
    None
}

pub(crate) fn list_sources() -> Result<Vec<NativeSource>, NativeShareError> {
    let mut out = Vec::new();
    if let Ok(screens) = make_capturer(DesktopCaptureSourceType::Screen) {
        for (i, s) in screens.get_source_list().into_iter().enumerate() {
            let title = if s.title().trim().is_empty() {
                format!("螢幕 {}", i + 1)
            } else {
                s.title()
            };
            out.push(NativeSource {
                id: format!("{SCREEN_PREFIX}{}", s.id()),
                title,
                kind: SourceKind::Screen,
                thumbnail: None,
            });
        }
    }
    if let Ok(windows) = make_capturer(DesktopCaptureSourceType::Window) {
        for w in windows.get_source_list() {
            let title = w.title();
            if title.trim().is_empty() {
                continue;
            }
            out.push(NativeSource {
                id: format!("{WINDOW_PREFIX}{}", w.id()),
                title,
                kind: SourceKind::Window,
                thumbnail: None,
            });
        }
    }
    Ok(out)
}

fn find_source(capturer: &DesktopCapturer, id: &str) -> Option<CaptureSource> {
    let raw = id
        .strip_prefix(SCREEN_PREFIX)
        .or_else(|| id.strip_prefix(WINDOW_PREFIX))
        .unwrap_or(id);
    let target_id: u64 = raw.parse().ok()?;
    capturer.get_source_list().into_iter().find(|s| s.id() == target_id)
}

pub(crate) struct LinuxCapture {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LinuxCapture {
    pub(crate) fn start(
        kind: SourceKind,
        id: Option<&str>,
        sink: Arc<FrameSink>,
        max_fps: u32,
    ) -> Result<Self, NativeShareError> {
        let interval = Duration::from_secs_f64(1.0 / max_fps.clamp(1, 60) as f64);
        let source_type = match (kind, id) {
            (_, None) => DesktopCaptureSourceType::Generic,
            (SourceKind::Screen, Some(_)) => DesktopCaptureSourceType::Screen,
            (SourceKind::Window, Some(_)) => DesktopCaptureSourceType::Window,
        };
        let id_owned = id.map(str::to_string);
        let stop = Arc::new(AtomicBool::new(false));
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<(), NativeShareError>>(1);
        let thread_stop = stop.clone();

        let handle = std::thread::Builder::new()
            .name("native-screen-capture-linux".into())
            .spawn(move || {
                let mut capturer = match make_capturer(source_type) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                        return;
                    }
                };
                let selected = match id_owned.as_deref() {
                    Some(raw_id) => match find_source(&capturer, raw_id) {
                        Some(src) => Some(src),
                        None => {
                            let _ = init_tx.send(Err(NativeShareError::SourceNotFound));
                            return;
                        }
                    },
                    None => None,
                };

                let busy = Arc::new(AtomicBool::new(false));
                let cb_busy = busy.clone();
                let cb_stop = thread_stop.clone();
                let cb_sink = sink.clone();
                capturer.start_capture(selected, move |result| {
                    match result {
                        Ok(frame) => {
                            let (w, h) = (frame.width().max(0) as u32, frame.height().max(0) as u32);
                            cb_sink.push_bgra(frame.data(), frame.stride(), w, h);
                        }
                        Err(CaptureError::Temporary) => cb_sink.note_temporary_error(),
                        Err(CaptureError::Permanent) => {
                            cb_sink.end("螢幕擷取已停止或權限被拒絕".into());
                            cb_stop.store(true, Ordering::SeqCst);
                        }
                    }
                    cb_busy.store(false, Ordering::Release);
                });
                let _ = init_tx.send(Ok(()));

                let mut next = Instant::now();
                while !thread_stop.load(Ordering::SeqCst) {
                    if !busy.swap(true, Ordering::AcqRel) {
                        let t0 = Instant::now();
                        capturer.capture_frame();
                        sink.note_readback(t0.elapsed());
                    }
                    next += interval;
                    let now = Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    } else {
                        next = now;
                    }
                }
            })
            .map_err(|e| NativeShareError::CaptureInit(e.to_string()))?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self { stop, handle: Some(handle) }),
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e)
            }
            Err(_) => Err(NativeShareError::CaptureInit("擷取執行緒意外終止".into())),
        }
    }

    pub(crate) fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for LinuxCapture {
    fn drop(&mut self) {
        self.stop();
    }
}
