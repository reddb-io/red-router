use super::*;
use serde_json::json;

fn id() -> Key {
    key("team", "gateway", "account", "reasoner").unwrap()
}

#[test]
fn learned_capabilities_leave_signatures_completed_output_and_charges_alone() {
    let signed = json!({"system":[{"type":"text","text":"x-anthropic-billing-header: fixture;"}]});
    assert!(client_signed(
        ProviderProtocol::Anthropic,
        signed.to_string().as_bytes()
    ));
    let ordinary = json!({"messages":[{"role":"user","content":"How is x-anthropic-billing-header: processed?"}]});
    assert!(!client_signed(
        ProviderProtocol::OpenAiToAnthropic,
        ordinary.to_string().as_bytes()
    ));
    for body in [
        json!({"error":{"message":"please use high"},"choices":[{"message":{"content":"output"}}]}),
        json!({"error":{"message":"please use high"},"response":{"usage":{"input_tokens":42}}}),
        json!({"error":{"message":"please use high","tool_calls":[{"id":"once"}]}}),
        json!({"error":{"message":"please use high"},"usageMetadata":{"totalTokenCount":10}}),
    ] {
        assert!(may_have_answered(body.to_string().as_bytes()));
    }
    assert!(!may_have_answered(
        br#"{"error":{"message":"please use high","param":"reasoning_effort"}}"#
    ));
}

#[test]
fn learned_capabilities_match_typescript_oracle() {
    let rows: Value =
        serde_json::from_str(include_str!("../learned_capabilities_oracle.json")).unwrap();
    assert_eq!(rows["tiers"], json!(TIERS));
    for (idx, sent) in TIERS.into_iter().enumerate() {
        assert_eq!(json!(next_probe(sent)), rows["probes"][idx]);
    }
    for row in rows["enums"].as_array().unwrap() {
        let parsed = rejection::Diagnostic::read(row["message"].as_str().unwrap().as_bytes())
            .and_then(|diagnostic| diagnostic.tiers("xhigh"));
        assert_eq!(json!(parsed), row["accepted"], "{row}");
        if let Some(values) = parsed {
            for (idx, sent) in TIERS.into_iter().enumerate() {
                assert_eq!(json!(clamp(sent, &values)), row["clamps"][idx], "{row}");
            }
        }
    }
    let memory = Memory::default();
    for row in rows["successive"].as_array().unwrap() {
        let values = row["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| TIERS[rank(value.as_str().unwrap()).unwrap()])
            .collect();
        let limits = memory.update(id(), |limits| limits.narrow(values));
        assert_eq!(json!(limits.accepted), row["learned"]);
    }
    for row in rows["steps"].as_array().unwrap() {
        assert_eq!(
            json!(memory.remember_budget(id(), row["failed"].as_u64().unwrap())),
            row["cap"]
        );
    }
    for row in rows["ranges"].as_array().unwrap() {
        let max = rejection::Diagnostic::read(row["message"].as_str().unwrap().as_bytes())
            .and_then(|diagnostic| diagnostic.budget_max());
        assert_eq!(json!(max), row["max"]);
    }
    for row in rows["bodies"].as_array().unwrap() {
        let mut body = row["body"].clone();
        let failed = lower_budget(&mut body, 24_576);
        assert_eq!(json!(failed.is_some()), row["changed"]);
        if failed.is_some() {
            assert_eq!(json!(failed), row["budget"]);
        }
        assert_eq!(body, row["expected"]);
    }
}

#[test]
fn learned_capabilities_only_correct_real_carriers_and_matching_validation_errors() {
    let memory = Memory::default();
    let body = json!({"reasoning_effort":"xhigh","messages":[{"content":"test"}]});
    for (status, error) in [
        (
            401,
            json!({"error":{"message":"reasoning_effort: expected one of low, medium"}}),
        ),
        (
            429,
            json!({"error":{"message":"reasoning_effort: expected one of low, medium"}}),
        ),
        (
            400,
            json!({"error":{"param":"verbosity","message":"please use low, medium"}}),
        ),
        (
            400,
            json!({"error":{"message":"quality: expected one of low, medium"}}),
        ),
        (
            400,
            json!({"error":{"message":"reasoning_effort: expected one of xhigh, high"}}),
        ),
        (
            400,
            json!({"error":{"message":"reasoning_effort: expected one of turbo, unavailable"}}),
        ),
        (
            400,
            json!({"error":{"message":"Invalid request parameters"}}),
        ),
        (
            400,
            json!({"error":{"message":"invalid tool","input":"reasoning_effort: expected one of low, high"}}),
        ),
        (
            422,
            json!({"detail":[{"loc":["body","input",0],"msg":"expected one of low, high"}]}),
        ),
        (
            422,
            json!({"error":{"message":"reasoning_effort: unknown variant 'low', expected one of high, medium"}}),
        ),
    ] {
        let mut outgoing = body.clone();
        assert!(Tried::default()
            .correct(
                &memory,
                id(),
                "gateway",
                status,
                &mut outgoing,
                error.to_string().as_bytes()
            )
            .is_none());
        assert_eq!(outgoing, body);
    }
    let error = br#"{"error":{"param":"reasoning_effort","message":"expected one of low, high, never-store-me"}} "#;
    assert!(Tried::default()
        .correct(
            &memory,
            id(),
            "gateway",
            400,
            &mut json!({"model":"m"}),
            error
        )
        .is_none());
    assert!(memory.0.lock().unwrap().entries.is_empty());
    let mut tried = Tried::default();
    let mut body = json!({
        "reasoning_effort":"medium", "reasoning":{"effort":"medium","summary":"auto"},
        "output_config":{"effort":"medium"}, "messages":[{"content":"do not replace medium"}]
    });
    let (bytes, probe) = tried
        .correct(&memory, id(), "gateway", 400, &mut body, error)
        .unwrap();
    assert!(probe.is_none());
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({
            "reasoning_effort":"high", "reasoning":{"effort":"high","summary":"auto"},
            "output_config":{"effort":"high"}, "messages":[{"content":"do not replace medium"}]
        })
    );
    assert!(tried
        .correct(&memory, id(), "gateway", 400, &mut body, b"please use low")
        .is_none());
    assert_eq!(
        memory
            .efforts("team", "GateWay", "account", " Reasoner ")
            .unwrap(),
        ["low", "high"]
    );
}

#[test]
fn learned_capabilities_isolate_gateways_accounts_tenants_and_restart() {
    let memory = Memory::default();
    let initial = br#"{ "reasoning": {"effort":"xhigh"}, "stream":true }"#;
    let mut outgoing = initial.to_vec();
    memory.apply(id(), &mut outgoing);
    assert_eq!(outgoing, initial);
    memory.update(id(), |limits| limits.narrow(vec!["medium"]));
    for alternate in [
        key("other", "gateway", "account", "reasoner"),
        key("team", "other", "account", "reasoner"),
        key("team", "gateway", "different", "reasoner"),
        key("team", "gateway", "account", "other"),
    ] {
        memory.apply(alternate.unwrap(), &mut outgoing);
        assert_eq!(outgoing, initial);
    }
    assert_ne!(key("a:b", "c", "d", "e"), key("a", "c", "b:d", "e"));
    assert!(key("a", "p", "", "m").is_none());
    Memory::default().apply(id(), &mut outgoing);
    assert_eq!(outgoing, initial);
    memory.clone().apply(id(), &mut outgoing);
    assert_eq!(
        serde_json::from_slice::<Value>(&outgoing).unwrap(),
        json!({"reasoning":{"effort":"medium"},"stream":true})
    );
    for n in 0..MAX_SCOPES {
        memory.update(key("a", "p", "id", &n.to_string()).unwrap(), |limits| {
            limits.narrow(vec!["high"])
        });
    }
    assert!(memory
        .efforts("team", "gateway", "account", "reasoner")
        .is_none());
    assert_eq!(memory.0.lock().unwrap().entries.len(), MAX_SCOPES);
}

#[test]
fn learned_capabilities_use_exact_budget_on_retry_and_step_down_on_following_attempts() {
    let memory = Memory::default();
    let error = br#"{"error":{"message":"thinking_budget must be in the range [-1, 20000]"}}"#;
    let mut tried = Tried::default();
    let body = json!({"request":{"generationConfig":{"thinkingConfig":{"thinkingBudget":32768}}}});
    let mut outgoing = body.clone();
    assert!(tried
        .correct(&memory, id(), "gateway", 422, &mut outgoing, error)
        .is_none());
    assert!(tried
        .correct(
            &memory,
            id(),
            "gateway",
            400,
            &mut json!({"generationConfig":{"thinkingConfig":{"thinking_budget":8192}}}),
            error
        )
        .is_none());
    assert!(memory.0.lock().unwrap().entries.is_empty());
    tried
        .correct(&memory, id(), "gateway", 400, &mut outgoing, error)
        .unwrap();
    assert_eq!(outgoing.pointer(BUDGET_PATHS[2]).unwrap(), 20000);
    assert!(tried
        .correct(
            &memory,
            id(),
            "gateway",
            400,
            &mut outgoing,
            b"thinkingBudget range [0, 8192]"
        )
        .is_none());
    let mut next = body.to_string().into_bytes();
    memory.apply(id(), &mut next);
    assert_eq!(
        serde_json::from_slice::<Value>(&next)
            .unwrap()
            .pointer(BUDGET_PATHS[2])
            .unwrap(),
        24576
    );
}

#[test]
fn learned_capabilities_probe_once_only_when_enabled_and_pin_only_a_confirmed_tier() {
    assert!(!probe_enabled("p", ""));
    assert!(!probe_enabled("p", "pp"));
    assert!(probe_enabled("p", "foo, P, bar"));
    assert!(probe_enabled("p", "*"));
    let mut tried = Tried {
        probe_enabled: true,
        ..Tried::default()
    };
    let memory = Memory::default();
    let mut body = json!({"reasoning":{"effort":"xhigh"}});
    let error = br#"{"error":{"param":"","message":"Streaming response failed: [400] Invalid request parameters"}}"#;
    assert!(tried
        .correct(
            &memory,
            id(),
            "gateway",
            400,
            &mut body,
            b"Invalid tool schema"
        )
        .is_none());
    let (_, probe) = tried
        .correct(&memory, id(), "gateway", 400, &mut body, error)
        .unwrap();
    assert_eq!(probe, Some("high"));
    assert_eq!(body["reasoning"]["effort"], "high");
    assert!(tried
        .correct(&memory, id(), "gateway", 400, &mut body, error)
        .is_none());
    memory.record_probe(id(), probe.unwrap(), StatusCode::BAD_REQUEST);
    assert!(memory.0.lock().unwrap().entries.is_empty());
    memory.record_probe(id(), probe.unwrap(), StatusCode::OK);
    assert_eq!(
        memory
            .efforts("team", "gateway", "account", "reasoner")
            .unwrap(),
        ["high"]
    );
}
