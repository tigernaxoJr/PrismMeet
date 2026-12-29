use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl};
use meetp2p_protocol::{
    ordered_successors, sanitize_filename, ChatRecord, FileRecord, PeerRole, PeerStatus,
    PeerSummary, RoomTicket, WireMessage, ALPN, STREAM_KIND_CONTROL, STREAM_KIND_FILE,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;

use crate::host::pull_file_over_conn;
use crate::{read_file_id, read_frame, stream_local_file, write_frame, P2pError, RoomEvent};

/// State transferred from a surviving RoomGuest when promoted to the new Room Master.
pub struct PromotionContext {
    pub endpoint: Endpoint,
    pub room_name: String,
    pub display_name: String,
    pub next_epoch: u64,
    pub prev_secret: String,
    pub admitted_peer_ids: HashSet<String>,
    pub local_shared_files: HashMap<String, PathBuf>,
    pub chat_history: Vec<ChatRecord>,
    pub file_history: Vec<FileRecord>,
}

struct GuestLink {
    conn: Connection,
    outbound: mpsc::UnboundedSender<WireMessage>,
    link_cancel: CancellationToken,
}

struct FailoverState {
    room_name: String,
    current_secret: String,
    current_epoch: u64,
    was_admitted: bool,
    latest_peers: Vec<PeerSummary>,
}

enum LoopExit {
    Shutdown,
    Revoked,
    Failover { handover_epoch: Option<u64> },
}

/// Guest Client: dials Room Master via iroh P2P QUIC using a one-time RoomTicket,
/// supports streaming arbitrarily large files, and automatically fails over when
/// the Room Master leaves or disconnects.
pub struct RoomGuest {
    endpoint: Endpoint,
    peer_id: String,
    display_name: String,
    link: Arc<RwLock<GuestLink>>,
    shared_files: Arc<RwLock<HashMap<String, PathBuf>>>,
    chat_history: Arc<RwLock<Vec<ChatRecord>>>,
    file_history: Arc<RwLock<Vec<FileRecord>>>,
    failover: Arc<RwLock<FailoverState>>,
    promotion_ctx: Arc<RwLock<Option<PromotionContext>>>,
    events_tx: mpsc::UnboundedSender<RoomEvent>,
    shutdown: CancellationToken,
}

impl RoomGuest {
    pub async fn join(
        raw_ticket: &str,
        display_name: String,
    ) -> Result<(Arc<Self>, RoomTicket, mpsc::UnboundedReceiver<RoomEvent>), P2pError> {
        let ticket = RoomTicket::decode(raw_ticket)?;

        // Bind with ALPN so this same Endpoint (and EndpointId) can be promoted to RoomHost on failover.
        let endpoint = Endpoint::builder(iroh::endpoint::presets::N0)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .map_err(|e| P2pError::Iroh(e.to_string()))?;

        let peer_id = endpoint.id().to_string();
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let shared_files: Arc<RwLock<HashMap<String, PathBuf>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let shutdown = CancellationToken::new();

        let (link, recv) = dial_host(
            &endpoint,
            &ticket.host_endpoint_id,
            ticket.relay_url.as_deref(),
            &ticket.direct_addrs,
            &ticket.secret,
            &display_name,
            None,
            Arc::clone(&shared_files),
        )
        .await?;

        let failover = Arc::new(RwLock::new(FailoverState {
            room_name: ticket.room_name.clone(),
            current_secret: ticket.secret.clone(),
            current_epoch: ticket.epoch,
            was_admitted: false,
            latest_peers: Vec::new(),
        }));

        let guest = Arc::new(Self {
            endpoint,
            peer_id,
            display_name,
            link: Arc::new(RwLock::new(link)),
            shared_files,
            chat_history: Arc::new(RwLock::new(Vec::new())),
            file_history: Arc::new(RwLock::new(Vec::new())),
            failover,
            promotion_ctx: Arc::new(RwLock::new(None)),
            events_tx,
            shutdown,
        });

        let runner = Arc::clone(&guest);
        tokio::spawn(async move {
            runner.lifecycle_loop(recv).await;
        });

        Ok((guest, ticket, events_rx))
    }

    pub fn peer_id(&self) -> &str {
        &self.peer_id
    }

    pub async fn send(&self, msg: WireMessage) -> Result<(), P2pError> {
        self.link
            .read()
            .await
            .outbound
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
        })
        .await?;
        Ok(file_id)
    }

    /// Pull an announced file directly to disk via a dedicated QUIC stream with progress events.
    /// Once downloaded, registers the local copy as a backup seed with the Room Master.
    pub async fn download_file(&self, file_id: String, total_bytes: u64, dest_path: PathBuf) {
        let conn = self.link.read().await.conn.clone();
        let events_tx = self.events_tx.clone();
        let shared_files = Arc::clone(&self.shared_files);
        let link = Arc::clone(&self.link);
        tokio::spawn(async move {
            match pull_file_over_conn(&conn, &file_id, total_bytes, &dest_path, &events_tx).await {
                Ok(()) => {
                    shared_files.write().await.insert(file_id.clone(), dest_path);
                    let _ = link
                        .read()
                        .await
                        .outbound
                        .send(WireMessage::FileSeedAvailable { file_id });
                }
                Err(err) => {
                    let _ = events_tx.send(RoomEvent::FileTransferProgress {
                        file_id,
                        transferred_bytes: 0,
                        total_bytes,
                        saved_path: None,
                        done: true,
                        error: Some(err.to_string()),
                    });
                }
            }
        });
    }

    /// Take ownership of the promotion context prepared during deterministic failover.
    /// Does NOT close the underlying iroh Endpoint because the new RoomHost reuses it.
    pub async fn take_promotion_context(&self) -> Option<PromotionContext> {
        let ctx = self.promotion_ctx.write().await.take();
        if ctx.is_some() {
            self.shutdown.cancel();
            let link = self.link.read().await;
            link.link_cancel.cancel();
            link.conn.close(0u32.into(), b"promoted");
        }
        ctx
    }

    pub async fn close(&self) {
        self.shutdown.cancel();
        {
            let link = self.link.read().await;
            link.link_cancel.cancel();
            link.conn.close(0u32.into(), b"leave");
        }
        self.endpoint.close().await;
    }

    async fn lifecycle_loop(self: Arc<Self>, mut recv: RecvStream) {
        loop {
            match self.read_control_loop(&mut recv).await {
                LoopExit::Shutdown | LoopExit::Revoked => break,
                LoopExit::Failover { handover_epoch } => {
                    match self.attempt_failover(handover_epoch).await {
                        Some(next_recv) => recv = next_recv,
                        None => break,
                    }
                }
            }
        }
    }

    async fn read_control_loop(&self, recv: &mut RecvStream) -> LoopExit {
        loop {
            tokio::select! {
                _ = self.shutdown.cancelled() => return LoopExit::Shutdown,
                frame = read_frame(recv) => {
                    let Ok(Some(msg)) = frame else {
                        return LoopExit::Failover { handover_epoch: None };
                    };
                    match msg {
                        WireMessage::JoinDecision {
                            admitted,
                            reason,
                            peers,
                            resources,
                            room_secret,
                            epoch,
                        } => {
                            if admitted {
                                {
                                    let mut st = self.failover.write().await;
                                    st.was_admitted = true;
                                    st.latest_peers = peers.clone();
                                    st.current_epoch = epoch;
                                    if let Some(secret) = room_secret {
                                        st.current_secret = secret;
                                    }
                                }
                                let _ = self.events_tx.send(RoomEvent::PeersUpdated { peers });
                                let _ = self.events_tx.send(RoomEvent::ResourcesUpdated { resources });
                            } else {
                                let _ = self.events_tx.send(RoomEvent::Revoked {
                                    reason: reason.unwrap_or_else(|| "join denied".into()),
                                });
                                return LoopExit::Revoked;
                            }
                        }
                        WireMessage::PeerUpdated { peers } => {
                            self.failover.write().await.latest_peers = peers.clone();
                            let _ = self.events_tx.send(RoomEvent::PeersUpdated { peers });
                        }
                        WireMessage::HostHandover { epoch, .. } => {
                            return LoopExit::Failover { handover_epoch: Some(epoch) };
                        }
                        WireMessage::Chat {
                            msg_id,
                            from_peer_id,
                            display_name,
                            text,
                            timestamp_ms,
                        } => {
                            self.record_and_emit_chat(ChatRecord {
                                msg_id,
                                from_peer_id,
                                display_name,
                                text,
                                timestamp_ms,
                            })
                            .await;
                        }
                        WireMessage::FileAnnounced {
                            file_id,
                            from_peer_id,
                            display_name,
                            filename,
                            size_bytes,
                            timestamp_ms,
                        } => {
                            self.record_and_emit_file(FileRecord {
                                file_id,
                                from_peer_id,
                                display_name,
                                filename,
                                size_bytes,
                                timestamp_ms,
                            })
                            .await;
                        }
                        WireMessage::HistorySync { chats, files } => {
                            for chat in chats {
                                self.record_and_emit_chat(chat).await;
                            }
                            for file in files {
                                self.record_and_emit_file(file).await;
                            }
                        }
                        WireMessage::RtcSignal { from_peer_id, to_peer_id, payload } => {
                            let _ = self.events_tx.send(RoomEvent::RtcSignalReceived {
                                from_peer_id,
                                to_peer_id,
                                payload,
                            });
                        }
                        WireMessage::ResourcesUpdated { resources } => {
                            let _ = self.events_tx.send(RoomEvent::ResourcesUpdated { resources });
                        }
                        WireMessage::ResourceResult { request_id, ok, data, error } => {
                            let _ = self.events_tx.send(RoomEvent::ResourceResultReceived {
                                request_id,
                                ok,
                                data,
                                error,
                            });
                        }
                        WireMessage::Revoked { reason } => {
                            let _ = self.events_tx.send(RoomEvent::Revoked { reason });
                            return LoopExit::Revoked;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    async fn attempt_failover(&self, handover_epoch: Option<u64>) -> Option<RecvStream> {
        let (room_name, prev_secret, next_epoch, was_admitted, latest_peers) = {
            let st = self.failover.read().await;
            let next_ep = handover_epoch.unwrap_or(st.current_epoch + 1);
            (
                st.room_name.clone(),
                st.current_secret.clone(),
                next_ep,
                st.was_admitted,
                st.latest_peers.clone(),
            )
        };

        if !was_admitted {
            let _ = self.events_tx.send(RoomEvent::Revoked {
                reason: "房主已離線".into(),
            });
            return None;
        }

        let successors: Vec<PeerSummary> = ordered_successors(&latest_peers)
            .into_iter()
            .cloned()
            .collect();

        if successors.is_empty() {
            let _ = self.events_tx.send(RoomEvent::Revoked {
                reason: "房主已離線且無可接手成員".into(),
            });
            return None;
        }

        // Cancel old link tasks before switching.
        {
            let old = self.link.read().await;
            old.link_cancel.cancel();
            old.conn.close(0u32.into(), b"failover");
        }

        let admitted_peer_ids: HashSet<String> = latest_peers
            .iter()
            .filter(|p| p.role == PeerRole::Guest && p.status == PeerStatus::Admitted)
            .map(|p| p.peer_id.clone())
            .collect();

        for candidate in successors {
            if self.shutdown.is_cancelled() {
                return None;
            }

            if candidate.peer_id == self.peer_id {
                let local_shared_files = self.shared_files.read().await.clone();
                let chat_history = self.chat_history.read().await.clone();
                let file_history = self.file_history.read().await.clone();
                *self.promotion_ctx.write().await = Some(PromotionContext {
                    endpoint: self.endpoint.clone(),
                    room_name,
                    display_name: self.display_name.clone(),
                    next_epoch,
                    prev_secret,
                    admitted_peer_ids,
                    local_shared_files,
                    chat_history,
                    file_history,
                });
                let _ = self.events_tx.send(RoomEvent::ResourcesUpdated {
                    resources: Vec::new(),
                });
                let _ = self.events_tx.send(RoomEvent::PromotionRequired);
                return None;
            }

            // ponytail: fixed 8 x 500ms retry window per successor; upgrade to exponential backoff if WAN relays prove slower.
            for attempt in 0..8 {
                if self.shutdown.is_cancelled() {
                    return None;
                }
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                } else {
                    // Brief pause so the elected peer finishes spinning up RoomHost.
                    tokio::time::sleep(Duration::from_millis(350)).await;
                }

                let Ok((new_link, mut new_recv)) = dial_host(
                    &self.endpoint,
                    &candidate.peer_id,
                    candidate.relay_url.as_deref(),
                    &[],
                    &prev_secret,
                    &self.display_name,
                    Some(next_epoch),
                    Arc::clone(&self.shared_files),
                )
                .await
                else {
                    continue;
                };

                let decision = tokio::time::timeout(
                    Duration::from_secs(3),
                    read_frame(&mut new_recv),
                )
                .await;

                if let Ok(Ok(Some(WireMessage::JoinDecision {
                    admitted: true,
                    peers,
                    resources,
                    room_secret,
                    epoch,
                    ..
                }))) = decision
                {
                    let seed_ids: Vec<String> = self.shared_files.read().await.keys().cloned().collect();
                    for file_id in seed_ids {
                        let _ = new_link.outbound.send(WireMessage::FileSeedAvailable { file_id });
                    }
                    *self.link.write().await = new_link;
                    {
                        let mut st = self.failover.write().await;
                        st.current_epoch = epoch;
                        st.latest_peers = peers.clone();
                        if let Some(secret) = room_secret {
                            st.current_secret = secret;
                        }
                    }
                    let _ = self.events_tx.send(RoomEvent::ResourcesUpdated { resources });
                    let _ = self.events_tx.send(RoomEvent::PeersUpdated { peers });
                    let _ = self.events_tx.send(RoomEvent::HostChanged {
                        new_host_peer_id: candidate.peer_id,
                        new_host_display_name: candidate.display_name,
                        epoch,
                        is_self_host: false,
                        new_ticket: None,
                    });
                    return Some(new_recv);
                }

                new_link.link_cancel.cancel();
                new_link.conn.close(0u32.into(), b"failover_retry");
            }
        }

        let _ = self.events_tx.send(RoomEvent::Revoked {
            reason: "房主已離線且無法連線至接手成員".into(),
        });
        None
    }

    async fn record_and_emit_chat(&self, record: ChatRecord) {
        let mut history = self.chat_history.write().await;
        if !record.msg_id.is_empty() && history.iter().any(|c| c.msg_id == record.msg_id) {
            return;
        }
        history.push(record.clone());
        let _ = self.events_tx.send(RoomEvent::ChatReceived {
            msg_id: record.msg_id,
            from_peer_id: record.from_peer_id,
            display_name: record.display_name,
            text: record.text,
            timestamp_ms: record.timestamp_ms,
        });
    }

    async fn record_and_emit_file(&self, record: FileRecord) {
        let mut history = self.file_history.write().await;
        if history.iter().any(|f| f.file_id == record.file_id) {
            return;
        }
        history.push(record.clone());
        let _ = self.events_tx.send(RoomEvent::FileAnnounced {
            file_id: record.file_id,
            from_peer_id: record.from_peer_id,
            display_name: record.display_name,
            filename: record.filename,
            size_bytes: record.size_bytes,
            timestamp_ms: record.timestamp_ms,
        });
    }
}

#[allow(clippy::too_many_arguments)]
async fn dial_host(
    endpoint: &Endpoint,
    host_endpoint_id: &str,
    relay_url: Option<&str>,
    direct_addrs: &[String],
    secret: &str,
    display_name: &str,
    failover_epoch: Option<u64>,
    shared_files: Arc<RwLock<HashMap<String, PathBuf>>>,
) -> Result<(GuestLink, RecvStream), P2pError> {
    let host_id =
        EndpointId::from_str(host_endpoint_id).map_err(|e| P2pError::Iroh(e.to_string()))?;

    let mut target = EndpointAddr::new(host_id);
    if let Some(relay_str) = relay_url {
        if let Ok(url) = RelayUrl::from_str(relay_str) {
            target = target.with_relay_url(url);
        }
    }
    for addr in direct_addrs.iter().filter_map(|a| a.parse::<SocketAddr>().ok()) {
        target = target.with_ip_addr(addr);
    }

    let conn = endpoint
        .connect(target, ALPN)
        .await
        .map_err(|e| P2pError::Iroh(e.to_string()))?;

    let (mut send, recv) = conn
        .open_bi()
        .await
        .map_err(|e| P2pError::Iroh(e.to_string()))?;

    let my_relay_url = endpoint
        .addr()
        .relay_urls()
        .next()
        .map(|u| u.to_string());

    send.write_u8(STREAM_KIND_CONTROL).await?;
    write_frame(
        &mut send,
        &WireMessage::JoinRequest {
            secret: secret.to_string(),
            display_name: display_name.to_string(),
            relay_url: my_relay_url,
            failover_epoch,
        },
    )
    .await?;

    let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel();
    let link_cancel = CancellationToken::new();

    // Accept incoming file-pull streams (0x02) from Room Master for files this guest announced.
    let serve_conn = conn.clone();
    let serve_files = Arc::clone(&shared_files);
    let serve_cancel = link_cancel.clone();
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

    let w_cancel = link_cancel.clone();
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

    Ok((
        GuestLink {
            conn,
            outbound: outbound_tx,
            link_cancel,
        },
        recv,
    ))
}
