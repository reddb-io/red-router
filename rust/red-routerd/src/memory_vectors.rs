//! Memory embeddings and the vector retrieval tiers.
//!
//! Sources: legacy `src/lib/memory/vectorStore.ts`, `embedding/remote.ts`,
//! the semantic and hybrid branches of `retrieveMemories` and
//! `retrievePreview` in `retrieval.ts`, and `src/app/api/memory/retrieve-preview/route.ts`.
//!
//! Without sqlite-vec or another dependency: each memory's vector is a row of
//! `redrouter_memory_vectors` on the SQLite memory store (little-endian f32,
//! base64), tagged with the embeddings model that produced it, and a search
//! ranks a key's vectors by brute-force L2 distance like the legacy `vec0`
//! table (score `1 / (1 + distance)`). The hybrid tier fuses the vector and
//! full-text ranks by Reciprocal Rank Fusion with the legacy `k = 60`.
//!
//! Embeddings run through the daemon's own `/v1/embeddings` path as the
//! memory's client key (the configured `embeddingProviderModel` is a model
//! or combo that key addresses), so its routing, policy and accounting
//! apply. A memory is embedded lazily: a retrieval embeds the query on the
//! request path and indexes the key's unindexed memories in the background
//! (the preview indexes them first). A content change or a model change
//! leaves a memory unindexed until then; deleting a memory deletes its
//! vector.
//!
//! Deliberate differences: vector hits honour expiry and the retention
//! window like the keyword tier (the legacy vector queries did not), a
//! vector search that finds nothing falls back to the keyword tier (lazy
//! indexing has not caught up yet), and a preview without `apiKeyId` stays
//! on the keyword tier, as embeddings need a client key to run as.
use super::memories::{self, Memory};
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use sqlx::AnyPool;
use tower::ServiceExt;

pub(crate) const CREATE: &str = "CREATE TABLE IF NOT EXISTS redrouter_memory_vectors (memory_id TEXT PRIMARY KEY, model TEXT NOT NULL, dimensions BIGINT NOT NULL, vector TEXT NOT NULL)";
/// A deleted memory's vector goes with it.
pub(crate) const CREATE_DELETE: &str = "CREATE TRIGGER IF NOT EXISTS redrouter_memory_vectors_ad AFTER DELETE ON redrouter_memories BEGIN DELETE FROM redrouter_memory_vectors WHERE memory_id = old.id; END";
/// A changed content invalidates its vector.
pub(crate) const CREATE_UPDATE: &str = "CREATE TRIGGER IF NOT EXISTS redrouter_memory_vectors_au AFTER UPDATE ON redrouter_memories WHEN old.content IS NOT new.content BEGIN DELETE FROM redrouter_memory_vectors WHERE memory_id = old.id; END";

/// Legacy `embedRemote` clips the input to 20 000 UTF-16 units.
const MAX_EMBED_UNITS: usize = 20_000;
/// Legacy `TOP_K_DEFAULT` and the retrieval limit.
const TOP_K: usize = 100;
/// Legacy `MEMORY_RRF_K` default.
const RRF_K: f64 = 60.0;
/// Memories one background pass embeds.
const INDEX_BATCH: i64 = 16;
const EMBED_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const MAX_DIMENSIONS: usize = 16_384;
const ACTIVE: &str = "(m.expires_at IS NULL OR datetime(m.expires_at) > datetime('now'))";

fn clip(text: &str) -> String {
    if text.len() <= MAX_EMBED_UNITS {
        return text.to_owned();
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= MAX_EMBED_UNITS {
        return text.to_owned();
    }
    String::from_utf16_lossy(&units[..MAX_EMBED_UNITS])
}

/// The first embedding of an OpenAI-format answer (`data[0].embedding`).
pub(crate) fn parse_embedding(body: &Value) -> Result<Vec<f32>, &'static str> {
    const SHAPE: &str = "Unexpected embedding response shape: missing data[0].embedding";
    let values = body
        .get("data")
        .and_then(Value::as_array)
        .and_then(|data| data.first())
        .and_then(|first| first.get("embedding"))
        .and_then(Value::as_array)
        .ok_or(SHAPE)?;
    if values.is_empty() || values.len() > MAX_DIMENSIONS {
        return Err(SHAPE);
    }
    values
        .iter()
        .map(|value| {
            value
                .as_f64()
                .filter(|number| number.is_finite())
                .map(|number| number as f32)
                .ok_or(SHAPE)
        })
        .collect()
}

/// Legacy `embedRemote` for one text, through the daemon's embeddings path
/// as the memory's client key.
pub(crate) async fn embed(
    state: &ProxyState,
    api_key_id: &str,
    model: &str,
    text: &str,
) -> Result<Vec<f32>, String> {
    let body = json!({"model": model, "input": clip(text)});
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/embeddings")
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .map_err(|error| error.to_string())?;
    // The in-process principal: no HTTP client can set it.
    request
        .extensions_mut()
        .insert(super::batches_api::BatchPrincipal(Arc::from(api_key_id)));
    let response =
        match tokio::time::timeout(EMBED_TIMEOUT, crate::router(state.clone()).oneshot(request))
            .await
        {
            Ok(Ok(response)) => response,
            Ok(Err(never)) => match never {},
            Err(_) => return Err("Embedding request timed out".to_owned()),
        };
    let status = response.status();
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 | 403 => format!("Embedding provider returned {}", status.as_u16()),
            429 => "Embedding provider returned 429 (rate limited)".to_owned(),
            code => format!("Embedding provider returned HTTP {code}"),
        });
    }
    let bytes = to_bytes(response.into_body(), 64 * 1024 * 1024)
        .await
        .map_err(|_| "Failed to read embedding response".to_owned())?;
    let body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| "Failed to parse embedding response".to_owned())?;
    parse_embedding(&body).map_err(str::to_owned)
}

fn encode_vector(vector: &[f32]) -> String {
    let bytes: Vec<u8> = vector
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    STANDARD.encode(bytes)
}

fn decode_vector(raw: &str, dimensions: usize) -> Option<Vec<f32>> {
    let bytes = STANDARD.decode(raw).ok()?;
    if bytes.len() != dimensions * 4 {
        return None;
    }
    Some(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect(),
    )
}

/// The `vec0` default metric.
pub(crate) fn l2_distance(left: &[f32], right: &[f32]) -> f64 {
    left.iter()
        .zip(right)
        .map(|(a, b)| {
            let delta = f64::from(*a) - f64::from(*b);
            delta * delta
        })
        .sum::<f64>()
        .sqrt()
}

/// Store a memory's vector, unless its content changed since it was read.
pub(crate) async fn store(
    pool: &AnyPool,
    memory_id: &str,
    content: &str,
    model: &str,
    vector: &[f32],
) -> Result<(), &'static str> {
    sqlx::query(
        "INSERT INTO redrouter_memory_vectors (memory_id, model, dimensions, vector) SELECT ?, ?, ?, ? WHERE EXISTS (SELECT 1 FROM redrouter_memories WHERE id = ? AND content = ?) ON CONFLICT (memory_id) DO UPDATE SET model = excluded.model, dimensions = excluded.dimensions, vector = excluded.vector",
    )
    .bind(memory_id)
    .bind(model)
    .bind(vector.len() as i64)
    .bind(encode_vector(vector))
    .bind(memory_id)
    .bind(content)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(|_| "cannot write memory vector")
}

/// The key's newest active memories without a vector of `model`.
pub(crate) async fn unindexed(
    pool: &AnyPool,
    api_key_id: &str,
    model: &str,
    limit: i64,
) -> Result<Vec<(String, String)>, &'static str> {
    let sql = format!(
        "SELECT m.id, m.content FROM redrouter_memories m LEFT JOIN redrouter_memory_vectors v ON v.memory_id = m.id AND v.model = ? WHERE m.api_key_id = ? AND v.memory_id IS NULL AND {ACTIVE} ORDER BY m.created_at DESC LIMIT ?"
    );
    let rows = sqlx::query(&sql)
        .bind(model)
        .bind(api_key_id)
        .bind(limit)
        .fetch_all(pool)
        .await
        .map_err(|_| "cannot read memories")?;
    rows.iter()
        .map(|row| -> Result<(String, String), &'static str> {
            Ok((
                row.try_get("id").map_err(|_| "cannot read memories")?,
                row.try_get("content").map_err(|_| "cannot read memories")?,
            ))
        })
        .collect()
}

/// Embed and store up to `limit` of the key's unindexed memories; the
/// number indexed. Stops at the first embedding failure.
pub(crate) async fn index_key(
    state: &ProxyState,
    pool: &AnyPool,
    api_key_id: &str,
    model: &str,
    limit: i64,
) -> Result<usize, String> {
    let mut indexed = 0;
    for (id, content) in unindexed(pool, api_key_id, model, limit).await? {
        let vector = embed(state, api_key_id, model, &content).await?;
        store(pool, &id, &content, model, &vector).await?;
        indexed += 1;
    }
    Ok(indexed)
}

/// The keys a background pass is indexing, so concurrent requests of one
/// key never embed the same memories twice.
static INDEXING: std::sync::LazyLock<StdMutex<HashSet<String>>> =
    std::sync::LazyLock::new(|| StdMutex::new(HashSet::new()));

/// Index the key's unindexed memories off the request path.
fn index_in_background(state: &ProxyState, api_key_id: &str, model: &str) {
    let claimed = INDEXING
        .lock()
        .is_ok_and(|mut keys| keys.insert(api_key_id.to_owned()));
    if !claimed {
        return;
    }
    let (state, api_key_id, model) = (state.clone(), api_key_id.to_owned(), model.to_owned());
    tokio::spawn(async move {
        if let Some(control) = state.control_plane.clone() {
            if let Ok(pool) = control.memory_pool().await {
                if let Err(error) = index_key(&state, pool, &api_key_id, &model, INDEX_BATCH).await
                {
                    eprintln!("Rust memory indexing skipped: {error}");
                }
            }
        }
        if let Ok(mut keys) = INDEXING.lock() {
            keys.remove(&api_key_id);
        }
    });
}

/// The nearest memories of a key (or of every key) with a vector of the
/// query's model and width, by L2 distance; the retention cutoff applies
/// when given.
pub(crate) async fn nearest(
    pool: &AnyPool,
    api_key_id: Option<&str>,
    model: &str,
    query: &[f32],
    cutoff: Option<&str>,
    limit: usize,
) -> Result<Vec<(String, f64)>, &'static str> {
    let mut sql = format!(
        "SELECT v.memory_id, v.vector FROM redrouter_memory_vectors v JOIN redrouter_memories m ON m.id = v.memory_id WHERE v.model = ? AND v.dimensions = ? AND {ACTIVE}"
    );
    if api_key_id.is_some() {
        sql.push_str(" AND m.api_key_id = ?");
    }
    if cutoff.is_some() {
        sql.push_str(" AND datetime(m.created_at) >= datetime(?)");
    }
    let mut statement = sqlx::query(&sql).bind(model).bind(query.len() as i64);
    if let Some(key) = api_key_id {
        statement = statement.bind(key);
    }
    if let Some(cutoff) = cutoff {
        statement = statement.bind(cutoff);
    }
    let rows = statement
        .fetch_all(pool)
        .await
        .map_err(|_| "cannot read memory vectors")?;
    let mut hits = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row
            .try_get("memory_id")
            .map_err(|_| "cannot read memory vectors")?;
        let raw: String = row
            .try_get("vector")
            .map_err(|_| "cannot read memory vectors")?;
        if let Some(vector) = decode_vector(&raw, query.len()) {
            hits.push((id, l2_distance(query, &vector)));
        }
    }
    hits.sort_by(|left, right| {
        left.1
            .total_cmp(&right.1)
            .then_with(|| left.0.cmp(&right.0))
    });
    hits.truncate(limit);
    Ok(hits)
}

/// Full-text matches by FTS5 rank (`ORDER BY rank`), with the rank.
pub(crate) async fn fts_ranks(
    pool: &AnyPool,
    api_key_id: Option<&str>,
    query: &str,
    cutoff: Option<&str>,
    limit: usize,
) -> Vec<(String, f64)> {
    let matched = crate::memory::sanitize_fts5_query(query);
    if matched.is_empty() {
        return Vec::new();
    }
    let mut sql = format!(
        "SELECT m.id, f.rank AS rank FROM redrouter_memories m JOIN redrouter_memory_fts f ON m.seq = f.rowid WHERE f.redrouter_memory_fts MATCH ? AND {ACTIVE}"
    );
    if api_key_id.is_some() {
        sql.push_str(" AND m.api_key_id = ?");
    }
    if cutoff.is_some() {
        sql.push_str(" AND datetime(m.created_at) >= datetime(?)");
    }
    sql.push_str(" ORDER BY f.rank LIMIT ?");
    let mut statement = sqlx::query(&sql).bind(matched);
    if let Some(key) = api_key_id {
        statement = statement.bind(key);
    }
    if let Some(cutoff) = cutoff {
        statement = statement.bind(cutoff);
    }
    match statement.bind(limit as i64).fetch_all(pool).await {
        Ok(rows) => rows
            .iter()
            .filter_map(|row| {
                Some((
                    row.try_get::<String, _>("id").ok()?,
                    row.try_get::<f64, _>("rank").ok()?,
                ))
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// One ranked hit of a vector tier.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hit {
    pub(crate) id: String,
    pub(crate) score: f64,
    pub(crate) vec_score: Option<f64>,
    pub(crate) fts_score: Option<f64>,
}

/// Legacy `searchVector`: by distance, scored `1 / (1 + distance)`.
pub(crate) fn semantic_hits(nearest: &[(String, f64)]) -> Vec<Hit> {
    nearest
        .iter()
        .map(|(id, distance)| {
            let score = 1.0 / (1.0 + distance);
            Hit {
                id: id.clone(),
                score,
                vec_score: Some(score),
                fts_score: None,
            }
        })
        .collect()
}

/// Legacy `searchHybrid`: the vector and full-text ranks fused by
/// Reciprocal Rank Fusion (`1 / (k + rank)` summed per memory), best first.
pub(crate) fn hybrid_hits(
    nearest: &[(String, f64)],
    fts: &[(String, f64)],
    limit: usize,
) -> Vec<Hit> {
    let mut fused: Vec<Hit> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut add = |id: &str, rank: usize, vec_distance: Option<f64>, fts_score: Option<f64>| {
        let contribution = 1.0 / (RRF_K + rank as f64);
        let slot = *index.entry(id.to_owned()).or_insert_with(|| {
            fused.push(Hit {
                id: id.to_owned(),
                score: 0.0,
                vec_score: None,
                fts_score: None,
            });
            fused.len() - 1
        });
        let hit = &mut fused[slot];
        hit.score += contribution;
        if let Some(distance) = vec_distance {
            hit.vec_score = Some(1.0 / (1.0 + distance));
        }
        if fts_score.is_some() {
            hit.fts_score = fts_score;
        }
    };
    for (rank, (id, distance)) in nearest.iter().enumerate() {
        add(id, rank + 1, Some(*distance), None);
    }
    for (rank, (id, score)) in fts.iter().enumerate() {
        add(id, rank + 1, None, Some(*score));
    }
    fused.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| left.id.cmp(&right.id))
    });
    fused.truncate(limit);
    fused
}

fn retention_cutoff(retention_days: u32) -> Option<String> {
    if retention_days == 0 {
        return None;
    }
    memories::iso(memories::now_ms() - i64::from(retention_days) * 24 * 60 * 60 * 1_000)
}

/// The semantic or hybrid tier of one chat request (legacy
/// `retrieveMemoriesInternal`): `None` falls back to the keyword tier (no
/// embeddings model, no query, the recency strategy, an embedding failure,
/// or no indexed memory found yet).
pub(crate) async fn retrieve(
    state: &ProxyState,
    pool: &AnyPool,
    api_key_id: &str,
    plan: &crate::memory::RetrievalPlan,
    model: Option<&str>,
) -> Option<Vec<Memory>> {
    use crate::memory::Retrieval;
    let (model, query) = (model?, plan.query.as_deref()?);
    if plan.retrieval == Retrieval::Exact {
        return None;
    }
    index_in_background(state, api_key_id, model);
    let vector = match embed(state, api_key_id, model, query).await {
        Ok(vector) => vector,
        Err(error) => {
            eprintln!("Rust memory embedding failed: {error}");
            return None;
        }
    };
    let cutoff = retention_cutoff(plan.retention_days);
    let near = nearest(
        pool,
        Some(api_key_id),
        model,
        &vector,
        cutoff.as_deref(),
        TOP_K,
    )
    .await
    .ok()?;
    if near.is_empty() {
        return None;
    }
    let hits = if plan.retrieval == Retrieval::Semantic {
        semantic_hits(&near)
    } else {
        let fts = fts_ranks(pool, Some(api_key_id), query, cutoff.as_deref(), TOP_K).await;
        hybrid_hits(&near, &fts, TOP_K)
    };
    let ids: Vec<String> = hits.into_iter().map(|hit| hit.id).collect();
    let found = memories::by_ids(pool, &ids).await.ok()?;
    let budget = plan.budget();
    let mut used = 0;
    let mut selected = Vec::new();
    for memory in found {
        let tokens = crate::memory::estimate_tokens(&memory.content);
        if used + tokens > budget {
            if selected.is_empty() {
                selected.push(memory);
            }
            break;
        }
        used += tokens;
        selected.push(memory);
    }
    Some(selected)
}

/// `POST /api/memory/retrieve-preview` input (legacy `RetrievePreviewSchema`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PreviewInput {
    query: String,
    #[serde(default = "default_strategy")]
    strategy: String,
    #[serde(default = "default_max_tokens")]
    max_tokens: i64,
    #[serde(default)]
    api_key_id: Option<String>,
    #[serde(default = "default_limit")]
    limit: i64,
}

fn default_strategy() -> String {
    "hybrid".to_owned()
}

fn default_max_tokens() -> i64 {
    2_000
}

fn default_limit() -> i64 {
    20
}

fn preview_item(memory: &Memory, score: f64, tier: &str, hit: Option<&Hit>) -> Value {
    json!({
        "id": memory.id,
        "type": memory.memory_type,
        "key": memory.key.clone().unwrap_or_default(),
        "content": memory.content,
        "score": score,
        "tokens": crate::memory::estimate_tokens(&memory.content),
        "tier": tier,
        "vecScore": hit.and_then(|hit| hit.vec_score),
        "ftsScore": hit.and_then(|hit| hit.fts_score),
    })
}

fn invalid_preview(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"message": "Invalid request", "details": [{"field": "body", "message": message}]})),
    )
        .into_response()
}

/// Legacy `retrievePreview`: a dry run of the retrieval for a key (or for
/// every key without `apiKeyId`), with the tier each memory came from and
/// how the embedding source resolved. Nothing is injected or counted as an
/// access.
pub async fn retrieve_preview(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(control) = state.control_plane.clone() else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    let Ok(input) = serde_json::from_slice::<PreviewInput>(&body) else {
        return invalid_preview("Invalid preview request");
    };
    if input.query.is_empty()
        || !matches!(input.strategy.as_str(), "exact" | "semantic" | "hybrid")
        || !(1..=16_000).contains(&input.max_tokens)
        || !(1..=100).contains(&input.limit)
    {
        return invalid_preview("Invalid preview request");
    }
    let pool = match control.memory_pool().await {
        Ok(pool) => pool,
        Err(_) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error": {"message": "Memories require the SQLite store"}})),
            )
                .into_response()
        }
    };
    let settings = control.memory_settings().await;
    let model = settings.embedding_provider_model.clone();
    let key = input.api_key_id.as_deref().filter(|key| !key.is_empty());
    let limit = input.limit as usize;
    let max_tokens = input.max_tokens as usize;
    let mut fallback: Option<String> = None;
    let mut items: Vec<Value> = Vec::new();
    let mut total = 0;
    let mut push =
        |items: &mut Vec<Value>, memory: &Memory, score: f64, tier: &str, hit: Option<&Hit>| {
            if items.len() >= limit {
                return false;
            }
            let tokens = crate::memory::estimate_tokens(&memory.content);
            if total + tokens > max_tokens && !items.is_empty() {
                return false;
            }
            items.push(preview_item(memory, score, tier, hit));
            total += tokens;
            true
        };
    let mut vector_served = false;
    if input.strategy != "exact" {
        match (model.as_deref(), key) {
            (None, _) => {
                fallback = Some("no_key: embeddingProviderModel not configured".to_owned())
            }
            (Some(_), None) => {
                fallback = Some(
                    "embeddings run as a client key; pass apiKeyId for the vector tiers".to_owned(),
                )
            }
            (Some(model), Some(key)) => {
                if let Err(error) = index_key(&state, pool, key, model, 32).await {
                    eprintln!("Rust memory indexing skipped: {error}");
                }
                match embed(&state, key, model, &input.query).await {
                    Err(error) => fallback = Some(error),
                    Ok(vector) => match nearest(pool, Some(key), model, &vector, None, limit).await
                    {
                        Err(error) => fallback = Some(error.to_owned()),
                        Ok(near) => {
                            let (hits, tier) = if input.strategy == "semantic" {
                                (semantic_hits(&near), "vector")
                            } else {
                                let fts =
                                    fts_ranks(pool, Some(key), &input.query, None, limit).await;
                                (hybrid_hits(&near, &fts, limit), "hybrid-rrf")
                            };
                            let ids: Vec<String> = hits.iter().map(|hit| hit.id.clone()).collect();
                            match memories::by_ids(pool, &ids).await {
                                Ok(found) => {
                                    vector_served = true;
                                    fallback = None;
                                    for memory in &found {
                                        let hit = hits.iter().find(|hit| hit.id == memory.id);
                                        let score = hit.map_or(0.0, |hit| hit.score);
                                        if !push(&mut items, memory, score, tier, hit) {
                                            break;
                                        }
                                    }
                                }
                                Err(error) => fallback = Some(error.to_owned()),
                            }
                        }
                    },
                }
            }
        }
    }
    if !vector_served {
        let found =
            match memories::preview_rows(pool, key, &input.query, input.strategy != "exact", limit)
                .await
            {
                Ok(found) => found,
                Err(error) => return api_error(StatusCode::SERVICE_UNAVAILABLE, error),
            };
        for memory in &found {
            let score = crate::memory::relevance_score(
                &memory.content,
                memory.key.as_deref().unwrap_or(""),
                &memories::parse_metadata(memory.metadata.as_deref()).to_string(),
                &input.query,
            ) as f64;
            if !push(&mut items, memory, score, "fts5", None) {
                break;
            }
        }
    }
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "memories": items,
            "resolution": {
                "embeddingSource": model.as_ref().map(|_| "remote"),
                "embeddingModel": model,
                "vectorStore": "sqlite",
                "strategyUsed": input.strategy,
                "rerankApplied": false,
                "fallbackReason": fallback,
            },
            "totalTokensUsed": total,
            "budgetMaxTokens": input.max_tokens,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> AnyPool {
        let database =
            crate::storage::Database::connect(crate::storage::Backend::Sqlite, "sqlite::memory:")
                .await
                .unwrap();
        database.sql_pool().unwrap().clone()
    }

    async fn remember(pool: &AnyPool, key: &str, content: &str) -> Memory {
        memories::create(
            pool,
            memories::NewMemory {
                api_key_id: "k1".into(),
                session_id: "s1".into(),
                memory_type: "factual".into(),
                key: key.into(),
                content: content.into(),
                metadata: serde_json::Map::new(),
                expires_at: None,
            },
        )
        .await
        .unwrap()
    }

    #[test]
    fn embeddings_parse_and_round_trip() {
        let body = json!({"data": [{"embedding": [0.5, -1.0, 2.0], "index": 0}]});
        let vector = parse_embedding(&body).unwrap();
        assert_eq!(vector, [0.5, -1.0, 2.0]);
        assert_eq!(decode_vector(&encode_vector(&vector), 3).unwrap(), vector);
        assert!(decode_vector(&encode_vector(&vector), 4).is_none());
        assert!(parse_embedding(&json!({"data": []})).is_err());
        assert!(parse_embedding(&json!({"data": [{"embedding": ["x"]}]})).is_err());
        assert_eq!(clip(&"a".repeat(20_001)).len(), 20_000);
    }

    #[test]
    fn hybrid_fuses_ranks_like_the_legacy_rrf() {
        let near = vec![("a".to_owned(), 0.0), ("b".to_owned(), 1.0)];
        let fts = vec![("b".to_owned(), -2.5), ("c".to_owned(), -1.0)];
        let hits = hybrid_hits(&near, &fts, 10);
        // b: 1/(60+2) + 1/(60+1); a: 1/(60+1); c: 1/(60+2).
        assert_eq!(
            hits.iter().map(|hit| hit.id.as_str()).collect::<Vec<_>>(),
            ["b", "a", "c"]
        );
        assert!((hits[0].score - (1.0 / 62.0 + 1.0 / 61.0)).abs() < 1e-12);
        assert_eq!(hits[0].vec_score, Some(0.5));
        assert_eq!(hits[0].fts_score, Some(-2.5));
        assert_eq!(hits[2].vec_score, None);
        assert_eq!(hybrid_hits(&near, &fts, 1).len(), 1);
        let semantic = semantic_hits(&near);
        assert!((semantic[1].score - 0.5).abs() < 1e-12);
    }

    #[tokio::test]
    async fn vectors_rank_by_distance_and_follow_their_memory() {
        let pool = pool().await;
        let tea = remember(&pool, "tea", "likes green tea").await;
        let code = remember(&pool, "code", "writes rust").await;
        let pending = unindexed(&pool, "k1", "m", 10).await.unwrap();
        assert_eq!(pending.len(), 2);
        store(&pool, &tea.id, &tea.content, "m", &[1.0, 0.0])
            .await
            .unwrap();
        store(&pool, &code.id, &code.content, "m", &[0.0, 1.0])
            .await
            .unwrap();
        // A stale read never stores a vector for changed content.
        store(&pool, &code.id, "old content", "m", &[9.0, 9.0])
            .await
            .unwrap();
        let near = nearest(&pool, Some("k1"), "m", &[0.9, 0.1], None, 10)
            .await
            .unwrap();
        assert_eq!(near[0].0, tea.id);
        assert_eq!(near[1].0, code.id);
        assert!(near[0].1 < near[1].1);
        // Other keys, models and widths are not searched.
        assert!(nearest(&pool, Some("k2"), "m", &[1.0, 0.0], None, 10)
            .await
            .unwrap()
            .is_empty());
        assert!(nearest(&pool, Some("k1"), "other", &[1.0, 0.0], None, 10)
            .await
            .unwrap()
            .is_empty());
        assert!(nearest(&pool, Some("k1"), "m", &[1.0, 0.0, 0.0], None, 10)
            .await
            .unwrap()
            .is_empty());
        assert!(unindexed(&pool, "k1", "m", 10).await.unwrap().is_empty());
        assert_eq!(unindexed(&pool, "k1", "other", 10).await.unwrap().len(), 2);
        // Changing the content invalidates the vector; deleting drops it.
        remember(&pool, "tea", "likes black tea").await;
        assert_eq!(unindexed(&pool, "k1", "m", 10).await.unwrap().len(), 1);
        assert!(memories::delete(&pool, &code.id).await.unwrap());
        let near = nearest(&pool, Some("k1"), "m", &[0.0, 1.0], None, 10)
            .await
            .unwrap();
        assert!(near.is_empty());
        let ranks = fts_ranks(&pool, Some("k1"), "black tea", None, 10).await;
        assert_eq!(ranks.len(), 1);
        let found = memories::by_ids(&pool, &[ranks[0].0.clone()])
            .await
            .unwrap();
        assert_eq!(found[0].content, "likes black tea");
    }
}
