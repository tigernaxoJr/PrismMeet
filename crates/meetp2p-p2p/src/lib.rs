pub mod guest;
pub mod host;

use std::path::Path;

use meetp2p_protocol::{PeerSummary, ResourceDescriptor, WireMessage};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub use guest::RoomGuest;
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

/// High-level room events emitted to the desktop UI layer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum RoomEvent {
    PeersUpdated {
        peers: Vec<PeerSummary>,
    },
    ChatReceived {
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
    mut on_progress: F,
) -> Result<u64, P2pError>
where
    F: FnMut(u64),
{
    let mut file = tokio::fs::File::create(dest).await?;
    let mut buf = vec![0u8; FILE_CHUNK_BYTES];
    let mut transferred = 0u64;
    let mut last_reported = 0u64;
    loop {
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
        let received = receive_to_file(&mut reader, &dst, |_| progress_ticks += 1)
            .await
            .expect("recv");
        let sent = send_task.await.expect("join");

        assert_eq!(sent, data.len() as u64);
        assert_eq!(received, data.len() as u64);
        assert!(progress_ticks >= 4);
        assert_eq!(tokio::fs::read(&dst).await.expect("read dst"), data);

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
