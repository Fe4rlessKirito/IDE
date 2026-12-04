//! Placeholder daemon binary.
//!
//! This is the seam where the in-process `Core` becomes a long-lived server:
//! bind a local socket (named pipe on Windows), accept clients, and forward
//! `Core` calls. The GUI would then connect instead of constructing `Core`
//! directly. Kept as a runnable stub so the split is a swap, not a rewrite.

use ide_app::Core;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    match Core::boot() {
        Ok(mut core) => {
            let errors = core.connect_mcp().await;
            for (server, err) in &errors {
                tracing::warn!(server = %server, error = %err, "mcp server failed");
            }
            tracing::info!(
                providers = core.provider_ids().len(),
                skills = core.skills().len(),
                tools = core.tool_count(),
                mcp_errors = errors.len(),
                "rushd core booted (daemon transport not wired yet)"
            );
        }
        Err(err) => {
            tracing::error!(error = %err, "failed to boot core");
            std::process::exit(1);
        }
    }
}
