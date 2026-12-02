//! Legacy API key groups and their model gate.
//!
//! Sources: `src/lib/db/apiKeyGroups.ts` (tables `key_groups`,
//! `group_model_permissions`, `key_group_members`, migration 065), the model
//! gate in `isModelAllowedForKey` (`src/lib/db/apiKeys.ts`) with
//! `isDeniedUnderCanonicalProvider` (`src/lib/db/apiKeys/publishedModelLookup.ts`),
//! and the admin routes under `src/app/api/keys/groups/`.
//!
//! The groups and their permissions are one global document; a key's
//! memberships stay on the key (`KeyRuntimeLimits::groups`, the group ids in
//! resolution order), where the client key API and guardrail `by_group`
//! assignments already read them.
use super::*;
use crate::storage::StoredKeyGroups;

const MAX_GROUPS: usize = 1_000;
const MAX_PERMISSIONS: usize = 1_000;
const MAX_NAME: usize = 200;
const MAX_DESCRIPTION: usize = 2_000;
const MAX_PATTERN: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccessType {
    Allow,
    Deny,
}

/// One `group_model_permissions` row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupPermission {
    pub id: String,
    pub model_pattern: String,
    /// `None` applies to every provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub access_type: AccessType,
    pub created_at: String,
}

/// One `key_groups` row with its permissions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyGroup {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<GroupPermission>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    groups: Vec<KeyGroup>,
}

fn valid_text(value: &str, max: usize) -> bool {
    value.len() <= max && !value.chars().any(char::is_control)
}

pub(crate) fn validate_groups(groups: &[KeyGroup]) -> Result<(), &'static str> {
    if groups.len() > MAX_GROUPS {
        return Err("too many key groups");
    }
    let mut ids = HashSet::new();
    let mut permission_ids = HashSet::new();
    for group in groups {
        if !crate::client_key_limits::valid_group_id(&group.id)
            || !ids.insert(group.id.as_str())
            || group.name.trim().is_empty()
            || !valid_text(&group.name, MAX_NAME)
            || !valid_text(&group.description, MAX_DESCRIPTION)
            || !valid_text(&group.created_at, 64)
            || !valid_text(&group.updated_at, 64)
            || group.permissions.len() > MAX_PERMISSIONS
        {
            return Err("invalid key group");
        }
        for permission in &group.permissions {
            if !crate::client_key_limits::valid_group_id(&permission.id)
                || !permission_ids.insert(permission.id.as_str())
                || permission.model_pattern.trim().is_empty()
                || !valid_text(&permission.model_pattern, MAX_PATTERN)
                || permission
                    .provider
                    .as_deref()
                    .is_some_and(|provider| provider.is_empty() || !valid_text(provider, 128))
                || !valid_text(&permission.created_at, 64)
            {
                return Err("invalid key group permission");
            }
        }
    }
    Ok(())
}

/// The groups in legacy listing order (`ORDER BY name ASC`), each with its
/// permissions in legacy order (`ORDER BY access_type ASC, model_pattern ASC`).
pub(crate) fn decode(raw: Option<&StoredKeyGroups>) -> Result<Vec<KeyGroup>, &'static str> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let document: Document =
        serde_json::from_str(&raw.config_json).map_err(|_| "invalid key groups storage")?;
    validate_groups(&document.groups)?;
    Ok(sorted(document.groups))
}

fn sorted(mut groups: Vec<KeyGroup>) -> Vec<KeyGroup> {
    groups.sort_by(|left, right| (&left.name, &left.id).cmp(&(&right.name, &right.id)));
    for group in &mut groups {
        group.permissions.sort_by(|left, right| {
            (
                left.access_type == AccessType::Deny,
                &left.model_pattern,
                &left.id,
            )
                .cmp(&(
                    right.access_type == AccessType::Deny,
                    &right.model_pattern,
                    &right.id,
                ))
        });
    }
    groups
}

pub(crate) fn encode(groups: Vec<KeyGroup>) -> Result<String, &'static str> {
    validate_groups(&groups)?;
    serde_json::to_string(&Document {
        groups: sorted(groups),
    })
    .map_err(|_| "invalid key groups")
}

/// Legacy `matchesModelPattern`: case-sensitive, `*` is the only wildcard.
pub(crate) fn matches_model_pattern(pattern: &str, model: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if !pattern.contains('*') {
        return pattern == model;
    }
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = model.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return true;
    };
    for part in middle {
        match rest.find(part) {
            Some(index) => rest = &rest[index + part.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

#[derive(Clone, Debug)]
struct Rule {
    access: AccessType,
    pattern: String,
    provider: Option<String>,
}

impl Rule {
    fn applies(&self, model: &str, provider: Option<&str>) -> bool {
        matches_model_pattern(&self.pattern, model)
            && self
                .provider
                .as_deref()
                .is_none_or(|required| Some(required) == provider)
    }
}

/// The permissions of a key's active groups (legacy `checkKeyModelAccess`).
/// Built only for a key in at least one active group; a key without one is
/// unrestricted by groups.
#[derive(Clone, Debug, Default)]
pub(crate) struct GroupGate {
    rules: Vec<Rule>,
    /// Aliases the key's tenant's provider nodes claim (legacy
    /// `isPrefixClaimedByProviderNode`): chat routing hands such a prefix to
    /// the node, so it is not judged under the canonical provider.
    node_claims: Vec<String>,
}

impl GroupGate {
    /// Record the prefixes and ids of the key's tenant's provider nodes;
    /// only an alias a node can claim (not a reserved prefix) is kept.
    pub(crate) fn claim_node_prefixes<'a>(&mut self, prefixes: impl IntoIterator<Item = &'a str>) {
        for prefix in prefixes {
            if crate::model_permissions::node_claimable_alias(prefix)
                && !self.node_claims.iter().any(|claimed| claimed == prefix)
            {
                self.node_claims.push(prefix.to_owned());
            }
        }
    }

    fn denies(&self, model: &str, provider: Option<&str>) -> bool {
        self.rules
            .iter()
            .any(|rule| rule.access == AccessType::Deny && rule.applies(model, provider))
    }

    /// `checkKeyModelAccess(...).allowed`: a matching deny refuses first,
    /// then a matching allow admits, and no match denies.
    fn allows(&self, model: &str, provider: Option<&str>) -> bool {
        !self.denies(model, provider)
            && self
                .rules
                .iter()
                .any(|rule| rule.access == AccessType::Allow && rule.applies(model, provider))
    }

    /// The group part of `isModelAllowedForKey` for the id a client
    /// addressed: both the model target and the full id must pass, and a
    /// deny rule written against the canonical provider also stops its
    /// alias (`isDeniedUnderCanonicalProvider`, `sx/...` for a rule on
    /// `soniox`) unless a provider node claims the alias.
    pub(crate) fn allows_model(&self, model_id: &str) -> bool {
        let (provider, target) = match model_id.split_once('/') {
            Some((provider, target)) => (Some(provider), target),
            None => (None, model_id),
        };
        if !self.allows(target, provider) || !self.allows(model_id, provider) {
            return false;
        }
        let canonical = provider
            .filter(|alias| !self.node_claims.iter().any(|claimed| claimed == alias))
            .and_then(|alias| {
                crate::model_permissions::legacy_provider_id(alias)
                    .filter(|canonical| *canonical != alias)
            });
        canonical.is_none_or(|canonical| {
            !self.denies(target, Some(canonical))
                && !self.denies(&format!("{canonical}/{target}"), Some(canonical))
        })
    }
}

/// The groups a key resolves to: its active groups (legacy
/// `getKeyGroupsForApiKey`, inactive groups never apply) and their gate.
/// A membership naming no stored group is a plain label (a guardrail
/// `by_group` target) and gates nothing.
pub(crate) fn resolve(
    groups: &[KeyGroup],
    memberships: &[String],
) -> (Vec<String>, Option<GroupGate>) {
    let by_id: HashMap<&str, &KeyGroup> = groups
        .iter()
        .map(|group| (group.id.as_str(), group))
        .collect();
    let mut labels = Vec::with_capacity(memberships.len());
    let mut gate: Option<GroupGate> = None;
    for id in memberships {
        match by_id.get(id.as_str()) {
            None => labels.push(id.clone()),
            Some(group) if !group.is_active => {}
            Some(group) => {
                labels.push(id.clone());
                gate.get_or_insert_with(GroupGate::default).rules.extend(
                    group.permissions.iter().map(|permission| Rule {
                        access: permission.access_type,
                        pattern: permission.model_pattern.clone(),
                        provider: permission.provider.clone(),
                    }),
                );
            }
        }
    }
    (labels, gate)
}

fn iso_now() -> String {
    chrono::DateTime::<chrono::Utc>::from(SystemTime::now())
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// Legacy updates stamp `datetime('now')`.
fn sql_now() -> String {
    chrono::DateTime::<chrono::Utc>::from(SystemTime::now())
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn group_row(group: &KeyGroup) -> serde_json::Value {
    serde_json::json!({
        "id": group.id,
        "name": group.name,
        "description": group.description,
        "isActive": group.is_active,
        "createdAt": group.created_at,
        "updatedAt": group.updated_at,
    })
}

fn permission_row(group: &str, permission: &GroupPermission) -> serde_json::Value {
    serde_json::json!({
        "id": permission.id,
        "groupId": group,
        "modelPattern": permission.model_pattern,
        "provider": permission.provider,
        "accessType": permission.access_type,
        "createdAt": permission.created_at,
    })
}

fn member_rows(group: &str, members: &[String]) -> Vec<serde_json::Value> {
    members
        .iter()
        .map(|key| serde_json::json!({"keyId": key, "groupId": group, "createdAt": null}))
        .collect()
}

fn reply(status: StatusCode, body: serde_json::Value) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

fn bad_request(message: &'static str) -> Response {
    api_error(StatusCode::BAD_REQUEST, message)
}

fn not_found() -> Response {
    api_error(StatusCode::NOT_FOUND, "Group not found")
}

fn runtime_failure(error: &'static str) -> Response {
    match error {
        "Group not found" => not_found(),
        "Key not found" | "Key not found in group" | "Permission not found" => {
            api_error(StatusCode::NOT_FOUND, error)
        }
        "too many key groups" | "invalid key group" | "invalid key group permission" => {
            bad_request(error)
        }
        error if error.contains("changed; reload") => api_error(StatusCode::CONFLICT, error),
        _ => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Key groups storage unavailable",
        ),
    }
}

impl ControlPlane {
    pub(crate) async fn key_group_entries(&self) -> Result<Vec<KeyGroup>, &'static str> {
        decode(self.0.database.key_groups().await?.as_ref())
    }

    /// The ids of the keys in a group, in key id order.
    async fn key_group_members(&self, group: &str) -> Result<Vec<String>, &'static str> {
        let mut members = Vec::new();
        for key in self.0.database.client_keys().await? {
            let limits = crate::client_key_limits::KeyRuntimeLimits::decode(&key.limits_json)?;
            if limits.groups.iter().any(|id| id == group) {
                members.push(key.id);
            }
        }
        members.sort_unstable();
        Ok(members)
    }

    /// Apply one change to the groups document under the mutation lock,
    /// store it, reload the client policies the request path reads, and
    /// audit it. `change` returns `Ok(false)` for a no-op.
    async fn change_key_groups<T>(
        &self,
        actor: &str,
        action: &'static str,
        change: impl FnOnce(&mut Vec<KeyGroup>) -> Result<T, &'static str>,
    ) -> Result<T, &'static str> {
        validate_actor(actor)?;
        let _mutation = self.0.mutation.lock().await;
        let stored = self.0.database.key_groups().await?;
        let before = decode(stored.as_ref())?;
        let mut after = before.clone();
        let outcome = change(&mut after)?;
        if after != before {
            let next = StoredKeyGroups {
                config_json: encode(after)?,
                revision: revision()?,
            };
            self.0
                .database
                .upsert_key_groups(&next, stored.map(|stored| stored.revision))
                .await?;
            let after = decode(Some(&next))?;
            self.record_audit_event(
                AuditContext {
                    action,
                    actor,
                    tenant_id: "red",
                    target: "global",
                    resource_type: "key_groups",
                },
                Some(&before),
                Some(&after),
            )
            .await;
            if self.refresh_clients().await.is_err() {
                *self.0.clients.write().await = ClientSnapshot::Unavailable;
                return Err("cannot reload client key configuration");
            }
        }
        Ok(outcome)
    }

    /// Add or remove one key's membership (legacy `addKeyToGroup` /
    /// `removeKeyFromGroup`). Removing drops every reference to the group;
    /// adding appends it to the key's resolution order.
    async fn change_key_group_membership(
        &self,
        actor: &str,
        group: &str,
        key_id: &str,
        add: bool,
    ) -> Result<bool, &'static str> {
        validate_actor(actor)?;
        let _mutation = self.0.mutation.lock().await;
        if add
            && !decode(self.0.database.key_groups().await?.as_ref())?
                .iter()
                .any(|existing| existing.id == group)
        {
            return Err("Group not found");
        }
        let Some(mut record) = self
            .0
            .database
            .client_keys()
            .await?
            .into_iter()
            .find(|key| key.id == key_id)
        else {
            return Err(if add {
                "Key not found"
            } else {
                "Key not found in group"
            });
        };
        let mut limits = crate::client_key_limits::KeyRuntimeLimits::decode(&record.limits_json)?;
        let before = limits.groups.clone();
        if add {
            if !limits.groups.iter().any(|id| id == group) {
                limits.groups.push(group.to_owned());
            }
        } else {
            limits.groups.retain(|id| id != group);
            if limits.groups == before {
                return Err("Key not found in group");
            }
        }
        if limits.groups == before {
            return Ok(false);
        }
        limits.validate()?;
        record.limits_json = limits.encode();
        record.revision = revision()?;
        self.0.database.upsert_client_key(&record).await?;
        self.record_audit_event(
            AuditContext {
                action: if add {
                    "key_group.member_add"
                } else {
                    "key_group.member_remove"
                },
                actor,
                tenant_id: &record.tenant_id,
                target: key_id,
                resource_type: "client_key",
            },
            Some(&before),
            Some(&limits.groups),
        )
        .await;
        if self.refresh_clients().await.is_err() {
            *self.0.clients.write().await = ClientSnapshot::Unavailable;
            return Err("cannot reload client key configuration");
        }
        Ok(true)
    }

    /// Drop a deleted group from every key (the legacy `ON DELETE CASCADE`).
    async fn forget_key_group(&self, actor: &str, group: &str) -> Result<(), &'static str> {
        for key in self.key_group_members(group).await? {
            match self
                .change_key_group_membership(actor, group, &key, false)
                .await
            {
                Ok(_) | Err("Key not found in group") => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

macro_rules! admin {
    ($state:expr, $headers:expr) => {{
        let Some(control) = $state.control_plane.clone() else {
            return api_error(StatusCode::NOT_FOUND, "Management API is disabled");
        };
        let Some(actor) = control.authorized_admin_actor(&$headers).await else {
            return api_error(StatusCode::UNAUTHORIZED, "Invalid admin key");
        };
        (control, actor)
    }};
}

fn json_body(body: &[u8]) -> Option<serde_json::Map<String, serde_json::Value>> {
    match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(serde_json::Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// `GET /api/keys/groups`.
pub async fn list(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let (control, _) = admin!(state, headers);
    match control.key_group_entries().await {
        Ok(groups) => reply(
            StatusCode::OK,
            serde_json::json!({"groups": groups.iter().map(group_row).collect::<Vec<_>>()}),
        ),
        Err(error) => runtime_failure(error),
    }
}

/// `POST /api/keys/groups` with `{name, description?}`.
pub async fn create(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor) = admin!(state, headers);
    let Some(input) = json_body(&body) else {
        return bad_request("Invalid JSON body");
    };
    let Some(name) = input
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return bad_request("name is required");
    };
    let description = match input.get("description") {
        None => "",
        Some(serde_json::Value::String(text)) => text.as_str(),
        Some(_) => return bad_request("description must be a string"),
    };
    let id = match random_uuid_v4() {
        Ok(id) => id,
        Err(error) => return runtime_failure(error),
    };
    let now = iso_now();
    let group = KeyGroup {
        id,
        name: name.to_owned(),
        description: description.to_owned(),
        is_active: true,
        created_at: now.clone(),
        updated_at: now,
        permissions: Vec::new(),
    };
    let row = group_row(&group);
    match control
        .change_key_groups(&actor, "key_group.create", |groups| {
            groups.push(group);
            Ok(())
        })
        .await
    {
        Ok(()) => reply(StatusCode::CREATED, serde_json::json!({ "group": row })),
        Err(error) => runtime_failure(error),
    }
}

/// `GET /api/keys/groups/{id}`: the group with its permissions and member
/// count, and its members.
pub async fn get_one(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (control, _) = admin!(state, headers);
    let groups = match control.key_group_entries().await {
        Ok(groups) => groups,
        Err(error) => return runtime_failure(error),
    };
    let Some(group) = groups.iter().find(|group| group.id == id) else {
        return not_found();
    };
    let members = match control.key_group_members(&id).await {
        Ok(members) => members,
        Err(error) => return runtime_failure(error),
    };
    let mut row = group_row(group);
    row["permissions"] = group
        .permissions
        .iter()
        .map(|permission| permission_row(&group.id, permission))
        .collect();
    row["memberCount"] = members.len().into();
    reply(
        StatusCode::OK,
        serde_json::json!({"group": row, "members": member_rows(&id, &members)}),
    )
}

/// `PUT /api/keys/groups/{id}` with at least one of `name`, `description`,
/// `isActive`.
pub async fn update(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor) = admin!(state, headers);
    let Some(input) = json_body(&body) else {
        return bad_request("Invalid JSON body");
    };
    let name = match input.get("name") {
        None => None,
        Some(serde_json::Value::String(name)) if !name.trim().is_empty() => {
            Some(name.trim().to_owned())
        }
        Some(_) => return bad_request("name cannot be empty"),
    };
    let description = match input.get("description") {
        None => None,
        Some(serde_json::Value::String(text)) => Some(text.clone()),
        Some(_) => return bad_request("description must be a string"),
    };
    let is_active = match input.get("isActive") {
        None => None,
        Some(serde_json::Value::Bool(active)) => Some(*active),
        Some(_) => return bad_request("isActive must be a boolean"),
    };
    if name.is_none() && description.is_none() && is_active.is_none() {
        return bad_request("At least one update field is required");
    }
    match control
        .change_key_groups(&actor, "key_group.update", |groups| {
            let group = groups
                .iter_mut()
                .find(|group| group.id == id)
                .ok_or("Group not found")?;
            if let Some(name) = name {
                group.name = name;
            }
            if let Some(description) = description {
                group.description = description;
            }
            if let Some(active) = is_active {
                group.is_active = active;
            }
            group.updated_at = sql_now();
            Ok(group_row(group))
        })
        .await
    {
        Ok(row) => reply(StatusCode::OK, serde_json::json!({ "group": row })),
        Err(error) => runtime_failure(error),
    }
}

/// `DELETE /api/keys/groups/{id}`: the group, its permissions and its
/// memberships.
pub async fn remove(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (control, actor) = admin!(state, headers);
    let removed = control
        .change_key_groups(&actor, "key_group.delete", |groups| {
            let before = groups.len();
            groups.retain(|group| group.id != id);
            if groups.len() == before {
                return Err("Group not found");
            }
            Ok(())
        })
        .await;
    if let Err(error) = removed {
        return runtime_failure(error);
    }
    match control.forget_key_group(&actor, &id).await {
        Ok(()) => reply(StatusCode::OK, serde_json::json!({"success": true})),
        Err(error) => runtime_failure(error),
    }
}

/// `GET /api/keys/groups/{id}/keys`.
pub async fn members(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (control, _) = admin!(state, headers);
    match control.key_group_entries().await {
        Ok(groups) if groups.iter().any(|group| group.id == id) => {}
        Ok(_) => return not_found(),
        Err(error) => return runtime_failure(error),
    }
    match control.key_group_members(&id).await {
        Ok(members) => reply(
            StatusCode::OK,
            serde_json::json!({"members": member_rows(&id, &members)}),
        ),
        Err(error) => runtime_failure(error),
    }
}

/// `POST /api/keys/groups/{id}/keys` with `{keyId}`.
pub async fn add_member(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor) = admin!(state, headers);
    let Some(input) = json_body(&body) else {
        return bad_request("Invalid JSON body");
    };
    let Some(key) = input
        .get("keyId")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
    else {
        return bad_request("keyId is required");
    };
    match control
        .change_key_group_membership(&actor, &id, key, true)
        .await
    {
        Ok(_) => reply(StatusCode::CREATED, serde_json::json!({"success": true})),
        Err(error) => runtime_failure(error),
    }
}

#[derive(Deserialize)]
pub struct MemberQuery {
    #[serde(rename = "keyId")]
    key_id: Option<String>,
}

/// `DELETE /api/keys/groups/{id}/keys?keyId=`.
pub async fn remove_member(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<MemberQuery>,
) -> Response {
    let (control, actor) = admin!(state, headers);
    let Some(key) = query.key_id.filter(|key| !key.is_empty()) else {
        return bad_request("keyId query param required");
    };
    match control
        .change_key_group_membership(&actor, &id, &key, false)
        .await
    {
        Ok(_) => reply(StatusCode::OK, serde_json::json!({"success": true})),
        Err(error) => runtime_failure(error),
    }
}

/// `GET /api/keys/groups/{id}/permissions`.
pub async fn permissions(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (control, _) = admin!(state, headers);
    match control.key_group_entries().await {
        Ok(groups) => match groups.iter().find(|group| group.id == id) {
            Some(group) => reply(
                StatusCode::OK,
                serde_json::json!({"permissions": group
                    .permissions
                    .iter()
                    .map(|permission| permission_row(&group.id, permission))
                    .collect::<Vec<_>>()}),
            ),
            None => not_found(),
        },
        Err(error) => runtime_failure(error),
    }
}

/// `POST /api/keys/groups/{id}/permissions` with
/// `{modelPattern, accessType, provider?}`.
pub async fn add_permission(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let (control, actor) = admin!(state, headers);
    let Some(input) = json_body(&body) else {
        return bad_request("Invalid JSON body");
    };
    let Some(model_pattern) = input
        .get("modelPattern")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|pattern| !pattern.is_empty())
    else {
        return bad_request("modelPattern is required");
    };
    let access_type = match input.get("accessType").and_then(serde_json::Value::as_str) {
        Some("allow") => AccessType::Allow,
        Some("deny") => AccessType::Deny,
        _ => return bad_request("accessType must be allow or deny"),
    };
    let provider = match input.get("provider") {
        None => None,
        Some(serde_json::Value::String(provider)) if !provider.trim().is_empty() => {
            Some(provider.trim().to_owned())
        }
        Some(_) => return bad_request("provider must be a non-empty string"),
    };
    let permission = match random_uuid_v4() {
        Ok(permission_id) => GroupPermission {
            id: permission_id,
            model_pattern: model_pattern.to_owned(),
            provider,
            access_type,
            created_at: iso_now(),
        },
        Err(error) => return runtime_failure(error),
    };
    let row = permission_row(&id, &permission);
    match control
        .change_key_groups(&actor, "key_group.permission_add", |groups| {
            groups
                .iter_mut()
                .find(|group| group.id == id)
                .ok_or("Group not found")?
                .permissions
                .push(permission);
            Ok(())
        })
        .await
    {
        Ok(()) => reply(
            StatusCode::CREATED,
            serde_json::json!({ "permission": row }),
        ),
        Err(error) => runtime_failure(error),
    }
}

#[derive(Deserialize)]
pub struct PermissionQuery {
    #[serde(rename = "permissionId")]
    permission_id: Option<String>,
}

/// `DELETE /api/keys/groups/{id}/permissions?permissionId=`. Like the legacy
/// route, the permission id alone selects the row.
pub async fn remove_permission(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    Path(_id): Path<String>,
    Query(query): Query<PermissionQuery>,
) -> Response {
    let (control, actor) = admin!(state, headers);
    let Some(permission) = query.permission_id.filter(|id| !id.is_empty()) else {
        return bad_request("permissionId query param required");
    };
    match control
        .change_key_groups(&actor, "key_group.permission_remove", |groups| {
            let mut removed = false;
            for group in groups.iter_mut() {
                let before = group.permissions.len();
                group
                    .permissions
                    .retain(|existing| existing.id != permission);
                removed |= group.permissions.len() != before;
            }
            if removed {
                Ok(())
            } else {
                Err("Permission not found")
            }
        })
        .await
    {
        Ok(()) => reply(StatusCode::OK, serde_json::json!({"success": true})),
        Err(error) => runtime_failure(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(id: &str, active: bool, rules: &[(AccessType, &str, Option<&str>)]) -> KeyGroup {
        KeyGroup {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            is_active: active,
            created_at: "2026-01-01".to_owned(),
            updated_at: "2026-01-01".to_owned(),
            permissions: rules
                .iter()
                .enumerate()
                .map(|(index, (access, pattern, provider))| GroupPermission {
                    id: format!("{id}-{index}"),
                    model_pattern: (*pattern).to_owned(),
                    provider: provider.map(str::to_owned),
                    access_type: *access,
                    created_at: "2026-01-01".to_owned(),
                })
                .collect(),
        }
    }

    use super::AccessType::{Allow, Deny};

    #[test]
    fn patterns_match_like_the_legacy_matcher() {
        assert!(matches_model_pattern("*", "anything/at-all"));
        assert!(matches_model_pattern("gpt-4", "gpt-4"));
        assert!(!matches_model_pattern("gpt-4", "GPT-4"));
        assert!(matches_model_pattern("gpt-*", "gpt-4o"));
        assert!(matches_model_pattern("gpt-4.1*", "gpt-4.1-mini"));
        // `.` is literal, not "any character" (legacy modelPatternToRegex).
        assert!(!matches_model_pattern("gpt-4.1*", "gpt-4o1-preview"));
        assert!(matches_model_pattern("*-mini", "o4-mini"));
        assert!(matches_model_pattern("a*b*c", "a-b-c"));
        assert!(!matches_model_pattern("a*b*c", "a-c-b"));
        assert!(!matches_model_pattern("ab*ba", "aba"));
        assert!(matches_model_pattern("gpt-4(*", "gpt-4(x"));
        assert!(!matches_model_pattern("claude-*", "openai/claude-x"));
    }

    #[test]
    fn deny_wins_then_allow_admits_and_no_match_denies() {
        let groups = [
            group("a", true, &[(Allow, "*", None)]),
            group("b", true, &[(Deny, "gpt-secret*", None)]),
            group("empty", true, &[]),
        ];
        let (_, gate) = resolve(&groups, &["a".into(), "b".into()]);
        let gate = gate.unwrap();
        assert!(gate.allows_model("openai/gpt-4o"));
        assert!(!gate.allows_model("openai/gpt-secret-1"));
        assert!(!gate.allows_model("gpt-secret-1"));
        // A member of a rule-less group is denied every model.
        let (_, gate) = resolve(&groups, &["empty".into()]);
        assert!(!gate.unwrap().allows_model("openai/gpt-4o"));
    }

    #[test]
    fn target_and_full_id_must_both_pass() {
        let groups = [group("a", true, &[(Allow, "gpt-4o", None)])];
        let (_, gate) = resolve(&groups, &["a".into()]);
        let gate = gate.unwrap();
        assert!(gate.allows_model("gpt-4o"));
        // The full id `openai/gpt-4o` matches no allow rule.
        assert!(!gate.allows_model("openai/gpt-4o"));
        let groups = [group(
            "a",
            true,
            &[(Allow, "gpt-*", None), (Allow, "openai/*", None)],
        )];
        let (_, gate) = resolve(&groups, &["a".into()]);
        assert!(gate.unwrap().allows_model("openai/gpt-4o"));
    }

    #[test]
    fn provider_rules_apply_only_to_their_provider() {
        let groups = [group(
            "a",
            true,
            &[(Allow, "*", None), (Deny, "gpt-*", Some("openai"))],
        )];
        let (_, gate) = resolve(&groups, &["a".into()]);
        let gate = gate.unwrap();
        assert!(!gate.allows_model("openai/gpt-4o"));
        assert!(gate.allows_model("azure/gpt-4o"));
        // An unprefixed id has no provider, so a provider rule never applies.
        assert!(gate.allows_model("gpt-4o"));
        let groups = [group("a", true, &[(Allow, "*", Some("openai"))])];
        let (_, gate) = resolve(&groups, &["a".into()]);
        assert!(!gate.unwrap().allows_model("gpt-4o"));
    }

    #[test]
    fn canonical_provider_denies_reach_the_alias() {
        let groups = [group(
            "a",
            true,
            &[(Allow, "*", None), (Deny, "tts-*", Some("soniox"))],
        )];
        let (_, gate) = resolve(&groups, &["a".into()]);
        let gate = gate.unwrap();
        assert!(!gate.allows_model("soniox/tts-rt-v2"));
        assert!(!gate.allows_model("sx/tts-rt-v2"));
        // An allow written against the canonical provider does not reach
        // the alias: only explicit denies carry over.
        let groups = [group("a", true, &[(Allow, "*", Some("soniox"))])];
        let (_, gate) = resolve(&groups, &["a".into()]);
        assert!(!gate.unwrap().allows_model("sx/tts-rt-v2"));
    }

    #[test]
    fn a_node_claimed_alias_leaves_the_canonical_provider_rule() {
        let groups = [group(
            "a",
            true,
            &[
                (Allow, "*", None),
                (Deny, "tts-*", Some("soniox")),
                (Deny, "gpt-*", Some("codex")),
            ],
        )];
        let (_, gate) = resolve(&groups, &["a".into()]);
        let mut gate = gate.unwrap();
        // `sx` is an alias a node can claim; `cx` is a reserved prefix that
        // routing never hands to a node, so a node named `cx` changes nothing.
        gate.claim_node_prefixes(["sx", "cx", "team-gw"]);
        assert!(gate.allows_model("sx/tts-rt-v2"));
        assert!(!gate.allows_model("soniox/tts-rt-v2"));
        assert!(!gate.allows_model("cx/gpt-5"));
        assert!(!gate.allows_model("codex/gpt-5"));
    }

    #[test]
    fn inactive_groups_never_apply_and_unknown_ids_stay_labels() {
        let groups = [
            group("on", true, &[(Allow, "*", None)]),
            group("off", false, &[(Deny, "*", None)]),
        ];
        let (labels, gate) = resolve(&groups, &["off".into(), "label".into(), "on".into()]);
        assert_eq!(labels, ["label", "on"]);
        assert!(gate.unwrap().allows_model("openai/gpt-4o"));
        let (labels, gate) = resolve(&groups, &["off".into(), "label".into()]);
        assert_eq!(labels, ["label"]);
        assert!(gate.is_none());
    }

    #[test]
    fn documents_round_trip_in_legacy_order() {
        let mut beta = group(
            "b",
            true,
            &[(Deny, "z", None), (Allow, "y", None), (Allow, "a", None)],
        );
        beta.name = "Beta".into();
        let mut alpha = group("a", false, &[]);
        alpha.name = "Alpha".into();
        let raw = StoredKeyGroups {
            config_json: encode(vec![beta, alpha]).unwrap(),
            revision: 1,
        };
        let groups = decode(Some(&raw)).unwrap();
        assert_eq!(groups[0].name, "Alpha");
        let patterns: Vec<_> = groups[1]
            .permissions
            .iter()
            .map(|permission| permission.model_pattern.as_str())
            .collect();
        assert_eq!(patterns, ["a", "y", "z"]);
        let mut duplicate = group("a", true, &[]);
        duplicate.name = " ".into();
        assert!(encode(vec![duplicate]).is_err());
    }
}
