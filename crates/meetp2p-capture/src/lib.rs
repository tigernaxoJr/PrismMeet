#[cfg(target_os = "windows")]
mod audio_windows;
#[cfg(target_os = "windows")]
mod platform_windows;
pub mod system_audio;

pub use system_audio::{SystemAudioCapture, SystemAudioSupport, start_system_audio, system_audio_support};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("platform not yet implemented: {0}")]
    UnsupportedPlatform(&'static str),
    #[error("capture target not found: {0}")]
    TargetNotFound(String),
    #[error("os capture error: {0}")]
    Os(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorTarget {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowTarget {
    pub id: String,
    pub title: String,
    pub pid: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CaptureTargetList {
    pub monitors: Vec<MonitorTarget>,
    pub windows: Vec<WindowTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CaptureSelection {
    Monitor {
        id: String,
        include_system_audio: bool,
    },
    Window {
        id: String,
        pid: u32,
        include_app_audio: bool,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    H264,
    Vp9,
}

/// Encoded video packet ready to send over iroh QUIC and decode in WebView via WebCodecs.
#[derive(Debug, Clone)]
pub struct EncodedVideoPacket {
    pub codec: VideoCodec,
    pub timestamp_us: u64,
    pub is_keyframe: bool,
    pub data: Vec<u8>,
}

/// Captured per-app or system audio packet (48kHz stereo f32 PCM or Opus-ready payload).
#[derive(Debug, Clone)]
pub struct CapturedAudioPacket {
    pub sample_rate: u32,
    pub channels: u16,
    pub timestamp_us: u64,
    pub pcm_f32: Vec<f32>,
}

pub enum MediaPacket {
    Video(EncodedVideoPacket),
    Audio(CapturedAudioPacket),
}

pub struct CaptureSession {
    selection: CaptureSelection,
    cancel: CancellationToken,
    pub packets: mpsc::Receiver<MediaPacket>,
}

impl CaptureSession {
    pub fn selection(&self) -> &CaptureSelection {
        &self.selection
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

/// Enumerate all available monitors and visible application windows on the current OS.
pub fn list_targets() -> Result<CaptureTargetList, CaptureError> {
    #[cfg(target_os = "windows")]
    {
        platform_windows::list_targets()
    }
    #[cfg(not(target_os = "windows"))]
    {
        // ponytail: macOS (ScreenCaptureKit) & Linux (PipeWire/ashpd) enumeration deferred to next milestone
        Ok(CaptureTargetList::default())
    }
}

/// Start a native capture session for the selected monitor or application window (+ optional audio).
pub fn start_capture(selection: CaptureSelection) -> Result<CaptureSession, CaptureError> {
    let cancel = CancellationToken::new();
    let (_tx, rx) = mpsc::channel(64);

    // ponytail: real frame/audio producers (Windows WGC + WASAPI Process Loopback,
    // macOS ScreenCaptureKit, Linux PipeWire) will push MediaPacket into `_tx` in the next step.
    tracing::info!(?selection, "native capture session initialized");

    Ok(CaptureSession {
        selection,
        cancel,
        packets: rx,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_targets_without_error() {
        let list = list_targets().expect("list_targets");
        #[cfg(target_os = "windows")]
        assert!(!list.monitors.is_empty(), "expected at least one monitor on Windows");
    }

    #[test]
    fn start_and_stop_capture_session() {
        let session = start_capture(CaptureSelection::Window {
            id: "hwnd-1".into(),
            pid: 1234,
            include_app_audio: true,
        })
        .expect("start_capture");
        session.stop();
    }
}
