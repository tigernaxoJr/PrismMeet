//! macOS capture through libwebrtc's ScreenCaptureKit capturer with the system content-sharing
//! picker (SCContentSharingPicker, macOS 14+). The OS picker chooses the display/window, so the
//! app needs no source list of its own.
//!
//! BUILD-ONLY: this path compiles in CI but has not been run on a Mac.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use libwebrtc::desktop_capturer::{
    CaptureError, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions,
};

use super::sink::FrameSink;
use crate::{NativeShareError, NativeSource, SourceKind};

pub(crate) fn list_sources() -> Result<Vec<NativeSource>, NativeShareError> {
    // Source choice happens in the system picker.
    Ok(Vec::new())
}

pub(crate) fn preview_source(_kind: SourceKind, _source_id: Option<&str>) -> Option<String> {
    None
}

fn new_capturer() -> Result<DesktopCapturer, NativeShareError> {
    // Generic = display or window, whatever the user picks in the system picker.
    let mut opts = DesktopCapturerOptions::new(DesktopCaptureSourceType::Generic);
    opts.set_include_cursor(true);
    opts.set_sck_system_picker(true);
    DesktopCapturer::new(opts).ok_or_else(|| {
        NativeShareError::CaptureInit(
            "請確認已在「系統設定 › 隱私權與安全性 › 螢幕與系統錄音」允許 MeetP2P，並重新開啟 App".into(),
        )
    })
}

pub(crate) struct MacCapture {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MacCapture {
    pub(crate) fn start(_kind: SourceKind, _id: Option<&str>, sink: Arc<FrameSink>, max_fps: u32) -> Result<Self, NativeShareError> {
        let interval = Duration::from_secs_f64(1.0 / max_fps.clamp(1, 60) as f64);
        let stop = Arc::new(AtomicBool::new(false));
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<(), NativeShareError>>(1);
        let thread_stop = stop.clone();
        let handle = std::thread::Builder::new()
            .name("native-screen-capture".into())
            .spawn(move || {
                let mut capturer = match new_capturer() {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                        return;
                    }
                };
                let busy = Arc::new(AtomicBool::new(false));
                let cb_busy = busy.clone();
                let cb_stop = thread_stop.clone();
                let cb_sink = sink.clone();
                capturer.start_capture(None, move |result| {
                    match result {
                        Ok(frame) => {
                            let (w, h) = (frame.width().max(0) as u32, frame.height().max(0) as u32);
                            cb_sink.push_bgra(frame.data(), frame.stride(), w, h);
                        }
                        Err(CaptureError::Temporary) => cb_sink.note_temporary_error(),
                        Err(CaptureError::Permanent) => {
                            // Also what the picker reports when the user cancels it.
                            cb_sink.end("未選擇分享內容、來源已消失，或螢幕錄製權限被拒絕".into());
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
            Err(_) => {
                let _ = handle.join();
                Err(NativeShareError::CaptureInit("擷取執行緒意外結束".into()))
            }
        }
    }

    pub(crate) fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for MacCapture {
    fn drop(&mut self) {
        self.stop();
    }
}
