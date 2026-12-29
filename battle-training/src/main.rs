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
    sync::Mutex,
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

struct State {
    client: reqwest::Client,
    api_base: String,
    ladder_cache: Mutex<Option<(Instant, Vec<LadderRow>)>>,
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

/// Fetches a fixed API path, capping the response size. Returns the parsed
/// JSON, or an HTTP response to send back to the client (404 for an unknown
/// bot, 502 for anything else upstream — bodies are never leaked).
async fn fetch_json(state: &State, path: &str) -> Result<Value, Box<HttpResponse>> {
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

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(Box::new(HttpResponse::NotFound().json(json!({
            "success": false,
            "error": "not found on battle.training",
        }))));
    }
    if !response.status().is_success() {
        log::error!("battle.training returned status {}", response.status());
        return Err(bad_gateway());
    }

    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| {
        log::error!("battle.training body read failed: {err}");
        bad_gateway()
    })? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_RESPONSE_BYTES {
            log::error!("battle.training response exceeded {MAX_RESPONSE_BYTES} bytes");
            return Err(bad_gateway());
        }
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
        if !is_valid_bot_name(bot) || !seen.insert(bot.to_owned()) {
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
        if rank < 1 || wins + losses + draws > games {
            continue;
        }
        let rating = match entry.get("rating") {
            None | Some(Value::Null) => None,
            Some(value) => match value.as_i64() {
                Some(rating) => Some(rating),
                None => continue,
            },
        };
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
    rows.sort_by_key(|row| row.rank);
    Ok(rows)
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
        if id.is_empty() || bot_a.is_empty() || bot_b.is_empty() {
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
            watch_url: entry
                .get("watch_url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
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

    // Serve from a short-lived cache so a burst of readers does not hammer
    // the upstream; the full sorted ladder is cached, then trimmed per limit.
    {
        let cache = state.ladder_cache.lock().unwrap();
        if let Some((fetched_at, rows)) = &*cache
            && fetched_at.elapsed() < CACHE_TTL
        {
            let entries: Vec<_> = rows.iter().take(limit).collect();
            return HttpResponse::Ok().json(json!({"success": true, "entries": entries}));
        }
    }

    let payload = match fetch_json(&state, "/api/ladder").await {
        Ok(payload) => payload,
        Err(response) => return *response,
    };
    let rows = match summarize_ladder(&payload) {
        Ok(rows) => rows,
        Err(response) => return *response,
    };

    let entries: Vec<_> = rows.iter().take(limit).cloned().collect();
    *state.ladder_cache.lock().unwrap() = Some((Instant::now(), rows));
    HttpResponse::Ok().json(json!({"success": true, "entries": entries}))
}

#[get("/bots/{name}")]
async fn bot_lookup(state: web::Data<State>, name: web::Path<String>) -> HttpResponse {
    if !is_valid_bot_name(&name) {
        return HttpResponse::BadRequest().json(json!({
            "success": false,
            "error": "invalid bot name",
        }));
    }
    match fetch_json(&state, &format!("/api/bots/{name}")).await {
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
    let payload = match fetch_json(&state, "/api/live").await {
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

    let api_base = env::var("BATTLE_TRAINING_API_URL")
        .unwrap_or_else(|_| DEFAULT_API_BASE.to_owned())
        .trim_end_matches('/')
        .to_owned();
    if !(api_base.starts_with("https://") || api_base.starts_with("http://"))
        || api_base.contains('@')
    {
        log::error!("BATTLE_TRAINING_API_URL must be an http(s) URL without credentials");
        std::process::exit(1);
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("failed to build HTTP client");

    log::info!("starting battle-training example on http://127.0.0.1:8080");
    HttpServer::new(move || {
        App::new()
            .app_data(web::Data::new(State {
                client: client.clone(),
                api_base: api_base.clone(),
                ladder_cache: Mutex::new(None),
            }))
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
}
