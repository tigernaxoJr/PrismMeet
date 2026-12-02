//! Platforms without a native share backend (Linux for now): every entry point reports why.

use crate::{EventSink, NativeShareError, NativeShareSupport, NativeSource, ShareStats, StartOptions};

const REASON: &str = "此作業系統尚未支援原生擷取，請改用系統預設";

pub fn support() -> NativeShareSupport {
    NativeShareSupport {
        supported: false,
        platform: std::env::consts::OS,
        reason: Some(REASON.into()),
        system_picker: false,
        system_audio: false,
        encoder_backends: Vec::new(),
        video_codecs: Vec::new(),
    }
}

pub fn list_sources() -> Result<Vec<NativeSource>, NativeShareError> {
    Err(NativeShareError::Unsupported(REASON.into()))
}

pub fn preview_source(_kind: crate::SourceKind, _source_id: Option<&str>) -> Option<String> {
    None
}

pub struct NativeShare;

impl NativeShare {
    pub async fn start(_opts: StartOptions, _events: EventSink) -> Result<Self, NativeShareError> {
        Err(NativeShareError::Unsupported(REASON.into()))
    }
    pub fn stream_id(&self) -> &str {
        ""
    }
    pub fn has_audio(&self) -> bool {
        false
    }
    pub async fn create_offer(&self, _peer_id: &str) -> Result<String, NativeShareError> {
        Err(NativeShareError::Unsupported(REASON.into()))
    }
    pub async fn accept_answer(&self, _peer_id: &str, _sdp: &str) -> Result<(), NativeShareError> {
        Err(NativeShareError::Unsupported(REASON.into()))
    }
    pub async fn add_remote_candidate(
        &self,
        _peer_id: &str,
        _candidate: &str,
        _sdp_mid: &str,
        _sdp_mline_index: i32,
    ) -> Result<(), NativeShareError> {
        Err(NativeShareError::Unsupported(REASON.into()))
    }
    pub fn set_peer_limits(&self, _peer_id: &str, _max_bitrate_bps: u64, _max_fps: f64) -> Result<(), NativeShareError> {
        Err(NativeShareError::Unsupported(REASON.into()))
    }
    pub fn remove_peer(&self, _peer_id: &str) {}
    pub fn peer_ids(&self) -> Vec<String> {
        Vec::new()
    }
    pub async fn stats(&self) -> ShareStats {
        ShareStats::default()
    }
    pub fn live_preview(&self, _after_seq: u32) -> Option<(u32, String)> {
        None
    }
    pub fn stop(&self) {}
}
