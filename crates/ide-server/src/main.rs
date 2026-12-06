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

    let daemon = std::sync::Arc::new(std::sync::Mutex::new(ide_server::proto::Daemon::new(core)));
    #[cfg(windows)]
    serve(daemon).await;
}

/// Accept clients and serve the protocol until the process is stopped. Each
/// client runs on its own task; requests serialize on the daemon mutex.
#[cfg(windows)]
async fn serve(daemon: std::sync::Arc<std::sync::Mutex<ide_server::proto::Daemon>>) {
    use ide_server::transport::windows::Server;

    loop {
        match Server::accept(ide_server::transport::DEFAULT_PIPE).await {
            Ok(server) => {
                tracing::info!("client connected");
                let daemon = daemon.clone();
                tokio::spawn(async move {
                    let mut server = server;
                    let result = server
                        .serve(move |request| {
                            let response = match daemon.lock() {
                                Ok(mut daemon) => daemon.dispatch(request),
                                Err(_) => ide_server::transport::Response::error(
                                    request.id,
                                    "daemon state is poisoned",
                                ),
                            };
                            async move { response }
                        })
                        .await;
                    if let Err(err) = result {
                        tracing::warn!(error = %err, "client connection ended with an error");
                    }
                });
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to accept a client");
                break;
            }
        }
    }
}
