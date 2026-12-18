//! Image helpers: base64 keys, PNG decode/encode and the demo image attachment.

use super::*;

/// A stable cache key for image bytes shown in the transcript.
pub(super) fn image_key(media_type: &str, data: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    media_type.hash(&mut hasher);
    data.hash(&mut hasher);
    hasher.finish()
}

/// Decode an image file to RGBA for thumbnails/clipboard copy.
pub(super) fn decode_image_rgba(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    Some((
        image.width() as usize,
        image.height() as usize,
        image.into_raw(),
    ))
}

/// A small generated gradient for the demo harness (no clipboard/file needed).
pub(super) fn demo_image_attachment() -> ImageAttachment {
    let (width, height) = (160usize, 100usize);
    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let fx = x as f32 / width as f32;
            let fy = y as f32 / height as f32;
            let band = if (y / 12) % 2 == 0 { 18.0 } else { 0.0 };
            rgba.extend_from_slice(&[
                (150.0 + 60.0 * fx + band) as u8,
                (80.0 + 50.0 * fy + band * 0.4) as u8,
                (60.0 + 35.0 * (1.0 - fx) + band * 0.2) as u8,
                255,
            ]);
        }
    }
    let data = encode_png_base64(width, height, &rgba).unwrap_or_default();
    ImageAttachment {
        label: "image.png".into(),
        media_type: "image/png".into(),
        data,
        width,
        height,
        rgba,
        texture: None,
    }
}

pub(super) fn encode_png_base64(width: usize, height: usize, rgba: &[u8]) -> Option<String> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(
            rgba,
            width as u32,
            height as u32,
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(bytes))
}
