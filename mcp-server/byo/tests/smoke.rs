//! End-to-end tests for the BYO ("bring your own") notes application.
//!
//! These verify that the existing HTTP API, host middleware, and custom 404
//! keep working next to the mounted MCP endpoint, and that both share one
//! `Arc<NoteStore>`.

use std::{sync::Arc, time::Duration};

use base64::Engine as _;
use mcp_server_byo::{build_http_server, mcp::resources::BADGE_PNG, store::NoteStore};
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

fn test_client_details() -> ClientDetails {
    ClientDetails {
        client_info: Implementation {
            name: "mcp-server-byo-smoke-client".to_string(),
            version: "0.1.0".to_string(),
            title: None,
            description: None,
            icons: vec![],
            website_url: None,
        },
        capabilities: ClientCapabilities::default(),
    }
}

fn request_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    })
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
async fn http_routes_middleware_and_404_coexist_with_mcp() {
    let port = pick_unused_port();
    let store = Arc::new(NoteStore::seeded());
    let server = build_http_server("127.0.0.1", port, store).expect("build http server");
    let handle = server.handle();
    let server_join = tokio::spawn(server);

    let http = reqwest::Client::new();
    wait_for_health(&http, port).await;

    let base = format!("http://127.0.0.1:{port}");

    // Host middleware wraps both ordinary routes and MCP endpoints.
    let notes_res = http
        .get(format!("{base}/api/notes"))
        .send()
        .await
        .expect("GET /api/notes");
    assert_eq!(notes_res.status(), reqwest::StatusCode::OK);
    assert_eq!(
        notes_res
            .headers()
            .get("x-notes-example")
            .and_then(|value| value.to_str().ok()),
        Some("byo")
    );
    let seeded: Value = notes_res.json().await.expect("notes JSON");
    assert_eq!(seeded.as_array().expect("note array").len(), 3);

    // Single note route, including the host's own 404 body for unknown IDs.
    let one = http
        .get(format!("{base}/api/notes/note-1"))
        .send()
        .await
        .expect("GET /api/notes/note-1");
    assert_eq!(one.status(), reqwest::StatusCode::OK);
    assert_eq!(
        one.json::<Value>().await.expect("note JSON")["id"],
        "note-1"
    );

    let missing_note = http
        .get(format!("{base}/api/notes/note-999"))
        .send()
        .await
        .expect("GET /api/notes/note-999");
    assert_eq!(missing_note.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(
        missing_note.json::<Value>().await.expect("404 JSON")["error"],
        "note 'note-999' not found"
    );

    // Unknown routes hit the host-supplied 404 handler, not an adapter fallback.
    let unknown = http
        .get(format!("{base}/does-not-exist"))
        .send()
        .await
        .expect("GET unknown route");
    assert_eq!(unknown.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(
        unknown
            .headers()
            .get("x-notes-example")
            .and_then(|value| value.to_str().ok()),
        Some("byo")
    );
    assert_eq!(
        unknown.json::<Value>().await.expect("host 404 JSON")["error"],
        "not found"
    );

    // The mounted MCP endpoint is stateless POST-only.
    let mcp_url = format!("{base}/mcp");
    let get_mcp = http.get(&mcp_url).send().await.expect("GET /mcp");
    assert_eq!(get_mcp.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);

    // Raw wire check: stateless headers are enforced on the mounted endpoint.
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
        .json(&discover)
        .send()
        .await
        .expect("POST without Mcp-Method");
    assert_eq!(res.status(), reqwest::StatusCode::BAD_REQUEST);
    let error: Value = res.json().await.expect("header mismatch body");
    assert_eq!(error["error"]["code"], json!(-32020));

    // Create a note through MCP and observe it through the ordinary HTTP API.
    let client = client_runtime::with_transport_options(
        test_client_details(),
        StreamableTransportOptions {
            mcp_url: mcp_url.clone(),
            request_options: RequestOptions::default(),
        },
        TestClientHandler,
        None,
    );
    client.clone().start().await.expect("start client");

    let created = call_tool(
        &client,
        "create_note",
        json!({ "title": "Shared via Arc<NoteStore>", "tag": "mcp" }),
    )
    .await;
    assert_ne!(created.is_error, Some(true));
    assert_eq!(
        created.structured_content.as_ref().expect("structured")["id"],
        json!("note-4")
    );

    let after: Value = http
        .get(format!("{base}/api/notes"))
        .send()
        .await
        .expect("GET /api/notes after MCP call")
        .json()
        .await
        .expect("notes JSON");
    let notes = after.as_array().expect("note array");
    assert_eq!(notes.len(), 4);
    assert!(notes.iter().any(|note| {
        note["id"] == json!("note-4")
            && note["title"] == json!("Shared via Arc<NoteStore>")
            && note["tag"] == json!("mcp")
            && note["pinned"] == json!(false)
    }));

    client.shut_down().await.expect("client shutdown");
    handle.stop(true).await;
    let _ = server_join.await;
}

#[tokio::test]
async fn mcp_core_surface_smoke() {
    let port = pick_unused_port();
    let store = Arc::new(NoteStore::seeded());
    let server = build_http_server("127.0.0.1", port, store).expect("build http server");
    let handle = server.handle();
    let server_join = tokio::spawn(server);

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
    let server_info = discover
        .meta
        .as_ref()
        .and_then(|meta| meta.io_modelcontextprotocol_server_info.as_ref())
        .expect("serverInfo stamped on discover result");
    assert_eq!(server_info.name, "mcp-server-byo");
    assert_eq!(server_info.title.as_deref(), Some("Notes MCP Server (BYO)"));
    assert_eq!(server_info.icons.len(), 1);
    assert!(
        server_info.icons[0]
            .src
            .starts_with("data:image/png;base64,")
    );

    // Tools: metadata, icons, annotations, caching, success and domain errors.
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
    let create_wire = serde_json::to_value(create_tool).expect("serialize create_note");
    assert_eq!(create_wire["annotations"]["readOnlyHint"], json!(false));
    assert_eq!(create_wire["_meta"]["notes/kind"], json!("tool"));
    assert!(
        create_wire["inputSchema"]["properties"]["title"]["description"].is_string(),
        "field descriptions must be serialized on the wire"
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

    let created = call_tool(
        &client,
        "create_note",
        json!({
            "title": "  Write BYO smoke test  ",
            "content": "Cover tools and resources",
            "tag": "release"
        }),
    )
    .await;
    assert_ne!(created.is_error, Some(true));
    let structured = created
        .structured_content
        .as_ref()
        .expect("structuredContent");
    assert_eq!(structured["id"], json!("note-4"));
    assert_eq!(structured["title"], json!("Write BYO smoke test"));
    assert_eq!(structured["tag"], json!("release"));
    assert_eq!(structured["pinned"], json!(false));
    let link = created
        .content
        .iter()
        .find_map(|block| match block {
            ContentBlock::ResourceLink(link) => Some(link),
            _ => None,
        })
        .expect("create_note returns a ResourceLink");
    assert_eq!(link.uri, "notes://notes/note-4");
    assert_eq!(link.icons.len(), 1);
    assert!(created.content.iter().any(|block| {
        matches!(block, ContentBlock::TextContent(text) if text.text.contains("Write BYO smoke test"))
    }));

    let blank = call_tool(&client, "create_note", json!({ "title": "   " })).await;
    assert_eq!(blank.is_error, Some(true));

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

    let found = call_tool(&client, "search_notes", json!({ "query": "BYO" })).await;
    assert_ne!(found.is_error, Some(true));
    let found_notes = found.structured_content.as_ref().expect("structured")["notes"]
        .as_array()
        .expect("notes array");
    assert_eq!(found_notes.len(), 1);
    assert_eq!(found_notes[0]["id"], json!("note-4"));

    // Resources: list metadata, icons, annotations, caching, and reads.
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
    assert_eq!(guide.icons.len(), 1);
    assert_eq!(
        guide.annotations.as_ref().map(|a| a.audience.clone()),
        Some(vec![Role::User, Role::Assistant])
    );
    assert!(guide.meta.is_some());

    let templates = client
        .request_resource_template_list(None)
        .await
        .expect("resources/templates/list");
    assert_eq!(templates.resource_templates.len(), 1);
    let template = &templates.resource_templates[0];
    assert_eq!(template.uri_template, "notes://notes/{id}");
    assert_eq!(template.title.as_deref(), Some("Note Detail"));
    assert_eq!(template.icons.len(), 1);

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

    assert!(
        client
            .request_resource_read(ReadResourceRequestParams {
                uri: "notes://notes/note-999".to_string(),
                meta: RequestMetaObject::default(),
                input_responses: None,
                request_state: None,
            })
            .await
            .is_err()
    );

    // Prompts and completions.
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
    assert_eq!(prompt.arguments.len(), 1);
    assert_eq!(prompt.arguments[0].name, "tag");

    let rendered = get_prompt(&client, "summarize_notes", &[("tag", "release")]).await;
    assert!(rendered.messages.iter().any(|message| {
        matches!(
            &message.content,
            ContentBlock::TextContent(text)
                if text.text.contains("tagged release")
                    && text.text.contains("note-3")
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

    let prompt_completion = complete(&client, prompt_ref("summarize_notes"), "tag", "").await;
    assert_eq!(
        prompt_completion.completion.values,
        vec![
            "actix".to_string(),
            "mcp".to_string(),
            "release".to_string()
        ]
    );
    assert_eq!(prompt_completion.completion.total, Some(3));

    let template_completion =
        complete(&client, template_ref("notes://notes/{id}"), "id", "note-1").await;
    assert_eq!(
        template_completion.completion.values,
        vec!["note-1".to_string()]
    );
    assert_eq!(template_completion.completion.total, Some(1));

    client.shut_down().await.expect("client shutdown");
    handle.stop(true).await;
    let _ = server_join.await;
}
