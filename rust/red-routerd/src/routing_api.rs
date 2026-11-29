//! The routing policy (legacy `src/lib/routing/routingPolicy.ts`,
//! `src/lib/db/routingPolicy.ts`, `src/lib/db/routingProfiles.ts` and the
//! `/api/routing`, `/api/routing/profiles` and `/api/tenants/{id}/routing`
//! routes): its storage and lookup for the catalog and chat routing, the
//! route of a request whose policy hides providers, and the owner's API.
//!
//! The instance settings are the `routing_policy` global setting. Routing
//! profiles, their bindings (to the instance, with its local overrides, or to
//! a tenant) and the per-tenant owner pins and tenant choices live in the
//! SQLite store; without it, every tenant follows the instance settings.
use super::*;
use crate::routing_policy::{self as model, InstanceSettings};

const MAX_PRIORITY_IDS: usize = 300;
const MAX_PRIORITY_ID_LENGTH: usize = 100;
const MAX_PROFILE_NAME_LENGTH: usize = 100;
const MAX_PROFILE_ID_LENGTH: usize = 100;

pub(crate) const CREATE_PROFILES: &str = "CREATE TABLE IF NOT EXISTS redrouter_routing_profiles (id TEXT PRIMARY KEY, name TEXT NOT NULL, transparent BIGINT, priority_json TEXT, updated_at_unix_ms BIGINT NOT NULL)";
pub(crate) const CREATE_BINDINGS: &str = "CREATE TABLE IF NOT EXISTS redrouter_routing_profile_bindings (scope TEXT PRIMARY KEY, tenant_id TEXT, profile_id TEXT NOT NULL, transparent_override BIGINT, priority_override_json TEXT)";
pub(crate) const CREATE_TENANT_POLICIES: &str = "CREATE TABLE IF NOT EXISTS redrouter_tenant_routing_policy (tenant_id TEXT PRIMARY KEY, owner_transparent BIGINT, owner_priority_json TEXT, tenant_transparent BIGINT, tenant_priority_json TEXT, updated_at_unix_ms BIGINT NOT NULL)";

const INSTANCE_SCOPE: &str = "instance";

fn tenant_scope(tenant: &str) -> String {
    format!("tenant:{tenant}")
}

/// Legacy `Number(value) === 1` of a nullable flag column.
fn flag(value: Option<i64>) -> Option<bool> {
    value.map(|value| value == 1)
}

fn flag_column(value: Option<bool>) -> Option<i64> {
    value.map(i64::from)
}

/// Legacy `parseList`: the strings of a stored JSON array, null otherwise.
fn list(value: Option<String>) -> Option<Vec<String>> {
    let parsed: serde_json::Value = serde_json::from_str(&value?).ok()?;
    Some(
        parsed
            .as_array()?
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
    )
}

fn list_column(value: Option<&[String]>) -> Option<String> {
    value.map(|items| serde_json::Value::from(items.to_vec()).to_string())
}

/// A field an update may set, clear (`null`) or leave out.
pub(crate) enum Field<T> {
    Absent,
    Clear,
    Set(T),
}

impl<T> Field<T> {
    fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }

    fn is_clear(&self) -> bool {
        matches!(self, Self::Clear)
    }

    /// The stored value after the update (`Absent` keeps `current`).
    fn apply(self, current: Option<T>) -> Option<T> {
        match self {
            Self::Absent => current,
            Self::Clear => None,
            Self::Set(value) => Some(value),
        }
    }
}

pub(crate) fn parse_flag(
    value: Option<&serde_json::Value>,
    message: &'static str,
) -> Result<Field<bool>, &'static str> {
    match value {
        None => Ok(Field::Absent),
        Some(serde_json::Value::Null) => Ok(Field::Clear),
        Some(serde_json::Value::Bool(value)) => Ok(Field::Set(*value)),
        Some(_) => Err(message),
    }
}

/// `z.array(z.string().trim().min(1).max(100)).max(300).nullable()`, then
/// `normalizeProviderPriority`.
pub(crate) fn parse_priority(
    value: Option<&serde_json::Value>,
) -> Result<Field<Vec<String>>, &'static str> {
    match value {
        None => Ok(Field::Absent),
        Some(serde_json::Value::Null) => Ok(Field::Clear),
        Some(serde_json::Value::Array(items)) => {
            if items.len() > MAX_PRIORITY_IDS {
                return Err("A provider order lists at most 300 providers");
            }
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                let id = item
                    .as_str()
                    .map(|id| id.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))
                    .filter(|id| {
                        !id.is_empty() && id.encode_utf16().count() <= MAX_PRIORITY_ID_LENGTH
                    })
                    .ok_or("A provider order lists provider ids of 1 to 100 characters")?;
                ids.push(id.to_owned());
            }
            Ok(Field::Set(model::normalize_list(&ids)))
        }
        Some(_) => Err("A provider order must be a list or null"),
    }
}

fn parse_profile_id(value: Option<&serde_json::Value>) -> Result<Field<String>, &'static str> {
    match value {
        None => Ok(Field::Absent),
        Some(serde_json::Value::Null) => Ok(Field::Clear),
        Some(serde_json::Value::String(id))
            if (1..=MAX_PROFILE_ID_LENGTH).contains(&id.encode_utf16().count()) =>
        {
            Ok(Field::Set(id.clone()))
        }
        Some(_) => Err("profileId must be a profile id or null"),
    }
}

fn now_unix_ms() -> Result<i64, &'static str> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "system clock is before the Unix epoch")?;
    i64::try_from(elapsed.as_millis()).map_err(|_| "system clock is out of range")
}

/// A random UUID v4, the legacy `randomUUID()` profile id.
fn new_profile_id() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "cannot generate a routing profile id")?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// The stored routing state a resolution reads: the instance binding and
/// its profile, and a tenant's binding, profile and row.
#[derive(Default)]
struct Stored {
    instance_binding: Option<model::ProfileBinding>,
    instance_profile: Option<model::RoutingProfile>,
    tenant_binding: Option<model::ProfileBinding>,
    tenant_profile: Option<model::RoutingProfile>,
    row: Option<model::TenantRoutingRow>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfileView {
    id: String,
    name: String,
    transparent: Option<bool>,
    provider_priority: Option<Vec<String>>,
    updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    attachments: Option<i64>,
}

fn profile_view(row: &sqlx::any::AnyRow, attachments: bool) -> Result<ProfileView, &'static str> {
    let invalid = |_| "invalid routing profile";
    Ok(ProfileView {
        id: row.try_get("id").map_err(invalid)?,
        name: row.try_get("name").map_err(invalid)?,
        transparent: flag(row.try_get("transparent").map_err(invalid)?),
        provider_priority: list(row.try_get("priority_json").map_err(invalid)?),
        updated_at: webhooks::iso_timestamp(row.try_get("updated_at_unix_ms").map_err(invalid)?),
        attachments: if attachments {
            Some(row.try_get("attachments").map_err(invalid)?)
        } else {
            None
        },
    })
}

/// Why a routing mutation was refused, with its status.
#[derive(Debug)]
pub(crate) struct Refusal(pub(crate) StatusCode, pub(crate) &'static str);

impl Refusal {
    fn unavailable() -> Self {
        Self(
            StatusCode::SERVICE_UNAVAILABLE,
            "Routing policy storage unavailable",
        )
    }

    pub(crate) fn response(&self) -> Response {
        routing_error(self.0, self.1)
    }
}

impl ControlPlane {
    fn routing_pool(&self) -> Option<&sqlx::AnyPool> {
        self.0.database.sql_pool()
    }

    async fn stored_routing(&self, tenant: Option<&str>) -> Result<Stored, &'static str> {
        let Some(pool) = self.routing_pool() else {
            return Ok(Stored::default());
        };
        let unavailable = |_| "routing policy storage unavailable";
        let tenant_scope = tenant.map_or_else(|| INSTANCE_SCOPE.to_owned(), tenant_scope);
        let rows = sqlx::query("SELECT b.scope, b.profile_id, b.transparent_override, b.priority_override_json, p.id, p.name, p.transparent, p.priority_json FROM redrouter_routing_profile_bindings b LEFT JOIN redrouter_routing_profiles p ON p.id = b.profile_id WHERE b.scope = $1 OR b.scope = $2")
            .bind(INSTANCE_SCOPE)
            .bind(&tenant_scope)
            .fetch_all(pool)
            .await
            .map_err(unavailable)?;
        let mut stored = Stored::default();
        for row in &rows {
            let scope: String = row.try_get("scope").map_err(unavailable)?;
            let binding = model::ProfileBinding {
                profile_id: row.try_get("profile_id").map_err(unavailable)?,
                transparent: flag(row.try_get("transparent_override").map_err(unavailable)?),
                provider_priority: list(
                    row.try_get("priority_override_json").map_err(unavailable)?,
                ),
            };
            let profile = match row
                .try_get::<Option<String>, _>("id")
                .map_err(unavailable)?
            {
                Some(id) => Some(model::RoutingProfile {
                    id,
                    name: row.try_get("name").map_err(unavailable)?,
                    transparent: flag(row.try_get("transparent").map_err(unavailable)?),
                    provider_priority: list(row.try_get("priority_json").map_err(unavailable)?),
                }),
                None => None,
            };
            if scope == INSTANCE_SCOPE {
                stored.instance_binding = Some(binding);
                stored.instance_profile = profile;
            } else {
                stored.tenant_binding = Some(binding);
                stored.tenant_profile = profile;
            }
        }
        if let Some(tenant) = tenant {
            let row = sqlx::query("SELECT owner_transparent, owner_priority_json, tenant_transparent, tenant_priority_json FROM redrouter_tenant_routing_policy WHERE tenant_id = $1")
                .bind(tenant)
                .fetch_optional(pool)
                .await
                .map_err(unavailable)?;
            if let Some(row) = row {
                stored.row = Some(model::TenantRoutingRow {
                    owner_transparent: flag(row.try_get("owner_transparent").map_err(unavailable)?),
                    owner_priority: list(row.try_get("owner_priority_json").map_err(unavailable)?),
                    tenant_transparent: flag(
                        row.try_get("tenant_transparent").map_err(unavailable)?,
                    ),
                    tenant_priority: list(
                        row.try_get("tenant_priority_json").map_err(unavailable)?,
                    ),
                });
            }
        }
        Ok(stored)
    }

    fn instance_from(
        &self,
        settings: &InstanceSettings,
        stored: &Stored,
    ) -> model::InstanceRoutingPolicy {
        model::instance_policy(
            settings,
            stored.instance_binding.as_ref(),
            stored.instance_profile.as_ref(),
        )
    }

    async fn routing_settings(&self) -> InstanceSettings {
        self.0.global_settings.read().await.routing_policy().clone()
    }

    async fn instance_routing_policy(&self) -> Result<model::InstanceRoutingPolicy, &'static str> {
        let stored = self.stored_routing(None).await?;
        Ok(self.instance_from(&self.routing_settings().await, &stored))
    }

    async fn resolved_routing_policy(
        &self,
        tenant: &str,
    ) -> Result<(model::RoutingPolicy, model::InstanceRoutingPolicy, Stored), &'static str> {
        let stored = self.stored_routing(Some(tenant)).await?;
        let instance = self.instance_from(&self.routing_settings().await, &stored);
        let policy = model::resolve(
            &instance,
            Some(model::TenantPolicy {
                row: stored.row.as_ref(),
                binding: stored.tenant_binding.as_ref(),
                profile: stored.tenant_profile.as_ref(),
            }),
        );
        Ok((policy, instance, stored))
    }

    /// Legacy `resolveRoutingPolicy` for a tenant's requests. Visibility is
    /// never a reason to fail a request: unreadable profiles or tenant rows
    /// fall back to the instance settings.
    pub(crate) async fn routing_policy(&self, tenant_id: &str) -> model::RoutingPolicy {
        match self.resolved_routing_policy(tenant_id).await {
            Ok((policy, _, _)) => policy,
            Err(_) => {
                let instance = model::instance_policy(&self.routing_settings().await, None, None);
                model::resolve(&instance, Some(model::TenantPolicy::default()))
            }
        }
    }

    /// One priority route over the direct targets of every ranked provider
    /// (legacy virtual priority combo): the accounts of the first provider in
    /// their usual order, then the next provider's. A provider this key
    /// cannot use right now is skipped.
    pub(crate) async fn priority_route(
        &self,
        tenant: &str,
        requested: &str,
        targets: &[crate::bare_models::Target],
        protocol: ProviderProtocol,
        policy: &ClientPolicy,
    ) -> Option<Arc<ModelRoute>> {
        let mut merged = Vec::new();
        for target in targets {
            if let Ok(Some(found)) = self
                .direct_provider_targets(tenant, &target.id, protocol, policy)
                .await
            {
                merged.extend(found);
            }
        }
        (!merged.is_empty())
            .then(|| Arc::new(direct_model_route(tenant, requested, merged, protocol)))
    }

    /// Legacy `listRoutableProviders`: providers with at least one enabled
    /// account of the tenant (every tenant's with `None`), by provider id.
    pub(crate) async fn routable_providers(
        &self,
        tenant: Option<&str>,
    ) -> Result<Vec<serde_json::Value>, &'static str> {
        let mut counts = std::collections::BTreeMap::<String, usize>::new();
        for provider in self.0.database.providers().await? {
            if provider.enabled && tenant.is_none_or(|tenant| tenant == provider.tenant_id) {
                *counts.entry(provider.provider).or_default() += 1;
            }
        }
        Ok(counts
            .into_iter()
            .map(|(id, connections)| {
                serde_json::json!({"id": id, "name": id, "connections": connections})
            })
            .collect())
    }

    async fn routing_profiles(&self) -> Result<Vec<ProfileView>, Refusal> {
        let Some(pool) = self.routing_pool() else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query("SELECT p.id, p.name, p.transparent, p.priority_json, p.updated_at_unix_ms, (SELECT COUNT(*) FROM redrouter_routing_profile_bindings b WHERE b.profile_id = p.id) AS attachments FROM redrouter_routing_profiles p ORDER BY p.name, p.id")
            .fetch_all(pool)
            .await
            .map_err(|_| Refusal::unavailable())?;
        rows.iter()
            .map(|row| profile_view(row, true).map_err(|_| Refusal::unavailable()))
            .collect()
    }

    async fn profile_exists(&self, pool: &sqlx::AnyPool, id: &str) -> Result<bool, Refusal> {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM redrouter_routing_profiles WHERE id = $1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .map(|count| count > 0)
        .map_err(|_| Refusal::unavailable())
    }

    fn require_pool(&self) -> Result<&sqlx::AnyPool, Refusal> {
        self.routing_pool().ok_or(Refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "Routing profiles require SQLite storage",
        ))
    }

    /// Legacy `saveRoutingProfile`: create (no id) or update a profile.
    async fn save_routing_profile(
        &self,
        id: Option<&str>,
        name: &str,
        transparent: Option<bool>,
        priority: Option<Vec<String>>,
        actor: &str,
    ) -> Result<ProfileView, Refusal> {
        let pool = self.require_pool()?;
        let _mutation = self.0.mutation.lock().await;
        if let Some(id) = id {
            if !self.profile_exists(pool, id).await? {
                return Err(Refusal(StatusCode::NOT_FOUND, "Routing profile not found."));
            }
        }
        let profile_id = match id {
            Some(id) => id.to_owned(),
            None => new_profile_id().map_err(|_| Refusal::unavailable())?,
        };
        let now = now_unix_ms().map_err(|_| Refusal::unavailable())?;
        sqlx::query("INSERT INTO redrouter_routing_profiles (id, name, transparent, priority_json, updated_at_unix_ms) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (id) DO UPDATE SET name = $2, transparent = $3, priority_json = $4, updated_at_unix_ms = $5")
            .bind(&profile_id)
            .bind(name)
            .bind(flag_column(transparent))
            .bind(list_column(priority.as_deref()))
            .bind(now)
            .execute(pool)
            .await
            .map_err(|_| Refusal::unavailable())?;
        let row = sqlx::query("SELECT id, name, transparent, priority_json, updated_at_unix_ms FROM redrouter_routing_profiles WHERE id = $1")
            .bind(&profile_id)
            .fetch_one(pool)
            .await
            .map_err(|_| Refusal::unavailable())?;
        let view = profile_view(&row, false).map_err(|_| Refusal::unavailable())?;
        self.record_audit_event(
            AuditContext {
                action: if id.is_some() {
                    "routing.profile.updated"
                } else {
                    "routing.profile.created"
                },
                actor,
                tenant_id: "red",
                target: &profile_id,
                resource_type: "routing_profile",
            },
            Option::<&ProfileView>::None,
            Some(&view),
        )
        .await;
        Ok(view)
    }

    /// Legacy `deleteRoutingProfile`: refused while the profile is attached.
    async fn delete_routing_profile(&self, id: &str, actor: &str) -> Result<(), Refusal> {
        let pool = self.require_pool()?;
        let _mutation = self.0.mutation.lock().await;
        if !self.profile_exists(pool, id).await? {
            return Err(Refusal(StatusCode::NOT_FOUND, "Routing profile not found."));
        }
        let attached = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM redrouter_routing_profile_bindings WHERE profile_id = $1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .map_err(|_| Refusal::unavailable())?;
        if attached > 0 {
            return Err(Refusal(
                StatusCode::CONFLICT,
                "Detach this profile from the instance and tenants before deleting it.",
            ));
        }
        sqlx::query("DELETE FROM redrouter_routing_profiles WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await
            .map_err(|_| Refusal::unavailable())?;
        self.record_audit_event::<ProfileView>(
            AuditContext {
                action: "routing.profile.deleted",
                actor,
                tenant_id: "red",
                target: id,
                resource_type: "routing_profile",
            },
            None,
            None,
        )
        .await;
        Ok(())
    }

    /// Legacy `setRoutingProfileBinding`: attach a profile to the instance or
    /// a tenant (switching keeps the instance overrides), or detach it.
    async fn bind_profile(
        &self,
        pool: &sqlx::AnyPool,
        profile_id: Option<&str>,
        tenant: Option<&str>,
    ) -> Result<(), Refusal> {
        let scope = tenant.map_or_else(|| INSTANCE_SCOPE.to_owned(), tenant_scope);
        let Some(profile_id) = profile_id else {
            sqlx::query("DELETE FROM redrouter_routing_profile_bindings WHERE scope = $1")
                .bind(&scope)
                .execute(pool)
                .await
                .map_err(|_| Refusal::unavailable())?;
            return Ok(());
        };
        if !self.profile_exists(pool, profile_id).await? {
            return Err(Refusal(StatusCode::NOT_FOUND, "Routing profile not found."));
        }
        sqlx::query("INSERT INTO redrouter_routing_profile_bindings (scope, tenant_id, profile_id) VALUES ($1, $2, $3) ON CONFLICT (scope) DO UPDATE SET profile_id = $3")
            .bind(&scope)
            .bind(tenant)
            .bind(profile_id)
            .execute(pool)
            .await
            .map_err(|_| Refusal::unavailable())?;
        Ok(())
    }

    /// Legacy `setTenantRoutingSide`: set or clear one side's values for a
    /// tenant, keeping the other side.
    pub(crate) async fn set_tenant_routing_side(
        &self,
        tenant: &str,
        owner: bool,
        transparent: Field<bool>,
        priority: Field<Vec<String>>,
    ) -> Result<(), Refusal> {
        let pool = self.require_pool()?;
        let current = self
            .stored_routing(Some(tenant))
            .await
            .map_err(|_| Refusal::unavailable())?
            .row
            .unwrap_or_default();
        let mut next = current.clone();
        if owner {
            next.owner_transparent = transparent.apply(current.owner_transparent);
            next.owner_priority = priority.apply(current.owner_priority);
        } else {
            next.tenant_transparent = transparent.apply(current.tenant_transparent);
            next.tenant_priority = priority.apply(current.tenant_priority);
        }
        let now = now_unix_ms().map_err(|_| Refusal::unavailable())?;
        sqlx::query("INSERT INTO redrouter_tenant_routing_policy (tenant_id, owner_transparent, owner_priority_json, tenant_transparent, tenant_priority_json, updated_at_unix_ms) VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (tenant_id) DO UPDATE SET owner_transparent = $2, owner_priority_json = $3, tenant_transparent = $4, tenant_priority_json = $5, updated_at_unix_ms = $6")
            .bind(tenant)
            .bind(flag_column(next.owner_transparent))
            .bind(list_column(next.owner_priority.as_deref()))
            .bind(flag_column(next.tenant_transparent))
            .bind(list_column(next.tenant_priority.as_deref()))
            .bind(now)
            .execute(pool)
            .await
            .map_err(|_| Refusal::unavailable())?;
        Ok(())
    }

    /// Forget a deleted tenant's pins, choices and profile binding.
    pub(crate) async fn clear_tenant_routing(&self, tenant: &str) -> Result<(), &'static str> {
        let Some(pool) = self.routing_pool() else {
            return Ok(());
        };
        for statement in [
            "DELETE FROM redrouter_tenant_routing_policy WHERE tenant_id = $1",
            "DELETE FROM redrouter_routing_profile_bindings WHERE tenant_id = $1",
        ] {
            sqlx::query(statement)
                .bind(tenant)
                .execute(pool)
                .await
                .map_err(|_| "routing policy storage unavailable")?;
        }
        Ok(())
    }

    /// Legacy `describe` of `/api/tenant/routing`: what the tenant may see
    /// and change. A setting is locked while the owner has not delegated or
    /// has pinned it (its own value or the tenant's bound profile).
    pub(crate) async fn tenant_routing_view(
        &self,
        tenant: &str,
    ) -> Result<serde_json::Value, &'static str> {
        let (effective, instance, stored) = self.resolved_routing_policy(tenant).await?;
        let row = stored.row.clone().unwrap_or_default();
        let profile = stored
            .tenant_binding
            .as_ref()
            .and(stored.tenant_profile.as_ref());
        let owner_transparent = row
            .owner_transparent
            .or_else(|| profile.and_then(|profile| profile.transparent));
        let owner_priority = row
            .owner_priority
            .clone()
            .or_else(|| profile.and_then(|profile| profile.provider_priority.clone()));
        Ok(serde_json::json!({
            "effective": effective,
            "delegated": instance.delegated,
            "locked": {
                "transparent": !instance.delegated || owner_transparent.is_some(),
                "priority": !instance.delegated || owner_priority.is_some(),
            },
            "choice": {"transparent": row.tenant_transparent, "priority": row.tenant_priority},
            "providers": self.routable_providers(Some(tenant)).await?,
        }))
    }

    async fn store_routing_settings(
        &self,
        settings: &InstanceSettings,
    ) -> Result<(), &'static str> {
        let key = crate::global_settings::ROUTING_POLICY;
        let value = crate::global_settings::validate(
            key,
            serde_json::to_value(settings).map_err(|_| "invalid routing policy")?,
        )?;
        let mut stored = self.0.database.global_settings().await?;
        self.0
            .database
            .upsert_global_setting(key, &value, revision()?)
            .await?;
        stored.insert(key.to_owned(), value);
        *self.0.global_settings.write().await = crate::global_settings::snapshot(&stored)?;
        Ok(())
    }
}

/// The legacy instance `updateSchema`: unknown keys are ignored, at least
/// one known key is required.
struct InstanceUpdate {
    transparent: Field<bool>,
    priority: Field<Vec<String>>,
    profile_id: Field<String>,
    delegate: Option<bool>,
}

fn parse_instance_update(body: &serde_json::Value) -> Result<InstanceUpdate, &'static str> {
    let object = body.as_object().ok_or("Invalid request body")?;
    let update = InstanceUpdate {
        transparent: parse_flag(
            object.get("transparent"),
            "transparent must be a boolean or null",
        )?,
        priority: parse_priority(object.get("providerPriority"))?,
        profile_id: parse_profile_id(object.get("profileId"))?,
        delegate: match object.get("delegateToTenants") {
            None => None,
            Some(serde_json::Value::Bool(value)) => Some(*value),
            Some(_) => return Err("delegateToTenants must be a boolean"),
        },
    };
    if update.transparent.is_absent()
        && update.priority.is_absent()
        && update.profile_id.is_absent()
        && update.delegate.is_none()
    {
        return Err("Nothing to update");
    }
    Ok(update)
}

/// The legacy tenant `pinSchema`.
struct TenantPin {
    transparent: Field<bool>,
    priority: Field<Vec<String>>,
    profile_id: Field<String>,
}

fn parse_tenant_pin(body: &serde_json::Value) -> Result<TenantPin, &'static str> {
    let object = body.as_object().ok_or("Invalid request body")?;
    let pin = TenantPin {
        transparent: parse_flag(
            object.get("transparent"),
            "transparent must be a boolean or null",
        )?,
        priority: parse_priority(object.get("priority"))?,
        profile_id: parse_profile_id(object.get("profileId"))?,
    };
    if pin.transparent.is_absent() && pin.priority.is_absent() && pin.profile_id.is_absent() {
        return Err("Nothing to update");
    }
    Ok(pin)
}

impl ControlPlane {
    /// The owner's instance update (legacy `PUT /api/routing`).
    async fn update_instance_routing(
        &self,
        update: InstanceUpdate,
        actor: &str,
    ) -> Result<(), Refusal> {
        let InstanceUpdate {
            transparent,
            priority,
            profile_id,
            delegate,
        } = update;
        let _mutation = self.0.mutation.lock().await;
        let before = self
            .instance_routing_policy()
            .await
            .map_err(|_| Refusal::unavailable())?;
        let next_profile = match &profile_id {
            Field::Absent => before.profile_id.clone(),
            Field::Clear => None,
            Field::Set(id) => Some(id.clone()),
        };
        let pool = self.routing_pool();
        if let Some(id) = &next_profile {
            let exists = match pool {
                Some(pool) => self.profile_exists(pool, id).await?,
                None => false,
            };
            if !exists {
                return Err(Refusal(StatusCode::NOT_FOUND, "Routing profile not found."));
            }
        }
        if next_profile.is_none() && (transparent.is_clear() || priority.is_clear()) {
            return Err(Refusal(
                StatusCode::BAD_REQUEST,
                "Inherit is available only with an instance profile attached.",
            ));
        }
        if let (Some(pool), false) = (pool, profile_id.is_absent()) {
            self.bind_profile(pool, next_profile.as_deref(), None)
                .await?;
        }
        let mut settings = self.routing_settings().await;
        match (pool, &next_profile) {
            (Some(pool), Some(_)) => {
                let current = self
                    .stored_routing(None)
                    .await
                    .map_err(|_| Refusal::unavailable())?
                    .instance_binding;
                let next_transparent =
                    transparent.apply(current.as_ref().and_then(|binding| binding.transparent));
                let next_priority = priority.apply(
                    current
                        .as_ref()
                        .and_then(|binding| binding.provider_priority.clone()),
                );
                sqlx::query("UPDATE redrouter_routing_profile_bindings SET transparent_override = $1, priority_override_json = $2 WHERE scope = 'instance'")
                    .bind(flag_column(next_transparent))
                    .bind(list_column(next_priority.as_deref()))
                    .execute(pool)
                    .await
                    .map_err(|_| Refusal::unavailable())?;
            }
            _ => {
                if let Field::Set(value) = transparent {
                    settings.transparent = value;
                }
                if let Field::Set(value) = priority {
                    settings.provider_priority = value;
                }
            }
        }
        if let Some(delegated) = delegate {
            settings.delegated = delegated;
        }
        self.store_routing_settings(&settings)
            .await
            .map_err(|_| Refusal::unavailable())?;
        let after = self
            .instance_routing_policy()
            .await
            .map_err(|_| Refusal::unavailable())?;
        self.record_audit_event(
            AuditContext {
                action: "routing.policy.updated",
                actor,
                tenant_id: "red",
                target: "instance",
                resource_type: "routing_policy",
            },
            Some(&before),
            Some(&after),
        )
        .await;
        Ok(())
    }

    /// The owner's pin for a tenant (legacy `PUT /api/tenants/{id}/routing`).
    async fn pin_tenant_routing(
        &self,
        tenant: &str,
        pin: TenantPin,
        actor: &str,
    ) -> Result<(), Refusal> {
        let pool = self.require_pool()?;
        let _mutation = self.0.mutation.lock().await;
        let before = self
            .resolved_routing_policy(tenant)
            .await
            .map_err(|_| Refusal::unavailable())?
            .0;
        match &pin.profile_id {
            Field::Absent => {}
            Field::Clear => self.bind_profile(pool, None, Some(tenant)).await?,
            Field::Set(profile) => self.bind_profile(pool, Some(profile), Some(tenant)).await?,
        }
        self.set_tenant_routing_side(tenant, true, pin.transparent, pin.priority)
            .await?;
        let after = self
            .resolved_routing_policy(tenant)
            .await
            .map_err(|_| Refusal::unavailable())?
            .0;
        self.record_audit_event(
            AuditContext {
                action: "routing.tenant.pinned",
                actor,
                tenant_id: tenant,
                target: tenant,
                resource_type: "tenant",
            },
            Some(&before),
            Some(&after),
        )
        .await;
        Ok(())
    }
}

fn routing_error(status: StatusCode, message: &str) -> Response {
    let kind = match status {
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::CONFLICT => "conflict",
        status if status.is_server_error() => "server_error",
        _ => "invalid_request",
    };
    (
        status,
        Json(serde_json::json!({"error": {"message": message, "type": kind}})),
    )
        .into_response()
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn json_body(body: &[u8]) -> Result<serde_json::Value, Refusal> {
    serde_json::from_slice(body).map_err(|_| Refusal(StatusCode::BAD_REQUEST, "Invalid JSON body"))
}

/// `GET /api/routing`: the instance policy, the providers it can order,
/// every tenant's standing and the profiles.
pub async fn get_routing(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    let unavailable = || Refusal::unavailable().response();
    let Ok(policy) = control.instance_routing_policy().await else {
        return unavailable();
    };
    let Ok(providers) = control.routable_providers(None).await else {
        return unavailable();
    };
    let Ok(stored_tenants) = control.0.database.tenants().await else {
        return unavailable();
    };
    let mut tenants = Vec::with_capacity(stored_tenants.len());
    for tenant in stored_tenants {
        let Ok((effective, _, stored)) = control.resolved_routing_policy(&tenant.id).await else {
            return unavailable();
        };
        let row = stored.row.unwrap_or_default();
        tenants.push(serde_json::json!({
            "id": tenant.id,
            "slug": tenant.slug,
            "name": tenant.name,
            "isDefault": tenant.id == "red",
            "ownerPin": {
                "profileId": stored.tenant_binding.map(|binding| binding.profile_id),
                "transparent": row.owner_transparent,
                "providerPriority": row.owner_priority,
            },
            "tenantChoice": {
                "transparent": row.tenant_transparent,
                "providerPriority": row.tenant_priority,
            },
            "effective": effective,
        }));
    }
    let profiles = match control.routing_profiles().await {
        Ok(profiles) => profiles,
        Err(refusal) => return refusal.response(),
    };
    no_store(
        Json(serde_json::json!({
            "policy": policy,
            "providers": providers,
            "tenants": tenants,
            "profiles": profiles,
        }))
        .into_response(),
    )
}

/// `PUT /api/routing`: the owner sets the instance's mode, provider order,
/// profile and delegation. With a profile attached, the mode and order are
/// the profile's local overrides (`null` inherits the profile's value);
/// without one they are the instance settings and cannot be inherited.
pub async fn put_routing(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = control.authorized_admin_actor(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let body = match json_body(&body) {
        Ok(body) => body,
        Err(refusal) => return refusal.response(),
    };
    let update = match parse_instance_update(&body) {
        Ok(update) => update,
        Err(message) => return routing_error(StatusCode::BAD_REQUEST, message),
    };
    if let Err(refusal) = control.update_instance_routing(update, &actor).await {
        return refusal.response();
    }
    match control.instance_routing_policy().await {
        Ok(policy) => Json(serde_json::json!({"policy": policy})).into_response(),
        Err(_) => Refusal::unavailable().response(),
    }
}

/// Legacy `profileSchema` (strict): a name and a mode or an order.
/// A profile body.
struct ProfileInput {
    name: String,
    transparent: Option<bool>,
    priority: Option<Vec<String>>,
}

fn parse_profile(body: &serde_json::Value) -> Result<ProfileInput, &'static str> {
    const INVALID: &str = "Provide a name and valid model visibility or provider priority.";
    let object = body.as_object().ok_or(INVALID)?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "name" | "transparent" | "providerPriority"))
    {
        return Err(INVALID);
    }
    let name = object
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(|name| name.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))
        .filter(|name| (1..=MAX_PROFILE_NAME_LENGTH).contains(&name.encode_utf16().count()))
        .ok_or(INVALID)?;
    let transparent = match object.get("transparent").ok_or(INVALID)? {
        serde_json::Value::Null => None,
        serde_json::Value::Bool(value) => Some(*value),
        _ => return Err(INVALID),
    };
    let priority = match parse_priority(Some(object.get("providerPriority").ok_or(INVALID)?))
        .map_err(|_| INVALID)?
    {
        Field::Set(ids) => Some(ids),
        _ => None,
    };
    if transparent.is_none() && priority.is_none() {
        return Err(INVALID);
    }
    Ok(ProfileInput {
        name: name.to_owned(),
        transparent,
        priority,
    })
}

/// `GET /api/routing/profiles`.
pub async fn list_routing_profiles(
    State(state): State<ProxyState>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    match control.routing_profiles().await {
        Ok(profiles) => no_store(Json(serde_json::json!({"profiles": profiles})).into_response()),
        Err(refusal) => refusal.response(),
    }
}

async fn save_profile(
    state: ProxyState,
    headers: HeaderMap,
    id: Option<String>,
    body: &[u8],
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = control.authorized_admin_actor(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    let body = match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(body) => body,
        Err(_) => return routing_error(StatusCode::BAD_REQUEST, "Invalid JSON body."),
    };
    let ProfileInput {
        name,
        transparent,
        priority,
    } = match parse_profile(&body) {
        Ok(parsed) => parsed,
        Err(message) => return routing_error(StatusCode::BAD_REQUEST, message),
    };
    match control
        .save_routing_profile(id.as_deref(), &name, transparent, priority, &actor)
        .await
    {
        Ok(profile) => (
            if id.is_some() {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            },
            Json(serde_json::json!({"profile": profile})),
        )
            .into_response(),
        Err(refusal) => refusal.response(),
    }
}

/// `POST /api/routing/profiles`.
pub async fn create_routing_profile(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    save_profile(state, headers, None, &body).await
}

/// `PUT /api/routing/profiles/{id}`.
pub async fn put_routing_profile(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    save_profile(state, headers, Some(id), &body).await
}

/// `DELETE /api/routing/profiles/{id}`.
pub async fn delete_routing_profile(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = control.authorized_admin_actor(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    match control.delete_routing_profile(&id, &actor).await {
        Ok(()) => Json(serde_json::json!({"deleted": true})).into_response(),
        Err(refusal) => refusal.response(),
    }
}

async fn known_tenant(control: &ControlPlane, id: &str) -> Result<(), Refusal> {
    match control.0.database.tenants().await {
        Ok(tenants) if tenants.iter().any(|tenant| tenant.id == id) => Ok(()),
        Ok(_) => Err(Refusal(StatusCode::NOT_FOUND, "Tenant not found.")),
        Err(_) => Err(Refusal::unavailable()),
    }
}

/// `GET /api/tenants/{id}/routing`: what is pinned for the tenant, what it
/// chose, and what applies.
pub async fn get_tenant_routing(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    if control.authorized_admin_actor(&headers).await.is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    }
    if let Err(refusal) = known_tenant(control, &id).await {
        return refusal.response();
    }
    let Ok((effective, _, stored)) = control.resolved_routing_policy(&id).await else {
        return Refusal::unavailable().response();
    };
    let row = stored.row.unwrap_or_default();
    Json(serde_json::json!({
        "ownerPin": {
            "transparent": row.owner_transparent,
            "priority": row.owner_priority,
            "profileId": stored.tenant_binding.map(|binding| binding.profile_id),
        },
        "tenantChoice": {"transparent": row.tenant_transparent, "priority": row.tenant_priority},
        "effective": effective,
    }))
    .into_response()
}

/// `PUT /api/tenants/{id}/routing`: the owner pins (or clears) the tenant's
/// mode, provider order and profile.
pub async fn put_tenant_routing(
    State(state): State<ProxyState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(control) = &state.control_plane else {
        return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
    };
    let Some(actor) = control.authorized_admin_actor(&headers).await else {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
    };
    if let Err(refusal) = known_tenant(control, &id).await {
        return refusal.response();
    }
    let body = match json_body(&body) {
        Ok(body) => body,
        Err(refusal) => return refusal.response(),
    };
    let pin = match parse_tenant_pin(&body) {
        Ok(pin) => pin,
        Err(message) => return routing_error(StatusCode::BAD_REQUEST, message),
    };
    if let Err(refusal) = control.pin_tenant_routing(&id, pin, &actor).await {
        return refusal.response();
    }
    match control.resolved_routing_policy(&id).await {
        Ok((effective, _, _)) => Json(serde_json::json!({"effective": effective})).into_response(),
        Err(_) => Refusal::unavailable().response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_bodies_follow_the_strict_legacy_schema() {
        for body in [
            serde_json::json!({"name":"Night","transparent":null,"providerPriority":null}),
            serde_json::json!({"name":" ","transparent":true,"providerPriority":null}),
            serde_json::json!({"name":"Night","transparent":true}),
            serde_json::json!({"name":"Night","transparent":true,"providerPriority":null,"x":1}),
            serde_json::json!({"name":"Night","transparent":"no","providerPriority":null}),
            serde_json::json!({"name":"x".repeat(101),"transparent":true,"providerPriority":null}),
        ] {
            assert!(parse_profile(&body).is_err(), "{body}");
        }
        let ProfileInput {
            name,
            transparent,
            priority,
        } = parse_profile(&serde_json::json!({
            "name":" Night ","transparent":null,"providerPriority":[" a ","A","b"]
        }))
        .unwrap();
        assert_eq!(name, "Night");
        assert_eq!(transparent, None);
        assert_eq!(priority, Some(vec!["a".to_owned(), "b".to_owned()]));
    }

    #[test]
    fn stored_lists_and_flags_read_like_the_legacy_rows() {
        assert_eq!(flag(Some(1)), Some(true));
        assert_eq!(flag(Some(0)), Some(false));
        assert_eq!(flag(Some(2)), Some(false));
        assert_eq!(flag(None), None);
        assert_eq!(
            list(Some(r#"["a",1,"b"]"#.to_owned())),
            Some(vec!["a".to_owned(), "b".to_owned()])
        );
        assert_eq!(list(Some("{}".to_owned())), None);
        assert_eq!(list(Some("not json".to_owned())), None);
        assert_eq!(list(None), None);
    }

    #[test]
    fn profile_ids_are_uuid_v4() {
        let id = new_profile_id().unwrap();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
        assert_ne!(id, new_profile_id().unwrap());
    }
}
