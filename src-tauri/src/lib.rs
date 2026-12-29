mod features;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use meetp2p_capture::{CaptureSession, SystemAudioCapture};
use meetp2p_gateway::{GatewayPolicy, ResourceGateway};
use meetp2p_native_share::NativeShare;
use meetp2p_p2p::{RoomGuest, RoomHost};
use tauri::Manager;
use tokio::sync::RwLock;

pub enum ActiveSession {
    Host {
        host: Arc<RoomHost>,
        display_name: String,
    },
    Guest {
        guest: Arc<RoomGuest>,
        display_name: String,
    },
}

pub struct AppState {
    pub session: RwLock<Option<ActiveSession>>,
    pub gateway: Arc<ResourceGateway>,
    pub capture: RwLock<Option<CaptureSession>>,
    pub system_audio: std::sync::Mutex<Option<SystemAudioCapture>>,
    pub native_share: RwLock<Option<Arc<NativeShare>>>,
    pub archive: features::archive::Archive,
    pub closing: AtomicBool,
}

impl Default for AppState {
    fn default() -> Self {
        let policy = Arc::new(GatewayPolicy::new());
        Self {
            session: RwLock::new(None),
            gateway: Arc::new(ResourceGateway::new(policy)),
            capture: RwLock::new(None),
            system_audio: std::sync::Mutex::new(None),
            native_share: RwLock::new(None),
            archive: Default::default(),
            closing: AtomicBool::new(false),
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "meetp2p=info".into()),
        )
        .init();

    let builder = tauri::Builder::default().manage(AppState::default());
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    let builder = builder.manage(features::recorder::Recorder::default());
    builder
        .invoke_handler(tauri::generate_handler![
            #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
            features::recorder::recorder_start,
            #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
            features::recorder::recorder_add_track,
            #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
            features::recorder::recorder_push,
            #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
            features::recorder::recorder_stop,
            #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
            features::recorder::recorder_reveal,
            features::archive::archive_configure,
            features::archive::archive_pick_root,
            features::archive::archive_reveal,
            features::archive::archive_fetch,
            features::archive::archive_cancel,
            features::archive::archive_set_paused,
            features::room::create_room,
            features::room::join_room,
            features::room::leave_room,
            features::room::admit_peer,
            features::room::set_auto_admit,
            features::room::revoke_peer,
            features::room::send_chat,
            features::room::pick_and_share_file,
            features::room::download_file,
            features::room::send_rtc_signal,
            features::resource::register_resource,
            features::resource::list_resources,
            features::resource::grant_resource,
            features::resource::revoke_resource,
            features::resource::invoke_resource,
            features::capture::list_capture_targets,
            features::capture::start_native_capture,
            features::capture::stop_native_capture,
            features::capture::system_audio_status,
            features::capture::start_system_audio,
            features::capture::stop_system_audio,
            features::native_share::native_share_support,
            features::native_share::native_share_sources,
            features::native_share::native_share_preview,
            features::native_share::native_share_start,
            features::native_share::native_share_offer,
            features::native_share::native_share_answer,
            features::native_share::native_share_candidate,
            features::native_share::native_share_set_limits,
            features::native_share::native_share_remove_peer,
            features::native_share::native_share_stats,
            features::native_share::native_share_stop,
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<AppState>();
                if state.closing.swap(true, Ordering::SeqCst) {
                    return;
                }
                api.prevent_close();
                let win = window.clone();
                tauri::async_runtime::spawn(async move {
                    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
                    {
                        let app = win.app_handle().clone();
                        let _ = tauri::async_runtime::spawn_blocking(move || {
                            features::recorder::finish_on_close(&app)
                        })
                        .await;
                    }
                    let state = win.state::<AppState>();
                    let _ = tokio::time::timeout(
                        Duration::from_secs(2),
                        features::room::close_active_session(&state),
                    )
                    .await;
                    let _ = win.close();
                });
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running PrismMeet");
}
