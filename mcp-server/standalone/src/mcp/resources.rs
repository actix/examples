//! Resource definitions and resource-read helpers for the notes server.

use base64::Engine as _;
use rust_mcp_sdk::{
    macros::{mcp_resource, mcp_resource_template},
    schema::{
        BlobResourceContents, Icon, ReadResourceResult, ReadResourceResultCacheScope, Resource,
        ResourceTemplate, RpcError, TextResourceContents,
    },
};

use crate::store::NoteStore;

pub const GUIDE_URI: &str = "notes://guide";
pub const SNAPSHOT_URI: &str = "notes://notes";
pub const BADGE_URI: &str = "notes://assets/notes-badge.png";
pub const NOTE_URI_TEMPLATE: &str = "notes://notes/{id}";
pub const NOTE_URI_PREFIX: &str = "notes://notes/";

/// Bundled 64x64 PNG badge, shared by the blob resource and the MCP icons.
pub const BADGE_PNG: &[u8] = include_bytes!("../../assets/notes-badge.png");

pub const LIST_TTL_MS: u64 = 60_000;
pub const GUIDE_TTL_MS: u64 = 300_000;
pub const BADGE_TTL_MS: u64 = 86_400_000;
pub const NOTE_TTL_MS: u64 = 5_000;

/// Builds the URI for a single note resource.
pub fn note_uri(id: &str) -> String {
    format!("{NOTE_URI_PREFIX}{id}")
}

#[mcp_resource(
    name = "notes-guide",
    title = "Notes Guide",
    description = "Usage guide for the notes MCP server.",
    mime_type = "text/markdown",
    uri = "notes://guide",
    audience = ["user", "assistant"],
    meta = r#"{"notes/kind": "guide"}"#
)]
pub struct GuideResource;

#[mcp_resource(
    name = "notes-snapshot",
    title = "Notes Snapshot",
    description = "Current notes rendered as a JSON snapshot.",
    mime_type = "application/json",
    uri = "notes://notes",
    audience = ["user", "assistant"],
    meta = r#"{"notes/kind": "snapshot"}"#
)]
pub struct NotesSnapshotResource;

#[mcp_resource(
    name = "notes-badge",
    title = "Notes Badge",
    description = "Bundled PNG badge used as the notes icon.",
    mime_type = "image/png",
    size = 241,
    uri = "notes://assets/notes-badge.png",
    audience = ["user", "assistant"],
    meta = r#"{"notes/kind": "asset"}"#
)]
pub struct BadgeResource;

#[mcp_resource_template(
    name = "note",
    title = "Note Detail",
    description = "Read a single note as JSON by its ID.",
    mime_type = "application/json",
    uri_template = "notes://notes/{id}",
    audience = ["user", "assistant"],
    meta = r#"{"notes/kind": "note-template"}"#
)]
pub struct NoteResourceTemplate;

const GUIDE_TEXT: &str = "\
# Notes MCP Server

Stateless MCP `2026-07-28` server: send every request as a `POST /mcp` with
`Accept: application/json, text/event-stream`, `Content-Type: application/json`,
`Mcp-Method`, and (for targeted calls) `Mcp-Name`.

## Tools
- `create_note`: create a note (`title` required; optional `content`, `tag`).
- `update_note`: pin or unpin a note (`id` and `pinned`).
- `search_notes`: filter notes by keyword and/or tag.

## Resources
- `notes://guide` (this file)
- `notes://notes` (JSON snapshot of the notes)
- `notes://notes/{id}` (single note as JSON)
- `notes://assets/notes-badge.png` (binary PNG blob)

## Prompts and completions
- `summarize_notes` accepts an optional `tag` argument.
- `completion/complete` suggests tags for the prompt argument and note IDs
  for the `notes://notes/{id}` template.
";

/// Resources exposed by `resources/list`, with the shared badge icon applied.
pub fn listed_resources(icons: &[Icon]) -> Vec<Resource> {
    let mut resources = vec![
        GuideResource::resource(),
        NotesSnapshotResource::resource(),
        BadgeResource::resource(),
    ];
    for resource in &mut resources {
        resource.icons = icons.to_vec();
    }
    resources
}

/// Resource templates exposed by `resources/templates/list`.
pub fn listed_templates(icons: &[Icon]) -> Vec<ResourceTemplate> {
    let mut template = NoteResourceTemplate::resource_template();
    template.icons = icons.to_vec();
    vec![template]
}

/// Reads the static Markdown guide.
pub fn read_guide(uri: &str) -> ReadResourceResult {
    text_resource(
        uri,
        "text/markdown",
        GUIDE_TEXT.to_string(),
        ReadResourceResultCacheScope::Public,
        GUIDE_TTL_MS,
    )
}

/// Reads the current notes snapshot as pretty-printed JSON.
pub fn read_snapshot(store: &NoteStore, uri: &str) -> Result<ReadResourceResult, RpcError> {
    let snapshot = serde_json::json!({ "notes": store.list() });
    let text = serde_json::to_string_pretty(&snapshot)
        .map_err(|err| RpcError::internal_error().with_message(err.to_string()))?;
    Ok(text_resource(
        uri,
        "application/json",
        text,
        ReadResourceResultCacheScope::Private,
        NOTE_TTL_MS,
    ))
}

/// Reads the embedded PNG badge as a base64 blob.
pub fn read_badge(uri: &str) -> ReadResourceResult {
    let blob = base64::engine::general_purpose::STANDARD.encode(BADGE_PNG);
    ReadResourceResult {
        contents: vec![
            BlobResourceContents {
                blob,
                meta: None,
                mime_type: Some("image/png".to_string()),
                uri: uri.to_string(),
            }
            .into(),
        ],
        cache_scope: ReadResourceResultCacheScope::Public,
        result_type: "complete".to_string(),
        ttl_ms: BADGE_TTL_MS,
        meta: None,
    }
}

/// Reads a single note by ID, or returns an invalid-params error.
pub fn read_note(store: &NoteStore, uri: &str, id: &str) -> Result<ReadResourceResult, RpcError> {
    let note = store.get(id).ok_or_else(|| {
        RpcError::invalid_params().with_message(format!("Note '{id}' was not found."))
    })?;
    let text = serde_json::to_string_pretty(&note)
        .map_err(|err| RpcError::internal_error().with_message(err.to_string()))?;
    Ok(text_resource(
        uri,
        "application/json",
        text,
        ReadResourceResultCacheScope::Private,
        NOTE_TTL_MS,
    ))
}

fn text_resource(
    uri: &str,
    mime_type: &str,
    text: String,
    cache_scope: ReadResourceResultCacheScope,
    ttl_ms: u64,
) -> ReadResourceResult {
    ReadResourceResult {
        contents: vec![
            TextResourceContents {
                uri: uri.to_string(),
                mime_type: Some(mime_type.to_string()),
                text,
                meta: None,
            }
            .into(),
        ],
        cache_scope,
        result_type: "complete".to_string(),
        ttl_ms,
        meta: None,
    }
}
