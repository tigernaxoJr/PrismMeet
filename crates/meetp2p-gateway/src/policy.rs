use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::RwLock;

use meetp2p_protocol::{ResourceDescriptor, ResourceKind};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "target_type", rename_all = "snake_case")]
pub enum ResourceTarget {
    /// OpenAI-compatible internal AI / RAG endpoint. API key stays on Room Master only.
    PrivateAi {
        endpoint_url: String,
        model: String,
        api_key: Option<String>,
    },
    /// Single approved read-only local file (prevents directory traversal by design).
    ReadonlyDoc { file_path: PathBuf },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisteredResource {
    pub resource_id: String,
    pub name: String,
    pub allowed_actions: Vec<String>,
    pub target: ResourceTarget,
}

impl RegisteredResource {
    pub fn descriptor(&self) -> ResourceDescriptor {
        let kind = match self.target {
            ResourceTarget::PrivateAi { .. } => ResourceKind::PrivateAi,
            ResourceTarget::ReadonlyDoc { .. } => ResourceKind::ReadonlyDoc,
        };
        ResourceDescriptor {
            resource_id: self.resource_id.clone(),
            name: self.name.clone(),
            kind,
            allowed_actions: self.allowed_actions.clone(),
        }
    }
}

/// Host-side in-memory allowlist, per-guest grants, and active cancellation tokens.
#[derive(Default)]
pub struct GatewayPolicy {
    resources: RwLock<HashMap<String, RegisteredResource>>,
    /// peer_id -> set of granted resource_ids
    grants: RwLock<HashMap<String, HashSet<String>>>,
    /// peer_id -> cancellation token aborted immediately on peer revocation
    peer_tokens: RwLock<HashMap<String, CancellationToken>>,
}

impl GatewayPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_resource(&self, resource: RegisteredResource) {
        self.resources
            .write()
            .expect("resources lock")
            .insert(resource.resource_id.clone(), resource);
    }

    pub fn list_resources(&self) -> Vec<ResourceDescriptor> {
        self.resources
            .read()
            .expect("resources lock")
            .values()
            .map(RegisteredResource::descriptor)
            .collect()
    }

    pub fn grant(&self, peer_id: &str, resource_id: &str) -> bool {
        let exists = self
            .resources
            .read()
            .expect("resources lock")
            .contains_key(resource_id);
        if !exists {
            return false;
        }
        self.grants
            .write()
            .expect("grants lock")
            .entry(peer_id.to_string())
            .or_default()
            .insert(resource_id.to_string());
        self.peer_tokens
            .write()
            .expect("tokens lock")
            .entry(peer_id.to_string())
            .or_default();
        true
    }

    pub fn revoke_resource(&self, peer_id: &str, resource_id: &str) {
        if let Some(set) = self.grants.write().expect("grants lock").get_mut(peer_id) {
            set.remove(resource_id);
        }
    }

    /// Immediately revokes all grants for a peer and cancels any in-flight proxy calls.
    pub fn revoke_peer(&self, peer_id: &str) {
        self.grants.write().expect("grants lock").remove(peer_id);
        if let Some(token) = self.peer_tokens.write().expect("tokens lock").remove(peer_id) {
            token.cancel();
        }
    }

    pub fn granted_descriptors(&self, peer_id: &str) -> Vec<ResourceDescriptor> {
        let grants = self.grants.read().expect("grants lock");
        let Some(allowed_ids) = grants.get(peer_id) else {
            return Vec::new();
        };
        let resources = self.resources.read().expect("resources lock");
        allowed_ids
            .iter()
            .filter_map(|id| resources.get(id).map(RegisteredResource::descriptor))
            .collect()
    }

    pub fn authorize(
        &self,
        peer_id: &str,
        resource_id: &str,
        action: &str,
    ) -> Option<(RegisteredResource, CancellationToken)> {
        let grants = self.grants.read().expect("grants lock");
        if !grants.get(peer_id)?.contains(resource_id) {
            return None;
        }
        let resource = self
            .resources
            .read()
            .expect("resources lock")
            .get(resource_id)?
            .clone();
        if !resource.allowed_actions.iter().any(|a| a == action) {
            return None;
        }
        let token = self
            .peer_tokens
            .read()
            .expect("tokens lock")
            .get(peer_id)
            .cloned()
            .unwrap_or_default();
        Some((resource, token))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grant_authorize_and_immediate_revoke() {
        let policy = GatewayPolicy::new();
        policy.register_resource(RegisteredResource {
            resource_id: "rag-1".into(),
            name: "Internal RAG".into(),
            allowed_actions: vec!["chat".into()],
            target: ResourceTarget::PrivateAi {
                endpoint_url: "http://127.0.0.1:8000/v1/chat/completions".into(),
                model: "local-llm".into(),
                api_key: Some("secret".into()),
            },
        });

        assert!(policy.authorize("guest-1", "rag-1", "chat").is_none());
        assert!(policy.grant("guest-1", "rag-1"));

        let (_, cancel_token) = policy
            .authorize("guest-1", "rag-1", "chat")
            .expect("should authorize");
        assert!(policy.authorize("guest-1", "rag-1", "delete").is_none());
        assert!(!cancel_token.is_cancelled());

        policy.revoke_peer("guest-1");
        assert!(cancel_token.is_cancelled());
        assert!(policy.authorize("guest-1", "rag-1", "chat").is_none());
    }
}
