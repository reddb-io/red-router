# Remote backend parity audit

Status: first code-backed pass on `codex/remote-backend-parity`, based on the Rust router at `d37c0321` (2026-12-03). The target is one RedRouter product contract with SQLite for standalone use and PostgreSQL or RedDB for connected deployments. A backend-specific implementation may use different SQL or a native RedDB model, but must preserve the product result, ownership, isolation, durability and concurrency semantics. No durable operation may silently fall back to a local SQLite file when the selected authority is remote.

## RedDB 1.54.0 (2026-12-12)

The daemon pins `reddb-io-client` to the [v1.54.0 source](https://github.com/reddb-io/reddb/tree/56f06264c90e0bb5dd94511604c53de7b2b17fc2). All 11 RedDB packages in the lockfile resolve to this revision. The [release workflow](https://github.com/reddb-io/reddb/actions/runs/48798624447) failed and the [registry](https://crates.io/crates/reddb-io-client) still listed 1.53.2 at validation time. A cold build needs Git access to the public repository or a populated Cargo cache. Keep the exact pin when switching back to the registry.

The local Windows server reported `reddb 1.54.0` and had SHA-256 `7C7706E755CA53E2D97C219CC15A263F24F57EEE995D1897229193BB2D0F6A43`. Its exact source revision could not be verified. All runs used a separate disposable database with authenticated RedWire over TLS. The [controlled comparison](REDDB_1.48.10_DASHBOARD_REPRO.md) records the differences between the two servers, including reads after restart. The router retains the compatibility queries for older remote servers.

### Reproducing the local checks

The Windows run used Rust 1.100.1, two Cargo jobs, the unoptimized test profile and cached OpenSSL libraries. The linker warned about missing OpenSSL debug symbols. Build with `cargo test --locked -j 2 --test control_plane --test storage --no-run` in `rust/red-routerd`. Set `RED_ROUTER_TEST_DISPOSABLE=1` and unset `RED_ROUTER_TEST_POSTGRES_URL` to select RedDB. Use only disposable authenticated RedWire TLS URLs with the CA parameter. Keep credentials out of logs.

* Set `RED_ROUTER_TEST_REDDB_URL` for `remote_reddb_configuration_survives_reconnect` and the control-plane cases. Set `RED_ROUTER_TEST_REDDB_TLS_URL` for `remote_reddb_uses_tls_and_authentication` and `remote_reddb_dashboard_sql_contract`. Use a fresh database per storage scenario. The first two seed the same tenant and expect only the default tenant at startup.
* List the remote cases with `cargo test --locked -j 2 --test control_plane -- --ignored --list remote_`. Run each name with `cargo test --locked -j 2 --test control_plane -- --ignored --exact NAME --test-threads=1` on an empty instance. Some fixtures use fixed keys, provider IDs and log counts. Serial execution alone does not isolate those records.
* The batch recovery fixture opens a direct RedWire connection to seed an abandoned lease. It now honors the URL's transport, authentication and CA through the same test helper as the storage checks. A plain socket to the TLS listener previously failed before inserting the lease.

### Results

Across the initial run and targeted reruns, all 23 remote control-plane tests and all three RedDB storage tests passed. The first 12 control-plane checks passed together, including the relay 429, shared quota pools across router replicas, compression reports and administrator setup. Four of the next 11 passed immediately. Request logs, managed usage export, OAuth and catalog, synced pricing and both proxy cases failed in the shared database and passed unchanged on individual empty databases. Files and Batches passed after the TLS fixture fix. The two storage scenarios passed separately after the second scenario initially found the first scenario's tenant. The direct SQL test passed before and after refactoring the fixture. Only the affected tests were rerun after the test code changed.

The production dashboard bundle passed 12 local Playwright checks in Chrome against the rebuilt Rust daemon, including the database preflight, navigation across 38 routes, Files and Batches, Playground history, provider configuration, model aliases and token rules. The runs used local upstreams and a single-server database. They did not exercise an external provider, an embedded RedDB build or cluster failover.

## Request log exports on all three backends (2026-12-12)

The [scheduled log export changes](RUSTIFY_2026-12-12.md#scheduled-request-log-delivery) extend request-log delivery to PostgreSQL and RedDB. These sinks consume individual request attempts. The usage ledger and its managed exports remain independent.

The same locally compiled HTTP contract passed against SQLite, disposable PostgreSQL and authenticated RedDB 1.54.0 over TLS. A local OTLP receiver checked the payload and custom header. An active lease blocked a concurrent run. HTTP 503 left the cursor unchanged, a retry drained the backlog and the next run sent zero records. The SQLite test also cleared the log and delivered the next record after rowid reuse.

This covers explicit delivery and status reporting. It does not establish exactly-once delivery across a crash, cluster failover, or acceptance by a live BigQuery service.

## Request logs and PostgreSQL export validation (2026-12-04)

Commit `1371f8b7` adds request-log schema, writes, retention, search, route explanations, summaries and latency statistics to PostgreSQL and RedDB, and upgrades `reddb-io-client` to 1.48.3. The same full HTTP gateway test passed locally on SQLite, disposable PostgreSQL 17.9 and disposable RedDB 1.48.3. It covers fallback attempts, JSON and streaming usage settlement, filters, pagination, summary, latency, explanation and persisted rows after reopening the control plane. The first PostgreSQL run exposed SQLx `QueryBuilder<Any>` emitting `?` placeholders that its PostgreSQL driver did not translate; numbered `$n` placeholders fixed the gateway test. A separate native-quota gateway run exposed an empty provider ID in direct-route request logs. The logger now uses the selected attempt identity; the native-quota gateway test passed with that fix on PostgreSQL 17.9 and RedDB 1.48.3, including JSON and streaming requests.

The same commit creates the managed usage delivery outbox on PostgreSQL and enables its persisted worker. Its disposable PostgreSQL test passed against the real `jsonb` schema, covering the ledger reader, lease, transactional delivery and cursor commit, and dispatch. The restrictions listed below describe the baseline audit.

## Managed usage exports on remote RedDB

The RedDB backend uses the append-only usage ledger and an index on timestamp and event ID for cursor reads. A BTREE index supports due deliveries and a separate index supports delivery history. The RedDB outbox stores a single primary key encoding the export ID and delivery ID. The public delivery ID and payload stay stable across retries. The ledger remains the source of exact token and cost amounts.

The existing RedWire session pool pins the transaction to one connection. A sink advisory lock serializes lease acquisition, cursor and delivery commit, and deletion across router replicas. SQL probes on RedDB 1.48.4 confirmed conditional lease updates, idempotent inserts, committed cursor updates and rollback after a rejected cursor update. The API, worker, history and retry use the same outbox contract on the three backends. Administrative audit export has a separate journal and remains separately gated.

The local integration test passed with standalone SQLite, PostgreSQL 18.6 and RedDB 1.48.4. It creates the export through the management API, settles a Chat request, starts two workers, persists a failed delivery, closes and reopens the router's database connections, retries the same payload and delivery ID, and queries and deletes the result. The receiver is a local HTTP fixture. This verifies the remote database and outbox behavior independently of live destination credentials.

## MCP management audit and restart

The MCP audit repository uses the configured SQLite, PostgreSQL or RedDB database. RedDB stores a typed `TIMESTAMP_MS` with an index for recent activity. Results report the same public fields, and reads return HTTP 503 if the initialized audit repository becomes unavailable.

The same local HTTP fixture passed on standalone SQLite, PostgreSQL 18.6 and RedDB 1.48.4. It exercises a scoped key, successful and denied tool calls, administrative read authorization, filtered searches, pagination, 24-hour summary and history after restarting the MCP HTTP sessions and reopening the database. The first RedDB test rejected the table default for `success`. Each writer already binds an explicit value, so the RedDB schema omits the default. Migration of old MCP audit rows into remote databases remains unverified.

The same compiled daemon also passed the three independent HTTP fixtures for request logs, native token and spending quotas, and managed usage exports, each against a fresh PostgreSQL 18.6 database and a fresh RedDB 1.48.4 database.

## Provider model rules

The existing provider management endpoint and dashboard editor load and save model exclusion rules through the configured backend. The repository verifies the provider revision and tenant before accepting a rule update. The rule revision is compared within the write transaction, and provider purge removes rules, ownership and the provider row together. The existing control snapshot refresh picks up rule changes from other replicas.

Direct SQL checks passed on SQLite, PostgreSQL 18.6 and RedDB 1.48.4. They covered schema setup, ownership lookup, stale revision rejection, rollback and deletion. The same local HTTP fixture passed on SQLite, PostgreSQL 18.6 and RedDB 1.48.4. It covered direct, alias and combo routing, replica convergence, reopening the database and a rules edit racing with provider purge.

## Files and batches

`/v1/files` and `/v1/batches` are registered. The repository now creates schemas for SQLite, PostgreSQL and RedDB. SQLite keeps its existing file and batch records, PostgreSQL stores file content as `BYTEA`, and RedDB stores each file's metadata and native `BLOB` chunks in one transaction. Batch checkpoints have a unique per-item key, and a renewable database lease lets another worker recover an abandoned batch. An interrupted item follows the existing no-replay policy after its processing checkpoint was persisted.

The Rust dashboard serves `/dashboard/batch` and `/dashboard/batch/files`. Both pages call the public APIs with a client key held in memory while moving between the pages. They support file uploads, inspection, text previews, downloads and deletion, plus JSONL batch submission, status, cancellation, downloads and completed-batch cleanup. Explicit retries select unique input custom IDs with recorded HTTP errors.

The production SPA passed the same local browser scenario on SQLite, PostgreSQL 18.6 and RedDB 1.48.10. It covered upload and ownership, exact download, retrying only the recorded failed request, cancellation before the next request, cleanup and reconnection after reloading. The direct Files and Batches API tests also passed on all three backends.

A direct RedWire check on RedDB 1.48.4 inserted a binary parameter into a native `BLOB` and read back the exact bytes as hex. A RedDB file repository can preserve the binary column and decode that wire representation at its boundary. The PostgreSQL repository can bind the bytes to `BYTEA`. The existing SQLite schema already stores a `BLOB`.

A follow-up RedWire check confirmed typed millisecond timestamps, owner filtering, binary readback on another connection, keyset pagination and clearing content when a file is soft-deleted. In one fixture, two files with the same timestamp matched the owner and purpose filters, and a third newer file for that owner had a different purpose. `ORDER BY uploaded_at DESC, id DESC LIMIT 1` returned the lower ID. The unbounded query and `LIMIT 2` both returned the higher ID first. Keep this fixture when porting the existing file listing, which fetches the requested page size plus one row.

The local HTTP tests passed on SQLite, PostgreSQL 18.6 and RedDB 1.48.4. They covered owner-scoped upload, listing and deletion, exact download of 2 MiB + 27 bytes after reconnecting, batch output and error files, cancellation while upstream work was in flight, deletion of completed batches, and resumed execution with an expired lease and a persisted processing checkpoint. Recovery reports the interrupted line and dispatches the next line once.

Direct SQL checks on PostgreSQL and RedDB covered concurrent lease acquisition and reclaim after expiration. RedDB also passed separate-session atomic publication of a multi-chunk file. For status transitions, RedDB 1.48.4 accepts bound equality comparisons joined by `OR`. The initial bound `IN` query was rejected and left a batch in `validating`. The HTTP fixture passed after the query change.

## OAuth renewal and model catalog synchronization

SQLite, PostgreSQL and remote RedDB share the provider OAuth refresh lease. Rotation compares the provider revision and OAuth generation, then commits the encrypted access token, encrypted refresh token, expiry and status in one transaction. A reauthentication status is tied to that same generation.

Manual and scheduled models.dev refreshes use one shared catalog lease. Manual refresh can bypass the scheduled cooldown while respecting an active owner. Connection discovery stores a generation and the provider, discovery path, header and reusable node revisions used for that probe. Both publication and inventory reads check those revisions. Replicas pick up a published inventory through the control snapshot refresh.

Local tests passed against SQLite, PostgreSQL 18.6 and [RedDB 1.48.5](https://github.com/reddb-io/reddb/releases/tag/v1.48.5) using HTTP fixtures. The tests cover concurrent refresh requests across two router replicas, use of the rotated token in Messages, terminal OAuth status after reconnecting, catalog lease expiry and takeover, retry and snapshot preservation after a failed refresh, and visibility of discovered models on another replica. Discovery tests also cover tenant scope, invalidation when the path changes, rejection of a superseded probe, and provider purge.

Staged legacy inventory adoption remains part of the SQLite migration path. The PostgreSQL fixture in that run used direct connections, before the outbound proxy registry migration below.

## Outbound proxy registry

The manual registry, assignments, rotation and settings use the selected PostgreSQL or RedDB database. Provider attempts resolve account, provider and global pools through that authority. The stored cursor uses a compare-and-update so replicas share round-robin progress. Proxy credentials remain encrypted and the management responses redact them. A registry read failure blocks the account attempt. Disabling proxying and explicit account opt-outs allow direct connections.

The connected schema records inactive memberships during pool replacement and stores the set of direct accounts in one settings record. On RedDB 1.48.5, local races using transactional deletion and reinsertion returned an empty set after one replacement reported success. With the revised writes, 10 concurrent pool replacements and five concurrent direct-account replacements each left one complete set in direct RedWire tests.

The same HTTP fixture passed on SQLite, PostgreSQL 18.6 and RedDB 1.48.5 after a local build with two Cargo workers. The configured proxies recorded the absolute request URI and proxy authentication, two router replicas shared round-robin picks, and a direct upstream counter stayed at zero until proxying was disabled. Concurrent updates preserved one active account pool and one complete set of direct accounts. Assigned deletion protection, forced removal, the legacy SQLite import and the SQLite subscription fixture also passed.

## Outbound proxy feed subscriptions

The management API at `/api/v1/management/proxy-subscriptions` lists and creates feeds. The item, `/refresh` and `/nodes` routes edit, delete, refresh and inspect the feed. SQLite, PostgreSQL and remote RedDB persist the feed configuration, refresh outcome, proxy ownership and pool membership. A feed can populate the global pool or selected provider pools. A fetch or parse failure preserves the previous usable pool. Feed URLs and node credentials are encrypted.

Each refresh claims a database lease before fetching. Another replica skips a scheduled refresh for that feed or returns HTTP 409 for an overlapping manual refresh. An edit that changes the URL, enablement or targets invalidates a fetch in progress. The fetch runs outside the transaction. Its result updates the registry, pools and feed status in one transaction only while it still owns the claim.

The same HTTP scenario passed locally on SQLite, PostgreSQL 18.6 and RedDB 1.48.10 after a build with two Cargo workers. It uses two router replicas and a local fake proxy and checks that traffic follows a changed feed, a malformed response preserves the previous pool, switching to provider scope detaches the global membership, and a stale refresh cannot restore memberships after disable. It also verifies that disabling or deleting the feed preserves a manual proxy. The SQLite regression for the offline importer passed against the legacy schema. Nodes that require a local proxy core and Clash selector control remain outside the supported feed contract.

## RedDB 1.48.10 compatibility (2026-12-05)

The Rust daemon at this checkpoint pinned `reddb-io-client` 1.48.10. The local Windows fixture used the matching server from the [RedDB 1.48.10 release](https://github.com/reddb-io/reddb/releases/tag/v1.48.10), verified against its SHA-256 manifest.

A disposable database file created on 1.48.5 reopened on 1.48.10. The fixture read the original row, inserted a second row and verified both after another restart on 1.48.10.

The Windows build used `cargo test --locked -j 2`. Local tests passed for reconnecting, authenticated RedWire TLS and rejection of a wrong password, outbound proxies, OAuth and catalog sync, files and batches, token and spending quotas, request logs, managed usage exports, MCP audit and provider model exclusions. SQLite restart and rejection of an unavailable or mismatched database also passed. The cold start of the TLS fixture with the production vault hit the router schema initialization timeout on this PC. The same storage test passed after reopening that fixture and on a separate fixture with a manifest-provisioned administrator.

## Legacy quota pools

The quota management API and gateway use the selected database for groups, provider plans, pool membership, allocations, schedules, quota-exclusive keys and consumption counters. PostgreSQL uses double precision for fractional allocations and consumption. RedDB uses its `REAL` type, a primary key per counter and an index on the pool ID for consumption history. On the connected backends, pool edits update configuration and key bindings in one transaction. Archiving a pool removes its active bindings and keeps its consumption history.

Router replicas share settled consumption. PostgreSQL and RedDB increment the stored counter in the database so concurrent settlements do not overwrite each other. Legacy admission checks previously settled consumption before dispatch. Requests already in flight can finish after the pool reaches its limit.

The local build used two Cargo workers. All 16 targeted unit tests passed, including the SQLite import of quota-exclusive keys. The same HTTP scenario passed on standalone SQLite, PostgreSQL 18.6 and RedDB 1.48.10. Two router replicas with independent connections concurrently settled two Chat requests in the same counter. The usage snapshot and log both returned exactly two. A further request and a second key allocated to the exhausted pool received HTTP 429 without reaching the upstream fixture. The connected-backend tests also checked that a blackout set on one replica blocked traffic on the other and covered group protection, exclusive virtual models and pool removal. The webhook subscription assertion ran on SQLite.

## Synced pricing

The pricing API on SQLite, PostgreSQL and RedDB shares each published LiteLLM snapshot with its status in one record. An update compares the stored generation, so an in-flight refresh cannot undo a newer publication or clear. Invalid or empty feeds leave the previous snapshot active. The models.dev price layer uses the existing persisted catalog revision.

The pricing API merges LiteLLM, synchronized models.dev and operator prices by field, with operator prices taking priority. Token accounting also uses bundled model prices as a fallback and honors explicit tenant model prices above the synchronized prices. LiteLLM media prices keep their USD per-unit amounts. The legacy SQLite pricing namespaces remain readable for standalone imports.

Administrators can refresh, preview with `dryRun`, read status and clear the LiteLLM layer through `/api/pricing/sync` or its admin alias. Scheduled LiteLLM refresh is opt-in via `PRICING_SYNC_ENABLED=true`, with a default interval of 86400 seconds configurable through `PRICING_SYNC_INTERVAL`. The models.dev schedule remains under the catalog settings.

The local build used two Cargo workers. The pricing scenario passed over HTTP on SQLite, PostgreSQL 18.6 and RedDB 1.48.10 with local feed fixtures. A 3-input-token and 2-output-token Chat request cost 5 micro-USD at the bundled price, 70 after the LiteLLM sync, 130 after models.dev supplied a new input price, and 288 after an operator set the output price. Image generation settled 40,000 micro-USD and recorded LiteLLM as its source. Independent router replicas observed pricing and status after reconnecting, preserved prices after a malformed feed and returned HTTP 409 for a stale sync that finished after another replica cleared the layer.

## Playground conversation history

The dashboard stores completed chat turns through the Rust management API on SQLite, PostgreSQL and RedDB. Conversations are private to the authenticated management principal and its tenant scope. The local dashboard and the bootstrap administrator bearer key refer to the same principal. The inference key stays in the page and is used for inference requests.

`GET /api/admin/playground/sessions` returns summaries with an optional `limit` and `after` cursor. `GET /api/admin/playground/sessions/{id}` returns the transcript, including the system prompt when set, attachments, tool turns and metrics. `PUT` creates a conversation when the JSON body omits `version`. Updates supply the last returned `version` in the JSON body, and deletion supplies it in the query string. Stale versions return HTTP 409. Requests to save a conversation have a 12 MiB limit.

The dashboard offers an explicit import from older browser history. The import copies transcripts to the current management principal, preserves the local copy and keeps any existing server conversation with the same ID. Imported conversations receive server timestamps.

The same local HTTP and production dashboard tests passed on SQLite, PostgreSQL 18.6 and RedDB 1.48.10. The HTTP fixture checked a 6 MB attachment, paginated summaries, persistence after reconnecting, principal isolation, concurrent edits and versioned deletion. The browser fixture imported an older conversation, saved and reopened a chat after a page reload, continued the chat and verified that a failed inference left the previous transcript intact.

## What has passed

The compiled router's provider, client-key and combo storage conformance tests passed with disposable PostgreSQL and RedDB servers. The usage contract and HTTP gateway test passed locally with PostgreSQL 18.7 and RedDB 1.48.1: token and spend admission, shared budgets, usage settlement, reports, Chat JSON/streaming and model token-limit CRUD. These tests prove those scenarios, not complete product parity or multi-host capacity. See [usage storage evidence](USAGE_STORAGE.md).

## Confirmed application gates in the baseline

These are restrictions in RedRouter's Rust repositories and routes. They do **not** establish that PostgreSQL or RedDB lacks the underlying data model.

| Product behavior | PostgreSQL | RedDB remote | Code evidence / required migration |
| --- | --- | --- | --- |
| Record upstream attempts; search logs, summaries, latency and route explanations | Blocked | Blocked | `record_request_attempt` skips non-SQLite; `request_log_page`, `request_log_summary` and `request_latency_stats` reject them in `rust/red-routerd/src/control_plane.rs` near lines 5060–5140. Port the write, retention and query contract in `request_log.rs` and initialize its schema for both. |
| Managed usage exports and sink delivery | Blocked by configuration gate | Blocked by configuration and event reader | `resolve_usage_export` in `control_plane.rs` near line 10676 requires SQLite; `usage_export_events` in `storage.rs` near line 2772 has no RedDB branch. Export sink types include BigQuery, webhook, RedDB, SQS and Kafka. Audit outbox/export is a separate feature with different backend support. |
| Provider OAuth refresh and credential rotation | Blocked | Blocked | Lease, status CAS and credential rotation in `storage.rs` near lines 2132–2320 require SQLite. Port the atomic generation compare/update and lease recovery, retaining encrypted credentials. |
| Scheduled/manual catalog refresh and synced model inventory | Blocked | Blocked | Catalog lease methods in `storage.rs` near lines 2209–2250 require SQLite; `synced_models_storage.rs` near line 108 rejects remote databases. Manual provider/model configuration has separate, already remote-capable paths. |
| Synced pricing layers and some unit-price inputs | Partial | Partial | `pricing.rs` near line 188 reads the `key_value` synced layers only on SQLite. Remote operator pricing exists; the upstream-synced layers need repositories and source precedence conformance. |
| Legacy quota pools and quota-exclusive virtual models | Blocked | Blocked | `quota_share_store` in `quota_share.rs` near line 452 intentionally exposes the SQLite-only quota-pool tables. This is distinct from the native token/spend quotas that passed remotely. |
| Outbound proxy registry, assignments, rotation and settings | Blocked | Blocked | The five `proxy_registry` schema objects are in the SQLite-only initialization block of `storage.rs` near line 1309; `proxy_registry.rs` reads them through a SQL pool. A PostgreSQL gateway test logged a missing `redrouter_proxy_settings` table and took the direct-route fallback. Porting just the settings table would leave proxy selection and rotation incomplete. |
| Routing profiles, provider rules and model activation | Blocked or partial; conformance needed per route | Blocked or partial; conformance needed per route | The routing profile schema is SQLite-only (`routing_api.rs`); `provider_rules_storage.rs` and `provider_models_storage.rs` contain explicit SQLite gates. Some base provider/model records already persist remotely, so audit each feature independently. |

## SQLite-only schema initialization needing behavioral audit

The baseline `if backend == Backend::Sqlite` block in `rust/red-routerd/src/storage.rs` near lines 1278–1390 contained **106 schema statements across 35 module groups**. The worktree patch moves request-log and usage-outbox initialization out of that block; these counts are a baseline inventory, not current counts. Some modules have a separate remote-capable base table; the SQLite block can add indexes, defaults or extra tables. Each statement needs a remote equivalent or an explicit explanation that the product behavior is node-local. The list identifies audit targets, not 35 proven broken routes:

| Area | SQLite-initialized modules |
| --- | --- |
| Request and routing operations | `request_log`, `routing_api`, `session_leases`, `response_cache_store`, `compression_ccr`, `compression_analytics`, `guardrail_events`, `provider_rules_storage`, `provider_models_storage`, `synced_models_storage` |
| Client and tenant operations | `registered_keys`, `tenant_users`, `tenant_profiles`, `quota_pools`, `quota_schedules`, `quota_share`, `proxy_registry`, `proxy_subscriptions`, `relay`, `cli_tokens` |
| File, media and asynchronous work | `files_api`, `batches_api`, `video_jobs`, `a2a_tasks`, `conductor_api`, `cloud_agents_api`, `webhooks`, `log_export`, `usage_outbox` |
| Memory, tools and extensions | `memories`, `memory_vectors`, `mcp_server`, `plugins_api`, `skill_registry`, `tool_fence` |

`sql_pool()` also appears in 51 Rust source modules, including `fallback_chains`, `learned_queue_limits`, `mcp_catalog`, `prometheus_metrics`, `provider_groups`, `provider_models` and `tenant_portal`, which are not all represented by the SQLite schema list. Those call sites require method-level review. This is a first pass and is not an exhaustive parity certification.

The TypeScript-to-Rust feature migration is a separate parity axis. Its open functions are tracked in [Rustify open work](RUSTIFY_OPEN_WORK.md). Those functions need a Rust implementation **and** three-backend persistence conformance when they own durable state.

## RedDB documentation and observed behavior

The [v1.48.1 public surface matrix](https://github.com/reddb-io/reddb/blob/v1.48.1/docs/conformance/public-surface-contract-matrix.json) marks the complete native time-series readback promise unsupported over RedWire. That is a broad contract status. Direct SQL over RedWire on the v1.48.1 binary accepted `CREATE TIMESERIES`, inserts, simple reads and `CREATE HYPERTABLE ... CHUNK_INTERVAL '1d'`; [the direct responses](REDDB_1481_DOC_PROBE.jsonl) are retained. The latter syntax matches the [tagged README](https://github.com/reddb-io/reddb/blob/v1.48.1/README.md). The live [time-series page](https://reddb.io/p/dbaas/models/time-series) instead shows `CREATE TIMESERIES ... CHUNK INTERVAL 1 d`; this form failed to parse locally. `GROUP BY` over a `time_bucket` alias failed in the tested query, while a numeric timestamp-bucket aggregation worked. A materialized view stayed empty after inserts into two day buckets in the tested scenario. These are version-specific SQL and documentation observations. They do not justify declaring RedDB incapable of providing RedRouter's request logs, quotas or other repository contracts.

## Delivery rule and order

1. Define the observable contract and a three-backend test for each durable domain. Preserve tenant scope, stable ordering, encryption, idempotency, exact accounting and concurrent-write outcomes.
2. Port request logs and managed usage exports first: they are generated on the inference path and are currently lost or unavailable remotely.
3. Validate remaining SQLite-only operations on PostgreSQL and RedDB. The completed slices above include OAuth, model catalog, outbound proxies and feeds, legacy quota pools and synced pricing.
4. Audit the remaining 35 schema groups against actual routes; implement each domain on PostgreSQL and RedDB before calling the corresponding product feature remote-ready. Provide backend-native backup/restore and maintenance behavior where SQLite currently owns the operation.
5. Re-run the same functional, restart, contention and performance fixtures on all three backends. A passing SQL statement or the presence of a RedDB model is not a full RedRouter feature test.

To refresh the static inventory, run `rg -n 'requires SQLite|SQLite storage|is_sqlite\(\)' rust/red-routerd/src -g '*.rs'` and inspect the SQLite-only schema block in `rust/red-routerd/src/storage.rs`. Review callers and runtime tests before changing an item's status.
