//! Native endpoint defaults for gateway accounts. The provider protocols and
//! credential handling are shared with the other managed accounts.
use serde::Deserialize;
use std::sync::LazyLock;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    id: String,
    base: Option<String>,
    pub(crate) messages_auth: String,
}

static PRESETS: LazyLock<Vec<Preset>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("gateway_presets.json")).expect("built-in gateway presets")
});

pub fn for_provider(provider: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|preset| preset.id == provider)
}

impl Preset {
    /// Accept a documented API base or a full endpoint. Keep explicit full
    /// URLs unchanged so deployments with custom paths can select a protocol.
    pub fn endpoint(&self, configured: &str, protocol: &str) -> Result<String, &'static str> {
        let base = configured.trim();
        let base = if base.is_empty() {
            self.base
                .as_deref()
                .ok_or("Gateway upstream URL is required")?
        } else {
            base
        };
        let mut url = reqwest::Url::parse(base).map_err(|_| "invalid upstream URL")?;
        let path = url.path().trim_end_matches('/');
        if !path.ends_with("/v1") || url.query().is_some() || url.fragment().is_some() {
            return Ok(base.to_owned());
        }
        let suffix = match protocol {
            "auto" | "openai" => "/chat/completions",
            "openai-responses" => "/responses",
            "anthropic" => "/messages",
            _ => return Ok(base.to_owned()),
        };
        url.set_path(&format!("{path}{suffix}"));
        Ok(url.into())
    }
}
