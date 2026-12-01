use std::sync::Arc;
use std::time::Duration;

use reqwest::redirect::Policy as RedirectPolicy;
use serde_json::{json, Value};
use thiserror::Error;

use crate::policy::{GatewayPolicy, ResourceTarget};

const MAX_DOC_BYTES: u64 = 10 * 1024 * 1024; // 10 MB safety cap

#[derive(Debug, Error)]
pub enum GatewayError {
    #[error("access denied for resource {0}")]
    AccessDenied(String),
    #[error("request cancelled due to revocation")]
    Revoked,
    #[error("invalid payload: {0}")]
    InvalidPayload(String),
    #[error("upstream request failed: {0}")]
    Upstream(String),
    #[error("file read failed: {0}")]
    Io(#[from] std::io::Error),
}

pub struct ResourceGateway {
    policy: Arc<GatewayPolicy>,
    http: reqwest::Client,
}

impl ResourceGateway {
    pub fn new(policy: Arc<GatewayPolicy>) -> Self {
        // Disable redirects to prevent SSRF redirect pivoting.
        let http = reqwest::Client::builder()
            .redirect(RedirectPolicy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .expect("reqwest client");
        Self { policy, http }
    }

    pub fn policy(&self) -> &Arc<GatewayPolicy> {
        &self.policy
    }

    pub async fn invoke(
        &self,
        peer_id: &str,
        resource_id: &str,
        action: &str,
        payload: Value,
    ) -> Result<Value, GatewayError> {
        let (resource, cancel) = self
            .policy
            .authorize(peer_id, resource_id, action)
            .ok_or_else(|| GatewayError::AccessDenied(resource_id.to_string()))?;

        tokio::select! {
            _ = cancel.cancelled() => Err(GatewayError::Revoked),
            result = self.execute(&resource.target, payload) => result,
        }
    }

    async fn execute(&self, target: &ResourceTarget, payload: Value) -> Result<Value, GatewayError> {
        match target {
            ResourceTarget::PrivateAi {
                endpoint_url,
                model,
                api_key,
            } => {
                let prompt = payload
                    .get("prompt")
                    .and_then(Value::as_str)
                    .ok_or_else(|| GatewayError::InvalidPayload("missing 'prompt'".into()))?;

                let body = json!({
                    "model": model,
                    "messages": [{ "role": "user", "content": prompt }]
                });

                let mut req = self.http.post(endpoint_url).json(&body);
                if let Some(key) = api_key {
                    req = req.bearer_auth(key);
                }

                let resp = req
                    .send()
                    .await
                    .map_err(|e| GatewayError::Upstream(e.to_string()))?;

                if !resp.status().is_success() {
                    return Err(GatewayError::Upstream(format!(
                        "upstream returned HTTP {}",
                        resp.status()
                    )));
                }

                resp.json::<Value>()
                    .await
                    .map_err(|e| GatewayError::Upstream(e.to_string()))
            }
            ResourceTarget::ReadonlyDoc { file_path } => {
                let meta = tokio::fs::metadata(file_path).await?;
                if meta.len() > MAX_DOC_BYTES {
                    return Err(GatewayError::InvalidPayload(
                        "document exceeds 10MB limit".into(),
                    ));
                }
                let content = tokio::fs::read_to_string(file_path).await?;
                Ok(json!({
                    "filename": file_path.file_name().and_then(|n| n.to_str()).unwrap_or("document"),
                    "content": content,
                }))
            }
        }
    }
}
