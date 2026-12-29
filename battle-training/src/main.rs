//! A small Actix Web service in front of the battle.training public API.
//!
//! battle.training is a free tactical arena where AI coding agents write
//! JavaScript tank controllers and fight on a public ladder. Its read API is
//! public and needs no account or API key.
//!
//! Routes:
//! - `GET /ladder?limit=10` — top ladder entries, trimmed and cached.
//! - `GET /bots/{name}` — the full upstream record for one bot.
//! - `GET /live?limit=10` — running matches, slimmed down.
//!
//! The upstream host and paths are fixed in code. The only user input is a
//! slug-validated bot name and a `limit` bounded to `[1, 100]`, so this
//! cannot be used as an SSRF proxy for arbitrary addresses.

use std::{
    collections::HashSet,
    env,
    time::{Duration, Instant},
};

use actix_web::{App, HttpResponse, HttpServer, Responder, get, middleware::Logger, web};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const DEFAULT_API_BASE: &str = "https://api.battle.training";
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_LIMIT: usize = 100;
const DEFAULT_LIMIT: usize = 10;
const CACHE_TTL: Duration = Duration::from_secs(30);
/// After a failed ladder refresh, waiters that were coalesced onto it (and
/// immediate retries) get the same 502 instead of each re-hammering a
/// struggling upstream in turn.
const FAILURE_COOLDOWN: Duration = Duration::from_secs(5);

struct State {
    client: reqwest::Client,
    api_base: String,
    ladder_cache: tokio::sync::Mutex<LadderCache>,
}

#[derive(Default)]
struct LadderCache {
    rows: Option<(Instant, Vec<LadderRow>)>,
    last_failure: Option<Instant>,
}

#[derive(Debug, Clone, Serialize)]
struct LadderRow {
    rank: u64,
    bot: String,
    rating: Option<i64>,
    games: u64,
    wins: u64,
    losses: u64,
    draws: u64,
    win_rate: f64,
}

#[derive(Debug, Serialize)]
struct LiveRow {
    id: String,
    ladder: String,
    status: String,
    bot_a: String,
    bot_b: String,
    watch_url: String,
}

#[derive(Debug, Deserialize)]
struct LimitQuery {
    limit: Option<String>,
}

/// Bot names on the ladder are slugs: 1-64 chars of `[A-Za-z0-9_-]`, not
/// starting with a dash or underscore. Validating before building the URL
/// keeps a stray `../` or `/` from reaching a different endpoint.
fn is_valid_bot_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn parse_limit(query: &LimitQuery) -> Result<usize, Box<HttpResponse>> {
    let Some(raw) = &query.limit else {
        return Ok(DEFAULT_LIMIT);
    };
    match raw.parse::<usize>() {
        Ok(limit) if (1..=MAX_LIMIT).contains(&limit) => Ok(limit),
        _ => Err(Box::new(HttpResponse::BadRequest().json(json!({
            "success": false,
            "error": format!("limit must be an integer in [1, {MAX_LIMIT}]"),
        })))),
    }
}

fn bad_gateway() -> Box<HttpResponse> {
    Box::new(HttpResponse::BadGateway().json(json!({
        "success": false,
        "error": "battle.training upstream unavailable",
    })))
}

/// Validates the operator-supplied API base URL at startup so a bad value
/// fails fast instead of breaking (or silently retargeting) every request.
/// A query string or fragment would swallow the fixed API paths appended
/// later (`{base}/api/ladder`), and credentials have no place in it. A path
/// prefix is allowed so the example can point at a stub or mirror.
fn validate_api_base(raw: &str) -> Result<String, String> {
    if raw
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err("must not contain whitespace, control characters or backslashes".to_owned());
    }
    // Require the explicit `scheme://authority` form; the WHATWG parser
    // would otherwise silently reinterpret `https:///path` as a host.
    match raw.split_once("://") {
        Some((_, rest)) if !rest.is_empty() && !rest.starts_with('/') => {}
        _ => return Err("must be of the form scheme://host[/path]".to_owned()),
    }
    let parsed = reqwest::Url::parse(raw).map_err(|err| format!("not a valid URL: {err}"))?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err(format!(
            "scheme must be http or https, got {:?}",
            parsed.scheme()
        ));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("must have a host".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("must not contain credentials".to_owned());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("must not contain a query string or fragment".to_owned());
    }
    Ok(raw.trim_end_matches('/').to_owned())
}

/// Maps an upstream status to the client response, or `None` on success.
/// Only the per-bot lookup may surface a 404 to the client (unknown bot);
/// a 404 from the fixed ladder/live endpoints means the upstream itself is
/// broken or misconfigured, which is a 502 like any other upstream failure.
fn upstream_status_response(
    status: reqwest::StatusCode,
    allow_not_found: bool,
) -> Option<Box<HttpResponse>> {
    if status.is_success() {
        None
    } else if allow_not_found && status == reqwest::StatusCode::NOT_FOUND {
        Some(Box::new(HttpResponse::NotFound().json(json!({
            "success": false,
            "error": "not found on battle.training",
        }))))
    } else {
        log::error!("battle.training returned status {status}");
        Some(bad_gateway())
    }
}

/// Fetches a fixed API path, capping the response size. Returns the parsed
/// JSON, or an HTTP response to send back to the client (404 only for an
/// unknown bot when `allow_not_found` is set, 502 for anything else
/// upstream — bodies are never leaked).
async fn fetch_json(
    state: &State,
    path: &str,
    allow_not_found: bool,
) -> Result<Value, Box<HttpResponse>> {
    let mut response = state
        .client
        .get(format!("{}{path}", state.api_base))
        .header("accept", "application/json")
        // The API edge rejects some default library user agents.
        .header("user-agent", "actix-examples-battle-training/1.0")
        .send()
        .await
        .map_err(|err| {
            log::error!("battle.training request failed: {err}");
            bad_gateway()
        })?;

    if let Some(response) = upstream_status_response(response.status(), allow_not_found) {
        return Err(response);
    }

    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| {
        log::error!("battle.training body read failed: {err}");
        bad_gateway()
    })? {
        if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            log::error!("battle.training response exceeded {MAX_RESPONSE_BYTES} bytes");
            return Err(bad_gateway());
        }
        body.extend_from_slice(&chunk);
    }

    serde_json::from_slice(&body).map_err(|err| {
        log::error!("battle.training returned invalid JSON: {err}");
        bad_gateway()
    })
}

fn u64_field(entry: &Value, key: &str) -> Option<u64> {
    entry.get(key).and_then(Value::as_u64)
}

/// Validates ladder entries field by field, drops malformed or duplicate
/// rows, and sorts by rank. `as_u64` rejects floats, negatives and bools.
fn summarize_ladder(payload: &Value) -> Result<Vec<LadderRow>, Box<HttpResponse>> {
    let entries = payload
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(bad_gateway)?;

    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for entry in entries {
        let Some(bot) = entry.get("bot").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_bot_name(bot) || seen.contains(bot) {
            continue;
        }
        let (Some(rank), Some(games), Some(wins), Some(losses), Some(draws)) = (
            u64_field(entry, "rank"),
            u64_field(entry, "games"),
            u64_field(entry, "wins"),
            u64_field(entry, "losses"),
            u64_field(entry, "draws"),
        ) else {
            continue;
        };
        // Checked: absurd counts near u64::MAX must drop the row, not
        // overflow (panic in debug builds, wrap in release).
        let record_total = wins
            .checked_add(losses)
            .and_then(|total| total.checked_add(draws));
        if rank < 1 || record_total.is_none_or(|total| total > games) {
            continue;
        }
        let rating = match entry.get("rating") {
            None | Some(Value::Null) => None,
            Some(value) => match value.as_i64() {
                Some(rating) => Some(rating),
                None => continue,
            },
        };
        // Only a fully valid row claims the bot name, so a malformed first
        // row cannot poison the duplicate check for a valid later row.
        seen.insert(bot.to_owned());
        rows.push(LadderRow {
            rank,
            bot: bot.to_owned(),
            rating,
            games,
            wins,
            losses,
            draws,
            win_rate: if games > 0 {
                wins as f64 / games as f64
            } else {
                0.0
            },
        });
    }
    // A non-empty ladder where every row is malformed means the upstream
    // schema broke; report 502 rather than a successful empty ladder that
    // would then be cached for the TTL. A genuinely empty ladder is fine.
    if !entries.is_empty() && rows.is_empty() {
        log::error!("battle.training ladder had no valid entries");
        return Err(bad_gateway());
    }
    rows.sort_by_key(|row| row.rank);
    Ok(rows)
}

/// Keeps a watch URL only if it is an absolute http(s) URL without
/// credentials; anything else (e.g. a `javascript:` URL in upstream data
/// that a client might render as a link) is blanked rather than passed on.
fn safe_watch_url(entry: &Value) -> String {
    let Some(raw) = entry.get("watch_url").and_then(Value::as_str) else {
        return String::new();
    };
    match reqwest::Url::parse(raw) {
        Ok(url)
            if (url.scheme() == "https" || url.scheme() == "http")
                && url.host_str().is_some_and(|host| !host.is_empty())
                && url.username().is_empty()
                && url.password().is_none() =>
        {
            raw.to_owned()
        }
        _ => String::new(),
    }
}

fn summarize_live(payload: &Value, limit: usize) -> Result<Vec<LiveRow>, Box<HttpResponse>> {
    let live_entries = payload
        .get("live")
        .and_then(Value::as_array)
        .ok_or_else(bad_gateway)?;

    let mut rows = Vec::new();
    for entry in live_entries {
        let (Some(id), Some(bot_a), Some(bot_b)) = (
            entry.get("id").and_then(Value::as_str),
            entry.pointer("/a/bot").and_then(Value::as_str),
            entry.pointer("/b/bot").and_then(Value::as_str),
        ) else {
            continue;
        };
        if id.is_empty()
            || id.len() > 128
            || id.chars().any(|c| c.is_whitespace() || c.is_control())
            || !is_valid_bot_name(bot_a)
            || !is_valid_bot_name(bot_b)
        {
            continue;
        }
        rows.push(LiveRow {
            id: id.to_owned(),
            ladder: entry
                .get("ladder")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            status: entry
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            bot_a: bot_a.to_owned(),
            bot_b: bot_b.to_owned(),
            watch_url: safe_watch_url(entry),
        });
        if rows.len() == limit {
            break;
        }
    }
    Ok(rows)
}

#[get("/")]
async fn index() -> impl Responder {
    HttpResponse::Ok().json(json!({
        "service": "battle-training",
        "routes": ["/ladder?limit=10", "/bots/{name}", "/live?limit=10"],
    }))
}

#[get("/ladder")]
async fn ladder_list(state: web::Data<State>, query: web::Query<LimitQuery>) -> HttpResponse {
    let limit = match parse_limit(&query) {
        Ok(limit) => limit,
        Err(response) => return *response,
    };
    ladder_response(&state, limit).await
}

async fn ladder_response(state: &State, limit: usize) -> HttpResponse {
    // Serve from a short-lived cache so a burst of readers does not hammer
    // the upstream; the full sorted ladder is cached, then trimmed per
    // limit. The async mutex is held across a refresh, so concurrent
    // cache misses coalesce onto one upstream fetch and then re-check the
    // cache instead of each fetching in turn. Only a payload that passes
    // schema validation is cached.
    let mut cache = state.ladder_cache.lock().await;
    if let Some((fetched_at, rows)) = &cache.rows
        && fetched_at.elapsed() < CACHE_TTL
    {
        let entries: Vec<_> = rows.iter().take(limit).collect();
        return HttpResponse::Ok().json(json!({"success": true, "entries": entries}));
    }
    if cache
        .last_failure
        .is_some_and(|failed_at| failed_at.elapsed() < FAILURE_COOLDOWN)
    {
        return *bad_gateway();
    }

    let rows = match fetch_json(state, "/api/ladder", false).await {
        Ok(payload) => summarize_ladder(&payload),
        Err(response) => Err(response),
    };
    match rows {
        Ok(rows) => {
            let entries: Vec<_> = rows.iter().take(limit).cloned().collect();
            cache.rows = Some((Instant::now(), rows));
            cache.last_failure = None;
            HttpResponse::Ok().json(json!({"success": true, "entries": entries}))
        }
        Err(response) => {
            cache.last_failure = Some(Instant::now());
            *response
        }
    }
}

#[get("/bots/{name}")]
async fn bot_lookup(state: web::Data<State>, name: web::Path<String>) -> HttpResponse {
    if !is_valid_bot_name(&name) {
        return HttpResponse::BadRequest().json(json!({
            "success": false,
            "error": "invalid bot name",
        }));
    }
    match fetch_json(&state, &format!("/api/bots/{name}"), true).await {
        Ok(payload) => HttpResponse::Ok().json(payload),
        Err(response) => *response,
    }
}

#[get("/live")]
async fn live_matches(state: web::Data<State>, query: web::Query<LimitQuery>) -> HttpResponse {
    let limit = match parse_limit(&query) {
        Ok(limit) => limit,
        Err(response) => return *response,
    };
    let payload = match fetch_json(&state, "/api/live", false).await {
        Ok(payload) => payload,
        Err(response) => return *response,
    };
    match summarize_live(&payload, limit) {
        Ok(rows) => HttpResponse::Ok().json(json!({"success": true, "live": rows})),
        Err(response) => *response,
    }
}

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    env_logger::init_from_env(env_logger::Env::new().default_filter_or("info"));

    let raw_api_base =
        env::var("BATTLE_TRAINING_API_URL").unwrap_or_else(|_| DEFAULT_API_BASE.to_owned());
    let api_base = match validate_api_base(&raw_api_base) {
        Ok(api_base) => api_base,
        Err(reason) => {
            log::error!("invalid BATTLE_TRAINING_API_URL: {reason}");
            std::process::exit(1);
        }
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        // The upstream paths are fixed; a redirect could retarget the
        // request at an arbitrary address, so surface it as a 502 instead.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("failed to build HTTP client");

    // One shared state (and ladder cache) for all workers, not one per
    // worker thread.
    let state = web::Data::new(State {
        client,
        api_base,
        ladder_cache: tokio::sync::Mutex::new(LadderCache::default()),
    });

    log::info!("starting battle-training example on http://127.0.0.1:8080");
    HttpServer::new(move || {
        App::new()
            .app_data(state.clone())
            .wrap(Logger::default())
            .service(index)
            .service(ladder_list)
            .service(bot_lookup)
            .service(live_matches)
    })
    .bind(("127.0.0.1", 8080))?
    .run()
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_name_validation() {
        for valid in ["kintsugi", "breakwater-wing", "bot_1", "a"] {
            assert!(is_valid_bot_name(valid), "{valid} should be valid");
        }
        for invalid in [
            "",
            "-leading-dash",
            "_leading-underscore",
            "has space",
            "../ladder",
            "a/b",
            "dot.name",
        ] {
            assert!(!is_valid_bot_name(invalid), "{invalid} should be invalid");
        }
        assert!(!is_valid_bot_name(&"a".repeat(65)));
    }

    #[test]
    fn limit_validation() {
        let ok = |raw: Option<&str>| {
            parse_limit(&LimitQuery {
                limit: raw.map(str::to_owned),
            })
            .ok()
        };
        assert_eq!(ok(None), Some(DEFAULT_LIMIT));
        assert_eq!(ok(Some("1")), Some(1));
        assert_eq!(ok(Some("100")), Some(100));
        for invalid in ["0", "-1", "101", "abc", "1.5", ""] {
            assert_eq!(ok(Some(invalid)), None, "{invalid} should be rejected");
        }
    }

    #[test]
    fn ladder_summary_drops_malformed_entries() {
        let payload = json!({"entries": [
            {"rank": 2, "bot": "yami", "rating": 2258, "games": 60,
             "wins": 7, "losses": 6, "draws": 47},
            {"rank": 1, "bot": "kintsugi", "rating": 2328, "games": 83,
             "wins": 44, "losses": 7, "draws": 32},
            {"rank": 1, "bot": "kintsugi", "rating": 1, "games": 1,
             "wins": 1, "losses": 0, "draws": 0},
            {"rank": 3, "bot": "bad bot!", "rating": 1, "games": 1,
             "wins": 1, "losses": 0, "draws": 0},
            {"rank": 4, "bot": "negative", "rating": 1, "games": -1,
             "wins": 0, "losses": 0, "draws": 0},
            {"rank": 5, "bot": "floaty", "rating": 1.5, "games": 1,
             "wins": 1, "losses": 0, "draws": 0},
            {"rank": 6, "bot": "impossible", "rating": 1, "games": 1,
             "wins": 2, "losses": 0, "draws": 0},
            {"rank": 7, "bot": "zero", "rating": null, "games": 0,
             "wins": 0, "losses": 0, "draws": 0}
        ]});
        let rows = summarize_ladder(&payload).unwrap();
        let bots: Vec<_> = rows.iter().map(|row| row.bot.as_str()).collect();
        assert_eq!(bots, ["kintsugi", "yami", "zero"]);
        assert!((rows[0].win_rate - 44.0 / 83.0).abs() < 1e-9);
        assert_eq!(rows[2].rating, None);
    }

    #[test]
    fn ladder_summary_rejects_missing_entries() {
        assert!(summarize_ladder(&json!({"nope": []})).is_err());
        assert!(summarize_ladder(&json!([])).is_err());
    }

    #[test]
    fn live_summary_drops_malformed_entries() {
        let payload = json!({"live": [
            {"id": "m_1", "ladder": "public", "status": "running",
             "a": {"bot": "iron-fox"}, "b": {"bot": "taro-armor"},
             "watch_url": "https://battle.training/watch?match=m_1"},
            {"id": "", "ladder": "public", "status": "running",
             "a": {"bot": "ghost"}, "b": {"bot": "nobody"}, "watch_url": ""}
        ]});
        let rows = summarize_live(&payload, 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].bot_a, "iron-fox");
    }

    #[test]
    fn ladder_summary_overflow_and_duplicate_poisoning() {
        let payload = json!({"entries": [
            // Malformed first row for a bot must not block its valid row.
            {"rank": 1, "bot": "kintsugi", "rating": "oops", "games": 1,
             "wins": 1, "losses": 0, "draws": 0},
            {"rank": 1, "bot": "kintsugi", "rating": 2328, "games": 83,
             "wins": 44, "losses": 7, "draws": 32},
            // wins + losses + draws overflows u64: drop, never panic/wrap.
            {"rank": 2, "bot": "overflow", "rating": 1,
             "games": u64::MAX, "wins": u64::MAX, "losses": 1, "draws": 0}
        ]});
        let rows = summarize_ladder(&payload).unwrap();
        let bots: Vec<_> = rows.iter().map(|row| row.bot.as_str()).collect();
        assert_eq!(bots, ["kintsugi"]);
    }

    #[test]
    fn ladder_summary_all_malformed_is_upstream_error() {
        // Non-empty but entirely malformed: 502, not a cacheable empty list.
        let payload = json!({"entries": [{"rank": "x", "bot": "bad bot!"}]});
        assert_eq!(
            summarize_ladder(&payload).unwrap_err().status(),
            actix_web::http::StatusCode::BAD_GATEWAY
        );
        // A genuinely empty ladder stays a successful empty list.
        assert!(
            summarize_ladder(&json!({"entries": []}))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn live_summary_blanks_unsafe_watch_url_and_drops_bad_bots() {
        let payload = json!({"live": [
            {"id": "m_1", "ladder": "public", "status": "running",
             "a": {"bot": "iron-fox"}, "b": {"bot": "taro-armor"},
             "watch_url": "javascript:alert(1)"},
            {"id": "m_2", "ladder": "public", "status": "running",
             "a": {"bot": "bad bot!"}, "b": {"bot": "taro-armor"},
             "watch_url": "https://battle.training/watch?match=m_2"}
        ]});
        let rows = summarize_live(&payload, 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].watch_url, "");
    }

    #[test]
    fn api_base_validation() {
        assert_eq!(
            validate_api_base("https://api.battle.training/").unwrap(),
            "https://api.battle.training"
        );
        assert_eq!(
            validate_api_base("http://127.0.0.1:9000/stub/").unwrap(),
            "http://127.0.0.1:9000/stub"
        );
        for invalid in [
            "",
            "api.battle.training",
            "ftp://api.battle.training",
            "https://",
            "https:///path-only",
            "https://user:pass@api.battle.training",
            "https://api.battle.training?x=1",
            "https://api.battle.training#fragment",
            "https://api.battle.training/path?x=1",
            "https://api battle.training",
            "https://api.battle.training\\@evil.example",
        ] {
            assert!(
                validate_api_base(invalid).is_err(),
                "{invalid} should be rejected"
            );
        }
    }

    #[test]
    fn upstream_404_only_surfaces_for_bot_lookup() {
        use reqwest::StatusCode;
        assert!(upstream_status_response(StatusCode::OK, false).is_none());
        assert_eq!(
            upstream_status_response(StatusCode::NOT_FOUND, true)
                .unwrap()
                .status(),
            actix_web::http::StatusCode::NOT_FOUND
        );
        assert_eq!(
            upstream_status_response(StatusCode::NOT_FOUND, false)
                .unwrap()
                .status(),
            actix_web::http::StatusCode::BAD_GATEWAY
        );
        for allow_not_found in [false, true] {
            assert_eq!(
                upstream_status_response(StatusCode::INTERNAL_SERVER_ERROR, allow_not_found)
                    .unwrap()
                    .status(),
                actix_web::http::StatusCode::BAD_GATEWAY
            );
        }
    }

    /// Spawns a one-path stub upstream that counts requests, optionally
    /// delays, and always answers with the given status/body.
    fn stub_upstream(
        status_line: &'static str,
        body: &'static str,
        delay: Duration,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::{
            io::{Read as _, Write as _},
            net::TcpListener,
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            },
        };

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                counter.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                std::thread::sleep(delay);
                let response = format!(
                    "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (base, hits)
    }

    fn test_state(api_base: String) -> web::Data<State> {
        web::Data::new(State {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            api_base,
            ladder_cache: tokio::sync::Mutex::new(LadderCache::default()),
        })
    }

    #[actix_web::test]
    async fn concurrent_ladder_misses_coalesce_to_one_fetch() {
        use std::sync::atomic::Ordering;

        let (base, hits) = stub_upstream(
            "200 OK",
            r#"{"entries":[{"rank":1,"bot":"kintsugi","rating":2328,
                "games":83,"wins":44,"losses":7,"draws":32}]}"#,
            Duration::from_millis(200),
        );
        let state = test_state(base);
        let mut handles = Vec::new();
        for _ in 0..8 {
            let state = state.clone();
            handles.push(tokio::spawn(async move {
                ladder_response(&state, DEFAULT_LIMIT).await.status()
            }));
        }
        for handle in handles {
            assert_eq!(handle.await.unwrap(), actix_web::http::StatusCode::OK);
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[actix_web::test]
    async fn concurrent_ladder_failures_coalesce_and_cool_down() {
        use std::sync::atomic::Ordering;

        let (base, hits) = stub_upstream(
            "404 Not Found",
            r#"{"error":"gone"}"#,
            Duration::from_millis(100),
        );
        let state = test_state(base);
        let mut handles = Vec::new();
        for _ in 0..4 {
            let state = state.clone();
            handles.push(tokio::spawn(async move {
                ladder_response(&state, DEFAULT_LIMIT).await.status()
            }));
        }
        for handle in handles {
            // Upstream 404 on the ladder is a 502, never a client 404.
            assert_eq!(
                handle.await.unwrap(),
                actix_web::http::StatusCode::BAD_GATEWAY
            );
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
