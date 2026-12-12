//! Legacy referralsFeedSchema, offersFeedSchema, intelFeedSchema and the
//! projections in src/lib/radar/index.ts. Keep the signed envelope intact.
//! Unknown referral fields are stripped, while offers and Intel are strict.
use super::*;
use feed::integer;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Channel {
    Catalog,
    Referrals,
    Offers,
    Intel,
}

impl Channel {
    pub(super) const ALL: [Self; 4] = [Self::Catalog, Self::Referrals, Self::Offers, Self::Intel];
    pub(super) const AUXILIARY: [Self; 3] = [Self::Referrals, Self::Offers, Self::Intel];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Referrals => "referrals",
            Self::Offers => "offers",
            Self::Intel => "intel",
        }
    }

    pub(super) fn live_only(self) -> bool {
        matches!(self, Self::Offers | Self::Intel)
    }

    pub(super) fn stale_ms(self) -> i64 {
        if self == Self::Referrals {
            3_600_000
        } else {
            86_400_000
        }
    }

    pub(super) fn empty(self) -> Value {
        match self {
            Self::Referrals => json!({"fixed":[],"campaigns":[],"tier":null}),
            Self::Offers => json!({"offers":[],"meta":null}),
            Self::Intel => json!({"intel":null,"meta":null}),
            Self::Catalog => Value::Null,
        }
    }
}

fn strict(value: &Value, fields: &[&str]) -> bool {
    value.as_object().is_some_and(|map| {
        map.len() == fields.len() && fields.iter().all(|field| map.contains_key(*field))
    })
}

fn identifier(value: &Value, max: usize, model: bool) -> bool {
    let Some(s) = value.as_str() else {
        return false;
    };
    s.len() <= max
        && s.bytes().enumerate().all(|(index, b)| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || (model && b.is_ascii_uppercase())
                || index > 0
                    && (matches!(b, b'.' | b'_' | b'-') || model && matches!(b, b':' | b'/'))
        })
        && !s.is_empty()
}

fn dotted(value: &Value) -> bool {
    let Some(s) = value.as_str() else {
        return false;
    };
    let mut parts = s.split('.');
    [4, 2, 2, 0].into_iter().all(|len| {
        parts.next().is_some_and(|p| {
            !p.is_empty() && (len == 0 || p.len() == len) && p.bytes().all(|b| b.is_ascii_digit())
        })
    }) && parts.next().is_none()
}

fn timestamp(value: &Value) -> Option<i64> {
    let raw = value.as_str()?;
    if !raw.ends_with('Z') || raw.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|d| d.timestamp_millis())
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%MZ")
                .ok()
                .map(|d| d.and_utc().timestamp_millis())
        })
}

fn localized(raw: &Value) -> bool {
    let nonempty = |value: &Value| value.as_str().is_some_and(|s| !s.is_empty());
    nonempty(&raw["en"])
        && (strict(raw, &["en"]) || (strict(raw, &["en", "pt"]) && nonempty(&raw["pt"])))
}

/// Per-kind bounds are part of the signed contract, as is the requirement
/// that partner perks exceed an equivalent public benefit.
fn benefit(raw: &Value) -> Option<(&str, Option<&str>, i64)> {
    let kind = raw["kind"].as_str()?;
    let (amount, currency) = match kind {
        "percent_off" if strict(raw, &["kind", "basisPoints"]) => (
            integer(&raw["basisPoints"]).filter(|n| (1..=10_000).contains(n))?,
            None,
        ),
        "trial_days" if strict(raw, &["kind", "days"]) => (
            integer(&raw["days"]).filter(|n| (1..=3650).contains(n))?,
            None,
        ),
        "credit" if strict(raw, &["kind", "amountMinor", "currency"]) => {
            let currency = raw["currency"].as_str()?;
            if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
                return None;
            }
            (
                integer(&raw["amountMinor"]).filter(|n| *n > 0)?,
                Some(currency),
            )
        }
        _ => return None,
    };
    Some((kind, currency, amount))
}

fn valid_offer(offer: &Value) -> bool {
    if !strict(
        offer,
        &[
            "id",
            "provider",
            "title",
            "description",
            "benefit",
            "publicBenefit",
            "conditions",
            "validUntil",
            "url",
            "partner",
        ],
    ) || !identifier(&offer["id"], 120, false)
        || !identifier(&offer["provider"], 120, false)
        || !["title", "description", "conditions"]
            .iter()
            .all(|field| localized(&offer[*field]))
        || !feed::valid_link(&offer["url"], false)
        || !(offer["validUntil"].is_null() || timestamp(&offer["validUntil"]).is_some())
    {
        return false;
    }
    let Some((kind, currency, value)) = benefit(&offer["benefit"]) else {
        return false;
    };
    match offer["partner"].as_bool() {
        Some(false) => offer["publicBenefit"].is_null(),
        Some(true) => benefit(&offer["publicBenefit"]).is_some_and(
            |(public_kind, public_currency, public)| {
                public_kind == kind && public_currency == currency && value > public
            },
        ),
        None => false,
    }
}

fn valid_ranking(raw: &Value) -> bool {
    let count = |key: &str| integer(&raw[key]).filter(|n| *n >= 0);
    let (Some(matches), Some(wins), Some(losses), Some(draws)) = (
        count("matches"),
        count("wins"),
        count("losses"),
        count("draws"),
    ) else {
        return false;
    };
    strict(
        raw,
        &[
            "rank", "provider", "modelId", "category", "rating", "matches", "wins", "losses",
            "draws",
        ],
    ) && integer(&raw["rank"]).is_some_and(|n| n > 0)
        && identifier(&raw["provider"], 120, false)
        && identifier(&raw["modelId"], 240, true)
        && identifier(&raw["category"], 80, false)
        && integer(&raw["rating"]).is_some()
        && matches == wins + losses + draws
}

fn valid_intel(raw: &Value) -> bool {
    let catalog = &raw["catalog"];
    let delta = |value: &Value| {
        let fields = ["current", "added", "removed"];
        strict(value, &fields)
            && fields
                .iter()
                .all(|field| integer(&value[*field]).is_some_and(|n| n >= 0))
    };
    let method = &raw["methodology"];
    strict(
        raw,
        &[
            "feed",
            "schemaVersion",
            "version",
            "generatedAt",
            "tier",
            "methodology",
            "rankings",
            "catalog",
        ],
    ) && strict(method, &["kind", "initialRating", "kFactor"])
        && method["kind"] == "elo"
        && integer(&method["initialRating"]) == Some(1000)
        && integer(&method["kFactor"]) == Some(32)
        && raw["rankings"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(valid_ranking))
        && strict(
            catalog,
            &[
                "currentVersion",
                "previousVersion",
                "currentGeneratedAt",
                "ageDays",
                "freshness",
                "providers",
                "models",
                "trend",
            ],
        )
        && dotted(&catalog["currentVersion"])
        && (catalog["previousVersion"].is_null() || dotted(&catalog["previousVersion"]))
        && timestamp(&catalog["currentGeneratedAt"]).is_some()
        && integer(&catalog["ageDays"]).is_some_and(|n| n >= 0)
        && matches!(
            catalog["freshness"].as_str(),
            Some("fresh" | "aging" | "stale")
        )
        && matches!(
            catalog["trend"].as_str(),
            Some("growing" | "stable" | "shrinking")
        )
        && delta(&catalog["providers"])
        && delta(&catalog["models"])
}

fn referrals(raw: &mut Value) -> Option<()> {
    for key in ["fixed", "campaigns"] {
        let list = raw.get_mut("referrals")?.get_mut(key)?.as_array_mut()?;
        for item in list {
            feed::validate_referral(item)?;
            item.as_object_mut()?.retain(|name, _| {
                matches!(
                    name.as_str(),
                    "provider" | "url" | "kind" | "validUntil" | "requiredAction" | "isDefault"
                )
            });
        }
    }
    Some(())
}

pub(super) struct Auxiliary {
    pub(super) channel: Channel,
    raw: Value,
    generated_ms: i64,
}

impl Auxiliary {
    pub(super) fn verify(
        channel: Channel,
        key: &[u8; 32],
        payload: &[u8],
        signature: &str,
    ) -> Result<Self, &'static str> {
        feed::verify_bytes(key, payload, signature)?;
        serde_json::from_slice(payload)
            .ok()
            .and_then(|raw| Self::parse(channel, raw))
            .ok_or("invalid_schema")
    }

    fn parse(channel: Channel, mut raw: Value) -> Option<Self> {
        let generated_ms = timestamp(&raw["generatedAt"])?;
        if integer(&raw["schemaVersion"]) != Some(1)
            || raw["feed"] != format!("omniroute-radar-{}", channel.name())
            || (channel.live_only() && (!dotted(&raw["version"]) || raw["tier"] != "live"))
        {
            return None;
        }
        match channel {
            Channel::Referrals => referrals(&mut raw)?,
            Channel::Offers => {
                let offers = raw["offers"].as_array()?;
                if !strict(
                    &raw,
                    &[
                        "feed",
                        "schemaVersion",
                        "version",
                        "generatedAt",
                        "tier",
                        "count",
                        "offers",
                    ],
                ) || integer(&raw["count"]) != Some(offers.len() as i64)
                    || !offers.iter().all(valid_offer)
                {
                    return None;
                }
            }
            Channel::Intel if valid_intel(&raw) => {}
            _ => return None,
        }
        Some(Self {
            channel,
            raw,
            generated_ms,
        })
    }

    fn version(&self) -> &str {
        let key = if self.channel == Channel::Referrals {
            "generatedAt"
        } else {
            "version"
        };
        self.raw[key].as_str().unwrap_or_default()
    }

    pub(super) fn newer_than(&self, previous: &Self) -> bool {
        if self.channel == Channel::Referrals {
            // An unchanged snapshot still acknowledges the hourly refresh.
            self.generated_ms >= previous.generated_ms
        } else {
            sync::version_cmp(self.version(), previous.version()).is_gt()
        }
    }

    pub(super) fn updated(&self, tier: &str) -> Value {
        if self.channel == Channel::Referrals {
            json!({"status":"updated","generatedAt":self.version(),"tier":tier})
        } else {
            json!({"status":"updated","version":self.version()})
        }
    }

    pub(super) fn status(&self, cache: &store::Cache) -> Value {
        let mut info = json!({"available":true,"version":self.version(),"tier":cache.served_tier,"fetchedAt":cache.fetched_at});
        if self.channel == Channel::Referrals {
            info["generatedAt"] = self.version().into();
        }
        info
    }

    pub(super) fn project(mut self, cache: &store::Cache, now: i64) -> Value {
        let mut meta =
            json!({"version":self.version(),"tier":cache.served_tier,"fetchedAt":cache.fetched_at});
        match self.channel {
            Channel::Referrals => json!({
                "fixed":self.raw["referrals"]["fixed"],"campaigns":self.raw["referrals"]["campaigns"],"tier":cache.served_tier
            }),
            Channel::Offers => {
                if let Some(rows) = self.raw["offers"].as_array_mut() {
                    rows.retain(|offer| {
                        offer["validUntil"].is_null()
                            || timestamp(&offer["validUntil"]).is_some_and(|t| t > now)
                    });
                }
                json!({"offers":self.raw["offers"],"meta":meta})
            }
            Channel::Intel => {
                meta["supporterVerified"] = true.into();
                json!({"intel":self.raw,"meta":meta})
            }
            Channel::Catalog => Value::Null,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radar_auxiliary_contract_matches_typescript() {
        let oracle: Value =
            serde_json::from_str(include_str!("radar_auxiliary_oracle.json")).unwrap();
        let channel = |name: &str| {
            Channel::AUXILIARY
                .into_iter()
                .find(|kind| kind.name() == name)
                .unwrap()
        };
        let cache = store::Cache {
            signature: String::new(),
            payload: String::new(),
            served_tier: "live".into(),
            supporter_identity: None,
            fetched_at: oracle["fetchedAt"].as_str().unwrap().to_owned(),
        };
        for kind in Channel::AUXILIARY {
            let value = Auxiliary::parse(kind, oracle["samples"][kind.name()].clone()).unwrap();
            assert_eq!(
                value.project(&cache, timestamp(&oracle["now"]).unwrap()),
                oracle["expected"][kind.name()]
            );
        }
        for case in oracle["mutations"].as_array().unwrap() {
            let kind = channel(case["name"].as_str().unwrap());
            let mut sample = oracle["samples"][kind.name()].clone();
            // The TS oracle also adds unknown properties to exercise strict
            // schemas. Only the parent must exist before assigning a field.
            let (parent, field) = case["path"].as_str().unwrap().rsplit_once('/').unwrap();
            sample
                .pointer_mut(parent)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert(field.to_owned(), case["value"].clone());
            assert_eq!(
                Auxiliary::parse(kind, sample).is_some(),
                case["valid"].as_bool().unwrap(),
                "{case}"
            );
        }
    }
}
