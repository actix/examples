//! Prompt definitions and prompt rendering for the notes server.

use rust_mcp_sdk::{
    macros::mcp_prompt,
    schema::{
        Annotations, ContentBlock, GetPromptResult, Icon, Prompt, PromptMessage, ResourceLink,
        Role, TextContent,
    },
};
use serde::{Deserialize, Serialize};

use crate::store::{Note, NoteStore};

/// Name of the summarize prompt, as exposed by the `mcp_prompt` macro.
pub fn prompt_name() -> &'static str {
    SummarizeNotesPrompt::prompt_name()
}

#[mcp_prompt(
    name = "summarize_notes",
    title = "Summarize Notes",
    description = "Summarize notes and suggest concrete next steps.",
    meta = r#"{"notes/kind": "prompt"}"#
)]
#[derive(Debug, Serialize, Deserialize)]
pub struct SummarizeNotesPrompt {
    #[prompt_argument(
        title = "Tag",
        description = "Optional tag to focus on, for example `mcp`."
    )]
    pub tag: Option<String>,
}

/// Prompts exposed by `prompts/list`, with the shared badge icon applied.
pub fn listed_prompts(icons: &[Icon]) -> Vec<Prompt> {
    let mut prompt = SummarizeNotesPrompt::prompt();
    prompt.icons = icons.to_vec();
    vec![prompt]
}

/// Renders the `summarize_notes` prompt from the current store contents.
pub fn render(store: &NoteStore, args: &SummarizeNotesPrompt, icons: &[Icon]) -> GetPromptResult {
    let tag = args
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|tag| !tag.is_empty());

    let notes: Vec<Note> = store.search(None, tag);

    let scope = match tag {
        Some(tag) => format!("tagged {tag}"),
        None => "across all tags".to_string(),
    };

    let note_lines = if notes.is_empty() {
        "- (no matching notes)".to_string()
    } else {
        notes
            .iter()
            .map(|note| {
                let tag = note.tag.as_deref().unwrap_or("untagged");
                let pinned = if note.pinned { ", pinned" } else { "" };
                format!("- {} [tag: {tag}{pinned}] {}", note.id, note.title)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let text = format!(
        "Summarize the following notes {scope} and suggest concrete next steps.\n\n\
         {note_lines}"
    );

    let link = ContentBlock::ResourceLink(ResourceLink::new(
        icons.to_vec(),
        "notes-snapshot".to_string(),
        super::resources::SNAPSHOT_URI.to_string(),
        Some(Annotations {
            audience: vec![Role::User, Role::Assistant],
            last_modified: None,
            priority: Some(0.5),
        }),
        Some("Current notes rendered as JSON".to_string()),
        Some(super::meta_object(
            serde_json::json!({ "notes/kind": "snapshot" }),
        )),
        Some("application/json".to_string()),
        None,
        Some("Notes Snapshot".to_string()),
    ));

    GetPromptResult {
        description: Some("Summary plan for the notes collection.".to_string()),
        messages: vec![
            PromptMessage {
                role: Role::User,
                content: ContentBlock::TextContent(TextContent::new(text, None, None)),
            },
            PromptMessage {
                role: Role::User,
                content: link,
            },
        ],
        meta: None,
        result_type: "complete".to_string(),
    }
}
