use std::sync::Arc;

use async_stream::stream;
use futures::StreamExt;
use tokio::sync::Mutex;

use crate::account::AccountPool;
use crate::provider::{Credentials, Provider, ProviderError};
use crate::types::{ChatEvent, ChatRequest, ChatStream};

/// Wraps a concrete provider with its account pool and provides failover.
///
/// * Connect-time failures (429, 5xx, timeouts) retry on the next account.
/// * Mid-stream failures abort the attempt, emit `ChatEvent::Restart` so the UI
///   can drop partial output, and re-issue on the next account.
/// * Success/failure is reported back to the pool so cooldowns and prompt-cache
///   affinity stay accurate.
pub struct RotatingProvider {
    inner: Arc<dyn Provider>,
    pool: Arc<Mutex<AccountPool>>,
}

impl RotatingProvider {
    pub fn new(inner: Arc<dyn Provider>, pool: Arc<Mutex<AccountPool>>) -> Self {
        Self { inner, pool }
    }

    pub fn provider(&self) -> &Arc<dyn Provider> {
        &self.inner
    }

    pub fn pool(&self) -> &Arc<Mutex<AccountPool>> {
        &self.pool
    }

    pub fn stream_chat(&self, request: ChatRequest) -> ChatStream {
        let inner = self.inner.clone();
        let pool = self.pool.clone();

        Box::pin(stream! {
            let max_attempts = {
                let p = pool.lock().await;
                p.len().max(1) * 2
            };
            let mut attempt = 0usize;

            while attempt < max_attempts {
                attempt += 1;

                let acquired = {
                    let mut p = pool.lock().await;
                    p.acquire().and_then(|idx| {
                        p.get(idx).cloned().map(|account| {
                            let creds = Credentials {
                                api_key: account.api_key.clone(),
                                base_url: account.base_url.clone(),
                            };
                            (idx, creds)
                        })
                    })
                };

                let Some((idx, creds)) = acquired else {
                    yield Err(ProviderError::other(
                        "no healthy accounts available; all are cooling down",
                    ));
                    return;
                };

                match inner.stream_chat(&creds, request.clone()).await {
                    Ok(mut events) => {
                        let mut retry: Option<ProviderError> = None;

                        while let Some(item) = events.next().await {
                            match item {
                                Ok(event) => yield Ok(event),
                                Err(err) => {
                                    if err.is_retryable() && attempt < max_attempts {
                                        retry = Some(err);
                                        break;
                                    }
                                    pool.lock().await.report_failure(idx, err.is_retryable());
                                    yield Err(err);
                                    return;
                                }
                            }
                        }

                        if let Some(err) = retry {
                            pool.lock().await.report_failure(idx, true);
                            yield Ok(ChatEvent::Restart { reason: err.to_string() });
                            continue;
                        }

                        pool.lock().await.report_success(idx);
                        return;
                    }
                    Err(err) => {
                        if err.is_retryable() && attempt < max_attempts {
                            pool.lock().await.report_failure(idx, true);
                            yield Ok(ChatEvent::Restart { reason: err.to_string() });
                            continue;
                        }
                        pool.lock().await.report_failure(idx, false);
                        yield Err(err);
                        return;
                    }
                }
            }

            yield Err(ProviderError::other("exhausted account rotation retries"));
        })
    }
}
