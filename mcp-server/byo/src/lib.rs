//! BYO ("bring your own") Actix Web application that mounts MCP alongside
//! ordinary HTTP routes.
//!
//! The host app keeps ownership of the listener, middleware, routes, and
//! 404 handling; MCP is added with `rust_mcp_actix::mcp_configure` and shares
//! the same `Arc<NoteStore>` as the `/api/notes` routes.
//!
//! The `store.rs` and `mcp/` modules mirror the standalone example so both
//! examples stay self-contained.

pub mod mcp;
pub mod store;
pub mod web;

use std::sync::Arc;

use actix_web::{
    App, HttpServer,
    dev::Server,
    middleware::{DefaultHeaders, Logger},
};
use rust_mcp_actix::{McpMountOptions, mcp_configure};
use rust_mcp_sdk::{
    ToMcpServerHandler,
    mcp_http::{
        DnsRebindingOptions, McpAppState, McpHttpHandler, Middleware, resolve_dns_middleware,
    },
};
use store::NoteStore;

/// MCP state mounted into the host Actix application.
pub struct McpLayer {
    state: Arc<McpAppState>,
    http_handler: Arc<McpHttpHandler>,
    mount_opts: McpMountOptions,
}

impl McpLayer {
    /// Builds MCP state for `store`, matching the DNS-rebinding defaults of
    /// `create_actix_server`. Wildcard binds need explicit `allowed_hosts`.
    pub fn new(store: Arc<NoteStore>, host: &str, port: u16) -> Self {
        let state = Arc::new(McpAppState::new(
            mcp::server_details(),
            mcp::NotesHandler::new(store).to_mcp_server_handler(),
        ));

        let mut dns_opts = DnsRebindingOptions::default();
        let mut middlewares: Vec<Arc<dyn Middleware>> = Vec::new();
        if let Some(dns) = resolve_dns_middleware(&mut dns_opts, host, port) {
            middlewares.push(Arc::new(dns));
        }

        let http_handler = Arc::new(McpHttpHandler::without_auth(middlewares, None));
        let mount_opts = McpMountOptions {
            health_endpoint: Some("/health".to_string()),
            ..Default::default()
        };

        Self {
            state,
            http_handler,
            mount_opts,
        }
    }
}

/// Registers the host application routes and the MCP routes on one Actix app.
pub fn configure_app(
    cfg: &mut actix_web::web::ServiceConfig,
    store: Arc<NoteStore>,
    mcp: &McpLayer,
) {
    mcp_configure(
        cfg,
        mcp.state.clone(),
        mcp.http_handler.clone(),
        &mcp.mount_opts,
    );
    web::configure_routes(cfg, store);
}

/// Builds and starts the host Actix application on `host:port`.
pub fn build_http_server(host: &str, port: u16, store: Arc<NoteStore>) -> std::io::Result<Server> {
    let mcp = Arc::new(McpLayer::new(store.clone(), host, port));
    let server = HttpServer::new(move || {
        let store = store.clone();
        let mcp = mcp.clone();
        App::new()
            .wrap(Logger::default())
            .wrap(DefaultHeaders::new().add(("x-notes-example", "byo")))
            .configure(move |cfg| configure_app(cfg, store.clone(), &mcp))
            .default_service(actix_web::web::route().to(web::not_found))
    })
    .bind((host, port))?
    .run();
    Ok(server)
}
