//! Instance-wide Radar settings and the last verified response. The same
//! transaction scope protects settings changes, cache publication and local
//! overrides on SQLite, PostgreSQL and RedDB. No network work under the lock.
use super::*;

pub(crate) const CREATE_RADAR:&str = "CREATE TABLE IF NOT EXISTS redrouter_radar (record_key TEXT PRIMARY KEY, content_json TEXT NOT NULL)";
const SCOPE: &str = "redrouter:radar";
const CREDENTIAL: &str = "redrouter:radar:supporter";
const SETTINGS: &str = "settings";
const CACHE: &str = "catalog";

async fn load(db: &mut UsageSession, id: &str) -> Result<Option<String>, &'static str> {
    UsageQuery::new("SELECT content_json FROM redrouter_radar WHERE record_key=$1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .map(|row| row.get("content_json"))
        .transpose()
}

async fn save(db: &mut UsageSession, id: &str, body: &str) -> Result<(), &'static str> {
    UsageQuery::new("DELETE FROM redrouter_radar WHERE record_key=$1")
        .bind(id)
        .execute(db)
        .await?;
    UsageQuery::new("INSERT INTO redrouter_radar (record_key,content_json) VALUES ($1,$2)")
        .bind(id)
        .bind(body)
        .execute(db)
        .await?;
    Ok(())
}

fn decoded(content: Option<String>) -> Result<Value, &'static str> {
    match content {
        None => Ok(json!({})),
        Some(text) => serde_json::from_str(&text).map_err(|_| "invalid Radar record"),
    }
}

pub(super) async fn record(control: &ControlPlane, id: &str) -> Result<Value, &'static str> {
    let mut db = UsageSession::read(&control.0.database).await?;
    decoded(load(&mut db, id).await?)
}

pub(super) async fn mutate(
    control: &ControlPlane,
    id: &str,
    edit: impl FnOnce(&mut Value) -> Result<(), &'static str>,
) -> Result<Value, &'static str> {
    usage_transaction!(&control.0.database, SCOPE, async |db| {
        let mut value = decoded(load(db, id).await?)?;
        edit(&mut value)?;
        save(db, id, &value.to_string()).await?;
        Ok(value)
    })
    .await
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Settings {
    pub(super) opt_in: bool,
    pub(super) supporter: Option<String>,
    pub(super) generation: u64,
}

fn settings_from(value: Value) -> Result<Settings, &'static str> {
    serde_json::from_value(value).map_err(|_| "invalid Radar settings")
}

pub(super) async fn read_settings(control: &ControlPlane) -> Result<Settings, &'static str> {
    settings_from(record(control, SETTINGS).await?)
}

impl Settings {
    pub(super) async fn key(
        &self,
        control: &ControlPlane,
    ) -> Result<Option<Zeroizing<String>>, &'static str> {
        let Some(ciphertext) = self.supporter.as_deref() else {
            return Ok(None);
        };
        let key = decrypt_async(ciphertext, CREDENTIAL, &control.0.encryption_key).await?;
        if !valid_radar_supporter_key(&key) {
            return Err("invalid Radar supporter key");
        }
        Ok(Some(key))
    }
}

pub(crate) fn encrypt_radar_supporter_key(
    value: &str,
    secret: &str,
) -> Result<String, &'static str> {
    if !valid_radar_supporter_key(value) {
        return Err("invalid Radar supporter key");
    }
    crate::control_plane::encrypt(value, CREDENTIAL, secret)
}

pub(crate) fn valid_radar_supporter_key(value: &str) -> bool {
    value.strip_prefix("omr_").is_some_and(|hex| {
        hex.len() == 40
            && hex
                .bytes()
                .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase())
    })
}

fn mask(key: &str) -> String {
    format!("omr_****{}", &key[key.len() - 4..])
}

fn link(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|s| {
            reqwest::Url::parse(s).is_ok_and(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none()
            })
        })
        .unwrap_or_else(|| default.to_owned())
}

pub async fn radar_settings(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let control = match authorize(&state, &headers).await {
        Ok(control) => control,
        Err(response) => return response,
    };
    let result:Result<_,&'static str>=async {
        let settings=read_settings(control).await?;
        let key=settings.key(control).await?;
        Ok(json!({
            "optIn":settings.opt_in,"hasSupporterKey":key.is_some(),
            "supporterKeyMasked":key.as_ref().map(|s|mask(s)),
            "contributorClaimUrl":link("RADAR_CONTRIBUTOR_CLAIM_URL","https://radar.omniroute.online/auth/github"),
            "supporterPlansUrl":link("RADAR_SUPPORTER_PLANS_URL","https://radar.omniroute.online/planos"),
        }))
    }.await;
    no_store(match result {
        Ok(value) => Json(value).into_response(),
        Err(_) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Failed to load Radar settings",
        ),
    })
}

pub async fn update_radar_settings(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let control = match authorize(&state, &headers).await {
        Ok(control) => control,
        Err(response) => return response,
    };
    let Ok(bytes) = to_bytes(body, 16 * 1024).await else {
        return no_store(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
        ));
    };
    let Ok(mut raw) = serde_json::from_slice::<Value>(&bytes) else {
        return no_store(error(StatusCode::BAD_REQUEST, "Invalid JSON body"));
    };
    let invalid = || no_store(error(StatusCode::BAD_REQUEST, "Invalid request body"));
    let Some(input) = raw.as_object_mut() else {
        return invalid();
    };
    let opt_in = match input.get("optIn") {
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => return invalid(),
        None => None,
    };
    let supporter = match input.remove("supporterKey") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(value)) if valid_radar_supporter_key(&value) => {
            Some(Some(Zeroizing::new(value)))
        }
        _ => return invalid(),
    };
    if opt_in.is_none() && supporter.is_none() {
        return no_store(error(
            StatusCode::BAD_REQUEST,
            "At least one of optIn or supporterKey is required",
        ));
    }
    let mut result = json!({"ok":true});
    if let Some(opt) = opt_in {
        result["optIn"] = json!(opt);
    }
    if let Some(key) = &supporter {
        result["supporterKey"] = json!(key.as_ref().map(|s| mask(s)));
    }
    if update(control, opt_in, supporter).await.is_err() {
        return no_store(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Failed to update Radar settings",
        ));
    }
    if opt_in == Some(true) {
        control.spawn_radar_sync();
    }
    no_store(Json(result).into_response())
}

pub(super) async fn update(
    control: &ControlPlane,
    opt_in: Option<bool>,
    supporter: Option<Option<Zeroizing<String>>>,
) -> Result<(), &'static str> {
    let encrypted = match supporter {
        Some(Some(key)) => Some(Some(
            encrypt_async(&key, CREDENTIAL, &control.0.encryption_key).await?,
        )),
        Some(None) => Some(None),
        None => None,
    };
    usage_transaction!(&control.0.database, SCOPE, async |db| {
        let mut settings = settings_from(decoded(load(db, SETTINGS).await?)?)?;
        if let Some(enabled) = opt_in {
            settings.opt_in = enabled;
        }
        if let Some(value) = encrypted {
            settings.supporter = value;
            // Clear all four entitlements atomically with the key change.
            for channel in Channel::ALL {
                UsageQuery::new("DELETE FROM redrouter_radar WHERE record_key=$1")
                    .bind(channel.name())
                    .execute(db)
                    .await?;
            }
        }
        settings.generation = settings
            .generation
            .checked_add(1)
            .ok_or("Radar generation exhausted")?;
        save(
            db,
            SETTINGS,
            &serde_json::to_string(&settings).map_err(|_| "invalid Radar settings")?,
        )
        .await
    })
    .await
}

#[derive(Deserialize, Serialize)]
pub(super) struct Cache {
    pub(super) payload: String,
    pub(super) signature: String,
    pub(super) served_tier: String,
    pub(super) fetched_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) supporter_identity: Option<String>,
}

impl Cache {
    fn verified_auxiliary(&self, channel: Channel, key: &[u8; 32]) -> Option<auxiliary::Auxiliary> {
        if !feed::tier(&self.served_tier)
            || (channel.live_only() && self.served_tier != "live")
            || chrono::DateTime::parse_from_rfc3339(&self.fetched_at).is_err()
        {
            return None;
        }
        if channel == Channel::Intel {
            let digest = self.supporter_identity.as_deref()?.strip_prefix("radar:")?;
            if digest.len() != 64
                || !digest
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return None;
            }
        }
        auxiliary::Auxiliary::verify(channel, key, self.payload.as_bytes(), &self.signature).ok()
    }

    fn verified(&self, key: &[u8; 32]) -> Option<feed::Feed> {
        if !feed::tier(&self.served_tier)
            || chrono::DateTime::parse_from_rfc3339(&self.fetched_at).is_err()
        {
            return None;
        }
        feed::verify(key, self.payload.as_bytes(), &self.signature).ok()
    }
}

pub(super) async fn read_catalog(control: &ControlPlane) -> Result<Value, &'static str> {
    catalog_with_key(control, feed::configured_key()).await
}

pub(super) async fn catalog_with_key(
    control: &ControlPlane,
    key: Option<[u8; 32]>,
) -> Result<Value, &'static str> {
    let mut raw: Value =
        serde_json::from_str(BASELINE).map_err(|_| "invalid bundled Radar catalog")?;
    let (cache, local_state) = {
        let mut db = UsageSession::read(&control.0.database).await?;
        let Some(content) = load(&mut db, CACHE).await? else {
            return Ok(raw);
        };
        let Ok(cache) = serde_json::from_str::<Cache>(&content) else {
            return Ok(raw);
        };
        (cache, decoded(load(&mut db, "local").await?)?)
    };
    let Some(feed) = key.and_then(|key| cache.verified(&key)) else {
        return Ok(raw);
    };
    raw["meta"] = json!({"version":feed.version,"generatedAt":feed.generated_at,"tier":cache.served_tier,"fetchedAt":cache.fetched_at});
    let entries = raw["entries"]
        .as_array_mut()
        .ok_or("invalid bundled Radar entries")?;
    feed.merge(entries);
    local::apply(entries, &local_state);
    Ok(raw)
}

async fn cached(control: &ControlPlane, channel: Channel) -> Result<Option<Cache>, &'static str> {
    let mut db = UsageSession::read(&control.0.database).await?;
    Ok(load(&mut db, channel.name())
        .await?
        .and_then(|v| serde_json::from_str::<Cache>(&v).ok()))
}

pub(super) async fn read_auxiliary(
    control: &ControlPlane,
    channel: Channel,
    key: Option<[u8; 32]>,
    status: bool,
) -> Result<Value, &'static str> {
    let empty = || {
        if status {
            json!({"available":false})
        } else {
            channel.empty()
        }
    };
    let Some(key) = key else { return Ok(empty()) };
    let Some(cache) = cached(control, channel).await? else {
        return Ok(empty());
    };
    let Some(data) = cache.verified_auxiliary(channel, &key) else {
        return Ok(empty());
    };
    Ok(if status {
        data.status(&cache)
    } else {
        data.project(&cache, unix_time_ms()?)
    })
}

pub(super) async fn due(
    control: &ControlPlane,
    channel: Channel,
    key: &[u8; 32],
    now: i64,
) -> Result<bool, &'static str> {
    let Some(cache) = cached(control, channel).await? else {
        return Ok(true);
    };
    let Ok(fetched) = chrono::DateTime::parse_from_rfc3339(&cache.fetched_at) else {
        return Ok(true);
    };
    if now.saturating_sub(fetched.timestamp_millis()) >= channel.stale_ms() {
        return Ok(true);
    }
    Ok(if channel == Channel::Catalog {
        cache.verified(key).is_none()
    } else {
        cache.verified_auxiliary(channel, key).is_none()
    })
}

pub(super) async fn publish(
    control: &ControlPlane,
    generation: u64,
    key: &[u8; 32],
    feed: &feed::Feed,
    cache: &Cache,
) -> Result<bool, &'static str> {
    publish_if(control, generation, Channel::Catalog, cache, |previous| {
        previous
            .verified(key)
            .is_none_or(|old| sync::accept(&old, &previous.served_tier, feed, &cache.served_tier))
    })
    .await
}

pub(super) async fn publish_auxiliary(
    control: &ControlPlane,
    generation: u64,
    key: &[u8; 32],
    data: &auxiliary::Auxiliary,
    cache: &Cache,
) -> Result<bool, &'static str> {
    publish_if(control, generation, data.channel, cache, |previous| {
        previous
            .verified_auxiliary(data.channel, key)
            .is_none_or(|old| data.newer_than(&old))
    })
    .await
}

async fn publish_if(
    control: &ControlPlane,
    generation: u64,
    channel: Channel,
    cache: &Cache,
    accept: impl FnOnce(&Cache) -> bool,
) -> Result<bool, &'static str> {
    let id = channel.name();
    let encoded = serde_json::to_string(cache).map_err(|_| "invalid Radar cache")?;
    usage_transaction!(&control.0.database, SCOPE, async |db| {
        let current = settings_from(decoded(load(db, SETTINGS).await?)?)?;
        if !current.opt_in
            || current.generation != generation
            || (channel.live_only() && current.supporter.is_none())
        {
            return Ok(false);
        }
        if let Some(previous) = load(db, id)
            .await?
            .and_then(|v| serde_json::from_str::<Cache>(&v).ok())
        {
            if !accept(&previous) {
                return Ok(false);
            }
        }
        save(db, id, &encoded).await?;
        Ok(true)
    })
    .await
}
