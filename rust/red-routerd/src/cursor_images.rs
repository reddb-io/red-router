//! Cursor vision input, ported from the legacy `utils/cursorImages.ts`
//! (`resolveCursorImages`, `extractImageUrls`, `prepareCursorImageForWire`)
//! and the `SelectedImage` encoding of `utils/cursorAgentProtobuf/imageEncoding.ts`.
//!
//! The `image_url` parts of the user turns (base64 `data:` URLs or remote
//! `http(s)` URLs) become JPEG-prepped images attached to the run request's
//! `selected_context` with their bytes inline (`blobIdWithData`), and also
//! answered on the KV channel. Remote URLs go through the outbound guard of
//! the daemon's other client-supplied destinations: `http`/`https` without
//! credentials, every resolved address public (the connection is pinned to
//! the checked addresses), each redirect re-checked, 16 MiB and 15 s per
//! fetch. The legacy `sharp` pipeline is replaced by the pure Rust `image`
//! crate with the PNG, JPEG, GIF and WebP codecs: the same limits (8192 px
//! edge, 25 MP, 2000 px vision edge, a 100 KiB soft target over the JPEG
//! quality ladder 85, 70, 55, 40, then 0.85 shrinks down to a 256 px edge,
//! 1 MiB on the wire), not byte-identical output. Pinned where the legacy is
//! pure by `cursor_tools_oracle.json` (data URL decoding, format and size
//! sniffing, part extraction, the `SelectedImage` body and the run request).
//!
//! Narrower than the legacy: only the four codecs above decode (sharp also
//! read TIFF, AVIF, SVG...), remote images are fetched directly rather than
//! through the account's proxy, and an image part other than `image_url` is
//! refused instead of being dropped.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine;

use crate::cursor_proto::{bytes_field, message, string_field, uint_field};
use crate::kiro_eventstream::JsJson;

/// Final per-image byte cap after prep (legacy `MAX_CURSOR_IMAGE_BYTES`).
const MAX_IMAGE_BYTES: usize = 1024 * 1024;
/// Inbound decode/fetch ceiling (legacy `MAX_CURSOR_IMAGE_DECODE_BYTES`).
const MAX_DECODE_BYTES: usize = 16 * 1024 * 1024;
/// Soft target for Cursor vision hydration (legacy `CURSOR_VISION_SOFT_MAX_BYTES`).
const SOFT_MAX_BYTES: usize = 100 * 1024;
/// Longest edge after prep (legacy `CURSOR_VISION_MAX_EDGE`).
const VISION_MAX_EDGE: u32 = 2000;
/// Decode bomb limits (legacy `MAX_CURSOR_IMAGE_DECODE_EDGE`, `MAX_CURSOR_IMAGE_PIXELS`).
const MAX_DECODE_EDGE: u32 = 8192;
const MAX_PIXELS: u64 = 25_000_000;
/// Legacy `CURSOR_VISION_JPEG_QUALITIES_DEFAULT` (the Cursor path never asks
/// for the high-detail ladder).
const QUALITIES: [u8; 4] = [85, 70, 55, 40];
const SOFT_MIN_EDGE: u32 = 256;
const SOFT_SHRINK: f64 = 0.85;
const PASSTHROUGH_MIME: [&str; 5] = [
    "image/jpeg",
    "image/jpg",
    "image/png",
    "image/gif",
    "image/webp",
];
/// Upper bound on images attached to one turn (legacy `MAX_CURSOR_IMAGES`).
const MAX_IMAGES: usize = 12;
/// Legacy `IMAGE_FETCH_TIMEOUT_MS` default.
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
/// Legacy `MAX_IMAGE_REDIRECTS`.
const MAX_REDIRECTS: usize = 3;

const TOO_LARGE: &str = "Image input is too large to process safely.";
const INVALID_BASE64: &str = "Image data URL contains invalid base64 data.";
const BLOCKED: &str = "Image URL points to a blocked address.";
const DIMENSIONS: &str = "Image input dimensions are too large.";
const UNDECODABLE: &str = "Image input is undecodable or unsupported.";

static ALLOW_LOOPBACK: AtomicBool = AtomicBool::new(false);

/// Lets an integration test serve remote images from a loopback listener.
/// Every other private, link-local, metadata or reserved address stays
/// refused; the daemon itself never calls this.
#[doc(hidden)]
pub fn allow_loopback_image_urls() {
    ALLOW_LOOPBACK.store(true, Ordering::Relaxed);
}

/// One image ready for the run request.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Image {
    pub(crate) data: Vec<u8>,
    pub(crate) mime: String,
    pub(crate) dims: Option<(u32, u32)>,
    pub(crate) uuid: String,
}

impl Image {
    /// The `SelectedImage` body and the KV blob (id, bytes) it names.
    pub(crate) fn selected(&self) -> (Vec<u8>, Vec<u8>) {
        use sha2::Digest;
        let blob = sha2::Sha256::digest(&self.data).to_vec();
        (
            selected_body(&self.uuid, &self.mime, self.dims, &self.data, &blob),
            blob,
        )
    }
}

/// Legacy `cursorImageAttachmentPath`.
fn attachment_path(uuid: &str, mime: &str) -> String {
    let ext = match mime.to_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    };
    format!("attachment-{uuid}.{ext}")
}

/// Legacy `encodeSelectedImageBody`: uuid, attachment path, dimension, MIME
/// type and the bytes inline with their sha256 blob id.
fn selected_body(
    uuid: &str,
    mime: &str,
    dims: Option<(u32, u32)>,
    data: &[u8],
    blob: &[u8],
) -> Vec<u8> {
    let mut parts = vec![
        string_field(2, uuid),
        string_field(3, &attachment_path(uuid, mime)),
    ];
    if let Some((width, height)) = dims.filter(|(width, height)| *width > 0 && *height > 0) {
        parts.push(message(
            4,
            &[
                uint_field(1, u64::from(width)),
                uint_field(2, u64::from(height)),
            ],
        ));
    }
    if !mime.is_empty() {
        parts.push(string_field(7, mime));
    }
    parts.push(message(9, &[bytes_field(1, blob), bytes_field(2, data)]));
    parts.concat()
}

// ─── Request parts ──────────────────────────────────────────────────────────

/// Legacy `extractImageUrls` over the user turns (`resolveRequestImages`):
/// the `image_url` URLs in order. Another image part type is refused.
fn image_urls(body: &JsJson) -> Result<Vec<String>, &'static str> {
    let Some(JsJson::Array(messages)) = body.get("messages") else {
        return Ok(Vec::new());
    };
    let mut urls = Vec::new();
    for message in messages {
        if message.get("role").and_then(JsJson::as_str) != Some("user") {
            continue;
        }
        let Some(JsJson::Array(parts)) = message.get("content") else {
            continue;
        };
        for part in parts {
            if !matches!(part, JsJson::Object(_)) {
                continue;
            }
            let kind = part.get("type").and_then(JsJson::as_str);
            if kind == Some("image_url") {
                match part.get("image_url") {
                    Some(JsJson::String(url)) => urls.push(url.clone()),
                    Some(image) => {
                        if let Some(url) = image.get("url").and_then(JsJson::as_str) {
                            urls.push(url.to_owned());
                        }
                    }
                    None => {}
                }
            } else if kind.is_some_and(|kind| kind.contains("image")) {
                return Err("Cursor image input supports image_url parts only");
            }
        }
    }
    Ok(urls)
}

/// Legacy `resolveRequestImages` + `resolveCursorImages`: the images of a
/// chat request's user turns, decoded or fetched and prepared, or the clean
/// 400 message of the first image that cannot be used.
pub(crate) async fn resolve(payload: &[u8]) -> Result<Vec<Image>, String> {
    let Ok(body) = serde_json::from_slice::<JsJson>(payload) else {
        return Ok(Vec::new());
    };
    let urls = image_urls(&body).map_err(str::to_owned)?;
    if urls.len() > MAX_IMAGES {
        return Err(format!(
            "Too many images in one request (max {MAX_IMAGES})."
        ));
    }
    let mut out = Vec::with_capacity(urls.len());
    for url in urls {
        if url.is_empty() {
            return Err("Image URL is missing.".to_owned());
        }
        let (data, mime) = if url.to_lowercase().starts_with("data:") {
            decode_data_url(&url).map_err(str::to_owned)?
        } else {
            fetch(&url).await?
        };
        if data.is_empty() {
            return Err("Image input is empty.".to_owned());
        }
        if data.len() > MAX_DECODE_BYTES {
            return Err(TOO_LARGE.to_owned());
        }
        let prepared = tokio::task::spawn_blocking(move || prepare(data, &mime))
            .await
            .map_err(|_| "Image input could not be prepared for Cursor vision.".to_owned())?
            .map_err(str::to_owned)?;
        if prepared.data.len() > MAX_IMAGE_BYTES {
            return Err("Image input is too large (max 1 MiB). Resize and retry.".to_owned());
        }
        let uuid = crate::cursor::uuid_v4().ok_or("Cursor request identity unavailable")?;
        out.push(Image {
            data: prepared.data,
            mime: prepared.mime.to_owned(),
            dims: prepared.dims,
            uuid,
        });
    }
    Ok(out)
}

// ─── Data URLs ──────────────────────────────────────────────────────────────

/// JavaScript `\s`.
fn js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

/// Legacy `decodeDataUrl`: a base64 `image/*` data URL.
fn decode_data_url(url: &str) -> Result<(Vec<u8>, String), &'static str> {
    let comma = url.find(',').ok_or("Image data URL is malformed.")?;
    let header = url.get(5..comma).unwrap_or_default();
    let payload = &url[comma + 1..];
    let is_base64 = header.to_lowercase().contains(";base64");
    let mime = header
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let mime = if mime.is_empty() {
        "application/octet-stream".to_owned()
    } else {
        mime
    };
    if !mime.starts_with("image/") {
        return Err("Image data URL must have an image/* media type.");
    }
    if !is_base64 {
        return Err("Image data URL must be base64-encoded.");
    }
    if payload.encode_utf16().count() > MAX_DECODE_BYTES * 2 {
        return Err(TOO_LARGE);
    }
    let normalized: String = payload.chars().filter(|ch| !js_whitespace(*ch)).collect();
    if normalized.is_empty() {
        return Err(INVALID_BASE64);
    }
    let body = normalized.trim_end_matches('=');
    let padding = normalized.len() - body.len();
    if !normalized.len().is_multiple_of(4)
        || padding > 2
        || body.is_empty()
        || !body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
    {
        return Err(INVALID_BASE64);
    }
    if normalized.len() * 3 / 4 > MAX_DECODE_BYTES {
        return Err(TOO_LARGE);
    }
    // Strict decoding: non-zero trailing bits fail like the legacy
    // round-trip check.
    let data = base64::engine::general_purpose::STANDARD
        .decode(normalized.as_bytes())
        .map_err(|_| INVALID_BASE64)?;
    if data.is_empty() {
        return Err(INVALID_BASE64);
    }
    if data.len() > MAX_DECODE_BYTES {
        return Err(TOO_LARGE);
    }
    Ok((data, mime))
}

// ─── Remote URLs ────────────────────────────────────────────────────────────

fn allowed(ip: IpAddr) -> bool {
    crate::allowed_address(ip, false)
        || (ip.is_loopback() && ALLOW_LOOPBACK.load(Ordering::Relaxed))
}

/// Legacy `validatePublicImageUrl` (`parseAndValidatePublicUrl`): an `http`
/// or `https` URL without credentials, not a metadata host, and a literal
/// address that is public.
fn validate(url: &str) -> Result<reqwest::Url, &'static str> {
    const INVALID: &str = "Image URL is invalid or uses an unsupported scheme.";
    let parsed = reqwest::Url::parse(url).map_err(|_| INVALID)?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(INVALID);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(BLOCKED);
    }
    match parsed.host() {
        Some(url::Host::Ipv4(ip)) if !allowed(IpAddr::V4(ip)) => return Err(BLOCKED),
        Some(url::Host::Ipv6(ip)) if !allowed(IpAddr::V6(ip)) => return Err(BLOCKED),
        Some(url::Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            if matches!(
                domain.as_str(),
                "localhost" | "metadata.google.internal" | "metadata.goog"
            ) || domain.ends_with(".localhost")
            {
                return Err(BLOCKED);
            }
        }
        _ => {}
    }
    Ok(parsed)
}

/// The checked addresses of a validated URL (legacy
/// `assertHostnameResolvesPublic`, here also the addresses the connection is
/// pinned to, so a second resolution cannot rebind it).
async fn addresses(url: &reqwest::Url) -> Result<(Option<String>, Vec<SocketAddr>), &'static str> {
    let port = url.port_or_known_default().ok_or(BLOCKED)?;
    let (domain, addresses) = match url.host() {
        Some(url::Host::Ipv4(ip)) => (None, vec![SocketAddr::new(IpAddr::V4(ip), port)]),
        Some(url::Host::Ipv6(ip)) => (None, vec![SocketAddr::new(IpAddr::V6(ip), port)]),
        Some(url::Host::Domain(domain)) => {
            let resolved: Vec<SocketAddr> =
                tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((domain, port)))
                    .await
                    .map_err(|_| "Image URL host could not be resolved.")?
                    .map_err(|_| "Image URL host could not be resolved.")?
                    .collect();
            (Some(domain.to_owned()), resolved)
        }
        None => return Err(BLOCKED),
    };
    if addresses.is_empty() {
        return Err("Image URL host could not be resolved.");
    }
    if addresses.iter().any(|address| !allowed(address.ip())) {
        return Err(BLOCKED);
    }
    Ok((domain, addresses))
}

/// Legacy `fetchImageBytes`: manual redirects, each hop re-checked; an
/// `image/*` answer read up to the decode ceiling.
pub(crate) async fn fetch(url: &str) -> Result<(Vec<u8>, String), String> {
    fetch_limited(url, true, MAX_DECODE_BYTES).await
}

/// [`fetch`] under another size ceiling, of any content type when
/// `image_only` is off (the audio bridge's remote clips).
pub(crate) async fn fetch_limited(
    url: &str,
    image_only: bool,
    max_bytes: usize,
) -> Result<(Vec<u8>, String), String> {
    let mut current = url.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        let parsed = validate(&current).map_err(str::to_owned)?;
        let (domain, pinned) = addresses(&parsed).await.map_err(str::to_owned)?;
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(FETCH_TIMEOUT);
        if let Some(domain) = domain.as_deref() {
            builder = builder.resolve_to_addrs(domain, &pinned);
        }
        let client = builder
            .build()
            .map_err(|_| "Could not fetch the image URL.".to_owned())?;
        let mut response = client
            .get(parsed.clone())
            .send()
            .await
            .map_err(|_| "Could not fetch the image URL.".to_owned())?;
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or("Image URL redirect is missing a destination.")?;
            current = parsed
                .join(location)
                .map_err(|_| "Image URL redirect destination is invalid.".to_owned())?
                .to_string();
            continue;
        }
        if !response.status().is_success() {
            return Err(format!("Could not fetch the image URL (status {status})."));
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_lowercase();
        let mime = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        if image_only && !mime.starts_with("image/") {
            return Err("Image URL did not return an image content type.".to_owned());
        }
        if response
            .content_length()
            .is_some_and(|length| length > max_bytes as u64)
        {
            return Err(TOO_LARGE.to_owned());
        }
        let mut data = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    if data.len() + chunk.len() > max_bytes {
                        return Err(TOO_LARGE.to_owned());
                    }
                    data.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(_) => return Err("Could not fetch the image URL.".to_owned()),
            }
        }
        return Ok((data, mime));
    }
    Err("Image URL has too many redirects.".to_owned())
}

// ─── Sniffing ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl Format {
    fn image(self) -> image::ImageFormat {
        match self {
            Format::Png => image::ImageFormat::Png,
            Format::Jpeg => image::ImageFormat::Jpeg,
            Format::Gif => image::ImageFormat::Gif,
            Format::Webp => image::ImageFormat::WebP,
        }
    }
}

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

fn riff_webp(data: &[u8]) -> bool {
    data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP"
}

/// Legacy `sniffCursorImageFormat`.
fn sniff_format(data: &[u8]) -> Option<Format> {
    if data.len() >= 8 && data[..8] == PNG_SIGNATURE {
        return Some(Format::Png);
    }
    if data.len() >= 6 && &data[0..4] == b"GIF8" {
        return Some(Format::Gif);
    }
    if data.len() >= 4 && data[0] == 0xff && data[1] == 0xd8 {
        return Some(Format::Jpeg);
    }
    riff_webp(data).then_some(Format::Webp)
}

/// Legacy `sniffCursorImageDimensions`: PNG, GIF, WebP and JPEG headers.
fn sniff_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let be32 = |at: usize| u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    let le16 = |at: usize| u32::from(data[at]) | (u32::from(data[at + 1]) << 8);
    let le24 = |at: usize| le16(at) | (u32::from(data[at + 2]) << 16);
    let positive =
        |(width, height): (u32, u32)| (width > 0 && height > 0).then_some((width, height));
    if data.len() >= 24 && data[..8] == PNG_SIGNATURE {
        if let Some(dims) = positive((be32(16), be32(20))) {
            return Some(dims);
        }
    }
    if data.len() >= 10 && &data[0..4] == b"GIF8" {
        if let Some(dims) = positive((le16(6), le16(8))) {
            return Some(dims);
        }
    }
    if data.len() >= 30 && riff_webp(data) {
        let dims = match &data[12..16] {
            b"VP8X" => positive((1 + le24(24), 1 + le24(27))),
            b"VP8 " if data[23] == 0x9d && data[24] == 0x01 && data[25] == 0x2a => {
                positive((le16(26) & 0x3fff, le16(28) & 0x3fff))
            }
            b"VP8L" if data[20] == 0x2f => {
                let raw = u32::from_le_bytes([data[21], data[22], data[23], data[24]]);
                positive(((raw & 0x3fff) + 1, ((raw >> 14) & 0x3fff) + 1))
            }
            _ => None,
        };
        if dims.is_some() {
            return dims;
        }
    }
    if data.len() >= 4 && data[0] == 0xff && data[1] == 0xd8 {
        let mut offset = 2;
        while offset + 8 < data.len() {
            if data[offset] != 0xff {
                break;
            }
            let marker = data[offset + 1];
            // Standalone markers (TEM, RSTn, SOI, EOI) carry no length.
            if marker == 0x01 || (0xd0..=0xd9).contains(&marker) {
                offset += 2;
                continue;
            }
            let length = (usize::from(data[offset + 2]) << 8) | usize::from(data[offset + 3]);
            if marker == 0xc0 || marker == 0xc2 {
                let height = (u32::from(data[offset + 5]) << 8) | u32::from(data[offset + 6]);
                let width = (u32::from(data[offset + 7]) << 8) | u32::from(data[offset + 8]);
                return positive((width, height));
            }
            if length < 2 {
                break;
            }
            offset += 2 + length;
        }
    }
    None
}

fn too_large(width: u32, height: u32) -> bool {
    width.max(height) > MAX_DECODE_EDGE || u64::from(width) * u64::from(height) > MAX_PIXELS
}

// ─── Preparation ────────────────────────────────────────────────────────────

struct Prepared {
    data: Vec<u8>,
    mime: &'static str,
    dims: Option<(u32, u32)>,
}

fn decoder(data: &[u8], format: Format) -> image::ImageReader<std::io::Cursor<&[u8]>> {
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(data), format.image());
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE);
    limits.max_image_height = Some(MAX_DECODE_EDGE);
    reader.limits(limits);
    reader
}

fn encode(image: &image::DynamicImage, quality: u8) -> Result<Vec<u8>, &'static str> {
    let rgb = image.to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|_| UNDECODABLE)?;
    Ok(out)
}

fn resized(image: &image::DynamicImage, width: u32, height: u32) -> image::DynamicImage {
    if (width, height) == (image.width(), image.height()) {
        image.clone()
    } else {
        image.resize_exact(width, height, image::imageops::FilterType::Lanczos3)
    }
}

fn scaled(value: u32, scale: f64) -> u32 {
    ((f64::from(value) * scale).round() as u32).max(1)
}

/// Legacy `prepareCursorImageForWire` with the default detail: a small JPEG
/// passes through; anything else is fully decoded, held to the decode bomb
/// limits and re-encoded as JPEG toward the soft target.
fn prepare(data: Vec<u8>, mime: &str) -> Result<Prepared, &'static str> {
    let mime = mime.to_lowercase();
    if !PASSTHROUGH_MIME.contains(&mime.as_str()) {
        return Err("Image input type is unsupported.");
    }
    let format = sniff_format(&data);
    let sniffed = sniff_dimensions(&data);
    if sniffed.is_some_and(|(width, height)| too_large(width, height)) {
        return Err(DIMENSIONS);
    }
    let declared_jpeg = mime == "image/jpeg" || mime == "image/jpg";
    let small_jpeg = declared_jpeg && format == Some(Format::Jpeg) && data.len() <= SOFT_MAX_BYTES;
    if small_jpeg && sniffed.is_some() {
        return Ok(Prepared {
            data,
            mime: "image/jpeg",
            dims: sniffed,
        });
    }
    // Only the four ported codecs decode.
    let format = format.ok_or(UNDECODABLE)?;
    let (width, height) =
        decoder(&data, format)
            .into_dimensions()
            .map_err(|error| match error {
                image::ImageError::Limits(_) => DIMENSIONS,
                _ => UNDECODABLE,
            })?;
    if too_large(width, height) {
        return Err(DIMENSIONS);
    }
    let image = decoder(&data, format)
        .decode()
        .map_err(|error| match error {
            image::ImageError::Limits(_) => DIMENSIONS,
            _ => UNDECODABLE,
        })?;
    if small_jpeg {
        return Ok(Prepared {
            data,
            mime: "image/jpeg",
            dims: Some((width, height)).filter(|(width, height)| *width > 0 && *height > 0),
        });
    }
    let (mut target_w, mut target_h) = (width, height);
    if width.max(height) > VISION_MAX_EDGE {
        let scale = f64::from(VISION_MAX_EDGE) / f64::from(width.max(height));
        target_w = scaled(width, scale);
        target_h = scaled(height, scale);
    }
    let done = |encoded: Vec<u8>, width: u32, height: u32| Prepared {
        dims: sniff_dimensions(&encoded).or(Some((width, height))),
        data: encoded,
        mime: "image/jpeg",
    };
    let mut best: Option<Vec<u8>> = None;
    let target = resized(&image, target_w, target_h);
    for quality in QUALITIES {
        let encoded = encode(&target, quality)?;
        if encoded.len() <= SOFT_MAX_BYTES {
            return Ok(done(encoded, target_w, target_h));
        }
        if best.as_ref().is_none_or(|best| encoded.len() < best.len()) {
            best = Some(encoded);
        }
    }
    let lowest = QUALITIES[QUALITIES.len() - 1];
    while best
        .as_ref()
        .is_some_and(|best| best.len() > SOFT_MAX_BYTES)
        && target_w.max(target_h) > SOFT_MIN_EDGE
    {
        let (next_w, next_h) = (scaled(target_w, SOFT_SHRINK), scaled(target_h, SOFT_SHRINK));
        if next_w.max(next_h) < SOFT_MIN_EDGE {
            let scale = f64::from(SOFT_MIN_EDGE) / f64::from(target_w.max(target_h));
            target_w = scaled(target_w, scale);
            target_h = scaled(target_h, scale);
        } else {
            target_w = next_w;
            target_h = next_h;
        }
        let encoded = encode(&resized(&image, target_w, target_h), lowest)?;
        if encoded.len() <= SOFT_MAX_BYTES {
            return Ok(done(encoded, target_w, target_h));
        }
        if best.as_ref().is_none_or(|best| encoded.len() < best.len()) {
            best = Some(encoded);
        }
        if target_w.max(target_h) <= SOFT_MIN_EDGE {
            break;
        }
    }
    best.map(|best| done(best, target_w, target_h))
        .ok_or("Image input could not be prepared for Cursor vision.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle() -> JsJson {
        serde_json::from_str(include_str!("cursor_tools_oracle.json")).unwrap()
    }

    fn items<'a>(value: &'a JsJson, key: &str) -> &'a [JsJson] {
        match value.get(key) {
            Some(JsJson::Array(items)) => items,
            _ => panic!("{key} is not an array"),
        }
    }

    fn str_of<'a>(value: &'a JsJson, key: &str) -> &'a str {
        value.get(key).and_then(JsJson::as_str).unwrap_or_default()
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([
                (x * 7 % 256) as u8,
                (y * 13 % 256) as u8,
                ((x ^ y) % 256) as u8,
            ])
        });
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn data_urls_sniffing_and_parts_match_the_legacy() {
        let oracle = oracle();
        let images = oracle.get("images").unwrap();
        for case in items(images, "dataUrls") {
            let expected = case.get("result").unwrap();
            match decode_data_url(str_of(case, "url")) {
                Ok((data, mime)) => {
                    assert_eq!(
                        hex::encode(data),
                        str_of(expected, "data"),
                        "{}",
                        case.stringify()
                    );
                    assert_eq!(mime, str_of(expected, "mimeType"), "{}", case.stringify());
                }
                Err(message) => {
                    assert_eq!(message, str_of(expected, "error"), "{}", case.stringify())
                }
            }
        }
        for case in items(images, "sniff") {
            let data = hex::decode(str_of(case, "data")).unwrap();
            let format = match sniff_format(&data) {
                Some(Format::Png) => JsJson::String("png".to_owned()),
                Some(Format::Jpeg) => JsJson::String("jpeg".to_owned()),
                Some(Format::Gif) => JsJson::String("gif".to_owned()),
                Some(Format::Webp) => JsJson::String("webp".to_owned()),
                None => JsJson::Null,
            };
            assert_eq!(&format, case.get("format").unwrap(), "{}", case.stringify());
            let dims = sniff_dimensions(&data).map_or(JsJson::Null, |(width, height)| {
                JsJson::Object(vec![
                    ("width".to_owned(), JsJson::Number(f64::from(width))),
                    ("height".to_owned(), JsJson::Number(f64::from(height))),
                ])
            });
            assert_eq!(&dims, case.get("dims").unwrap(), "{}", case.stringify());
        }
        for case in items(images, "extract") {
            let body = JsJson::Object(vec![(
                "messages".to_owned(),
                JsJson::Array(vec![JsJson::Object(vec![
                    ("role".to_owned(), JsJson::String("user".to_owned())),
                    ("content".to_owned(), case.get("content").unwrap().clone()),
                ])]),
            )]);
            let urls = image_urls(&body).unwrap();
            let expected: Vec<&str> = items(case, "urls")
                .iter()
                .map(|url| url.as_str().unwrap())
                .collect();
            assert_eq!(urls, expected, "{}", case.stringify());
        }
        for case in items(images, "selected") {
            let data = hex::decode(str_of(case, "data")).unwrap();
            let dims = match (case.get("width"), case.get("height")) {
                (Some(JsJson::Number(width)), Some(JsJson::Number(height))) => {
                    Some((*width as u32, *height as u32))
                }
                _ => None,
            };
            let image = Image {
                data,
                mime: str_of(case, "mimeType").to_owned(),
                dims,
                uuid: str_of(case, "uuid").to_owned(),
            };
            let (body, blob) = image.selected();
            assert_eq!(
                hex::encode(&body),
                str_of(case, "body"),
                "{}",
                case.stringify()
            );
            assert_eq!(hex::encode(&blob), str_of(case, "blob"));
        }
        let request = images.get("request").unwrap();
        let image = Image {
            data: hex::decode(str_of(request, "data")).unwrap(),
            mime: "image/jpeg".to_owned(),
            dims: Some((3, 2)),
            uuid: "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".to_owned(),
        };
        let frame = crate::cursor_proto::run_request(
            "composer-2.5",
            None,
            "describe",
            "11111111-2222-4333-8444-555555555555",
            "66666666-7777-4888-9999-000000000000",
            &[],
            &[image.selected().0],
        );
        assert_eq!(hex::encode(frame), str_of(request, "frame"));
    }

    #[test]
    fn other_image_parts_and_bad_urls_are_refused() {
        let body: JsJson = serde_json::from_str(
            r#"{"messages":[{"role":"user","content":[{"type":"input_image","image_url":"x"}]}]}"#,
        )
        .unwrap();
        assert!(image_urls(&body).is_err());
        let assistant: JsJson = serde_json::from_str(
            r#"{"messages":[{"role":"assistant","content":[{"type":"image_url","image_url":{"url":"data:x"}}]}]}"#,
        )
        .unwrap();
        assert!(image_urls(&assistant).unwrap().is_empty());
        for (url, error) in [
            (
                "ftp://example.com/a.png",
                "Image URL is invalid or uses an unsupported scheme.",
            ),
            (
                "not a url",
                "Image URL is invalid or uses an unsupported scheme.",
            ),
            ("http://user:pass@example.com/a.png", BLOCKED),
            ("http://169.254.169.254/latest", BLOCKED),
            ("http://10.0.0.1/a.png", BLOCKED),
            ("http://[::1]/a.png", BLOCKED),
            ("http://metadata.google.internal/a.png", BLOCKED),
        ] {
            if url.contains("::1") && ALLOW_LOOPBACK.load(Ordering::Relaxed) {
                continue;
            }
            assert_eq!(validate(url).err(), Some(error), "{url}");
        }
        assert!(validate("https://example.com/a.png").is_ok());
    }

    #[test]
    fn images_are_prepared_toward_the_soft_target() {
        // A small PNG becomes a JPEG of the same size.
        let small = prepare(png(40, 30), "image/png").unwrap();
        assert_eq!(small.mime, "image/jpeg");
        assert_eq!(small.dims, Some((40, 30)));
        assert_eq!(sniff_format(&small.data), Some(Format::Jpeg));
        // A small JPEG passes through untouched.
        let again = prepare(small.data.clone(), "image/jpeg").unwrap();
        assert_eq!(again.data, small.data);
        // An oversized edge is scaled to the vision edge.
        let wide = prepare(png(2400, 60), "image/png").unwrap();
        assert_eq!(wide.dims, Some((2000, 50)));
        assert!(wide.data.len() <= SOFT_MAX_BYTES);
        // Decode bombs, wrong types and garbage are refused.
        let mut bomb = png(1, 1);
        bomb[16..20].copy_from_slice(&9000_u32.to_be_bytes());
        assert_eq!(prepare(bomb, "image/png").err(), Some(DIMENSIONS));
        assert_eq!(
            prepare(png(4, 4), "image/svg+xml").err(),
            Some("Image input type is unsupported.")
        );
        assert_eq!(
            prepare(b"not an image".to_vec(), "image/png").err(),
            Some(UNDECODABLE)
        );
    }
}
