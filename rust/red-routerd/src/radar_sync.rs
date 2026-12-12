//! src/lib/radar/{sync,scheduler}.ts. Only the operator's configuration can
//! select a feed. Never return URLs, response bodies or reqwest errors.
use super::*;
use crate::control_plane::proxy_subscriptions::{address_blocked, fetch_url_allowed};
use std::cmp::Ordering;
use std::sync::atomic::Ordering as AtomicOrdering;
use std::time::Duration;

const DEFAULT_BASE: &str = "https://radar.omniroute.online";
const BODY_LIMIT: usize = 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

pub async fn radar_referrals(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    get_auxiliary(&state, &headers, Channel::Referrals).await
}

pub async fn radar_offers(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    get_auxiliary(&state, &headers, Channel::Offers).await
}

pub async fn radar_intel(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    get_auxiliary(&state, &headers, Channel::Intel).await
}

pub async fn sync_radar(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    trigger(state, headers, body, Some(Channel::Catalog)).await
}

pub async fn sync_radar_offers(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    trigger(state, headers, body, Some(Channel::Offers)).await
}

pub async fn sync_radar_intel(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    trigger(state, headers, body, Some(Channel::Intel)).await
}

pub async fn sync_radar_all(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    trigger(state, headers, body, None).await
}
async fn get_auxiliary(state: &ProxyState, headers: &HeaderMap, channel: Channel) -> Response {
    let control = match authorize(state, headers).await {
        Ok(control) => control,
        Err(response) => return response,
    };
    if channel == Channel::Referrals {
        // A failed refresh must not hide the previous verified snapshot.
        let _ = run(control, channel, true).await;
    }
    no_store(
        match store::read_auxiliary(control, channel, feed::configured_key(), false).await {
            Ok(value) => Json(value).into_response(),
            Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "Failed to load Radar feed"),
        },
    )
}

async fn trigger(
    state: ProxyState,
    headers: HeaderMap,
    body: Body,
    channel: Option<Channel>,
) -> Response {
    let control = match authorize(&state, &headers).await {
        Ok(c) => c,
        Err(response) => return response,
    };
    let oversized = || {
        no_store(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
        ))
    };
    let invalid = || no_store(error(StatusCode::BAD_REQUEST, "Invalid request body"));
    if headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return oversized();
    }
    let mut bytes = Vec::new();
    let mut chunks = body.into_data_stream();
    while let Some(chunk) = chunks.next().await {
        let Ok(chunk) = chunk else { return invalid() };
        if chunk.len() > BODY_LIMIT - bytes.len() {
            return oversized();
        }
        bytes.extend_from_slice(&chunk);
    }
    let Ok(raw) = std::str::from_utf8(&bytes) else {
        return invalid();
    };
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if !js_trim(raw).is_empty() && !serde_json::from_str::<Value>(raw).is_ok_and(|v| v == json!({}))
    {
        return invalid();
    }
    let value = if let Some(kind) = channel {
        run(control, kind, false)
            .await
            .unwrap_or_else(|_| failure("Radar sync failed"))
    } else {
        // Legacy sync-all returns an independent result per feed, in order.
        let mut results = json!({});
        for kind in Channel::ALL {
            results[kind.name()] = run(control, kind, false)
                .await
                .unwrap_or_else(|_| failure("Radar sync failed"));
        }
        results
    };
    no_store(Json(value).into_response())
}

fn failure(reason: &str) -> Value {
    json!({"status":"error","reason":reason})
}

fn endpoint(base: &str, allow_private: bool, channel: Channel) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(&format!(
        "{}/v1/{}/latest",
        base.trim_end_matches('/'),
        channel.name()
    ))
    .ok()?;
    let loopback = allow_private
        && match url.host()? {
            url::Host::Ipv4(ip) => ip.is_loopback(),
            url::Host::Ipv6(ip) => ip.is_loopback(),
            _ => false,
        };
    if !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
        || (url.scheme() != "https" && !loopback)
        || !fetch_url_allowed(&url, loopback)
    {
        return None;
    }
    Some(url)
}

async fn client(url: &reqwest::Url) -> Result<reqwest::Client, &'static str> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .timeout(TIMEOUT);
    if let Some(url::Host::Domain(domain)) = url.host() {
        let port = url.port_or_known_default().ok_or("invalid port")?;
        let addresses: Vec<_> = tokio::net::lookup_host((domain, port))
            .await
            .map_err(|_| "cannot resolve Radar host")?
            .collect();
        if addresses.is_empty()
            || addresses
                .iter()
                .any(|addr| address_blocked(addr.ip(), false))
        {
            return Err("Radar host is not public");
        }
        builder = builder.resolve_to_addrs(domain, &addresses);
    }
    builder.build().map_err(|_| "cannot create Radar client")
}

struct Download {
    bytes: Vec<u8>,
    signature: String,
    tier: Option<String>,
}

async fn fetch(url: reqwest::Url, key: Option<&str>, channel: Channel) -> Result<Download, Value> {
    let failed = || failure("Feed request failed");
    let oversized = || json!({"status":"too_large"});
    let mut request = client(&url).await.map_err(|_| failed())?.get(url);
    if channel == Channel::Catalog {
        request = request.header("x-omniroute-radar-schema", "2");
    }
    if let Some(value) = key {
        request = request.bearer_auth(value);
    }
    let mut response = request.send().await.map_err(|_| failed())?;
    if !response.status().is_success() {
        let prefix = match channel {
            Channel::Catalog => "Feed",
            Channel::Referrals => "Referrals feed",
            Channel::Offers => "Offers feed",
            Channel::Intel => "Intel feed",
        };
        return Err(failure(&format!(
            "{prefix} request failed with status {}",
            response.status().as_u16()
        )));
    }
    if response
        .content_length()
        .is_some_and(|len| len > feed::MAX_BYTES as u64)
    {
        return Err(oversized());
    }
    let header = |name: &str| {
        response
            .headers()
            .get(name)?
            .to_str()
            .ok()
            .map(str::to_owned)
    };
    let signature = header("x-omniroute-feed-signature").unwrap_or_default();
    let tier = header("x-omniroute-feed-tier").filter(|value| feed::tier(value));
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| failed())? {
        if chunk.len() > feed::MAX_BYTES - bytes.len() {
            return Err(oversized());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Download {
        bytes,
        signature,
        tier,
    })
}

pub(super) fn version_cmp(a: &str, b: &str) -> Ordering {
    // Compare decimal components without truncating very large build numbers.
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        let (left, right) = (a.next(), b.next());
        if left.is_none() && right.is_none() {
            return Ordering::Equal;
        }
        let left = left.unwrap_or_default().trim_start_matches('0');
        let right = right.unwrap_or_default().trim_start_matches('0');
        let cmp = left.len().cmp(&right.len()).then_with(|| left.cmp(right));
        if cmp != Ordering::Equal {
            return cmp;
        }
    }
}

pub(super) fn accept(
    old: &feed::Feed,
    previous_tier: &str,
    new: &feed::Feed,
    served_tier: &str,
) -> bool {
    // The response header, not the default body tier, is authoritative.
    if previous_tier == "live" && served_tier == "community" {
        return true;
    }
    match version_cmp(&new.version, &old.version) {
        Ordering::Greater => true,
        Ordering::Equal => previous_tier == served_tier && old.schema == 1 && new.schema == 2,
        Ordering::Less => false,
    }
}

async fn sync_with(
    control: &ControlPlane,
    settings: &store::Settings,
    channel: Channel,
    url: reqwest::Url,
    public_key: &[u8; 32],
) -> Result<Value, &'static str> {
    if !settings.opt_in {
        return Ok(json!({"status":"opt_out"}));
    }
    if channel.live_only() && settings.supporter.is_none() {
        return Ok(json!({"status":"no_key"}));
    }
    let supporter = settings.key(control).await?;
    let identity = if channel == Channel::Intel {
        supporter
            .as_ref()
            .map(|key| format!("radar:{:x}", Sha256::digest(key.as_bytes())))
    } else {
        None
    };
    // Decryption can queue behind other credential work. Don't send a key
    // that the operator has since removed or replaced.
    if settings.generation != read_settings(control).await?.generation {
        return Ok(json!({"status":"stale"}));
    }
    let downloaded = tokio::time::timeout(
        TIMEOUT,
        fetch(url, supporter.as_ref().map(|s| s.as_str()), channel),
    )
    .await;
    drop(supporter);
    let body = match downloaded {
        Ok(Ok(data)) => data,
        Ok(Err(result)) => return Ok(result),
        Err(_) => return Ok(failure("Feed request timed out")),
    };
    if channel != Channel::Catalog {
        let data =
            match auxiliary::Auxiliary::verify(channel, public_key, &body.bytes, &body.signature) {
                Ok(data) => data,
                Err(status) => return Ok(json!({"status":status})),
            };
        if channel.live_only() && body.tier.as_deref() != Some("live") {
            return Ok(json!({"status":"wrong_tier"}));
        }
        let cache = store::Cache {
            payload: String::from_utf8(body.bytes).map_err(|_| "invalid Radar payload")?,
            signature: body.signature,
            served_tier: body.tier.unwrap_or_else(|| "community".to_owned()),
            fetched_at: crate::control_plane::proxy_registry::iso(unix_time_ms()?),
            supporter_identity: identity,
        };
        if !store::publish_auxiliary(control, settings.generation, public_key, &data, &cache)
            .await?
        {
            return Ok(json!({"status":"stale"}));
        }
        return Ok(data.updated(&cache.served_tier));
    }
    let feed = match feed::verify(public_key, &body.bytes, &body.signature) {
        Ok(value) => value,
        Err(status) => return Ok(json!({"status":status})),
    };
    let cache = store::Cache {
        payload: String::from_utf8(body.bytes).map_err(|_| "invalid Radar payload")?,
        signature: body.signature,
        served_tier: body.tier.unwrap_or_else(|| feed.tier.clone()),
        supporter_identity: None,
        fetched_at: crate::control_plane::proxy_registry::iso(unix_time_ms()?),
    };
    if !store::publish(control, settings.generation, public_key, &feed, &cache).await? {
        return Ok(json!({"status":"stale"}));
    }
    Ok(json!({"status":"updated","version":feed.version,"tier":cache.served_tier}))
}

async fn run(
    control: &ControlPlane,
    channel: Channel,
    scheduled: bool,
) -> Result<Value, &'static str> {
    if !control.feature_enabled("RADAR_ENABLED").await {
        return Ok(json!({"status":"disabled"}));
    }
    let settings = read_settings(control).await?;
    if !settings.opt_in {
        return Ok(json!({"status":"opt_out"}));
    }
    if channel.live_only() && settings.supporter.is_none() {
        return Ok(json!({"status":"no_key"}));
    }
    let Some(key) = feed::configured_key() else {
        return Ok(json!({"status":"invalid_signature"}));
    };
    if scheduled && !store::due(control, channel, &key, unix_time_ms()?).await? {
        return Ok(json!({"status":"not_due"}));
    }
    let base = match std::env::var("RADAR_FEED_URL") {
        Ok(value) if !value.is_empty() => value,
        Err(std::env::VarError::NotUnicode(_)) => return Err("invalid Radar feed URL"),
        _ => DEFAULT_BASE.to_owned(),
    };
    let url = endpoint(&base, control.0.allow_private, channel).ok_or("invalid Radar feed URL")?;
    sync_with(control, &settings, channel, url, &key).await
}

impl ControlPlane {
    /// Try immediately, then check the 24-hour threshold hourly. A stopped
    /// server must not be kept alive by the background task.
    pub fn spawn_radar_sync(&self) {
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            let mut started = false;
            while let Some(inner) = weak.upgrade() {
                let control = ControlPlane(inner);
                if !started && control.0.radar_scheduler.swap(true, AtomicOrdering::AcqRel) {
                    return;
                }
                started = true;
                for channel in Channel::AUXILIARY {
                    // Each channel has its own staleness window and failures.
                    let _ = run(&control, channel, true).await;
                }
                let result = run(&control, Channel::Catalog, true).await;
                if result
                    .as_ref()
                    .is_ok_and(|v| matches!(v["status"].as_str(), Some("disabled" | "opt_out")))
                {
                    control
                        .0
                        .radar_scheduler
                        .store(false, AtomicOrdering::Release);
                    // Do not lose an opt-in racing a previous opt-out.
                    if control.feature_enabled("RADAR_ENABLED").await
                        && read_settings(&control).await.is_ok_and(|s| s.opt_in)
                    {
                        started = false;
                        continue;
                    }
                    return;
                }
                drop(control);
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn sample(version: &str) -> Value {
        json!({
            "feed":"omniroute-radar","schemaVersion":2,"version":version,
            "generatedAt":"2026-04-12T00:00:00.000Z","tier":"live",
            "counts":{"providers":1,"models":1},
            "providers":[{"id":"fixture","name":"Fixture"}],
            "models":[{
                "provider":"fixture","modelId":"m1","displayName":"Fixture One",
                "familyId":"family","freeType":"recurring-monthly",
                "budget":{"kind":"shared_pool","tokensPerMonth":200,"poolId":"p"},
                "limits":{"rpm":20,"rpd":null,"tpm":null,"tpd":null,"extra":"private"},
                "contextWindow":4096,"capabilities":{"tools":false,"vision":true,"thinking":false},
                "metadataEvidenceUrls":["https://example.invalid/docs"],
                "trainsOnPrompts":null,"tosRisk":"caution",
                "setup":{"keyUrl":"https://example.invalid/key","steps":[{"en":"Start","extra":"private"}]},
                "enabled":false,"unknown":"private"
            }],
            "quirks":[],"totals":{"dedupedTokensPerMonth":200,"modelCount":1,"poolCount":1}
        })
    }

    fn signed(raw: &Value) -> (Vec<u8>, String, [u8; 32]) {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7u8; 32]).unwrap();
        let bytes = serde_json::to_vec(raw).unwrap();
        let signature = STANDARD.encode(pair.sign(&bytes).as_ref());
        (
            bytes,
            signature,
            pair.public_key().as_ref().try_into().unwrap(),
        )
    }

    fn verified(raw: &Value) -> Result<feed::Feed, &'static str> {
        let (bytes, signature, key) = signed(raw);
        feed::verify(&key, &bytes, &signature)
    }

    #[test]
    fn radar_verifies_exact_bytes_and_strict_schema_before_merging() {
        let mut raw = sample("2026.04.12.10");
        let (mut bytes, signature, key) = signed(&raw);
        assert!(feed::public_key(None).is_some());
        let encoded = STANDARD.encode(
            [
                &[
                    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
                ][..],
                &key,
            ]
            .concat(),
        );
        assert_eq!(feed::public_key(Some(&encoded)), Some(key));
        let pem = format!("-----BEGIN PUBLIC KEY-----\n{encoded}\n-----END PUBLIC KEY-----");
        assert_eq!(feed::public_key(Some(&pem)), Some(key));
        assert!(feed::public_key(Some("malformed")).is_none());
        assert!(feed::verify(&key, &bytes, &signature).is_ok());
        bytes.push(b' ');
        assert_eq!(
            feed::verify(&key, &bytes, &signature).err(),
            Some("invalid_signature")
        );
        for (name, value) in [
            ("metadataEvidenceUrls", json!([])),
            (
                "metadataEvidenceUrls",
                json!(["https://user@example.invalid"]),
            ),
            ("contextWindow", json!(0)),
            (
                "setup",
                json!({"keyUrl":"https://example.invalid:8080","steps":[]}),
            ),
            ("limits", json!({})),
            ("trainsOnPrompts", json!("yes")),
            ("budget", json!({"kind":"per_model","tokensPerMonth":0})),
        ] {
            let mut bad = raw.clone();
            bad["models"][0][name] = value;
            assert_eq!(verified(&bad).err(), Some("invalid_schema"), "{name}");
        }
        let new = verified(&raw).unwrap();
        raw["schemaVersion"] = json!(1);
        let old = verified(&raw).unwrap();
        assert!(accept(&old, "live", &new, "live"));
        assert!(!accept(&new, "live", &old, "live"));
        assert!(accept(&new, "live", &old, "community"));
        assert!(!accept(&new, "community", &new, "live"));
        assert_eq!(
            version_cmp("2026.4.12.10", "2026.04.12.9"),
            Ordering::Greater
        );
        let mut entries = vec![
            json!({"provider":"fixture","modelId":"m1","creditTokens":90,"eligibilityGate":"regional-identity"}),
        ];
        old.merge(&mut entries);
        assert_eq!(entries[0]["capabilities"]["tools"], Value::Null);
        assert_eq!(entries[0]["capabilities"]["vision"], true);
        assert_eq!(entries[0]["metadataEvidenceUrls"], json!([]));
        assert_eq!(entries[0]["creditTokens"], 90);
        assert_eq!(entries[0]["eligibilityGate"], "regional-identity");
        assert!(!entries[0].to_string().contains("private"));
        raw["models"][0]["eligibilityGate"] = Value::Null;
        verified(&raw).unwrap().merge(&mut entries);
        assert!(entries[0].get("eligibilityGate").is_none());
    }

    #[test]
    fn radar_rejects_insecure_endpoints() {
        for url in [
            "http://example.invalid",
            "http://127.0.0.1:8080",
            "https://10.0.0.1",
            "https://user:pw@example.invalid",
            "https://example.invalid/?token=x",
            "https://example.invalid/#frag",
        ] {
            assert!(endpoint(url, false, Channel::Catalog).is_none());
        }
        assert!(endpoint("http://example.invalid", true, Channel::Catalog).is_none());
        assert!(endpoint(DEFAULT_BASE, false, Channel::Catalog).is_some());
    }

    #[tokio::test]
    async fn radar_sync_keeps_last_verified_cache_across_reopens_and_rejects_late_writes() {
        let directory = tempfile::TempDir::new().unwrap();
        let path = reqwest::Url::from_file_path(directory.path().join("radar.sqlite")).unwrap();
        let dsn = format!("{}?mode=rwc", path.as_str().replacen("file:", "sqlite:", 1));
        exercise_radar(crate::storage::Backend::Sqlite, &dsn).await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL or RedDB server"]
    async fn remote_radar_sync_and_local_state() {
        use crate::storage::Backend;
        assert_eq!(
            std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
            Ok("1")
        );
        let (backend, dsn) = match std::env::var("RED_ROUTER_TEST_POSTGRES_URL") {
            Ok(url) => (Backend::Postgres, url),
            Err(_) => (
                Backend::ReddbRemote,
                std::env::var("RED_ROUTER_TEST_REDDB_URL").expect("disposable RedDB"),
            ),
        };
        exercise_radar(backend, &dsn).await;
    }

    async fn exercise_auxiliary(
        control: &ControlPlane,
        settings: &store::Settings,
        key: &[u8; 32],
    ) {
        let oracle: Value =
            serde_json::from_str(include_str!("radar_auxiliary_oracle.json")).unwrap();
        let cases = [
            (Channel::Referrals, "other", "updated"),
            (Channel::Referrals, "live", "updated"),
            (Channel::Referrals, "live", "stale"),
            (Channel::Offers, "live", "updated"),
            (Channel::Offers, "community", "wrong_tier"),
            (Channel::Offers, "live", "stale"),
            (Channel::Intel, "live", "updated"),
            (Channel::Intel, "live", "invalid_signature"),
            (Channel::Intel, "live", "stale"),
        ];
        let mut responses = std::collections::VecDeque::new();
        for (channel, tier, status) in cases {
            let mut sample = oracle["samples"][channel.name()].clone();
            if status == "stale" && channel == Channel::Referrals {
                sample["generatedAt"] = json!("2026-01-01T00:00:00Z");
            }
            let (mut body, signature, expected) = signed(&sample);
            assert_eq!(&expected, key);
            if status == "invalid_signature" {
                body.push(b' ');
            }
            responses.push_back((channel, body, signature, tier));
        }
        let answers = Arc::new(Mutex::new(responses));
        let app = axum::Router::new().route(
            "/v1/{channel}/latest",
            axum::routing::get(
                move |axum::extract::Path(name): axum::extract::Path<String>,
                      headers: HeaderMap| {
                    let answers = answers.clone();
                    async move {
                        let (channel, bytes, sig, tier) =
                            answers.lock().unwrap().pop_front().unwrap();
                        assert_eq!(name, channel.name());
                        assert!(!headers.contains_key("x-omniroute-radar-schema"));
                        assert!(headers["authorization"]
                            .to_str()
                            .unwrap()
                            .starts_with("Bearer omr_"));
                        (
                            [
                                ("x-omniroute-feed-signature", sig),
                                ("x-omniroute-feed-tier", tier.to_owned()),
                            ],
                            bytes,
                        )
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for (channel, tier, status) in cases {
            let url = endpoint(&base, true, channel).unwrap();
            let result = sync_with(control, settings, channel, url, key)
                .await
                .unwrap();
            assert_eq!(result["status"], status, "{channel:?}: {result}");
            if status == "updated" && channel == Channel::Referrals {
                assert_eq!(
                    result["tier"],
                    if tier == "other" { "community" } else { tier }
                );
                assert_eq!(
                    result["generatedAt"],
                    oracle["samples"]["referrals"]["generatedAt"]
                );
            }
        }
        server.abort();
    }

    async fn exercise_radar(backend: crate::storage::Backend, dsn: &str) {
        let open = || async {
            let database = crate::storage::Database::connect(backend, dsn)
                .await
                .unwrap();
            ControlPlane::new(
                Arc::new(database),
                "fixture-admin-key-1234567890-abcdef",
                "fixture-storage-key-1234567890",
                true,
            )
            .await
            .unwrap()
        };
        let control = open().await;
        let token = format!("omr_{}", "a".repeat(40));
        store::update(
            &control,
            Some(true),
            Some(Some(Zeroizing::new(token.clone()))),
        )
        .await
        .unwrap();
        assert!(!record(&control, "settings")
            .await
            .unwrap()
            .to_string()
            .contains(&token));
        let settings = read_settings(&control).await.unwrap();
        let (payload, signature, key) = signed(&sample("2026.4.12.10"));
        let (bad, bad_signature, _) = signed(&json!({"feed":"invalid"}));
        let (older, older_sig, _) = signed(&sample("2026.4.12.9"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = endpoint(
            &format!("http://{}", listener.local_addr().unwrap()),
            true,
            Channel::Catalog,
        )
        .unwrap();
        let answers = Arc::new(Mutex::new(std::collections::VecDeque::from([
            (payload.clone(), signature.clone(), "live"),
            (payload.clone(), "invalid".into(), "live"),
            (bad, bad_signature, "live"),
            (older.clone(), older_sig.clone(), "live"),
            (older, older_sig, "community"),
        ])));
        let app = axum::Router::new().route(
            "/v1/catalog/latest",
            axum::routing::get(move |headers: HeaderMap| {
                let answers = answers.clone();
                let token = token.clone();
                async move {
                    assert_eq!(headers["x-omniroute-radar-schema"], "2");
                    assert_eq!(
                        headers["authorization"].to_str().unwrap(),
                        format!("Bearer {token}")
                    );
                    let (bytes, sig, tier) = answers.lock().unwrap().pop_front().unwrap();
                    (
                        [
                            ("x-omniroute-feed-signature", sig),
                            ("x-omniroute-feed-tier", tier.to_owned()),
                        ],
                        bytes,
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let first = sync_with(&control, &settings, Channel::Catalog, url.clone(), &key)
            .await
            .unwrap();
        assert_eq!(
            first,
            json!({"status":"updated","tier":"live","version":"2026.4.12.10"})
        );
        mutate(&control, "local", |state| {
            state["fixture:m1"] = json!({"provider":"fixture","modelId":"m1",
                "displayName":"Instance choice","enabled":true,"tombstoned":false});
            Ok(())
        })
        .await
        .unwrap();
        exercise_auxiliary(&control, &settings, &key).await;
        drop(control);
        let control = open().await;
        let now = unix_time_ms().unwrap();
        for channel in Channel::AUXILIARY {
            let status = store::read_auxiliary(&control, channel, Some(key), true)
                .await
                .unwrap();
            assert_eq!(status["available"], true);
            assert_eq!(status["tier"], "live");
            assert_eq!(
                status.get("generatedAt").is_some(),
                channel == Channel::Referrals
            );
            let data = store::read_auxiliary(&control, channel, Some(key), false)
                .await
                .unwrap();
            assert_ne!(data, channel.empty());
            assert!(!data.to_string().contains("radar:"));
            assert_eq!(
                store::read_auxiliary(&control, channel, Some([0; 32]), false)
                    .await
                    .unwrap(),
                channel.empty()
            );
            if channel == Channel::Intel {
                assert_eq!(data["meta"]["supporterVerified"], true);
            }
            assert!(!store::due(&control, channel, &key, now).await.unwrap());
            assert_eq!(
                store::due(&control, channel, &key, now + 3_600_000)
                    .await
                    .unwrap(),
                channel == Channel::Referrals
            );
            assert!(store::due(&control, channel, &key, now + 86_400_000)
                .await
                .unwrap());
        }
        assert_eq!(
            record(&control, "local").await.unwrap()["fixture:m1"]["displayName"],
            "Instance choice"
        );
        assert!(
            !store::due(&control, Channel::Catalog, &key, unix_time_ms().unwrap())
                .await
                .unwrap()
        );
        assert!(store::due(
            &control,
            Channel::Catalog,
            &key,
            unix_time_ms().unwrap() + 86_400_000
        )
        .await
        .unwrap());
        for status in ["invalid_signature", "invalid_schema", "stale"] {
            assert_eq!(
                sync_with(&control, &settings, Channel::Catalog, url.clone(), &key)
                    .await
                    .unwrap()["status"],
                status
            );
            let view = store::catalog_with_key(&control, Some(key)).await.unwrap();
            assert_eq!(view["meta"]["version"], "2026.4.12.10");
            let entry = view["entries"].as_array().unwrap().last().unwrap();
            assert_eq!(entry["disabledBy"], "radar");
            assert_eq!(entry["enabled"], false);
            assert_eq!(entry["origin"], "local");
            assert_eq!(entry["displayName"], "Instance choice");
            assert_eq!(entry["capabilities"]["tools"], false);
            let args = json!({"provider":"fixture","enabledOnly":false});
            let results = project(
                &view,
                &RadarCatalogInput::parse(args.as_object().unwrap()).unwrap(),
            );
            assert_eq!(results.models.len(), 1);
            let args = json!({"provider":"fixture"});
            assert!(project(
                &view,
                &RadarCatalogInput::parse(args.as_object().unwrap()).unwrap()
            )
            .models
            .is_empty());
        }
        let downgrade = sync_with(&control, &settings, Channel::Catalog, url.clone(), &key)
            .await
            .unwrap();
        assert_eq!(
            downgrade,
            json!({"status":"updated","version":"2026.4.12.9","tier":"community"})
        );
        assert!(store::catalog_with_key(&control, Some([0; 32]))
            .await
            .unwrap()["meta"]
            .is_null());
        mutate(&control, "local", |state| {
            state["fixture:m1"]["tombstoned"] = json!(true);
            Ok(())
        })
        .await
        .unwrap();
        let view = store::catalog_with_key(&control, Some(key)).await.unwrap();
        assert_eq!(view["meta"]["tier"], "community");
        assert!(!view["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["provider"] == "fixture"));
        mutate(&control, "local", |state| {
            state.as_object_mut().unwrap().remove("fixture:m1");
            Ok(())
        })
        .await
        .unwrap();
        // A response already in flight must fail the generation check under
        // the transaction, independently from the preflight check.
        let late = store::Cache {
            payload: String::from_utf8(payload).unwrap(),
            signature,
            served_tier: "live".to_owned(),
            supporter_identity: None,
            fetched_at: crate::control_plane::proxy_registry::iso(unix_time_ms().unwrap()),
        };
        let feed = feed::verify(&key, late.payload.as_bytes(), &late.signature).unwrap();
        store::update(&control, Some(false), Some(None))
            .await
            .unwrap();
        assert!(
            !store::publish(&control, settings.generation, &key, &feed, &late)
                .await
                .unwrap()
        );
        assert_eq!(
            sync_with(&control, &settings, Channel::Catalog, url, &key)
                .await
                .unwrap()["status"],
            "stale"
        );
        assert!(store::catalog_with_key(&control, Some(key)).await.unwrap()["meta"].is_null());
        for channel in Channel::AUXILIARY {
            assert_eq!(record(&control, channel.name()).await.unwrap(), json!({}));
        }
        let unkeyed = store::Settings {
            opt_in: true,
            ..Default::default()
        };
        for channel in [Channel::Offers, Channel::Intel] {
            let never_requested = endpoint("http://127.0.0.1:1", true, channel).unwrap();
            assert_eq!(
                sync_with(&control, &unkeyed, channel, never_requested, &key)
                    .await
                    .unwrap()["status"],
                "no_key"
            );
        }
        server.abort();
    }
}
