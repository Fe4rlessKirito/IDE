//! Embedded illustrations for the agent setup wizard.
//!
//! The PNGs live in `crates/ide-gui/assets/onboarding/` and are decoded lazily
//! on first use, then cached as textures. If decoding ever fails the caller
//! falls back to the procedural vector illustrations.

use egui::{ColorImage, Context, TextureHandle, TextureOptions};

/// Step order matches the wizard: code map, tools & MCP, conversation memory.
const ASSETS: [&[u8]; 3] = [
    include_bytes!("../assets/onboarding/code-map.png"),
    include_bytes!("../assets/onboarding/tools.png"),
    include_bytes!("../assets/onboarding/memory.png"),
];

#[derive(Default)]
pub struct OnboardingArt {
    textures: [Option<TextureHandle>; 3],
}

impl OnboardingArt {
    /// The texture for a wizard step, decoding and uploading it on first use.
    pub fn texture(&mut self, ctx: &Context, step: usize) -> Option<TextureHandle> {
        let index = step.min(2);
        if self.textures[index].is_none() {
            let decoded =
                image::load_from_memory_with_format(ASSETS[index], image::ImageFormat::Png)
                    .ok()?
                    .to_rgba8();
            let size = [decoded.width() as usize, decoded.height() as usize];
            let color = ColorImage::from_rgba_unmultiplied(size, decoded.as_raw());
            self.textures[index] = Some(ctx.load_texture(
                format!("onboarding-art-{index}"),
                color,
                TextureOptions::LINEAR,
            ));
        }
        self.textures[index].clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_illustrations_decode() {
        for (index, bytes) in ASSETS.iter().enumerate() {
            let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
                .unwrap_or_else(|err| panic!("asset {index} failed to decode: {err}"));
            assert!(image.width() > 0 && image.height() > 0);
            assert_eq!(
                image.width() as f32 / image.height() as f32,
                16.0 / 9.0,
                "illustration {index} should be 16:9"
            );
        }
    }

    #[test]
    fn textures_upload_for_every_step() {
        let ctx = Context::default();
        let mut art = OnboardingArt::default();
        for step in 0..3 {
            let texture = art.texture(&ctx, step).expect("texture loads");
            assert!(texture.size()[0] > 0);
        }
    }
}
