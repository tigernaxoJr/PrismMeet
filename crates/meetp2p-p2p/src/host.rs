use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::Connection;
use iroh::Endpoint;
use meetp2p_gateway::ResourceGateway;
use meetp2p_protocol::{
    ordered_successors, sanitize_filename, ChatRecord, FileRecord, PeerRole, PeerStatus,
    PeerSummary, RoomTicket, WireMessage, ALPN, STREAM_KIND_CONTROL, STREAM_KIND_FILE,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;

use crate::guest::PromotionContext;
use crate::{
    read_file_id, read_frame, receive_to_file, stream_local_file, write_file_id, write_frame,
    P2pError, Pace, RoomEvent,
};

struct FailoverAuth {
    prev_secret: String,
    admitted_peer_ids: HashSet<String>,
    epoch: u64,
}

struct ConnectedGuest {
    summary: PeerSummary,
    conn: Connection,
    outbound: mpsc::UnboundedSender<WireMessage>,
    cancel: CancellationToken,
}

#[derive(Clone, PartialEq, Eq)]
enum SharedFileSource {
    Local(PathBuf),
    Guest { owner_peer_id: String },
}

// ponytail: in-memory ring cap (1000 chats) keeps RAM bounded; persist to SQLite if multi-day rooms are needed.
const MAX_CHAT_HISTORY: usize = 1000;

/// Room Master: accepts iroh QUIC guest connections, approves access,
/// relays WebRTC signaling, streams large files on-demand over multiplexed QUIC streams,
/// and executes authorized ResourceGateway calls.
pub struct RoomHost {
    endpoint: Endpoint,
    host_peer_id: String,
    host_display_name: String,
    host_relay_url: Option<String>,
    ticket: RoomTicket,
    next_join_seq: AtomicU64,
    next_msg_seq: AtomicU64,
    auto_admit: AtomicBool,
    failover_auth: Option<FailoverAuth>,
    guests: Arc<RwLock<HashMap<String, ConnectedGuest>>>,
    shared_files: Arc<RwLock<HashMap<String, Vec<SharedFileSource>>>>,
    chat_history: Arc<RwLock<Vec<ChatRecord>>>,
    file_history: Arc<RwLock<Vec<FileRecord>>>,
    gateway: Arc<ResourceGateway>,
    events_tx: mpsc::UnboundedSender<RoomEvent>,
    shutdown: CancellationToken,
}

/// How long a new host waits for its home relay before making the ticket anyway.
const ONLINE_WAIT: Duration = Duration::from_secs(10);

impl RoomHost {
    pub async fn start(
        room_name: String,
        host_display_name: String,
        gateway: Arc<ResourceGateway>,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<RoomEvent>), P2pError> {
        let endpoint = Endpoint::builder(iroh::endpoint::presets::N0)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .map_err(|e| P2pError::Iroh(e.to_string()))?;

        Self::start_with_endpoint(
            endpoint,
            room_name,
            host_display_name,
            0,
            None,
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            gateway,
            false,
        )
        .await
    }

    /// Promote a surviving guest into the new Room Master, reusing its iroh EndpointId
    /// and issuing a brand-new ticket secret (invalidating the previous host's ticket).
    pub async fn start_from_failover(
        ctx: PromotionContext,
        gateway: Arc<ResourceGateway>,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<RoomEvent>), P2pError> {
        let shared = ctx
            .local_shared_files
            .into_iter()
            .map(|(id, path)| (id, vec![SharedFileSource::Local(path)]))
            .collect();
        let auth = FailoverAuth {
            prev_secret: ctx.prev_secret,
            admitted_peer_ids: ctx.admitted_peer_ids,
            epoch: ctx.next_epoch,
        };
        Self::start_with_endpoint(
            ctx.endpoint,
            ctx.room_name,
            ctx.display_name,
            ctx.next_epoch,
            Some(auth),
            shared,
            ctx.chat_history,
            ctx.file_history,
            gateway,
            true,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_with_endpoint(
        endpoint: Endpoint,
        room_name: String,
        host_display_name: String,
        epoch: u64,
        failover_auth: Option<FailoverAuth>,
        shared_files: HashMap<String, Vec<SharedFileSource>>,
        chat_history: Vec<ChatRecord>,
        file_history: Vec<FileRecord>,
        gateway: Arc<ResourceGateway>,
        emit_host_changed: bool,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<RoomEvent>), P2pError> {
        let host_peer_id = endpoint.id().to_string();
        // bind() returns before a home relay is picked. A ticket made then carries no relay, and
        // a guest dialing it soon after finds no address for the host ("No addressing
        // information available") until address lookup has caught up. A failover endpoint has
        // long been online, so this returns at once there.
        if tokio::time::timeout(ONLINE_WAIT, endpoint.online()).await.is_err() {
            tracing::warn!("no home relay after {ONLINE_WAIT:?}; the ticket has direct addresses only");
        }
        let addr = endpoint.addr();
        let relay_url = addr.relay_urls().next().map(|u| u.to_string());
        let ticket = RoomTicket::with_epoch(room_name, host_peer_id.clone(), relay_url.clone(), epoch)
            .with_direct_addrs(addr.ip_addrs().map(|a| a.to_string()));
        let encoded_ticket = ticket.encode()?;

        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let host = Arc::new(Self {
            endpoint,
            host_peer_id: host_peer_id.clone(),
            host_display_name: host_display_name.clone(),
            host_relay_url: relay_url,
            ticket,
            next_join_seq: AtomicU64::new(1),
            next_msg_seq: AtomicU64::new(1),
            auto_admit: AtomicBool::new(false),
            failover_auth,
            guests: Arc::new(RwLock::new(HashMap::new())),
            shared_files: Arc::new(RwLock::new(shared_files)),
            chat_history: Arc::new(RwLock::new(chat_history)),
            file_history: Arc::new(RwLock::new(file_history)),
            gateway,
            events_tx,
            shutdown: CancellationToken::new(),
        });

        let accept_host = Arc::clone(&host);
        tokio::spawn(async move {
            accept_host.accept_loop().await;
        });

        let _ = host.events_tx.send(RoomEvent::PeersUpdated {
            peers: host.peers_snapshot().await,
        });
        if emit_host_changed {
            let _ = host.events_tx.send(RoomEvent::HostChanged {
                new_host_peer_id: host_peer_id,
                new_host_display_name: host_display_name,
                epoch,
                is_self_host: true,
                new_ticket: Some(encoded_ticket),
            });
        }

        Ok((host, events_rx))
    }

    pub fn peer_id(&self) -> &str {
        &self.host_peer_id
    }

    pub fn auto_admit(&self) -> bool {
        self.auto_admit.load(Ordering::Relaxed)
    }

    pub async fn set_auto_admit(&self, enabled: bool) {
        self.auto_admit.store(enabled, Ordering::Relaxed);
        if enabled {
            let waiting: Vec<String> = self
                .guests
                .read()
                .await
                .values()
                .filter(|g| g.summary.status == PeerStatus::WaitingApproval)
                .map(|g| g.summary.peer_id.clone())
                .collect();
            for pid in waiting {
                let _ = self.admit_peer(&pid).await;
            }
        }
    }

    pub fn ticket(&self) -> &RoomTicket {
        &self.ticket
    }

    pub fn encoded_ticket(&self) -> Result<String, P2pError> {
        Ok(self.ticket.encode()?)
    }

    pub async fn peers_snapshot(&self) -> Vec<PeerSummary> {
        let mut list = vec![PeerSummary {
            peer_id: self.host_peer_id.clone(),
            display_name: self.host_display_name.clone(),
            role: PeerRole::Host,
            status: PeerStatus::Admitted,
            join_seq: 0,
            relay_url: self.host_relay_url.clone(),
        }];
        let guests = self.guests.read().await;
        list.extend(guests.values().map(|g| g.summary.clone()));
        list
    }

    pub async fn admit_peer(&self, peer_id: &str) -> Result<(), P2pError> {
        {
            let mut guests = self.guests.write().await;
            let guest = guests
                .get_mut(peer_id)
                .ok_or_else(|| P2pError::PeerNotFound(peer_id.to_string()))?;
            guest.summary.status = PeerStatus::Admitted;
        }
        let peers = self.peers_snapshot().await;
        let resources = self.gateway.policy().granted_descriptors(peer_id);
        let chats = self.chat_history.read().await.clone();
        let files = self.file_history.read().await.clone();
        if let Some(guest) = self.guests.read().await.get(peer_id) {
            let _ = guest.outbound.send(WireMessage::JoinDecision {
                admitted: true,
                reason: None,
                peers: peers.clone(),
                resources,
                room_secret: Some(self.ticket.secret.clone()),
                epoch: self.ticket.epoch,
            });
            if !chats.is_empty() || !files.is_empty() {
                let _ = guest.outbound.send(WireMessage::HistorySync { chats, files });
            }
        }
        self.broadcast_peers().await;
        Ok(())
    }

    pub async fn revoke_peer(&self, peer_id: &str, reason: String) {
        self.gateway.policy().revoke_peer(peer_id);
        self.remove_peer_file_sources(peer_id).await;
        if let Some(guest) = self.guests.write().await.remove(peer_id) {
            let _ = guest.outbound.send(WireMessage::Revoked { reason });
            guest.cancel.cancel();
            guest.conn.close(0u32.into(), b"revoked");
        }
        self.broadcast_peers().await;
    }

    pub async fn push_resources(&self, peer_id: &str) {
        let resources = self.gateway.policy().granted_descriptors(peer_id);
        if let Some(guest) = self.guests.read().await.get(peer_id) {
            let _ = guest
                .outbound
                .send(WireMessage::ResourcesUpdated { resources });
        }
    }

    pub async fn broadcast_chat(&self, from_peer_id: String, display_name: String, text: String) {
        let timestamp_ms = now_ms();
        let seq = self.next_msg_seq.fetch_add(1, Ordering::Relaxed);
        let msg_id = format!("msg-{timestamp_ms}-{seq}");

        {
            let mut history = self.chat_history.write().await;
            history.push(ChatRecord {
                msg_id: msg_id.clone(),
                from_peer_id: from_peer_id.clone(),
                display_name: display_name.clone(),
                text: text.clone(),
                timestamp_ms,
            });
            if history.len() > MAX_CHAT_HISTORY {
                let excess = history.len() - MAX_CHAT_HISTORY;
                history.drain(0..excess);
            }
        }

        let _ = self.events_tx.send(RoomEvent::ChatReceived {
            msg_id: msg_id.clone(),
            from_peer_id: from_peer_id.clone(),
            display_name: display_name.clone(),
            text: text.clone(),
            timestamp_ms,
        });

        let msg = WireMessage::Chat {
            msg_id,
            from_peer_id,
            display_name,
            text,
            timestamp_ms,
        };
        self.broadcast_to_admitted(&msg).await;
    }

    /// Announce a local file of any size; bytes stay on disk until a peer pulls via QUIC stream.
    pub async fn announce_local_file(&self, path: PathBuf) -> Result<String, P2pError> {
        let meta = tokio::fs::metadata(&path).await?;
        let filename = sanitize_filename(
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file"),
        );
        let timestamp_ms = now_ms();
        let seq = self.next_msg_seq.fetch_add(1, Ordering::Relaxed);
        let file_id = format!("file-{timestamp_ms}-{seq}");

        self.add_file_source(&file_id, SharedFileSource::Local(path))
            .await;

        self.broadcast_file_announcement(
            file_id.clone(),
            self.host_peer_id.clone(),
            self.host_display_name.clone(),
            filename,
            meta.len(),
            timestamp_ms,
        )
        .await;

        Ok(file_id)
    }

    /// The room's chat and shared files so far (chat keeps the latest `MAX_CHAT_HISTORY`).
    pub async fn history(&self) -> (Vec<ChatRecord>, Vec<FileRecord>) {
        let chats = self.chat_history.read().await.clone();
        let files = self.file_history.read().await.clone();
        (chats, files)
    }

    /// Copies an announced file to `dest` and waits until it is there, at the pace `pace` sets,
    /// without the progress events of [`Self::download_file`]: the UI did not ask for this copy.
    /// The bytes go to `<dest>.part` first, so a failed copy never leaves a truncated file under
    /// the real name. The copy then seeds the file to later downloaders.
    pub async fn save_file_copy(
        self: &Arc<Self>,
        file_id: &str,
        total_bytes: u64,
        dest: &Path,
        pace: &Pace,
        on_progress: impl FnMut(u64),
    ) -> Result<(), P2pError> {
        let source = self
            .pick_available_source(file_id)
            .await
            .ok_or_else(|| P2pError::FileNotFound(file_id.to_string()))?;
        let mut part = dest.as_os_str().to_owned();
        part.push(".part");
        let part = PathBuf::from(part);
        let copied = match source {
            SharedFileSource::Local(src) => tokio::fs::copy(&src, &part).await.map(|_| ()).map_err(P2pError::from),
            SharedFileSource::Guest { owner_peer_id } => {
                let conn = self
                    .guests
                    .read()
                    .await
                    .get(&owner_peer_id)
                    .map(|g| g.conn.clone())
                    .ok_or(P2pError::PeerNotFound(owner_peer_id))?;
                match request_file(&conn, file_id).await {
                    Ok(mut recv) => match receive_to_file(&mut recv, &part, Some(pace), on_progress).await {
                        Ok(got) if got == total_bytes => Ok(()),
                        Ok(got) => Err(P2pError::Io(std::io::Error::other(format!(
                            "transfer ended at {got} of {total_bytes} bytes"
                        )))),
                        Err(err) => Err(err),
                    },
                    Err(err) => Err(err),
                }
            }
        };
        let finished = match copied {
            Ok(()) => tokio::fs::rename(&part, dest).await.map_err(P2pError::from),
            Err(err) => Err(err),
        };
        if let Err(err) = finished {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(err);
        }
        self.add_file_source(file_id, SharedFileSource::Local(dest.to_path_buf())).await;
        Ok(())
    }

    /// Download an announced file directly to disk via a dedicated QUIC stream.
    /// Automatically falls back to any surviving peer that has already downloaded a copy.
    pub async fn download_file(
        self: &Arc<Self>,
        file_id: String,
        total_bytes: u64,
        dest_path: PathBuf,
    ) -> Result<(), P2pError> {
        let source = self
            .pick_available_source(&file_id)
            .await
            .ok_or_else(|| P2pError::FileNotFound(file_id.clone()))?;

        let events_tx = self.events_tx.clone();
        match source {
            SharedFileSource::Local(src_path) => {
                tokio::fs::copy(&src_path, &dest_path).await?;
                let _ = events_tx.send(RoomEvent::FileTransferProgress {
                    file_id,
                    transferred_bytes: total_bytes,
                    total_bytes,
                    saved_path: Some(dest_path.to_string_lossy().into_owned()),
                    done: true,
                    error: None,
                });
                Ok(())
            }
            SharedFileSource::Guest { owner_peer_id } => {
                let conn = self
                    .guests
                    .read()
                    .await
                    .get(&owner_peer_id)
                    .map(|g| g.conn.clone())
                    .ok_or_else(|| P2pError::PeerNotFound(owner_peer_id))?;

                let host = Arc::clone(self);
                tokio::spawn(async move {
                    let res =
                        pull_file_over_conn(&conn, &file_id, total_bytes, &dest_path, &events_tx)
                            .await;
                    match res {
                        Ok(()) => {
                            // Host now has a local copy and can seed it if the original peer leaves.
                            host.add_file_source(&file_id, SharedFileSource::Local(dest_path))
                                .await;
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
                Ok(())
            }
        }
    }

    pub async fn relay_signal(
        &self,
        from_peer_id: String,
        to_peer_id: String,
        payload: serde_json::Value,
    ) {
        if to_peer_id == self.host_peer_id {
            let _ = self.events_tx.send(RoomEvent::RtcSignalReceived {
                from_peer_id,
                to_peer_id,
                payload,
            });
            return;
        }
        if let Some(target) = self.guests.read().await.get(&to_peer_id) {
            if target.summary.status == PeerStatus::Admitted {
                let _ = target.outbound.send(WireMessage::RtcSignal {
                    from_peer_id,
                    to_peer_id,
                    payload,
                });
            }
        }
    }

    pub async fn close(&self) {
        self.shutdown.cancel();

        // If admitted guests remain, gracefully hand over Room Master role instead of revoking them.
        let snapshot = self.peers_snapshot().await;
        if let Some(next_host) = ordered_successors(&snapshot).first() {
            let handover = WireMessage::HostHandover {
                next_host_peer_id: next_host.peer_id.clone(),
                epoch: self.ticket.epoch + 1,
            };
            self.broadcast_to_admitted(&handover).await;
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        let guests: Vec<ConnectedGuest> = self.guests.write().await.drain().map(|(_, g)| g).collect();
        for g in guests {
            self.gateway.policy().revoke_peer(&g.summary.peer_id);
            g.cancel.cancel();
            g.conn.close(0u32.into(), b"host_left");
        }
        self.endpoint.close().await;
    }

    async fn add_file_source(&self, file_id: &str, source: SharedFileSource) {
        let mut files = self.shared_files.write().await;
        let entry = files.entry(file_id.to_string()).or_default();
        if !entry.contains(&source) {
            entry.push(source);
        }
    }

    async fn remove_peer_file_sources(&self, peer_id: &str) {
        let mut files = self.shared_files.write().await;
        for sources in files.values_mut() {
            sources.retain(|s| match s {
                SharedFileSource::Local(_) => true,
                SharedFileSource::Guest { owner_peer_id } => owner_peer_id != peer_id,
            });
        }
    }

    async fn pick_available_source(&self, file_id: &str) -> Option<SharedFileSource> {
        let sources = self.shared_files.read().await.get(file_id)?.clone();
        if let Some(local) = sources.iter().find(|s| matches!(s, SharedFileSource::Local(_))) {
            return Some(local.clone());
        }
        let guests = self.guests.read().await;
        sources.into_iter().find(|s| match s {
            SharedFileSource::Guest { owner_peer_id } => guests.contains_key(owner_peer_id),
            SharedFileSource::Local(_) => true,
        })
    }

    async fn broadcast_file_announcement(
        &self,
        file_id: String,
        from_peer_id: String,
        display_name: String,
        filename: String,
        size_bytes: u64,
        timestamp_ms: u64,
    ) {
        {
            let mut history = self.file_history.write().await;
            if !history.iter().any(|f| f.file_id == file_id) {
                history.push(FileRecord {
                    file_id: file_id.clone(),
                    from_peer_id: from_peer_id.clone(),
                    display_name: display_name.clone(),
                    filename: filename.clone(),
                    size_bytes,
                    timestamp_ms,
                });
            }
        }

        let _ = self.events_tx.send(RoomEvent::FileAnnounced {
            file_id: file_id.clone(),
            from_peer_id: from_peer_id.clone(),
            display_name: display_name.clone(),
            filename: filename.clone(),
            size_bytes,
            timestamp_ms,
        });

        let msg = WireMessage::FileAnnounced {
            file_id,
            from_peer_id,
            display_name,
            filename,
            size_bytes,
            timestamp_ms,
        };
        self.broadcast_to_admitted(&msg).await;
    }

    async fn broadcast_to_admitted(&self, msg: &WireMessage) {
        let guests = self.guests.read().await;
        for g in guests.values() {
            if g.summary.status == PeerStatus::Admitted {
                let _ = g.outbound.send(msg.clone());
            }
        }
    }

    async fn broadcast_peers(&self) {
        let peers = self.peers_snapshot().await;
        let _ = self.events_tx.send(RoomEvent::PeersUpdated {
            peers: peers.clone(),
        });
        let msg = WireMessage::PeerUpdated { peers };
        self.broadcast_to_admitted(&msg).await;
    }

    async fn accept_loop(self: Arc<Self>) {
        loop {
            tokio::select! {
                _ = self.shutdown.cancelled() => break,
                incoming = self.endpoint.accept() => {
                    let Some(incoming) = incoming else { break };
                    let host = Arc::clone(&self);
                    tokio::spawn(async move {
                        if let Err(err) = host.handle_incoming(incoming).await {
                            tracing::warn!("guest connection ended: {err}");
                        }
                    });
                }
            }
        }
    }

    async fn handle_incoming(
        self: Arc<Self>,
        incoming: iroh::endpoint::Incoming,
    ) -> Result<(), P2pError> {
        let conn = incoming
            .await
            .map_err(|e| P2pError::Iroh(e.to_string()))?;
        let peer_id = conn.remote_id().to_string();

        // First bidirectional stream is always the control stream (0x01).
        let (mut send, mut recv) = conn
            .accept_bi()
            .await
            .map_err(|e| P2pError::Iroh(e.to_string()))?;

        let kind = recv.read_u8().await?;
        if kind != STREAM_KIND_CONTROL {
            return Ok(());
        }

        let Some(WireMessage::JoinRequest {
            secret,
            display_name,
            relay_url,
            failover_epoch,
        }) = read_frame(&mut recv).await?
        else {
            return Ok(());
        };

        let is_failover_rejoin = match (&self.failover_auth, failover_epoch) {
            (Some(auth), Some(ep)) => {
                ep == auth.epoch
                    && secret == auth.prev_secret
                    && auth.admitted_peer_ids.contains(&peer_id)
            }
            _ => false,
        };

        if !is_failover_rejoin && (failover_epoch.is_some() || secret != self.ticket.secret) {
            let _ = write_frame(
                &mut send,
                &WireMessage::JoinDecision {
                    admitted: false,
                    reason: Some("invalid room secret".into()),
                    peers: Vec::new(),
                    resources: Vec::new(),
                    room_secret: None,
                    epoch: self.ticket.epoch,
                },
            )
            .await;
            return Ok(());
        }

        let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let join_seq = self.next_join_seq.fetch_add(1, Ordering::Relaxed);
        let initial_status = if is_failover_rejoin || self.auto_admit.load(Ordering::Relaxed) {
            PeerStatus::Admitted
        } else {
            PeerStatus::WaitingApproval
        };

        {
            let mut guests = self.guests.write().await;
            guests.insert(
                peer_id.clone(),
                ConnectedGuest {
                    summary: PeerSummary {
                        peer_id: peer_id.clone(),
                        display_name: display_name.clone(),
                        role: PeerRole::Guest,
                        status: initial_status,
                        join_seq,
                        relay_url,
                    },
                    conn: conn.clone(),
                    outbound: outbound_tx.clone(),
                    cancel: cancel.clone(),
                },
            );
        }
        if initial_status == PeerStatus::Admitted {
            let peers = self.peers_snapshot().await;
            let resources = self.gateway.policy().granted_descriptors(&peer_id);
            let chats = self.chat_history.read().await.clone();
            let files = self.file_history.read().await.clone();
            let _ = outbound_tx.send(WireMessage::JoinDecision {
                admitted: true,
                reason: None,
                peers,
                resources,
                room_secret: Some(self.ticket.secret.clone()),
                epoch: self.ticket.epoch,
            });
            if !chats.is_empty() || !files.is_empty() {
                let _ = outbound_tx.send(WireMessage::HistorySync { chats, files });
            }
        }
        self.broadcast_peers().await;

        // Spawn secondary stream acceptor for on-demand large file downloads (0x02).
        let file_host = Arc::clone(&self);
        let file_conn = conn.clone();
        let file_peer_id = peer_id.clone();
        let file_cancel = cancel.clone();
        let file_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = file_cancel.cancelled() => break,
                    bi = file_conn.accept_bi() => {
                        let Ok((fsend, frecv)) = bi else { break };
                        let h = Arc::clone(&file_host);
                        let pid = file_peer_id.clone();
                        tokio::spawn(async move {
                            let _ = h.handle_file_stream(&pid, fsend, frecv).await;
                        });
                    }
                }
            }
        });

        let write_cancel = cancel.clone();
        let writer_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = write_cancel.cancelled() => break,
                    msg = outbound_rx.recv() => {
                        let Some(msg) = msg else { break };
                        if write_frame(&mut send, &msg).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                frame = read_frame(&mut recv) => {
                    let Ok(Some(msg)) = frame else { break };
                    let admitted = self
                        .guests
                        .read()
                        .await
                        .get(&peer_id)
                        .is_some_and(|g| g.summary.status == PeerStatus::Admitted);
                    if !admitted {
                        continue;
                    }
                    match msg {
                        WireMessage::Chat { text, .. } => {
                            self.broadcast_chat(peer_id.clone(), display_name.clone(), text).await;
                        }
                        WireMessage::FileAnnounced { file_id, filename, size_bytes, .. } => {
                            let filename = sanitize_filename(&filename);
                            let timestamp_ms = now_ms();
                            self.add_file_source(
                                &file_id,
                                SharedFileSource::Guest { owner_peer_id: peer_id.clone() },
                            )
                            .await;
                            self.broadcast_file_announcement(
                                file_id,
                                peer_id.clone(),
                                display_name.clone(),
                                filename,
                                size_bytes,
                                timestamp_ms,
                            ).await;
                        }
                        WireMessage::FileSeedAvailable { file_id } => {
                            self.add_file_source(
                                &file_id,
                                SharedFileSource::Guest { owner_peer_id: peer_id.clone() },
                            )
                            .await;
                        }
                        WireMessage::RtcSignal { to_peer_id, payload, .. } => {
                            self.relay_signal(peer_id.clone(), to_peer_id, payload).await;
                        }
                        WireMessage::ResourceInvoke { request_id, resource_id, action, payload } => {
                            let gateway = Arc::clone(&self.gateway);
                            let tx = outbound_tx.clone();
                            let pid = peer_id.clone();
                            tokio::spawn(async move {
                                let reply = match gateway.invoke(&pid, &resource_id, &action, payload).await {
                                    Ok(data) => WireMessage::ResourceResult {
                                        request_id,
                                        ok: true,
                                        data: Some(data),
                                        error: None,
                                    },
                                    Err(err) => WireMessage::ResourceResult {
                                        request_id,
                                        ok: false,
                                        data: None,
                                        error: Some(err.to_string()),
                                    },
                                };
                                let _ = tx.send(reply);
                            });
                        }
                        _ => {}
                    }
                }
            }
        }

        file_task.abort();
        writer_task.abort();
        self.gateway.policy().revoke_peer(&peer_id);
        self.remove_peer_file_sources(&peer_id).await;
        self.guests.write().await.remove(&peer_id);
        self.broadcast_peers().await;
        Ok(())
    }

    async fn handle_file_stream(
        &self,
        requester_peer_id: &str,
        mut send: iroh::endpoint::SendStream,
        mut recv: iroh::endpoint::RecvStream,
    ) -> Result<(), P2pError> {
        let admitted = self
            .guests
            .read()
            .await
            .get(requester_peer_id)
            .is_some_and(|g| g.summary.status == PeerStatus::Admitted);
        if !admitted {
            return Ok(());
        }

        let kind = recv.read_u8().await?;
        if kind != STREAM_KIND_FILE {
            return Ok(());
        }

        let file_id = read_file_id(&mut recv).await?;
        let source = self.pick_available_source(&file_id).await;

        match source {
            Some(SharedFileSource::Local(path)) => {
                stream_local_file(&path, &mut send).await?;
                let _ = send.finish();
            }
            Some(SharedFileSource::Guest { owner_peer_id }) => {
                // Pipe directly from owning guest's QUIC stream to requester with O(1) RAM.
                let owner_conn = self
                    .guests
                    .read()
                    .await
                    .get(&owner_peer_id)
                    .map(|g| g.conn.clone());
                if let Some(conn) = owner_conn {
                    let (mut o_send, mut o_recv) = conn
                        .open_bi()
                        .await
                        .map_err(|e| P2pError::Iroh(e.to_string()))?;
                    o_send.write_u8(STREAM_KIND_FILE).await?;
                    write_file_id(&mut o_send, &file_id).await?;
                    let _ = o_send.finish();
                    tokio::io::copy(&mut o_recv, &mut send).await?;
                    let _ = send.finish();
                }
            }
            None => {}
        }
        Ok(())
    }
}

pub(crate) async fn pull_file_over_conn(
    conn: &Connection,
    file_id: &str,
    total_bytes: u64,
    dest_path: &Path,
    events_tx: &mpsc::UnboundedSender<RoomEvent>,
) -> Result<(), P2pError> {
    let mut recv = request_file(conn, file_id).await?;
    let fid = file_id.to_string();
    let tx = events_tx.clone();
    let transferred = receive_to_file(&mut recv, dest_path, None, |bytes| {
        let _ = tx.send(RoomEvent::FileTransferProgress {
            file_id: fid.clone(),
            transferred_bytes: bytes,
            total_bytes,
            saved_path: None,
            done: false,
            error: None,
        });
    })
    .await?;

    let _ = events_tx.send(RoomEvent::FileTransferProgress {
        file_id: file_id.to_string(),
        transferred_bytes: transferred,
        total_bytes,
        saved_path: Some(dest_path.to_string_lossy().into_owned()),
        done: true,
        error: None,
    });
    Ok(())
}

/// Asks the peer behind `conn` for a file; its bytes arrive on the returned stream.
async fn request_file(conn: &Connection, file_id: &str) -> Result<iroh::endpoint::RecvStream, P2pError> {
    let (mut send, recv) = conn
        .open_bi()
        .await
        .map_err(|e| P2pError::Iroh(e.to_string()))?;
    send.write_u8(STREAM_KIND_FILE).await?;
    write_file_id(&mut send, file_id).await?;
    let _ = send.finish();
    Ok(recv)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
