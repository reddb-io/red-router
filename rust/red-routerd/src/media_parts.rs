//! The unified media detector of the modality bridges, ported from the legacy
//! `open-sse/utils/mediaParts.ts` (`detectMediaParts`, `containsMediaKind`).
//!
//! It walks every array content part of every message (Chat Completions
//! `messages`, Responses `input` or Anthropic `messages`) up to the legacy
//! depth of 8 and reports each image, audio and video reference with the
//! message and part it sits in and, for a nested hit (a media object inside a
//! container part such as a `tool_result`), the path from that part to it.
//! The bridges extract and splice by the same walk, so their positional
//! descriptions always land on the images they describe.
//!
//! Object members are visited in key order (`serde_json` sorts them) where the
//! legacy visited insertion order; that only reorders two media objects
//! nested under different keys of one container object.

use serde_json::{Map, Value};

/// Legacy `MediaKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaKind {
    Image,
    Audio,
    Video,
}

/// Legacy `MediaPart.shape`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaShape {
    ImageUrl,
    ImageBase64,
    ImageSourceUrl,
    InputImage,
    DataUriString,
    InputAudio,
    AudioUrl,
    AudioSource,
    InputVideo,
    VideoUrl,
    VideoSource,
    ImageIndicator,
}

/// One step of a nested hit's path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PathStep {
    Key(String),
    Index(usize),
}

/// Legacy `MediaPart`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MediaPart {
    pub(crate) kind: MediaKind,
    /// The URL, data URI or base64 payload.
    pub(crate) reference: String,
    pub(crate) message_index: usize,
    pub(crate) part_index: usize,
    pub(crate) nested: bool,
    pub(crate) path: Vec<PathStep>,
    pub(crate) shape: MediaShape,
}

/// Legacy `MAX_DEPTH`.
const MAX_DEPTH: usize = 8;

struct Walk {
    out: Vec<MediaPart>,
    message_index: usize,
    part_index: usize,
    stop_at: Option<MediaKind>,
    found: bool,
}

impl Walk {
    fn push(
        &mut self,
        kind: MediaKind,
        reference: String,
        shape: MediaShape,
        depth: usize,
        path: &[PathStep],
    ) {
        self.out.push(MediaPart {
            kind,
            reference,
            message_index: self.message_index,
            part_index: self.part_index,
            nested: depth > 0,
            path: path.to_vec(),
            shape,
        });
        if self.stop_at == Some(kind) {
            self.found = true;
        }
    }
}

/// Legacy `urlFrom`: a string, or the `url` string of an object.
fn url_from(raw: Option<&Value>) -> Option<&str> {
    match raw? {
        Value::String(text) => Some(text),
        Value::Object(object) => object.get("url").and_then(Value::as_str),
        _ => None,
    }
}

/// JavaScript `??`: the first value that is neither missing nor `null`.
fn coalesce<'a>(first: Option<&'a Value>, second: Option<&'a Value>) -> Option<&'a Value> {
    first.filter(|value| !value.is_null()).or(second)
}

fn image_shapes(
    object: &Map<String, Value>,
    kind: Option<&str>,
    walk: &mut Walk,
    depth: usize,
    path: &[PathStep],
) -> bool {
    if matches!(kind, Some("image_url" | "input_image")) {
        if let Some(url) = url_from(object.get("image_url")).filter(|url| !url.is_empty()) {
            let shape = if kind == Some("input_image") {
                MediaShape::InputImage
            } else {
                MediaShape::ImageUrl
            };
            walk.push(MediaKind::Image, url.to_owned(), shape, depth, path);
            return true;
        }
    }
    if kind == Some("image") {
        let source = object.get("source").and_then(Value::as_object);
        let source_type = source.and_then(|source| source.get("type"));
        if source_type.and_then(Value::as_str) == Some("base64") {
            if let Some(data) = source.and_then(|source| source.get("data")?.as_str()) {
                let media = source
                    .and_then(|source| source.get("media_type")?.as_str())
                    .unwrap_or("image/png");
                walk.push(
                    MediaKind::Image,
                    format!("data:{media};base64,{data}"),
                    MediaShape::ImageBase64,
                    depth,
                    path,
                );
                return true;
            }
        }
        if source_type.and_then(Value::as_str) == Some("url") {
            if let Some(url) = source
                .and_then(|source| source.get("url")?.as_str())
                .filter(|url| !url.is_empty())
            {
                walk.push(
                    MediaKind::Image,
                    url.to_owned(),
                    MediaShape::ImageSourceUrl,
                    depth,
                    path,
                );
                return true;
            }
        }
    }
    false
}

fn audio_shapes(
    object: &Map<String, Value>,
    kind: Option<&str>,
    media_type: Option<&Value>,
    walk: &mut Walk,
    depth: usize,
    path: &[PathStep],
) {
    if kind == Some("input_audio") {
        if let Some(data) = object
            .get("input_audio")
            .and_then(Value::as_object)
            .and_then(|audio| audio.get("data")?.as_str())
        {
            walk.push(
                MediaKind::Audio,
                data.to_owned(),
                MediaShape::InputAudio,
                depth,
                path,
            );
            return;
        }
    }
    if kind == Some("audio_url") {
        if let Some(url) = url_from(object.get("audio_url")).filter(|url| !url.is_empty()) {
            walk.push(
                MediaKind::Audio,
                url.to_owned(),
                MediaShape::AudioUrl,
                depth,
                path,
            );
            return;
        }
    }
    if media_type
        .and_then(Value::as_str)
        .is_some_and(|media| media.starts_with("audio/"))
    {
        if let Some(data) = object
            .get("source")
            .and_then(|source| source.get("data")?.as_str())
        {
            walk.push(
                MediaKind::Audio,
                data.to_owned(),
                MediaShape::AudioSource,
                depth,
                path,
            );
        }
    }
}

fn video_shapes(
    object: &Map<String, Value>,
    kind: Option<&str>,
    media_type: Option<&Value>,
    walk: &mut Walk,
    depth: usize,
    path: &[PathStep],
) -> bool {
    if kind == Some("input_video") {
        let raw = coalesce(
            coalesce(object.get("video_url"), object.get("input_video")),
            object.get("url"),
        );
        if let Some(reference) = url_from(raw).filter(|url| !url.is_empty()) {
            walk.push(
                MediaKind::Video,
                reference.to_owned(),
                MediaShape::InputVideo,
                depth,
                path,
            );
            return true;
        }
    }
    if kind == Some("video_url") {
        if let Some(reference) = url_from(object.get("video_url")).filter(|url| !url.is_empty()) {
            walk.push(
                MediaKind::Video,
                reference.to_owned(),
                MediaShape::VideoUrl,
                depth,
                path,
            );
            return true;
        }
    }
    // Legacy `obj.source` is truthy for any non-null source value.
    let Some(source) = object
        .get("source")
        .filter(|source| crate::vision_bridge::truthy(source))
    else {
        return false;
    };
    let video_media = media_type
        .and_then(Value::as_str)
        .filter(|media| media.to_lowercase().starts_with("video/"));
    if let (Some(media), Some(data)) = (video_media, source.get("data").and_then(Value::as_str)) {
        walk.push(
            MediaKind::Video,
            format!("data:{media};base64,{data}"),
            MediaShape::VideoSource,
            depth,
            path,
        );
        return true;
    }
    let reference = url_from(source.get("url")).filter(|url| !url.is_empty());
    let explicit_url =
        kind == Some("video") && source.get("type").and_then(Value::as_str) == Some("url");
    if let Some(reference) = reference {
        if explicit_url || kind == Some("video_source") || video_media.is_some() {
            walk.push(
                MediaKind::Video,
                reference.to_owned(),
                MediaShape::VideoSource,
                depth,
                path,
            );
            return true;
        }
    }
    false
}

fn image_indicators(
    object: &Map<String, Value>,
    kind: Option<&str>,
    media_type: Option<&Value>,
    walk: &mut Walk,
    depth: usize,
    path: &[PathStep],
) -> bool {
    let lower = kind.map(str::to_lowercase);
    let looks_like_image = matches!(
        lower.as_deref(),
        Some("image" | "image_url" | "input_image")
    ) || object.contains_key("image_url")
        || object.contains_key("input_image");
    let image_media = media_type
        .and_then(Value::as_str)
        .is_some_and(|media| media.to_lowercase().starts_with("image/"));
    if !looks_like_image && !image_media {
        return false;
    }
    let reference = url_from(coalesce(object.get("image_url"), object.get("input_image")))
        .unwrap_or_default()
        .to_owned();
    walk.push(
        MediaKind::Image,
        reference,
        MediaShape::ImageIndicator,
        depth,
        path,
    );
    true
}

fn inspect(value: &Value, walk: &mut Walk, depth: usize, path: &mut Vec<PathStep>) {
    if walk.found || depth > MAX_DEPTH {
        return;
    }
    match value {
        Value::String(text) => {
            if text.starts_with("data:image/") {
                walk.push(
                    MediaKind::Image,
                    text.clone(),
                    MediaShape::DataUriString,
                    depth,
                    path,
                );
            }
            if text.starts_with("data:video/") {
                walk.push(
                    MediaKind::Video,
                    text.clone(),
                    MediaShape::DataUriString,
                    depth,
                    path,
                );
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                path.push(PathStep::Index(index));
                inspect(item, walk, depth + 1, path);
                path.pop();
                if walk.found {
                    return;
                }
            }
        }
        Value::Object(object) => {
            let kind = object.get("type").and_then(Value::as_str);
            if image_shapes(object, kind, walk, depth, path) {
                return;
            }
            let media_type = object
                .get("source")
                .and_then(|source| source.get("media_type"));
            audio_shapes(object, kind, media_type, walk, depth, path);
            if walk.found {
                return;
            }
            if video_shapes(object, kind, media_type, walk, depth, path) {
                return;
            }
            if image_indicators(object, kind, media_type, walk, depth, path) {
                return;
            }
            for (key, nested) in object {
                path.push(PathStep::Key(key.clone()));
                inspect(nested, walk, depth + 1, path);
                path.pop();
                if walk.found {
                    return;
                }
            }
        }
        _ => {}
    }
}

fn walk_messages(messages: &[Value], stop_at: Option<MediaKind>) -> Walk {
    let mut walk = Walk {
        out: Vec::new(),
        message_index: 0,
        part_index: 0,
        stop_at,
        found: false,
    };
    for (message_index, message) in messages.iter().enumerate() {
        let Some(content) = message.get("content").and_then(Value::as_array) else {
            continue;
        };
        for (part_index, part) in content.iter().enumerate() {
            walk.message_index = message_index;
            walk.part_index = part_index;
            inspect(part, &mut walk, 0, &mut Vec::new());
            if walk.found {
                return walk;
            }
        }
    }
    walk
}

/// Legacy `detectMediaParts`.
pub(crate) fn detect_media_parts(messages: &[Value]) -> Vec<MediaPart> {
    walk_messages(messages, None).out
}

/// Legacy `containsMediaKind`.
#[allow(dead_code)] // The audio and video bridges' cheap presence check.
pub(crate) fn contains_media_kind(messages: &[Value], kind: MediaKind) -> bool {
    walk_messages(messages, Some(kind)).found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn audio_hits_keep_walking_and_video_sources_need_a_video_hint() {
        let messages = vec![json!({"content": [
            {"type": "input_audio", "input_audio": {"data": "AAAA"}},
            {"type": "document", "source": {"type": "url", "url": "https://x/doc.pdf"}},
            {"type": "video", "source": {"type": "url", "url": "https://x/v.mp4"}},
            {"type": "file", "source": {"media_type": "video/MP4", "data": "QQ=="}},
            {"type": "file", "source": {"media_type": "audio/wav", "data": "UklG"}},
        ]})];
        let parts = detect_media_parts(&messages);
        let shapes: Vec<(MediaShape, &str)> = parts
            .iter()
            .map(|part| (part.shape, part.reference.as_str()))
            .collect();
        assert_eq!(
            shapes,
            vec![
                (MediaShape::InputAudio, "AAAA"),
                (MediaShape::VideoSource, "https://x/v.mp4"),
                (MediaShape::VideoSource, "data:video/MP4;base64,QQ=="),
                (MediaShape::AudioSource, "UklG"),
            ]
        );
        assert!(contains_media_kind(&messages, MediaKind::Video));
        assert!(!contains_media_kind(&messages, MediaKind::Image));
    }

    #[test]
    fn the_walk_stops_below_the_legacy_depth() {
        let mut nested = json!({"type": "image_url", "image_url": {"url": "https://x/deep.png"}});
        for _ in 0..9 {
            nested = json!([nested]);
        }
        assert!(detect_media_parts(&[json!({"content": [nested]})]).is_empty());
    }
}
