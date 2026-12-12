//! Vertex publisher media (open-sse/executors/vertexMedia.ts).
//! The account owns the endpoint and credential. An operation name is an
//! opaque field in a POST to that same model, never a URL to follow.
use super::*;

const VEO_POLL: Duration = Duration::from_secs(10);
const VEO_WAIT: Duration = Duration::from_secs(300);
const VEO_TIMEOUT: &str = "Vertex Veo video generation timed out";
const MAX_MUSIC_ANSWER: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(in crate::control_plane::video_jobs) enum Kind {
    Veo,
    Lyria,
}

struct Endpoint<'a> {
    base: &'a reqwest::Url,
    key: &'a str,
    query_key: bool,
    model: &'a str,
}

pub(in crate::control_plane::video_jobs) async fn generate(
    target: &crate::ModelTarget,
    allow_private: bool,
    kind: Kind,
    input: &SyncInput,
) -> Outcome {
    let raw = target.provider_key.to_str().unwrap_or_default();
    let (key, query_key) = match target.auth_scheme {
        ProviderAuthScheme::Bearer => (raw.strip_prefix("Bearer ").unwrap_or_default(), false),
        ProviderAuthScheme::QueryKey => (raw, true),
        _ => ("", false),
    };
    if key.is_empty() || key == crate::vertex::PENDING_ACCESS_TOKEN {
        return Err((503, crate::vertex::MEDIA_NO_CREDENTIAL.to_owned()));
    }
    let endpoint = Endpoint {
        base: &target.upstream,
        key,
        query_key,
        model: &target.model,
    };
    let mut transport = Http {
        allow_private,
        pinned: Some((target.upstream.clone(), target.client.clone())),
    };
    run(&mut transport, &endpoint, kind, input).await
}

impl Endpoint<'_> {
    async fn post<T: Transport>(
        &self,
        transport: &mut T,
        action: &str,
        payload: &Value,
        limit: usize,
    ) -> Result<Value, (u16, String)> {
        let (url, headers) =
            crate::vertex::media_request(self.base, self.key, self.query_key, self.model, action)
                .map_err(|message| (502, message.to_owned()))?;
        let answer = transport
            .send(Exchange::post(url, headers, payload.to_string()).limit(limit))
            .await
            .map_err(|_| (502, FETCH_FAILED.to_owned()))?;
        if !answer.ok() {
            let message = crate::vertex::media_error_message(answer.status, &answer.body);
            return Err((answer.status, self.error(&message)));
        }
        answer
            .json()
            .filter(Value::is_object)
            .ok_or_else(|| (502, "Invalid Vertex AI response".to_owned()))
    }

    fn error(&self, message: &str) -> String {
        sanitized(&message.replace(self.key, "[REDACTED]"))
    }
}

fn payload(kind: Kind, input: &SyncInput) -> Value {
    let body = &input.body;
    let mut instance = json!({"prompt":input.prompt.as_deref().unwrap_or_default()});
    let mut params = json!({});
    let negative = body
        .get("negative_prompt")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    match kind {
        Kind::Lyria => {
            if let Some(negative) = negative {
                instance["negative_prompt"] = negative.into();
            }
            if let Some(seed) = body.get("seed").filter(|v| v.is_number()) {
                instance["seed"] = seed.clone();
            }
            if let Some(count) = body.get("sample_count").filter(|v| v.is_number()) {
                params["sample_count"] = count.clone();
            }
        }
        Kind::Veo => {
            // The legacy HTTP handler requests one video per generation.
            params["sampleCount"] = 1.into();
            if let Some(ratio) = ["aspect_ratio", "aspectRatio", "size"]
                .iter()
                .find_map(|key| body.get(*key).and_then(Value::as_str))
                .filter(|v| !v.is_empty())
            {
                params["aspectRatio"] = ratio.into();
            }
            if let Some(seconds) = ["duration", "durationSeconds"]
                .iter()
                .find_map(|key| body.get(*key).filter(|v| v.is_number()))
            {
                params["durationSeconds"] = seconds.clone();
            }
            if let Some(negative) = negative {
                params["negativePrompt"] = negative.into();
            }
        }
    }
    json!({"instances":[instance],"parameters":params})
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|v| !v.is_empty())
}

async fn run<T: Transport>(
    transport: &mut T,
    endpoint: &Endpoint<'_>,
    kind: Kind,
    input: &SyncInput,
) -> Outcome {
    // No alternate publisher path or caller-selected action in a model id.
    if endpoint.model.contains('/') || !crate::vertex::valid_model(endpoint.model, true) {
        return Err((400, "Invalid Vertex media model".to_owned()));
    }
    let body = payload(kind, input);
    let item = match kind {
        Kind::Lyria => {
            let mut answer = endpoint
                .post(transport, "predict", &body, MAX_MUSIC_ANSWER)
                .await?;
            let audio = &answer["predictions"][0]["bytesBase64Encoded"];
            if nonempty(audio).is_none() {
                return Err((502, "Vertex Lyria returned no audio".to_owned()));
            }
            let mut item = json!({"format":"wav"});
            item["b64_json"] = answer["predictions"][0]["bytesBase64Encoded"].take();
            item
        }
        Kind::Veo => {
            let operation = endpoint
                .post(transport, "predictLongRunning", &body, MAX_PROVIDER_ANSWER)
                .await?;
            let name = nonempty(&operation["name"]).ok_or_else(|| {
                (
                    502,
                    "Vertex Veo did not return an operation name".to_owned(),
                )
            })?;
            // Keep slow responses inside the five-minute window as well.
            tokio::time::timeout(VEO_WAIT, poll(transport, endpoint, name))
                .await
                .map_err(|_| (502, VEO_TIMEOUT.to_owned()))??
        }
    };
    Ok(Generated::now(vec![item]))
}

async fn poll<T: Transport>(
    transport: &mut T,
    endpoint: &Endpoint<'_>,
    name: &str,
) -> Result<Value, (u16, String)> {
    let body = json!({"operationName":name});
    loop {
        transport.sleep(VEO_POLL).await;
        let mut answer = endpoint
            .post(
                transport,
                "fetchPredictOperation",
                &body,
                MAX_VIDEO_DOWNLOAD,
            )
            .await?;
        if answer["done"] != true {
            continue;
        }
        if !answer["error"].is_null() {
            let message = nonempty(&answer["error"]["message"]).unwrap_or("Veo operation failed");
            return Err((502, endpoint.error(message)));
        }
        let video = &answer["response"]["videos"][0];
        let mut item = json!({"format":"mp4"});
        if nonempty(&video["bytesBase64Encoded"]).is_some() {
            item["b64_json"] = answer["response"]["videos"][0]["bytesBase64Encoded"].take();
        } else if let Some(url) = nonempty(&video["gcsUri"]) {
            item["url"] = url.into();
        } else {
            return Err((
                502,
                "Veo operation completed but returned no video".to_owned(),
            ));
        }
        return Ok(item);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Replay;
    use super::*;

    fn replay(script: Vec<(u16, Value)>) -> Replay {
        Replay {
            script: script
                .into_iter()
                .map(|(status, body)| {
                    Some(Answer {
                        status,
                        body: body.to_string().into_bytes(),
                    })
                })
                .collect(),
            seen: Vec::new(),
        }
    }

    fn sent(exchange: &Exchange) -> Value {
        assert_eq!(exchange.method, reqwest::Method::POST);
        serde_json::from_slice(exchange.body.as_deref().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn veo_submits_once_and_polls_the_account_not_the_operation_url() {
        let base =
            reqwest::Url::parse(&crate::vertex::gemini_base_url("project-a", "europe-west4"))
                .unwrap();
        let endpoint = Endpoint {
            base: &base,
            key: "test-bearer",
            query_key: false,
            model: VEO_MODELS[0],
        };
        let input = sync_input(&json!({
            "model":VEO_MODELS[0],"prompt":"moving waves", "aspect_ratio":"16:9", "size":"ignored",
            "duration":8, "durationSeconds":5,"negative_prompt":"rain","sample_count":3
        }))
        .unwrap();
        assert_eq!(
            parse_video_model(&input.model),
            Some(("vertex", VEO_MODELS[0]))
        );
        let mut transport = replay(vec![
            (200, json!({"name":"https://other.invalid/not-a-host"})),
            (200, json!({"done":false})),
            (
                200,
                json!({"done":true,"response":{"videos":[{"bytesBase64Encoded":"bXA0"}]}}),
            ),
        ]);
        let answer = run(&mut transport, &endpoint, Kind::Veo, &input)
            .await
            .unwrap();
        assert_eq!(answer.data, vec![json!({"b64_json":"bXA0","format":"mp4"})]);
        assert_eq!(transport.seen.len(), 3);
        for (i, exchange) in transport.seen.iter().enumerate() {
            let action = if i == 0 {
                "predictLongRunning"
            } else {
                "fetchPredictOperation"
            };
            assert_eq!(exchange.url,format!("https://europe-west4-aiplatform.googleapis.com/v1/projects/project-a/locations/europe-west4/publishers/google/models/veo-3.0-generate-001:{action}"));
            assert!(exchange
                .headers
                .contains(&("authorization", "Bearer test-bearer".to_owned())));
            assert!(!exchange.download);
            if i == 0 {
                assert_eq!(
                    sent(exchange),
                    json!({"instances":[{"prompt":"moving waves"}],
                    "parameters":{"sampleCount":1,"aspectRatio":"16:9","durationSeconds":8,"negativePrompt":"rain"}})
                );
            } else {
                assert_eq!(
                    sent(exchange),
                    json!({"operationName":"https://other.invalid/not-a-host"})
                );
                assert_eq!(exchange.limit, MAX_VIDEO_DOWNLOAD);
            }
        }
    }

    #[tokio::test]
    async fn veo_express_returns_gcs_and_stops_on_invalid_or_failed_operations() {
        let base = reqwest::Url::parse(crate::vertex::EXPRESS_GEMINI_BASE_URL).unwrap();
        let endpoint = Endpoint {
            base: &base,
            key: "express-test",
            query_key: true,
            model: VEO_MODELS[1],
        };
        let input = sync_input(&json!({"model":VEO_MODELS[1],"prompt":"sky"})).unwrap();
        let mut transport = replay(vec![
            (200, json!({"name":"op-2"})),
            (
                200,
                json!({"done":true,"response":{"videos":[{"gcsUri":"gs://bucket/movie.mp4"}]}}),
            ),
        ]);
        let answer = run(&mut transport, &endpoint, Kind::Veo, &input)
            .await
            .unwrap();
        assert_eq!(
            answer.data,
            vec![json!({"url":"gs://bucket/movie.mp4","format":"mp4"})]
        );
        assert_eq!(transport.seen.len(), 2);
        for exchange in transport.seen {
            assert!(exchange.url.ends_with("?key=express-test"));
            assert_eq!(
                exchange.headers,
                vec![("content-type", "application/json".to_owned())]
            );
        }
        for (status, body, expected) in [
            (200, json!({"done":true,"error":{"message":"denied"}}), 502),
            (200, json!({"done":true,"response":{"videos":[]}}), 502),
            (
                429,
                json!({"error":{"message":"rate limited express-test"}}),
                429,
            ),
        ] {
            let mut transport = replay(vec![(200, json!({"name":"op"})), (status, body)]);
            let (code, message) = run(&mut transport, &endpoint, Kind::Veo, &input)
                .await
                .err()
                .unwrap();
            assert_eq!(code, expected);
            assert!(!message.contains("express-test"));
            assert_eq!(transport.seen.len(), 2);
        }
        let mut invalid = replay(vec![(200, json!({}))]);
        assert_eq!(
            run(&mut invalid, &endpoint, Kind::Veo, &input)
                .await
                .err()
                .unwrap()
                .0,
            502
        );
        assert_eq!(invalid.seen.len(), 1);
    }

    #[tokio::test]
    async fn lyria_predict_runs_over_local_http_with_express_auth() {
        use axum::{routing::post, Router};
        let app = Router::new().route("/v1/publishers/google/models/{action}",
            post(|uri: axum::http::Uri, headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(uri.path(),"/v1/publishers/google/models/lyria-002:predict");
                assert_eq!(uri.query(),Some("key=test-express"));
                assert!(headers.get("authorization").is_none());
                assert_eq!(body,json!({"instances":[{"prompt":"guitar","negative_prompt":"vocal","seed":0}],
                    "parameters":{"sample_count":2}}));
                Json(json!({"predictions":[{"bytesBase64Encoded":"d2F2"},{"bytesBase64Encoded":"unused"}]}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = reqwest::Url::parse(&format!(
            "http://{}/v1/publishers/google/models",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let endpoint = Endpoint {
            base: &base,
            key: "test-express",
            query_key: true,
            model: "lyria-002",
        };
        let input = sync_input(
            &json!({"model":"vertex/lyria-002","prompt":"guitar","negative_prompt":"vocal",
            "seed":0,"sample_count":2}),
        )
        .unwrap();
        let mut transport = Http {
            allow_private: true,
            pinned: None,
        };
        let answer = run(&mut transport, &endpoint, Kind::Lyria, &input).await;
        server.abort();
        assert_eq!(
            answer.unwrap().data,
            vec![json!({"b64_json":"d2F2","format":"wav"})]
        );
    }

    #[tokio::test]
    async fn lyria_rejects_missing_audio_and_preserves_upstream_errors() {
        let base =
            reqwest::Url::parse(&crate::vertex::gemini_base_url("demo", "us-central1")).unwrap();
        let endpoint = Endpoint {
            base: &base,
            key: "test-bearer",
            query_key: false,
            model: "lyria-002",
        };
        let input = sync_input(&json!({"model":"lyria-002","prompt":"tune"})).unwrap();
        let mut transport = replay(vec![
            (200, json!({"predictions":[{"bytesBase64Encoded":""}]})),
            (403, json!({"error":{"message":"denied"}})),
        ]);
        for (expected, message) in [(502, "Vertex Lyria returned no audio"), (403, "denied")] {
            let failure = run(&mut transport, &endpoint, Kind::Lyria, &input)
                .await
                .err()
                .unwrap();
            assert_eq!(failure, (expected, message.to_owned()));
        }
        assert_eq!(
            sent(&transport.seen[0]),
            json!({"instances":[{"prompt":"tune"}],"parameters":{}})
        );
        let invalid = Endpoint {
            model: "other/path",
            ..endpoint
        };
        assert_eq!(
            run(&mut transport, &invalid, Kind::Lyria, &input)
                .await
                .err()
                .unwrap()
                .0,
            400
        );
        assert_eq!(transport.seen.len(), 2);
    }
}
