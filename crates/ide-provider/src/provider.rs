use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ide_core::config::{ProviderConfig, ProviderKind};

use crate::anthropic::AnthropicProvider;
use crate::openai::OpenAiProvider;
use crate::types::{ChatRequest, ChatStream};

#[derive(Debug, Clone, Default)]
pub struct Credentials {
    pub api_key: Option<String>,
    /// Overrides the provider's default base URL (per-account endpoints).
    pub base_url: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("api error ({status}): {message}")]
    Api {
        status: u16,
        message: String,
        retryable: bool,
    },

    #[error("stream error: {0}")]
    Stream(String),

    #[error("provider error: {0}")]
    Other(String),
}

impl ProviderError {
    pub fn api(status: u16, message: impl Into<String>) -> Self {
        let retryable = status == 429 || status == 408 || (500..600).contains(&status);
        ProviderError::Api {
            status,
            message: message.into(),
            retryable,
        }
    }

    pub fn other(msg: impl Into<String>) -> Self {
        ProviderError::Other(msg.into())
    }

    /// Whether the request may be retried on a different account.
    pub fn is_retryable(&self) -> bool {
        match self {
            ProviderError::Http(e) => e.is_timeout() || e.is_connect() || e.is_request(),
            ProviderError::Api { retryable, .. } => *retryable,
            ProviderError::Stream(_) => true,
            ProviderError::Other(_) => false,
        }
    }
}

/// Shared HTTP client for provider calls: a bounded connect timeout and an idle
/// read timeout so a stalled endpoint fails the turn instead of hanging it. The
/// read timeout is per-read, so a long streaming response stays alive as long as
/// bytes keep arriving.
pub(crate) fn http_client() -> reqwest::Client {
    http_client_with(std::time::Duration::from_secs(120))
}

/// Build the client with an explicit idle (read) timeout (used by tests).
pub(crate) fn http_client_with(read_timeout: std::time::Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        .read_timeout(read_timeout)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> &str;

    async fn stream_chat(
        &self,
        credentials: &Credentials,
        request: ChatRequest,
    ) -> Result<ChatStream, ProviderError>;

    /// Cheap reachability/auth check for the Settings "Test" button.
    async fn probe(
        &self,
        _credentials: &Credentials,
        _model: &str,
    ) -> Result<String, ProviderError> {
        Err(ProviderError::other(
            "probe not implemented for this provider",
        ))
    }

    /// List available model ids for the model picker.
    async fn list_models(&self, _credentials: &Credentials) -> Result<Vec<String>, ProviderError> {
        Ok(Vec::new())
    }
}

/// Holds one client per configured provider.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    providers: HashMap<String, Arc<dyn Provider>>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_config(configs: &[ProviderConfig]) -> Self {
        let mut registry = Self::new();
        for cfg in configs {
            let base = cfg
                .base_url
                .clone()
                .unwrap_or_else(|| default_base_url(cfg.kind).to_string());
            let provider: Arc<dyn Provider> = match cfg.kind {
                ProviderKind::OpenAiCompatible => {
                    Arc::new(OpenAiProvider::new(cfg.id.clone(), base))
                }
                ProviderKind::Anthropic => Arc::new(AnthropicProvider::new(cfg.id.clone(), base)),
            };
            registry.insert(provider);
        }
        registry
    }

    pub fn insert(&mut self, provider: Arc<dyn Provider>) {
        self.providers.insert(provider.id().to_string(), provider);
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Provider>> {
        self.providers.get(id).cloned()
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.providers.keys().map(|s| s.as_str())
    }
}

pub fn default_base_url(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::OpenAiCompatible => "https://api.openai.com/v1",
        ProviderKind::Anthropic => "https://api.anthropic.com",
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::time::Duration;

    use super::{http_client, http_client_with};

    #[test]
    fn read_timeout_fires_on_a_stalled_server() {
        // A server that accepts the connection and then never replies.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut socket, _)) = listener.accept() {
                // Read the request line so the client is mid-response, then hold.
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf);
                std::thread::sleep(Duration::from_millis(700));
            }
        });

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime.block_on(async {
            let client = http_client_with(Duration::from_millis(150));
            client.get(format!("http://{addr}/")).send().await
        });
        assert!(result.is_err(), "expected the stalled request to fail");
        assert!(
            result.unwrap_err().is_timeout(),
            "expected a timeout error, not a connect/other error"
        );
        let _ = server.join();
    }

    #[test]
    fn default_client_builds() {
        // The production client (long idle timeout) must construct without panic.
        let _ = http_client();
    }
}
