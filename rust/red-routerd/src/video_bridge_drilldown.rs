//! The video bridge's frame drill-down cache and its handle lifecycle,
//! ported from the legacy `src/lib/guardrails/videoBridgeDrilldown.ts` and
//! `videoBridgeDrilldownLifecycle.ts`, with the request contracts of the
//! routes `/api/modality-bridge/video/drilldown` and
//! `/api/v1/video-bridge/drilldown` (served by `modality_bridge_api.rs`).
//!
//! An entry keeps at most 16 canonical JPEG frames of one video for one
//! opaque principal, session and video reference (only SHA-256-derived keys
//! are stored), for ten minutes, under per-principal (16 entries, 64 MiB)
//! and global (64 entries, 256 MiB) bounds with least-recently-used
//! eviction. Every frame is a canonical Base64 JPEG that is fully decoded and
//! re-encoded (`video_bridge_media.rs`); its dimensions come from the decode.
//! The derivation metadata records the format, resolution, policy, version,
//! creation time, a content hash over the stored frames and the hashed
//! parent reference.
//!
//! The lifecycle hands out opaque 64-hex handles scoped to a principal and
//! serves them as pages of size variants. Like the legacy tree, nothing in
//! the daemon produces handles yet (no in-process producer), so the public
//! route answers only what a future producer registers.

use crate::video_bridge_media::{NormalizedJpeg, DRILLDOWN_MAX_FRAME_BYTES, MAX_FRAME_DIMENSION};
use crate::video_bridge_runtime::{
    resolve_focus_window, FocusBounds, FocusWindow, JPEG_FRAME_DATA_URI_PREFIX,
};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// Legacy `VIDEO_DRILLDOWN_MAX_ENTRY_BYTES` (also the page budget).
pub(crate) const MAX_ENTRY_BYTES: usize = 32 * 1024 * 1024;
const MAX_DURATION_SECONDS: f64 = 600.0;
const MAX_FRAMES: usize = 16;
/// Legacy `VIDEO_DRILLDOWN_MAX_FRAME_DATA_URI_CHARS`.
pub(crate) const MAX_FRAME_DATA_URI_CHARS: usize =
    JPEG_FRAME_DATA_URI_PREFIX.len() + DRILLDOWN_MAX_FRAME_BYTES.div_ceil(3) * 4;
/// Legacy `VIDEO_DRILLDOWN_MAX_BODY_BYTES` of the internal route.
pub(crate) const MAX_BODY_BYTES: usize = MAX_ENTRY_BYTES.div_ceil(3) * 4 + 64 * 1024;
const MAX_PAGE_FRAMES: usize = 8;
const HANDLE_TTL_MS: f64 = 10.0 * 60.0 * 1000.0;
const MAX_HANDLES: usize = 4096;
const MAX_HANDLES_PER_PRINCIPAL: usize = 64;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// JavaScript `String(number)` as a JSON number value.
fn number(value: f64) -> Value {
    crate::a2a::js_number_value(value)
}

/// Legacy `digestKey`: each part length-prefixed.
pub(crate) fn digest_key(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part.len().to_string());
        hash.update(":");
        hash.update(part);
    }
    hex(&hash.finalize())
}

fn update_part(hash: &mut Sha256, bytes: &[u8]) {
    hash.update(bytes.len().to_string());
    hash.update(":");
    hash.update(bytes);
}

/// Legacy `isDerivationToken`.
pub(crate) fn is_derivation_token(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && value.encode_utf16().count() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'/' | b'-'))
}

/// Legacy `isSha256Id`.
pub(crate) fn is_sha256_id(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Legacy `isCanonicalBase64Alphabet`.
pub(crate) fn is_canonical_base64_alphabet(value: &str) -> bool {
    if value.len() < 4 || value.len() % 4 != 0 {
        return false;
    }
    let padding = if value.ends_with("==") {
        2
    } else if value.ends_with('=') {
        1
    } else {
        0
    };
    let content = &value.as_bytes()[..value.len() - padding];
    content
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
}

/// Legacy `validPrincipal`.
pub(crate) fn valid_principal(principal: &str) -> bool {
    (1..=256).contains(&principal.len())
        && principal.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
}

/// Legacy `validOpaqueId` (lengths in UTF-16 units).
pub(crate) fn valid_opaque_id(value: &str, max: usize) -> bool {
    let length = value.encode_utf16().count();
    (1..=max).contains(&length) && value == crate::vision_bridge::js_trim(value)
}

fn valid_identity(principal: &str, session: &str, video_ref: Option<&str>) -> bool {
    valid_principal(principal)
        && valid_opaque_id(session, 128)
        && video_ref.is_none_or(|video_ref| valid_opaque_id(video_ref, 4096))
}

/// Re-encodes and measures one frame (legacy `normalizeJpeg`).
pub(crate) type Normalizer = fn(&[u8]) -> Result<NormalizedJpeg, &'static str>;

/// One submitted frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameInput {
    pub(crate) data_uri: String,
    pub(crate) timestamp_seconds: f64,
}

/// Legacy `VideoDrilldownPutValue`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PutValue {
    pub(crate) parent_content_hash: String,
    pub(crate) policy: String,
    pub(crate) version: String,
    pub(crate) duration_seconds: f64,
    pub(crate) frames: Vec<FrameInput>,
}

#[derive(Clone, Debug, PartialEq)]
struct StoredFrame {
    data: Vec<u8>,
    width: u32,
    height: u32,
    timestamp_seconds: f64,
}

/// Legacy `VideoDrilldownDerivationMetadata`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Derivation {
    content_hash: String,
    created_at: f64,
    parent_content_hash: String,
    reference_hash: String,
    policy: String,
    width: u32,
    height: u32,
    version: String,
}

impl Derivation {
    fn to_json(&self) -> Value {
        json!({
            "contentHash": self.content_hash,
            "createdAt": number(self.created_at),
            "format": "image/jpeg",
            "parent": {
                "contentHash": self.parent_content_hash,
                "referenceHash": self.reference_hash,
            },
            "policy": self.policy,
            "resolution": {"height": self.height, "width": self.width},
            "version": self.version,
        })
    }
}

#[derive(Clone, Debug)]
struct Stored {
    bytes: usize,
    derivation: Derivation,
    duration_seconds: f64,
    expires_at: f64,
    frames: Vec<StoredFrame>,
    principal_key: String,
    session_key: String,
}

/// A served frame (legacy `VideoDrilldownFrame`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Frame {
    pub(crate) data_uri: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) timestamp_seconds: f64,
}

impl Frame {
    fn to_json(&self) -> Value {
        json!({
            "dataUri": self.data_uri,
            "height": self.height,
            "timestampSeconds": number(self.timestamp_seconds),
            "width": self.width,
        })
    }
}

fn window_json(window: &FocusWindow) -> Value {
    json!({
        "endSeconds": number(window.end_seconds),
        "startSeconds": number(window.start_seconds),
    })
}

/// Legacy `VideoDrilldownResult`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Drilldown {
    derivation: Derivation,
    duration_seconds: f64,
    focus_window: Option<FocusWindow>,
    frames: Vec<Frame>,
}

impl Drilldown {
    pub(crate) fn to_json(&self) -> Value {
        let mut value = json!({
            "derivation": self.derivation.to_json(),
            "durationSeconds": number(self.duration_seconds),
            "frames": self.frames.iter().map(Frame::to_json).collect::<Vec<_>>(),
        });
        if let Some(window) = &self.focus_window {
            value["focusWindow"] = window_json(window);
        }
        value
    }
}

/// Legacy `getUsage` (read by tests only, as in the legacy tree).
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Usage {
    pub(crate) bytes: usize,
    pub(crate) entries: usize,
    pub(crate) total_bytes: usize,
    pub(crate) total_entries: usize,
}

/// Legacy `VideoDrilldownCacheOptions`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub(crate) max_entries: usize,
    pub(crate) max_entries_per_principal: usize,
    pub(crate) max_bytes_per_principal: usize,
    pub(crate) max_total_bytes: usize,
    pub(crate) ttl_ms: f64,
}

/// The legacy routes' bounds.
pub(crate) const ROUTE_LIMITS: Limits = Limits {
    max_entries: 64,
    max_entries_per_principal: 16,
    max_bytes_per_principal: 64 * 1024 * 1024,
    max_total_bytes: 256 * 1024 * 1024,
    ttl_ms: 10.0 * 60.0 * 1000.0,
};

/// A validated entry, ready to commit (the CPU work of a put).
pub(crate) struct Prepared {
    principal_key: String,
    session_key: String,
    key: String,
    frames: Vec<StoredFrame>,
    bytes: usize,
    duration_seconds: f64,
    derivation: Derivation,
}

fn decode_frame(data_uri: &str, normalize: Normalizer) -> Result<StoredFrame, &'static str> {
    let Some(encoded) = data_uri.strip_prefix(JPEG_FRAME_DATA_URI_PREFIX) else {
        return Err("Invalid drill-down JPEG frame");
    };
    if data_uri.encode_utf16().count() > MAX_FRAME_DATA_URI_CHARS {
        return Err("Drill-down frame byte limit exceeded");
    }
    if !is_canonical_base64_alphabet(encoded) {
        return Err("Drill-down JPEG must use canonical Base64");
    }
    // The strict decoder refuses non-zero trailing bits: a non-canonical
    // encoding.
    let data = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| "Drill-down JPEG must use canonical Base64")?;
    if data.is_empty() || data.len() > DRILLDOWN_MAX_FRAME_BYTES {
        return Err("Drill-down frame byte limit exceeded");
    }
    let normalized = normalize(&data)?;
    if normalized.data.is_empty()
        || normalized.data.len() > DRILLDOWN_MAX_FRAME_BYTES
        || !(1..=MAX_FRAME_DIMENSION).contains(&normalized.width)
        || !(1..=MAX_FRAME_DIMENSION).contains(&normalized.height)
    {
        return Err("Invalid canonical drill-down JPEG frame");
    }
    Ok(StoredFrame {
        data: normalized.data,
        width: normalized.width,
        height: normalized.height,
        timestamp_seconds: 0.0,
    })
}

/// Legacy `validateFrames`, the byte budgets and `buildDerivationMetadata`
/// (without the creation time).
pub(crate) fn prepare(
    principal: &str,
    session: &str,
    video_ref: &str,
    value: &PutValue,
    limits: Limits,
    normalize: Normalizer,
) -> Result<Prepared, &'static str> {
    if !valid_identity(principal, session, Some(video_ref)) {
        return Err("Drill-down cache key is invalid");
    }
    let duration = value.duration_seconds;
    if !duration.is_finite()
        || duration <= 0.0
        || duration > MAX_DURATION_SECONDS
        || value.frames.is_empty()
        || value.frames.len() > MAX_FRAMES
    {
        return Err("Invalid drill-down duration or frame count");
    }
    let mut frames: Vec<StoredFrame> = Vec::with_capacity(value.frames.len());
    let mut bytes = 0;
    for frame in &value.frames {
        let timestamp = frame.timestamp_seconds;
        if !timestamp.is_finite() || timestamp < 0.0 || timestamp > duration {
            return Err("Invalid drill-down JPEG frame");
        }
        let mut decoded = decode_frame(&frame.data_uri, normalize)?;
        if frames
            .first()
            .is_some_and(|first| (first.width, first.height) != (decoded.width, decoded.height))
        {
            return Err("Drill-down frames must use one auditable resolution");
        }
        bytes += decoded.data.len();
        if bytes > MAX_ENTRY_BYTES {
            return Err("Drill-down response byte limit exceeded");
        }
        decoded.timestamp_seconds = timestamp;
        frames.push(decoded);
    }
    frames.sort_by(|left, right| left.timestamp_seconds.total_cmp(&right.timestamp_seconds));
    if bytes > limits.max_total_bytes {
        return Err("Drill-down entry exceeds the cache byte budget");
    }
    if bytes > limits.max_bytes_per_principal {
        return Err("Drill-down entry exceeds the principal byte quota");
    }
    if !is_sha256_id(&value.parent_content_hash)
        || !is_derivation_token(&value.policy)
        || !is_derivation_token(&value.version)
    {
        return Err("Invalid drill-down derivation metadata");
    }
    let mut hash = Sha256::new();
    for part in [
        "video-drilldown/v1",
        value.parent_content_hash.as_str(),
        value.policy.as_str(),
        value.version.as_str(),
        crate::a2a::js_number(duration).as_str(),
    ] {
        update_part(&mut hash, part.as_bytes());
    }
    for frame in &frames {
        update_part(
            &mut hash,
            crate::a2a::js_number(frame.timestamp_seconds).as_bytes(),
        );
        update_part(
            &mut hash,
            format!("{}x{}", frame.width, frame.height).as_bytes(),
        );
        update_part(&mut hash, &frame.data);
    }
    let (width, height) = (frames[0].width, frames[0].height);
    Ok(Prepared {
        principal_key: digest_key(&[principal]),
        session_key: digest_key(&[principal, session]),
        key: digest_key(&[principal, session, video_ref]),
        bytes,
        duration_seconds: duration,
        derivation: Derivation {
            content_hash: format!("sha256:{}", hex(&hash.finalize())),
            created_at: 0.0,
            parent_content_hash: value.parent_content_hash.clone(),
            reference_hash: format!("sha256:{}", hex(&Sha256::digest(video_ref.as_bytes()))),
            policy: value.policy.clone(),
            width,
            height,
            version: value.version.clone(),
        },
        frames,
    })
}

/// Legacy `VideoDrilldownCache`, entries in least-recently-used order.
pub(crate) struct DrilldownCache {
    limits: Limits,
    entries: Vec<(String, Stored)>,
    usage: HashMap<String, (usize, usize)>,
    total_bytes: usize,
}

impl DrilldownCache {
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            limits,
            entries: Vec::new(),
            usage: HashMap::new(),
            total_bytes: 0,
        }
    }

    pub(crate) fn limits(&self) -> Limits {
        self.limits
    }

    fn drop_at(&mut self, index: usize) {
        let (_, stored) = self.entries.remove(index);
        self.total_bytes -= stored.bytes;
        if let Some(usage) = self.usage.get_mut(&stored.principal_key) {
            usage.0 -= stored.bytes;
            usage.1 -= 1;
            if usage.1 == 0 {
                self.usage.remove(&stored.principal_key);
            }
        }
    }

    fn drop_key(&mut self, key: &str) {
        if let Some(index) = self.entries.iter().position(|(found, _)| found == key) {
            self.drop_at(index);
        }
    }

    fn sweep(&mut self, now: f64) {
        let mut index = 0;
        while index < self.entries.len() {
            if self.entries[index].1.expires_at <= now {
                self.drop_at(index);
            } else {
                index += 1;
            }
        }
    }

    fn principal_over_quota(&self, principal_key: &str) -> bool {
        self.usage
            .get(principal_key)
            .is_some_and(|(bytes, entries)| {
                *entries > self.limits.max_entries_per_principal
                    || *bytes > self.limits.max_bytes_per_principal
            })
    }

    /// Legacy `put` after its validation: the entry replaces any previous
    /// one, then the principal and global bounds evict the oldest entries.
    pub(crate) fn commit(&mut self, prepared: Prepared, now: f64) {
        self.sweep(now);
        let Prepared {
            principal_key,
            session_key,
            key,
            frames,
            bytes,
            duration_seconds,
            mut derivation,
        } = prepared;
        derivation.created_at = now;
        self.drop_key(&key);
        self.entries.push((
            key.clone(),
            Stored {
                bytes,
                derivation,
                duration_seconds,
                expires_at: now + self.limits.ttl_ms,
                frames,
                principal_key: principal_key.clone(),
                session_key,
            },
        ));
        self.total_bytes += bytes;
        let usage = self.usage.entry(principal_key.clone()).or_default();
        usage.0 += bytes;
        usage.1 += 1;
        while self.principal_over_quota(&principal_key) {
            let oldest = self
                .entries
                .iter()
                .position(|(found, stored)| stored.principal_key == principal_key && *found != key);
            match oldest {
                Some(index) => self.drop_at(index),
                None => break,
            }
        }
        while self.entries.len() > self.limits.max_entries
            || self.total_bytes > self.limits.max_total_bytes
        {
            if self
                .entries
                .first()
                .is_none_or(|(oldest, _)| *oldest == key)
            {
                break;
            }
            self.drop_at(0);
        }
    }

    /// Legacy `get`: a bounded read of one entry (`frame_count` 1 to 16).
    pub(crate) fn get(
        &mut self,
        principal: &str,
        session: &str,
        video_ref: &str,
        focus: FocusBounds,
        frame_count: Option<f64>,
        now: f64,
    ) -> Option<Drilldown> {
        if !valid_identity(principal, session, Some(video_ref)) {
            return None;
        }
        self.sweep(now);
        let key = digest_key(&[principal, session, video_ref]);
        let index = self.entries.iter().position(|(found, _)| *found == key)?;
        if self.entries[index].1.expires_at <= now {
            self.drop_at(index);
            return None;
        }
        let entry = self.entries.remove(index);
        self.entries.push(entry);
        let stored = &self.entries[self.entries.len() - 1].1;
        let focus_window = if focus.start_seconds.is_some() || focus.end_seconds.is_some() {
            resolve_focus_window(stored.duration_seconds, focus).ok()?
        } else {
            None
        };
        let frame_count = match frame_count {
            None => MAX_FRAMES,
            Some(count) if count.fract() == 0.0 && (1.0..=MAX_FRAMES as f64).contains(&count) => {
                count as usize
            }
            Some(_) => return None,
        };
        let engine = base64::engine::general_purpose::STANDARD;
        let frames: Vec<Frame> = stored
            .frames
            .iter()
            .filter(|frame| {
                focus_window.is_none_or(|window| {
                    frame.timestamp_seconds >= window.start_seconds
                        && frame.timestamp_seconds <= window.end_seconds
                })
            })
            .take(frame_count)
            .map(|frame| Frame {
                data_uri: format!("{JPEG_FRAME_DATA_URI_PREFIX}{}", engine.encode(&frame.data)),
                width: frame.width,
                height: frame.height,
                timestamp_seconds: frame.timestamp_seconds,
            })
            .collect();
        if frames.is_empty() {
            return None;
        }
        Some(Drilldown {
            derivation: stored.derivation.clone(),
            duration_seconds: stored.duration_seconds,
            focus_window,
            frames,
        })
    }

    /// Legacy `clearSession`.
    pub(crate) fn clear_session(&mut self, principal: &str, session: &str, now: f64) -> usize {
        if !valid_identity(principal, session, None) {
            return 0;
        }
        self.sweep(now);
        let principal_key = digest_key(&[principal]);
        let session_key = digest_key(&[principal, session]);
        let mut removed = 0;
        let mut index = 0;
        while index < self.entries.len() {
            let stored = &self.entries[index].1;
            if stored.principal_key == principal_key && stored.session_key == session_key {
                self.drop_at(index);
                removed += 1;
            } else {
                index += 1;
            }
        }
        removed
    }

    /// Legacy `getUsage`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn usage(&mut self, principal: &str, now: f64) -> Usage {
        self.sweep(now);
        let (bytes, entries) = if valid_principal(principal) {
            self.usage
                .get(&digest_key(&[principal]))
                .copied()
                .unwrap_or_default()
        } else {
            (0, 0)
        };
        Usage {
            bytes,
            entries,
            total_bytes: self.total_bytes,
            total_entries: self.entries.len(),
        }
    }
}

// ---------------------------------------------------------------------------
// The handle lifecycle (legacy videoBridgeDrilldownLifecycle.ts).

/// Legacy `VideoDrilldownVariant`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Variant {
    Preview,
    Standard,
    Detail,
}

impl Variant {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "preview" => Some(Self::Preview),
            "standard" => Some(Self::Standard),
            "detail" => Some(Self::Detail),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Preview => "preview",
            Self::Standard => "standard",
            Self::Detail => "detail",
        }
    }

    /// Legacy `VIDEO_DRILLDOWN_VARIANT_PRESETS`: `(max dimension, default
    /// page frames)`.
    pub(crate) fn preset(self) -> (u32, usize) {
        match self {
            Self::Preview => (320, 3),
            Self::Standard => (640, 6),
            Self::Detail => (1280, 8),
        }
    }
}

/// Legacy `pageFrameSlice`: the page's frames and whether more follow.
pub(crate) fn page_slice<T: Clone>(
    frames: &[T],
    page: usize,
    frame_count: Option<usize>,
    variant: Variant,
) -> (Vec<T>, bool) {
    let size = frame_count
        .unwrap_or(variant.preset().1)
        .min(MAX_PAGE_FRAMES)
        .max(1);
    let start = page.saturating_mul(size);
    let slice: Vec<T> = frames.iter().skip(start).take(size).cloned().collect();
    let has_more = start.saturating_add(slice.len()) < frames.len();
    (slice, has_more)
}

/// Legacy `frameDataUriBytes`.
pub(crate) fn data_uri_bytes(data_uri: &str) -> usize {
    data_uri
        .split_once(',')
        .map_or(0, |(_, encoded)| encoded.len() * 3 / 4)
}

/// Legacy `trimToByteBudget`: whole frames within the budget (the first one
/// always), and whether any was cut.
pub(crate) fn trim_to_budget(frames: Vec<Frame>, max_bytes: usize) -> (Vec<Frame>, bool) {
    let count = frames.len();
    let mut kept: Vec<Frame> = Vec::new();
    let mut total = 0;
    for frame in frames {
        let bytes = data_uri_bytes(&frame.data_uri);
        if !kept.is_empty() && total + bytes > max_bytes {
            break;
        }
        total += bytes;
        kept.push(frame);
    }
    let trimmed = kept.len() < count;
    (kept, trimmed)
}

/// Legacy `shrinkFrameForVariant`.
fn shrink(frame: Frame, max_dimension: u32) -> Frame {
    if frame.width <= max_dimension && frame.height <= max_dimension {
        return frame;
    }
    let engine = base64::engine::general_purpose::STANDARD;
    let source = frame
        .data_uri
        .split_once(',')
        .and_then(|(_, encoded)| engine.decode(encoded).ok());
    match source.and_then(|data| crate::video_bridge_media::shrink_jpeg(&data, max_dimension)) {
        Some(shrunk) => Frame {
            data_uri: format!(
                "{JPEG_FRAME_DATA_URI_PREFIX}{}",
                engine.encode(&shrunk.data)
            ),
            width: shrunk.width,
            height: shrunk.height,
            timestamp_seconds: frame.timestamp_seconds,
        },
        None => frame,
    }
}

/// Legacy `VideoDrilldownResolveQuery`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PageQuery {
    pub(crate) focus: FocusBounds,
    pub(crate) frame_count: Option<usize>,
    pub(crate) page: usize,
    pub(crate) variant: Option<Variant>,
}

/// Legacy `VideoDrilldownPage`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Page {
    drilldown: Drilldown,
    has_more: bool,
    page: usize,
    variant: Variant,
}

impl Page {
    pub(crate) fn to_json(&self) -> Value {
        let mut value = self.drilldown.to_json();
        value["hasMore"] = json!(self.has_more);
        value["page"] = json!(self.page);
        value["variant"] = json!(self.variant.name());
        value
    }
}

#[derive(Clone, Debug)]
struct HandleEntry {
    expires_at: f64,
    principal: String,
    principal_key: String,
    session: String,
    video_ref: String,
}

/// Legacy `VideoDrilldownLifecycle`, handles in registration order.
pub(crate) struct Lifecycle {
    cache: DrilldownCache,
    handles: Vec<(String, HandleEntry)>,
}

fn principal_digest(principal: &str) -> String {
    hex(&Sha256::digest(principal.as_bytes()))
}

fn is_handle(handle: &str) -> bool {
    handle.len() == 64
        && handle
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl Lifecycle {
    pub(crate) fn new(cache: DrilldownCache) -> Self {
        Self {
            cache,
            handles: Vec::new(),
        }
    }

    fn sweep(&mut self, now: f64) {
        self.handles.retain(|(_, entry)| entry.expires_at > now);
    }

    fn count(&self, principal_key: &str) -> usize {
        self.handles
            .iter()
            .filter(|(_, entry)| entry.principal_key == principal_key)
            .count()
    }

    /// Drops a handle evicted by a bound, with its cached session.
    fn release_at(&mut self, index: usize, now: f64) {
        let (_, entry) = self.handles.remove(index);
        self.cache
            .clear_session(&entry.principal, &entry.session, now);
    }

    /// Legacy `produce`: stores the frames under fresh random ids and mints
    /// the principal's handle. No in-process producer calls it yet.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn produce(
        &mut self,
        principal: &str,
        value: &PutValue,
        now: f64,
        normalize: Normalizer,
    ) -> Result<(String, f64), &'static str> {
        self.sweep(now);
        let session = crate::request_uuid_v4().map_err(|_| "Drill-down handle unavailable")?;
        let video_ref = crate::request_uuid_v4().map_err(|_| "Drill-down handle unavailable")?;
        let prepared = prepare(
            principal,
            &session,
            &video_ref,
            value,
            self.cache.limits(),
            normalize,
        )?;
        self.cache.commit(prepared, now);
        let principal_key = principal_digest(principal);
        let handle = hex(&Sha256::digest(
            format!("{principal_key}:{session}:{video_ref}").as_bytes(),
        ));
        let expires_at = now + HANDLE_TTL_MS;
        self.handles.retain(|(found, _)| *found != handle);
        self.handles.push((
            handle.clone(),
            HandleEntry {
                expires_at,
                principal: principal.to_owned(),
                principal_key: principal_key.clone(),
                session,
                video_ref,
            },
        ));
        while self.count(&principal_key) > MAX_HANDLES_PER_PRINCIPAL {
            match self
                .handles
                .iter()
                .position(|(_, entry)| entry.principal_key == principal_key)
            {
                Some(index) => self.release_at(index, now),
                None => break,
            }
        }
        while self.handles.len() > MAX_HANDLES {
            self.release_at(0, now);
        }
        Ok((handle, expires_at))
    }

    fn entry(&mut self, principal: &str, handle: &str, now: f64) -> Option<usize> {
        if !is_handle(handle) {
            return None;
        }
        self.sweep(now);
        let principal_key = principal_digest(principal);
        self.handles
            .iter()
            .position(|(found, entry)| found == handle && entry.principal_key == principal_key)
    }

    /// Legacy `resolve`: one page of the handle's frames, `None` when the
    /// handle or its entry is gone.
    pub(crate) fn resolve(
        &mut self,
        principal: &str,
        handle: &str,
        query: PageQuery,
        now: f64,
    ) -> Option<Page> {
        let index = self.entry(principal, handle, now)?;
        let entry = self.handles[index].1.clone();
        let Some(stored) = self.cache.get(
            principal,
            &entry.session,
            &entry.video_ref,
            query.focus,
            Some(MAX_FRAMES as f64),
            now,
        ) else {
            self.handles.remove(index);
            return None;
        };
        let variant = query.variant.unwrap_or(Variant::Detail);
        let (slice, has_more) = page_slice(&stored.frames, query.page, query.frame_count, variant);
        let max_dimension = variant.preset().0;
        let shrunk: Vec<Frame> = slice
            .into_iter()
            .map(|frame| shrink(frame, max_dimension))
            .collect();
        let (frames, trimmed) = trim_to_budget(shrunk, MAX_ENTRY_BYTES);
        Some(Page {
            drilldown: Drilldown { frames, ..stored },
            has_more: has_more || trimmed,
            page: query.page,
            variant,
        })
    }

    /// Legacy `deleteHandle`: the handle's cached session is removed.
    pub(crate) fn delete(&mut self, principal: &str, handle: &str, now: f64) -> usize {
        let Some(index) = self.entry(principal, handle, now) else {
            return 0;
        };
        let (_, entry) = self.handles.remove(index);
        self.cache.clear_session(principal, &entry.session, now)
    }
}

// ---------------------------------------------------------------------------
// The routes' query and body contracts.

/// JavaScript `Number(text)` for the query numbers (`NaN` when invalid).
pub(crate) fn js_number_text(text: &str) -> f64 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    let radix = |prefix: &str, radix: u32| {
        trimmed
            .get(..2)
            .filter(|head| head.eq_ignore_ascii_case(prefix))
            .map(|_| {
                u64::from_str_radix(&trimmed[2..], radix)
                    .map(|value| value as f64)
                    .unwrap_or(f64::NAN)
            })
    };
    if let Some(value) = radix("0x", 16)
        .or_else(|| radix("0o", 8))
        .or_else(|| radix("0b", 2))
    {
        return value;
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if trimmed
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        trimmed.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

/// Legacy `isCanonicalNonNegativeNumber` (the internal route).
pub(crate) fn canonical_non_negative(value: &str) -> Option<f64> {
    if value.is_empty() || value.encode_utf16().count() > 64 || value != value.trim() {
        return None;
    }
    let parsed = js_number_text(value);
    (parsed.is_finite() && parsed >= 0.0).then_some(parsed)
}

/// The query pairs of a raw query, `None` when a name repeats or is not
/// allowed (the legacy strict schemas).
pub(crate) fn strict_query(raw: Option<&str>, allowed: &[&str]) -> Option<HashMap<String, String>> {
    let mut values = HashMap::new();
    for (name, value) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        if !allowed.contains(&name.as_ref()) {
            return None;
        }
        if values
            .insert(name.into_owned(), value.into_owned())
            .is_some()
        {
            return None;
        }
    }
    Some(values)
}

/// Legacy `DrilldownPostBodySchema` (strict): the session, video reference
/// and entry of an internal `POST`.
pub(crate) fn parse_post_body(body: &Value) -> Option<(String, String, PutValue)> {
    let record = body.as_object()?;
    let allowed = [
        "derivation",
        "durationSeconds",
        "frames",
        "sessionId",
        "videoRef",
    ];
    if record.keys().any(|key| !allowed.contains(&key.as_str())) {
        return None;
    }
    let derivation = record.get("derivation")?.as_object()?;
    if derivation
        .keys()
        .any(|key| !["parentContentHash", "policy", "version"].contains(&key.as_str()))
    {
        return None;
    }
    let parent = derivation.get("parentContentHash")?.as_str()?;
    let policy = derivation.get("policy")?.as_str()?;
    let version = derivation.get("version")?.as_str()?;
    if !is_sha256_id(parent) || !is_derivation_token(policy) || !is_derivation_token(version) {
        return None;
    }
    let duration = record.get("durationSeconds")?.as_f64()?;
    if duration <= 0.0 || duration > MAX_DURATION_SECONDS {
        return None;
    }
    let frames = record.get("frames")?.as_array()?;
    if frames.is_empty() || frames.len() > MAX_FRAMES {
        return None;
    }
    let mut parsed = Vec::with_capacity(frames.len());
    for frame in frames {
        let frame = frame.as_object()?;
        if frame
            .keys()
            .any(|key| !["dataUri", "timestampSeconds"].contains(&key.as_str()))
        {
            return None;
        }
        let data_uri = frame.get("dataUri")?.as_str()?;
        let timestamp = frame.get("timestampSeconds")?.as_f64()?;
        let length = data_uri.encode_utf16().count();
        if !(1..=MAX_FRAME_DATA_URI_CHARS).contains(&length)
            || timestamp < 0.0
            || timestamp > duration
        {
            return None;
        }
        parsed.push(FrameInput {
            data_uri: data_uri.to_owned(),
            timestamp_seconds: timestamp,
        });
    }
    let session = record.get("sessionId")?.as_str()?;
    let video_ref = record.get("videoRef")?.as_str()?;
    if !valid_opaque_id(session, 128) || !valid_opaque_id(video_ref, 4096) {
        return None;
    }
    Some((
        session.to_owned(),
        video_ref.to_owned(),
        PutValue {
            parent_content_hash: parent.to_owned(),
            policy: policy.to_owned(),
            version: version.to_owned(),
            duration_seconds: duration,
            frames: parsed,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORACLE: &str = include_str!("video_bridge_oracle.json");

    fn norm(value: &Value) -> Value {
        match value {
            Value::Number(number) => json!(number.as_f64().unwrap()),
            Value::Array(items) => Value::Array(items.iter().map(norm).collect()),
            Value::Object(object) => Value::Object(
                object
                    .iter()
                    .map(|(key, value)| (key.clone(), norm(value)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// The oracle's recording normalizer: the bytes as they are, 640 wide,
    /// 480 high when the third byte is `w`, else 360.
    fn fake_normalize(data: &[u8]) -> Result<NormalizedJpeg, &'static str> {
        if data.len() < 4 || data[0] != 0xff || data[1] != 0xd8 {
            return Err("Invalid drill-down JPEG frame signature");
        }
        Ok(NormalizedJpeg {
            data: data.to_vec(),
            width: 640,
            height: if data[2] == 0x77 { 480 } else { 360 },
        })
    }

    fn put_value(value: &Value) -> PutValue {
        PutValue {
            parent_content_hash: value["derivation"]["parentContentHash"]
                .as_str()
                .unwrap()
                .to_owned(),
            policy: value["derivation"]["policy"].as_str().unwrap().to_owned(),
            version: value["derivation"]["version"].as_str().unwrap().to_owned(),
            duration_seconds: value["durationSeconds"].as_f64().unwrap(),
            frames: value["frames"]
                .as_array()
                .unwrap()
                .iter()
                .map(|frame| FrameInput {
                    data_uri: frame["dataUri"].as_str().unwrap().to_owned(),
                    timestamp_seconds: frame["timestampSeconds"].as_f64().unwrap(),
                })
                .collect(),
        }
    }

    #[test]
    fn the_cache_replays_the_legacy_operations() {
        let oracle: Value = serde_json::from_str(ORACLE).unwrap();
        let drilldown = &oracle["drilldown"];
        for case in drilldown["drilldownTokens"].as_array().unwrap() {
            let value = case["value"].as_str().unwrap();
            assert_eq!(json!(is_derivation_token(value)), case["valid"], "{value}");
        }
        for case in drilldown["shaIds"].as_array().unwrap() {
            let value = case["value"].as_str().unwrap();
            assert_eq!(json!(is_sha256_id(value)), case["valid"], "{value}");
        }
        for case in drilldown["base64Values"].as_array().unwrap() {
            let value = case["value"].as_str().unwrap();
            assert_eq!(
                json!(is_canonical_base64_alphabet(value)),
                case["valid"],
                "{value}"
            );
        }
        for case in drilldown["digests"].as_array().unwrap() {
            let parts: Vec<&str> = case["parts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|part| part.as_str().unwrap())
                .collect();
            assert_eq!(digest_key(&parts), case["digest"]);
        }
        let mut cache = DrilldownCache::new(Limits {
            max_entries: 3,
            max_entries_per_principal: 2,
            max_bytes_per_principal: 64,
            max_total_bytes: 100,
            ttl_ms: 60_000.0,
        });
        let mut clock = 1_000_000.0;
        for step in drilldown["log"].as_array().unwrap() {
            let operation = step["operation"].as_array().unwrap();
            let text = |index: usize| operation[index].as_str().unwrap();
            let result = match text(0) {
                "put" => {
                    let prepared = prepare(
                        text(1),
                        text(2),
                        text(3),
                        &put_value(&operation[4]),
                        cache.limits(),
                        fake_normalize,
                    );
                    match prepared {
                        Ok(prepared) => {
                            cache.commit(prepared, clock);
                            json!({"ok": "stored"})
                        }
                        Err(error) => json!({"error": error}),
                    }
                }
                "get" => {
                    let options = &operation[4];
                    let found = cache.get(
                        text(1),
                        text(2),
                        text(3),
                        FocusBounds {
                            start_seconds: options["startSeconds"].as_f64(),
                            end_seconds: options["endSeconds"].as_f64(),
                        },
                        options["frameCount"].as_f64(),
                        clock,
                    );
                    json!({"ok": found.map(|found| found.to_json())})
                }
                "usage" => {
                    let usage = cache.usage(text(1), clock);
                    json!({"ok": {
                        "bytes": usage.bytes,
                        "entries": usage.entries,
                        "totalBytes": usage.total_bytes,
                        "totalEntries": usage.total_entries,
                    }})
                }
                "clear" => json!({"ok": cache.clear_session(text(1), text(2), clock)}),
                _ => {
                    clock += operation[1].as_f64().unwrap();
                    json!({"ok": clock})
                }
            };
            assert_eq!(norm(&result), norm(&step["result"]), "{step}");
        }
    }

    fn frame(timestamp: usize) -> Frame {
        Frame {
            data_uri: format!("data:image/jpeg;base64,{}", "A".repeat(4 * (timestamp + 1))),
            width: 10,
            height: 10,
            timestamp_seconds: timestamp as f64,
        }
    }

    #[test]
    fn pages_and_budgets_match_the_legacy_lifecycle() {
        let oracle: Value = serde_json::from_str(ORACLE).unwrap();
        let lifecycle = &oracle["lifecycle"];
        let frames: Vec<Frame> = (0..11).map(frame).collect();
        for case in lifecycle["pages"].as_array().unwrap() {
            let variant = Variant::parse(case["variant"].as_str().unwrap()).unwrap();
            let (slice, has_more) = page_slice(
                &frames,
                case["page"].as_u64().unwrap() as usize,
                case["frameCount"].as_u64().map(|count| count as usize),
                variant,
            );
            let timestamps: Vec<f64> = slice.iter().map(|frame| frame.timestamp_seconds).collect();
            assert_eq!(
                norm(&json!(timestamps)),
                norm(&case["timestamps"]),
                "{case}"
            );
            assert_eq!(json!(has_more), case["hasMore"], "{case}");
        }
        for case in lifecycle["budgets"].as_array().unwrap() {
            let input: Vec<Frame> = case["timestamps"]
                .as_array()
                .unwrap()
                .iter()
                .map(|timestamp| frame(timestamp.as_u64().unwrap() as usize))
                .collect();
            let (kept, trimmed) =
                trim_to_budget(input, case["maxBytes"].as_u64().unwrap() as usize);
            let timestamps: Vec<f64> = kept.iter().map(|frame| frame.timestamp_seconds).collect();
            assert_eq!(norm(&json!(timestamps)), norm(&case["kept"]), "{case}");
            assert_eq!(json!(trimmed), case["trimmed"], "{case}");
        }
        for case in lifecycle["frameBytes"].as_array().unwrap() {
            assert_eq!(
                data_uri_bytes(case["dataUri"].as_str().unwrap()) as u64,
                case["bytes"].as_u64().unwrap()
            );
        }
        for (name, preset) in lifecycle["presets"].as_object().unwrap() {
            let (dimension, frames) = Variant::parse(name).unwrap().preset();
            assert_eq!(
                u64::from(dimension),
                preset["maxDimension"].as_u64().unwrap()
            );
            assert_eq!(frames as u64, preset["defaultPageFrames"].as_u64().unwrap());
        }
    }

    #[test]
    fn handles_are_scoped_to_their_principal() {
        let jpeg = |payload: &str| {
            let mut bytes = vec![0xff, 0xd8];
            bytes.extend_from_slice(payload.as_bytes());
            bytes.extend_from_slice(&[0xff, 0xd9]);
            format!(
                "data:image/jpeg;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )
        };
        let value = PutValue {
            parent_content_hash: format!("sha256:{}", "ab".repeat(32)),
            policy: "uniform".to_owned(),
            version: "v1".to_owned(),
            duration_seconds: 10.0,
            frames: (0..5)
                .map(|index| FrameInput {
                    data_uri: jpeg(&format!("frame{index}")),
                    timestamp_seconds: f64::from(index),
                })
                .collect(),
        };
        let mut lifecycle = Lifecycle::new(DrilldownCache::new(ROUTE_LIMITS));
        let (handle, expires_at) = lifecycle
            .produce("key-1", &value, 1_000.0, fake_normalize)
            .unwrap();
        assert!(is_handle(&handle));
        assert_eq!(expires_at, 1_000.0 + HANDLE_TTL_MS);
        let query = PageQuery {
            frame_count: Some(2),
            page: 1,
            variant: Some(Variant::Preview),
            ..PageQuery::default()
        };
        assert_eq!(lifecycle.resolve("key-2", &handle, query, 2_000.0), None);
        let page = lifecycle.resolve("key-1", &handle, query, 2_000.0).unwrap();
        let json = page.to_json();
        assert_eq!(json["page"], 1);
        assert_eq!(json["variant"], "preview");
        assert_eq!(json["hasMore"], true);
        let timestamps: Vec<f64> = json["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|frame| frame["timestampSeconds"].as_f64().unwrap())
            .collect();
        assert_eq!(timestamps, vec![2.0, 3.0]);
        assert_eq!(
            lifecycle.resolve("key-1", "not-a-handle", query, 2_000.0),
            None
        );
        assert_eq!(lifecycle.delete("key-2", &handle, 3_000.0), 0);
        assert_eq!(lifecycle.delete("key-1", &handle, 3_000.0), 1);
        assert_eq!(lifecycle.resolve("key-1", &handle, query, 3_000.0), None);
        // An expired handle resolves to nothing.
        let (late, _) = lifecycle
            .produce("key-1", &value, 10_000.0, fake_normalize)
            .unwrap();
        assert_eq!(
            lifecycle.resolve("key-1", &late, query, 10_000.0 + HANDLE_TTL_MS),
            None
        );
    }

    #[test]
    fn route_contracts_follow_the_legacy_schemas() {
        assert_eq!(canonical_non_negative("1.5"), Some(1.5));
        assert_eq!(canonical_non_negative("0x10"), Some(16.0));
        assert_eq!(canonical_non_negative(" 1"), None);
        assert_eq!(canonical_non_negative("-1"), None);
        assert_eq!(canonical_non_negative("Infinity"), None);
        assert_eq!(canonical_non_negative(""), None);
        assert!(strict_query(Some("sessionId=a&videoRef=b"), &["sessionId", "videoRef"]).is_some());
        assert!(strict_query(Some("sessionId=a&sessionId=b"), &["sessionId"]).is_none());
        assert!(strict_query(Some("other=1"), &["sessionId"]).is_none());
        let body = json!({
            "derivation": {"parentContentHash": format!("sha256:{}", "ab".repeat(32)), "policy": "uniform", "version": "v1"},
            "durationSeconds": 5,
            "frames": [{"dataUri": "data:image/jpeg;base64,AAAA", "timestampSeconds": 1}],
            "sessionId": "s",
            "videoRef": "v",
        });
        let (session, video_ref, value) = parse_post_body(&body).unwrap();
        assert_eq!((session.as_str(), video_ref.as_str()), ("s", "v"));
        assert_eq!(value.frames.len(), 1);
        let mut extra = body.clone();
        extra["unknown"] = json!(true);
        assert!(parse_post_body(&extra).is_none());
        let mut late = body.clone();
        late["frames"][0]["timestampSeconds"] = json!(6);
        assert!(parse_post_body(&late).is_none());
        let mut padded = body;
        padded["sessionId"] = json!(" s");
        assert!(parse_post_body(&padded).is_none());
        assert_eq!(MAX_FRAME_DATA_URI_CHARS, 23 + 1_398_102 * 4);
    }
}
