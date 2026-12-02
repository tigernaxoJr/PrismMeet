//! Windows capture through Windows.Graphics.Capture (`windows-capture` crate).
//!
//! Per delivered frame: WGC hands us a GPU texture; `Frame::buffer()` copies it into a CPU-mapped
//! staging texture (one GPU→CPU readback), then [`FrameSink::push_bgra`] converts it to I420 for
//! the encoder. Frames arriving faster than the configured cap are dropped *before* the readback.

use std::sync::Arc;
use std::time::Instant;

use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

use super::sink::FrameSink;
use crate::{NativeShareError, NativeSource, SourceKind};

const MONITOR_PREFIX: &str = "monitor:";
const WINDOW_PREFIX: &str = "window:";

pub(crate) fn list_sources() -> Result<Vec<NativeSource>, NativeShareError> {
    let mut out = Vec::new();
    let primary = Monitor::primary().ok();
    let monitors = Monitor::enumerate().map_err(|e| NativeShareError::CaptureInit(e.to_string()))?;
    for (i, m) in monitors.iter().enumerate() {
        let Ok(device) = m.device_name() else { continue };
        let mut title = format!("螢幕 {}", i + 1);
        if Some(*m) == primary {
            title.push_str("（主要）");
        }
        if let (Ok(w), Ok(h)) = (m.width(), m.height()) {
            title.push_str(&format!(" · {w}×{h}"));
        }
        if let Ok(name) = m.name()
            && !name.trim().is_empty()
        {
            title.push_str(&format!(" · {}", name.trim()));
        }
        out.push(NativeSource {
            id: format!("{MONITOR_PREFIX}{device}"),
            title,
            kind: SourceKind::Screen,
            thumbnail: meetp2p_capture::platform_windows::capture_hmonitor_thumbnail(
                m.as_raw_hmonitor() as isize,
            ),
        });
    }

    let me = std::process::id();
    for w in Window::enumerate().unwrap_or_default() {
        if !w.is_valid() || w.process_id().ok() == Some(me) {
            continue;
        }
        let Ok(title) = w.title() else { continue };
        if title.trim().is_empty() {
            continue;
        }
        let app = w.process_name().unwrap_or_default();
        let title = if app.is_empty() { title } else { format!("{title} — {app}") };
        let hwnd = w.as_raw_hwnd() as isize;
        out.push(NativeSource {
            id: format!("{WINDOW_PREFIX}{}", hwnd as usize),
            title,
            kind: SourceKind::Window,
            thumbnail: meetp2p_capture::platform_windows::capture_window_thumbnail(hwnd),
        });
    }
    Ok(out)
}

enum Target {
    Monitor(Monitor),
    Window(Window),
}

pub(crate) fn preview_source(kind: SourceKind, source_id: Option<&str>) -> Option<String> {
    let target = resolve(kind, source_id?).ok()?;
    match target {
        Target::Monitor(m) => meetp2p_capture::platform_windows::capture_hmonitor_thumbnail(
            m.as_raw_hmonitor() as isize,
        ),
        Target::Window(w) => {
            meetp2p_capture::platform_windows::capture_window_thumbnail(w.as_raw_hwnd() as isize)
        }
    }
}

fn resolve(kind: SourceKind, id: &str) -> Result<Target, NativeShareError> {
    match kind {
        SourceKind::Screen => {
            let device = id.strip_prefix(MONITOR_PREFIX).ok_or(NativeShareError::SourceNotFound)?;
            Monitor::enumerate()
                .map_err(|e| NativeShareError::CaptureInit(e.to_string()))?
                .into_iter()
                .find(|m| m.device_name().ok().as_deref() == Some(device))
                .map(Target::Monitor)
                .ok_or(NativeShareError::SourceNotFound)
        }
        SourceKind::Window => {
            let raw: usize = id
                .strip_prefix(WINDOW_PREFIX)
                .and_then(|s| s.parse().ok())
                .ok_or(NativeShareError::SourceNotFound)?;
            let w = Window::from_raw_hwnd(raw as *mut std::ffi::c_void);
            if w.is_valid() { Ok(Target::Window(w)) } else { Err(NativeShareError::SourceNotFound) }
        }
    }
}

struct Handler {
    sink: Arc<FrameSink>,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = Arc<FrameSink>;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self { sink: ctx.flags })
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, _ctl: InternalCaptureControl) -> Result<(), Self::Error> {
        if self.sink.should_skip() {
            return Ok(());
        }
        let (w, h) = (frame.width(), frame.height());
        let t0 = Instant::now();
        match frame.buffer() {
            Ok(mut buf) => {
                self.sink.note_readback(t0.elapsed());
                let pitch = buf.row_pitch();
                self.sink.push_bgra(buf.as_raw_buffer(), pitch, w, h);
            }
            // Device lost / resize in progress: skip this one, WGC keeps going.
            Err(_) => self.sink.note_temporary_error(),
        }
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.sink.end("分享的視窗已關閉，或螢幕已中斷連線".into());
        Ok(())
    }
}

pub(crate) struct WinCapture {
    control: Option<CaptureControl<Handler, Box<dyn std::error::Error + Send + Sync>>>,
}

impl WinCapture {
    pub(crate) fn start(kind: SourceKind, id: Option<&str>, sink: Arc<FrameSink>) -> Result<Self, NativeShareError> {
        let id = id.ok_or(NativeShareError::SourceNotFound)?;
        let target = resolve(kind, id)?;
        let err = |e: windows_capture::capture::GraphicsCaptureApiError<_>| NativeShareError::CaptureInit(e.to_string());
        macro_rules! settings {
            ($item:expr) => {
                Settings::new(
                    $item,
                    CursorCaptureSettings::WithCursor,
                    // Windows shows its capture border where it is required; we don't hide it.
                    DrawBorderSettings::Default,
                    SecondaryWindowSettings::Default,
                    MinimumUpdateIntervalSettings::Default,
                    DirtyRegionSettings::Default,
                    ColorFormat::Bgra8,
                    sink.clone(),
                )
            };
        }
        let control = match target {
            Target::Monitor(m) => Handler::start_free_threaded(settings!(m)).map_err(err)?,
            Target::Window(w) => Handler::start_free_threaded(settings!(w)).map_err(err)?,
        };
        Ok(Self { control: Some(control) })
    }

    pub(crate) fn stop(&mut self) {
        if let Some(c) = self.control.take() {
            let _ = c.stop();
        }
    }
}

impl Drop for WinCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_list_and_preview_thumbnails() {
        let sources = list_sources().expect("list_sources");
        let screens: Vec<_> = sources.iter().filter(|s| s.kind == SourceKind::Screen).collect();
        assert!(!screens.is_empty(), "expected at least one screen");
        let first_screen = screens[0];
        let thumb = first_screen.thumbnail.as_deref().expect("screen thumbnail must be Some");
        assert!(thumb.starts_with("data:image/bmp;base64,"));
        let preview = preview_source(SourceKind::Screen, Some(&first_screen.id));
        assert!(preview.is_some(), "preview_source for screen must be Some");
    }
}
