# Rustify follow-up from 53a0a34e

This pass uses the retained TypeScript contracts, Rustify's focused dependency graph and the native server tests. A graph node in progress is a work assignment. It does not establish parity. The graph for the primary batch contains 132 sources and 81 module tests. Additional visibility and corpus helpers were reviewed directly alongside the corresponding TS modules.

## Inventory

The [navigation inventory](LEGACY_RUST_PARITY_INVENTORY.md) compares the old `525a71de` tree with the working tree. The [machine-readable inventory](../../config/upstream/legacy-rust-parity.json) includes methods, normalized paths and module names. Rebuild it with `node scripts/research/legacy-rust-parity.ts` on Node 26.

| Check | Result | What still needs verification |
| --- | --- | --- |
| 106 navigation entries | 43 without a matching SPA route, 61 mapped for review, 2 external links | Actual page behavior and renamed destinations |
| 803 historical API route files | 175 same-path candidates and 42 namespace remaps across 345 registered Rust paths | Other replacements, HTTP methods, access controls and payloads |
| MCP registry | 66 management tools, 10 key-scoped tools and 30 explicitly refused names | The refused set includes 2 RTK, 6 Notion and 22 Obsidian tools |

The inventory scanner now resolves tool names declared through module-local constants and checks counts against the Rust arrays. Counting only inline names missed Radar and the three local corpus tools.

The [Rustify ledger](../../rust/port/index.toml) contains 63 ported modules, 59 in progress and one skipped in the focused graph. This round records the four read-only skills routes, the discovery counters and the metrics route. The provider override endpoint remains in progress in the ledger because the legacy feature flag and override helpers have wider contracts. The end-to-end checks exercise the supported behavior independently of that dependency status.

## Runtime changes

| Legacy contract | Rust behavior | Where to verify |
| --- | --- | --- |
| `src/lib/radar/{referrals,offers,intel}Sync.ts`, feed schemas, index and scheduler | Separate signed channels, settings generation checks, last valid cache, read projections and sync endpoints. Offers and intel require the live tier. Referrals expire after one hour, other channels after a day. | [Radar endpoints and offline transfer](RUSTIFY_MODEL_PARITY.md), `radar_auxiliary.rs`, `radar_sync.rs`, `legacy_radar.rs` |
| `src/lib/db/ccDiscoveryAliases.ts`, `ccDiscoveryMetrics.ts`, `src/lib/ccDiscoveryAliasResolve.ts`, `ccAliasPredicate.ts` | The admin can read and change provider and model overrides at `/api/providers/{id}/cc-alias` and read counters at `/api/settings/cc-discovery-metrics`. Override values are `"on"`, `"off"` or explicit null to inherit. Nested model identifiers keep the full suffix. | `cc_discovery.rs`, `catalog_aliases.rs`, `tests/cases/cc_discovery.rs` |
| `src/app/api/v1/models/catalogPaidFilter.ts`, `src/shared/utils/payloadFreeEvidence.ts` and legacy model configuration | Global settings `hide_paid_models`, `hide_auto_combos`, `blocked_providers` curate the public listing before variant generation. Explicit operator combos stay selectable. ACLs still govern calls. Catalog pricing evidence is separate from billing. Import matching settings before importing keys. | `catalog_visibility.rs`, `legacy_keys.rs`, `legacy_settings.rs`, `legacy_models.rs` |
| `open-sse/services/{fusion,pipeline}.ts`, provider execution and reasoning recovery | Learn provider limits at the affected execution step. Protect partial output, already reported usage and tool calls from replay. Preserve signed envelopes. | `learned_capabilities.rs` and `tests/cases/learning_internal.rs` |
| `open-sse/handlers/responseSanitizer.ts`, `open-sse/utils/textualToolCall.ts` | Claude to Chat JSON promotes a complete explicit call for a declared client function only. Plain text, ambiguous examples, disabled tools and existing structured calls stay untouched. Native Messages is preserved. | `translation/textual_tools.rs`, `claude_textual_tools` |
| `open-sse/services/antigravityIdentity.ts` | Session identity uses the primary email first, then legacy provider-specific email or account ID. The adopted secondary identity is a digest in encrypted metadata. | `antigravity_translation.rs`, `legacy_providers.rs` |
| `src/app/api/agent-skills` | The admin can GET the list, `/coverage`, `/{id}` and `/{id}/raw`. REST and MCP share the same 55 packaged documents. | `mcp_agent_api.rs`, `mcp_agent_documents.rs`, `mcp_agent_catalog_http_uses_bundled_skills` |
| `open-sse/mcp-server/tools/localCorpusTools.ts`, `src/lib/localCorpus/` | The three tools expose status, search and bounded line reads. Client keys require management permission and `read:local-corpus` even when generic scope enforcement is off. | `mcp_local_corpus.rs`, `mcp_local_corpus_http_rejects_path_and_scope_overrides` |

## Local corpus

Leave `RED_ROUTER_LOCAL_CORPUS_ROOT` unset to keep the corpus disabled. If needed, set it to an absolute, dedicated, operator-controlled directory without secrets. Do not grant write access to clients or untrusted contributors. Windows reparse points are rejected. Windows hard links require operator control of the directory. Never point this at a home directory, workspace root or volume root. The service indexes up to 5,000 text files, 1 MiB each and 64 MiB total. Search returns at most 20 snippets. Reads use an indexed relative name with at most 400 lines. Audit output omits the contents.

## Reproducing checks

Use the [legacy oracle setup](../../scripts/legacy-oracle/README.md) and run `node scripts/legacy-oracle/run-oracle.mjs radar-auxiliary claude-textual-tools catalog-feature-flags` at the repository root. Run one local Cargo invocation with `--locked -j 2` under `rust/red-routerd`, including the library and the control plane, storage and legacy suites. Use up to two test workers. Use an isolated empty database for each ignored remote test with `RED_ROUTER_TEST_DISPOSABLE=1` and exactly one of `RED_ROUTER_TEST_POSTGRES_URL` or `RED_ROUTER_TEST_REDDB_URL`. Use authenticated TLS with a trusted CA for RedDB.

## Local evidence on 2026-12-12

The Windows MSVC test build used Rust 1.100.1, the locked dependency graph and Cargo `-j 2`. The local harness allowed up to two test threads per suite. An isolated database run and the main test suite overlapped for part of the run. No public provider, Radar feed or production database was used. The selected cases produced 337 passing executions after correcting the auxiliary feed test harness to add unknown fields to their parent object. The count excludes superseded runs.

| Local suite | Passed |
| --- | ---: |
| Selected library tests, including the TypeScript comparison | 261 |
| Legacy settings, cutover, preflight, keys and provider adoption | 44 |
| Control plane HTTP and SQLite storage | 21 |
| PostgreSQL 17, isolated server for each test | 6 |
| RedDB 1.54.0 over authenticated RedWire TLS, isolated server for each test | 5 |

The two server suites ran the same five cases. They covered `remote_radar_import`, `remote_radar_sync_and_local_state`, `remote_dashboard_cc_discovery`, `remote_model_parity_param_filters_and_local_radar_state` and `remote_mcp_audit_and_restart`. The sixth PostgreSQL case was `postgres_usage_reader_and_outbox_commit`. The counts refer to executions, including the same scenario on different engines.

A separate executable check exercised the offline Radar command on a disposable SQLite source. It checked missing confirmation, a source equal to the destination, a successful transfer, persisted opt-in and tombstone state, and refusal to overwrite an existing destination. The MSVC linker emitted LNK4099 for missing OpenSSL debug symbols. The build and tests completed. The full repository suite and browser flows were outside this run.

## Remaining boundaries

- Compare `configuredOnly=true` for providers without credentials and their aliases. Verify provider-specific pricing data beyond the covered evidence.
- Check model limits outside the supported provider specifications, usage presentation for streaming and cached results, and specialized transports such as Codex WebSocket and compaction.
- RTK retention and mining, Notion, Obsidian and the disk-writing skill generator are outside this implementation. Bundled skills are read-only.
- The [open work list](RUSTIFY_OPEN_WORK.md) and explicit legacy refusal cases still apply. API tests here do not establish dashboard coverage or live upstream behavior.
