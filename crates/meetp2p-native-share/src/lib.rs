//! Native screen share.
//!
//! The screen is captured by the OS (through libwebrtc's own desktop capturers) and handed to a
//! native libwebrtc `PeerConnection` per viewer, entirely inside this process. Raw frames never
//! cross the Tauri IPC bridge; only signaling (SDP / ICE) and small stats do.
//!
//! ```text
//! DesktopCapturer (BGRA, CPU) ──libyuv──▶ I420 ──▶ NativeVideoSource ──▶ encoder ──▶ RTP/SRTP
//!                                                    (libwebrtc adapts fps/resolution and drops
//!                                                     frames itself when the encoder lags)
//! system audio (WASAPI loopback, excludes own process) ──▶ NativeAudioSource ──▶ Opus ──▶ RTP
//! ```
//!
//! Viewers receive it with their normal browser `RTCPeerConnection`; this side is always the
//! offerer, so there is no glare with the WebView's own mesh connection.
//!
//! | OS      | Status                                                                    |
//! |---------|---------------------------------------------------------------------------|
//! | Windows | implemented and tested (WGC + MF hardware H.264 / VP9 software fallback)  |
//! | macOS   | ScreenCaptureKit + VideoToolbox; code-generated / build-only (no Mac HW)  |
//! | Linux   | libwebrtc DesktopCapturer + VAAPI/NVENC / VP9 fallback (untested on Linux)|

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
mod imp;
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
#[path = "imp_unsupported.rs"]
mod imp;

pub use imp::NativeShare;

#[derive(Debug, Error)]
pub enum NativeShareError {
    #[error("{0}")]
    Unsupported(String),
    #[error("找不到擷取來源（可能已關閉或已中斷連線）")]
    SourceNotFound,
    #[error("無法建立螢幕擷取器：{0}")]
    CaptureInit(String),
    #[error("螢幕擷取失敗：{0}")]
    Capture(String),
    #[error("WebRTC 錯誤：{0}")]
    Rtc(String),
    #[error("找不到與 {0} 的原生連線")]
    UnknownPeer(String),
    #[error("原生分享已停止")]
    Stopped,
}

/// What native screen share can do in this build on this OS.
#[derive(Debug, Clone, Serialize)]
pub struct NativeShareSupport {
    pub supported: bool,
    pub platform: &'static str,
    /// Why it's unavailable, when `supported` is false.
    pub reason: Option<String>,
    /// Capture source picking is done by the OS (macOS content-sharing picker) instead of our list.
    pub system_picker: bool,
    /// System audio can ride along, excluding this app's own playback.
    pub system_audio: bool,
    /// Encoder backends libwebrtc reports as available at runtime (e.g. "Software", "Hardware").
    pub encoder_backends: Vec<String>,
    /// Video codecs the encoder factory can produce.
    pub video_codecs: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Screen,
    Window,
}

#[derive(Debug, Clone, Serialize)]
pub struct NativeSource {
    /// Opaque libwebrtc source id (as a string: it is a u64 and must survive JavaScript).
    pub id: String,
    pub title: String,
    pub kind: SourceKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StartOptions {
    pub kind: SourceKind,
    /// `None` lets the OS picker choose (macOS); required elsewhere.
    pub source_id: Option<String>,
    pub include_audio: bool,
    #[serde(default = "default_fps")]
    pub max_fps: u32,
    #[serde(default = "default_bitrate")]
    pub max_bitrate_bps: u64,
    #[serde(default)]
    pub ice_servers: Vec<String>,
    /// Optional preferred video codec name (e.g. `"H264"`, `"VP9"`, `"VP8"`).
    /// Falls back to `MEETP2P_NATIVE_CODEC` env var if unset.
    #[serde(default)]
    pub preferred_codec: Option<String>,
}

fn default_fps() -> u32 {
    30
}

fn default_bitrate() -> u64 {
    2_500_000
}

/// Asynchronous happenings the UI and signaling layer must react to.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ShareEvent {
    /// Local ICE candidate for `peer_id`; forward it over the room's signal channel.
    IceCandidate {
        peer_id: String,
        candidate: String,
        sdp_mid: String,
        sdp_mline_index: i32,
    },
    PeerState { peer_id: String, state: String },
    /// First frame arrived (the capture really works).
    Started { width: u32, height: u32 },
    /// Capture died on its own (source closed, permission revoked, display unplugged...).
    Ended { reason: String },
    /// Only the audio part stopped; video keeps going.
    AudioEnded { reason: String },
}

pub type EventSink = Arc<dyn Fn(ShareEvent) + Send + Sync + 'static>;

#[derive(Debug, Clone, Default, Serialize)]
pub struct CaptureStats {
    pub width: u32,
    pub height: u32,
    pub frames_captured: u64,
    /// Ticks skipped because the previous frame was still being converted (backpressure).
    pub frames_skipped: u64,
    pub temporary_errors: u64,
    /// Average BGRA→I420 conversion time over the session.
    pub avg_convert_ms: f64,
    /// Average time spent inside the OS capturer per frame.
    pub avg_capture_ms: f64,
    pub capture_fps: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PeerSendStats {
    pub peer_id: String,
    pub state: String,
    pub codec: String,
    pub encoder: String,
    pub hardware_encoder: bool,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub frames_encoded: u32,
    pub frames_sent: u32,
    pub bytes_sent: u64,
    pub target_bitrate: f64,
    pub avg_encode_ms: f64,
    pub rtt_ms: f64,
    pub quality_limitation: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ShareStats {
    pub capture: CaptureStats,
    pub peers: Vec<PeerSendStats>,
}

pub fn support() -> NativeShareSupport {
    imp::support()
}

/// Screens (and windows) the native capturer can see.
pub fn list_sources() -> Result<Vec<NativeSource>, NativeShareError> {
    imp::list_sources()
}

/// Captures a lightweight preview thumbnail for the given source, if supported on this OS.
pub fn preview_source(kind: SourceKind, source_id: Option<&str>) -> Option<String> {
    imp::preview_source(kind, source_id)
}
