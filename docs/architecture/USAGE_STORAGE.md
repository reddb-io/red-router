# Usage accounting across storage engines

A managed client key may have a rolling token limit per minute, a UTC daily token limit, a monthly spend limit and model-specific limits. A shared budget may cover multiple keys in a tenant. The proxy needs the same admission decision regardless of which replica receives a request.

## Storage layout

| Data and access pattern | SQLite | PostgreSQL | RedDB over RedWire |
| --- | --- | --- | --- |
| Settled usage, addressed by event ID and queried by tenant, key and time | Row with a text primary key, integer milliseconds and JSON-encoded text | Row with a text primary key, 64-bit epoch milliseconds and JSONB for the captured price and tags | `APPEND ONLY` table with a text primary key, native `TIMESTAMP_MS` and `JSON` for the captured price and tags. A UTC day number supports daily grouping in 1.46.4 |
| Money and tokens | Integer micro-USD and integer counts | `BIGINT` micro-USD and counts, checked conversion of aggregate sums to 64 bits | Signed integer micro-USD and counts. An empty aggregate contributes zero to the window |
| Pending usage | A durable row per event | A durable row per event | A durable row per event with a typed dispatch timestamp and native tag array in a JSON field |
| Rolling token and request counters | Composite primary key on client key and bucket, with the window for request limits | The same logical identity, enforced by a composite primary key | A scalar primary key composed of the opaque key ID followed by fixed numeric window and bucket components. Typed integer columns support range queries and pruning |
| Shared budgets | JSON text arrays, membership through SQLite JSON functions | JSONB arrays, membership tested inside the database | Native JSON arrays with exact element membership through `CONTAINS`. The database filters and sums spend for the tenant and window |
| Client identity | Opaque text | Opaque text | Opaque text. End users may supply an account ID, a case-sensitive external subject or another application identifier |

## Concurrency and recovery

A reservation reads the applicable budgets, outstanding holds and settled usage before admitting a request. Settlement checks the event identity and attribution, records its captured pricing, updates counters and consumes the hold in one commit. A repeated settlement of a committed event returns the existing outcome without charging again. When usage exceeds its reservation the proxy commits a quarantined hold for reconciliation.

SQLite serializes writers with `BEGIN IMMEDIATE`. PostgreSQL takes a transaction-scoped advisory lock before admission reads. RedDB acquires a native session advisory lock before beginning the transaction and explicitly releases it after commit or rollback. Independent router processes must connect to the same RedDB write authority. An uncertain commit acknowledgement is surfaced as a storage error. The event ID remains available to identify the durable result.

Accounting for a tenant is serialized because one budget can cover several of its keys. Request-rate windows use a per-key scope. RedWire usage connections are bounded and retained between operations. Cancellation schedules rollback and unlock on the same connection after any in-flight frame. In RedDB 1.46.4, an abruptly lost RedWire connection can strand an advisory lock; that specific failure was not retested in 1.48.1. Affected admissions fail closed after a bounded wait. Restarting the RedDB server releases orphaned locks. There is no per-replica copy of the remaining spend authority.

## Local validation of the remote accounting path

The Rust router built with `reddb-io-client` 1.48.1 and one Cargo job. Its `remote_usage_contract` passed against disposable RedDB 1.48.1 and PostgreSQL 18.7 servers. The contract covers concurrent reservations from independent router database pools, token and spend limits, idempotent settlement, reports after reconnect, shared budgets, model breakdowns, quarantine and request-rate admission. The `remote_native_quota_gateway` integration test also passed against both backends. It sends Chat JSON and streaming requests through the HTTP gateway, checks quota rejection and usage reports, and exercises model token-limit CRUD. The `remote_reddb_configuration_survives_reconnect` and `remote_postgres_configuration_survives_reconnect` storage integration tests passed with fresh disposable servers. The SQLite `native_usage::tests` group passed 18 tests with one remote fixture test intentionally ignored; all eight `shared_budget::tests` passed. These are local functional tests, not production load measurements.

## Where other RedDB models fit

| Candidate feature | Suitable RedDB model or type | Condition for adopting it |
| --- | --- | --- |
| Latency, throughput and provider-health charts | Time series with retention and time buckets | Populate from committed events or observations. Measure ingest cost and dashboard query latency against indexed tables |
| Repeated catalog lookups | Cache with expiry | Scope entries by tenant and configuration revision. Invalidation must be safe when another replica edits configuration |
| Exploring fallback paths and provider dependencies | Graph edges | A concrete traversal justifies maintaining edges. Preserve configured fallback order, weights and revision when deriving the graph |
| Semantic model or document retrieval | Vector with a known embedding dimension | A retrieval feature defines the model, dimension, tenant filter and similarity metric |
| Verified email addresses and client IPs | `EMAIL` and `IPADDR` where the field contract matches | Use a dedicated column for a validated address. Record IPs only from a trusted transport or configured proxy chain |

Quota decisions require exact counts, idempotent updates and durability across a restart. Time series and caches can serve derived views. They do not participate in the monetary commit. Throughput and p95/p99 latency under the deployment's workload still require measurement.

## Benefit assessment for RedRouter

| Capability | Current state | Evidence and limit |
| --- | --- | --- |
| One remote authority for several router processes | Remote RedDB is selectable, and the usage adapter holds bounded RedWire sessions | The compiled router's two-pool accounting contract and HTTP gateway test passed locally on RedDB 1.48.1 and PostgreSQL. Multi-host load and failure testing remain open. |
| Native JSON and timestamps | The ledger, reservations and budgets use `JSON` and `TIMESTAMP_MS`; exact tag membership uses `CONTAINS` | Direct RedDB 1.46.4 probes confirmed insertion, reading, grouping and exact tag filtering. This is a schema and query feature; no measured speed advantage follows from it. |
| Immutable settled ledger | New RedDB ledgers use `APPEND ONLY` | A local 1.46.4 probe accepted inserts and indexes, rejected `UPDATE` and `DELETE`, and enforced the primary key against a later duplicate insert. The concurrent-commit defect was independently retested as fixed in 1.48.1; existing duplicates still need reconciliation. |
| Parallel control-plane queries | General remote control queries share one RedWire connection behind a mutex; the new usage path has a separate five-session pool | The mutex is visible in `Database::remote_query`. Its throughput impact has not been measured. |
| Lower latency or storage cost for the measured ledger | No gain observed | The small 1.46.4 ledger measurement below favors local SQLite. The 1.48.1 router builds and functional gateway tests passed, but an end-to-end performance comparison is still pending. |

The RedDB [v1.48.1 public surface matrix](https://github.com/reddb-io/reddb/blob/v1.48.1/docs/conformance/public-surface-contract-matrix.json) marks the complete native time-series readback contract unsupported over RedWire. That matrix does not say every time-series SQL statement fails over RedWire: the local 1.48.1 server accepted `CREATE TIMESERIES`, inserts and simple reads through `queryParsed`. Assess each operation on the deployed version and transport. The engine's models are available for RedRouter features where their measured behavior fits; the SQLite-only paths below are RedRouter implementation gaps. Keep exact money and quota decisions in transactional tables; approximate sketches belong only in optional analytics.

The RedRouter implementation still limits several product paths to SQLite: request-log recording/search/summaries, managed usage exports, provider OAuth refresh/rotation, catalog refresh coordination, legacy quota pools and outbound proxy registry/settings. A PostgreSQL gateway test logged missing `redrouter_proxy_settings` and took its direct-route fallback. These are application repository and schema gaps, not evidence that PostgreSQL or RedDB cannot store or query the data. See the [remote backend parity audit](REMOTE_BACKEND_PARITY_AUDIT.md) for the wider inventory.

## Token-consumption time-series experiment (RedDB 1.46.4)

A disposable local server accepted `CREATE TIMESERIES token_usage RETENTION 90 d` over RedWire and stored points for `tokens.input`. Its time-series `timestamp` is in **nanoseconds**. Two points, one second apart and valued 3 and 5, returned a sum of 8 for one numeric minute bucket:

```sql
SELECT timestamp / 60000000000 AS minute, metric, SUM(value) AS tokens
FROM token_usage
GROUP BY minute, metric;
```

`time_bucket('1m', timestamp)` returned the expected nanosecond-aligned minute when given nanosecond timestamps. However, grouping with `GROUP BY bucket`, `GROUP BY 1`, or the repeated `time_bucket(...)` expression failed with `projection bucket must appear in GROUP BY or be an aggregate` over both RedWire and HTTP. The query shown on the [public time-series page](https://reddb.io/p/dbaas/models/time-series) therefore did not run on this 1.46.4 server. Its `CREATE TIMESERIES ... CHUNK INTERVAL 1 d` form was rejected. The [v1.48.1 README](https://github.com/reddb-io/reddb/blob/v1.48.1/README.md) uses `CREATE HYPERTABLE ... CHUNK_INTERVAL '1d'` instead; that form succeeded in a direct 1.48.1 RedWire probe. The failure of the former syntax does not establish an absence of chunked storage.

`CREATE MATERIALIZED VIEW ... AS SELECT timestamp / 60000000000 ... GROUP BY minute, metric` succeeded. The view was empty immediately after creation and remained empty after another source insert. `REFRESH MATERIALIZED VIEW` populated it with the expected 15 tokens. Automatic incremental refresh and physical retention were not established by this experiment. RedDB's [time-series storage PRD](https://github.com/reddb-io/reddb/issues/1808) documents historical gaps between the public compression, rollup and retention descriptions and the default production path; check the exact deployed version before relying on those properties.

The same direct RedWire queries were retested on RedDB 1.48.1 with `@reddb-io/client-bun@1.48.1`; [raw responses](REDDB_1481_TIMESERIES_PROBE.jsonl) are retained. `GROUP BY bucket` still returned `projection bucket must appear in GROUP BY or be an aggregate`. The materialized view was empty after creation and after another insert, then returned 15 tokens after explicit `REFRESH`. A further local probe created the view before inserts and added points on two different days; the view was still empty. These observations establish the tested SQL behavior, not the complete materialized-view contract. The concurrent-commit issue was independently retested as fixed in 1.48.1 in [the report](REDDB_CONCURRENT_COMMIT_REPORT.md).

The product opportunity is a trend surface: input, output and cached tokens per minute or hour by tenant, provider and model; spend and request-rate trends; and alerts on abrupt consumption changes. Keep the settled event ledger as the exact quota and billing authority. A derived time series should be rebuildable from ledger events, use a bounded set of tag keys, and have proven duplicate prevention when replaying after a crash. Measure dashboard p95 latency, extra writes, file growth, restart behavior and retention against an indexed SQLite rollup before claiming a gain.


## Local ledger measurements

Two alternating runs on Windows used 1,024 identical event IDs, 16 keys and four tenants. Both databases had the ledger and its three secondary indexes. Transactions inserted 32 events each. The benchmark checked the sum returned by each query on every read. Each run warmed each query twice and measured 50 more reads using Bun, in-process SQLite/WAL or RedDB 1.46.4 over loopback RedWire.

| Metric | SQLite | Remote RedDB on loopback |
| --- | ---: | ---: |
| Closed database after checkpoint | 462,848 bytes | 2,233,753 bytes |
| Spend for one key and time window, median | 0.025–0.026 ms | 1.78–2.93 ms |
| Spend for a tenant, time window and exact tag, median | 0.18–0.47 ms | 5.76–6.54 ms |

The index and event data occupied 4.83 times as much space in this RedDB fixture. The latency figures include the RedWire round trip. Other projects were compiling on the host during this small test. These figures describe the measured ledger and transport at this data volume.
