//! Management-only local model overrides. Stored separately from the signed
//! feed so neither a sync nor a local edit can rewrite the other's bytes.
use super::*;
use axum::extract::RawQuery;
use axum::http::Method;

const LOCAL: &str = "local";
const INVALID: &str = "Invalid Radar local override";
const TOMBSTONE: &str = "Invalid Radar tombstone";
const BODY_LIMIT: usize = 4096;

fn text(value: &str, max: usize) -> Option<&str> {
    let s = js_trim(value);
    (!s.is_empty() && s.encode_utf16().count() <= max && !s.bytes().any(|b| b < 32 || b == 127))
        .then_some(s)
}

fn identity<'a>(provider: &'a str, model: &'a str) -> Option<(&'a str, &'a str)> {
    let p = text(provider, 100)?;
    if !p.as_bytes()[0].is_ascii_alphanumeric()
        || !p
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return None;
    }
    Some((p, text(model, 200)?))
}

/// Reuse the management API's identity and UTF-16 limits at cutover.
/// Whitespace-normalized duplicates must be rejected by the caller.
pub(crate) fn imported_row(
    provider: &str,
    model: &str,
    display_name: Option<&str>,
    enabled: Option<bool>,
    tombstoned: bool,
    updated_at: &str,
) -> Result<(String, Value), &'static str> {
    let (provider, model) = identity(provider, model).ok_or(INVALID)?;
    let name = display_name
        .map(|name| text(name, 160).ok_or(INVALID))
        .transpose()?;
    if chrono::NaiveDateTime::parse_from_str(updated_at, "%Y-%m-%d %H:%M:%S").is_err()
        && chrono::DateTime::parse_from_rfc3339(updated_at).is_err()
    {
        return Err("invalid legacy Radar update time");
    }
    Ok((
        format!("{provider}:{model}"),
        json!({
            "provider":provider,"modelId":model,"displayName":name,"enabled":enabled,
            "tombstoned":tombstoned,"updatedAt":updated_at
        }),
    ))
}

struct Edit {
    provider: String,
    model: String,
    // Absent fields are preserved. Explicit null clears only that field.
    name: Option<Value>,
    enabled: Option<Value>,
    tombstoned: Option<bool>,
}

fn parse(body: &Value, tombstone: bool) -> Option<Edit> {
    let obj = body.as_object()?;
    let (p, m) = identity(
        obj.get("provider")?.as_str()?,
        obj.get("modelId")?.as_str()?,
    )?;
    let mut edit = Edit {
        provider: p.into(),
        model: m.into(),
        name: None,
        enabled: None,
        tombstoned: None,
    };
    if tombstone {
        if obj.len() != 3 {
            return None;
        }
        edit.tombstoned = Some(obj.get("tombstoned")?.as_bool()?);
    } else {
        for (field, value) in obj {
            match field.as_str() {
                "provider" | "modelId" => (),
                "displayName" if value.is_null() => edit.name = Some(Value::Null),
                "displayName" => edit.name = Some(Value::from(text(value.as_str()?, 160)?)),
                "enabled" if value.is_null() || value.is_boolean() => {
                    edit.enabled = Some(value.clone())
                }
                _ => return None,
            }
        }
        if edit.name.is_none() && edit.enabled.is_none() {
            return None;
        }
    }
    Some(edit)
}

fn change(state: &mut Value, edit: Edit) -> Result<(), &'static str> {
    let rows = state.as_object_mut().ok_or("Invalid Radar local state")?;
    // Providers cannot contain a colon. Model IDs can.
    let key = format!("{}:{}", edit.provider, edit.model);
    let mut row = rows.remove(&key).unwrap_or_else(|| {
        json!({
            "provider":edit.provider, "modelId":edit.model, "displayName":null,
            "enabled":null, "tombstoned":false,
        })
    });
    if !row.is_object() {
        return Err("Invalid Radar local state");
    }
    if let Some(name) = edit.name {
        row["displayName"] = name;
    }
    if let Some(enabled) = edit.enabled {
        row["enabled"] = enabled;
    }
    if let Some(tombstone) = edit.tombstoned {
        row["tombstoned"] = tombstone.into();
    }
    if row["displayName"].is_null() && row["enabled"].is_null() && row["tombstoned"] == false {
        return Ok(());
    }
    row["updatedAt"] = chrono::DateTime::from_timestamp_millis(unix_time_ms()?)
        .ok_or("Invalid Radar timestamp")?
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
        .into();
    rows.insert(key, row);
    Ok(())
}

pub(super) fn apply(entries: &mut Vec<Value>, state: &Value) {
    let Some(rows) = state.as_object().filter(|rows| !rows.is_empty()) else {
        return;
    };
    entries.retain_mut(|entry| {
        let (Some(p), Some(m)) = (entry["provider"].as_str(), entry["modelId"].as_str()) else {
            return true;
        };
        let Some(row) = rows.get(&format!("{p}:{m}")) else {
            return true;
        };
        if row["tombstoned"] == true {
            return false;
        }
        if row["displayName"].is_string() {
            entry["displayName"] = row["displayName"].clone();
        }
        if row["enabled"].is_boolean() && entry["disabledBy"] != "radar" {
            entry["enabled"] = row["enabled"].clone();
        }
        if row["displayName"].is_string() || row["enabled"].is_boolean() {
            entry["origin"] = "local".into();
        }
        true
    });
}

fn states(record: Result<Value, &'static str>) -> Response {
    let Ok(Value::Object(rows)) = record else {
        return no_store(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to load Radar local state",
        ));
    };
    let mut rows = rows.into_iter().map(|(_, v)| v).collect::<Vec<_>>();
    rows.sort_by(|a, b| {
        a["provider"]
            .as_str()
            .cmp(&b["provider"].as_str())
            .then_with(|| a["modelId"].as_str().cmp(&b["modelId"].as_str()))
    });
    no_store(Json(json!({"states":rows})).into_response())
}

pub async fn radar_status(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let control = match authorize(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return no_store(r),
    };
    let (Ok(settings), Ok(catalog)) = (read_settings(control).await, read_catalog(control).await)
    else {
        return no_store(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to load Radar status",
        ));
    };
    let mut feeds = json!({"catalog":{"available":false}});
    if let Some(meta) = catalog["meta"].as_object() {
        feeds["catalog"] = json!({"available":true,"version":meta.get("version"),"generatedAt":meta.get("generatedAt"),
            "tier":meta.get("tier"),"fetchedAt":meta.get("fetchedAt")});
    }
    let key = feed::configured_key();
    for kind in Channel::AUXILIARY {
        let Ok(info) = store::read_auxiliary(control, kind, key, true).await else {
            return no_store(error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load Radar status",
            ));
        };
        feeds[kind.name()] = info;
    }
    no_store(
        Json(json!({
            "settings":{"optIn":settings.opt_in,"hasSupporterKey":settings.supporter.is_some()},
            "feeds":feeds
        }))
        .into_response(),
    )
}

pub async fn radar_local_state(State(state): State<ProxyState>, headers: HeaderMap) -> Response {
    let control = match authorize(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return no_store(r),
    };
    states(record(control, LOCAL).await)
}

pub async fn update_radar_local_state(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    method: Method,
    body: Body,
) -> Response {
    let control = match authorize(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return no_store(r),
    };
    let Ok(bytes) = axum::body::to_bytes(body, BODY_LIMIT).await else {
        return no_store(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
        ));
    };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
        return no_store(error(StatusCode::BAD_REQUEST, "Invalid request body"));
    };
    let tombstone = method == Method::PUT;
    let Some(edit) = parse(&body, tombstone) else {
        return no_store(error(
            StatusCode::BAD_REQUEST,
            if tombstone { TOMBSTONE } else { INVALID },
        ));
    };
    states(mutate(control, LOCAL, move |v| change(v, edit)).await)
}

pub async fn delete_radar_local_state(
    State(state): State<ProxyState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let control = match authorize(&state, &headers).await {
        Ok(c) => c,
        Err(r) => return no_store(r),
    };
    let query = query.unwrap_or_default();
    let first = |key: &str| {
        url::form_urlencoded::parse(query.as_bytes())
            .find_map(|(k, v)| (k == key).then(|| v.into_owned()))
    };
    let Some(edit) = parse(
        &json!({"provider":first("provider"),"modelId":first("modelId"),
        "displayName":null,"enabled":null}),
        false,
    ) else {
        return no_store(error(
            StatusCode::BAD_REQUEST,
            "provider and modelId are required",
        ));
    };
    states(mutate(control, LOCAL, move |v| change(v, edit)).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radar_override_merge_matches_the_typescript_oracle() {
        let cases: Value = serde_json::from_str(include_str!("model_parity_oracle.json")).unwrap();
        let radar = &cases["radar"];
        let mut entries = radar["signed"].as_array().unwrap().clone();
        apply(&mut entries, &radar["state"]);
        assert_eq!(Value::Array(entries), radar["expected"]);
    }

    #[test]
    fn radar_local_state_preserves_independent_fields_and_tombstones() {
        let mut state = json!({});
        for (body, hide) in [
            (
                json!({"provider":"p","modelId":" m:s ","displayName":" My name ","enabled":false}),
                false,
            ),
            (
                json!({"provider":"p","modelId":"m:s","tombstoned":true}),
                true,
            ),
            (
                json!({"provider":"p","modelId":"m:s","displayName":null}),
                false,
            ),
        ] {
            change(&mut state, parse(&body, hide).unwrap()).unwrap();
        }
        assert_eq!(state["p:m:s"]["enabled"], false);
        assert!(state["p:m:s"]["displayName"].is_null());
        let mut entries = vec![json!({"provider":"p","modelId":"m:s"})];
        apply(&mut entries, &state);
        assert!(entries.is_empty());
        change(
            &mut state,
            parse(
                &json!({"provider":"p","modelId":"m:s","enabled":null}),
                false,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(state["p:m:s"]["tombstoned"], true);
        change(
            &mut state,
            parse(
                &json!({"provider":"p","modelId":"m:s","tombstoned":false}),
                true,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(state, json!({}));
        for invalid in [
            json!({"enabled":1}),
            json!({"displayName":"\0"}),
            json!({"displayName":"😀".repeat(81)}),
            json!({"foo":false}),
            json!({}),
        ] {
            let mut b = json!({"provider":"p","modelId":"m"});
            b.as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            assert!(parse(&b, false).is_none());
        }
        assert!(identity("p:x", "m").is_none());
    }
}
