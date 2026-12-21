# MCP Notes Server (BYO / existing Actix app)

This example shows how an existing Actix Web application can mount an MCP endpoint next to its ordinary HTTP routes with [`rust-mcp-actix`](https://github.com/rust-mcp-stack/rust-mcp-sdk)'s `mcp_configure`, instead of handing the server over to an MCP-specific factory. **BYO** ("bring your own") means the MCP layer is added to an application you already run: the host application keeps ownership of the listener, routing, middleware, and 404 handling, and MCP shares the same `Arc<NoteStore>` as `GET /api/notes`.

The server speaks stateless MCP **`2026-07-28`**.

To build a standalone MCP server that owns the listener instead, see the [standalone example](../standalone/README.md).

## Prerequisites

- Rust 1.98 or newer ([`rust-mcp-sdk`](https://github.com/rust-mcp-stack/rust-mcp-sdk) 2.x)
- No external services, database, or credentials are required
- Optional: Node.js 22+ to run MCP Inspector

## Usage

```sh
cd mcp-server/byo
cargo run
```

`HOST` (default `127.0.0.1`) and `PORT` (default `8080`) configure the listener. `RUST_LOG` controls log filtering (default `info`).

| Endpoint | Owner | Description |
| --- | --- | --- |
| `GET /api/notes` | host app | Current notes as JSON from the shared store |
| `GET /api/notes/{id}` | host app | Single note, or the host's 404 JSON |
| `POST /mcp` | MCP | Stateless Streamable HTTP MCP endpoint (`GET` and `DELETE` return `405 Method Not Allowed`) |
| `GET /health` | MCP | JSON health check |
| any other path | host app | Host-owned `404` with `{"error":"not found"}` |

Host middleware (`Logger` and `DefaultHeaders` adding `x-notes-example: byo`) wraps every response, including MCP responses and the host 404.

The store is in-memory and resets on restart. It starts with three seeded notes:

| Note | Title | Tag | Pinned |
| --- | --- | --- | --- |
| `note-1` | MCP 2026-07-28 release notes | `mcp` | yes |
| `note-2` | DNS rebinding test plan | `actix` | no |
| `note-3` | Publish rust-mcp-actix 2.1.0 | `release` | no |

New notes are numbered from `note-4`.

## What is the application and what is MCP?

- `src/web.rs` — the existing application routes (`GET /api/notes`, `GET /api/notes/{id}`) and the custom `not_found` handler.
- `src/store.rs` — the framework-independent `NoteStore` shared by both sides.
- `src/mcp/` — the MCP presentation of the same notes (tools, resources, prompt, completions).
- `src/lib.rs` — `McpLayer` holds the shared MCP state (`McpAppState`, `McpHttpHandler`, `McpMountOptions`); `configure_app` mounts MCP with `mcp_configure` before adding the host routes; `build_http_server` wires middleware and the host-owned 404.

`store.rs` and `mcp/` mirror the [standalone example](../standalone/README.md) so each example stays self-contained.

`mcp_configure` only registers the MCP endpoints — it does not install a catch-all route or a fallback service, so the host application's own 404 handler stays in control. Because the crate depends on [`rust-mcp-actix`](https://github.com/rust-mcp-stack/rust-mcp-sdk) with `default-features = false`, the legacy `/sse` and `/messages` routes are not compiled or mounted.

## Try it out with MCP Inspector

The quickest way to try the server is [MCP Inspector](https://github.com/modelcontextprotocol/inspector) 2.20.0 or newer. Run the example in one terminal and launch the Inspector in another.

### Web UI

```sh
npx -y @modelcontextprotocol/inspector@2.20.0 --web \
  --protocol-era modern \
  --transport http \
  --server-url http://127.0.0.1:8080/mcp
```

Open the URL printed in the terminal (it includes an API token), select `127.0.0.1:8080` in the Servers list, and enable **Connect**. Once connected, the Inspector shows the protocol as `MCP 2026-07-28` and populates the Tools, Prompts, and Resources tabs: try calling `create_note` in Tools, reading `notes://guide` in Resources, or getting `summarize_notes` in Prompts. Because the Inspector calls the same `/mcp` endpoint mounted in the host app, notes created from the Tools tab also appear at `GET /api/notes`.

### CLI

```sh
# List tools
npx -y @modelcontextprotocol/inspector@2.20.0 --cli \
  --protocol-era modern \
  --server-url http://127.0.0.1:8080/mcp \
  --method tools/list

# Call a tool
npx -y @modelcontextprotocol/inspector@2.20.0 --cli \
  --protocol-era modern \
  --server-url http://127.0.0.1:8080/mcp \
  --method tools/call \
  --tool-name create_note \
  --tool-arg title=Inspector \
  --tool-arg tag=mcp

# Read a resource
npx -y @modelcontextprotocol/inspector@2.20.0 --cli \
  --protocol-era modern \
  --server-url http://127.0.0.1:8080/mcp \
  --method resources/read \
  --uri notes://guide

# Get the prompt
npx -y @modelcontextprotocol/inspector@2.20.0 --cli \
  --protocol-era modern \
  --server-url http://127.0.0.1:8080/mcp \
  --method prompts/get \
  --prompt-name summarize_notes \
  --prompt-args tag=mcp
```

Without `--protocol-era modern`, the Inspector defaults to the legacy `initialize` handshake and the server rejects the request with HTTP `400` because stateless MCP `2026-07-28` requires per-request `_meta` (`io.modelcontextprotocol/protocolVersion` and `io.modelcontextprotocol/clientCapabilities`).

## Capabilities

This crate mirrors the core MCP surface of the [standalone](../standalone/README.md) example while focusing on Actix coexistence.

| Capability | What the sample shows |
| --- | --- |
| Discovery and server metadata | `server/discover` with title, description, website URL, instructions, capabilities, and server icons |
| Tools | `create_note`, `update_note`, `search_notes` with typed schemas, field descriptions, titles, icons, annotations, `_meta`, structured content plus text, and domain errors |
| Resources | Markdown guide, JSON snapshot, binary `image/png` blob, and the `notes://notes/{id}` template, with titles, descriptions, icons, annotations, `_meta`, and MIME types |
| Prompts | `summarize_notes` with an optional `tag` argument and a `ResourceLink` message |
| Completions | `completion/complete` for the prompt's `tag` argument and the resource template's `id` |
| Caching | Public `cache_scope` with non-zero `ttl_ms` on lists/guide/badge; private caching on note data |
| Icons and metadata | Icons built with `mcp_icon!` from a bundled PNG, attached to server info, tools, resources, the template, the prompt, and `create_note`'s `ResourceLink` |
| Host coexistence | Shared `Arc<NoteStore>`, host middleware on all routes, host-owned 404, MCP mounted at `/mcp` |

### Tools

| Tool | Arguments | Hints |
| --- | --- | --- |
| `create_note` | `title` (required), `content?`, `tag?` | not read-only, not idempotent |
| `update_note` | `id`, `pinned` (boolean) | idempotent |
| `search_notes` | `query?`, `tag?` | read-only, idempotent |

`create_note` trims titles, rejects blank ones with a tool error (`isError: true`), returns structured JSON plus pretty text, and appends a `ResourceLink` to `notes://notes/{id}`. `update_note` pins or unpins a note and returns a clear tool error for unknown IDs. `search_notes` matches the query case-insensitively against titles and content, and filters by tag case-insensitively.

### Resources

| URI | Type | Cache |
| --- | --- | --- |
| `notes://guide` | `text/markdown` usage guide | public, 300000 ms |
| `notes://notes` | `application/json` notes snapshot | private, 5000 ms |
| `notes://assets/notes-badge.png` | `image/png` blob (base64) | public, 86400000 ms |
| `notes://notes/{id}` | `application/json` single note | private, 5000 ms |

The badge resource serves the same 241-byte PNG embedded under `assets/notes-badge.png`; an unknown note ID returns a `-32602` error.

### Prompt and completions

`summarize_notes` accepts an optional `tag` (for example `mcp`), lists matching notes from the current store, and includes a `ResourceLink` to `notes://notes`. `completion/complete` suggests tags for the prompt argument and note IDs for the `{id}` template variable, returning `values`, `total`, and `hasMore`.

## Icons, metadata, and caching

- `assets/notes-badge.png` is a 64x64 PNG (241 bytes) embedded with `include_bytes!`. `mcp_icon!` wraps the same bytes as a `data:image/png;base64,...` icon, so no external URLs are needed at runtime.
- Tools, resources, the resource template, and the prompt carry icons, titles, descriptions, annotations (`audience`, `priority`, tool hint flags), and `_meta` tags; all of it is asserted in `tests/smoke.rs`, including serialized wire JSON.
- Lists (`tools/list`, `resources/list`, `resources/templates/list`, `prompts/list`) are marked public with a 60-second TTL. The guide and badge are public; the notes snapshot and single-note reads are private with a 5-second TTL.

## Test

From the repository root:

```sh
cargo test -p mcp-server-byo
```

`tests/smoke.rs` boots the real Actix application on an ephemeral port and verifies:

- a note created through MCP is immediately visible from `GET /api/notes`;
- host middleware (`x-notes-example: byo`) still runs on API, MCP, and 404 responses;
- unknown routes hit the host-owned `{"error":"not found"}` handler, and `/api/notes/{id}` returns the host 404 body for unknown IDs;
- the core MCP surface (tools, resources, prompts, completions, icons, metadata, caching) behaves the same as in the standalone example.

No external services or network access are needed.

## DNS rebinding, auth, and TLS

- `McpLayer::new` mirrors `create_actix_server`: it builds `DnsRebindingOptions::default()` and resolves a `DnsRebindProtector` with `resolve_dns_middleware(&mut dns_opts, host, port)`.
- Loopback and domain hosts derive `allowed_hosts = ["<host>:<port>"]`; binding to a wildcard address such as `0.0.0.0` requires setting `allowed_hosts` explicitly (or disabling protection for a local-only demo).
- Authentication providers, OAuth, TLS, and legacy SSE are deliberately out of scope. Because the example uses [`rust-mcp-actix`](https://github.com/rust-mcp-stack/rust-mcp-sdk) with `default-features = false`, no SSE or auth routes are mounted. See the [`rust-mcp-sdk` documentation](https://rust-mcp-stack.github.io/rust-mcp-sdk/) for those features.

[`rust-mcp-actix`](https://github.com/rust-mcp-stack/rust-mcp-sdk) is a community integration maintained in the [rust-mcp-sdk](https://github.com/rust-mcp-stack/rust-mcp-sdk) project and is not an official Actix project.
