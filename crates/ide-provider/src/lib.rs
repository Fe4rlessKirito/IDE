//! Provider clients and the multi-account rotation pool.
//!
//! Design goals:
//! * One trait (`Provider`) for every vendor; two wire implementations
//!   (`openai` and `anthropic`) cover essentially the whole market.
//! * Credentials live in a `AccountPool`, never in the client. The pool decides
//!   which account is used and tracks health/cooldowns per account.
//! * Streaming is uniform: everything is a `Stream<Item = Result<ChatEvent>>`.

pub mod account;
pub mod anthropic;
pub mod openai;
pub mod provider;
pub mod rotating;
pub mod types;

pub use account::{Account, AccountHealth, AccountPool};
pub use anthropic::AnthropicProvider;
pub use openai::OpenAiProvider;
pub use provider::{Credentials, Provider, ProviderError, ProviderRegistry};
pub use rotating::RotatingProvider;
pub use types::{ChatEvent, ChatRequest, ChatStream, TokenUsage, ToolSchema};
