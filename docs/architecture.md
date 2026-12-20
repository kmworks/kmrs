# Architecture

Developer-facing map of the workspace. User documentation lives in the kmworks/website repo.

## Crates

```
apps/kmrs ──► kmrs-api ──► kmrs-service ──► kmrs-db ──┐
     │            │              ├────────► kmrs-media ┼──► kmrs-core
     └────────────┴──────────────┴────────► kmrs-search┘
```

| Crate | Path | Owns |
|---|---|---|
| `kmrs-core` | `crates/core` | Domain model, DTO shapes shared by several crates, sort/collation, time codecs, TSIDs. No I/O. |
| `kmrs-db` | `crates/db` | SQLite pools, the Flyway-compatible migrator and vendored migrations, DAOs and DTO queries, SQL UDFs. |
| `kmrs-media` | `crates/media` | Container detection and analysis (CBZ/CBR/CB7/PDF/EPUB), image decoding, page hashing, sidecar metadata readers, the filesystem scanner. |
| `kmrs-search` | `crates/search` | The tantivy index and the Lucene query syntax subset. |
| `kmrs-service` | `crates/service` | Everything the server does without HTTP: configuration loading, `AppState`, the event bus, credentials and sessions, and the domain services (scan, analyze, metadata refresh, tasks and their scheduler, thumbnails, trackers, update check). |
| `kmrs-api` | `crates/api` | The HTTP surface: komga REST v1–v3, OPDS v1/v2, Kobo, KOReader, actuator, SSE, outgoing webhooks, the embedded web UI, and the auth middleware and extractors. `build_router` assembles it. |
| `kmrs` | `apps/kmrs` | The binary: CLI parsing, startup (migrations, background services, the listener, graceful shutdown), tray and desktop integration, platform resources. |

## Boundaries

- Dependencies only point down the graph above; Cargo enforces it.
- `kmrs-service` has no routes, extractors, middleware or DTOs. It uses axum only for HTTP primitive types (`HeaderMap`, `Body`) where a service streams or proxies bytes.
- Request-side authentication (header and cookie parsing, the middleware, `RequireAuth`) is in `kmrs-api::auth`; what it resolves against (`SessionStore`, `UserAuthentication`, remember-me tokens, the activity throttle) is in `kmrs-service::auth`. Service errors convert into `ApiError` with `From` impls in `kmrs-api::error`.
- Platform-specific UI (tray, menu bar, Windows shell integration, desktop updater front end) stays in `apps/kmrs`; the update download and verification logic it drives is `kmrs_service::desktop_update`.

## Databases

| File | Migrations | Owner |
|---|---|---|
| `database.sqlite` | `crates/db/migrations` (vendored Java Flyway files) | Komga's schema, byte-for-byte |
| `tasks.sqlite` | `crates/db/migrations_tasks` (vendored) | Komga's task queue |
| `sessions.sqlite` | `crates/db/migrations_sessions` (vendored) | Spring Session JDBC store, only with `komga.jdbc-session-enabled` |
| `kmrs.sqlite` | `crates/db/migrations_kmrs` | kmrs-only state; cumulative, see AGENTS.md |

## Where new code goes

- A new endpoint: a module under `crates/api/src/routes/`, merged in `build_router`. Its request/response types go in `crates/api/src/dto/`.
- Logic an endpoint and a background task both need: a service module in `crates/service/src/`.
- A new configuration key: `crates/service/src/config/` (plus `examples/config.toml` and the website docs, see AGENTS.md).
- A large module is split by responsibility into a facade (`foo.rs`) with private children under `foo/`; unit tests move with the code they test.
