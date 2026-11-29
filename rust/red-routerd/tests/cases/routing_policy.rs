// Legacy non-transparent model visibility (`routingPolicy.ts`,
// `bareModels.ts`, `priorityRouting.ts`): the owner turns the provider
// prefix off, the catalog lists each model once under its bare name, and a
// request for it is tried at the providers that offer it in the owner's
// order, falling through to the next on failure.
async fn routing_policy_provider(
    name: &'static str,
    failing: Arc<std::sync::atomic::AtomicBool>,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let app = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(serde_json::json!({"data":[{"id":"shared-model"}]})) }),
        )
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<serde_json::Value>| {
                let counted = counted.clone();
                let failing = failing.clone();
                async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    if failing.load(Ordering::SeqCst) {
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(serde_json::json!({"error":{"message":"upstream down"}})),
                        )
                            .into_response();
                    }
                    Json(serde_json::json!({
                        "id":"chat-1","object":"chat.completion","model":body["model"],
                        "choices":[{"index":0,"message":{"role":"assistant","content":name},"finish_reason":"stop"}],
                        "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
                    }))
                    .into_response()
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (upstream, hits, task)
}

#[tokio::test]
async fn a_policy_that_hides_providers_routes_bare_models_by_provider_priority() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("routing-policy.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let alpha_down = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let beta_down = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (alpha_url, alpha_hits, alpha_task) =
        routing_policy_provider("alpha", alpha_down.clone()).await;
    let (beta_url, beta_hits, beta_task) = routing_policy_provider("beta", beta_down.clone()).await;
    for (id, provider, upstream) in [
        ("alpha-account", "alpha-api", &alpha_url),
        ("beta-account", "beta-api", &beta_url),
    ] {
        assert_eq!(
            client
                .put(format!("{base}/api/admin/providers/{id}"))
                .bearer_auth(ADMIN_KEY)
                .json(&serde_json::json!({
                    "provider":provider,
                    "upstream_url":upstream,
                    "api_key":format!("{id}-secret")
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            client
                .post(format!("{base}/api/admin/providers/{id}/discovery"))
                .bearer_auth(ADMIN_KEY)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let key = "routing-policy-client-key-1234567890";
    assert_eq!(
        client
            .put(format!(
                "{base}/api/admin/client-keys/routing-policy-client"
            ))
            .bearer_auth(ADMIN_KEY)
            .json(&serde_json::json!({
                "label":"Routing policy",
                "api_key":key,
                "scopes":["inference:chat"],
                "allowed_models":["alpha-api/shared-model","beta-api/shared-model"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let listed_ids = || {
        let client = client.clone();
        let base = base.clone();
        async move {
            let listed: serde_json::Value = client
                .get(format!("{base}/v1/models"))
                .bearer_auth(key)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            listed["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|model| model["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        }
    };
    // Transparent by default: one row per provider.
    assert_eq!(
        listed_ids().await,
        ["alpha-api/shared-model", "beta-api/shared-model"]
    );

    let put_routing = |body: serde_json::Value| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let response = client
                .put(format!("{base}/api/routing"))
                .bearer_auth(ADMIN_KEY)
                .json(&body)
                .send()
                .await
                .unwrap();
            let status = response.status();
            (status, response.json::<serde_json::Value>().await.unwrap())
        }
    };
    for (body, status) in [
        (serde_json::json!({}), StatusCode::BAD_REQUEST),
        (
            serde_json::json!({"transparent":null}),
            StatusCode::BAD_REQUEST,
        ),
        (
            serde_json::json!({"profileId":"night"}),
            StatusCode::NOT_FOUND,
        ),
        (
            serde_json::json!({"providerPriority":[" "]}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        assert_eq!(put_routing(body.clone()).await.0, status, "{body}");
    }
    assert_eq!(
        client
            .put(format!("{base}/api/routing"))
            .json(&serde_json::json!({"transparent":false}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let (status, updated) = put_routing(serde_json::json!({
        "transparent":false,
        "providerPriority":[" beta-api ","BETA-API","alpha-api"]
    }))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["policy"]["transparent"], false);
    assert_eq!(
        updated["policy"]["providerPriority"],
        serde_json::json!(["beta-api", "alpha-api"])
    );
    assert_eq!(updated["policy"]["delegated"], false);

    // The catalog lists the model once, under its bare name.
    let listed: serde_json::Value = client
        .get(format!("{base}/v1/models"))
        .bearer_auth(key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = listed["data"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["id"], "shared-model");
    assert_eq!(rows[0]["owned_by"], "red-router");
    assert_eq!(rows[0]["model_identity"], "shared-model");

    let reply = |model: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let response = chat_model(&client, &base, key, model).await;
            let status = response.status();
            let body: serde_json::Value = response.json().await.unwrap_or_default();
            (status, body["choices"][0]["message"]["content"].clone())
        }
    };
    // The first provider in the owner's order serves the bare name.
    assert_eq!(reply("shared-model").await, (StatusCode::OK, "beta".into()));
    assert_eq!(beta_hits.load(Ordering::SeqCst), 1);
    assert_eq!(alpha_hits.load(Ordering::SeqCst), 0);
    // A provider prefix is ignored while providers are hidden.
    assert_eq!(
        reply("alpha-api/shared-model").await,
        (StatusCode::OK, "beta".into())
    );
    // A failing provider falls through to the next one.
    beta_down.store(true, Ordering::SeqCst);
    assert_eq!(
        reply("shared-model").await,
        (StatusCode::OK, "alpha".into())
    );
    assert_eq!(alpha_hits.load(Ordering::SeqCst), 1);

    let overview: serde_json::Value = client
        .get(format!("{base}/api/routing"))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(overview["policy"]["transparent"], false);
    assert_eq!(
        overview["providers"],
        serde_json::json!([
            {"id":"alpha-api","name":"alpha-api","connections":1},
            {"id":"beta-api","name":"beta-api","connections":1}
        ])
    );
    let red = overview["tenants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tenant| tenant["id"] == "red")
        .unwrap()
        .clone();
    assert_eq!(red["isDefault"], true);
    assert_eq!(red["effective"]["transparent"], false);
    assert_eq!(red["effective"]["source"]["providerPriority"], "instance");
    assert_eq!(overview["profiles"], serde_json::json!([]));

    // Turning the prefix back on restores the provider rows.
    assert_eq!(
        put_routing(serde_json::json!({"transparent":true})).await.0,
        StatusCode::OK
    );
    assert_eq!(
        listed_ids().await,
        ["alpha-api/shared-model", "beta-api/shared-model"]
    );

    gateway_task.abort();
    alpha_task.abort();
    beta_task.abort();
}

// Legacy routing profiles, owner pins and delegation (`routingProfiles.ts`,
// `/api/routing/profiles`, `/api/tenants/{id}/routing`, `/api/tenant/routing`):
// the owner's pin wins, a tenant admin decides only what was delegated and
// not pinned, and only over providers the tenant has accounts for.
#[tokio::test]
async fn routing_profiles_owner_pins_and_delegated_tenant_choices_resolve_like_the_legacy() {
    let directory = TempDir::new().unwrap();
    let file = Url::from_file_path(directory.path().join("routing-profiles.sqlite")).unwrap();
    let url = format!("{}?mode=rwc", file.as_str().replacen("file:", "sqlite:", 1));
    let database = Arc::new(Database::connect(Backend::Sqlite, &url).await.unwrap());
    let control = ControlPlane::new(database.clone(), ADMIN_KEY, STORAGE_KEY, true)
        .await
        .unwrap();
    let (jwks_uri, _jwks_requests, jwks_task) = oidc_jwks().await;
    let (base, gateway_task) = gateway(control).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send =
        |method: reqwest::Method, path: String, bearer: String, body: Option<serde_json::Value>| {
            let client = client.clone();
            let base = base.clone();
            async move {
                let mut request = client
                    .request(method, format!("{base}{path}"))
                    .bearer_auth(bearer);
                if let Some(body) = body {
                    request = request.json(&body);
                }
                let response = request.send().await.unwrap();
                let status = response.status();
                (
                    status,
                    response
                        .json::<serde_json::Value>()
                        .await
                        .unwrap_or_default(),
                )
            }
        };
    let admin = |method: reqwest::Method, path: &str, body: Option<serde_json::Value>| {
        send(method, path.to_owned(), ADMIN_KEY.to_owned(), body)
    };
    use reqwest::Method;
    assert_eq!(
        admin(
            Method::PUT,
            "/api/admin/oidc",
            Some(serde_json::json!({
                "enabled":true,
                "issuer":"https://issuer.example",
                "audience":"red-router-admin",
                "jwks_uri":jwks_uri,
                "required_claims":{"org_role":["operator"]},
                "allowed_subjects":["manager@acme.example"]
            }))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        admin(
            Method::PUT,
            "/api/admin/tenants/acme",
            Some(serde_json::json!({"slug":"acme","name":"Acme"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        admin(
            Method::PUT,
            "/api/admin/identity-bindings/acme-manager",
            Some(serde_json::json!({
                "subject":"oidc:manager@acme.example","tenant_id":"acme","role":"tenant-admin"
            }))
        )
        .await
        .0,
        StatusCode::OK
    );
    for (id, provider, tenant) in [
        ("red-alpha", "alpha-api", "red"),
        ("acme-own", "acme-api", "acme"),
    ] {
        assert_eq!(
            admin(
                Method::PUT,
                &format!("/api/admin/providers/{id}"),
                Some(serde_json::json!({
                    "provider":provider,
                    "upstream_url":"http://127.0.0.1:9/v1/chat/completions",
                    "api_key":format!("{id}-secret"),
                    "tenant_id":tenant
                }))
            )
            .await
            .0,
            StatusCode::OK,
            "{id}"
        );
    }
    let manager = oidc_token_for(
        "ec01",
        "red-router-admin",
        "operator",
        "manager-1",
        "manager@acme.example",
    );
    let portal = |method: reqwest::Method, body: Option<serde_json::Value>| {
        send(
            method,
            "/api/tenant/routing".to_owned(),
            manager.clone(),
            body,
        )
    };

    // Profiles: the strict schema, then one profile.
    for body in [
        serde_json::json!({"name":"Night","transparent":null,"providerPriority":null}),
        serde_json::json!({"name":"Night","transparent":false,"providerPriority":null,"extra":1}),
    ] {
        assert_eq!(
            admin(Method::POST, "/api/routing/profiles", Some(body))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    let (status, created) = admin(
        Method::POST,
        "/api/routing/profiles",
        Some(serde_json::json!({
            "name":" Night ","transparent":false,"providerPriority":["alpha-api"," ALPHA-API "]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let profile = created["profile"]["id"].as_str().unwrap().to_owned();
    assert_eq!(profile.len(), 36);
    assert_eq!(created["profile"]["name"], "Night");
    assert_eq!(
        created["profile"]["providerPriority"],
        serde_json::json!(["alpha-api"])
    );
    assert_eq!(
        admin(
            Method::PUT,
            "/api/routing/profiles/missing",
            Some(serde_json::json!({"name":"Gone","transparent":true,"providerPriority":null}))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );

    // The instance profile, then a local override over it, then inherit.
    let (status, instance) = admin(
        Method::PUT,
        "/api/routing",
        Some(serde_json::json!({"profileId":profile})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(instance["policy"]["transparent"], false);
    assert_eq!(
        instance["policy"]["providerPriority"],
        serde_json::json!(["alpha-api"])
    );
    assert_eq!(instance["policy"]["profileId"], profile.as_str());
    assert_eq!(
        instance["policy"]["profiles"]["transparent"]["name"],
        "Night"
    );
    let (_, instance) = admin(
        Method::PUT,
        "/api/routing",
        Some(serde_json::json!({"transparent":true})),
    )
    .await;
    assert_eq!(instance["policy"]["transparent"], true);
    assert_eq!(instance["policy"]["local"]["transparent"], true);
    assert_eq!(
        instance["policy"]["profiles"]["transparent"],
        serde_json::Value::Null
    );
    let (status, instance) = admin(
        Method::PUT,
        "/api/routing",
        Some(serde_json::json!({"transparent":null})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(instance["policy"]["transparent"], false);
    assert_eq!(
        admin(
            Method::DELETE,
            &format!("/api/routing/profiles/{profile}"),
            None
        )
        .await
        .0,
        StatusCode::CONFLICT
    );

    // The owner pins the tenant; the tenant admin cannot override it.
    assert_eq!(
        admin(
            Method::PUT,
            "/api/tenants/ghost/routing",
            Some(serde_json::json!({"transparent":true}))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (status, pinned) = admin(
        Method::PUT,
        "/api/tenants/acme/routing",
        Some(serde_json::json!({"transparent":true,"priority":["acme-api"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pinned["effective"]["transparent"], true);
    assert_eq!(pinned["effective"]["source"]["transparent"], "owner");
    let (_, standing) = admin(Method::GET, "/api/tenants/acme/routing", None).await;
    assert_eq!(
        standing["ownerPin"],
        serde_json::json!({"transparent":true,"priority":["acme-api"],"profileId":null})
    );
    let (status, view) = portal(Method::GET, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["delegated"], false);
    assert_eq!(
        view["locked"],
        serde_json::json!({"transparent":true,"priority":true})
    );
    assert_eq!(
        view["providers"],
        serde_json::json!([{"id":"acme-api","name":"acme-api","connections":1}])
    );
    let (status, locked) =
        portal(Method::PUT, Some(serde_json::json!({"transparent":false}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(locked["error"]["code"], "routing_locked");

    // Delegated and unpinned, the tenant admin chooses over its own providers.
    assert_eq!(
        admin(
            Method::PUT,
            "/api/routing",
            Some(serde_json::json!({"delegateToTenants":true}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        admin(
            Method::PUT,
            "/api/tenants/acme/routing",
            Some(serde_json::json!({"transparent":null,"priority":null}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, view) = portal(Method::GET, None).await;
    assert_eq!(
        view["locked"],
        serde_json::json!({"transparent":false,"priority":false})
    );
    let (status, unknown) = portal(
        Method::PUT,
        Some(serde_json::json!({"priority":["alpha-api"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(unknown["error"]["code"], "unknown_providers");
    assert_eq!(
        unknown["error"]["providers"],
        serde_json::json!(["alpha-api"])
    );
    let (status, chosen) = portal(
        Method::PUT,
        Some(serde_json::json!({"transparent":false,"priority":["ACME-API"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        chosen["choice"],
        serde_json::json!({"transparent":false,"priority":["ACME-API"]})
    );
    assert_eq!(chosen["effective"]["source"]["transparent"], "tenant");
    assert_eq!(
        chosen["effective"]["providerPriority"],
        serde_json::json!(["ACME-API"])
    );
    // A profile bound to the tenant pins what it defines.
    assert_eq!(
        admin(
            Method::PUT,
            "/api/tenants/acme/routing",
            Some(serde_json::json!({"profileId":profile}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, view) = portal(Method::GET, None).await;
    assert_eq!(
        view["locked"],
        serde_json::json!({"transparent":true,"priority":true})
    );
    assert_eq!(view["effective"]["source"]["transparent"], "owner");
    assert_eq!(
        view["effective"]["profiles"]["transparent"]["id"],
        profile.as_str()
    );

    let (_, overview) = admin(Method::GET, "/api/routing", None).await;
    let acme = overview["tenants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tenant| tenant["id"] == "acme")
        .unwrap()
        .clone();
    assert_eq!(acme["ownerPin"]["profileId"], profile.as_str());
    assert_eq!(
        acme["tenantChoice"]["providerPriority"],
        serde_json::json!(["ACME-API"])
    );
    assert_eq!(overview["profiles"][0]["attachments"], 2);

    // Detached everywhere, the profile can go.
    assert_eq!(
        admin(
            Method::PUT,
            "/api/tenants/acme/routing",
            Some(serde_json::json!({"profileId":null}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        admin(
            Method::PUT,
            "/api/routing",
            Some(serde_json::json!({"profileId":null}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let (status, deleted) = admin(
        Method::DELETE,
        &format!("/api/routing/profiles/{profile}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted, serde_json::json!({"deleted":true}));

    gateway_task.abort();
    jwks_task.abort();
}
