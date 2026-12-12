//! Static snapshot of open-sse/config/videoRegistry.ts VIDEO_PROVIDERS,
//! including the Runway, Segmind and Firefly model lists. A model being
//! recognized does not imply a native transport or credential exists.
use super::{unsafe_model_id, VEO_MODELS, XAI_MODEL};

type Entry = (&'static str, Option<&'static str>, &'static [&'static str]);

pub(super) const REGISTRY: &[Entry] = &[
    (
        "agnes",
        None,
        &[
            "agnes-video-v2.0",
            "agnes-video-2.5-flash",
            "agnes-video-2.5",
        ],
    ),
    (
        "qwen-cloud-token-plan",
        Some("qct"),
        &[
            "happyhorse-1.1-i2v",
            "happyhorse-1.1-t2v",
            "happyhorse-1.1-r2v",
        ],
    ),
    (
        "bailian-coding-plan",
        Some("bcp"),
        &[
            "happyhorse-1.1-i2v",
            "happyhorse-1.1-t2v",
            "happyhorse-1.1-r2v",
        ],
    ),
    ("vertex", None, &VEO_MODELS),
    (
        "fal-ai",
        None,
        &[
            "veo3.1/lite",
            "google/gemini-omni-flash",
            "xai/grok-imagine-video/text-to-video",
        ],
    ),
    (
        "googleflow",
        Some("flow"),
        &[
            "veo-3.1-generate",
            "veo-3.1-fast-generate",
            "veo-3.0-generate",
        ],
    ),
    (
        "kie",
        None,
        &[
            "veo/veo-3-1",
            "veo/veo-3-1-fast",
            "kling-3.0/video",
            "bytedance/seedance-2",
            "wan/2-7-text-to-video",
            "wan/2-7-image-to-video",
            "hailuo/02-text-to-video-pro",
            "hailuo/2-3-image-to-video-pro",
            "grok-imagine/text-to-video",
            "grok-imagine/image-to-video",
            "happyhorse/text-to-video",
            "happyhorse/image-to-video",
            "sora-2-text-to-video",
            "sora-2-image-to-video",
            "sora-2-pro-text-to-video",
            "sora-2-pro-image-to-video",
        ],
    ),
    ("haiper", None, &["gen2"]),
    ("leonardo", None, &["phoenix"]),
    ("pollinations", None, &["default"]),
    (
        "minimax",
        None,
        &["MiniMax-Hailuo-2.3", "MiniMax-Hailuo-02", "T2V-01-Director"],
    ),
    (
        "together",
        None,
        &["wan-ai/wan2.1-t2v-480p", "wan-ai/wan2.7-t2v"],
    ),
    (
        "replicate",
        None,
        &[
            "minimax/video-01",
            "wan-ai/wan2.1-t2v-480p",
            "tencent/hunyuan-video",
        ],
    ),
    ("comfyui", None, &["animatediff", "svd-xt"]),
    ("sdwebui", None, &["animatediff-webui"]),
    ("veoaifree-web", Some("veo-free"), &["veo", "seedance"]),
    (
        "runwayml",
        None,
        &[
            "gen4.5",
            "gen4_turbo",
            "gen3a_turbo",
            "veo3.1",
            "veo3.1_fast",
        ],
    ),
    (
        "deepinfra",
        None,
        &[
            "Wan-AI/Wan2.2-T2V-A14B",
            "Wan-AI/Wan2.2-TI2V-5B",
            "Wan-AI/Wan2.7-T2V",
            "Lightricks/LTX-2.3-Distilled",
        ],
    ),
    (
        "alibaba",
        Some("ali"),
        &[
            "happyhorse-1.1-i2v",
            "happyhorse-1.1-t2v",
            "happyhorse-1.1-r2v",
            "happyhorse-1.0-video-edit",
            "wan2.7-i2v-2026-04-25",
            "wan2.6-i2v-flash",
            "wan2.7-t2v-2026-06-12",
            "wan2.7-r2v-2026-06-12",
            "wan2.7-videoedit",
        ],
    ),
    (
        "qwen-cloud",
        Some("qwc"),
        &[
            "happyhorse-1.1-i2v",
            "happyhorse-1.1-t2v",
            "happyhorse-1.1-r2v",
            "happyhorse-1.0-video-edit",
            "wan2.7-t2v",
            "wan2.7-i2v",
            "wan2.7-r2v-2026-06-12",
            "wan2.7-videoedit",
        ],
    ),
    (
        "segmind",
        None,
        &[
            "wan2.1-t2v",
            "wan2.7-i2v",
            "hunyuan-video-t2v",
            "ltx-video-t2v",
            "kling-video-t2v",
        ],
    ),
    ("novita", None, &["wan-t2v", "kling-v1.6-t2v"]),
    ("xai", None, &[XAI_MODEL]),
    (
        "uc",
        None,
        &[
            "wan-2.2-spicy",
            "t2v-turbo",
            "t2v-standard",
            "i2v-turbo",
            "i2v-standard",
            "i2v-pro",
            "i2v-sora",
            "i2v-sora-pro",
            "cosmos-predict",
            "av-gen",
            "ltx-distilled",
            "seedance-2.0",
            "seedance-2.0-fast",
            "happyhorse",
        ],
    ),
    (
        "adobe-firefly",
        Some("firefly"),
        &[
            "kling-kling-v3",
            "kling-kling-v3-v2v-edit",
            "kling-kling-o3",
            "kling-kling-o3-v2v-create",
            "kling-kling-o3-v2v-edit",
            "kling-kling-v2-5-turbo-pro-i2v",
            "kling-kling-v3-standard-t2v",
            "kling-kling-v3-standard-i2v",
            "kling-kling-v3-pro-t2v",
            "kling-kling-v3-pro-i2v",
            "kling-kling-o3-pro-t2v",
            "kling-kling-o3-pro-i2v",
            "kling-kling-o3-pro-reference-to-video",
            "kling-kling-o3-pro-v2v-reference",
            "kling-kling-o3-pro-v2v-edit",
            "kling-kling-o3-standard-t2v",
            "kling-kling-o3-standard-i2v",
            "kling-kling-o3-standard-reference-to-video",
            "kling-kling-o3-standard-v2v-reference",
            "kling-kling-o3-standard-v2v-edit",
            "gemini-omni-omni-flash",
            "veo-3.1-generate",
            "veo-3.1-fast-generate",
            "veo-3.1-lite-generate",
            "luma-2.0-ray",
            "luma-2.0-ray-flash",
            "luma-3.0-ray",
            "luma-3.0-ray-hdr",
            "luma-3.14-ray",
            "luma-3.14-ray-hdr",
            "runway-gen4-turbo",
            "runway-gen4.5",
            "runway-aleph-2",
            "seedance-seedance-2.0",
            "seedance-seedance-2.0-fast",
        ],
    ),
    ("nanogpt", None, &["default"]),
];

/// Legacy registryUtils.ts parseModelFromRegistry. An explicit provider
/// takes precedence, then the first declaration of an exact model id wins.
/// Some bare ids contain '/' themselves (e.g. Wan-AI/Wan2.7-T2V).
pub(super) fn parse_video_model(model: &str) -> Option<(&'static str, &str)> {
    if unsafe_model_id(model) {
        return None;
    }
    for &(id, alias, _) in REGISTRY {
        for prefix in std::iter::once(id).chain(alias) {
            if let Some(rest) = model.strip_prefix(prefix).and_then(|s| s.strip_prefix('/')) {
                return Some((id, rest));
            }
        }
    }
    REGISTRY
        .iter()
        .find(|(_, _, models)| models.contains(&model))
        .map(|(id, _, _)| (*id, model))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_prefixes_precede_bare_ids_and_first_provider_wins() {
        for (requested, provider, routed) in [
            (
                "happyhorse-1.1-i2v",
                "qwen-cloud-token-plan",
                "happyhorse-1.1-i2v",
            ),
            (
                "bcp/happyhorse-1.1-i2v",
                "bailian-coding-plan",
                "happyhorse-1.1-i2v",
            ),
            ("wan2.7-i2v", "qwen-cloud", "wan2.7-i2v"),
            (
                "wan-ai/wan2.1-t2v-480p",
                "together",
                "wan-ai/wan2.1-t2v-480p",
            ),
            ("Wan-AI/Wan2.7-T2V", "deepinfra", "Wan-AI/Wan2.7-T2V"),
            ("veo3.1/lite", "fal-ai", "veo3.1/lite"),
            (
                "xai/grok-imagine-video/text-to-video",
                "xai",
                "grok-imagine-video/text-to-video",
            ),
            (
                "fal-ai/xai/grok-imagine-video/text-to-video",
                "fal-ai",
                "xai/grok-imagine-video/text-to-video",
            ),
            ("veo-3.1-generate", "googleflow", "veo-3.1-generate"),
            ("gen4_turbo", "runwayml", "gen4_turbo"),
            ("ltx-video-t2v", "segmind", "ltx-video-t2v"),
            ("default", "pollinations", "default"),
        ] {
            assert_eq!(
                parse_video_model(requested),
                Some((provider, routed)),
                "{requested}"
            );
        }
        for invalid in [
            "other/provider",
            "../gen4_turbo",
            "kie/%2fetc",
            "wan-ai/../wan2.7-t2v",
        ] {
            assert_eq!(parse_video_model(invalid), None);
        }
    }
}
