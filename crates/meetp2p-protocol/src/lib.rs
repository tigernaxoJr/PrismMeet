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
    #[serde(default)]
    pub epoch: u64,
    /// The host's direct addresses (`ip:port`) when the ticket was made, so a guest on the same
    /// machine or network can connect even before the relay or address lookup knows the host.
    /// Tickets without it still decode, and older apps ignore it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_addrs: Vec<String>,
}

impl RoomTicket {
    pub fn new(
        room_name: impl Into<String>,
        host_endpoint_id: impl Into<String>,
        relay_url: Option<String>,
    ) -> Self {
        Self::with_epoch(room_name, host_endpoint_id, relay_url, 0)
    }

    pub fn with_epoch(
        room_name: impl Into<String>,
        host_endpoint_id: impl Into<String>,
        relay_url: Option<String>,
        epoch: u64,
    ) -> Self {
        let mut bytes = [0u8; 24];
        rand::rng().fill_bytes(&mut bytes);
        Self {
            room_name: room_name.into(),
            host_endpoint_id: host_endpoint_id.into(),
            relay_url,
            secret: URL_SAFE_NO_PAD.encode(bytes),
            epoch,
            direct_addrs: Vec::new(),
        }
    }

    pub fn with_direct_addrs(mut self, addrs: impl IntoIterator<Item = String>) -> Self {
        self.direct_addrs = addrs.into_iter().collect();
        self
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
    #[serde(default)]
    pub join_seq: u64,
    #[serde(default)]
    pub relay_url: Option<String>,
}

/// Deterministic host failover order: admitted guests sorted by (join_seq, peer_id).
/// Every peer computes the exact same succession list without consensus round-trips.
pub fn ordered_successors(peers: &[PeerSummary]) -> Vec<&PeerSummary> {
    let mut list: Vec<&PeerSummary> = peers
        .iter()
        .filter(|p| p.role == PeerRole::Guest && p.status == PeerStatus::Admitted)
        .collect();
    list.sort_by(|a, b| a.join_seq.cmp(&b.join_seq).then_with(|| a.peer_id.cmp(&b.peer_id)));
    list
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRecord {
    pub msg_id: String,
    pub from_peer_id: String,
    pub display_name: String,
    pub text: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileRecord {
    pub file_id: String,
    pub from_peer_id: String,
    pub display_name: String,
    pub filename: String,
    pub size_bytes: u64,
    pub timestamp_ms: u64,
}

/// Wire messages exchanged over the iroh control stream between Room Master and Guest.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireMessage {
    JoinRequest {
        secret: String,
        display_name: String,
        #[serde(default)]
        relay_url: Option<String>,
        /// Set when reconnecting to a newly elected Room Master after failover.
        #[serde(default)]
        failover_epoch: Option<u64>,
    },
    JoinDecision {
        admitted: bool,
        reason: Option<String>,
        peers: Vec<PeerSummary>,
        resources: Vec<ResourceDescriptor>,
        /// Sent on failover admission so surviving guests rotate to the new epoch secret.
        #[serde(default)]
        room_secret: Option<String>,
        #[serde(default)]
        epoch: u64,
    },
    /// Graceful notice before the current Room Master disconnects so guests fail over immediately.
    HostHandover {
        next_host_peer_id: String,
        epoch: u64,
    },
    PeerUpdated {
        peers: Vec<PeerSummary>,
    },
    Chat {
        #[serde(default)]
        msg_id: String,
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
    /// Sent by a guest once it has a local copy of a file so the host can route future downloads to it if the original sharer leaves.
    FileSeedAvailable {
        file_id: String,
    },
    /// Replays room chat and file history to newly admitted peers.
    HistorySync {
        chats: Vec<ChatRecord>,
        files: Vec<FileRecord>,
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
    fn ticket_carries_direct_addresses_and_reads_old_tickets() {
        let ticket = RoomTicket::new("Design Review", "node-abc", None)
            .with_direct_addrs(["192.168.1.20:51000".to_string(), "[fe80::1%12]:51000".to_string()]);
        let decoded = RoomTicket::decode(&ticket.encode().unwrap()).unwrap();
        assert_eq!(decoded.direct_addrs, ticket.direct_addrs);

        // A ticket from before direct addresses: no such field at all.
        let old = serde_json::json!({
            "room_name": "Design Review",
            "host_endpoint_id": "node-abc",
            "relay_url": null,
            "secret": "s",
            "epoch": 0,
        });
        let raw = format!("mp2p_{}", URL_SAFE_NO_PAD.encode(serde_json::to_vec(&old).unwrap()));
        assert!(RoomTicket::decode(&raw).unwrap().direct_addrs.is_empty());
        // And a ticket with none leaves the field out, as before.
        let bare = RoomTicket::new("Design Review", "node-abc", None).encode().unwrap();
        let json = URL_SAFE_NO_PAD.decode(bare.strip_prefix("mp2p_").unwrap()).unwrap();
        assert!(!String::from_utf8(json).unwrap().contains("direct_addrs"));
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

    #[test]
    fn deterministic_successor_order() {
        let peers = vec![
            PeerSummary {
                peer_id: "host".into(),
                display_name: "Host".into(),
                role: PeerRole::Host,
                status: PeerStatus::Admitted,
                join_seq: 0,
                relay_url: None,
            },
            PeerSummary {
                peer_id: "guest-waiting".into(),
                display_name: "Waiter".into(),
                role: PeerRole::Guest,
                status: PeerStatus::WaitingApproval,
                join_seq: 1,
                relay_url: None,
            },
            PeerSummary {
                peer_id: "guest-b".into(),
                display_name: "Bob".into(),
                role: PeerRole::Guest,
                status: PeerStatus::Admitted,
                join_seq: 3,
                relay_url: None,
            },
            PeerSummary {
                peer_id: "guest-a".into(),
                display_name: "Alice".into(),
                role: PeerRole::Guest,
                status: PeerStatus::Admitted,
                join_seq: 2,
                relay_url: Some("https://relay.example".into()),
            },
        ];

        let order: Vec<&str> = ordered_successors(&peers)
            .into_iter()
            .map(|p| p.peer_id.as_str())
            .collect();
        assert_eq!(order, vec!["guest-a", "guest-b"]);
    }
}
