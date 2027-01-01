//! Starling's part of atlas_pack.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

/// Average the source footprint around each destination texel. Its edges line up with
/// the original sprite, including odd sizes. Weight colors by alpha so invisible texels
/// don't darken a visible outline or icon.
#[cfg(any(target_os = "android", test))]
fn half_ui((name, w, h, pixels): &PackedImage) -> PackedImage {
    let (width, height) = (w.div_ceil(2), h.div_ceil(2));
    let mut reduced = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let (top, bottom) = (y * h, (y + 1) * h);
        for x in 0..width {
            let (left, right) = (x * w, (x + 1) * w);
            let mut sum = [0_u64; 4];
            for sy in top / height..bottom.div_ceil(height) {
                let cover_y = bottom.min((sy + 1) * height) - top.max(sy * height);
                for sx in left / width..right.div_ceil(width) {
                    let cover_x = right.min((sx + 1) * width) - left.max(sx * width);
                    let index = ((sy * w + sx) * 4) as usize;
                    let alpha =
                        u64::from(cover_x) * u64::from(cover_y) * u64::from(pixels[index + 3]);
                    for (channel, total) in sum[..3].iter_mut().enumerate() {
                        *total += alpha * u64::from(pixels[index + channel]);
                    }
                    sum[3] += alpha;
                }
            }
            let total = u64::from(*w) * u64::from(*h);
            let [r, g, b, alpha] = sum;
            let color = [r, g, b].map(|c| ((c + alpha / 2) / alpha.max(1)) as u8);
            reduced.extend([
                color[0],
                color[1],
                color[2],
                ((alpha + total / 2) / total) as u8,
            ]);
        }
    }
    (name.clone(), width, height, reduced)
}

/// The texels `pad_sprite_borders` adds to a sprite's width and height before the atlas is laid
/// out (its call passes no limit): one a side for a sprite with pixels that is blurred or
/// clamp-padded, which is every one but the fonts, and none for a run-time slot (no pixels yet).
/// What measures the atlas ahead of the padding counts these, or what it finds to fit no longer
/// does once they are added.
#[cfg(any(target_os = "android", test))]
fn padded_border((name, w, h, rgba): &PackedImage, flags: &HashMap<String, TextureFlags>) -> u32 {
    if rgba.is_empty() || *w == 0 || *h == 0 {
        return 0;
    }
    if flags.get(name).is_some_and(|flag| flag.blur) || should_clamp_pad(name) {
        2
    } else {
        0
    }
}

impl HudAtlas {
    /// Pack against a skyline so space below shorter neighbours stays usable.
    /// Pixel UI must not be reduced merely because tall shelves leave gaps.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn mobile_layout(
        images: &[PackedImage],
        maximum: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        let width = maximum.min(4096);
        // [x, occupied height, segment width]. Segments cover the complete width.
        let mut skyline = vec![[0u32, 0, width]];
        let mut placements = Vec::with_capacity(images.len());
        let mut bottom = 0;
        for (_, w, h, _) in images {
            let (rw, rh) = (w + 1, h + 1);
            let mut best: Option<(u32, u32, usize, u32)> = None;
            for (i, node) in skyline.iter().enumerate() {
                let x = node[0];
                if x + rw > width {
                    continue;
                }
                let (mut left, mut y, mut j) = (rw, 0, i);
                while left > 0 {
                    y = y.max(skyline[j][1]);
                    left = left.saturating_sub(skyline[j][2]);
                    j += 1;
                }
                let candidate = (y + rh, x, i, y);
                if best.is_none_or(|previous| candidate < previous) {
                    best = Some(candidate);
                }
            }
            let Some((top, x, index, y)) = best else {
                return Err("A GUI texture exceeds the mobile atlas width".into());
            };
            if top + GLYPH_ROWS > maximum {
                return Err(format!(
                    "GUI atlas needs {} rows; adapter permits {maximum}",
                    top + GLYPH_ROWS
                )
                .into());
            }
            placements.push((x, y));
            bottom = bottom.max(top);
            let end = x + rw;
            skyline.insert(index, [x, top, rw]);
            let j = index + 1;
            while j < skyline.len() && skyline[j][0] < end {
                let covered = end - skyline[j][0];
                if covered < skyline[j][2] {
                    skyline[j][0] += covered;
                    skyline[j][2] -= covered;
                    break;
                }
                skyline.remove(j);
            }
            let mut j = 0;
            while j + 1 < skyline.len() {
                if skyline[j][1] == skyline[j + 1][1] {
                    skyline[j][2] += skyline[j + 1][2];
                    skyline.remove(j + 1);
                } else {
                    j += 1;
                }
            }
        }
        Ok((width, placements, bottom))
    }

    /// When the static sprites don't fit a small adapter's atlas as they are, the map slots
    /// (`sunrise/map*`) leave it for their own pages (gfx/map_pages.rs) before any sprite is
    /// reduced: true when they left. Not with labPBR maps, which page the atlas itself, nor once
    /// a page could not be allocated (`fallback_to_shared_map_atlas`).
    #[cfg(target_os = "android")]
    pub(crate) fn separate_map_pages(
        images: &mut Vec<PackedImage>,
        flags: &HashMap<String, TextureFlags>,
        limit: u32,
    ) -> bool {
        if !(MAP_PAGE_SIDE..=4096).contains(&limit)
            || !map_pages_available()
            || crate::sprites::labpbr_maps()
        {
            return false;
        }
        let mut sizes: Vec<PackedImage> = images
            .iter()
            .map(|image| {
                let border = padded_border(image, flags);
                (
                    String::new(),
                    image.1 + border,
                    image.2 + border,
                    Vec::new(),
                )
            })
            .collect();
        sizes.sort_by_key(|(_, w, h, _)| std::cmp::Reverse((*h, *w)));
        if Self::mobile_layout(&sizes, limit).is_ok() {
            return false;
        }
        images.retain(|(name, ..)| !name.starts_with("sunrise/map"));
        log::info!("GUI atlas: using separate map pages before reducing sprites");
        true
    }

    /// Fit static sprites to a small adapter. Decorative pictures give up detail first,
    /// then world textures, interface sprites and oversized button art.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn fit_mobile_atlas(
        images: &mut [PackedImage],
        full_sizes: &mut HashMap<String, (u32, u32)>,
        gui_sizes: &HashMap<String, (u32, u32)>,
        flags: &HashMap<String, TextureFlags>,
        limit: u32,
    ) -> Result<()> {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        enum Priority {
            Decoration,
            World,
            Interface,
            Controls,
        }

        let shrink_rank = |(name, w, h, rgba): &PackedImage| {
            let path = name.split_once(':').map_or(name.as_str(), |(_, path)| path);
            let side = (*w).max(*h);
            // The two standard skin layouts use at most 64×64 texels. The slots for
            // runtime patches keep their own pixel coordinates.
            if path.contains("font/")
                || name.starts_with("sunrise/")
                || (path.starts_with("entity/player/") && side <= 64)
                || side <= SMALLEST_SHRUNK_SIDE
                || rgba.len() < (*w as usize * *h as usize * 4)
            {
                return None;
            }
            let button_background =
                path.strip_prefix("gui/sprites/widget/")
                    .is_some_and(|widget| {
                        widget.starts_with("button") || widget.starts_with("realms_button")
                    });
            let touch = path.starts_with("gui/bedrock/")
                || path.starts_with("gui/sprites/touch/")
                || path.starts_with("android-controls/");
            // Only remove a level of detail if the button still has at least its GUI size.
            // Smaller pack replacements and standard touch sheets are already pixel art.
            let (gui_w, gui_h) = gui_sizes.get(name).copied().unwrap_or((*w, *h));
            if (button_background && (w.div_ceil(2) < gui_w || h.div_ceil(2) < gui_h))
                || (touch && side <= 256)
            {
                return None;
            }
            let decoration = path.starts_with("gui/advancements/backgrounds/")
                || matches!(
                    path,
                    "gui/title/mojangstudios"
                        | "gui/title/minceraft"
                        | "gui/realms/adventure"
                        | "gui/realms/experience"
                        | "gui/realms/inspiration"
                        | "gui/realms/new_world"
                        | "gui/realms/survival_spawn"
                        | "gui/realms/upload"
                );
            let priority = if button_background || touch {
                Priority::Controls
            } else if decoration {
                if side <= 128 {
                    return None;
                }
                Priority::Decoration
            } else if path.starts_with("gui/") || path.starts_with("ui/") {
                Priority::Interface
            } else {
                Priority::World
            };
            Some((priority, std::cmp::Reverse(side)))
        };
        let pack = |dimensions: &[PackedImage]| {
            let mut sorted = dimensions.to_vec();
            sorted.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
            Self::layout(&sorted, limit)
        };
        // The border every sprite but the fonts gets once this has fit them, not only the blurred
        // ones': counting the blurred alone, the default resources fit a GE8322's 4096 here by a
        // few rows and then needed 4098 with their borders, and the menus never loaded (#1343).
        let borders: Vec<_> = images
            .iter()
            .map(|image| padded_border(image, flags))
            .collect();
        let mut dimensions: Vec<PackedImage> = images
            .iter()
            .zip(&borders)
            .map(|((_, w, h, _), border)| (String::new(), w + border, h + border, Vec::new()))
            .collect();
        let Err(mut error) = pack(&dimensions) else {
            return Ok(());
        };
        loop {
            // Repack after reducing one size group. Small sprites can keep all their
            // texels when making room in a few large sprites is enough.
            let Some(rank @ (priority, std::cmp::Reverse(side))) =
                images.iter().filter_map(shrink_rank).min()
            else {
                return Err(error);
            };
            let mut group: Vec<_> = images
                .iter()
                .enumerate()
                .filter_map(|(index, image)| (shrink_rank(image) == Some(rank)).then_some(index))
                .collect();
            group.sort_by_key(|&index| {
                let (_, w, h, _) = &images[index];
                std::cmp::Reverse(u64::from(*w) * u64::from(*h))
            });
            let set_trial = |dimensions: &mut [PackedImage], count| {
                for (index, &sprite) in group.iter().enumerate() {
                    let (_, w, h, _) = &images[sprite];
                    let divisor = if index < count { 2 } else { 1 };
                    dimensions[sprite].1 = w.div_ceil(divisor) + borders[sprite];
                    dimensions[sprite].2 = h.div_ceil(divisor) + borders[sprite];
                }
            };
            let mut count = group.len();
            set_trial(&mut dimensions, count);
            let remaining = pack(&dimensions).err();
            if remaining.is_none() {
                // Keep a known fit while trying smaller prefixes of this size group.
                let mut failed = 0;
                while count - failed > 1 {
                    let middle = failed + (count - failed) / 2;
                    set_trial(&mut dimensions, middle);
                    if pack(&dimensions).is_ok() {
                        count = middle;
                    } else {
                        failed = middle;
                    }
                }
            }
            for &index in &group[..count] {
                let image = &mut images[index];
                full_sizes
                    .entry(image.0.clone())
                    .or_insert((image.1, image.2));
                *image = match priority {
                    Priority::World => halved(image),
                    _ => half_ui(image),
                };
            }
            let category = match priority {
                Priority::Decoration => "decorative",
                Priority::World => "non-UI",
                Priority::Interface => "interface",
                Priority::Controls => "controls and button backgrounds",
            };
            log::info!(
                "Reduced {count} {category} atlas sprites with a {side}px side to fit the adapter's {limit}px texture limit"
            );
            let Some(next_error) = remaining else {
                return Ok(());
            };
            error = next_error;
        }
    }

    /// `layout_leaving_out`, but when the images still don't fit (a small GPU: the PowerVR GE8320
    /// takes 4096x4096 and the default resources need 4096x5120), with the largest at half size,
    /// then the largest of what is left, until they do. A sprite's `Rect` keeps its size in
    /// `full_sizes` and draws the same, with fewer texels. What is written or read by the texel
    /// keeps its size: the run-time slots, the fonts, and the sprites with a wrapped border.
    pub(crate) fn layout_within(
        images: &mut Vec<PackedImage>,
        animated: &mut Vec<String>,
        extras: &[(&HashSet<String>, &str)],
        bordered: &HashSet<String>,
        max: u32,
        full_sizes: &mut HashMap<String, (u32, u32)>,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        let shrinks = |name: &str| {
            !name.starts_with("sunrise/")
                && !name.contains("font/")
                && name != MISSING_SPRITE
                && !bordered.contains(name)
        };
        loop {
            let error = match Self::layout_leaving_out(images, animated, extras, max) {
                Ok(layout) => return Ok(layout),
                Err(error) => error,
            };
            let largest = |gui: bool| {
                images
                    .iter()
                    .filter(|i| shrinks(&i.0) && i.0.contains("gui/") == gui)
                    .map(|i| i.1.max(i.2))
                    .max()
                    .unwrap_or(0)
            };
            // The interface last, once the rest is down to this: the logo shows it the most.
            let world = largest(false);
            let world_first = world > INTERFACE_WAITS_FOR_SIDE;
            let side = if world_first {
                world
            } else {
                world.max(largest(true))
            };
            if side < SMALLEST_SHRUNK_SIDE {
                return Err(error);
            }
            for image in images.iter_mut() {
                if shrinks(&image.0)
                    && image.1.max(image.2) == side
                    && !(world_first && image.0.contains("gui/"))
                {
                    full_sizes
                        .entry(image.0.clone())
                        .or_insert((image.1, image.2));
                    *image = halved(image);
                }
            }
            images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
            log::warn!("the atlas does not fit {max}x{max}: {side} px textures at half size");
        }
    }
}
