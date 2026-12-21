//! End-to-end tests for the standalone notes MCP server.
//!
//! The first test drives the raw HTTP wire contract; the second exercises the
//! same server through [`rust-mcp-sdk`](https://github.com/rust-mcp-stack/rust-mcp-sdk)'s client runtime.

use std::{sync::Arc, time::Duration};

use base64::Engine as _;
use mcp_server_standalone::{build_server, mcp::resources::BADGE_PNG, store::NoteStore};
use rust_mcp_sdk::{
    ClientDetails, McpClient, RequestOptions, StreamableTransportOptions,
    mcp_client::{ClientHandler, ClientRuntime, client_runtime},
    schema::{
        BlobResourceContents, CallToolRequestParams, CallToolResult, ClientCapabilities,
        CompleteRequestArgument, CompleteRequestParams, CompleteRequestRef, CompleteResult,
        ContentBlock, GetPromptRequestParams, GetPromptResult, Implementation,
        ListPromptsResultCacheScope, ListResourcesResultCacheScope, ListToolsResultCacheScope,
        PromptReference, ReadResourceContent, ReadResourceRequestParams, ReadResourceResult,
        ReadResourceResultCacheScope, RequestMetaObject, RequestParams, ResourceTemplateReference,
        Role, TextResourceContents,
    },
};
use serde_json::{Value, json};

struct TestClientHandler;
impl ClientHandler for TestClientHandler {}

fn pick_unused_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

async fn wait_for_health(http: &reqwest::Client, port: u16) {
    let url = format!("http://127.0.0.1:{port}/health");
    for _ in 0..100 {
        if http
            .get(&url)
            .send()
            .await
            .is_ok_and(|res| res.status().is_success())
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("server did not become healthy at {url}");
}

fn parse_sse_json(body: &str) -> Vec<Value> {
    body.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(|data| serde_json::from_str(data).expect("SSE data must be JSON"))
        .collect()
}

fn request_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

fn test_client_details() -> ClientDetails {
    ClientDetails {
        client_info: Implementation {
            name: "mcp-server-standalone-smoke-client".to_string(),
            version: "0.1.0".to_string(),
            title: None,
            description: None,
            icons: vec![],
            website_url: None,
        },
        capabilities: ClientCapabilities::default(),
    }
}

async fn call_tool(client: &ClientRuntime, name: &str, arguments: Value) -> CallToolResult {
    client
        .request_tool_call(CallToolRequestParams {
            name: name.to_string(),
            arguments: arguments.as_object().cloned(),
            meta: RequestMetaObject::default(),
            input_responses: None,
            request_state: None,
        })
        .await
        .expect("tools/call")
}

async fn read_resource(client: &ClientRuntime, uri: &str) -> ReadResourceResult {
    client
        .request_resource_read(ReadResourceRequestParams {
            uri: uri.to_string(),
            meta: RequestMetaObject::default(),
            input_responses: None,
            request_state: None,
        })
        .await
        .expect("resources/read")
}

async fn get_prompt(
    client: &ClientRuntime,
    name: &str,
    arguments: &[(&str, &str)],
) -> GetPromptResult {
    let arguments = arguments
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    client
        .request_prompt(GetPromptRequestParams {
            name: name.to_string(),
            arguments: Some(arguments),
            meta: RequestMetaObject::default(),
            input_responses: None,
            request_state: None,
        })
        .await
        .expect("prompts/get")
}

async fn complete(
    client: &ClientRuntime,
    reference: CompleteRequestRef,
    argument: &str,
    value: &str,
) -> CompleteResult {
    client
        .request_completion(CompleteRequestParams {
            argument: CompleteRequestArgument {
                name: argument.to_string(),
                value: value.to_string(),
            },
            context: None,
            meta: RequestMetaObject::default(),
            ref_: reference,
        })
        .await
        .expect("completion/complete")
}

fn prompt_ref(name: &str) -> CompleteRequestRef {
    CompleteRequestRef::PromptReference(PromptReference::new(name.to_string(), None))
}

fn template_ref(uri: &str) -> CompleteRequestRef {
    CompleteRequestRef::ResourceTemplateReference(ResourceTemplateReference::new(uri.to_string()))
}

fn text_resource(result: &ReadResourceResult) -> &TextResourceContents {
    match &result.contents[0] {
        ReadResourceContent::TextResourceContents(text) => text,
        other => panic!("expected text resource, got {other:?}"),
    }
}

fn blob_resource(result: &ReadResourceResult) -> &BlobResourceContents {
    match &result.contents[0] {
        ReadResourceContent::BlobResourceContents(blob) => blob,
        other => panic!("expected blob resource, got {other:?}"),
    }
}

#[tokio::test]
async fn raw_http_wire_contract() {
    let port = pick_unused_port();
    let store = Arc::new(NoteStore::seeded());
    let runtime = build_server("127.0.0.1", port, store)
        .start_runtime()
        .await
        .expect("start server runtime");

    let http = reqwest::Client::new();
    wait_for_health(&http, port).await;

    let mcp_url = format!("http://127.0.0.1:{port}/mcp");

    let health = http
        .get(format!("http://127.0.0.1:{port}/health"))
        .send()
        .await
        .expect("GET /health");
    assert_eq!(health.status(), reqwest::StatusCode::OK);

    let get_mcp = http.get(&mcp_url).send().await.expect("GET /mcp");
    assert_eq!(get_mcp.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);

    let delete_mcp = http.delete(&mcp_url).send().await.expect("DELETE /mcp");
    assert_eq!(delete_mcp.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);

    // A valid stateless server/discover request with all required headers.
    let discover = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "server/discover",
        "params": { "_meta": request_meta() }
    });
    let res = http
        .post(&mcp_url)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .header("Mcp-Method", "server/discover")
        .json(&discover)
        .send()
        .await
        .expect("POST server/discover");
    assert_eq!(res.status(), reqwest::StatusCode::OK);
    assert_eq!(
        res.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    let messages = parse_sse_json(&res.text().await.expect("discover body"));
    let result = &messages[0]["result"];
    assert!(result["capabilities"]["tools"].is_object());
    assert!(result["capabilities"]["resources"].is_object());
    assert!(result["capabilities"]["prompts"].is_object());
    assert!(result["capabilities"]["completions"].is_object());
    assert_eq!(result["supportedVersions"], json!(["2026-07-28"]));
    assert!(
        result["instructions"]
            .as_str()
            .is_some_and(|text| text.contains("create_note"))
    );
    let server_info = &result["_meta"]["io.modelcontextprotocol/serverInfo"];
    assert_eq!(server_info["title"], "Notes MCP Server (Standalone)");
    assert_eq!(
        server_info["websiteUrl"],
        "https://github.com/actix/examples"
    );
    assert!(
        server_info["icons"][0]["src"]
            .as_str()
            .expect("icon src")
            .starts_with("data:image/png;base64,")
    );

    // Missing Mcp-Method is rejected with the SEP-2243 header-mismatch error.
    let res = http
        .post(&mcp_url)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .json(&discover)
        .send()
        .await
        .expect("POST without Mcp-Method");
    assert_eq!(res.status(), reqwest::StatusCode::BAD_REQUEST);
    let error: Value = res.json().await.expect("header mismatch body");
    assert_eq!(error["error"]["code"], json!(-32020));

    // A targeted tools/call requires Mcp-Name in addition to Mcp-Method.
    let call = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "search_notes",
            "arguments": {},
            "_meta": request_meta()
        }
    });
    let res = http
        .post(&mcp_url)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .header("Mcp-Method", "tools/call")
        .json(&call)
        .send()
        .await
        .expect("POST without Mcp-Name");
    assert_eq!(res.status(), reqwest::StatusCode::BAD_REQUEST);
    let error: Value = res.json().await.expect("missing Mcp-Name body");
    assert_eq!(error["error"]["code"], json!(-32020));

    // Adding Mcp-Name completes the same request.
    let res = http
        .post(&mcp_url)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .header("Mcp-Method", "tools/call")
        .header("Mcp-Name", "search_notes")
        .json(&call)
        .send()
        .await
        .expect("POST tools/call");
    assert_eq!(res.status(), reqwest::StatusCode::OK);
    let messages = parse_sse_json(&res.text().await.expect("tools/call body"));
    assert_eq!(messages[0]["result"]["resultType"], "complete");
    assert!(messages[0]["result"]["structuredContent"]["notes"].is_array());

    runtime.graceful_shutdown(None);
    runtime.await_server().await.expect("server shutdown");
}

#[tokio::test]
async fn mcp_client_smoke() {
    let port = pick_unused_port();
    let store = Arc::new(NoteStore::seeded());
    let runtime = build_server("127.0.0.1", port, store)
        .start_runtime()
        .await
        .expect("start server runtime");

    let http = reqwest::Client::new();
    wait_for_health(&http, port).await;

    let mcp_url = format!("http://127.0.0.1:{port}/mcp");
    let client = client_runtime::with_transport_options(
        test_client_details(),
        StreamableTransportOptions {
            mcp_url,
            request_options: RequestOptions::default(),
        },
        TestClientHandler,
        None,
    );
    client.clone().start().await.expect("start client");

    // Discovery metadata, capabilities, and server icons.
    let discover = client
        .request_discover(RequestParams::default())
        .await
        .expect("server/discover");
    assert!(discover.capabilities.tools.is_some());
    assert!(discover.capabilities.resources.is_some());
    assert!(discover.capabilities.prompts.is_some());
    assert!(discover.capabilities.completions.is_some());
    assert!(
        discover
            .instructions
            .as_deref()
            .is_some_and(|text| text.contains("create_note"))
    );
    let server_info = discover
        .meta
        .as_ref()
        .and_then(|meta| meta.io_modelcontextprotocol_server_info.as_ref())
        .expect("serverInfo stamped on discover result");
    assert_eq!(server_info.name, "mcp-server-standalone");
    assert_eq!(
        server_info.title.as_deref(),
        Some("Notes MCP Server (Standalone)")
    );
    assert!(server_info.description.is_some());
    assert_eq!(server_info.icons.len(), 1);
    assert!(
        server_info.icons[0]
            .src
            .starts_with("data:image/png;base64,")
    );
    assert_eq!(server_info.icons[0].mime_type.as_deref(), Some("image/png"));
    assert_eq!(server_info.icons[0].sizes, vec!["64x64"]);

    // Tools: rich metadata, icons, annotations, and caching directives.
    let tools = client.request_tool_list(None).await.expect("tools/list");
    assert_eq!(tools.tools.len(), 3);
    assert!(matches!(
        tools.cache_scope,
        ListToolsResultCacheScope::Public
    ));
    assert_eq!(tools.ttl_ms, 60_000);

    let create_tool = tools
        .tools
        .iter()
        .find(|tool| tool.name == "create_note")
        .expect("create_note tool");
    assert_eq!(create_tool.title.as_deref(), Some("Create Note"));
    assert_eq!(create_tool.icons.len(), 1);
    assert_eq!(create_tool.icons[0].mime_type.as_deref(), Some("image/png"));
    let create_wire = serde_json::to_value(create_tool).expect("serialize create_note");
    assert_eq!(create_wire["annotations"]["readOnlyHint"], json!(false));
    assert_eq!(create_wire["annotations"]["destructiveHint"], json!(false));
    assert_eq!(create_wire["annotations"]["openWorldHint"], json!(false));
    assert_eq!(create_wire["_meta"]["notes/kind"], json!("tool"));
    assert!(
        create_wire["inputSchema"]["properties"]["title"]["description"].is_string(),
        "field descriptions must be serialized on the wire"
    );
    assert_eq!(
        create_wire["inputSchema"]["required"],
        json!(["title"]),
        "only `title` is required"
    );
    assert!(
        create_wire["icons"][0]["src"]
            .as_str()
            .expect("icon src")
            .starts_with("data:image/png;base64,")
    );

    let search_tool = tools
        .tools
        .iter()
        .find(|tool| tool.name == "search_notes")
        .expect("search_notes tool");
    assert_eq!(
        search_tool
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.read_only_hint),
        Some(true)
    );
    let update_tool = tools
        .tools
        .iter()
        .find(|tool| tool.name == "update_note")
        .expect("update_note tool");
    assert_eq!(
        update_tool
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.idempotent_hint),
        Some(true)
    );

    // create_note: trimmed title, structured content, text fallback, resource link.
    let created = call_tool(
        &client,
        "create_note",
        json!({
            "title": "  Write notes smoke test  ",
            "content": "Cover tools and resources",
            "tag": "mcp"
        }),
    )
    .await;
    assert_ne!(created.is_error, Some(true));
    let structured = created
        .structured_content
        .as_ref()
        .expect("structuredContent");
    assert_eq!(structured["id"], json!("note-4"));
    assert_eq!(structured["title"], json!("Write notes smoke test"));
    assert_eq!(structured["tag"], json!("mcp"));
    assert_eq!(structured["pinned"], json!(false));
    assert!(created.content.iter().any(|block| {
        matches!(
            block,
            ContentBlock::TextContent(text) if text.text.contains("Write notes smoke test")
        )
    }));
    let link = created
        .content
        .iter()
        .find_map(|block| match block {
            ContentBlock::ResourceLink(link) => Some(link),
            _ => None,
        })
        .expect("create_note returns a ResourceLink");
    assert_eq!(link.uri, "notes://notes/note-4");
    assert_eq!(link.name, "note-4");
    assert_eq!(link.title.as_deref(), Some("Write notes smoke test"));
    assert_eq!(link.icons.len(), 1);
    let created_wire = serde_json::to_value(&created).expect("serialize CallToolResult");
    assert_eq!(created_wire["structuredContent"]["id"], json!("note-4"));
    assert_eq!(created_wire["content"][1]["type"], json!("resource_link"));
    assert_eq!(
        created_wire["content"][1]["icons"][0]["mimeType"],
        json!("image/png")
    );
    assert_eq!(created_wire["resultType"], json!("complete"));

    // Domain errors.
    let blank = call_tool(&client, "create_note", json!({ "title": "   " })).await;
    assert_eq!(blank.is_error, Some(true));
    assert!(blank.content.iter().any(|block| {
        matches!(
            block,
            ContentBlock::TextContent(text) if text.text.contains("must not be blank")
        )
    }));

    // update_note: success and missing-note error.
    let updated = call_tool(
        &client,
        "update_note",
        json!({ "id": "note-4", "pinned": true }),
    )
    .await;
    assert_ne!(updated.is_error, Some(true));
    assert_eq!(
        updated.structured_content.as_ref().expect("structured")["pinned"],
        json!(true)
    );

    let missing_update = call_tool(
        &client,
        "update_note",
        json!({ "id": "note-999", "pinned": true }),
    )
    .await;
    assert_eq!(missing_update.is_error, Some(true));
    assert!(missing_update.content.iter().any(|block| {
        matches!(
            block,
            ContentBlock::TextContent(text) if text.text.contains("not found")
        )
    }));

    // search_notes: text + structured content, keyword and tag filters.
    let found = call_tool(&client, "search_notes", json!({ "query": "smoke" })).await;
    assert_ne!(found.is_error, Some(true));
    let found_notes = found.structured_content.as_ref().expect("structured")["notes"]
        .as_array()
        .expect("notes array");
    assert_eq!(found_notes.len(), 1);
    assert_eq!(found_notes[0]["id"], json!("note-4"));
    assert!(found.content.iter().any(|block| {
        matches!(
            block,
            ContentBlock::TextContent(text) if text.text.contains("Write notes smoke test")
        )
    }));

    let tagged = call_tool(&client, "search_notes", json!({ "tag": "ACTIX" })).await;
    let tagged_notes = tagged.structured_content.as_ref().expect("structured")["notes"]
        .as_array()
        .expect("notes array");
    assert_eq!(tagged_notes.len(), 1);
    assert_eq!(tagged_notes[0]["id"], json!("note-2"));

    // Resources: list metadata, icons, annotations, and caching directives.
    let resources = client
        .request_resource_list(None)
        .await
        .expect("resources/list");
    assert_eq!(resources.resources.len(), 3);
    assert!(matches!(
        resources.cache_scope,
        ListResourcesResultCacheScope::Public
    ));
    assert_eq!(resources.ttl_ms, 60_000);

    let guide = resources
        .resources
        .iter()
        .find(|resource| resource.uri == "notes://guide")
        .expect("guide resource");
    assert_eq!(guide.title.as_deref(), Some("Notes Guide"));
    assert_eq!(guide.mime_type.as_deref(), Some("text/markdown"));
    assert_eq!(guide.icons.len(), 1);
    assert_eq!(
        guide.annotations.as_ref().map(|a| a.audience.clone()),
        Some(vec![Role::User, Role::Assistant])
    );
    assert!(guide.meta.is_some());

    let badge = resources
        .resources
        .iter()
        .find(|resource| resource.uri == "notes://assets/notes-badge.png")
        .expect("badge resource");
    assert_eq!(badge.mime_type.as_deref(), Some("image/png"));
    assert_eq!(badge.size, Some(BADGE_PNG.len() as i64));
    assert!(badge.meta.is_some());

    let resources_wire = serde_json::to_value(&resources).expect("serialize resources/list");
    assert!(
        resources_wire["resources"][0]["icons"][0]["src"]
            .as_str()
            .expect("icon src")
            .starts_with("data:image/png;base64,")
    );
    assert_eq!(resources_wire["cacheScope"], json!("public"));
    assert!(resources_wire["ttlMs"].as_u64().is_some_and(|ttl| ttl > 0));

    let templates = client
        .request_resource_template_list(None)
        .await
        .expect("resources/templates/list");
    assert_eq!(templates.resource_templates.len(), 1);
    let template = &templates.resource_templates[0];
    assert_eq!(template.uri_template, "notes://notes/{id}");
    assert_eq!(template.title.as_deref(), Some("Note Detail"));
    assert_eq!(template.icons.len(), 1);
    assert!(template.meta.is_some());

    // Resource reads: Markdown guide, JSON snapshot, PNG blob, note template.
    let guide_read = read_resource(&client, "notes://guide").await;
    assert!(matches!(
        guide_read.cache_scope,
        ReadResourceResultCacheScope::Public
    ));
    assert_eq!(guide_read.ttl_ms, 300_000);
    let guide_text = text_resource(&guide_read);
    assert_eq!(guide_text.mime_type.as_deref(), Some("text/markdown"));
    assert!(guide_text.text.contains("create_note"));

    let snapshot = read_resource(&client, "notes://notes").await;
    assert!(matches!(
        snapshot.cache_scope,
        ReadResourceResultCacheScope::Private
    ));
    assert_eq!(snapshot.ttl_ms, 5_000);
    let snapshot_json: Value =
        serde_json::from_str(&text_resource(&snapshot).text).expect("snapshot is JSON");
    assert_eq!(
        snapshot_json["notes"]
            .as_array()
            .expect("notes array")
            .len(),
        4
    );

    let badge_read = read_resource(&client, "notes://assets/notes-badge.png").await;
    assert!(matches!(
        badge_read.cache_scope,
        ReadResourceResultCacheScope::Public
    ));
    assert_eq!(badge_read.ttl_ms, 86_400_000);
    let blob = blob_resource(&badge_read);
    assert_eq!(blob.mime_type.as_deref(), Some("image/png"));
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&blob.blob)
        .expect("valid base64 blob");
    assert_eq!(decoded, BADGE_PNG);

    let note_read = read_resource(&client, "notes://notes/note-4").await;
    assert!(matches!(
        note_read.cache_scope,
        ReadResourceResultCacheScope::Private
    ));
    assert_eq!(note_read.ttl_ms, 5_000);
    let note_json: Value =
        serde_json::from_str(&text_resource(&note_read).text).expect("note is JSON");
    assert_eq!(note_json["id"], json!("note-4"));
    assert_eq!(note_json["pinned"], json!(true));
    assert_eq!(note_json["title"], json!("Write notes smoke test"));

    let missing_read = client
        .request_resource_read(ReadResourceRequestParams {
            uri: "notes://notes/note-999".to_string(),
            meta: RequestMetaObject::default(),
            input_responses: None,
            request_state: None,
        })
        .await;
    assert!(missing_read.is_err());

    // Prompts: list metadata, optional argument, and rendered messages.
    let prompts = client
        .request_prompt_list(None)
        .await
        .expect("prompts/list");
    assert_eq!(prompts.prompts.len(), 1);
    assert!(matches!(
        prompts.cache_scope,
        ListPromptsResultCacheScope::Public
    ));
    assert_eq!(prompts.ttl_ms, 60_000);
    let prompt = &prompts.prompts[0];
    assert_eq!(prompt.name, "summarize_notes");
    assert_eq!(prompt.title.as_deref(), Some("Summarize Notes"));
    assert_eq!(prompt.icons.len(), 1);
    assert!(prompt.meta.is_some());
    assert_eq!(prompt.arguments.len(), 1);
    assert_eq!(prompt.arguments[0].name, "tag");
    assert!(prompt.arguments[0].title.is_some());
    assert!(prompt.arguments[0].description.is_some());
    assert_ne!(
        prompt.arguments[0].required,
        Some(true),
        "the tag argument is optional"
    );

    let rendered = get_prompt(&client, "summarize_notes", &[("tag", "mcp")]).await;
    assert!(rendered.messages.iter().any(|message| {
        matches!(
            &message.content,
            ContentBlock::TextContent(text)
                if text.text.contains("tagged mcp")
                    && text.text.contains("note-1")
                    && text.text.contains("note-4")
        )
    }));
    assert!(rendered.messages.iter().any(|message| {
        matches!(
            &message.content,
            ContentBlock::ResourceLink(link)
                if link.uri == "notes://notes" && !link.icons.is_empty()
        )
    }));

    // Completions for the prompt argument and the resource template ID.
    let prompt_completion = complete(&client, prompt_ref("summarize_notes"), "tag", "m").await;
    assert_eq!(prompt_completion.completion.values, vec!["mcp".to_string()]);
    assert_eq!(prompt_completion.completion.total, Some(1));
    assert_eq!(prompt_completion.completion.has_more, Some(false));

    let template_completion =
        complete(&client, template_ref("notes://notes/{id}"), "id", "note-").await;
    assert_eq!(
        template_completion.completion.values,
        vec![
            "note-1".to_string(),
            "note-2".to_string(),
            "note-3".to_string(),
            "note-4".to_string()
        ]
    );
    assert_eq!(template_completion.completion.total, Some(4));
    assert_eq!(template_completion.completion.has_more, Some(false));

    let unknown_completion = client
        .request_completion(CompleteRequestParams {
            argument: CompleteRequestArgument {
                name: "unknown".to_string(),
                value: String::new(),
            },
            context: None,
            meta: RequestMetaObject::default(),
            ref_: prompt_ref("summarize_notes"),
        })
        .await;
    assert!(unknown_completion.is_err());

    client.shut_down().await.expect("client shutdown");
    runtime.graceful_shutdown(None);
    runtime.await_server().await.expect("server shutdown");
}
