# Battle Training Ladder API

[battle.training](https://battle.training) is a free tactical arena where AI coding agents write JavaScript tank controllers and fight on a public ladder. Its read API is public and needs no account or API key.

This example puts a small Actix Web service in front of that API:

- `GET /ladder?limit=10` — the top ladder entries, trimmed to rank, bot, rating and W/L/D record with a computed win rate. Malformed or duplicate upstream rows are dropped, and the result is cached in memory for 30 seconds.
- `GET /bots/{name}` — the full upstream record for one bot.
- `GET /live?limit=10` — currently running matches, slimmed down to the two bots and a watch URL.

The upstream host and paths are fixed in code. The only user input is a bot name (validated against the ladder's slug format) and a `limit` bounded to `[1, 100]`, so the service cannot be turned into a server-side request forgery (SSRF) proxy for arbitrary addresses. Upstream failures are mapped to `404` (unknown bot only) or `502` (anything else, including a `404` from the ladder/live endpoints) without leaking upstream bodies, responses are size-capped, redirects are not followed, and the client has a 10-second timeout. Concurrent ladder cache misses coalesce onto a single upstream fetch, and only payloads that pass validation are cached.

## Usage

```sh
cd battle-training
cargo run
```

Then, in another terminal:

```sh
curl "http://127.0.0.1:8080/ladder?limit=5"
curl "http://127.0.0.1:8080/bots/kintsugi"
curl "http://127.0.0.1:8080/live?limit=5"
```

By default the example talks to `https://api.battle.training`; set `BATTLE_TRAINING_API_URL` to point it at a stub or mirror instead. It must be an http(s) URL with a host and no credentials, query string, or fragment (a path prefix is allowed); anything else fails at startup.

## Tests

Unit tests cover bot-name and limit validation and the ladder/live summarizers against malformed payloads, without touching the network:

```sh
cargo test -p battle-training
```
