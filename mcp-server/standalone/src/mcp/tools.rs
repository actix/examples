//! Tool definitions and tool-call handling for the notes server.

use rust_mcp_sdk::{
    macros::{JsonSchema, mcp_tool},
    schema::{
        Annotations, CallToolResult, ContentBlock, ResourceLink, Role, TextContent,
        schema_utils::CallToolError,
    },
    tool_box,
};
use serde::{Deserialize, Serialize};

use crate::store::{Note, NoteStore};

#[mcp_tool(
    name = "create_note",
    title = "Create Note",
    description = "Create a note in the in-memory notes collection and return a link to its resource.",
    read_only_hint = false,
    destructive_hint = false,
    idempotent_hint = false,
    open_world_hint = false,
    meta = r#"{"notes/kind": "tool", "notes/mutates": true}"#
)]
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct CreateNote {
    /// Short, non-empty title for the new note.
    pub title: String,
    /// Optional body of the note.
    pub content: Option<String>,
    /// Optional tag used to group notes, for example `mcp`.
    pub tag: Option<String>,
}

#[mcp_tool(
    name = "update_note",
    title = "Update Note",
    description = "Pin or unpin an existing note by its ID.",
    read_only_hint = false,
    destructive_hint = false,
    idempotent_hint = true,
    open_world_hint = false,
    meta = r#"{"notes/kind": "tool", "notes/mutates": true}"#
)]
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct UpdateNote {
    /// ID of the note to update, for example `note-1`.
    pub id: String,
    /// Whether the note should be pinned.
    pub pinned: bool,
}

#[mcp_tool(
    name = "search_notes",
    title = "Search Notes",
    description = "Find notes by an optional keyword and/or tag filter.",
    read_only_hint = true,
    destructive_hint = false,
    idempotent_hint = true,
    open_world_hint = false,
    meta = r#"{"notes/kind": "tool", "notes/mutates": false}"#
)]
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct SearchNotes {
    /// Case-insensitive substring matched against the title and content.
    pub query: Option<String>,
    /// Optional tag filter, for example `actix`.
    pub tag: Option<String>,
}

tool_box!(NoteTools, [CreateNote, UpdateNote, SearchNotes]);

fn json_tool_result<T: Serialize>(
    value: &T,
    extra_content: Vec<ContentBlock>,
) -> Result<CallToolResult, CallToolError> {
    let structured = serde_json::to_value(value).map_err(CallToolError::new)?;
    let text = serde_json::to_string_pretty(&structured).map_err(CallToolError::new)?;

    let mut content = vec![ContentBlock::TextContent(TextContent::new(
        text, None, None,
    ))];
    content.extend(extra_content);

    Ok(CallToolResult {
        content,
        structured_content: Some(structured),
        is_error: None,
        meta: None,
        result_type: "complete".to_string(),
    })
}

fn note_resource_link(note: &Note) -> ContentBlock {
    ContentBlock::ResourceLink(ResourceLink::new(
        vec![super::badge_icon()],
        note.id.clone(),
        super::resources::note_uri(&note.id),
        Some(Annotations {
            audience: vec![Role::User, Role::Assistant],
            last_modified: None,
            priority: Some(0.8),
        }),
        Some(format!("Note '{}' in the notes collection", note.title)),
        Some(super::meta_object(
            serde_json::json!({ "notes/kind": "note", "notes/noteId": note.id }),
        )),
        Some("application/json".to_string()),
        None,
        Some(note.title.clone()),
    ))
}

/// Executes a parsed tool call against the shared store.
pub(crate) fn call_tool(
    tool: NoteTools,
    store: &NoteStore,
) -> Result<CallToolResult, CallToolError> {
    match tool {
        NoteTools::CreateNote(args) => {
            let note = store
                .create(&args.title, args.content.as_deref(), args.tag.as_deref())
                .map_err(|err| CallToolError::from_message(err.to_string()))?;
            let link = note_resource_link(&note);
            json_tool_result(&note, vec![link])
        }
        NoteTools::UpdateNote(args) => {
            let note = store
                .update_pinned(&args.id, args.pinned)
                .map_err(|err| CallToolError::from_message(err.to_string()))?;
            json_tool_result(&note, Vec::new())
        }
        NoteTools::SearchNotes(args) => {
            let notes = store.search(args.query.as_deref(), args.tag.as_deref());
            let payload = serde_json::json!({ "notes": notes });
            json_tool_result(&payload, Vec::new())
        }
    }
}
