use std::collections::HashMap;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use iroh::endpoint::Connection;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl};
use meetp2p_protocol::{
    sanitize_filename, RoomTicket, WireMessage, ALPN, STREAM_KIND_CONTROL, STREAM_KIND_FILE,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;

use crate::host::pull_file_over_conn;
use crate::{read_file_id, read_frame, stream_local_file, write_frame, P2pError, RoomEvent};

/// Guest Client: dials Room Master via iroh P2P QUIC using a one-time RoomTicket,
/// and supports streaming arbitrarily large files over dedicated QUIC streams.
pub struct RoomGuest {
    endpoint: Endpoint,
    conn: Connection,
    peer_id: String,
    display_name: String,
    shared_files: Arc<RwLock<HashMap<String, PathBuf>>>,
    outbound: mpsc::UnboundedSender<WireMessage>,
    events_tx: mpsc::UnboundedSender<RoomEvent>,
    shutdown: CancellationToken,
}

impl RoomGuest {
    pub async fn join(
        raw_ticket: &str,
        display_name: String,
    ) -> Result<(Self, RoomTicket, mpsc::UnboundedReceiver<RoomEvent>), P2pError> {
        let ticket = RoomTicket::decode(raw_ticket)?;
        let endpoint = Endpoint::bind(iroh::endpoint::presets::N0)
            .await
            .map_err(|e| P2pError::Iroh(e.to_string()))?;

        let peer_id = endpoint.id().to_string();
        let host_id = EndpointId::from_str(&ticket.host_endpoint_id)
            .map_err(|e| P2pError::Iroh(e.to_string()))?;

        let mut target = EndpointAddr::new(host_id);
        if let Some(relay_str) = &ticket.relay_url {
            if let Ok(relay_url) = RelayUrl::from_str(relay_str) {
                target = target.with_relay_url(relay_url);
            }
        }

        let conn = endpoint
            .connect(target, ALPN)
            .await
            .map_err(|e| P2pError::Iroh(e.to_string()))?;

        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| P2pError::Iroh(e.to_string()))?;

        send.write_u8(STREAM_KIND_CONTROL).await?;
        write_frame(
            &mut send,
            &WireMessage::JoinRequest {
                secret: ticket.secret.clone(),
                display_name: display_name.clone(),
            },
        )
        .await?;

        let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel();
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let shared_files: Arc<RwLock<HashMap<String, PathBuf>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let shutdown = CancellationToken::new();

        // Accept incoming file-pull streams (0x02) from Room Master for files this guest announced.
        let serve_conn = conn.clone();
        let serve_files = Arc::clone(&shared_files);
        let serve_cancel = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = serve_cancel.cancelled() => break,
                    bi = serve_conn.accept_bi() => {
                        let Ok((mut fsend, mut frecv)) = bi else { break };
                        let files = Arc::clone(&serve_files);
                        tokio::spawn(async move {
                            if frecv.read_u8().await.ok() != Some(STREAM_KIND_FILE) {
                                return;
                            }
                            if let Ok(file_id) = read_file_id(&mut frecv).await {
                                let path = files.read().await.get(&file_id).cloned();
                                if let Some(path) = path {
                                    let _ = stream_local_file(&path, &mut fsend).await;
                                    let _ = fsend.finish();
                                }
                            }
                        });
                    }
                }
            }
        });

        let w_cancel = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = w_cancel.cancelled() => break,
                    msg = outbound_rx.recv() => {
                        let Some(msg) = msg else { break };
                        if write_frame(&mut send, &msg).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let r_cancel = shutdown.clone();
        let r_events = events_tx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = r_cancel.cancelled() => break,
                    frame = read_frame(&mut recv) => {
                        let Ok(Some(msg)) = frame else { break };
                        match msg {
                            WireMessage::JoinDecision { admitted, reason, peers, resources } => {
                                if admitted {
                                    let _ = r_events.send(RoomEvent::PeersUpdated { peers });
                                    let _ = r_events.send(RoomEvent::ResourcesUpdated { resources });
                                } else {
                                    let _ = r_events.send(RoomEvent::Revoked {
                                        reason: reason.unwrap_or_else(|| "join denied".into()),
                                    });
                                    break;
                                }
                            }
                            WireMessage::PeerUpdated { peers } => {
                                let _ = r_events.send(RoomEvent::PeersUpdated { peers });
                            }
                            WireMessage::Chat { from_peer_id, display_name, text, timestamp_ms } => {
                                let _ = r_events.send(RoomEvent::ChatReceived {
                                    from_peer_id,
                                    display_name,
                                    text,
                                    timestamp_ms,
                                });
                            }
                            WireMessage::FileAnnounced {
                                file_id,
                                from_peer_id,
                                display_name,
                                filename,
                                size_bytes,
                                timestamp_ms,
                            } => {
                                let _ = r_events.send(RoomEvent::FileAnnounced {
                                    file_id,
                                    from_peer_id,
                                    display_name,
                                    filename,
                                    size_bytes,
                                    timestamp_ms,
                                });
                            }
                            WireMessage::RtcSignal { from_peer_id, to_peer_id, payload } => {
                                let _ = r_events.send(RoomEvent::RtcSignalReceived {
                                    from_peer_id,
                                    to_peer_id,
                                    payload,
                                });
                            }
                            WireMessage::ResourcesUpdated { resources } => {
                                let _ = r_events.send(RoomEvent::ResourcesUpdated { resources });
                            }
                            WireMessage::ResourceResult { request_id, ok, data, error } => {
                                let _ = r_events.send(RoomEvent::ResourceResultReceived {
                                    request_id,
                                    ok,
                                    data,
                                    error,
                                });
                            }
                            WireMessage::Revoked { reason } => {
                                let _ = r_events.send(RoomEvent::Revoked { reason });
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
        });

        Ok((
            Self {
                endpoint,
                conn,
                peer_id,
                display_name,
                shared_files,
                outbound: outbound_tx,
                events_tx,
                shutdown,
            },
            ticket,
            events_rx,
        ))
    }

    pub fn peer_id(&self) -> &str {
        &self.peer_id
    }

    pub fn send(&self, msg: WireMessage) -> Result<(), P2pError> {
        self.outbound
            .send(msg)
            .map_err(|_| P2pError::Iroh("connection closed".into()))
    }

    /// Announce a local file of any size to the room; bytes stream on-demand when peers download.
    pub async fn announce_local_file(&self, path: PathBuf) -> Result<String, P2pError> {
        let meta = tokio::fs::metadata(&path).await?;
        let filename = sanitize_filename(
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file"),
        );
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let file_id = format!("file-{ts}");

        self.shared_files.write().await.insert(file_id.clone(), path);
        self.send(WireMessage::FileAnnounced {
            file_id: file_id.clone(),
            from_peer_id: self.peer_id.clone(),
            display_name: self.display_name.clone(),
            filename,
            size_bytes: meta.len(),
            timestamp_ms: ts,
        })?;
        Ok(file_id)
    }

    /// Pull an announced file directly to disk via a dedicated QUIC stream with progress events.
    pub fn download_file(&self, file_id: String, total_bytes: u64, dest_path: PathBuf) {
        let conn = self.conn.clone();
        let events_tx = self.events_tx.clone();
        tokio::spawn(async move {
            if let Err(err) =
                pull_file_over_conn(&conn, &file_id, total_bytes, &dest_path, &events_tx).await
            {
                let _ = events_tx.send(RoomEvent::FileTransferProgress {
                    file_id,
                    transferred_bytes: 0,
                    total_bytes,
                    saved_path: None,
                    done: true,
                    error: Some(err.to_string()),
                });
            }
        });
    }

    pub async fn close(&self) {
        self.shutdown.cancel();
        self.conn.close(0u32.into(), b"leave");
        self.endpoint.close().await;
    }
}
