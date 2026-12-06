//! The `rushd` daemon.
//!
//! Boots `Core` once, then accepts clients on the named pipe and serves the
//! typed protocol in `ide_server::proto`. The GUI can later connect with
//! `CoreClient` instead of constructing `Core` itself.

use ide_app::Core;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let mut core = match Core::boot() {
        Ok(core) => core,
        Err(err) => {
            tracing::error!(error = %err, "failed to boot core");
            std::process::exit(1);
        }
    };

    let errors = core.connect_mcp().await;
    for (server, err) in &errors {
        tracing::warn!(server = %server, error = %err, "mcp server failed");
    }
    tracing::info!(
        providers = core.provider_ids().len(),
        skills = core.skills().len(),
        tools = core.tool_count(),
        mcp_errors = errors.len(),
        pipe = ide_server::transport::DEFAULT_PIPE,
        "rushd core booted"
    );

    #[cfg(windows)]
    serve(&mut core).await;
}

/// Accept clients and serve the protocol until the process is stopped.
#[cfg(windows)]
async fn serve(core: &mut Core) {
    use ide_server::proto::dispatch;
    use ide_server::transport::windows::Server;

    loop {
        match Server::accept(ide_server::transport::DEFAULT_PIPE).await {
            Ok(mut server) => {
                tracing::info!("client connected");
                if let Err(err) = server.serve(|request| dispatch(core, request)).await {
                    tracing::warn!(error = %err, "client connection ended with an error");
                }
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to accept a client");
                break;
            }
        }
    }
}
