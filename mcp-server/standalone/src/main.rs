use std::sync::Arc;

use mcp_server_standalone::{build_server, store::NoteStore};
use rust_mcp_sdk::error::SdkResult;

/// Resolves on Ctrl+C (SIGINT) or, on Unix, SIGTERM.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

#[actix_web::main]
async fn main() -> SdkResult<()> {
    // The SDK and Actix adapter log through `tracing`, so install a tracing subscriber.
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(env_filter).init();

    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = std::env::var("PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(8080);

    let store = Arc::new(NoteStore::seeded());
    let server = build_server(host, port, store);

    // DNS-rebinding protection is on by default; wildcard binds need an
    // explicit `DnsRebindingOptions::allowed_hosts` list.
    let runtime = server.start_runtime().await?;
    tracing::info!("MCP notes server listening on http://127.0.0.1:{port}/mcp (health: /health)");

    shutdown_signal().await;
    tracing::info!("Shutdown signal received, stopping server");
    runtime.graceful_shutdown(None);
    runtime.await_server().await
}
