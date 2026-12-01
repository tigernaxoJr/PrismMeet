use meetp2p_capture::{CaptureSelection, CaptureTargetList, SystemAudioSupport};
use tauri::State;
use tauri::ipc::{Channel, InvokeResponseBody};

use crate::AppState;

#[tauri::command]
pub async fn list_capture_targets() -> Result<CaptureTargetList, String> {
    meetp2p_capture::list_targets().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn start_native_capture(
    state: State<'_, AppState>,
    selection: CaptureSelection,
) -> Result<(), String> {
    let session = meetp2p_capture::start_capture(selection).map_err(|e| e.to_string())?;
    let mut guard = state.capture.write().await;
    if let Some(prev) = guard.take() {
        prev.stop();
    }
    *guard = Some(session);
    Ok(())
}

#[tauri::command]
pub async fn stop_native_capture(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(prev) = state.capture.write().await.take() {
        prev.stop();
    }
    Ok(())
}

// ---------------------------------------------------------------- system audio (screen-share audio)

/// What this build can capture as screen-share audio on this OS.
#[tauri::command]
pub fn system_audio_status() -> SystemAudioSupport {
    meetp2p_capture::system_audio_support()
}

/// Start capturing system audio (excluding this app's own playback) and stream it to the page.
///
/// `on_audio` receives raw little-endian interleaved stereo f32 PCM chunks as ArrayBuffers,
/// and a single JSON `{ "ended": "<reason>" }` message if capture dies on its own.
#[tauri::command]
pub async fn start_system_audio(
    state: State<'_, AppState>,
    on_audio: Channel,
) -> Result<SystemAudioSupport, String> {
    stop_system_audio_inner(&state).await;

    let chunk_ch = on_audio.clone();
    let end_ch = on_audio;
    let capture = tauri::async_runtime::spawn_blocking(move || {
        meetp2p_capture::start_system_audio(
            Box::new(move |samples: &[f32]| {
                let mut bytes = Vec::with_capacity(samples.len() * 4);
                for s in samples {
                    bytes.extend_from_slice(&s.to_le_bytes());
                }
                let _ = chunk_ch.send(InvokeResponseBody::Raw(bytes));
            }),
            Box::new(move |reason: String| {
                let msg = serde_json::json!({ "ended": reason }).to_string();
                let _ = end_ch.send(InvokeResponseBody::Json(msg));
            }),
        )
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;

    *state.system_audio.lock().map_err(|e| e.to_string())? = Some(capture);
    Ok(meetp2p_capture::system_audio_support())
}

#[tauri::command]
pub async fn stop_system_audio(state: State<'_, AppState>) -> Result<(), String> {
    stop_system_audio_inner(&state).await;
    Ok(())
}

async fn stop_system_audio_inner(state: &AppState) {
    let prev = state.system_audio.lock().ok().and_then(|mut g| g.take());
    if let Some(capture) = prev {
        // Joining the capture thread can block briefly; keep it off the async runtime.
        let _ = tauri::async_runtime::spawn_blocking(move || capture.stop()).await;
    }
}
