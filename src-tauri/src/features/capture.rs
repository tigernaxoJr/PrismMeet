use meetp2p_capture::{CaptureSelection, CaptureTargetList};
use tauri::State;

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
