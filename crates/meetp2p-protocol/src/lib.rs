use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// ALPN identifier for MeetP2P control & resource streams over iroh QUIC.
pub const ALPN: &[u8] = b"/meetp2p/control/1";

/// 1-byte stream kind header on multiplexed iroh QUIC bidirectional streams.
pub const STREAM_KIND_CONTROL: u8 = 0x01;
pub const STREAM_KIND_FILE: u8 = 0x02;

/// Strip directory components and traversal sequences from an untrusted filename.
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("file")
        .trim();
    if base.is_empty() || base == "." || base == ".." {
        "file".to_string()
    } else {
        base.to_string()
    }
}

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("invalid room ticket: {0}")]
    InvalidTicket(String),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

/// One-time invitation ticket shared out-of-band by the Room Master.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoomTicket {
    pub room_name: String,
    pub host_endpoint_id: String,
    pub relay_url: Option<String>,
    pub secret: String,
}

impl RoomTicket {
    pub fn new(
        room_name: impl Into<String>,
        host_endpoint_id: impl Into<String>,
        relay_url: Option<String>,
    ) -> Self {
        let mut bytes = [0u8; 24];
        rand::rng().fill_bytes(&mut bytes);
        Self {
            room_name: room_name.into(),
            host_endpoint_id: host_endpoint_id.into(),
            relay_url,
            secret: URL_SAFE_NO_PAD.encode(bytes),
        }
    }

    pub fn encode(&self) -> Result<String, ProtocolError> {
        let json = serde_json::to_vec(self)?;
        Ok(format!("mp2p_{}", URL_SAFE_NO_PAD.encode(json)))
    }

    pub fn decode(raw: &str) -> Result<Self, ProtocolError> {
        let payload = raw
            .trim()
            .strip_prefix("mp2p_")
            .ok_or_else(|| ProtocolError::InvalidTicket("missing mp2p_ prefix".into()))?;
        let bytes = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|e| ProtocolError::InvalidTicket(e.to_string()))?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PeerRole {
    Host,
    Guest,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PeerStatus {
    WaitingApproval,
    Admitted,
    Revoked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerSummary {
    pub peer_id: String,
    pub display_name: String,
    pub role: PeerRole,
    pub status: PeerStatus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    PrivateAi,
    ReadonlyDoc,
}

/// Public metadata exposed to authorized guests (never contains internal URLs or secrets).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceDescriptor {
    pub resource_id: String,
    pub name: String,
    pub kind: ResourceKind,
    pub allowed_actions: Vec<String>,
}

/// Wire messages exchanged over the iroh control stream between Room Master and Guest.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireMessage {
    JoinRequest {
        secret: String,
        display_name: String,
    },
    JoinDecision {
        admitted: bool,
        reason: Option<String>,
        peers: Vec<PeerSummary>,
        resources: Vec<ResourceDescriptor>,
    },
    PeerUpdated {
        peers: Vec<PeerSummary>,
    },
    Chat {
        from_peer_id: String,
        display_name: String,
        text: String,
        timestamp_ms: u64,
    },
    /// Metadata-only announcement; actual bytes stream on-demand over a dedicated STREAM_KIND_FILE QUIC stream.
    FileAnnounced {
        file_id: String,
        from_peer_id: String,
        display_name: String,
        filename: String,
        size_bytes: u64,
        timestamp_ms: u64,
    },
    /// WebRTC SDP/ICE signaling relayed through Room Master so each publisher streams directly.
    RtcSignal {
        from_peer_id: String,
        to_peer_id: String,
        payload: serde_json::Value,
    },
    ResourcesUpdated {
        resources: Vec<ResourceDescriptor>,
    },
    ResourceInvoke {
        request_id: String,
        resource_id: String,
        action: String,
        payload: serde_json::Value,
    },
    ResourceResult {
        request_id: String,
        ok: bool,
        data: Option<serde_json::Value>,
        error: Option<String>,
    },
    Revoked {
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_roundtrip() {
        let ticket = RoomTicket::new("Design Review", "node-abc", Some("https://relay.example".into()));
        let encoded = ticket.encode().expect("encode");
        assert!(encoded.starts_with("mp2p_"));
        let decoded = RoomTicket::decode(&encoded).expect("decode");
        assert_eq!(ticket, decoded);
    }

    #[test]
    fn ticket_rejects_bad_prefix() {
        assert!(RoomTicket::decode("invalid_token").is_err());
    }

    #[test]
    fn sanitizes_traversal_filenames() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename(r"C:\Users\secret\report.pdf"), "report.pdf");
        assert_eq!(sanitize_filename(".."), "file");
        assert_eq!(sanitize_filename("   "), "file");
    }
}
