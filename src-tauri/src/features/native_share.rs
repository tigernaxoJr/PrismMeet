//! Tauri commands for the native screen-share path (see `meetp2p-native-share`).
//!
//! Only signaling and small JSON travel over IPC; video frames stay inside libwebrtc.

use std::sync::Arc;

use meetp2p_native_share::{
    NativeShare, NativeShareSupport, NativeSource, ShareEvent, ShareStats, SourceKind, StartOptions,
};
use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;

use crate::AppState;

#[derive(Serialize)]
pub struct NativeShareStarted {
    stream_id: String,
    has_audio: bool,
}

async fn current(state: &AppState) -> Result<Arc<NativeShare>, String> {
    state
        .native_share
        .read()
        .await
        .clone()
        .ok_or_else(|| "原生分享尚未開始".to_string())
}

#[tauri::command]
pub async fn native_share_support() -> Result<NativeShareSupport, String> {
    // First call initialises libwebrtc's factory; keep it off the async workers.
    tauri::async_runtime::spawn_blocking(meetp2p_native_share::support)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn native_share_sources() -> Result<Vec<NativeSource>, String> {
    tauri::async_runtime::spawn_blocking(meetp2p_native_share::list_sources)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn native_share_preview(
    kind: SourceKind,
    source_id: Option<String>,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        meetp2p_native_share::preview_source(kind, source_id.as_deref())
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn native_share_start(
    state: State<'_, AppState>,
    options: StartOptions,
    on_event: Channel<ShareEvent>,
) -> Result<NativeShareStarted, String> {
    stop_inner(&state).await;
    let sink: meetp2p_native_share::EventSink = Arc::new(move |ev| {
        let _ = on_event.send(ev);
    });
    let share = NativeShare::start(options, sink).await.map_err(|e| e.to_string())?;
    let started = NativeShareStarted {
        stream_id: share.stream_id().to_string(),
        has_audio: share.has_audio(),
    };
    *state.native_share.write().await = Some(Arc::new(share));
    Ok(started)
}

#[tauri::command]
pub async fn native_share_offer(state: State<'_, AppState>, peer_id: String) -> Result<String, String> {
    current(&state).await?.create_offer(&peer_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn native_share_answer(
    state: State<'_, AppState>,
    peer_id: String,
    sdp: String,
) -> Result<(), String> {
    current(&state).await?.accept_answer(&peer_id, &sdp).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn native_share_candidate(
    state: State<'_, AppState>,
    peer_id: String,
    candidate: String,
    sdp_mid: String,
    sdp_mline_index: i32,
) -> Result<(), String> {
    current(&state)
        .await?
        .add_remote_candidate(&peer_id, &candidate, &sdp_mid, sdp_mline_index)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn native_share_set_limits(
    state: State<'_, AppState>,
    peer_id: String,
    max_bitrate_bps: u64,
    max_fps: f64,
) -> Result<(), String> {
    current(&state)
        .await?
        .set_peer_limits(&peer_id, max_bitrate_bps, max_fps)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn native_share_remove_peer(state: State<'_, AppState>, peer_id: String) -> Result<(), String> {
    if let Ok(share) = current(&state).await {
        share.remove_peer(&peer_id);
    }
    Ok(())
}

#[tauri::command]
pub async fn native_share_stats(state: State<'_, AppState>) -> Result<ShareStats, String> {
    Ok(current(&state).await?.stats().await)
}

#[derive(Serialize)]
pub struct LivePreviewFrame {
    seq: u32,
    data_url: String,
}

#[tauri::command]
pub async fn native_share_live_preview(
    state: State<'_, AppState>,
    after_seq: u32,
) -> Result<Option<LivePreviewFrame>, String> {
    Ok(current(&state)
        .await?
        .live_preview(after_seq)
        .map(|(seq, data_url)| LivePreviewFrame { seq, data_url }))
}

#[tauri::command]
pub async fn native_share_stop(state: State<'_, AppState>) -> Result<(), String> {
    stop_inner(&state).await;
    Ok(())
}

async fn stop_inner(state: &AppState) {
    let prev = state.native_share.write().await.take();
    if let Some(share) = prev {
        // Joins the capture/audio threads; keep that off the async workers.
        let _ = tauri::async_runtime::spawn_blocking(move || share.stop()).await;
    }
}
