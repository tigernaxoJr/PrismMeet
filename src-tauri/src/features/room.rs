use std::sync::Arc;

use meetp2p_p2p::{RoomEvent, RoomGuest, RoomHost};
use meetp2p_protocol::{sanitize_filename, PeerRole, WireMessage};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::mpsc;

use crate::{ActiveSession, AppState};

#[derive(Debug, Serialize)]
pub struct RoomSessionInfo {
    pub room_name: String,
    pub peer_id: String,
    pub display_name: String,
    pub role: PeerRole,
    pub ticket: Option<String>,
    pub auto_admit: bool,
}

fn forward_events(app: AppHandle, mut rx: mpsc::UnboundedReceiver<RoomEvent>) {
    tauri::async_runtime::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if matches!(ev, RoomEvent::PromotionRequired) {
                let state = app.state::<AppState>();
                let promoted = {
                    let guard = state.session.read().await;
                    match guard.as_ref() {
                        Some(ActiveSession::Guest { guest, display_name }) => {
                            guest.take_promotion_context().await.map(|ctx| (ctx, display_name.clone()))
                        }
                        _ => None,
                    }
                };

                if let Some((ctx, display_name)) = promoted {
                    match RoomHost::start_from_failover(ctx, Arc::clone(&state.gateway)).await {
                        Ok((host, host_rx)) => {
                            *state.session.write().await = Some(ActiveSession::Host {
                                host,
                                display_name,
                            });
                            forward_events(app.clone(), host_rx);
                            break;
                        }
                        Err(err) => {
                            let _ = app.emit(
                                "meetp2p://room-event",
                                RoomEvent::Revoked {
                                    reason: format!("接任房主失敗：{err}"),
                                },
                            );
                            break;
                        }
                    }
                }
                continue;
            }
            app.state::<AppState>().archive.on_room_event(&app, &ev);
            let _ = app.emit("meetp2p://room-event", ev);
        }
    });
}

#[tauri::command]
pub async fn create_room(
    app: AppHandle,
    state: State<'_, AppState>,
    room_name: String,
    display_name: String,
    auto_admit: Option<bool>,
) -> Result<RoomSessionInfo, String> {
    let (host, events_rx) =
        RoomHost::start(room_name.clone(), display_name.clone(), Arc::clone(&state.gateway))
            .await
            .map_err(|e| e.to_string())?;

    let auto = auto_admit.unwrap_or(false);
    if auto {
        host.set_auto_admit(true).await;
    }

    let ticket = host.encoded_ticket().map_err(|e| e.to_string())?;
    let peer_id = host.peer_id().to_string();

    forward_events(app, events_rx);

    *state.session.write().await = Some(ActiveSession::Host {
        host,
        display_name: display_name.clone(),
    });

    Ok(RoomSessionInfo {
        room_name,
        peer_id,
        display_name,
        role: PeerRole::Host,
        ticket: Some(ticket),
        auto_admit: auto,
    })
}

#[tauri::command]
pub async fn join_room(
    app: AppHandle,
    state: State<'_, AppState>,
    ticket: String,
    display_name: String,
) -> Result<RoomSessionInfo, String> {
    let (guest, parsed_ticket, events_rx) = RoomGuest::join(&ticket, display_name.clone())
        .await
        .map_err(|e| e.to_string())?;

    let peer_id = guest.peer_id().to_string();
    forward_events(app, events_rx);

    *state.session.write().await = Some(ActiveSession::Guest {
        guest,
        display_name: display_name.clone(),
    });

    Ok(RoomSessionInfo {
        room_name: parsed_ticket.room_name,
        peer_id,
        display_name,
        role: PeerRole::Guest,
        ticket: None,
        auto_admit: false,
    })
}

/// Closes any active P2P host/guest session so peers immediately observe departure/handover.
pub async fn close_active_session(state: &AppState) {
    state.archive.close();
    if let Some(share) = state.native_share.write().await.take() {
        let _ = tauri::async_runtime::spawn_blocking(move || share.stop()).await;
    }
    let prev = state.session.write().await.take();
    if let Some(session) = prev {
        match session {
            ActiveSession::Host { host, .. } => host.close().await,
            ActiveSession::Guest { guest, .. } => guest.close().await,
        }
    }
}

#[tauri::command]
pub async fn leave_room(state: State<'_, AppState>) -> Result<(), String> {
    close_active_session(&state).await;
    Ok(())
}

#[tauri::command]
pub async fn admit_peer(state: State<'_, AppState>, peer_id: String) -> Result<(), String> {
    let guard = state.session.read().await;
    let Some(ActiveSession::Host { host, .. }) = guard.as_ref() else {
        return Err("only room host can admit peers".into());
    };
    host.admit_peer(&peer_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_auto_admit(state: State<'_, AppState>, enabled: bool) -> Result<(), String> {
    let guard = state.session.read().await;
    let Some(ActiveSession::Host { host, .. }) = guard.as_ref() else {
        return Err("only room host can change join approval".into());
    };
    host.set_auto_admit(enabled).await;
    Ok(())
}

#[tauri::command]
pub async fn revoke_peer(
    state: State<'_, AppState>,
    peer_id: String,
    reason: Option<String>,
) -> Result<(), String> {
    let guard = state.session.read().await;
    let Some(ActiveSession::Host { host, .. }) = guard.as_ref() else {
        return Err("only room host can revoke peers".into());
    };
    host.revoke_peer(&peer_id, reason.unwrap_or_else(|| "revoked by host".into()))
        .await;
    Ok(())
}

#[tauri::command]
pub async fn send_chat(state: State<'_, AppState>, text: String) -> Result<(), String> {
    let guard = state.session.read().await;
    match guard.as_ref() {
        Some(ActiveSession::Host { host, display_name }) => {
            host.broadcast_chat(host.peer_id().to_string(), display_name.clone(), text)
                .await;
            Ok(())
        }
        Some(ActiveSession::Guest {
            guest,
            display_name,
        }) => guest
            .send(WireMessage::Chat {
                msg_id: String::new(),
                from_peer_id: guest.peer_id().to_string(),
                display_name: display_name.clone(),
                text,
                timestamp_ms: 0,
            })
            .await
            .map_err(|e| e.to_string()),
        None => Err("not in a room".into()),
    }
}

#[tauri::command]
pub async fn pick_and_share_file(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let Some(picked) = rfd::AsyncFileDialog::new().pick_file().await else {
        return Ok(None);
    };
    let path = picked.path().to_path_buf();

    let guard = state.session.read().await;
    match guard.as_ref() {
        Some(ActiveSession::Host { host, .. }) => host
            .announce_local_file(path)
            .await
            .map(Some)
            .map_err(|e| e.to_string()),
        Some(ActiveSession::Guest { guest, .. }) => guest
            .announce_local_file(path)
            .await
            .map(Some)
            .map_err(|e| e.to_string()),
        None => Err("not in a room".into()),
    }
}

#[tauri::command]
pub async fn download_file(
    state: State<'_, AppState>,
    file_id: String,
    filename: String,
    total_bytes: u64,
) -> Result<bool, String> {
    let safe_name = sanitize_filename(&filename);
    let Some(target) = rfd::AsyncFileDialog::new()
        .set_file_name(&safe_name)
        .save_file()
        .await
    else {
        return Ok(false);
    };
    let dest = target.path().to_path_buf();

    let guard = state.session.read().await;
    match guard.as_ref() {
        Some(ActiveSession::Host { host, .. }) => {
            host.download_file(file_id, total_bytes, dest)
                .await
                .map_err(|e| e.to_string())?;
            Ok(true)
        }
        Some(ActiveSession::Guest { guest, .. }) => {
            guest.download_file(file_id, total_bytes, dest).await;
            Ok(true)
        }
        None => Err("not in a room".into()),
    }
}

#[tauri::command]
pub async fn send_rtc_signal(
    state: State<'_, AppState>,
    to_peer_id: String,
    payload: serde_json::Value,
) -> Result<(), String> {
    let guard = state.session.read().await;
    match guard.as_ref() {
        Some(ActiveSession::Host { host, .. }) => {
            host.relay_signal(host.peer_id().to_string(), to_peer_id, payload)
                .await;
            Ok(())
        }
        Some(ActiveSession::Guest { guest, .. }) => guest
            .send(WireMessage::RtcSignal {
                from_peer_id: guest.peer_id().to_string(),
                to_peer_id,
                payload,
            })
            .await
            .map_err(|e| e.to_string()),
        None => Err("not in a room".into()),
    }
}
