//! Ordinary Actix Web routes that share the note store with MCP.

use std::sync::Arc;

use actix_web::{HttpResponse, Responder, get, web};
use serde_json::json;

use crate::store::NoteStore;

/// Registers the existing application routes on the Actix app.
pub fn configure_routes(cfg: &mut web::ServiceConfig, store: Arc<NoteStore>) {
    cfg.app_data(web::Data::new(store))
        .service(list_notes)
        .service(get_note);
}

/// `GET /api/notes` — the current notes as JSON.
#[get("/api/notes")]
async fn list_notes(store: web::Data<Arc<NoteStore>>) -> impl Responder {
    HttpResponse::Ok().json(store.list())
}

/// `GET /api/notes/{id}` — a single note, or the host's 404 JSON body.
#[get("/api/notes/{id}")]
async fn get_note(store: web::Data<Arc<NoteStore>>, id: web::Path<String>) -> impl Responder {
    let id = id.into_inner();
    match store.get(&id) {
        Some(note) => HttpResponse::Ok().json(note),
        None => HttpResponse::NotFound().json(json!({ "error": format!("note '{id}' not found") })),
    }
}

/// Host-owned 404 handler, used for every unmatched route (including non-MCP paths).
pub async fn not_found() -> impl Responder {
    HttpResponse::NotFound().json(json!({ "error": "not found" }))
}
