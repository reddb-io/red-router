//! Quota-exclusive keys and the virtual `qtSd/` models of the quota pools
//! (legacy `src/lib/quota/quotaKey.ts`, `quotaModelNaming.ts`,
//! `quotaCombos.ts`, the `validateQuotaAccess` gate of `apiKeyPolicy.ts` and
//! `open-sse/services/combo/quotaShareStrategy.ts`).
//!
//! A key whose `allowed_quotas` names pools may only use the models of those
//! pools' groups, `qtSd/<groupSlug>/<provider>/<model>`, and a `qtSd/` model
//! needs such a key (403 `QUOTA_ONLY` and `QUOTA_NOT_ALLOCATED`, legacy
//! messages). The legacy router minted one hidden combo per group, provider
//! and model whenever a pool changed; here the name is resolved when it is
//! requested, from the pools themselves, so nothing can drift: the members of
//! every pool of the group with that provider, as one combo route, ordered by
//! the legacy quota-share selection (saturated accounts and accounts at their
//! concurrency cap last, deficit round robin over the rest, then the less
//! loaded of the first two). A quota-exclusive key lists exactly those
//! models; no other key lists them, as the legacy combos were hidden.
//!
//! Narrower than the legacy: a virtual model is offered for every model the
//! key can discover from the pool's provider (the legacy registry, custom and
//! synced lists), and the account saturation gate reads the daemon's provider
//! quota (an exhausted session or weekly window, or a reached limit) instead
//! of the legacy Claude usage buckets.

use super::quota_pools::{get_group, get_pool, list_pools, PoolView};
use super::*;
use crate::storage::Database;
use crate::usage_store::{Dialect, Query as DbQuery, Session};

pub(crate) const CREATE_KEY_SCOPES: &str = "CREATE TABLE IF NOT EXISTS redrouter_quota_key_scopes (api_key_id TEXT PRIMARY KEY, pool_ids_json TEXT NOT NULL)";

const STORAGE: &str = "quota key scope storage unavailable";
/// Legacy `QUOTA_MODEL_PREFIX`.
pub(crate) const QUOTA_MODEL_PREFIX: &str = "qtSd/";
/// Legacy `MAX_DRR_COMBOS`.
const MAX_DRR_ROUTES: usize = 200;

// ---------------------------------------------------------------------------
// Names (legacy `quotaModelNaming.ts`)
// ---------------------------------------------------------------------------

/// Legacy `quotaGroupSlug`: lowercase letters and digits only, `pool` when
/// nothing is left.
pub(crate) fn group_slug(name: &str) -> String {
    let slug: String = name
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    if slug.is_empty() {
        "pool".to_owned()
    } else {
        slug
    }
}

/// Legacy `isQuotaModelName`.
pub(crate) fn is_quota_model(name: &str) -> bool {
    name.starts_with(QUOTA_MODEL_PREFIX)
}

/// Legacy `parseQuotaModelName`: group slug, provider and model (the model
/// may contain `/`).
pub(crate) fn parse_quota_model(name: &str) -> Option<(&str, &str, &str)> {
    let rest = name.strip_prefix(QUOTA_MODEL_PREFIX)?;
    let mut parts = rest.splitn(3, '/');
    let slug = parts.next()?;
    let provider = parts.next()?;
    let model = parts.next()?;
    (!slug.is_empty() && !provider.is_empty() && !model.is_empty())
        .then_some((slug, provider, model))
}

/// Legacy `quotaModelName`.
pub(crate) fn quota_model_name(slug: &str, provider: &str, model: &str) -> String {
    format!("{QUOTA_MODEL_PREFIX}{slug}/{provider}/{model}")
}

// ---------------------------------------------------------------------------
// Key scopes (legacy `api_keys.allowed_quotas`)
// ---------------------------------------------------------------------------

pub(crate) async fn allowed_quotas(
    pool: &Database,
    api_key_id: &str,
) -> Result<Vec<String>, &'static str> {
    read_scope(&mut Session::read(pool).await?, api_key_id).await
}

async fn read_scope(db: &mut Session, api_key_id: &str) -> Result<Vec<String>, &'static str> {
    let row =
        DbQuery::new("SELECT pool_ids_json FROM redrouter_quota_key_scopes WHERE api_key_id=$1")
            .bind(api_key_id)
            .fetch_optional(db)
            .await?;
    let Some(row) = row else {
        return Ok(Vec::new());
    };
    let raw: String = row.get("pool_ids_json")?;
    serde_json::from_str(&raw).map_err(|_| STORAGE)
}

async fn lock_scope(db: &mut Session, api_key_id: &str) -> Result<(), &'static str> {
    if db.dialect() != Dialect::Sqlite {
        DbQuery::new("INSERT INTO redrouter_quota_key_scopes (api_key_id,pool_ids_json) VALUES ($1,'[]') ON CONFLICT (api_key_id) DO NOTHING")
            .bind(api_key_id).execute(db).await?;
        DbQuery::new(
            "UPDATE redrouter_quota_key_scopes SET pool_ids_json=pool_ids_json WHERE api_key_id=$1",
        )
        .bind(api_key_id)
        .execute(db)
        .await?;
    }
    Ok(())
}

pub(crate) async fn set_allowed_quotas(
    connection: &mut Session,
    api_key_id: &str,
    pool_ids: &[String],
) -> Result<(), &'static str> {
    if pool_ids.is_empty() && connection.dialect() == Dialect::Sqlite {
        DbQuery::new("DELETE FROM redrouter_quota_key_scopes WHERE api_key_id = $1")
            .bind(api_key_id)
            .execute(connection)
            .await
            .map_err(|_| STORAGE)?;
        return Ok(());
    }
    let json = serde_json::to_string(pool_ids).map_err(|_| STORAGE)?;
    DbQuery::new("INSERT INTO redrouter_quota_key_scopes (api_key_id, pool_ids_json) VALUES ($1, $2) ON CONFLICT (api_key_id) DO UPDATE SET pool_ids_json = $2")
        .bind(api_key_id)
        .bind(json)
        .execute(connection)
        .await
        .map_err(|_| STORAGE)?;
    Ok(())
}

pub(crate) async fn list_scopes(
    pool: &Database,
) -> Result<Vec<(String, Vec<String>)>, &'static str> {
    let rows = DbQuery::new(
        "SELECT api_key_id, pool_ids_json FROM redrouter_quota_key_scopes ORDER BY api_key_id",
    )
    .fetch_all(&mut Session::read(pool).await?)
    .await
    .map_err(|_| STORAGE)?;
    let mut scopes = Vec::new();
    for row in rows {
        let id: String = row.get("api_key_id")?;
        let raw: String = row.get("pool_ids_json")?;
        let pools: Vec<String> = serde_json::from_str(&raw).map_err(|_| STORAGE)?;
        if !pools.is_empty() {
            scopes.push((id, pools));
        }
    }
    Ok(scopes)
}

/// Legacy `deletePool`: the pool id leaves every key's `allowed_quotas`.
pub(crate) async fn prune_pool(
    connection: &mut Session,
    pool_id: &str,
) -> Result<(), &'static str> {
    let rows = DbQuery::new(
        "SELECT api_key_id, pool_ids_json FROM redrouter_quota_key_scopes ORDER BY api_key_id",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(|_| STORAGE)?;
    for row in rows {
        let id: String = row.get("api_key_id").map_err(|_| STORAGE)?;
        let raw: String = row.get("pool_ids_json").map_err(|_| STORAGE)?;
        let pools: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
        if pools.iter().any(|candidate| candidate == pool_id) {
            lock_scope(connection, &id).await?;
            let current = read_scope(connection, &id).await?;
            let kept: Vec<String> = current.into_iter().filter(|p| p != pool_id).collect();
            set_allowed_quotas(connection, &id, &kept).await?;
        }
    }
    Ok(())
}

/// Legacy `reconcilePoolExclusivity`: with `exclusive`, each key now
/// allocated to the pool gets it in its `allowed_quotas`; otherwise (or for
/// a key that left the pool) it is removed.
pub(crate) async fn reconcile_exclusivity(
    db: &mut Session,
    pool_id: &str,
    previous: &[String],
    next: &[String],
    exclusive: bool,
) -> Result<(), &'static str> {
    let mut keys: Vec<&String> = Vec::new();
    for key in previous.iter().chain(next) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.sort_unstable();
    for key in keys {
        lock_scope(db, key).await?;
        let current = read_scope(db, key).await?;
        let has = current.iter().any(|candidate| candidate == pool_id);
        let wanted = exclusive && next.contains(key);
        if wanted == has {
            continue;
        }
        let updated: Vec<String> = if wanted {
            current
                .into_iter()
                .chain(std::iter::once(pool_id.to_owned()))
                .collect()
        } else {
            current.into_iter().filter(|p| p != pool_id).collect()
        };
        set_allowed_quotas(db, key, &updated).await?;
    }
    Ok(())
}

/// Legacy `QuotaKeyScope`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct KeyScope {
    pub(crate) connection_ids: Vec<String>,
    pub(crate) providers: Vec<String>,
    pub(crate) group_slugs: Vec<String>,
    /// Each usable group's slug with each provider of its pools (the
    /// legacy minted combos, for the listing).
    pub(crate) group_providers: Vec<(String, String)>,
}

fn push_unique(list: &mut Vec<String>, value: &str) {
    if !list.iter().any(|item| item == value) {
        list.push(value.to_owned());
    }
}

/// Legacy `resolveQuotaKeyScope`: every pool of every group the key's pools
/// belong to, with their connections of a known provider; a group without
/// one has no models.
pub(crate) async fn key_scope(
    pool: &Database,
    allowed: &[String],
    providers: &HashMap<String, String>,
) -> Result<KeyScope, &'static str> {
    let mut scope = KeyScope::default();
    if allowed.is_empty() {
        return Ok(scope);
    }
    let mut groups: Vec<String> = Vec::new();
    for pool_id in allowed {
        if let Some(view) = get_pool(pool, pool_id).await? {
            push_unique(&mut groups, &view.group_id);
        }
    }
    let (pools, _) = list_pools(pool, None, 0).await?;
    for group in &groups {
        let mut group_providers: Vec<String> = Vec::new();
        for view in pools.iter().filter(|view| &view.group_id == group) {
            for connection in &view.connection_ids {
                let Some(provider) = providers.get(connection).filter(|p| !p.is_empty()) else {
                    continue;
                };
                push_unique(&mut scope.connection_ids, connection);
                push_unique(&mut scope.providers, provider);
                push_unique(&mut group_providers, provider);
            }
        }
        if !group_providers.is_empty() {
            let name = get_group(pool, group)
                .await?
                .map_or_else(|| group.clone(), |found| found.name);
            let slug = group_slug(&name);
            push_unique(&mut scope.group_slugs, &slug);
            for provider in group_providers {
                let pair = (slug.clone(), provider);
                if !scope.group_providers.contains(&pair) {
                    scope.group_providers.push(pair);
                }
            }
        }
    }
    Ok(scope)
}

/// What the quota gate says about a request (legacy `validateQuotaAccess`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum QuotaAccess {
    /// Not a quota-exclusive key and not a `qtSd/` model: the usual checks.
    Standard,
    /// A quota-exclusive key asking for one of its pools' models.
    Exclusive,
    /// Legacy 403 with its code.
    Refused { message: String, code: &'static str },
}

/// Legacy `validateQuotaAccess` on a key's scope.
pub(crate) fn decide_access(requested: &str, allowed: &[String], scope: &KeyScope) -> QuotaAccess {
    let quota_model = is_quota_model(requested);
    if allowed.is_empty() {
        return if quota_model {
            QuotaAccess::Refused {
                message: format!("Model \"{requested}\" requires a quota-pool allocation; this API key is not allocated to any quota pool"),
                code: "QUOTA_NOT_ALLOCATED",
            }
        } else {
            QuotaAccess::Standard
        };
    }
    let permitted = parse_quota_model(requested).is_some_and(|(slug, provider, _)| {
        !scope.group_slugs.is_empty()
            && scope.group_slugs.iter().any(|s| s == slug)
            && scope.providers.iter().any(|p| p == provider)
    });
    if permitted {
        return QuotaAccess::Exclusive;
    }
    QuotaAccess::Refused {
        message: if quota_model {
            format!("Model \"{requested}\" is not in this key's quota pools")
        } else {
            "This quota-exclusive API key may only use quotaShared-* models".to_owned()
        },
        code: "QUOTA_ONLY",
    }
}

/// The member connections behind `qtSd/<slug>/<provider>/...`: every pool of
/// a group with that slug (legacy combo naming falls back to the pool name
/// for a missing group), its members of that provider, in pool order.
pub(crate) async fn virtual_members(
    pool: &Database,
    slug: &str,
    provider: &str,
    providers: &HashMap<String, String>,
) -> Result<Vec<String>, &'static str> {
    let (pools, _) = list_pools(pool, None, 0).await?;
    let mut members = Vec::new();
    for view in &pools {
        if group_name_slug(pool, view).await? != slug {
            continue;
        }
        for connection in &view.connection_ids {
            if providers.get(connection).map(String::as_str) == Some(provider) {
                push_unique(&mut members, connection);
            }
        }
    }
    Ok(members)
}

async fn group_name_slug(pool: &Database, view: &PoolView) -> Result<String, &'static str> {
    let name = match get_group(pool, &view.group_id).await? {
        Some(group) => group.name,
        None => view.name.clone(),
    };
    Ok(group_slug(&name))
}

// ---------------------------------------------------------------------------
// Selection (legacy `quotaShareStrategy.ts`)
// ---------------------------------------------------------------------------

/// One account of a virtual route, for the selection.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Candidate {
    pub(crate) id: String,
    pub(crate) in_flight: usize,
    pub(crate) at_cap: bool,
    pub(crate) saturated: bool,
}

#[derive(Default)]
struct DrrState {
    order: std::collections::VecDeque<String>,
    deficits: HashMap<String, HashMap<String, f64>>,
}

fn drr_state() -> &'static StdMutex<DrrState> {
    static STATE: std::sync::OnceLock<StdMutex<DrrState>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| StdMutex::new(DrrState::default()))
}

/// Legacy `applyDrr` with the equal weights of the minted steps: every
/// target gains `1/n`, the one owed the most goes first and pays 1.
fn drr_first(route: &str, ids: &[&str]) -> usize {
    if ids.len() <= 1 {
        return 0;
    }
    let mut state = drr_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.deficits.contains_key(route) {
        if state.order.len() >= MAX_DRR_ROUTES {
            if let Some(oldest) = state.order.pop_front() {
                state.deficits.remove(&oldest);
            }
        }
        state.order.push_back(route.to_owned());
        state.deficits.insert(route.to_owned(), HashMap::new());
    }
    let Some(deficits) = state.deficits.get_mut(route) else {
        return 0;
    };
    let quantum = 1.0 / ids.len() as f64;
    for id in ids {
        *deficits.entry((*id).to_owned()).or_insert(0.0) += quantum;
    }
    let mut winner = 0;
    let mut best = deficits.get(ids[0]).copied().unwrap_or(0.0);
    for (index, id) in ids.iter().enumerate().skip(1) {
        let deficit = deficits.get(*id).copied().unwrap_or(0.0);
        if deficit > best {
            best = deficit;
            winner = index;
        }
    }
    deficits.insert(ids[winner].to_owned(), best - 1.0);
    winner
}

/// Legacy `selectQuotaShareTarget`: the dispatch order of a virtual route's
/// candidates (indexes).
pub(crate) fn quota_share_order(route: &str, candidates: &[Candidate]) -> Vec<usize> {
    let all: Vec<usize> = (0..candidates.len()).collect();
    // Saturated accounts go last, unless every account is saturated.
    let (mut eligible, mut saturated): (Vec<usize>, Vec<usize>) = all
        .iter()
        .copied()
        .partition(|index| !candidates[*index].saturated);
    if eligible.is_empty() {
        eligible = std::mem::take(&mut saturated);
    }
    // Accounts at their concurrency cap follow, unless every one is.
    let (mut with_room, mut at_cap): (Vec<usize>, Vec<usize>) = eligible
        .iter()
        .copied()
        .partition(|index| !candidates[*index].at_cap);
    if with_room.is_empty() {
        with_room = std::mem::take(&mut at_cap);
    }
    let mut ordered = with_room.clone();
    if !ordered.is_empty() {
        let ids: Vec<&str> = with_room
            .iter()
            .map(|index| candidates[*index].id.as_str())
            .collect();
        let winner = drr_first(route, &ids);
        let first = ordered.remove(winner);
        ordered.insert(0, first);
        // Power of two choices on the live load.
        if ordered.len() >= 2 && candidates[ordered[1]].in_flight < candidates[ordered[0]].in_flight
        {
            ordered.swap(0, 1);
        }
    }
    ordered.extend(at_cap);
    ordered.extend(saturated);
    ordered
}

// ---------------------------------------------------------------------------
// Control plane
// ---------------------------------------------------------------------------

impl ControlPlane {
    async fn quota_share_store(&self) -> Result<&Database, &'static str> {
        if self.0.native_usage.read().await.is_none() {
            return Err(STORAGE);
        }
        Dialect::of(&self.0.database).map_err(|_| STORAGE)?;
        Ok(&self.0.database)
    }

    async fn quota_share_providers(&self) -> Result<HashMap<String, String>, &'static str> {
        Ok(self
            .0
            .database
            .providers()
            .await?
            .into_iter()
            .map(|provider| (provider.id, provider.provider))
            .collect())
    }

    /// Legacy `validateQuotaAccess` for a key and the model it asked for.
    /// Without the quota store a `qtSd/` model is refused and other models
    /// take the usual checks.
    pub(crate) async fn quota_access(
        &self,
        api_key_id: &str,
        requested: &str,
    ) -> Result<QuotaAccess, &'static str> {
        let Ok(store) = self.quota_share_store().await else {
            return Ok(decide_access(requested, &[], &KeyScope::default()));
        };
        let allowed = allowed_quotas(store, api_key_id).await?;
        if allowed.is_empty() {
            return Ok(decide_access(requested, &allowed, &KeyScope::default()));
        }
        let providers = self.quota_share_providers().await?;
        let scope = key_scope(store, &allowed, &providers).await?;
        Ok(decide_access(requested, &allowed, &scope))
    }

    /// The group slugs and providers a key's `/v1/models` lists, or none for
    /// a key that is not quota-exclusive.
    pub(crate) async fn quota_key_listing(
        &self,
        api_key_id: &str,
    ) -> Result<Option<KeyScope>, &'static str> {
        let Ok(store) = self.quota_share_store().await else {
            return Ok(None);
        };
        let allowed = allowed_quotas(store, api_key_id).await?;
        if allowed.is_empty() {
            return Ok(None);
        }
        let providers = self.quota_share_providers().await?;
        key_scope(store, &allowed, &providers).await.map(Some)
    }

    /// The combo route of a `qtSd/` model: the pool members of the provider
    /// that serve the model for this key, in the quota-share order.
    pub(crate) async fn quota_share_route(
        &self,
        tenant: &str,
        requested: &str,
        protocol: ProviderProtocol,
        policy: &ClientPolicy,
    ) -> Result<Option<Arc<ModelRoute>>, &'static str> {
        let Some((slug, provider, model)) = parse_quota_model(requested) else {
            return Ok(None);
        };
        let store = self.quota_share_store().await?;
        let providers = self.quota_share_providers().await?;
        let members = virtual_members(store, slug, provider, &providers).await?;
        if members.is_empty() {
            return Ok(None);
        }
        let Some(targets) = self
            .direct_provider_targets(tenant, &format!("{provider}/{model}"), protocol, policy)
            .await?
        else {
            return Ok(None);
        };
        let mut targets: Vec<crate::ModelTarget> = targets
            .into_iter()
            .filter(|target| {
                target
                    .provider_id
                    .as_deref()
                    .is_some_and(|id| members.iter().any(|member| member == id))
            })
            .collect();
        if targets.is_empty() {
            return Ok(None);
        }
        // The minted combo's steps follow the pool members.
        targets.sort_by_key(|target| {
            members
                .iter()
                .position(|member| Some(member.as_str()) == target.provider_id.as_deref())
                .unwrap_or(usize::MAX)
        });
        let now = unix_time_ms()?;
        let candidates: Vec<Candidate> = targets
            .iter()
            .map(|target| {
                let in_flight = target.in_flight.load(std::sync::atomic::Ordering::Acquire);
                Candidate {
                    id: target.provider_id.as_deref().unwrap_or_default().to_owned(),
                    in_flight,
                    at_cap: target
                        .max_concurrent
                        .is_some_and(|cap| cap > 0 && in_flight >= cap),
                    saturated: crate::target_quota(target, now).is_some_and(|quota| {
                        quota.limit_reached
                            || quota.session_remaining_ppm == 0
                            || quota.weekly_remaining_ppm == 0
                    }),
                }
            })
            .collect();
        let order = quota_share_order(requested, &candidates);
        let mut slots: Vec<Option<crate::ModelTarget>> = targets.into_iter().map(Some).collect();
        let ordered: Vec<crate::ModelTarget> = order
            .into_iter()
            .filter_map(|index| slots.get_mut(index).and_then(Option::take))
            .collect();
        let mut route = direct_model_route(tenant, requested, ordered, protocol);
        // A legacy quota combo, not a direct provider route.
        route.provider_direct = false;
        Ok(Some(Arc::new(route)))
    }
}

// ---------------------------------------------------------------------------
// Admin API
// ---------------------------------------------------------------------------

/// `GET /api/quota/key-scopes`: every quota-exclusive key and its pools.
pub async fn list_key_scopes_route(
    State(state): State<ProxyState>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    let scopes = match control.quota_share_store().await {
        Ok(store) => list_scopes(store).await,
        Err(error) => Err(error),
    };
    match scopes {
        Ok(scopes) => {
            let scopes: Vec<serde_json::Value> = scopes
                .into_iter()
                .map(|(id, pools)| serde_json::json!({"apiKeyId": id, "allowedQuotas": pools}))
                .collect();
            Json(serde_json::json!({"scopes": scopes})).into_response()
        }
        Err(_) => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Quota pool storage unavailable",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_legacy_format() {
        assert_eq!(group_slug("Pool Principal"), "poolprincipal");
        assert_eq!(group_slug("Équipe-2!"), "quipe2");
        assert_eq!(group_slug("---"), "pool");
        assert_eq!(
            quota_model_name("poolprincipal", "codex", "gpt-5.5"),
            "qtSd/poolprincipal/codex/gpt-5.5"
        );
        assert_eq!(
            parse_quota_model("qtSd/team/openrouter/vendor/model"),
            Some(("team", "openrouter", "vendor/model"))
        );
        assert_eq!(parse_quota_model("qtSd/team/openrouter"), None);
        assert_eq!(parse_quota_model("qtSd//p/m"), None);
        assert_eq!(parse_quota_model("openai/gpt"), None);
    }

    #[test]
    fn access_follows_the_legacy_quota_gate() {
        let scope = KeyScope {
            connection_ids: vec!["c".into()],
            providers: vec!["codex".into()],
            group_slugs: vec!["team".into()],
            group_providers: vec![("team".into(), "codex".into())],
        };
        let allowed = vec!["pool-1".to_owned()];
        assert_eq!(
            decide_access("gpt-4", &[], &KeyScope::default()),
            QuotaAccess::Standard
        );
        assert_eq!(
            decide_access("qtSd/team/codex/gpt-5", &[], &KeyScope::default()),
            QuotaAccess::Refused {
                message: "Model \"qtSd/team/codex/gpt-5\" requires a quota-pool allocation; this API key is not allocated to any quota pool".into(),
                code: "QUOTA_NOT_ALLOCATED",
            }
        );
        assert_eq!(
            decide_access("qtSd/team/codex/gpt-5", &allowed, &scope),
            QuotaAccess::Exclusive
        );
        assert_eq!(
            decide_access("qtSd/other/codex/gpt-5", &allowed, &scope),
            QuotaAccess::Refused {
                message: "Model \"qtSd/other/codex/gpt-5\" is not in this key's quota pools".into(),
                code: "QUOTA_ONLY",
            }
        );
        assert_eq!(
            decide_access("gpt-4", &allowed, &scope),
            QuotaAccess::Refused {
                message: "This quota-exclusive API key may only use quotaShared-* models".into(),
                code: "QUOTA_ONLY",
            }
        );
        assert!(matches!(
            decide_access("qtSd/team/codex/gpt-5", &allowed, &KeyScope::default()),
            QuotaAccess::Refused {
                code: "QUOTA_ONLY",
                ..
            }
        ));
    }

    fn candidate(id: &str, in_flight: usize, at_cap: bool, saturated: bool) -> Candidate {
        Candidate {
            id: id.into(),
            in_flight,
            at_cap,
            saturated,
        }
    }

    #[test]
    fn the_selection_rotates_and_prefers_idle_unsaturated_accounts() {
        let idle = [
            candidate("a", 0, false, false),
            candidate("b", 0, false, false),
        ];
        let firsts: Vec<usize> = (0..4)
            .map(|_| quota_share_order("test/rotation", &idle)[0])
            .collect();
        assert_eq!(firsts, [0, 1, 0, 1]);
        // The second DRR candidate wins when it carries less load.
        let loaded = [
            candidate("x", 3, false, false),
            candidate("y", 1, false, false),
        ];
        assert_eq!(quota_share_order("test/p2c", &loaded), [1, 0]);
        // Saturated and capped accounts are kept as the last resort.
        let mixed = [
            candidate("s", 0, false, true),
            candidate("c", 5, true, false),
            candidate("o", 0, false, false),
        ];
        assert_eq!(quota_share_order("test/mixed", &mixed), [2, 1, 0]);
        let all_saturated = [
            candidate("s1", 0, false, true),
            candidate("s2", 0, false, true),
        ];
        assert_eq!(quota_share_order("test/saturated", &all_saturated).len(), 2);
    }
}
