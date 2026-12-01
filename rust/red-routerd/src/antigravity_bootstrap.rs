//! Antigravity project bootstrap (legacy `open-sse/services/antigravityProjectBootstrap.ts`,
//! `codeAssistSubscription.ts::extractCodeAssistOnboardTierId` and the project discovery of
//! `tokenRefresh.ts`).
//!
//! The Cloud Code Assist backend only serves a token once a project is assigned to it.
//! `loadCodeAssist` reports the assigned project; an account that was never onboarded gets
//! none, and `onboardUser` creates it. `onboardUser` is a long-running operation: an explicit
//! `done: false` is re-sent up to five times, two seconds apart, and only a settled
//! `done: true` without a project means the account must bring its own GCP project (legacy
//! #8491). Discovered projects are memoized per token, bring-your-own-project verdicts are
//! remembered for the process lifetime, and a failed onboarding backs off for five minutes
//! instead of poisoning the token. Every cache keeps at most 256 tokens, keyed by a digest of
//! the client profile and the token, never the token itself.
//!
//! The daemon runs it when an Antigravity session is imported and when its token is refreshed
//! while the session has no usable project, and persists a discovered project into the
//! session metadata (`projectId`).
use super::*;
use crate::antigravity_headers::{self, ClientProfile};

/// Legacy `ANTIGRAVITY_REQUIRES_MANUAL_PROJECT`: a control signal, never a project.
pub(crate) const REQUIRES_MANUAL_PROJECT: &str = "__REQUIRES_GCP_PROJECT__";
const DEFAULT_TIER_ID: &str = "legacy-tier";
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(8);
const ONBOARD_TIMEOUT: Duration = Duration::from_secs(15);
const ONBOARD_POLL_MAX_ATTEMPTS: u32 = 5;
/// Legacy `ONBOARD_POLL_INTERVAL_MS`.
pub(super) const ONBOARD_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Legacy `ONBOARD_RETRY_BACKOFF_MS`.
const ONBOARD_RETRY_BACKOFF: Duration = Duration::from_secs(5 * 60);
/// Legacy `MAX_CACHE_SIZE`.
const MAX_CACHE_SIZE: usize = 256;
const MAX_PROJECT_ID_LENGTH: usize = 256;

type CacheKey = [u8; 32];

/// Legacy `isUsableAntigravityProjectId`, with the daemon's identifier bounds: a trimmed,
/// non-empty id that is not the bring-your-own-project sentinel.
pub(crate) fn usable_project_id(value: Option<&serde_json::Value>) -> Option<&str> {
    value
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| {
            !value.is_empty()
                && *value != REQUIRES_MANUAL_PROJECT
                && value.len() <= MAX_PROJECT_ID_LENGTH
                && !value.chars().any(char::is_control)
        })
}

/// `cloudaicompanionProject` as a plain string or an object with an `id`.
fn companion_project(value: Option<&serde_json::Value>) -> Option<String> {
    let project = match value {
        Some(serde_json::Value::Object(object)) => object.get("id"),
        other => other,
    };
    usable_project_id(project).map(str::to_owned)
}

/// The project of a `loadCodeAssist` answer.
fn load_code_assist_project(value: &serde_json::Value) -> Option<String> {
    companion_project(value.get("cloudaicompanionProject"))
}

/// Legacy `extractProjectIdFromOnboardResponse`: the operation envelope nests the project under
/// `response`, some answers carry it at the top level.
fn onboard_project(value: &serde_json::Value) -> Option<String> {
    let nested = value
        .get("response")
        .and_then(|response| response.get("cloudaicompanionProject"))
        .filter(|project| !project.is_null());
    companion_project(nested.or_else(|| value.get("cloudaicompanionProject")))
}

fn tier_field<'a>(tier: Option<&'a serde_json::Value>, field: &str) -> Option<&'a str> {
    tier.filter(|tier| tier.is_object())
        .and_then(|tier| tier.get(field))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Legacy `extractCodeAssistOnboardTierId`: the paid tier, the current tier unless some tiers
/// are ineligible, the default allowed tier, the current tier, then `legacy-tier`.
pub(crate) fn onboard_tier_id(subscription: &serde_json::Value) -> String {
    let empty = serde_json::Map::new();
    let subscription = subscription.as_object().unwrap_or(&empty);
    if let Some(id) = tier_field(subscription.get("paidTier"), "id") {
        return id.to_owned();
    }
    let ineligible = subscription
        .get("ineligibleTiers")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|tiers| !tiers.is_empty());
    if !ineligible {
        if let Some(id) = tier_field(subscription.get("currentTier"), "id") {
            return id.to_owned();
        }
    }
    let default_tier = subscription
        .get("allowedTiers")
        .and_then(serde_json::Value::as_array)
        .and_then(|tiers| {
            tiers.iter().find(|tier| {
                tier.get("isDefault").is_some_and(|value| match value {
                    serde_json::Value::Bool(value) => *value,
                    serde_json::Value::Null => false,
                    serde_json::Value::Number(number) => number.as_f64() != Some(0.0),
                    serde_json::Value::String(text) => !text.is_empty(),
                    _ => true,
                })
            })
        });
    if let Some(id) = tier_field(default_tier, "id") {
        return id.to_owned();
    }
    if let Some(id) = tier_field(subscription.get("currentTier"), "id") {
        return id.to_owned();
    }
    DEFAULT_TIER_ID.to_owned()
}

/// What the bootstrap learned about a token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Discovery {
    Project(String),
    /// Google settled the onboarding without a project: the operator must enter one.
    RequiresManualProject,
    /// Nothing was discovered; a later attempt may succeed.
    Unavailable,
}

enum OnboardStatus {
    Onboarded,
    RequiresManualProject,
    Failed,
}

/// The endpoints and pacing of one bootstrap.
pub(super) struct Endpoints<'a> {
    pub(super) load_code_assist: &'a [reqwest::Url],
    pub(super) onboard: &'a [reqwest::Url],
    pub(super) poll_interval: Duration,
}

/// The per-token memory of the legacy module (process lifetime, LRU bounded).
#[derive(Default)]
pub(super) struct Bootstrap {
    state: StdMutex<State>,
}

#[derive(Default)]
struct State {
    /// Discovered projects, oldest first.
    projects: Vec<(CacheKey, String)>,
    /// Tokens Google told to bring their own project, oldest first.
    requires_manual: Vec<CacheKey>,
    /// When the last onboarding of a token failed, oldest first.
    failures: Vec<(CacheKey, Instant)>,
    /// One onboarding at a time per token (legacy `onboardLocks`).
    locks: HashMap<CacheKey, Arc<tokio::sync::Mutex<()>>>,
}

impl State {
    fn project(&mut self, key: &CacheKey) -> Option<String> {
        let index = self
            .projects
            .iter()
            .position(|(candidate, _)| candidate == key)?;
        // Touch on read: the entry moves to the newest position.
        let entry = self.projects.remove(index);
        let project = entry.1.clone();
        self.projects.push(entry);
        Some(project)
    }

    fn remember_project(&mut self, key: CacheKey, project: String) {
        self.projects.retain(|(candidate, _)| *candidate != key);
        if self.projects.len() >= MAX_CACHE_SIZE {
            self.projects.remove(0);
        }
        self.projects.push((key, project));
    }

    fn requires_manual(&self, key: &CacheKey) -> bool {
        self.requires_manual.contains(key)
    }

    fn mark_requires_manual(&mut self, key: CacheKey) {
        if self.requires_manual.contains(&key) {
            return;
        }
        if self.requires_manual.len() >= MAX_CACHE_SIZE {
            self.requires_manual.remove(0);
        }
        self.requires_manual.push(key);
    }

    fn mark_failure(&mut self, key: CacheKey, now: Instant) {
        self.failures.retain(|(candidate, _)| *candidate != key);
        if self.failures.len() >= MAX_CACHE_SIZE {
            self.failures.remove(0);
        }
        self.failures.push((key, now));
    }

    fn clear_failure(&mut self, key: &CacheKey) {
        self.failures.retain(|(candidate, _)| candidate != key);
    }

    /// Legacy `isOnboardOnBackoff`: an expired failure is forgotten.
    fn on_backoff(&mut self, key: &CacheKey, now: Instant) -> bool {
        let Some(index) = self
            .failures
            .iter()
            .position(|(candidate, _)| candidate == key)
        else {
            return false;
        };
        if now.saturating_duration_since(self.failures[index].1) >= ONBOARD_RETRY_BACKOFF {
            self.failures.remove(index);
            return false;
        }
        true
    }
}

fn cache_key(token: &str, profile: ClientProfile) -> CacheKey {
    let mut digest = Sha256::new();
    digest.update(profile.as_str().as_bytes());
    digest.update(b":");
    digest.update(token.as_bytes());
    digest.finalize().into()
}

fn bootstrap_request(
    client: &reqwest::Client,
    url: &reqwest::Url,
    token: &str,
    profile: ClientProfile,
    body: String,
    timeout: Duration,
) -> reqwest::RequestBuilder {
    let mut request = client.post(url.clone()).timeout(timeout).body(body);
    for (name, value) in antigravity_headers::content_headers(profile, Some(token)) {
        request = request.header(name, value);
    }
    request
}

fn metadata() -> serde_json::Value {
    antigravity_headers::load_code_assist_metadata(std::env::consts::OS, std::env::consts::ARCH)
}

/// Legacy `tryLoadCodeAssist`: each endpoint in order until one names a project. The tier
/// comes from the last endpoint when it answered without a project, else it is `legacy-tier`.
async fn load_code_assist(
    client: &reqwest::Client,
    urls: &[reqwest::Url],
    token: &str,
    profile: ClientProfile,
) -> (Option<String>, String) {
    let body = serde_json::json!({"metadata": metadata()}).to_string();
    for (index, url) in urls.iter().enumerate() {
        let request =
            bootstrap_request(client, url, token, profile, body.clone(), BOOTSTRAP_TIMEOUT);
        let Ok(response) = request.send().await else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(bytes) = read_bounded_response(response, OAUTH_REFRESH_MAX_BODY_BYTES).await else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        let tier = onboard_tier_id(&value);
        if let Some(project) = load_code_assist_project(&value) {
            return (Some(project), tier);
        }
        if index + 1 == urls.len() {
            return (None, tier);
        }
    }
    (None, DEFAULT_TIER_ID.to_owned())
}

/// Legacy `tryOnboardUser`: an explicit `done: false` is polled again, a settled answer with a
/// project is an onboarding, one without is a bring-your-own-project verdict, and a failed
/// endpoint moves to the next.
async fn onboard_user(
    client: &reqwest::Client,
    endpoints: &Endpoints<'_>,
    token: &str,
    profile: ClientProfile,
    tier: &str,
) -> OnboardStatus {
    let body = serde_json::json!({"tier_id": tier, "metadata": metadata()}).to_string();
    for url in endpoints.onboard {
        for attempt in 1..=ONBOARD_POLL_MAX_ATTEMPTS {
            let request =
                bootstrap_request(client, url, token, profile, body.clone(), ONBOARD_TIMEOUT);
            let Ok(response) = request.send().await else {
                break;
            };
            if !response.status().is_success() {
                break;
            }
            let Ok(bytes) = read_bounded_response(response, OAUTH_REFRESH_MAX_BODY_BYTES).await
            else {
                break;
            };
            // An unreadable body reads as `null`, as the legacy `response.json().catch`.
            let value = serde_json::from_slice::<serde_json::Value>(&bytes)
                .unwrap_or(serde_json::Value::Null);
            if value.get("done") == Some(&serde_json::Value::Bool(false)) {
                if attempt < ONBOARD_POLL_MAX_ATTEMPTS {
                    tokio::time::sleep(endpoints.poll_interval).await;
                    continue;
                }
                break;
            }
            return if onboard_project(&value).is_some() {
                OnboardStatus::Onboarded
            } else {
                OnboardStatus::RequiresManualProject
            };
        }
    }
    OnboardStatus::Failed
}

impl Bootstrap {
    /// Legacy `ensureAntigravityProjectAssigned`.
    pub(super) async fn ensure_project(
        &self,
        client: &reqwest::Client,
        endpoints: &Endpoints<'_>,
        token: &str,
        profile: ClientProfile,
    ) -> Discovery {
        let key = cache_key(token, profile);
        if let Some(project) = self.lock_state().project(&key) {
            return Discovery::Project(project);
        }
        let (project, tier) =
            load_code_assist(client, endpoints.load_code_assist, token, profile).await;
        if let Some(project) = project {
            self.lock_state().remember_project(key, project.clone());
            return Discovery::Project(project);
        }
        if self.lock_state().requires_manual(&key) {
            return Discovery::RequiresManualProject;
        }
        if self.lock_state().on_backoff(&key, Instant::now()) {
            return Discovery::Unavailable;
        }
        let lock = self
            .lock_state()
            .locks
            .entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let guard = lock.lock().await;
        // A concurrent caller may have settled this token while this one waited; it shares
        // that outcome instead of onboarding again.
        let settled = {
            let mut state = self.lock_state();
            if let Some(project) = state.project(&key) {
                Some(Discovery::Project(project))
            } else if state.requires_manual(&key) {
                Some(Discovery::RequiresManualProject)
            } else if state.on_backoff(&key, Instant::now()) {
                Some(Discovery::Unavailable)
            } else {
                None
            }
        };
        let outcome = match settled {
            Some(outcome) => outcome,
            None => {
                self.onboard(client, endpoints, token, profile, &tier, key)
                    .await
            }
        };
        drop(guard);
        let mut state = self.lock_state();
        if state
            .locks
            .get(&key)
            .is_some_and(|current| Arc::ptr_eq(current, &lock) && Arc::strong_count(current) <= 2)
        {
            state.locks.remove(&key);
        }
        outcome
    }

    async fn onboard(
        &self,
        client: &reqwest::Client,
        endpoints: &Endpoints<'_>,
        token: &str,
        profile: ClientProfile,
        tier: &str,
        key: CacheKey,
    ) -> Discovery {
        match onboard_user(client, endpoints, token, profile, tier).await {
            OnboardStatus::RequiresManualProject => {
                self.lock_state().mark_requires_manual(key);
                return Discovery::RequiresManualProject;
            }
            OnboardStatus::Onboarded => {
                if let (Some(project), _) =
                    load_code_assist(client, endpoints.load_code_assist, token, profile).await
                {
                    let mut state = self.lock_state();
                    state.remember_project(key, project.clone());
                    state.clear_failure(&key);
                    return Discovery::Project(project);
                }
            }
            OnboardStatus::Failed => {}
        }
        self.lock_state().mark_failure(key, Instant::now());
        Discovery::Unavailable
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl ControlPlane {
    /// Runs the bootstrap for an Antigravity token with the daemon's endpoints.
    pub(super) async fn agy_discover_project(
        &self,
        access_token: &str,
        profile: ClientProfile,
    ) -> Discovery {
        let config = &self.0.oauth_refresh;
        let endpoints = Endpoints {
            load_code_assist: std::slice::from_ref(&config.agy_load_code_assist_endpoint),
            onboard: std::slice::from_ref(&config.agy_onboard_endpoint),
            poll_interval: config.agy_onboard_poll_interval,
        };
        self.0
            .agy_bootstrap
            .ensure_project(
                &self.0.oauth_refresh_client,
                &endpoints,
                access_token,
                profile,
            )
            .await
    }

    /// The session of an Antigravity account at its current revision: its client profile and
    /// whether it already names a usable project. `None` when the account has no session.
    pub(super) async fn agy_session_state(
        &self,
        provider: &StoredProvider,
    ) -> Result<Option<(ClientProfile, bool)>, &'static str> {
        let Some(metadata) = self.agy_session_metadata(provider).await? else {
            return Ok(None);
        };
        Ok(Some((
            agy_session_profile(&metadata),
            usable_project_id(metadata.get("projectId")).is_some(),
        )))
    }

    async fn agy_session_metadata(
        &self,
        provider: &StoredProvider,
    ) -> Result<Option<serde_json::Value>, &'static str> {
        let Some(session) =
            self.0
                .database
                .provider_sessions()
                .await?
                .into_iter()
                .find(|session| {
                    session.provider_id == provider.id
                        && session.revision == provider.updated_at
                        && session.provider == "agy"
                })
        else {
            return Ok(None);
        };
        let aad = format!("{}:oauth-session", provider.id);
        let metadata = decrypt_async(
            &session.session_ciphertext,
            &aad,
            self.0.encryption_key.as_str(),
        )
        .await?;
        serde_json::from_str(metadata.as_str())
            .map(Some)
            .map_err(|_| "invalid Antigravity session metadata")
    }

    /// Legacy `tokenRefresh.ts` discovery after a refresh: an account whose session names no
    /// usable project discovers one with the new token and keeps it in the session. The caller
    /// holds the control-plane mutation lock and reloads the snapshot afterwards. A changed
    /// revision, or a project that appeared meanwhile, is left alone.
    pub(super) async fn persist_agy_session_project(
        &self,
        provider: &StoredProvider,
        project: &str,
    ) -> Result<(), &'static str> {
        let current = self
            .0
            .database
            .providers()
            .await?
            .into_iter()
            .find(|candidate| candidate.id == provider.id);
        if current.is_none_or(|current| current.updated_at != provider.updated_at) {
            return Ok(());
        }
        let Some(mut metadata) = self.agy_session_metadata(provider).await? else {
            return Ok(());
        };
        if usable_project_id(metadata.get("projectId")).is_some() {
            return Ok(());
        }
        let Some(object) = metadata.as_object_mut() else {
            return Err("invalid Antigravity session metadata");
        };
        object.insert("projectId".to_owned(), serde_json::json!(project));
        // A discovered project clears the recorded discovery failure (legacy
        // persistDiscoveredAntigravityProjectId resets the error markers).
        object.remove(PROJECT_DISCOVERY_KEY);
        self.write_agy_session(provider, &metadata).await
    }

    /// Records why the account has no project (legacy `errorCode`
    /// `missing_project_id` with its reason), when it changed. A changed
    /// revision or a project that appeared meanwhile is left alone. The caller
    /// holds the control-plane mutation lock.
    async fn record_agy_project_discovery(
        &self,
        provider: &StoredProvider,
        reason: &'static str,
    ) -> Result<(), &'static str> {
        let current = self
            .0
            .database
            .providers()
            .await?
            .into_iter()
            .find(|candidate| candidate.id == provider.id);
        if current.is_none_or(|current| current.updated_at != provider.updated_at) {
            return Ok(());
        }
        let Some(mut metadata) = self.agy_session_metadata(provider).await? else {
            return Ok(());
        };
        if usable_project_id(metadata.get("projectId")).is_some()
            || metadata
                .get(PROJECT_DISCOVERY_KEY)
                .and_then(serde_json::Value::as_str)
                == Some(reason)
        {
            return Ok(());
        }
        let Some(object) = metadata.as_object_mut() else {
            return Err("invalid Antigravity session metadata");
        };
        object.insert(PROJECT_DISCOVERY_KEY.to_owned(), serde_json::json!(reason));
        self.write_agy_session(provider, &metadata).await
    }

    async fn write_agy_session(
        &self,
        provider: &StoredProvider,
        metadata: &serde_json::Value,
    ) -> Result<(), &'static str> {
        let aad = format!("{}:oauth-session", provider.id);
        let session_ciphertext =
            encrypt_async(&metadata.to_string(), &aad, self.0.encryption_key.as_str()).await?;
        self.0
            .database
            .upsert_provider_session(&StoredProviderSession {
                provider_id: provider.id.clone(),
                provider: "agy".to_owned(),
                session_ciphertext,
                revision: provider.updated_at,
            })
            .await
    }

    /// Legacy `AntigravityExecutor.transformRequest` for an account whose
    /// routed snapshot has no Cloud Code project: the project stored since, a
    /// project discovered now (kept in the session and the snapshots
    /// reloaded), or why there is none (recorded for the operator).
    pub(crate) async fn agy_request_project(&self, provider_id: &str) -> AgyRequestProject {
        self.resolve_agy_request_project(provider_id)
            .await
            .unwrap_or(AgyRequestProject::Missing)
    }

    async fn resolve_agy_request_project(
        &self,
        provider_id: &str,
    ) -> Result<AgyRequestProject, &'static str> {
        let provider = self
            .0
            .database
            .providers()
            .await?
            .into_iter()
            .find(|candidate| candidate.id == provider_id && candidate.provider == "agy")
            .ok_or("provider configuration not found")?;
        let Some(metadata) = self.agy_session_metadata(&provider).await? else {
            return Ok(AgyRequestProject::Missing);
        };
        if let Some(project) = usable_project_id(metadata.get("projectId")) {
            return Ok(AgyRequestProject::Project(project.to_owned()));
        }
        let access_token = decrypt_async(
            &provider.credential_ciphertext,
            &provider.id,
            self.0.encryption_key.as_str(),
        )
        .await?;
        let discovery = self
            .agy_discover_project(access_token.as_str(), agy_session_profile(&metadata))
            .await;
        let _mutation = self.0.mutation.lock().await;
        match discovery {
            Discovery::Project(project) => {
                self.persist_agy_session_project(&provider, &project)
                    .await?;
                // Later requests route with the project; this one already has it.
                if self.refresh().await.is_err() {
                    *self.0.current.write().await = None;
                } else if self.refresh_routes().await.is_err() {
                    *self.0.routes.write().await = RouteSnapshot::Unavailable;
                }
                Ok(AgyRequestProject::Project(project))
            }
            Discovery::RequiresManualProject => {
                self.record_agy_project_discovery(&provider, REQUIRES_MANUAL_PROJECT_REASON)
                    .await?;
                Ok(AgyRequestProject::RequiresManualProject)
            }
            Discovery::Unavailable => {
                self.record_agy_project_discovery(&provider, DISCOVERY_FAILED_REASON)
                    .await?;
                Ok(AgyRequestProject::Missing)
            }
        }
    }

    /// The Antigravity accounts whose current session names no usable project,
    /// with the reason the operator sees (legacy `antigravityDegradedProjectState`:
    /// a recorded discovery failure, else bring your own project).
    pub(super) async fn agy_project_issues(
        &self,
    ) -> Result<HashMap<(String, i64), AntigravityProjectIssue>, &'static str> {
        let mut issues = HashMap::new();
        for session in self.0.database.provider_sessions().await? {
            if session.provider != "agy" {
                continue;
            }
            let aad = format!("{}:oauth-session", session.provider_id);
            let Ok(metadata) = decrypt_async(
                &session.session_ciphertext,
                &aad,
                self.0.encryption_key.as_str(),
            )
            .await
            else {
                continue;
            };
            let Ok(metadata) = serde_json::from_str::<serde_json::Value>(metadata.as_str()) else {
                continue;
            };
            if usable_project_id(metadata.get("projectId")).is_some() {
                continue;
            }
            let failed = metadata
                .get(PROJECT_DISCOVERY_KEY)
                .and_then(serde_json::Value::as_str)
                == Some(DISCOVERY_FAILED_REASON);
            issues.insert(
                (session.provider_id, session.revision),
                AntigravityProjectIssue {
                    error_code: "missing_project_id",
                    reason: if failed {
                        DISCOVERY_FAILED_REASON
                    } else {
                        REQUIRES_MANUAL_PROJECT_REASON
                    },
                    message: if failed {
                        DISCOVERY_FAILED_WARNING
                    } else {
                        BYOP_WARNING
                    },
                },
            );
        }
        Ok(issues)
    }
}

/// Session metadata key holding why discovery found no project.
const PROJECT_DISCOVERY_KEY: &str = "projectDiscovery";
/// Legacy `projectDiscoveryOutcome` values.
pub(super) const REQUIRES_MANUAL_PROJECT_REASON: &str = "requires_manual_project";
pub(super) const DISCOVERY_FAILED_REASON: &str = "discovery_failed";
/// Legacy `BYOP_WARNING` (`src/lib/oauth/antigravityProjectGate.ts`).
const BYOP_WARNING: &str = "Connected, but Google did not assign a Cloud Code project to this account (BYOP). Create a GCP Project at console.cloud.google.com and complete Gemini Code Assist onboarding; the account is marked degraded until then and cannot serve requests.";
/// Legacy `DISCOVERY_FAILED_WARNING`.
const DISCOVERY_FAILED_WARNING: &str = "Connected, but the Google Cloud Code projectId could not be discovered during login (loadCodeAssist/onboardUser failed). The account is marked degraded; discovery retries automatically on the first request.";

/// What a request routed to an Antigravity account without a project gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AgyRequestProject {
    Project(String),
    /// Legacy 422 `gcp_project_required`.
    RequiresManualProject,
    /// Legacy 422 `missing_project_id`.
    Missing,
}

/// The discovery reason recorded at import for a session without a project.
pub(super) fn discovery_reason(discovery: &Discovery) -> Option<&'static str> {
    match discovery {
        Discovery::Project(_) => None,
        Discovery::RequiresManualProject => Some(REQUIRES_MANUAL_PROJECT_REASON),
        Discovery::Unavailable => Some(DISCOVERY_FAILED_REASON),
    }
}

/// Sessions written before the profile marker are CLI sessions.
pub(super) fn agy_session_profile(metadata: &serde_json::Value) -> ClientProfile {
    match metadata.get("clientProfile") {
        None | Some(serde_json::Value::Null) => ClientProfile::Cli,
        value => ClientProfile::normalize(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_onboard_tier_follows_the_legacy_order() {
        assert_eq!(onboard_tier_id(&json!({})), "legacy-tier");
        assert_eq!(onboard_tier_id(&json!(null)), "legacy-tier");
        assert_eq!(onboard_tier_id(&json!([1])), "legacy-tier");
        assert_eq!(
            onboard_tier_id(&json!({"paidTier":{"id":" g1-pro "},"currentTier":{"id":"free"}})),
            "g1-pro"
        );
        assert_eq!(
            onboard_tier_id(&json!({"paidTier":{"id":""},"currentTier":{"id":"standard-tier"}})),
            "standard-tier"
        );
        // Ineligible tiers skip the current tier in favor of the default allowed one.
        assert_eq!(
            onboard_tier_id(&json!({
                "ineligibleTiers":[{"reasonCode":"x"}],
                "currentTier":{"id":"standard-tier"},
                "allowedTiers":[{"id":"free-tier"},{"id":"legacy","isDefault":true}]
            })),
            "legacy"
        );
        // Without a default allowed tier, the current tier still wins over the fallback.
        assert_eq!(
            onboard_tier_id(&json!({
                "ineligibleTiers":[{}],
                "currentTier":{"id":"standard-tier"},
                "allowedTiers":[{"id":"free-tier"}]
            })),
            "standard-tier"
        );
        assert_eq!(
            onboard_tier_id(&json!({"ineligibleTiers":[],"currentTier":{"id":"cur"}})),
            "cur"
        );
        assert_eq!(
            onboard_tier_id(
                &json!({"allowedTiers":[{"id":"a","isDefault":0},{"id":"b","isDefault":"yes"}]})
            ),
            "b"
        );
        assert_eq!(onboard_tier_id(&json!({"paidTier":"g1"})), "legacy-tier");
    }

    #[test]
    fn projects_are_read_from_strings_objects_and_the_operation_envelope() {
        assert_eq!(
            load_code_assist_project(&json!({"cloudaicompanionProject":" p-1 "})),
            Some("p-1".to_owned())
        );
        assert_eq!(
            load_code_assist_project(&json!({"cloudaicompanionProject":{"id":"p-2"}})),
            Some("p-2".to_owned())
        );
        assert_eq!(
            load_code_assist_project(&json!({"cloudaicompanionProject":""})),
            None
        );
        assert_eq!(
            load_code_assist_project(&json!({"cloudaicompanionProject":REQUIRES_MANUAL_PROJECT})),
            None
        );
        assert_eq!(load_code_assist_project(&json!({})), None);
        assert_eq!(
            onboard_project(
                &json!({"done":true,"response":{"cloudaicompanionProject":{"id":"n"}}})
            ),
            Some("n".to_owned())
        );
        assert_eq!(
            onboard_project(&json!({"done":true,"cloudaicompanionProject":"top"})),
            Some("top".to_owned())
        );
        assert_eq!(onboard_project(&json!({"done":true,"response":{}})), None);
        assert_eq!(onboard_project(&json!(null)), None);
    }

    #[test]
    fn the_sentinel_and_blank_ids_are_not_usable_projects() {
        assert_eq!(usable_project_id(Some(&json!(" proj "))), Some("proj"));
        assert_eq!(usable_project_id(Some(&json!("  "))), None);
        assert_eq!(
            usable_project_id(Some(&json!(REQUIRES_MANUAL_PROJECT))),
            None
        );
        assert_eq!(usable_project_id(Some(&json!(7))), None);
        assert_eq!(usable_project_id(Some(&json!("a\u{7}b"))), None);
        assert_eq!(usable_project_id(Some(&json!("x".repeat(257)))), None);
        assert_eq!(usable_project_id(None), None);
    }

    #[test]
    fn caches_are_bounded_and_touched_on_read() {
        let mut state = State::default();
        let key = |index: usize| cache_key(&format!("token-{index}"), ClientProfile::Cli);
        for index in 0..MAX_CACHE_SIZE {
            state.remember_project(key(index), format!("p{index}"));
        }
        assert_eq!(state.project(&key(0)).as_deref(), Some("p0"));
        state.remember_project(key(MAX_CACHE_SIZE), "new".to_owned());
        assert_eq!(state.projects.len(), MAX_CACHE_SIZE);
        // Token 1 was the oldest after token 0 was read.
        assert_eq!(state.project(&key(1)), None);
        assert_eq!(state.project(&key(0)).as_deref(), Some("p0"));
        assert_ne!(
            cache_key("token", ClientProfile::Cli),
            cache_key("token", ClientProfile::Ide)
        );
        for index in 0..=MAX_CACHE_SIZE {
            state.mark_requires_manual(key(index));
        }
        assert_eq!(state.requires_manual.len(), MAX_CACHE_SIZE);
        assert!(!state.requires_manual(&key(0)));
        assert!(state.requires_manual(&key(MAX_CACHE_SIZE)));
    }

    #[test]
    fn a_failed_onboarding_backs_off_for_five_minutes() {
        let mut state = State::default();
        let key = cache_key("token", ClientProfile::Cli);
        let start = Instant::now();
        assert!(!state.on_backoff(&key, start));
        state.mark_failure(key, start);
        assert!(state.on_backoff(&key, start + Duration::from_secs(299)));
        assert!(!state.on_backoff(&key, start + Duration::from_secs(300)));
        // The expired marker is forgotten.
        assert!(state.failures.is_empty());
        state.mark_failure(key, start);
        state.clear_failure(&key);
        assert!(!state.on_backoff(&key, start));
    }

    #[test]
    fn session_profiles_default_to_cli() {
        assert_eq!(agy_session_profile(&json!({})), ClientProfile::Cli);
        assert_eq!(
            agy_session_profile(&json!({"clientProfile":null})),
            ClientProfile::Cli
        );
        assert_eq!(
            agy_session_profile(&json!({"clientProfile":"ide"})),
            ClientProfile::Ide
        );
        assert_eq!(
            agy_session_profile(&json!({"clientProfile":"harness"})),
            ClientProfile::Cli
        );
    }
}
