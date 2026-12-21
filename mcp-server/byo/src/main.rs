use std::sync::Arc;

use mcp_server_byo::{build_http_server, store::NoteStore};

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    // The SDK and Actix adapter log through `tracing`, so install a tracing subscriber.
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(env_filter).init();

    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = std::env::var("PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(8080);

    tracing::info!("Notes app listening on http://{host}:{port}");
    tracing::info!("  API:    GET /api/notes, GET /api/notes/{{id}}");
    tracing::info!("  MCP:    POST /mcp");
    tracing::info!("  Health: GET /health");

    let store = Arc::new(NoteStore::seeded());
    build_http_server(&host, port, store)?.await
}
