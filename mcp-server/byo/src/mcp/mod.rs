//! MCP server wiring: discovery metadata, `ServerHandler` implementation, and completions.

pub mod prompts;
pub mod resources;
pub mod tools;

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use rust_mcp_sdk::{
    McpServer, RequestContext, ServerDetails, mcp_icon,
    mcp_server::ServerHandler,
    schema::{
        CallToolRequestParams, CallToolResult, CompleteRequestParams, CompleteRequestRef,
        CompleteResult, CompleteResultCompletion, GetPromptRequestParams, Icon, Implementation,
        JsonObject, ListPromptsResult, ListPromptsResultCacheScope, ListResourceTemplatesResult,
        ListResourceTemplatesResultCacheScope, ListResourcesResult, ListResourcesResultCacheScope,
        ListToolsResult, ListToolsResultCacheScope, MetaObject, PaginatedRequestParams,
        ReadResourceRequestParams, ReadResourceResult, Resource, RpcError, ServerCapabilities,
        ServerCapabilitiesPrompts, ServerCapabilitiesResources, ServerCapabilitiesTools,
        ServerResult, schema_utils::CallToolError,
    },
};

use crate::store::NoteStore;

/// Icons attached to tools, resources, prompts, and resource links.
pub fn badge_icon() -> Icon {
    let src = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(resources::BADGE_PNG)
    );
    mcp_icon!(src = src, mime_type = "image/png", sizes = ["64x64"])
}

/// Builds a `MetaObject` from a JSON object value.
pub(super) fn meta_object(value: serde_json::Value) -> MetaObject {
    MetaObject(value.as_object().cloned().unwrap_or_default())
}

/// Server identity, capabilities, and instructions returned by `server/discover`.
pub fn server_details() -> ServerDetails {
    ServerDetails {
        server_info: Implementation {
            name: "mcp-server-byo".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            title: Some("Notes MCP Server (BYO)".to_string()),
            description: Some(
                "MCP 2026-07-28 notes server mounted into an existing Actix Web app with ordinary HTTP routes."
                    .to_string(),
            ),
            icons: vec![badge_icon()],
            website_url: Some("https://github.com/actix/examples".to_string()),
        },
        capabilities: ServerCapabilities {
            completions: Some(JsonObject(std::collections::BTreeMap::new())),
            tools: Some(ServerCapabilitiesTools { list_changed: None }),
            resources: Some(ServerCapabilitiesResources {
                list_changed: None,
                subscribe: None,
            }),
            prompts: Some(ServerCapabilitiesPrompts { list_changed: None }),
            ..Default::default()
        },
        meta: None,
        instructions: Some(
            "Use create_note, update_note, and search_notes to manage the in-memory notes. \
             The same notes are served over HTTP at GET /api/notes. \
             Read notes://guide for usage details, or notes://notes/{id} for one note."
                .to_string(),
        ),
    }
}

/// `ServerHandler` backed by the shared [`NoteStore`].
pub struct NotesHandler {
    notes: Arc<NoteStore>,
}

impl NotesHandler {
    pub fn new(notes: Arc<NoteStore>) -> Self {
        Self { notes }
    }
}

#[async_trait]
impl ServerHandler for NotesHandler {
    async fn handle_list_tools_request(
        &self,
        _params: Option<PaginatedRequestParams>,
        _context: &RequestContext,
        _runtime: Arc<dyn McpServer>,
    ) -> Result<ListToolsResult, RpcError> {
        let icons = vec![badge_icon()];
        let tools = tools::NoteTools::tools()
            .into_iter()
            .map(|mut tool| {
                tool.icons = icons.clone();
                tool
            })
            .collect();

        Ok(ListToolsResult {
            tools,
            meta: None,
            next_cursor: None,
            cache_scope: ListToolsResultCacheScope::Public,
            result_type: "complete".to_string(),
            ttl_ms: resources::LIST_TTL_MS,
        })
    }

    async fn handle_call_tool_request(
        &self,
        params: CallToolRequestParams,
        _context: &RequestContext,
        _runtime: Arc<dyn McpServer>,
    ) -> Result<ServerResult, CallToolError> {
        let tool = tools::NoteTools::try_from(params).map_err(CallToolError::new)?;
        let result: CallToolResult = tools::call_tool(tool, &self.notes)?;
        Ok(result.into())
    }

    async fn handle_list_resources_request(
        &self,
        _params: Option<PaginatedRequestParams>,
        _context: &RequestContext,
        _runtime: Arc<dyn McpServer>,
    ) -> Result<ListResourcesResult, RpcError> {
        let resources: Vec<Resource> = resources::listed_resources(&[badge_icon()]);
        Ok(ListResourcesResult {
            resources,
            meta: None,
            next_cursor: None,
            cache_scope: ListResourcesResultCacheScope::Public,
            result_type: "complete".to_string(),
            ttl_ms: resources::LIST_TTL_MS,
        })
    }

    async fn handle_list_resource_templates_request(
        &self,
        _params: Option<PaginatedRequestParams>,
        _context: &RequestContext,
        _runtime: Arc<dyn McpServer>,
    ) -> Result<ListResourceTemplatesResult, RpcError> {
        let templates = resources::listed_templates(&[badge_icon()]);
        Ok(ListResourceTemplatesResult {
            resource_templates: templates,
            meta: None,
            next_cursor: None,
            cache_scope: ListResourceTemplatesResultCacheScope::Public,
            result_type: "complete".to_string(),
            ttl_ms: resources::LIST_TTL_MS,
        })
    }

    async fn handle_read_resource_request(
        &self,
        params: ReadResourceRequestParams,
        _context: &RequestContext,
        _runtime: Arc<dyn McpServer>,
    ) -> Result<ServerResult, RpcError> {
        let uri = params.uri.as_str();
        let result: ReadResourceResult = match uri {
            resources::GUIDE_URI => resources::read_guide(uri),
            resources::SNAPSHOT_URI => resources::read_snapshot(&self.notes, uri)?,
            resources::BADGE_URI => resources::read_badge(uri),
            other => match other.strip_prefix(resources::NOTE_URI_PREFIX) {
                Some(id) => resources::read_note(&self.notes, other, id)?,
                None => {
                    return Err(RpcError::invalid_params()
                        .with_message(format!("Unknown resource URI '{other}'.")));
                }
            },
        };
        Ok(result.into())
    }

    async fn handle_list_prompts_request(
        &self,
        _params: Option<PaginatedRequestParams>,
        _context: &RequestContext,
        _runtime: Arc<dyn McpServer>,
    ) -> Result<ListPromptsResult, RpcError> {
        let prompts = prompts::listed_prompts(&[badge_icon()]);
        Ok(ListPromptsResult {
            prompts,
            meta: None,
            next_cursor: None,
            cache_scope: ListPromptsResultCacheScope::Public,
            result_type: "complete".to_string(),
            ttl_ms: resources::LIST_TTL_MS,
        })
    }

    async fn handle_get_prompt_request(
        &self,
        params: GetPromptRequestParams,
        _context: &RequestContext,
        _runtime: Arc<dyn McpServer>,
    ) -> Result<ServerResult, RpcError> {
        if params.name != prompts::prompt_name() {
            return Err(RpcError::invalid_params()
                .with_message(format!("Unknown prompt '{}'.", params.name)));
        }

        let args = prompts::SummarizeNotesPrompt::from_arguments(params.arguments.as_ref())?;
        let result = prompts::render(&self.notes, &args, &[badge_icon()]);
        Ok(result.into())
    }

    async fn handle_complete_request(
        &self,
        params: CompleteRequestParams,
        _context: &RequestContext,
        _runtime: Arc<dyn McpServer>,
    ) -> Result<CompleteResult, RpcError> {
        let completion = match &params.ref_ {
            CompleteRequestRef::PromptReference(prompt_ref)
                if prompt_ref.name == prompts::prompt_name() && params.argument.name == "tag" =>
            {
                complete_values(self.notes.tags(), &params.argument.value)
            }
            CompleteRequestRef::ResourceTemplateReference(template_ref)
                if template_ref.uri == resources::NOTE_URI_TEMPLATE
                    && params.argument.name == "id" =>
            {
                complete_values(self.notes.ids(), &params.argument.value)
            }
            _ => {
                return Err(RpcError::invalid_params().with_message(format!(
                    "No completion handler for argument '{}'.",
                    params.argument.name
                )));
            }
        };

        Ok(CompleteResult {
            completion,
            meta: None,
            result_type: "complete".to_string(),
        })
    }
}

fn complete_values(candidates: Vec<String>, prefix: &str) -> CompleteResultCompletion {
    let prefix = prefix.to_lowercase();
    let matched: Vec<String> = candidates
        .into_iter()
        .filter(|candidate| candidate.to_lowercase().starts_with(&prefix))
        .collect();

    let total = matched.len();
    let has_more = total > 100;
    let mut values = matched;
    values.truncate(100);

    CompleteResultCompletion {
        values,
        has_more: Some(has_more),
        total: Some(total as i64),
    }
}
