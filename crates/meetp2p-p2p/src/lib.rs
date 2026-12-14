pub mod guest;
pub mod host;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use meetp2p_protocol::{PeerSummary, ResourceDescriptor, WireMessage};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub use guest::{PromotionContext, RoomGuest};
pub use host::RoomHost;

const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const FILE_CHUNK_BYTES: usize = 64 * 1024; // 64 KB constant-memory streaming chunks

#[derive(Debug, Error)]
pub enum P2pError {
    #[error("protocol error: {0}")]
    Protocol(#[from] meetp2p_protocol::ProtocolError),
    #[error("iroh error: {0}")]
    Iroh(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("frame too large: {0} bytes")]
    FrameTooLarge(usize),
    #[error("peer not connected: {0}")]
    PeerNotFound(String),
    #[error("file not found: {0}")]
    FileNotFound(String),
}

/// Paces a download from the receiving end: it reads no faster than the set rate, and not at
/// all while paused. QUIC flow control then holds the sender back too, so neither end's link is
/// filled and the call keeps its bandwidth. Rate and pause apply to a transfer in flight.
#[derive(Debug, Default)]
pub struct Pace {
    /// 0: no limit.
    bytes_per_sec: AtomicU64,
    paused: AtomicBool,
}

impl Pace {
    pub fn set_rate(&self, bytes_per_sec: Option<u64>) {
        self.bytes_per_sec.store(bytes_per_sec.unwrap_or(0), Ordering::Relaxed);
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Waits until `transferred` bytes are due, and while paused. Each pause or new rate starts
    /// the count again, so a transfer does not burst to catch up.
    async fn wait(&self, clock: &mut PaceClock, transferred: u64) {
        let mut restart = false;
        while self.is_paused() {
            tokio::time::sleep(Duration::from_millis(200)).await;
            restart = true;
        }
        let rate = self.bytes_per_sec.load(Ordering::Relaxed);
        if restart || rate != clock.rate {
            *clock = PaceClock { since: Instant::now(), base: transferred, rate };
            return;
        }
        if rate == 0 {
            return;
        }
        let due = Duration::from_secs_f64((transferred - clock.base) as f64 / rate as f64);
        let elapsed = clock.since.elapsed();
        if due > elapsed {
            tokio::time::sleep(due - elapsed).await;
        }
    }
}

struct PaceClock {
    since: Instant,
    base: u64,
    rate: u64,
}

/// High-level room events emitted to the desktop UI layer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum RoomEvent {
    PeersUpdated {
        peers: Vec<PeerSummary>,
    },
    ChatReceived {
        msg_id: String,
        from_peer_id: String,
        display_name: String,
        text: String,
        timestamp_ms: u64,
    },
    FileAnnounced {
        file_id: String,
        from_peer_id: String,
        display_name: String,
        filename: String,
        size_bytes: u64,
        timestamp_ms: u64,
    },
    FileTransferProgress {
        file_id: String,
        transferred_bytes: u64,
        total_bytes: u64,
        saved_path: Option<String>,
        done: bool,
        error: Option<String>,
    },
    RtcSignalReceived {
        from_peer_id: String,
        to_peer_id: String,
        payload: serde_json::Value,
    },
    ResourcesUpdated {
        resources: Vec<ResourceDescriptor>,
    },
    ResourceResultReceived {
        request_id: String,
        ok: bool,
        data: Option<serde_json::Value>,
        error: Option<String>,
    },
    Revoked {
        reason: String,
    },
    /// Emitted when Room Master ownership moves to a surviving peer; old tickets are invalidated.
    HostChanged {
        new_host_peer_id: String,
        new_host_display_name: String,
        epoch: u64,
        is_self_host: bool,
        new_ticket: Option<String>,
    },
    /// Internal signal for the desktop layer to promote the local RoomGuest into RoomHost.
    PromotionRequired,
}

pub(crate) async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &WireMessage,
) -> Result<(), P2pError> {
    let payload = serde_json::to_vec(msg)?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(P2pError::FrameTooLarge(payload.len()));
    }
    let len = (payload.len() as u32).to_be_bytes();
    writer.write_all(&len).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

pub(crate) async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<WireMessage>, P2pError> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(P2pError::Io(e)),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(P2pError::FrameTooLarge(len));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    Ok(Some(serde_json::from_slice(&payload)?))
}

pub(crate) async fn write_file_id<W: AsyncWrite + Unpin>(
    writer: &mut W,
    file_id: &str,
) -> Result<(), P2pError> {
    let bytes = file_id.as_bytes();
    writer.write_all(&(bytes.len() as u32).to_be_bytes()).await?;
    writer.write_all(bytes).await?;
    writer.flush().await?;
    Ok(())
}

pub(crate) async fn read_file_id<R: AsyncRead + Unpin>(reader: &mut R) -> Result<String, P2pError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > 256 {
        return Err(P2pError::FrameTooLarge(len));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

pub(crate) async fn stream_local_file<W: AsyncWrite + Unpin>(
    path: &Path,
    writer: &mut W,
) -> Result<u64, P2pError> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut buf = vec![0u8; FILE_CHUNK_BYTES];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n]).await?;
        total += n as u64;
    }
    writer.flush().await?;
    Ok(total)
}

pub(crate) async fn receive_to_file<R: AsyncRead + Unpin, F>(
    reader: &mut R,
    dest: &Path,
    pace: Option<&Pace>,
    mut on_progress: F,
) -> Result<u64, P2pError>
where
    F: FnMut(u64),
{
    let mut file = tokio::fs::File::create(dest).await?;
    let mut buf = vec![0u8; FILE_CHUNK_BYTES];
    let mut transferred = 0u64;
    let mut last_reported = 0u64;
    let mut clock = PaceClock { since: Instant::now(), base: 0, rate: u64::MAX };
    loop {
        if let Some(pace) = pace {
            pace.wait(&mut clock, transferred).await;
        }
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).await?;
        transferred += n as u64;
        if transferred - last_reported >= 256 * 1024 {
            on_progress(transferred);
            last_reported = transferred;
        }
    }
    file.flush().await?;
    on_progress(transferred);
    Ok(transferred)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pace_holds_a_transfer_to_its_rate_and_pause() {
        let dir = std::env::temp_dir().join(format!("meetp2p-pace-{}", std::process::id()));
        let _ = tokio::fs::create_dir_all(&dir).await;
        let src = dir.join("src.bin");
        let data = vec![0x5Au8; 1_200_000];
        tokio::fs::write(&src, &data).await.expect("write src");

        async fn run(src: &Path, dst: &Path, pace: &Pace) -> (u64, Duration) {
            let (mut writer, mut reader) = tokio::io::duplex(128 * 1024);
            let src = src.to_path_buf();
            let send = tokio::spawn(async move { stream_local_file(&src, &mut writer).await.expect("send") });
            let start = Instant::now();
            let got = receive_to_file(&mut reader, dst, Some(pace), |_| {}).await.expect("recv");
            send.await.expect("join");
            (got, start.elapsed())
        }

        // 4 MB/s: the first chunk is free, the rest (~1.14 MB) takes ~0.28 s.
        let pace = Pace::default();
        pace.set_rate(Some(4_000_000));
        let (got, took) = run(&src, &dir.join("rated.bin"), &pace).await;
        assert_eq!(got, data.len() as u64);
        assert!(took >= Duration::from_millis(250) && took < Duration::from_secs(2), "{took:?}");

        // Unlimited but paused for 400 ms: nothing moves until it resumes.
        let pace = std::sync::Arc::new(Pace::default());
        pace.set_paused(true);
        let resume = std::sync::Arc::clone(&pace);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            resume.set_paused(false);
        });
        let (got, took) = run(&src, &dir.join("paused.bin"), &pace).await;
        assert_eq!(got, data.len() as u64);
        assert!(took >= Duration::from_millis(400), "{took:?}");
        assert_eq!(tokio::fs::read(dir.join("paused.bin")).await.expect("read"), data);

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn streams_large_payload_in_chunks_with_progress() {
        let dir = std::env::temp_dir().join("meetp2p_stream_test");
        let _ = tokio::fs::create_dir_all(&dir).await;
        let src = dir.join("src.bin");
        let dst = dir.join("dst.bin");

        // 1.2 MB test payload across multiple 64KB chunks
        let data = vec![0xABu8; 1_200_000];
        tokio::fs::write(&src, &data).await.expect("write src");

        let (mut writer, mut reader) = tokio::io::duplex(128 * 1024);
        let src_clone = src.clone();
        let send_task = tokio::spawn(async move {
            let sent = stream_local_file(&src_clone, &mut writer).await.expect("send");
            drop(writer);
            sent
        });

        let mut progress_ticks = 0usize;
        let received = receive_to_file(&mut reader, &dst, None, |_| progress_ticks += 1)
            .await
            .expect("recv");
        let sent = send_task.await.expect("join");

        assert_eq!(sent, data.len() as u64);
        assert_eq!(received, data.len() as u64);
        assert!(progress_ticks >= 4);
        assert_eq!(tokio::fs::read(&dst).await.expect("read dst"), data);

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn host_failover_promotes_first_guest_and_continues_chat() {
        use std::sync::Arc;
        use std::time::Duration;
        use meetp2p_gateway::{GatewayPolicy, ResourceGateway};
        use tokio::time::timeout;

        let gw1 = Arc::new(ResourceGateway::new(Arc::new(GatewayPolicy::new())));
        let (host, _host_rx) = RoomHost::start("Failover Room".into(), "Host".into(), gw1)
            .await
            .expect("start host");
        let old_ticket = host.encoded_ticket().expect("encode old ticket");
        let old_secret = host.ticket().secret.clone();

        // Guest A (Alice) joins first -> join_seq = 1
        let (guest_a, _, mut rx_a) = RoomGuest::join(&old_ticket, "Alice".into())
            .await
            .expect("alice join");
        let alice_id = guest_a.peer_id().to_string();

        // Wait until host sees Alice, then admit Alice
        timeout(Duration::from_secs(10), async {
            loop {
                if host.peers_snapshot().await.iter().any(|p| p.peer_id == alice_id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("host saw alice");
        host.admit_peer(&alice_id).await.expect("admit alice");

        // Guest B (Bob) joins second -> join_seq = 2
        let (guest_b, _, mut rx_b) = RoomGuest::join(&old_ticket, "Bob".into())
            .await
            .expect("bob join");
        let bob_id = guest_b.peer_id().to_string();

        timeout(Duration::from_secs(10), async {
            loop {
                if host.peers_snapshot().await.iter().any(|p| p.peer_id == bob_id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("host saw bob");
        host.admit_peer(&bob_id).await.expect("admit bob");

        // Wait until both Alice and Bob have received PeersUpdated containing all 3 peers
        async fn wait_for_peer_count(rx: &mut tokio::sync::mpsc::UnboundedReceiver<RoomEvent>, count: usize) {
            timeout(Duration::from_secs(10), async {
                while let Some(ev) = rx.recv().await {
                    if let RoomEvent::PeersUpdated { peers } = ev {
                        if peers.len() == count {
                            return;
                        }
                    }
                }
                panic!("channel closed before seeing {count} peers");
            })
            .await
            .expect("timeout waiting for peers");
        }
        wait_for_peer_count(&mut rx_a, 3).await;
        wait_for_peer_count(&mut rx_b, 3).await;

        // Original Host leaves -> triggers graceful failover
        host.close().await;

        // 1) Alice must receive PromotionRequired and become the new Room Master
        timeout(Duration::from_secs(10), async {
            while let Some(ev) = rx_a.recv().await {
                if matches!(ev, RoomEvent::PromotionRequired) {
                    return;
                }
            }
            panic!("alice did not receive PromotionRequired");
        })
        .await
        .expect("timeout waiting for alice PromotionRequired");

        let promo_ctx = guest_a
            .take_promotion_context()
            .await
            .expect("alice promotion context");
        let gw2 = Arc::new(ResourceGateway::new(Arc::new(GatewayPolicy::new())));
        let (new_host, mut new_host_rx) = RoomHost::start_from_failover(promo_ctx, gw2)
            .await
            .expect("start promoted host");

        // Verify Alice receives HostChanged with a brand-new ticket
        let new_ticket = timeout(Duration::from_secs(5), async {
            while let Some(ev) = new_host_rx.recv().await {
                if let RoomEvent::HostChanged {
                    is_self_host,
                    new_ticket,
                    epoch,
                    ..
                } = ev
                {
                    assert!(is_self_host);
                    assert_eq!(epoch, 1);
                    return new_ticket.expect("new ticket for promoted host");
                }
            }
            panic!("new host did not emit HostChanged");
        })
        .await
        .expect("timeout waiting for new host HostChanged");

        assert_ne!(new_ticket, old_ticket, "new ticket must differ from old ticket");
        assert_ne!(new_host.ticket().secret, old_secret, "new secret must rotate");

        // 2) Bob must automatically reconnect to Alice and receive HostChanged
        timeout(Duration::from_secs(15), async {
            while let Some(ev) = rx_b.recv().await {
                if let RoomEvent::HostChanged {
                    new_host_peer_id,
                    new_host_display_name,
                    epoch,
                    is_self_host,
                    new_ticket,
                } = ev
                {
                    assert_eq!(new_host_peer_id, alice_id);
                    assert_eq!(new_host_display_name, "Alice");
                    assert_eq!(epoch, 1);
                    assert!(!is_self_host);
                    assert!(new_ticket.is_none());
                    return;
                }
            }
            panic!("bob did not receive HostChanged");
        })
        .await
        .expect("timeout waiting for bob HostChanged");

        // 3) Bob sends a chat message -> promoted Host Alice receives it!
        guest_b
            .send(WireMessage::Chat {
                msg_id: String::new(),
                from_peer_id: bob_id.clone(),
                display_name: "Bob".into(),
                text: "still talking after host left!".into(),
                timestamp_ms: 0,
            })
            .await
            .expect("bob send chat");

        timeout(Duration::from_secs(5), async {
            while let Some(ev) = new_host_rx.recv().await {
                if let RoomEvent::ChatReceived { display_name, text, .. } = ev {
                    assert_eq!(display_name, "Bob");
                    assert_eq!(text, "still talking after host left!");
                    return;
                }
            }
            panic!("promoted host did not receive bob's chat");
        })
        .await
        .expect("timeout waiting for chat on promoted host");

        guest_b.close().await;
        new_host.close().await;
    }

    #[tokio::test]
    async fn history_sync_and_peer_seeding_survive_departure() {
        use std::sync::Arc;
        use std::time::Duration;
        use meetp2p_gateway::{GatewayPolicy, ResourceGateway};
        use tokio::time::timeout;

        let dir = std::env::temp_dir().join("meetp2p_seeding_test");
        let _ = tokio::fs::create_dir_all(&dir).await;
        let orig_file = dir.join("spec.bin");
        let alice_copy = dir.join("alice_spec.bin");
        let charlie_copy = dir.join("charlie_spec.bin");
        let payload = vec![0x5Au8; 200_000];
        tokio::fs::write(&orig_file, &payload).await.expect("write orig");

        let gw1 = Arc::new(ResourceGateway::new(Arc::new(GatewayPolicy::new())));
        let (host, _host_rx) = RoomHost::start("Seed Room".into(), "Host".into(), gw1)
            .await
            .expect("start host");
        let old_ticket = host.encoded_ticket().expect("old ticket");

        // Host chats and shares a file BEFORE Alice downloads and BEFORE Charlie even joins
        host.broadcast_chat(host.peer_id().to_string(), "Host".into(), "hello before charlie".into())
            .await;
        let file_id = host
            .announce_local_file(orig_file.clone())
            .await
            .expect("announce file");

        // Alice joins, gets admitted, receives history, and downloads the file (becoming a backup seed)
        let (alice, _, mut rx_a) = RoomGuest::join(&old_ticket, "Alice".into())
            .await
            .expect("alice join");
        let alice_id = alice.peer_id().to_string();

        timeout(Duration::from_secs(10), async {
            loop {
                if host.peers_snapshot().await.iter().any(|p| p.peer_id == alice_id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("host saw alice");
        host.admit_peer(&alice_id).await.expect("admit alice");

        // Wait until Alice receives both synced chat and file announcement
        timeout(Duration::from_secs(10), async {
            let mut got_chat = false;
            let mut got_file = false;
            while let Some(ev) = rx_a.recv().await {
                match ev {
                    RoomEvent::ChatReceived { text, .. } if text == "hello before charlie" => {
                        got_chat = true;
                    }
                    RoomEvent::FileAnnounced { file_id: fid, .. } if fid == file_id => {
                        got_file = true;
                    }
                    _ => {}
                }
                if got_chat && got_file {
                    return;
                }
            }
            panic!("alice channel closed before receiving history");
        })
        .await
        .expect("alice received history");

        alice
            .download_file(file_id.clone(), payload.len() as u64, alice_copy.clone())
            .await;

        timeout(Duration::from_secs(10), async {
            while let Some(ev) = rx_a.recv().await {
                if let RoomEvent::FileTransferProgress { done: true, error: None, .. } = ev {
                    return;
                }
            }
            panic!("alice download failed");
        })
        .await
        .expect("alice finished download");
        assert_eq!(tokio::fs::read(&alice_copy).await.expect("read alice copy"), payload);

        // Original Host leaves completely!
        host.close().await;

        // Alice promotes to new Host carrying over chat_history, file_history, and her downloaded copy
        timeout(Duration::from_secs(10), async {
            while let Some(ev) = rx_a.recv().await {
                if matches!(ev, RoomEvent::PromotionRequired) {
                    return;
                }
            }
            panic!("alice did not get PromotionRequired");
        })
        .await
        .expect("alice promoted");

        let ctx = alice.take_promotion_context().await.expect("promo ctx");
        let gw2 = Arc::new(ResourceGateway::new(Arc::new(GatewayPolicy::new())));
        let (new_host, _new_host_rx) = RoomHost::start_from_failover(ctx, gw2)
            .await
            .expect("start promoted host");
        let new_ticket = new_host.encoded_ticket().expect("new ticket");

        // Latecomer Charlie joins AFTER original host is gone
        let (charlie, _, mut rx_c) = RoomGuest::join(&new_ticket, "Charlie".into())
            .await
            .expect("charlie join");
        let charlie_id = charlie.peer_id().to_string();

        timeout(Duration::from_secs(10), async {
            loop {
                if new_host.peers_snapshot().await.iter().any(|p| p.peer_id == charlie_id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("new host saw charlie");
        new_host.admit_peer(&charlie_id).await.expect("admit charlie");

        // Charlie must receive the original host's chat AND file announcement via HistorySync
        timeout(Duration::from_secs(10), async {
            let mut got_chat = false;
            let mut got_file = false;
            while let Some(ev) = rx_c.recv().await {
                match ev {
                    RoomEvent::ChatReceived { display_name, text, .. }
                        if display_name == "Host" && text == "hello before charlie" =>
                    {
                        got_chat = true;
                    }
                    RoomEvent::FileAnnounced { file_id: fid, .. } if fid == file_id => {
                        got_file = true;
                    }
                    _ => {}
                }
                if got_chat && got_file {
                    return;
                }
            }
            panic!("charlie did not receive synced history");
        })
        .await
        .expect("charlie received synced history");

        // Charlie downloads the original host's file from Alice's backup seed!
        charlie
            .download_file(file_id.clone(), payload.len() as u64, charlie_copy.clone())
            .await;

        timeout(Duration::from_secs(10), async {
            while let Some(ev) = rx_c.recv().await {
                if let RoomEvent::FileTransferProgress { done: true, error: None, .. } = ev {
                    return;
                }
            }
            panic!("charlie download failed");
        })
        .await
        .expect("charlie finished download");
        assert_eq!(tokio::fs::read(&charlie_copy).await.expect("read charlie copy"), payload);

        charlie.close().await;
        new_host.close().await;
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
