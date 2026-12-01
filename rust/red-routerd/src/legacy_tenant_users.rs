//! Offline import of the legacy tenant users, invitations and profiles
//! (`src/lib/db/migrations/208_tenants.sql`, `215_tenant_users_session_version.sql`,
//! `216_tenant_invites.sql` and `218_tenant_access_profiles_usage.sql`).
//!
//! Each row is checked like the admin API would: the tenant must already
//! exist in the destination, the address must pass `normalizeTenantEmail`
//! (and is stored normalized), the role is `admin` or `user`, the name has
//! at most 80 characters, and a password is either absent or a bcrypt hash,
//! which the daemon verifies and replaces with scrypt at the next sign-in.
//! An invitation keeps only its token hash and must name an imported user.
//! A profile must pass the legacy `tenantProfileSchema` (stored as parsed).
//! An owner that is not an enabled admin imported for the same tenant (as
//! `saveTenantProfile` requires) is dropped with a warning: the profile is
//! imported without an owner rather than refusing the cutover.
//! The legacy second factor (`auth_mfa`) stays refused: no legacy route lets
//! a tenant user enroll one.
use crate::control_plane::{tenant_profiles, tenant_users};
use sqlx::{sqlite::SqliteConnectOptions, Connection, Row, SqliteConnection};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Default, serde::Serialize)]
pub struct TenantUserImport {
    pub users: usize,
    pub with_password: usize,
    pub invites: usize,
    pub profiles: usize,
    /// Rows imported with a change the operator should review.
    pub warnings: Vec<String>,
}

pub async fn import(source: &Path, destination: &Path) -> Result<TenantUserImport, &'static str> {
    let source = std::fs::canonicalize(source).map_err(|_| "legacy database does not exist")?;
    let destination =
        std::fs::canonicalize(destination).map_err(|_| "destination database does not exist")?;
    if source == destination {
        return Err("legacy and destination databases must be different files");
    }
    let mut input = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(source).read_only(true),
    )
    .await
    .map_err(|_| "cannot open legacy database read-only")?;
    let mut output = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(destination)
            .busy_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .map_err(|_| "cannot open destination database")?;
    let result = copy(&mut input, &mut output).await;
    let _ = input.close().await;
    let _ = output.close().await;
    result
}

async fn table_present(input: &mut SqliteConnection, name: &str) -> Result<bool, &'static str> {
    let present: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?")
            .bind(name)
            .fetch_one(&mut *input)
            .await
            .map_err(|_| "cannot inspect legacy tenant user tables")?;
    Ok(present > 0)
}

async fn has_column(
    input: &mut SqliteConnection,
    table: &str,
    column: &str,
) -> Result<bool, &'static str> {
    let columns: Vec<String> =
        sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot inspect legacy tenant user tables")?;
    Ok(columns.iter().any(|name| name == column))
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.chars().count() <= 128 && !value.chars().any(char::is_control)
}

fn valid_text(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && !value.chars().any(char::is_control)
}

async fn copy(
    input: &mut SqliteConnection,
    output: &mut SqliteConnection,
) -> Result<TenantUserImport, &'static str> {
    for statement in ["PRAGMA query_only = ON", "PRAGMA trusted_schema = OFF"] {
        sqlx::query(statement)
            .execute(&mut *input)
            .await
            .map_err(|_| "cannot initialize legacy database")?;
    }
    let mut report = TenantUserImport::default();
    let users = if table_present(input, "tenant_users").await? {
        let version = if has_column(input, "tenant_users", "session_version").await? {
            "session_version"
        } else {
            "0 AS session_version"
        };
        sqlx::query(&format!("SELECT id, tenant_id, email, display_name, role, password_hash, disabled, last_login_at, created_at, updated_at, {version} FROM tenant_users ORDER BY id"))
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy tenant users")?
    } else {
        Vec::new()
    };
    let invites = if table_present(input, "tenant_invites").await? {
        sqlx::query("SELECT id, tenant_id, user_id, token_hash, expires_at, accepted_at, created_by, created_at FROM tenant_invites ORDER BY id")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy tenant invites")?
    } else {
        Vec::new()
    };
    let profiles = if table_present(input, "tenant_profiles").await? {
        sqlx::query("SELECT tenant_id, owner_user_id, owner_email, technical_email, billing_email, description, metadata, updated_at FROM tenant_profiles ORDER BY tenant_id")
            .fetch_all(&mut *input)
            .await
            .map_err(|_| "cannot read legacy tenant profiles")?
    } else {
        Vec::new()
    };
    if users.is_empty() && invites.is_empty() && profiles.is_empty() {
        return Ok(report);
    }
    let mut target = output
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| "cannot start tenant user import")?;
    for statement in [
        tenant_users::CREATE,
        tenant_users::CREATE_TENANT_INDEX,
        tenant_users::CREATE_INVITES,
        tenant_users::CREATE_INVITES_USER_INDEX,
        tenant_profiles::CREATE,
    ] {
        sqlx::query(statement)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot initialize destination tenant users")?;
    }
    for table in [
        "redrouter_tenant_users",
        "redrouter_tenant_invites",
        "redrouter_tenant_profiles",
    ] {
        let existing: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&mut *target)
            .await
            .map_err(|_| "destination tenant users unavailable")?;
        if existing != 0 {
            return Err("destination tenant users are already configured");
        }
    }
    let tenants: HashSet<String> = sqlx::query_scalar("SELECT id FROM redrouter_control_tenants")
        .fetch_all(&mut *target)
        .await
        .map_err(|_| "destination tenants unavailable")?
        .into_iter()
        .collect();
    let mut imported: HashMap<String, String> = HashMap::new();
    let mut owners_eligible = HashSet::new();
    let mut emails = HashSet::new();
    for row in &users {
        let invalid = |_| "invalid legacy tenant user";
        let id: String = row.try_get("id").map_err(invalid)?;
        let tenant: String = row.try_get("tenant_id").map_err(invalid)?;
        if !valid_id(&id) {
            return Err("invalid legacy tenant user id");
        }
        if !tenants.contains(&tenant) {
            return Err("legacy tenant user names a tenant the destination does not have");
        }
        let email: String = row.try_get("email").map_err(invalid)?;
        let email = tenant_users::normalize_email(&email)
            .map_err(|_| "invalid legacy tenant user e-mail")?;
        if !emails.insert(email.clone()) {
            return Err("duplicate legacy tenant user e-mail");
        }
        let display_name: Option<String> = row.try_get("display_name").map_err(invalid)?;
        let display_name = display_name
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty());
        if display_name
            .as_ref()
            .is_some_and(|name| name.encode_utf16().count() > 80)
        {
            return Err("invalid legacy tenant user name");
        }
        let role: String = row.try_get("role").map_err(invalid)?;
        if !matches!(role.as_str(), "admin" | "user") {
            return Err("invalid legacy tenant user role");
        }
        let password: Option<String> = row.try_get("password_hash").map_err(invalid)?;
        let password = password.filter(|hash| !hash.is_empty());
        if password
            .as_deref()
            .is_some_and(|hash| !crate::tenant_password::is_legacy(hash))
        {
            return Err("legacy tenant user password is not a bcrypt hash");
        }
        let disabled: i64 = row.try_get("disabled").map_err(invalid)?;
        if !matches!(disabled, 0 | 1) {
            return Err("invalid legacy tenant user status");
        }
        let session_version: i64 = row.try_get("session_version").map_err(invalid)?;
        if session_version < 0 {
            return Err("invalid legacy tenant user session version");
        }
        let last_login_at: Option<String> = row.try_get("last_login_at").map_err(invalid)?;
        let created_at: String = row.try_get("created_at").map_err(invalid)?;
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        if !valid_text(&created_at)
            || !valid_text(&updated_at)
            || last_login_at.as_deref().is_some_and(|at| !valid_text(at))
        {
            return Err("invalid legacy tenant user timestamp");
        }
        sqlx::query("INSERT INTO redrouter_tenant_users (id, tenant_id, email, display_name, role, password_hash, disabled, session_version, last_login_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&tenant)
            .bind(&email)
            .bind(&display_name)
            .bind(&role)
            .bind(&password)
            .bind(disabled)
            .bind(session_version)
            .bind(&last_login_at)
            .bind(&created_at)
            .bind(&updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination tenant user")?;
        report.users += 1;
        report.with_password += usize::from(password.is_some());
        if role == "admin" && disabled == 0 {
            owners_eligible.insert(id.clone());
        }
        imported.insert(id, tenant);
    }
    for row in &invites {
        let invalid = |_| "invalid legacy tenant invite";
        let id: String = row.try_get("id").map_err(invalid)?;
        let tenant: String = row.try_get("tenant_id").map_err(invalid)?;
        let user: String = row.try_get("user_id").map_err(invalid)?;
        let token_hash: String = row.try_get("token_hash").map_err(invalid)?;
        let expires_at: String = row.try_get("expires_at").map_err(invalid)?;
        let accepted_at: Option<String> = row.try_get("accepted_at").map_err(invalid)?;
        let created_by: String = row.try_get("created_by").map_err(invalid)?;
        let created_at: String = row.try_get("created_at").map_err(invalid)?;
        if !valid_id(&id) {
            return Err("invalid legacy tenant invite id");
        }
        if imported.get(&user) != Some(&tenant) {
            return Err("legacy tenant invite names a user the import does not have");
        }
        if token_hash.len() != 64 || !token_hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("invalid legacy tenant invite token hash");
        }
        if !valid_text(&expires_at)
            || !valid_text(&created_at)
            || accepted_at.as_deref().is_some_and(|at| !valid_text(at))
            || created_by.is_empty()
            || created_by.len() > 512
            || created_by.chars().any(char::is_control)
        {
            return Err("invalid legacy tenant invite");
        }
        sqlx::query("INSERT INTO redrouter_tenant_invites (id, tenant_id, user_id, token_hash, expires_at, accepted_at, created_by, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(&tenant)
            .bind(&user)
            .bind(token_hash.to_ascii_lowercase())
            .bind(&expires_at)
            .bind(&accepted_at)
            .bind(&created_by)
            .bind(&created_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination tenant invite")?;
        report.invites += 1;
    }
    for row in &profiles {
        let invalid = |_| "invalid legacy tenant profile";
        let tenant: String = row.try_get("tenant_id").map_err(invalid)?;
        if !tenants.contains(&tenant) {
            return Err("legacy tenant profile names a tenant the destination does not have");
        }
        let owner: Option<String> = row.try_get("owner_user_id").map_err(invalid)?;
        let metadata: String = row.try_get("metadata").map_err(invalid)?;
        let metadata: serde_json::Value = serde_json::from_str(&metadata)
            .map_err(|_| "invalid legacy tenant profile metadata")?;
        let mut profile = tenant_profiles::parse_profile(&serde_json::json!({
            "ownerUserId": owner,
            "ownerEmail": row.try_get::<String, _>("owner_email").map_err(invalid)?,
            "technicalEmail": row.try_get::<String, _>("technical_email").map_err(invalid)?,
            "billingEmail": row.try_get::<String, _>("billing_email").map_err(invalid)?,
            "description": row.try_get::<String, _>("description").map_err(invalid)?,
            "metadata": metadata,
        }))
        .ok_or("invalid legacy tenant profile")?;
        if profile.owner_user_id.as_ref().is_some_and(|owner| {
            imported.get(owner) != Some(&tenant) || !owners_eligible.contains(owner)
        }) {
            profile.owner_user_id = None;
            report.warnings.push(format!(
                "tenant {tenant}: the profile owner is not an enabled admin of the tenant; the profile was imported without an owner"
            ));
        }
        let updated_at: String = row.try_get("updated_at").map_err(invalid)?;
        if !valid_text(&updated_at) {
            return Err("invalid legacy tenant profile timestamp");
        }
        let metadata = serde_json::to_string(&profile.metadata)
            .map_err(|_| "invalid legacy tenant profile metadata")?;
        sqlx::query("INSERT INTO redrouter_tenant_profiles (tenant_id, owner_user_id, owner_email, technical_email, billing_email, description, metadata, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&tenant)
            .bind(&profile.owner_user_id)
            .bind(&profile.owner_email)
            .bind(&profile.technical_email)
            .bind(&profile.billing_email)
            .bind(&profile.description)
            .bind(&metadata)
            .bind(&updated_at)
            .execute(&mut *target)
            .await
            .map_err(|_| "cannot write destination tenant profile")?;
        report.profiles += 1;
    }
    target
        .commit()
        .await
        .map_err(|_| "cannot commit tenant user import")?;
    Ok(report)
}
