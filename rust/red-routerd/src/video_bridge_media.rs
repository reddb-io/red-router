//! The video bridge's image work, ported from the `sharp` calls of the legacy
//! `videoBridgeHelpers.ts` (`compareVideoFramesByGrayscale`),
//! `videoBridgeContactSheet.ts`, `videoBridgeDrilldown.ts`
//! (`normalizeJpegWithSharp`) and `videoBridgeDrilldownLifecycle.ts`
//! (`shrinkFrameForVariant`), on the `image` crate.
//!
//! The control flow, limits and layout are the legacy ones; the pixels are
//! not byte-identical to libvips (another resampler and JPEG encoder), and
//! the contact sheet's timestamp band is drawn with a built-in bitmap font
//! instead of an SVG text overlay. Every failure is a `None` or an error the
//! caller turns into the legacy fail-safe path.

use crate::video_bridge_runtime::{
    estimate_jpeg_frame_bytes, ExtractedFrame, JPEG_FRAME_DATA_URI_PREFIX, VIDEO_FRAME_MAX_BYTES,
};
use base64::Engine;
use image::{imageops::FilterType, DynamicImage, GenericImageView, Rgb, RgbImage};

/// Legacy `VIDEO_DEDUP_CELL_DELTA_THRESHOLD`.
const DEDUP_CELL_DELTA_THRESHOLD: f64 = 0.05;
const SHEET_MAX_FRAMES: usize = 16;
const SHEET_MAX_BYTES: usize = 32 * 1024 * 1024;
const TILE_SIZE: u32 = 512;
const LABEL_HEIGHT: u32 = 64;
const LABEL_PADDING: u32 = 16;
/// The legacy band is black at 0.82 opacity.
const LABEL_BAND_KEEP: f64 = 0.18;
/// The bitmap font: 5x7 cells scaled four times (the legacy 32 px label).
const GLYPH_SCALE: u32 = 4;
const GLYPH_ADVANCE: u32 = 6 * GLYPH_SCALE;
/// Legacy `MAX_FRAME_DIMENSION` of the drill-down cache.
pub(crate) const MAX_FRAME_DIMENSION: u32 = 8_192;
/// Legacy `VIDEO_DRILLDOWN_MAX_FRAME_BYTES`.
pub(crate) const DRILLDOWN_MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// The payload of a JPEG frame data URI (prefix case-insensitive).
fn frame_bytes(data_uri: &str) -> Option<Vec<u8>> {
    let prefix = JPEG_FRAME_DATA_URI_PREFIX.len();
    data_uri
        .get(..prefix)
        .filter(|head| head.eq_ignore_ascii_case(JPEG_FRAME_DATA_URI_PREFIX))?;
    base64::engine::general_purpose::STANDARD
        .decode(data_uri.get(prefix..)?)
        .ok()
}

fn decode_jpeg(bytes: &[u8]) -> Option<DynamicImage> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_FRAME_DIMENSION);
    limits.max_image_height = Some(MAX_FRAME_DIMENSION);
    reader.limits(limits);
    reader.decode().ok()
}

fn encode_jpeg(image: &RgbImage, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(out)
}

/// Legacy `compareVideoFramesByGrayscale`: the larger of the mean luma delta
/// and the share of materially changed cells of the two 16x16 grayscale
/// thumbnails; `None` when either frame cannot be decoded.
pub(crate) fn compare_frames(previous: &ExtractedFrame, current: &ExtractedFrame) -> Option<f64> {
    let thumbnail = |frame: &ExtractedFrame| {
        decode_jpeg(&frame_bytes(&frame.data_uri)?)
            .map(|image| image.resize_exact(16, 16, FilterType::Lanczos3).to_luma8())
    };
    let left = thumbnail(previous)?;
    let right = thumbnail(current)?;
    if left.len() != right.len() || left.is_empty() {
        return None;
    }
    let mut difference = 0.0;
    let mut changed = 0usize;
    for (a, b) in left.iter().zip(right.iter()) {
        let cell = f64::from(a.abs_diff(*b)) / 255.0;
        difference += cell;
        if cell >= DEDUP_CELL_DELTA_THRESHOLD {
            changed += 1;
        }
    }
    let cells = left.len() as f64;
    Some((difference / cells).max(changed as f64 / cells))
}

/// The contact-sheet grid for `count` frames (legacy `columns` option,
/// default 2): `(columns, rows)`.
pub(crate) fn sheet_grid(count: usize, columns: usize) -> (usize, usize) {
    let columns = columns.clamp(1, 4).min(count.max(1));
    (columns, count.div_ceil(columns))
}

/// JavaScript `Number.prototype.toExponential(3)` for the positive values the
/// label shows.
fn to_exponential3(value: f64) -> String {
    let formatted = format!("{value:.3e}");
    match formatted.split_once('e') {
        Some((mantissa, exponent)) => {
            let exponent: i32 = exponent.parse().unwrap_or_default();
            let sign = if exponent < 0 { '-' } else { '+' };
            format!("{mantissa}e{sign}{}", exponent.abs())
        }
        None => formatted,
    }
}

/// Legacy `formatContactSheetTimestamp`.
pub(crate) fn sheet_timestamp(timestamp_seconds: f64) -> String {
    let total = (timestamp_seconds * 1000.0 + 0.5).floor().max(0.0);
    let minutes = (total / 60_000.0).floor();
    if minutes > 999.0 {
        return format!("t={}s", to_exponential3(timestamp_seconds));
    }
    let seconds = ((total % 60_000.0) / 1000.0).floor();
    let milliseconds = total % 1000.0;
    format!("{minutes:02}:{seconds:02}.{milliseconds:03}")
}

/// One 5x7 glyph, a row per entry, the leftmost pixel in bit 4.
fn glyph(ch: char) -> Option<[u8; 7]> {
    Some(match ch {
        '0' => [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
        '1' => [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
        '2' => [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
        '3' => [0x1e, 0x01, 0x01, 0x0e, 0x01, 0x01, 0x1e],
        '4' => [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
        '5' => [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
        '6' => [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
        '7' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
        '9' => [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
        ':' => [0x00, 0x0c, 0x0c, 0x00, 0x0c, 0x0c, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0c, 0x0c],
        't' => [0x08, 0x08, 0x1c, 0x08, 0x08, 0x09, 0x06],
        '=' => [0x00, 0x00, 0x1f, 0x00, 0x1f, 0x00, 0x00],
        'e' => [0x00, 0x00, 0x0e, 0x11, 0x1f, 0x10, 0x0e],
        '+' => [0x00, 0x04, 0x04, 0x1f, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1f, 0x00, 0x00, 0x00],
        's' => [0x00, 0x00, 0x0f, 0x10, 0x0e, 0x01, 0x1e],
        _ => return None,
    })
}

/// One 512-pixel cell: the frame fitted inside on black (legacy `contain`),
/// with its timestamp burnt into a dark bottom band.
fn sheet_tile(image: &DynamicImage, timestamp_seconds: f64) -> RgbImage {
    let (width, height) = image.dimensions();
    let scale = (f64::from(TILE_SIZE) / f64::from(width.max(1)))
        .min(f64::from(TILE_SIZE) / f64::from(height.max(1)));
    let fitted_width = ((f64::from(width) * scale).round() as u32).clamp(1, TILE_SIZE);
    let fitted_height = ((f64::from(height) * scale).round() as u32).clamp(1, TILE_SIZE);
    let fitted = image
        .resize_exact(fitted_width, fitted_height, FilterType::Lanczos3)
        .to_rgb8();
    let mut tile = RgbImage::new(TILE_SIZE, TILE_SIZE);
    image::imageops::replace(
        &mut tile,
        &fitted,
        i64::from((TILE_SIZE - fitted_width) / 2),
        i64::from((TILE_SIZE - fitted_height) / 2),
    );
    let band_top = TILE_SIZE - LABEL_HEIGHT;
    for y in band_top..TILE_SIZE {
        for x in 0..TILE_SIZE {
            let pixel = tile.get_pixel_mut(x, y);
            for channel in pixel.0.iter_mut() {
                *channel = (f64::from(*channel) * LABEL_BAND_KEEP).round() as u8;
            }
        }
    }
    let glyph_top = band_top + 42 - 7 * GLYPH_SCALE;
    let mut left = LABEL_PADDING;
    for ch in sheet_timestamp(timestamp_seconds).chars() {
        if let Some(rows) = glyph(ch) {
            for (row, bits) in rows.iter().enumerate() {
                for column in 0..5u32 {
                    if bits & (0x10 >> column) == 0 {
                        continue;
                    }
                    for dy in 0..GLYPH_SCALE {
                        for dx in 0..GLYPH_SCALE {
                            let x = left + column * GLYPH_SCALE + dx;
                            let y = glyph_top + row as u32 * GLYPH_SCALE + dy;
                            if x < TILE_SIZE && y < TILE_SIZE {
                                tile.put_pixel(x, y, Rgb([255, 255, 255]));
                            }
                        }
                    }
                }
            }
        }
        left += GLYPH_ADVANCE;
    }
    tile
}

/// A built contact sheet (legacy `VideoContactSheetResult` with `used`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ContactSheet {
    pub(crate) data_uri: String,
    pub(crate) timestamps: Vec<f64>,
}

/// Legacy `buildVideoContactSheet` (two columns): `None` is the legacy
/// `CONTACT_SHEET_UNAVAILABLE` fallback to the individual frames.
pub(crate) fn contact_sheet(frames: &[ExtractedFrame]) -> Option<ContactSheet> {
    if frames.is_empty() || frames.len() > SHEET_MAX_FRAMES {
        return None;
    }
    if frames.iter().any(|frame| {
        !frame.timestamp_seconds.is_finite()
            || frame.timestamp_seconds < 0.0
            || frame.data_uri.is_empty()
    }) {
        return None;
    }
    let (columns, rows) = sheet_grid(frames.len(), 2);
    let mut sheet = RgbImage::new(columns as u32 * TILE_SIZE, rows as u32 * TILE_SIZE);
    for (index, frame) in frames.iter().enumerate() {
        // An oversized frame is refused before it is decoded.
        if estimate_jpeg_frame_bytes(&frame.data_uri).ok()? as u64 > VIDEO_FRAME_MAX_BYTES {
            return None;
        }
        let image = decode_jpeg(&frame_bytes(&frame.data_uri)?)?;
        let tile = sheet_tile(&image, frame.timestamp_seconds);
        image::imageops::replace(
            &mut sheet,
            &tile,
            i64::from((index % columns) as u32 * TILE_SIZE),
            i64::from((index / columns) as u32 * TILE_SIZE),
        );
    }
    let output = encode_jpeg(&sheet, 80)?;
    if output.len() > SHEET_MAX_BYTES {
        return None;
    }
    Some(ContactSheet {
        data_uri: format!(
            "{JPEG_FRAME_DATA_URI_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(output)
        ),
        timestamps: frames.iter().map(|frame| frame.timestamp_seconds).collect(),
    })
}

fn jpeg_signature(data: &[u8]) -> bool {
    data.len() >= 4 && data[..2] == [0xff, 0xd8] && data[data.len() - 2..] == [0xff, 0xd9]
}

/// A canonical JPEG of a drill-down frame and its dimensions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NormalizedJpeg {
    pub(crate) data: Vec<u8>,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// Legacy `normalizeJpegWithSharp`: a bounded full decode of a signed JPEG,
/// re-encoded as a baseline JPEG (trailing polyglot bytes are dropped).
pub(crate) fn normalize_drilldown_jpeg(data: &[u8]) -> Result<NormalizedJpeg, &'static str> {
    if !jpeg_signature(data) {
        return Err("Invalid drill-down JPEG frame signature");
    }
    let image = decode_jpeg(data).ok_or("Invalid drill-down JPEG frame structure")?;
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 || width > MAX_FRAME_DIMENSION || height > MAX_FRAME_DIMENSION {
        return Err("Invalid drill-down JPEG frame dimensions");
    }
    let normalized =
        encode_jpeg(&image.to_rgb8(), 80).ok_or("Invalid drill-down JPEG frame structure")?;
    if normalized.len() > DRILLDOWN_MAX_FRAME_BYTES || !jpeg_signature(&normalized) {
        return Err("Invalid canonical drill-down JPEG frame");
    }
    Ok(NormalizedJpeg {
        data: normalized,
        width,
        height,
    })
}

/// Legacy `shrinkFrameForVariant`: a frame larger than the variant's edge,
/// fitted inside it; `None` keeps the stored frame.
pub(crate) fn shrink_jpeg(data: &[u8], max_dimension: u32) -> Option<NormalizedJpeg> {
    let image = decode_jpeg(data)?;
    let (width, height) = image.dimensions();
    if width <= max_dimension && height <= max_dimension {
        return None;
    }
    let resized = image.resize(max_dimension, max_dimension, FilterType::Lanczos3);
    let data = encode_jpeg(&resized.to_rgb8(), 80)?;
    Some(NormalizedJpeg {
        width: resized.width(),
        height: resized.height(),
        data,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A solid JPEG frame data URI.
    pub(crate) fn jpeg_frame(width: u32, height: u32, shade: u8) -> String {
        let image = RgbImage::from_pixel(width, height, Rgb([shade, shade / 2, 255 - shade]));
        format!(
            "{JPEG_FRAME_DATA_URI_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(encode_jpeg(&image, 90).unwrap())
        )
    }

    fn frame(shade: u8, timestamp_seconds: f64) -> ExtractedFrame {
        ExtractedFrame {
            data_uri: jpeg_frame(64, 48, shade),
            timestamp_seconds,
        }
    }

    #[test]
    fn identical_frames_compare_as_duplicates_and_different_ones_do_not() {
        let dark = frame(10, 0.0);
        let same = frame(10, 1.0);
        let light = frame(240, 2.0);
        assert!(compare_frames(&dark, &same).unwrap() <= 0.04);
        assert!(compare_frames(&dark, &light).unwrap() > 0.5);
        let broken = ExtractedFrame {
            data_uri: "data:image/jpeg;base64,AAAA".to_owned(),
            timestamp_seconds: 3.0,
        };
        assert_eq!(compare_frames(&dark, &broken), None);
    }

    #[test]
    fn the_contact_sheet_follows_the_legacy_grid() {
        assert_eq!(sheet_grid(1, 2), (1, 1));
        assert_eq!(sheet_grid(3, 2), (2, 2));
        assert_eq!(sheet_grid(16, 2), (2, 8));
        assert_eq!(sheet_grid(5, 9), (4, 2));
        assert_eq!(sheet_grid(5, 0), (1, 5));
        let frames = [frame(10, 0.0), frame(120, 1.5), frame(240, 3.25)];
        let sheet = contact_sheet(&frames).unwrap();
        assert_eq!(sheet.timestamps, vec![0.0, 1.5, 3.25]);
        let bytes = frame_bytes(&sheet.data_uri).unwrap();
        let decoded = decode_jpeg(&bytes).unwrap();
        assert_eq!(decoded.dimensions(), (1024, 1024));
        // The band under each cell is dark, its label white.
        let rgb = decoded.to_rgb8();
        assert!(rgb
            .get_pixel(500, 500)
            .0
            .iter()
            .all(|channel| *channel < 80));
        // Fallbacks: no frames, too many, a bad timestamp, an undecodable frame.
        assert_eq!(contact_sheet(&[]), None);
        let many: Vec<ExtractedFrame> = (0..17).map(|index| frame(10, f64::from(index))).collect();
        assert_eq!(contact_sheet(&many), None);
        assert_eq!(contact_sheet(&[frame(10, -1.0)]), None);
        let broken = ExtractedFrame {
            data_uri: "data:image/jpeg;base64,AAAA".to_owned(),
            timestamp_seconds: 0.0,
        };
        assert_eq!(contact_sheet(&[broken]), None);
    }

    #[test]
    fn every_label_character_has_a_glyph() {
        for label in [sheet_timestamp(7322.5), sheet_timestamp(1e9)] {
            assert!(label.chars().all(|ch| glyph(ch).is_some()), "{label}");
        }
        assert_eq!(to_exponential3(59_999_999.0), "6.000e+7");
        assert_eq!(to_exponential3(123_456.789), "1.235e+5");
    }

    #[test]
    fn drilldown_frames_are_reencoded_and_shrunk() {
        let source = frame_bytes(&jpeg_frame(900, 300, 50)).unwrap();
        let mut polyglot = source.clone();
        polyglot.extend_from_slice(b"trailing");
        assert_eq!(
            normalize_drilldown_jpeg(&polyglot),
            Err("Invalid drill-down JPEG frame signature")
        );
        let normalized = normalize_drilldown_jpeg(&source).unwrap();
        assert_eq!((normalized.width, normalized.height), (900, 300));
        assert!(jpeg_signature(&normalized.data));
        assert_eq!(
            normalize_drilldown_jpeg(&[0xff, 0xd8, 0x00, 0xff, 0xd9]),
            Err("Invalid drill-down JPEG frame structure")
        );
        let shrunk = shrink_jpeg(&normalized.data, 320).unwrap();
        assert_eq!(shrunk.width, 320);
        assert!((106..=107).contains(&shrunk.height));
        assert_eq!(shrink_jpeg(&normalized.data, 1280), None);
    }
}
