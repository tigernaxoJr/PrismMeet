use std::path::PathBuf;

use meetp2p_gateway::{RegisteredResource, ResourceTarget};
use meetp2p_protocol::{ResourceDescriptor, WireMessage};
use serde::Deserialize;
use tauri::State;

use crate::{ActiveSession, AppState};

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RegisterResourceInput {
    PrivateAi {
        resource_id: String,
        name: String,
        endpoint_url: String,
        model: String,
        api_key: Option<String>,
    },
    ReadonlyDoc {
        resource_id: String,
        name: String,
        file_path: String,
    },
}

#[tauri::command]
pub async fn register_resource(
    state: State<'_, AppState>,
    input: RegisterResourceInput,
) -> Result<Vec<ResourceDescriptor>, String> {
    let resource = match input {
        RegisterResourceInput::PrivateAi {
            resource_id,
            name,
            endpoint_url,
            model,
            api_key,
        } => RegisteredResource {
            resource_id,
            name,
            allowed_actions: vec!["chat".into()],
            target: ResourceTarget::PrivateAi {
                endpoint_url,
                model,
                api_key,
            },
        },
        RegisterResourceInput::ReadonlyDoc {
            resource_id,
            name,
            file_path,
        } => RegisteredResource {
            resource_id,
            name,
            allowed_actions: vec!["read".into()],
            target: ResourceTarget::ReadonlyDoc {
                file_path: PathBuf::from(file_path),
            },
        },
    };
    state.gateway.policy().register_resource(resource);
    Ok(state.gateway.policy().list_resources())
}

#[tauri::command]
pub async fn list_resources(state: State<'_, AppState>) -> Result<Vec<ResourceDescriptor>, String> {
    Ok(state.gateway.policy().list_resources())
}

#[tauri::command]
pub async fn grant_resource(
    state: State<'_, AppState>,
    peer_id: String,
    resource_id: String,
) -> Result<(), String> {
    let guard = state.session.read().await;
    let Some(ActiveSession::Host { host, .. }) = guard.as_ref() else {
        return Err("only room host can grant resources".into());
    };
    if !state.gateway.policy().grant(&peer_id, &resource_id) {
        return Err(format!("resource not found: {resource_id}"));
    }
    host.push_resources(&peer_id).await;
    Ok(())
}

#[tauri::command]
pub async fn revoke_resource(
    state: State<'_, AppState>,
    peer_id: String,
    resource_id: String,
) -> Result<(), String> {
    let guard = state.session.read().await;
    let Some(ActiveSession::Host { host, .. }) = guard.as_ref() else {
        return Err("only room host can revoke resources".into());
    };
    state.gateway.policy().revoke_resource(&peer_id, &resource_id);
    host.push_resources(&peer_id).await;
    Ok(())
}

#[tauri::command]
pub async fn invoke_resource(
    state: State<'_, AppState>,
    request_id: String,
    resource_id: String,
    action: String,
    payload: serde_json::Value,
) -> Result<(), String> {
    let guard = state.session.read().await;
    match guard.as_ref() {
        Some(ActiveSession::Guest { guest, .. }) => guest
            .send(WireMessage::ResourceInvoke {
                request_id,
                resource_id,
                action,
                payload,
            })
            .await
            .map_err(|e| e.to_string()),
        Some(ActiveSession::Host { .. }) => {
            Err("host can access local resources directly".into())
        }
        None => Err("not in a room".into()),
    }
}
