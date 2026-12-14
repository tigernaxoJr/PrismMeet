use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc as std_mpsc};
use std::time::Duration;

use libwebrtc::audio_frame::AudioFrame;
use libwebrtc::audio_source::AudioSourceOptions;
use libwebrtc::audio_source::native::NativeAudioSource;
use libwebrtc::audio_track::RtcAudioTrack;
use libwebrtc::ice_candidate::IceCandidate;
use libwebrtc::peer_connection::{BitrateSettings, OfferOptions, PeerConnection, PeerConnectionState};
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::peer_connection_factory::{IceServer, PeerConnectionFactory, RtcConfiguration};
use libwebrtc::rtp_parameters::DegradationPreference;
use libwebrtc::rtp_sender::VideoEncoderBackend;
use libwebrtc::session_description::{SdpType, SessionDescription};
use libwebrtc::stats::RtcStats;
use libwebrtc::video_source::VideoResolution;
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_track::RtcVideoTrack;
use libwebrtc::MediaType;
use meetp2p_capture::SystemAudioCapture;

use crate::{
    EventSink, NativeShareError, NativeShareSupport, NativeSource, PeerSendStats, ShareEvent,
    ShareStats, StartOptions,
};

mod sink;
use sink::{FirstResult, FrameSink, Refresher};

#[cfg(target_os = "windows")]
mod capture_win;
#[cfg(target_os = "windows")]
use capture_win::{
    WinCapture as OsCapture, list_sources as os_list_sources, preview_source as os_preview_source,
};

#[cfg(target_os = "macos")]
mod capture_mac;
#[cfg(target_os = "macos")]
use capture_mac::{
    MacCapture as OsCapture, list_sources as os_list_sources, preview_source as os_preview_source,
};

#[cfg(target_os = "linux")]
mod capture_lin;
#[cfg(target_os = "linux")]
use capture_lin::{
    LinuxCapture as OsCapture, list_sources as os_list_sources, preview_source as os_preview_source,
};

#[cfg(target_os = "windows")]
const PLATFORM: &str = "windows";
#[cfg(target_os = "macos")]
const PLATFORM: &str = "macos";
#[cfg(target_os = "linux")]
const PLATFORM: &str = "linux";

/// macOS hands source choice to the ScreenCaptureKit content-sharing picker (macOS 14+).
const USE_SYSTEM_PICKER: bool = cfg!(target_os = "macos");

/// How long `start` waits for the first frame to surface immediate failures.
const FIRST_FRAME_WAIT: Duration = Duration::from_secs(3);

fn factory() -> &'static PeerConnectionFactory {
    static FACTORY: OnceLock<PeerConnectionFactory> = OnceLock::new();
    FACTORY.get_or_init(PeerConnectionFactory::default)
}

/// macOS: the native path relies on SCContentSharingPicker, which Apple ships from macOS 14.
#[cfg(target_os = "macos")]
fn platform_blocker() -> Option<String> {
    let out = std::process::Command::new("sw_vers").arg("-productVersion").output().ok()?;
    let ver = String::from_utf8_lossy(&out.stdout);
    let major: u32 = ver.trim().split('.').next()?.parse().ok()?;
    (major < 14).then(|| format!("原生擷取需要 macOS 14 以上（目前為 {}），請改用系統預設", ver.trim()))
}

#[cfg(not(target_os = "macos"))]
fn platform_blocker() -> Option<String> {
    None
}

pub fn support() -> NativeShareSupport {
    if let Some(reason) = platform_blocker() {
        return NativeShareSupport {
            supported: false,
            platform: PLATFORM,
            reason: Some(reason),
            system_picker: USE_SYSTEM_PICKER,
            system_audio: false,
            encoder_backends: Vec::new(),
            video_codecs: Vec::new(),
        };
    }
    let encoder_backends = VideoEncoderBackend::list_available()
        .into_iter()
        .map(|b| format!("{b:?}"))
        .collect();
    let video_codecs = factory()
        .video_encoder_codecs(VideoEncoderBackend::Auto)
        .into_iter()
        .map(|c| format!("{c:?}"))
        .collect();
    let audio = meetp2p_capture::system_audio_support();
    NativeShareSupport {
        supported: true,
        platform: PLATFORM,
        reason: None,
        system_picker: USE_SYSTEM_PICKER,
        system_audio: audio.supported && audio.excludes_self,
        encoder_backends,
        video_codecs,
    }
}

pub fn list_sources() -> Result<Vec<NativeSource>, NativeShareError> {
    os_list_sources()
}

pub fn preview_source(kind: crate::SourceKind, source_id: Option<&str>) -> Option<String> {
    os_preview_source(kind, source_id)
}

fn start_os_capture(opts: &StartOptions, sink: Arc<FrameSink>) -> Result<OsCapture, NativeShareError> {
    #[cfg(target_os = "windows")]
    {
        OsCapture::start(opts.kind, opts.source_id.as_deref(), sink)
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        OsCapture::start(opts.kind, opts.source_id.as_deref(), sink, opts.max_fps)
    }
}

// ---------------------------------------------------------------- system audio

/// Feeds 10 ms i16 frames into libwebrtc from the existing loopback capture (which excludes this
/// process tree, so other participants' voices are not echoed back).
fn start_audio(
    source: NativeAudioSource,
    events: EventSink,
) -> Result<SystemAudioCapture, NativeShareError> {
    use meetp2p_capture::system_audio::{CHANNELS, SAMPLE_RATE};
    const FRAMES_10MS: usize = (SAMPLE_RATE / 100) as usize;

    // Bounded: if libwebrtc stops draining, drop audio rather than grow memory.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<i16>>(50);
    tokio::spawn(async move {
        while let Some(samples) = rx.recv().await {
            let frame = AudioFrame {
                data: samples.into(),
                sample_rate: SAMPLE_RATE,
                num_channels: CHANNELS as u32,
                samples_per_channel: FRAMES_10MS as u32,
            };
            if source.capture_frame(&frame).await.is_err() {
                break;
            }
        }
    });

    let mut pending: Vec<i16> = Vec::with_capacity(FRAMES_10MS * CHANNELS as usize * 2);
    let chunk = FRAMES_10MS * CHANNELS as usize;
    meetp2p_capture::start_system_audio(
        Box::new(move |samples: &[f32]| {
            pending.extend(samples.iter().map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16));
            while pending.len() >= chunk {
                let rest = pending.split_off(chunk);
                let frame = std::mem::replace(&mut pending, rest);
                let _ = tx.try_send(frame);
            }
        }),
        Box::new(move |reason: String| events(ShareEvent::AudioEnded { reason })),
    )
    .map_err(|e| NativeShareError::Capture(e.to_string()))
}

// ---------------------------------------------------------------- session

struct PeerEntry {
    pc: PeerConnection,
    /// Remote candidates that arrived before the answer.
    pending: Vec<IceCandidate>,
    has_answer: bool,
}

/// A running native screen share. Clone-free; wrap in `Arc` to share.
pub struct NativeShare {
    stream_id: String,
    video_track: RtcVideoTrack,
    audio_track: Option<RtcAudioTrack>,
    config: RtcConfiguration,
    max_bitrate_bps: u64,
    max_fps: u32,
    preferred_codec: Option<String>,
    events: EventSink,
    peers: Mutex<HashMap<String, PeerEntry>>,
    capture: Mutex<Option<OsCapture>>,
    refresher: Mutex<Option<Refresher>>,
    audio: Mutex<Option<SystemAudioCapture>>,
    sink: Arc<FrameSink>,
    stopped: AtomicBool,
}

impl NativeShare {
    /// Starts capturing. Must be called inside a Tokio runtime.
    pub async fn start(opts: StartOptions, events: EventSink) -> Result<Self, NativeShareError> {
        let factory = factory();
        let source = NativeVideoSource::new(VideoResolution { width: 1920, height: 1080 }, true);
        let (first_tx, first_rx) = std_mpsc::sync_channel(1);
        let sink = FrameSink::new(source.clone(), events.clone(), opts.max_fps, first_tx);
        let capture = start_os_capture(&opts, sink.clone())?;

        // Surface an immediate failure (permission, vanished source) as an error from start,
        // instead of a "successful" share that never shows anything. Skipped for the system
        // picker, where the user may take a while to choose.
        if !USE_SYSTEM_PICKER {
            let wait = tokio::task::spawn_blocking(move || first_rx.recv_timeout(FIRST_FRAME_WAIT));
            if let Ok(Ok(FirstResult::Failed(reason))) = wait.await {
                drop(capture);
                return Err(NativeShareError::Capture(reason));
            }
        }
        let refresher = Refresher::spawn(sink.clone());

        let uid = libwebrtc::native::create_random_uuid();
        let stream_id = format!("native-screen-{uid}");
        let video_track = factory.create_video_track(&format!("native-video-{uid}"), source);

        let mut audio_track = None;
        let mut audio = None;
        if opts.include_audio {
            let audio_source = NativeAudioSource::new(
                AudioSourceOptions { echo_cancellation: false, noise_suppression: false, auto_gain_control: false },
                meetp2p_capture::system_audio::SAMPLE_RATE,
                meetp2p_capture::system_audio::CHANNELS as u32,
                100,
            );
            match start_audio(audio_source.clone(), events.clone()) {
                Ok(cap) => {
                    audio_track = Some(factory.create_audio_track(&format!("native-audio-{uid}"), audio_source));
                    audio = Some(cap);
                }
                Err(e) => events(ShareEvent::AudioEnded { reason: e.to_string() }),
            }
        }

        let mut config = RtcConfiguration::default();
        if !opts.ice_servers.is_empty() {
            config.ice_servers = vec![IceServer {
                urls: opts.ice_servers.clone(),
                username: String::new(),
                password: String::new(),
            }];
        }

        let preferred_codec = opts
            .preferred_codec
            .clone()
            .or_else(|| std::env::var("MEETP2P_NATIVE_CODEC").ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| Some(default_preferred_codec()));

        Ok(Self {
            stream_id,
            video_track,
            audio_track,
            config,
            max_bitrate_bps: opts.max_bitrate_bps,
            max_fps: opts.max_fps,
            preferred_codec,
            events,
            peers: Mutex::new(HashMap::new()),
            capture: Mutex::new(Some(capture)),
            refresher: Mutex::new(Some(refresher)),
            audio: Mutex::new(audio),
            sink,
            stopped: AtomicBool::new(false),
        })
    }

    /// The MediaStream id viewers will see (announce it as the "screen" stream).
    pub fn stream_id(&self) -> &str {
        &self.stream_id
    }

    pub fn has_audio(&self) -> bool {
        self.audio_track.is_some()
    }

    fn ensure_running(&self) -> Result<(), NativeShareError> {
        if self.stopped.load(Ordering::SeqCst) {
            Err(NativeShareError::Stopped)
        } else {
            Ok(())
        }
    }

    /// (Re)creates the send-only connection to `peer_id` and returns the SDP offer.
    pub async fn create_offer(&self, peer_id: &str) -> Result<String, NativeShareError> {
        self.ensure_running()?;
        self.remove_peer(peer_id);

        let rtc = |e: libwebrtc::RtcError| NativeShareError::Rtc(e.message);
        let pc = factory().create_peer_connection(self.config.clone()).map_err(rtc)?;

        let events = self.events.clone();
        let pid = peer_id.to_string();
        pc.on_ice_candidate(Some(Box::new(move |c: IceCandidate| {
            events(ShareEvent::IceCandidate {
                peer_id: pid.clone(),
                candidate: c.candidate(),
                sdp_mid: c.sdp_mid(),
                sdp_mline_index: c.sdp_mline_index(),
            });
        })));
        let events = self.events.clone();
        let pid = peer_id.to_string();
        pc.on_connection_state_change(Some(Box::new(move |s: PeerConnectionState| {
            events(ShareEvent::PeerState { peer_id: pid.clone(), state: state_name(s).into() });
        })));

        let sender = pc.add_track(self.video_track.clone().into(), &[&self.stream_id]).map_err(rtc)?;
        if let Some(pref) = &self.preferred_codec {
            apply_codec_preference(&pc, &self.video_track.id(), pref);
        }
        let mut params = sender.parameters();
        // Screen content: keep text sharp, give up frame rate first.
        params.set_degradation_preference(DegradationPreference::MaintainResolution);
        if let Some(enc) = params.encodings.first_mut() {
            enc.max_bitrate = Some(self.max_bitrate_bps);
            enc.max_framerate = Some(self.max_fps as f64);
        }
        if let Err(e) = sender.set_parameters(params) {
            tracing::warn!(error = %e.message, "native share: set_parameters failed");
        }
        // Start BWE at 2.5 Mbps (clamped to cap) so screen text is sharp from the first frames
        // instead of ramping slowly from ~300 kbps while the screen is mostly static.
        // Local loopback preview has zero network cost, so start & floor it near the cap.
        let max = self.max_bitrate_bps.max(100_000);
        let is_local_preview = peer_id == "__local_preview__";
        let min = if is_local_preview { 6_000_000_u64.min(max) } else { 500_000_u64.min(max) };
        let start = if is_local_preview { max } else { 2_500_000_u64.clamp(min, max) };
        if let Err(e) = pc.set_bitrate(BitrateSettings {
            min_bitrate_bps: Some(min),
            start_bitrate_bps: Some(start),
            max_bitrate_bps: Some(max),
        }) {
            tracing::warn!(error = %e.message, "native share: set_bitrate failed");
        }
        if let Some(audio) = &self.audio_track {
            pc.add_track(audio.clone().into(), &[&self.stream_id]).map_err(rtc)?;
        }

        let offer = pc.create_offer(OfferOptions::default()).await.map_err(rtc)?;
        let sdp = offer.to_string();
        pc.set_local_description(offer).await.map_err(rtc)?;

        self.peers
            .lock()
            .unwrap()
            .insert(peer_id.to_string(), PeerEntry { pc, pending: Vec::new(), has_answer: false });
        Ok(sdp)
    }

    pub async fn accept_answer(&self, peer_id: &str, sdp: &str) -> Result<(), NativeShareError> {
        self.ensure_running()?;
        let pc = self.peer(peer_id)?;
        let desc = SessionDescription::parse(sdp, SdpType::Answer)
            .map_err(|e| NativeShareError::Rtc(format!("{e:?}")))?;
        pc.set_remote_description(desc).await.map_err(|e| NativeShareError::Rtc(e.message))?;
        let pending = {
            let mut peers = self.peers.lock().unwrap();
            match peers.get_mut(peer_id) {
                Some(entry) => {
                    entry.has_answer = true;
                    std::mem::take(&mut entry.pending)
                }
                None => Vec::new(),
            }
        };
        for c in pending {
            if let Err(e) = pc.add_ice_candidate(c).await {
                tracing::debug!(error = %e.message, "native share: late candidate rejected");
            }
        }
        Ok(())
    }

    pub async fn add_remote_candidate(
        &self,
        peer_id: &str,
        candidate: &str,
        sdp_mid: &str,
        sdp_mline_index: i32,
    ) -> Result<(), NativeShareError> {
        self.ensure_running()?;
        let c = IceCandidate::parse(sdp_mid, sdp_mline_index, candidate)
            .map_err(|e| NativeShareError::Rtc(format!("{e:?}")))?;
        let pc = {
            let mut peers = self.peers.lock().unwrap();
            let entry = peers.get_mut(peer_id).ok_or_else(|| NativeShareError::UnknownPeer(peer_id.into()))?;
            if !entry.has_answer {
                entry.pending.push(c);
                return Ok(());
            }
            entry.pc.clone()
        };
        pc.add_ice_candidate(c).await.map_err(|e| NativeShareError::Rtc(e.message))
    }

    /// Applies the per-viewer budget computed by the UI's bitrate planner.
    pub fn set_peer_limits(&self, peer_id: &str, max_bitrate_bps: u64, max_fps: f64) -> Result<(), NativeShareError> {
        let pc = self.peer(peer_id)?;
        for sender in pc.senders() {
            let Some(track) = sender.track() else { continue };
            if track.id() != self.video_track.id() {
                continue;
            }
            let mut params = sender.parameters();
            if let Some(enc) = params.encodings.first_mut() {
                enc.max_bitrate = Some(max_bitrate_bps.min(self.max_bitrate_bps));
                enc.max_framerate = Some(max_fps.min(self.max_fps as f64));
            }
            sender.set_parameters(params).map_err(|e| NativeShareError::Rtc(e.message))?;
        }
        let effective_max = max_bitrate_bps.min(self.max_bitrate_bps).max(100_000);
        let is_local_preview = peer_id == "__local_preview__";
        let min = if is_local_preview { 6_000_000_u64.min(effective_max) } else { 300_000_u64.min(effective_max) };
        if let Err(e) = pc.set_bitrate(BitrateSettings {
            min_bitrate_bps: Some(min),
            start_bitrate_bps: is_local_preview.then_some(effective_max),
            max_bitrate_bps: Some(effective_max),
        }) {
            tracing::warn!(error = %e.message, "native share: set_bitrate update failed");
        }
        Ok(())
    }

    fn peer(&self, peer_id: &str) -> Result<PeerConnection, NativeShareError> {
        self.peers
            .lock()
            .unwrap()
            .get(peer_id)
            .map(|e| e.pc.clone())
            .ok_or_else(|| NativeShareError::UnknownPeer(peer_id.into()))
    }

    pub fn remove_peer(&self, peer_id: &str) {
        if let Some(entry) = self.peers.lock().unwrap().remove(peer_id) {
            entry.pc.close();
        }
    }

    pub fn peer_ids(&self) -> Vec<String> {
        self.peers.lock().unwrap().keys().cloned().collect()
    }

    pub async fn stats(&self) -> ShareStats {
        let capture = self.sink.stats();

        let peers: Vec<(String, PeerConnection)> =
            self.peers.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.pc.clone())).collect();
        let mut out = Vec::new();
        for (peer_id, pc) in peers {
            let mut s = PeerSendStats {
                peer_id,
                state: state_name(pc.connection_state()).into(),
                ..Default::default()
            };
            if let Ok(reports) = pc.get_stats().await {
                let codecs: HashMap<String, String> = reports
                    .iter()
                    .filter_map(|r| match r {
                        RtcStats::Codec(c) => Some((c.rtc.id.clone(), c.codec.mime_type.clone())),
                        _ => None,
                    })
                    .collect();
                for r in &reports {
                    match r {
                        RtcStats::OutboundRtp(o) if o.stream.kind == "video" => {
                            s.codec = codecs.get(&o.stream.codec_id).cloned().unwrap_or_default();
                            s.encoder = o.outbound.encoder_implementation.clone();
                            s.hardware_encoder = o.outbound.power_efficient_encoder;
                            s.width = o.outbound.frame_width;
                            s.height = o.outbound.frame_height;
                            s.fps = o.outbound.frames_per_second;
                            s.frames_encoded = o.outbound.frames_encoded;
                            s.frames_sent = o.outbound.frames_sent;
                            s.bytes_sent = o.sent.bytes_sent;
                            s.target_bitrate = o.outbound.target_bitrate;
                            s.quality_limitation = format!("{:?}", o.outbound.quality_limitation_reason);
                            if o.outbound.frames_encoded > 0 {
                                s.avg_encode_ms = o.outbound.total_encode_time * 1000.0 / o.outbound.frames_encoded as f64;
                            }
                        }
                        RtcStats::RemoteInboundRtp(r) if r.stream.kind == "video" => {
                            s.rtt_ms = r.remote_inbound.round_trip_time * 1000.0;
                        }
                        _ => {}
                    }
                }
            }
            out.push(s);
        }
        ShareStats { capture, peers: out }
    }

    /// Stops capture, audio and every connection. Idempotent.
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        self.sink.close();
        drop(self.refresher.lock().unwrap().take());
        if let Some(mut cap) = self.capture.lock().unwrap().take() {
            cap.stop();
        }
        if let Some(audio) = self.audio.lock().unwrap().take() {
            audio.stop();
        }
        for (_, entry) in self.peers.lock().unwrap().drain() {
            entry.pc.close();
        }
    }
}

impl Drop for NativeShare {
    fn drop(&mut self) {
        self.stop();
    }
}

fn apply_codec_preference(pc: &PeerConnection, video_track_id: &str, preferred: &str) {
    let target = format!(
        "video/{}",
        preferred.trim().trim_start_matches("video/").trim_start_matches("VIDEO/")
    );
    let caps = factory().get_rtp_sender_capabilities(MediaType::Video).codecs;
    let mut matched = Vec::new();
    let mut aux = Vec::new();
    let mut rest = Vec::new();
    for c in caps {
        if c.mime_type.eq_ignore_ascii_case(&target) {
            matched.push(c);
        } else if c.mime_type.eq_ignore_ascii_case("video/rtx")
            || c.mime_type.eq_ignore_ascii_case("video/red")
            || c.mime_type.eq_ignore_ascii_case("video/ulpfec")
        {
            aux.push(c);
        } else {
            rest.push(c);
        }
    }
    if matched.is_empty() {
        tracing::warn!(preferred, "native share: preferred codec not in sender capabilities");
        return;
    }
    matched.extend(aux);
    matched.extend(rest);
    for t in pc.transceivers() {
        if t.sender().track().is_some_and(|tr| tr.id() == video_track_id) {
            if let Err(e) = t.set_codec_preferences(matched) {
                tracing::warn!(error = %e.message, preferred, "native share: set_codec_preferences failed");
            }
            break;
        }
    }
}

fn default_preferred_codec() -> String {
    let hw_has_h264 = VideoEncoderBackend::list_available()
        .into_iter()
        .filter(|b| {
            matches!(
                b,
                VideoEncoderBackend::Hardware
                    | VideoEncoderBackend::VideoToolbox
                    | VideoEncoderBackend::Nvenc
                    | VideoEncoderBackend::Vaapi
            )
        })
        .any(|b| {
            factory()
                .video_encoder_codecs(b)
                .iter()
                .any(|c| matches!(c, libwebrtc::video_codec::VideoCodec::H264))
        });
    select_default_codec(hw_has_h264).to_string()
}

fn select_default_codec(hw_has_h264: bool) -> &'static str {
    if hw_has_h264 { "H264" } else { "VP9" }
}

fn state_name(s: PeerConnectionState) -> &'static str {
    match s {
        PeerConnectionState::New => "new",
        PeerConnectionState::Connecting => "connecting",
        PeerConnectionState::Connected => "connected",
        PeerConnectionState::Disconnected => "disconnected",
        PeerConnectionState::Failed => "failed",
        PeerConnectionState::Closed => "closed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_codec_prefers_h264_when_hardware_available_and_falls_back_to_vp9() {
        assert_eq!(select_default_codec(true), "H264");
        assert_eq!(select_default_codec(false), "VP9");
    }
}
