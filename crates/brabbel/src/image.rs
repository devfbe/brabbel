//! Images in chat messages: safe decoding of received images and
//! re-encoding of images to send so they fit the server's size limit.

use base64::Engine;
use gtk::gdk_pixbuf::prelude::*;
use gtk::{gdk, gdk_pixbuf, glib};

/// Received images with more pixels than this are not decoded, so a small
/// file cannot make the client allocate gigabytes.
const MAX_PIXELS: u64 = 4096 * 4096;
const MAX_SIDE: u32 = 8192;
/// Sent images are scaled to at most this many pixels on the longer side.
const MAX_SEND_SIDE: u32 = 1280;
/// Used when the server sets no limit for messages with images.
const DEFAULT_LIMIT: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    Gif,
}

impl Format {
    fn mime(self) -> &'static str {
        match self {
            Format::Png => "image/png",
            Format::Jpeg => "image/jpeg",
            Format::Gif => "image/gif",
        }
    }
}

/// Reads the format and size from the file header without decoding.
pub fn probe(bytes: &[u8]) -> Option<(Format, u32, u32)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.get(12..16) == Some(b"IHDR") {
        let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
        let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
        return Some((Format::Png, w, h));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        let w = u16::from_le_bytes(bytes.get(6..8)?.try_into().ok()?);
        let h = u16::from_le_bytes(bytes.get(8..10)?.try_into().ok()?);
        return Some((Format::Gif, w.into(), h.into()));
    }
    if bytes.starts_with(&[0xff, 0xd8]) {
        let (w, h) = jpeg_size(bytes)?;
        return Some((Format::Jpeg, w, h));
    }
    None
}

/// Walks the JPEG segments up to the first start-of-frame marker.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xff {
            return None;
        }
        let marker = bytes[i + 1];
        if marker == 0xff {
            i += 1;
            continue;
        }
        let len = usize::from(u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]));
        let is_sof = matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc);
        if is_sof {
            let h = u16::from_be_bytes(bytes.get(i + 5..i + 7)?.try_into().ok()?);
            let w = u16::from_be_bytes(bytes.get(i + 7..i + 9)?.try_into().ok()?);
            return Some((w.into(), h.into()));
        }
        if len < 2 {
            return None;
        }
        i += 2 + len;
    }
    None
}

fn acceptable(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE && u64::from(w) * u64::from(h) <= MAX_PIXELS
}

/// Decodes a received image, refusing unknown formats and huge sizes.
pub fn texture(bytes: &[u8]) -> Option<gdk::Texture> {
    let (_, w, h) = probe(bytes)?;
    if !acceptable(w, h) {
        tracing::debug!(w, h, "image too large to show");
        return None;
    }
    gdk::Texture::from_bytes(&glib::Bytes::from(bytes)).ok()
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PrepareError {
    #[error("This is not a picture brabbel can send.")]
    Unsupported,
    #[error("The picture is too large.")]
    TooLarge,
}

/// Builds the `<img>` HTML for an image so that it is at most `budget`
/// bytes long. PNG, JPEG and GIF files that fit are sent unchanged (GIFs
/// keep their animation); everything else is scaled down and re-encoded as
/// JPEG, like the official client does.
pub fn image_html(bytes: &[u8], budget: Option<usize>) -> Result<String, PrepareError> {
    let budget = budget.unwrap_or(DEFAULT_LIMIT);
    if let Some((format, w, h)) = probe(bytes)
        && acceptable(w, h)
        && w.max(h) <= MAX_SEND_SIDE
    {
        let html = img_tag(format, bytes);
        if html.len() <= budget {
            return Ok(html);
        }
    }

    let pixbuf = decode(bytes)?;
    let flat = flatten(&pixbuf);
    let (w, h) = (flat.width(), flat.height());
    let mut scale = (MAX_SEND_SIDE as f64 / w.max(h) as f64).min(1.0);
    while (w as f64 * scale) >= 32.0 && (h as f64 * scale) >= 32.0 {
        let scaled = if scale < 1.0 {
            flat.scale_simple(
                ((w as f64 * scale).round() as i32).max(1),
                ((h as f64 * scale).round() as i32).max(1),
                gdk_pixbuf::InterpType::Hyper,
            )
            .ok_or(PrepareError::TooLarge)?
        } else {
            flat.clone()
        };
        for quality in ["85", "70", "55", "40"] {
            let jpeg = scaled
                .save_to_bufferv("jpeg", &[("quality", quality)])
                .map_err(|_| PrepareError::Unsupported)?;
            let html = img_tag(Format::Jpeg, &jpeg);
            if html.len() <= budget {
                return Ok(html);
            }
        }
        scale *= 0.7;
    }
    Err(PrepareError::TooLarge)
}

fn img_tag(format: Format, bytes: &[u8]) -> String {
    format!(
        "<img src=\"data:{};base64,{}\"/>",
        format.mime(),
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// Decodes any format gdk-pixbuf knows, checking the size before decoding.
fn decode(bytes: &[u8]) -> Result<gdk_pixbuf::Pixbuf, PrepareError> {
    let loader = gdk_pixbuf::PixbufLoader::new();
    loader.connect_size_prepared(|loader, w, h| {
        let (w, h) = (w.max(1) as u32, h.max(1) as u32);
        if !acceptable(w, h) {
            // Decode a scaled-down version instead of the full size.
            let factor = (MAX_PIXELS as f64 / (f64::from(w) * f64::from(h))).sqrt();
            let factor = factor.min(f64::from(MAX_SIDE) / f64::from(w.max(h)));
            loader.set_size(
                ((f64::from(w) * factor) as i32).max(1),
                ((f64::from(h) * factor) as i32).max(1),
            );
        }
    });
    loader.write(bytes).map_err(|_| PrepareError::Unsupported)?;
    loader.close().map_err(|_| PrepareError::Unsupported)?;
    loader.pixbuf().ok_or(PrepareError::Unsupported)
}

/// JPEG has no transparency: composites onto white.
fn flatten(pixbuf: &gdk_pixbuf::Pixbuf) -> gdk_pixbuf::Pixbuf {
    if !pixbuf.has_alpha() {
        return pixbuf.clone();
    }
    let (w, h) = (pixbuf.width(), pixbuf.height());
    let Some(flat) = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, w, h) else {
        return pixbuf.clone();
    };
    flat.fill(0xffff_ffff);
    pixbuf.composite(
        &flat,
        0,
        0,
        w,
        h,
        0.0,
        0.0,
        1.0,
        1.0,
        gdk_pixbuf::InterpType::Nearest,
        255,
    );
    flat
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let pixbuf =
            gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, true, 8, w as i32, h as i32)
                .unwrap();
        // Noise so the image does not compress to nothing.
        let mut seed = 12345u32;
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let v = (seed >> 16) as u8;
                pixbuf.put_pixel(x as u32, y as u32, v, v / 2, 255 - v, 255);
            }
        }
        pixbuf.save_to_bufferv("png", &[]).unwrap()
    }

    #[test]
    fn probes_headers() {
        assert_eq!(probe(&png(3, 2)), Some((Format::Png, 3, 2)));
        let gif = b"GIF89a\x02\x00\x05\x00\x00\x00\x00";
        assert_eq!(probe(gif), Some((Format::Gif, 2, 5)));
        assert_eq!(probe(b"not an image"), None);
        assert_eq!(probe(b"\x89PNG\r\n\x1a\n"), None);
    }

    #[test]
    fn probes_jpeg_size() {
        let pixbuf = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, 17, 9).unwrap();
        pixbuf.fill(0x336699ff);
        let jpeg = pixbuf.save_to_bufferv("jpeg", &[]).unwrap();
        assert_eq!(probe(&jpeg), Some((Format::Jpeg, 17, 9)));
    }

    #[test]
    fn refuses_huge_dimensions_before_decoding() {
        // A valid PNG header claiming 100000×100000 pixels.
        let mut bomb = png(1, 1);
        bomb[16..20].copy_from_slice(&100_000u32.to_be_bytes());
        bomb[20..24].copy_from_slice(&100_000u32.to_be_bytes());
        assert!(texture(&bomb).is_none());
        assert!(!acceptable(100_000, 100_000));
        assert!(!acceptable(0, 10));
        assert!(acceptable(1920, 1080));
    }

    #[test]
    fn small_images_are_sent_unchanged() {
        let bytes = png(8, 8);
        let html = image_html(&bytes, Some(100_000)).unwrap();
        assert!(html.starts_with("<img src=\"data:image/png;base64,"));
        let b64 = html.trim_start_matches("<img src=\"data:image/png;base64,");
        let b64 = b64.trim_end_matches("\"/>");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(b64)
                .unwrap(),
            bytes
        );
    }

    #[test]
    fn large_images_are_reencoded_to_fit() {
        let bytes = png(600, 400);
        let budget = 30_000;
        assert!(bytes.len() > budget);
        let html = image_html(&bytes, Some(budget)).unwrap();
        assert!(html.len() <= budget);
        assert!(html.starts_with("<img src=\"data:image/jpeg;base64,"));
    }

    #[test]
    fn impossible_budgets_fail() {
        assert_eq!(
            image_html(&png(64, 64), Some(100)),
            Err(PrepareError::TooLarge)
        );
        assert_eq!(
            image_html(b"garbage", Some(100_000)),
            Err(PrepareError::Unsupported)
        );
    }
}
