//! Standalone Actix Web MCP notes server.
//!
//! Exposes the server builder so integration tests can boot the turnkey
//! `create_actix_server` runtime on an ephemeral port.

pub mod mcp;
pub mod store;

use std::sync::Arc;

use rust_mcp_actix::{ActixServer, ActixServerOptions, create_actix_server};
use rust_mcp_sdk::ToMcpServerHandler;
use store::NoteStore;

/// Builds the turnkey Actix MCP server backed by `store`.
pub fn build_server(host: impl Into<String>, port: u16, store: Arc<NoteStore>) -> ActixServer {
    let handler = mcp::NotesHandler::new(store).to_mcp_server_handler();

    create_actix_server(
        mcp::server_details(),
        handler,
        ActixServerOptions {
            host: host.into(),
            port,
            sse_support: false,
            health_endpoint: Some("/health".to_string()),
            ..Default::default()
        },
    )
}
