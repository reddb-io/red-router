//! src/lib/radar/{pinnedKeys,verify,feedSchema,applyFeed}.ts. Verify the
//! exact bytes first. Project only schema fields, including nested objects.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use ring::signature::{UnparsedPublicKey, ED25519};

const PIN: &str = "MCowBQYDK2VwAyEAgTRJp8E45rtMLo7LiigexGl230wGiV5/sZddXFfQUdY=";
const SPKI: &[u8] = &[
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];
pub(super) const MAX_BYTES: usize = 10 * 1024 * 1024;

pub(super) fn public_key(input: Option<&str>) -> Option<[u8; 32]> {
    let value = input
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(PIN);
    let content = if let Some(pem) = value.strip_prefix("-----BEGIN PUBLIC KEY-----") {
        pem.strip_suffix("-----END PUBLIC KEY-----")?
    } else {
        value
    };
    let der = STANDARD
        .decode(content.split_whitespace().collect::<String>())
        .ok()?;
    der.strip_prefix(SPKI)?.try_into().ok()
}

pub(super) fn configured_key() -> Option<[u8; 32]> {
    match std::env::var("RADAR_FEED_PUBKEY") {
        Ok(input) => public_key(Some(&input)),
        Err(std::env::VarError::NotPresent) => public_key(None),
        Err(_) => None,
    }
}

pub(super) fn verify(
    key: &[u8; 32],
    payload: &[u8],
    signature: &str,
) -> Result<Feed, &'static str> {
    verify_bytes(key, payload, signature)?;
    parse(payload).ok_or("invalid_schema")
}

pub(super) fn verify_bytes(
    key: &[u8; 32],
    payload: &[u8],
    signature: &str,
) -> Result<(), &'static str> {
    if payload.len() > MAX_BYTES {
        return Err("too_large");
    }
    let signature = STANDARD
        .decode(signature)
        .map_err(|_| "invalid_signature")?;
    if payload.is_empty()
        || UnparsedPublicKey::new(&ED25519, key)
            .verify(payload, &signature)
            .is_err()
    {
        return Err("invalid_signature");
    }
    Ok(())
}

pub(super) struct Feed {
    pub(super) version: String,
    pub(super) schema: u8,
    pub(super) tier: String,
    pub(super) generated_at: String,
    models: Vec<Value>,
}

pub(super) fn tier(value: &str) -> bool {
    matches!(value, "live" | "community")
}

pub(super) fn integer(value: &Value) -> Option<i64> {
    let number = value.as_f64()?;
    (number.fract() == 0. && number.abs() <= 9_007_199_254_740_991.).then_some(number as i64)
}

fn nullable_string(value: &Value) -> bool {
    value.is_null() || value.is_string()
}

fn localized(value: &Value) -> Option<Value> {
    if value.is_string() {
        return Some(value.clone());
    }
    let en = value["en"].as_str().filter(|s| !s.is_empty())?;
    let mut text = json!({"en":en});
    if let Some(pt) = value.get("pt") {
        text["pt"] = json!(pt.as_str().filter(|s| !s.is_empty())?);
    }
    Some(text)
}

pub(super) fn valid_link(value: &Value, default_port: bool) -> bool {
    value
        .as_str()
        .and_then(|s| reqwest::Url::parse(s).ok())
        .is_some_and(|url| {
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && (!default_port || url.port().is_none())
        })
}

pub(super) fn validate_referral(link: &Value) -> Option<()> {
    link["provider"].as_str()?;
    link["isDefault"].as_bool()?;
    let url = link["url"].as_str()?;
    if !matches!(link["kind"].as_str()?, "fixo" | "campanha")
        || !url.starts_with("https://")
        || reqwest::Url::parse(url).is_err()
        || !nullable_string(link.get("validUntil")?)
        || !nullable_string(link.get("requiredAction")?)
    {
        return None;
    }
    Some(())
}

fn validate_sections(raw: &Value) -> Option<()> {
    for name in ["providers", "models"] {
        integer(&raw["counts"][name])?;
    }
    for name in ["dedupedTokensPerMonth", "modelCount", "poolCount"] {
        integer(&raw["totals"][name])?;
    }
    for provider in raw["providers"].as_array()? {
        provider["id"].as_str()?;
        provider["name"].as_str()?;
    }
    for quirk in raw["quirks"].as_array()? {
        quirk["slug"].as_str()?;
        localized(&quirk["title"])?;
        localized(&quirk["body"])?;
        if !matches!(quirk["severity"].as_str()?, "info" | "warn") {
            return None;
        }
        for target in quirk["targets"].as_array()? {
            target["provider"].as_str()?;
            if !nullable_string(target.get("modelGlob")?) {
                return None;
            }
        }
    }
    if let Some(referrals) = raw.get("referrals") {
        let referrals = referrals.as_object()?;
        for kind in ["fixed", "campaigns"] {
            let Some(list) = referrals.get(kind) else {
                continue;
            };
            for link in list.as_array()? {
                validate_referral(link)?;
            }
        }
    }
    Some(())
}

fn parse(payload: &[u8]) -> Option<Feed> {
    let raw: Value = serde_json::from_slice(payload).ok()?;
    let schema = integer(&raw["schemaVersion"])?;
    let generated_at = raw["generatedAt"].as_str()?;
    let version = raw["version"].as_str()?;
    let served = raw["tier"].as_str()?;
    if raw["feed"] != "omniroute-radar"
        || !matches!(schema, 1 | 2)
        || !tier(served)
        || !generated_at.ends_with('Z')
        || chrono::DateTime::parse_from_rfc3339(generated_at).is_err()
        || !version.split('.').all(|s| {
            !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u64>().is_ok()
        })
    {
        return None;
    }
    validate_sections(&raw)?;
    let models = raw["models"]
        .as_array()?
        .iter()
        .map(|m| model(m, schema == 2))
        .collect::<Option<_>>()?;
    Some(Feed {
        schema: schema as u8,
        version: version.into(),
        tier: served.into(),
        generated_at: generated_at.into(),
        models,
    })
}

fn model(raw: &Value, v2: bool) -> Option<Value> {
    let provider = raw["provider"].as_str()?;
    let model_id = raw["modelId"].as_str()?;
    let name = raw["displayName"].as_str()?;
    let family = raw.get("familyId")?;
    let free = raw["freeType"].as_str()?;
    let tos = raw["tosRisk"].as_str()?;
    let enabled = raw["enabled"].as_bool()?;
    let context = raw.get("contextWindow")?;
    let trains = raw.get("trainsOnPrompts")?;
    if !nullable_string(family)
        || !(trains.is_boolean() || trains.is_null())
        || !matches!(
            free,
            "recurring-daily"
                | "recurring-monthly"
                | "recurring-uncapped"
                | "recurring-credit"
                | "keyless"
                | "one-time-initial"
                | "discontinued"
        )
        || !matches!(tos, "ok" | "caution" | "avoid")
    {
        return None;
    }
    let budget = &raw["budget"];
    let (tokens, pool) = match budget["kind"].as_str()? {
        "rate_only" => (0, None),
        kind @ ("per_model" | "shared_pool") => {
            let tokens = integer(&budget["tokensPerMonth"]).filter(|n| *n > 0)?;
            let pool = if kind == "shared_pool" {
                Some(budget["poolId"].as_str()?)
            } else {
                None
            };
            (tokens, pool)
        }
        _ => return None,
    };
    let mut limits = json!({});
    for field in ["rpm", "rpd", "tpm", "tpd"] {
        let value = raw["limits"].get(field)?;
        limits[field] = if value.is_null() {
            Value::Null
        } else {
            json!(integer(value)?)
        };
    }
    let context = if context.is_null() {
        None
    } else {
        Some(integer(context).filter(|n| !v2 || *n > 0)?)
    };
    let mut known = context.is_some();
    let mut capabilities = json!({});
    for field in ["tools", "vision", "thinking"] {
        let value = raw["capabilities"].get(field)?;
        if !(value.is_boolean() || (v2 && value.is_null())) {
            return None;
        }
        known |= !value.is_null();
        capabilities[field] = if !v2 && value == false {
            Value::Null
        } else {
            value.clone()
        };
    }
    let evidence = if v2 {
        let items = raw["metadataEvidenceUrls"].as_array()?;
        if (known && items.is_empty()) || !items.iter().all(|url| valid_link(url, false)) {
            return None;
        }
        Value::Array(items.clone())
    } else {
        json!([])
    };
    let setup = raw.get("setup")?;
    let setup = if setup.is_null() {
        Value::Null
    } else {
        let url = setup.get("keyUrl")?;
        if !url.is_null() && !valid_link(url, true) {
            return None;
        }
        let steps = setup["steps"]
            .as_array()?
            .iter()
            .map(localized)
            .collect::<Option<Vec<_>>>()?;
        json!({"keyUrl":url,"steps":steps})
    };
    let mut entry = json!({
        "provider":provider,"modelId":model_id,"displayName":name,"familyId":family,
        "monthlyTokens":tokens,"creditTokens":0,"freeType":free,"poolKey":pool,
        "tos":tos,"enabled":enabled,"origin":"radar","contextWindow":context,
        "capabilities":capabilities,"metadataEvidenceUrls":evidence,"limits":limits,"setup":setup,
    });
    if !trains.is_null() {
        entry["trainsOnPrompts"] = trains.clone();
    }
    if let Some(gate) = raw.get("eligibilityGate") {
        if !gate.is_null() && gate != "regional-identity" {
            return None;
        }
        // Preserve missing vs explicit null until the baseline merge.
        entry["eligibilityGate"] = gate.clone();
    }
    if !enabled {
        entry["disabledBy"] = json!("radar");
    }
    Some(entry)
}

impl Feed {
    /// Stable map order, last duplicate wins. An ID containing ':' must not
    /// overwrite another provider's model. Local settings are applied last.
    pub(super) fn merge(self, entries: &mut Vec<Value>) {
        let key = |entry: &Value| {
            (
                entry["provider"].as_str().unwrap_or_default().to_owned(),
                entry["modelId"].as_str().unwrap_or_default().to_owned(),
            )
        };
        let mut positions: HashMap<_, _> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (key(e), i))
            .collect();
        let base_len = entries.len();
        // Remove duplicates in the overlay before using baseline-only fields.
        let mut overlay = HashMap::new();
        for entry in self.models {
            let index = *positions.entry(key(&entry)).or_insert_with(|| {
                entries.push(Value::Null);
                entries.len() - 1
            });
            overlay.insert(index, entry);
        }
        for (index, mut entry) in overlay {
            if index < base_len {
                let base = &entries[index];
                entry["creditTokens"] = base["creditTokens"].clone();
                if entry.get("eligibilityGate").is_none() {
                    if let Some(gate) = base.get("eligibilityGate") {
                        entry["eligibilityGate"] = gate.clone();
                    }
                }
            }
            if entry["eligibilityGate"].is_null() {
                if let Some(fields) = entry.as_object_mut() {
                    fields.remove("eligibilityGate");
                }
            }
            entries[index] = entry;
        }
    }
}
