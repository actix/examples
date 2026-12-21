# Reylo

Demonstrates compile-time typed SQL queries with [Reylo](https://reylo.dev/docs/rust), SQLx, and Actix Web on an in-memory SQLite database. Requires the latest stable Rust toolchain and no external database setup.

## Usage

```sh
# from the repository root
cd databases/reylo
cargo run
```

In another terminal, query an existing user and a missing user:

```sh
curl -i http://127.0.0.1:18080/users/1
curl -i http://127.0.0.1:18080/users/3
```

User `1` returns JSON with a `null` nickname, user `2` returns a populated nickname, and user `3` returns `404 Not Found`.

## Tests

Run the Actix service test in `src/main.rs` from `databases/reylo`:

```sh
cargo test
```

## How it works

- At build time, `build.rs` loads `users.sql` into a temporary SQLite file in Cargo's output directory for Reylo query analysis.
- At runtime, the same `users.sql` seeds an in-memory SQLite database read through a shared SQLx pool and Actix `ThinData`.
- The handler binds a named `i64` ID and returns `Option<Json<find_user::Row>>`.
- This crate is excluded from the root workspace alongside `databases/sqlite` because the workspace's pinned Diesel dependency and Reylo require incompatible `libsqlite3-sys` versions.
