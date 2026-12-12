# Radar, catalog configuration and adaptive requests

This pass starts at `4b6381f7` in RedRouter. The TypeScript modules in the same tree are the behavioral references. The Rust daemon owns requests and all persistent writes. Its three remote and standalone test targets are SQLite, PostgreSQL and RedDB 1.54.0 over authenticated RedWire TLS.

## Radar catalog

An instance administrator can enable `RADAR_ENABLED` and use the following routes. Responses exclude the supporter credential. The MCP tool `omniroute_radar_catalog` remains read-only and projects a subset of the management API result.

| Route | Methods | Behavior |
| --- | --- | --- |
| `/api/radar/settings` | GET, POST | Read opt-in and key status, opt in or out, replace or clear an encrypted supporter key |
| `/api/radar/sync` | POST | Request a catalog refresh with an empty body or `{}` |
| `/api/radar/status` | GET | Read local cache metadata without triggering network activity |
| `/api/radar/catalog` | GET | Return the bundled baseline or the verified feed merged with that baseline |
| `/api/radar/local-model-state` | GET, PATCH, PUT, DELETE | List changes, edit a name or enabled bit, hide or restore, clear editable fields |
| `/api/radar/referrals` | GET | Read the last verified referral lists |
| `/api/radar/offers`, `/api/radar/intel` | GET | Read the corresponding verified cache and metadata |
| `/api/radar/offers/sync`, `/api/radar/intel/sync` | POST | Refresh one auxiliary channel |
| `/api/radar/sync-all` | POST | Refresh the catalog, referrals, offers and intel independently |

The daemon checks freshness at startup and hourly. A missing, invalid or day-old cache is eligible for download only with explicit opt-in and the feature enabled. The source is `RADAR_FEED_URL` with `/v1/catalog/latest` appended. The default is the legacy service. The downloader restricts network destinations and redirects. For offline tests, use a literal loopback address on an instance that permits private upstreams.

The verifier checks the original bytes against the pinned Ed25519 public key or the operator's `RADAR_FEED_PUBKEY` override (SPKI PEM or base64 DER). A bad signature, invalid payload or disallowed rollback leaves the last accepted record intact. The signed bytes and signature are checked again when loading the cache. The served tier comes from the response header. A live-to-community downgrade is a deliberate exception to the version floor. Cache publication checks the current settings generation within a transaction. Changing the key invalidates old content and prevents a late download for the previous key from replacing it.

Local state is separate from the signed payload. PATCH accepts `provider`, `modelId` and at least one of `displayName` or `enabled`. Omitted fields survive. Null clears an individual field. PUT applies `tombstoned` independently. DELETE takes the two identity fields as query parameters and retains any tombstone. Changes apply during a verified merge, including to baseline-only entries. As in the TypeScript catalog accessor, the no-cache fallback returns the untouched baseline. An explicit feed disable always wins over a local enable. No local model state is sent upstream.

### Offline transfer of Radar settings

Stop both servers and back up the source before cutover. The SQLite `migrate-legacy --offline-confirmed` workflow includes Radar. For a separate transfer, use `red-routerd import-legacy-radar --offline-confirmed` on an empty Radar destination. The daemon reads the following environment variables.

| Name | Value |
| --- | --- |
| `RED_ROUTER_PRODUCT_DB_PATH` | Path to the old SQLite file, opened read-only |
| `RED_ROUTER_DB_BACKEND` | `sqlite`, `postgres` or `reddb-remote` |
| `RED_ROUTER_DATABASE_URL` | URL for a distinct destination, using an absolute file URL for SQLite |
| `STORAGE_ENCRYPTION_KEY` | Destination storage key |
| `RED_ROUTER_LEGACY_STORAGE_ENCRYPTION_KEY` | Source storage key if it differs, for the separate transfer only |

The importer reads opt-in, supporter key, overrides and hidden models in one snapshot. It validates identities and timestamps, rejects duplicate normalized identities and re-encrypts the credential using the destination key. A default opt-out seed with no key needs no settings record. A populated Radar destination rejects nonempty imports. The report contains only flags and counts. A rejected import writes no Radar records.

Feed caches are deliberately omitted. After restart, check `GET /api/radar/settings`, `GET /api/radar/local-model-state` and `GET /api/radar/status`. A refresh still requires opt-in and the enabled feature. Inspect each channel after `POST /api/radar/sync-all` because a failure on one channel does not establish the result of another.

## Model configuration

The authenticated `/api/settings/feature-flags` GET, PUT and DELETE handlers manage the six supported keys below. PUT accepts an object such as `{"key":"MODELS_CATALOG_PREFIX_MODE","value":"alias"}`. A persisted override normally wins over a nonempty environment value and then the default. The Claude Code mirror setting keeps its special environment precedence.

| Key | Effect |
| --- | --- |
| `MODEL_CATALOG_INCLUDE_NAMES` | Include display names in model listings |
| `MODELS_CATALOG_PREFIX_MODE` | Select dual, canonical or alias prefixes, with request-level prefix selection |
| `NO_THINKING_ALIAS_ENABLED` | Gate no-thinking aliases in listings and routing |
| `OMNIROUTE_DISABLE_THINKING_LEVEL_VARIANTS` | Suppress synthetic effort tiers |
| `EXPOSE_CC_DISCOVERY_ALIASES` | Gate discovery mirrors, subject to per-provider and per-model settings |
| `RADAR_ENABLED` | Gate Radar management, catalog access and synchronization |

The no-thinking gate follows the documented flag contract. The historical chat handler could still dispatch a hidden alias. A disabled gate now rejects that alias. A key that merely hides the variants retains dispatch permission. The offline importer maps supported `feature_flags`, `ccDiscoveryAliases` and `provider_param_filters` records. It still refuses unknown configured features.

## Learning and replay limits

The standard conversational HTTP path adapts the outbound JSON before anything reaches the client. A recognized HTTP 400 or 422 effort rejection can narrow the available effort tiers. A 400 thinking-budget error can lower a nested budget. A correction gets one retry per category. Optional opaque probes use `OMNIROUTE_REASONING_EFFORT_PROBE_PROVIDERS` and record a result only after success. The memory is bounded to 4,096 tenant, provider, connection and model combinations and resets on restart. Model listings respect observed limits for permitted accounts. Internal fusion and pipeline executors, signed bodies and special transports still need independent coverage.

Administrators can GET, PUT and DELETE `/api/providers/{id}/param-filters`, using a provider name or `__global__` for global learning consent. PUT replaces that provider's rules. For example, `{"autoLearn":true,"block":["seed"],"models":{"example":{"allow":["seed"]}}}` strips seed except on the named model. Model rules take priority over provider rules. An allow rule cannot introduce an absent field.

Persistent learning is off by default. An explicit unsupported or deprecated parameter in a 400 can trigger one retry when the field was sent, is removable and learning remains enabled under the storage lock. The learned rule records the field name for that tenant, provider and model. The legacy management shape includes the default tenant's learned fields. Core prompt, tool and transport fields are protected from automatic removal. Explicit operator rules remain separate. The router uses a memory snapshot for inference and checks stored revisions to propagate changes across instances.

## Local results on 2026-12-12

The Windows validation used Rust 1.100.1, a locked unoptimized test build, two Cargo jobs and cached OpenSSL. The linker reported missing OpenSSL debug symbols. All three oracles regenerated byte for byte. Rustfmt checked 29 changed Rust files. Selected runs passed 391 times across 379 distinct test names, counting the same case against two databases only once in the latter number.

| Case | SQLite | PostgreSQL 17.12 | RedDB 1.54.0 |
| --- | --- | --- | --- |
| Signed catalog, last good cache after reopen, local state, invalid signature and obsolete writes | Passed | Passed | Passed |
| Administrative settings, parameter rejection, retry, learned filter observed by another router and Radar edits | Passed | Passed | Passed |
| MCP audit after restart | Passed | Passed | Passed |

The RedDB executable matched the [recorded SHA-256](REMOTE_BACKEND_PARITY_AUDIT.md#reddb-1540-2026-12-12). The first disposable server used environment-only credentials and refused the SCRAM proof. A fresh vault with explicit first-boot administrator provisioning and a temporary password file passed the positive and negative authentication checks. Both application tests then passed unchanged. All upstream inference and feed traffic used loopback mocks. The two-router check used two control planes on a shared database. It did not cover failover, real providers, or a full day of scheduled operation.

Rustify used a focused source graph with the pre-existing index. The scoped check returned 92 indexed modules, zero errors and zero warnings. Of 36 newly tracked files, six were marked ported for public key handling, signature verification, supporter-key checks, learned effort, learned thinking budgets and parameter filter storage. The other entries remain in progress where only part of a module or its dependencies was carried over. The index measures source mapping separately from the HTTP contracts above.

## Local reproduction

Regenerate fixtures with `node scripts/legacy-oracle/run-oracle.mjs model-parity catalog-feature-flags learned-capabilities`. From `rust/red-routerd`, build with `cargo test --locked -j 2 --lib --test control_plane --test legacy_settings --test storage --no-run`. The tests use local upstreams and ephemeral signer keys. Follow the [disposable database procedure](REMOTE_BACKEND_PARITY_AUDIT.md#reddb-1540-2026-12-12) for each ignored test. Run `remote_radar_sync_and_local_state` in the library and `remote_model_parity_param_filters_and_local_radar_state` in the control-plane suite with a fresh database each time.
