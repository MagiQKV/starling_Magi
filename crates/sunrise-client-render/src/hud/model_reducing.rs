//! Resolution fallback for model textures that exceed the shared HUD atlas.
use super::{
    HashMap, HashSet, HudAtlas, PackedImage, ResourceSource, Result, bitmap_font_textures,
};

/// Only model atlas sprites may lose resolution. Font sheets can also be
/// model textures, so protect both their file names and renamed sources.
pub(super) fn reducible_model_sprites(
    root: &ResourceSource,
    images: &[PackedImage],
    bordered: &HashSet<String>,
) -> HashSet<String> {
    use crate::atlas_sources::{self, SpriteOrigin};
    let fonts: HashSet<_> = bitmap_font_textures(root).into_iter().collect();
    let protected = |name: &str| {
        let path = name.split_once(':').map_or(name, |(_, path)| path);
        path.starts_with("gui/")
            || path.starts_with("font/")
            || fonts.contains(&atlas_sources::texture_resource(name, "textures"))
    };
    let mut models: HashSet<String> = images
        .iter()
        .filter(|(name, ..)| name.starts_with("item/") || name.starts_with("block/"))
        .map(|(name, ..)| name.clone())
        .collect();
    let mut protected_aliases = HashSet::new();
    let materials = atlas_sources::Materials::new(root);
    for atlas in ["minecraft:blocks", "minecraft:items"] {
        for (id, origin) in materials.listing().sprites(atlas) {
            let name = id.strip_prefix("minecraft:").unwrap_or(id).to_owned();
            if let SpriteOrigin::File(texture) = origin {
                if protected(texture) {
                    protected_aliases.insert(name);
                } else {
                    models.insert(name);
                }
            }
        }
    }
    models.retain(|name| {
        !bordered.contains(name) && !protected(name) && !protected_aliases.contains(name)
    });
    models
}

impl HudAtlas {
    /// `layout`, but when the images are more than `max` holds, without the `extras`, one set
    /// at a time in their order (the mod fluids' camera overlays, then the packs' Custom Item
    /// Textures), each named in the log: they are left out, not the packs. A set is left out
    /// only while the images still don't fit, so a mod's overlays never cost a pack its
    /// textures when leaving them out is enough.
    pub(super) fn layout_leaving_out(
        images: &mut Vec<PackedImage>,
        animated: &mut Vec<String>,
        extras: &[(&HashSet<String>, &str)],
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        let mut layout = Self::layout(images, max);
        for (extra, what) in extras {
            let Err(e) = &layout else {
                break;
            };
            if extra.is_empty() {
                continue;
            }
            log::warn!("left out the {what}: {e}");
            images.retain(|i| !extra.contains(&i.0));
            animated.retain(|n| !extra.contains(n));
            layout = Self::layout(images, max);
        }
        layout
    }
    /// Last resort for a pack that exceeds the shared atlas: halve model
    /// textures until they fit, retaining their logical GUI sizes. Never
    /// shrink run-time slots (empty pixels), or below the vanilla 16 texels.
    #[cfg(test)]
    pub(super) fn layout_reducing_models(
        images: &mut [PackedImage],
        gui_sizes: &mut HashMap<String, (u32, u32)>,
        models: &HashSet<String>,
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        Self::layout_reducing_models_with_borders(images, gui_sizes, models, &HashSet::new(), max)
    }
    pub(super) fn layout_reducing_models_with_borders(
        images: &mut [PackedImage],
        gui_sizes: &mut HashMap<String, (u32, u32)>,
        models: &HashSet<String>,
        clamp_bordered: &HashSet<String>,
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        loop {
            let error = match Self::layout(images, max) {
                Ok(layout) => return Ok(layout),
                Err(error) => error,
            };
            let mut changed = false;
            for (name, w, h, pixels) in images.iter_mut() {
                if !models.contains(name) || pixels.is_empty() {
                    continue;
                }
                let bordered = clamp_bordered.contains(name);
                let (iw, ih, inner) = if bordered {
                    if *w <= 18 && *h <= 18 {
                        continue;
                    }
                    super::strip_border(*w, *h, pixels)
                } else {
                    if *w <= 16 && *h <= 16 {
                        continue;
                    }
                    (*w, *h, std::mem::take(pixels))
                };
                let (nw, nh) = ((iw / 2).max(iw.min(16)), (ih / 2).max(ih.min(16)));
                let mut scaled = Vec::with_capacity((nw * nh * 4) as usize);
                for y in 0..nh {
                    for x in 0..nw {
                        let at = (((y * ih / nh) * iw + x * iw / nw) * 4) as usize;
                        scaled.extend_from_slice(&inner[at..at + 4]);
                    }
                }
                gui_sizes.entry(name.clone()).or_insert((iw, ih));
                if bordered {
                    *pixels = super::clamp_border_pixels(&scaled, nw, nh);
                    (*w, *h) = (nw + 2, nh + 2);
                } else {
                    *pixels = scaled;
                    (*w, *h) = (nw, nh);
                }
                changed = true;
            }
            if !changed {
                return Err(error);
            }
            images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
        }
    }
}
