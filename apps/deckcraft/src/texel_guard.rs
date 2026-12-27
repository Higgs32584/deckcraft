//! Texture uploads that Intel Iris Xe's DirectX 12 driver writes in full (#1690).
//!
//! That driver can skip the blocks of a new texture whose texels are all one value it can store as a
//! "cleared" block. The skipped blocks then show whatever the memory held before: a white slide
//! turned grey except in the 8 × 4 pixel blocks its text and outlines touch. wgpu-hal has a
//! workaround for this GPU, but creates the texture without zeroed memory, which brings the fault
//! back (gfx-rs/wgpu#10651). Until that is fixed there, no such texel is uploaded: clear and white
//! texels gain or lose one step of alpha. White still blends to white; stacked clear texels darken
//! what is behind them by a few steps out of 255.

use std::sync::Arc;

use eframe::egui_wgpu::wgpu::{AdapterInfo, Backend};
use egui::{Color32, ImageData, TextureId, TexturesDelta};

/// Turns the guard on (`1`) or off (`0`) whatever the GPU, to compare the two.
const OVERRIDE: &str = "DECKCRAFT_TEXEL_GUARD";

/// What a clear texel is uploaded as.
const NEAR_CLEAR: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 1);
/// What a white texel is uploaded as. Colours are premultiplied, so over any backdrop this still
/// adds up to full white.
const NEAR_WHITE: Color32 = Color32::from_rgba_premultiplied(255, 255, 255, 254);

/// Whether textures need the guard on this GPU, given the value of [`OVERRIDE`].
fn affected(backend: Backend, name: &str, choice: Option<&str>) -> bool {
    match choice {
        Some("1") => true,
        Some("0") => false,
        // The same name wgpu-hal's own workaround looks for.
        _ => backend == Backend::Dx12 && name.contains("Iris(R) Xe"),
    }
}

/// Replaces the texels the driver may skip in every upload of `delta`.
fn guard(delta: &mut TexturesDelta) {
    for (id, images) in &mut delta.set {
        // Solid shapes are painted with the font atlas's white texel, so changing it would make
        // every one of them slightly see-through.
        let white = *id != TextureId::default();
        let replacement = |texel: Color32| match texel {
            Color32::TRANSPARENT => Some(NEAR_CLEAR),
            Color32::WHITE if white => Some(NEAR_WHITE),
            _ => None,
        };
        for image in images {
            let ImageData::Color(pixels) = &mut image.image;
            // The image may be shared, and is copied only when something in it changes.
            if pixels.pixels.iter().any(|texel| replacement(*texel).is_some()) {
                for texel in &mut Arc::make_mut(pixels).pixels {
                    *texel = replacement(*texel).unwrap_or(*texel);
                }
            }
        }
    }
}

struct TexelGuard;

impl egui::Plugin for TexelGuard {
    fn debug_name(&self) -> &'static str {
        "deckcraft-texel-guard"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        guard(&mut output.textures_delta);
    }
}

/// Guards every texture `ctx` uploads from now on, if `adapter` needs it.
pub fn install(ctx: &egui::Context, adapter: &AdapterInfo) {
    if affected(adapter.backend, &adapter.name, std::env::var(OVERRIDE).ok().as_deref()) {
        log::info!("graphics: texel guard on for {:?} (driver {:?}, #1690)", adapter.name, adapter.driver_info);
        ctx.add_plugin(TexelGuard);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{ColorImage, TextureOptions};

    #[test]
    fn only_iris_xe_on_directx_12_is_guarded_unless_overridden() {
        let xe = "Intel(R) Iris(R) Xe Graphics";
        assert!(affected(Backend::Dx12, xe, None));
        assert!(!affected(Backend::Vulkan, xe, None));
        assert!(!affected(Backend::Dx12, "NVIDIA GeForce RTX 3060", None));
        assert!(!affected(Backend::Dx12, xe, Some("0")));
        assert!(affected(Backend::Vulkan, "llvmpipe", Some("1")));
    }

    /// Through the plugin and a real context, as the window's uploads go.
    #[test]
    fn uploads_keep_their_look_without_a_texel_the_driver_may_skip() {
        let ctx = egui::Context::default();
        ctx.add_plugin(TexelGuard);
        let drawn = [Color32::TRANSPARENT, Color32::WHITE, Color32::BLACK, Color32::from_gray(200)];
        let texture = ctx.load_texture("slide", ColorImage::new([4, 1], drawn.to_vec()), TextureOptions::LINEAR);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        let uploaded = |id: TextureId| -> Vec<Color32> {
            output.textures_delta.set[&id]
                .iter()
                .flat_map(|delta| {
                    let ImageData::Color(image) = &delta.image;
                    image.pixels.clone()
                })
                .collect()
        };

        let sent = uploaded(texture.id());
        assert!(!sent.contains(&Color32::TRANSPARENT) && !sent.contains(&Color32::WHITE), "{sent:?}");
        for backdrop in [Color32::BLACK, Color32::WHITE, Color32::from_rgb(58, 239, 204)] {
            for (before, after) in drawn.iter().zip(&sent) {
                let (before, after) = (backdrop.blend(*before), backdrop.blend(*after));
                let off = before.to_array().iter().zip(after.to_array()).map(|(a, b)| a.abs_diff(b)).max();
                assert!(off <= Some(1), "{before:?} became {after:?} over {backdrop:?}");
            }
        }
        // The atlas's white texel fills solid shapes.
        assert!(uploaded(TextureId::default()).contains(&Color32::WHITE));
        output.textures_delta.clear();
    }
}
