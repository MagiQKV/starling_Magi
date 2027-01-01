use super::sprite_split;

/// CPU texture uploads prepared by the resource worker. Consumed by renderer
/// construction so the temporary mip chains are released after GPU upload.
pub struct PreparedTextures {
    pub(super) sprites: Vec<(Vec<u8>, u32)>,
    /// The sprite layers per array `sprites` is cut by.
    pub(super) split: u32,
    pub(super) forcefield: (Vec<u8>, u32),
    /// The LabPBR maps' mip chains (normals, specular), their levels, layers and size.
    pub(super) pbr: Option<(Vec<u8>, Vec<u8>, u32, u32, u32)>,
}

fn mip_chain_bytes(size: u32) -> usize {
    let mut total = 0usize;
    let mut side = size as usize;
    while side > 0 {
        total += side * side * 4;
        if side == 1 {
            break;
        }
        side /= 2;
    }
    total
}

fn box_mip_chain_layer(layer: &[u8], size: u32, out: &mut Vec<u8>) {
    let mut prev_start = out.len();
    out.extend_from_slice(layer);
    let mut side = size as usize;
    while side > 1 {
        let half = side / 2;
        let next_start = out.len();
        let next_bytes = half * half * 4;
        out.resize(next_start + next_bytes, 0);
        let (before, dst) = out.split_at_mut(next_start);
        let src = &before[prev_start..];
        let row_bytes = side * 4;
        for y in 0..half {
            let r0 = (2 * y) * row_bytes;
            let r1 = r0 + row_bytes;
            let dst_row = y * half * 4;
            for x in 0..half {
                let s00 = r0 + (2 * x) * 4;
                let s01 = s00 + 4;
                let s10 = r1 + (2 * x) * 4;
                let s11 = s10 + 4;
                let d = dst_row + x * 4;
                for c in 0..4 {
                    dst[d + c] = ((u32::from(src[s00 + c])
                        + u32::from(src[s01 + c])
                        + u32::from(src[s10 + c])
                        + u32::from(src[s11 + c])
                        + 2)
                        / 4) as u8;
                }
            }
        }
        prev_start = next_start;
        side = half;
    }
}

/// Every level of `layers` square RGBA layers of `size`, each the mean of four texels of the
/// one above, layer major: the LabPBR maps' mips (their channels are data, not colour).
pub(super) fn box_mip_chain(pixels: &[u8], size: u32, layers: u32) -> Vec<u8> {
    let layer_bytes = (size * size * 4) as usize;
    let mut out = Vec::with_capacity(mip_chain_bytes(size) * layers as usize);
    for layer in pixels.chunks_exact(layer_bytes).take(layers as usize) {
        box_mip_chain_layer(layer, size, &mut out);
    }
    out
}

/// Box mip chain for one square LabPBR map resampled from edge `from` to `size`, using whole-texel expansion above `from` on the power-of-two upscale path.
pub(super) fn box_mip_chain_from(pixels: &[u8], from: u32, size: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(mip_chain_bytes(size));
    if from == size {
        box_mip_chain_layer(pixels, size, &mut out);
        return out;
    }
    if from < size && from.is_power_of_two() && size.is_power_of_two() {
        let mut side = size;
        while side > from {
            crate::sprites::resample_into(pixels, from, side, &mut out);
            side /= 2;
        }
        box_mip_chain_layer(pixels, from, &mut out);
        return out;
    }
    let top = crate::sprites::resample(pixels, from, size);
    box_mip_chain_layer(&top, size, &mut out);
    out
}

impl PreparedTextures {
    pub fn new(
        pixels: &[u8],
        size: u32,
        layers: u32,
        settings: &[crate::mipmap::Settings],
        forcefield: (&[u8], u32),
    ) -> Self {
        Self::with_split(pixels, size, layers, settings, forcefield, sprite_split())
    }

    pub(crate) fn with_split(
        pixels: &[u8],
        size: u32,
        layers: u32,
        settings: &[crate::mipmap::Settings],
        forcefield: (&[u8], u32),
        split: u32,
    ) -> Self {
        let layer_bytes = (size * size * 4) as usize;
        Self {
            sprites: (0..layers.div_ceil(split).max(1))
                .map(|array| {
                    let first = array * split;
                    let count = layers.saturating_sub(first).clamp(1, split);
                    let start = (first as usize * layer_bytes).min(pixels.len());
                    mip_chain(&pixels[start..], size, settings, first, count)
                })
                .collect(),
            split,
            forcefield: mip_chain(forcefield.0, forcefield.1, &[], 0, 1),
            pbr: None,
        }
    }

    /// With the resource packs' LabPBR `normals` and `specular` maps (`layers` layers of
    /// `size`, as `RenderAssets` holds them; nothing when empty).
    pub fn with_pbr(mut self, normals: &[u8], specular: &[u8], size: u32, layers: u32) -> Self {
        if !normals.is_empty() {
            self.pbr = Some((
                box_mip_chain(normals, size, layers),
                box_mip_chain(specular, size, layers),
                size.trailing_zeros() + 1,
                layers,
                size,
            ));
        }
        self
    }

    /// The same mip chains cut by `split` layers per array: chains made before
    /// the adapter was known, for a GPU with fewer layers per array.
    pub(crate) fn resplit(mut self, layers: u32, split: u32) -> Self {
        if self.split == split || layers <= split.min(self.split) {
            self.split = split;
            return self;
        }
        let levels = self.sprites[0].1;
        let all: Vec<u8> = self
            .sprites
            .drain(..)
            .flat_map(|(bytes, _)| bytes)
            .collect();
        // Every layer's mip levels are contiguous (layer major).
        let layer_bytes = all.len() / layers as usize;
        self.sprites = all
            .chunks(layer_bytes * split as usize)
            .map(|chunk| (chunk.to_vec(), levels))
            .collect();
        self.split = split;
        self
    }
}

pub(super) fn mip_chain(
    pixels: &[u8],
    size: u32,
    settings: &[crate::mipmap::Settings],
    first: u32,
    layers: u32,
) -> (Vec<u8>, u32) {
    let levels = size.trailing_zeros() + 1;
    let layer_bytes = (size * size * 4) as usize;
    // Exactly the chain's size: cached animation frames count their capacity.
    let chain_bytes: usize = (0..levels).map(|l| layer_bytes >> (2 * l)).sum();
    let mut out = Vec::with_capacity(chain_bytes * layers as usize);
    // Every layer makes its own mips from its own pixels, and a pack's array holds
    // thousands of them: the layers run on every thread, in chunks so a worker
    // allocates one chain per chunk rather than one per layer. The chunks are
    // appended in order, so the chain stays layer major.
    const LAYERS_PER_CHUNK: u32 = 16;
    let chunks: Vec<(u32, u32)> = (0..layers)
        .step_by(LAYERS_PER_CHUNK as usize)
        .map(|start| (start, (layers - start).min(LAYERS_PER_CHUNK)))
        .collect();
    let parts = crate::par::par_map(&chunks, |&(start, count)| {
        mip_chain_layers(
            &pixels[start as usize * layer_bytes..],
            size,
            settings,
            first + start,
            count,
            levels - 1,
            layer_bytes,
        )
    });
    for part in parts {
        out.extend_from_slice(&part);
    }
    debug_assert_eq!(out.len(), chain_bytes * layers as usize);
    (out, levels)
}

/// The mip chain of `layers` layers from `pixels` that start at layer `first`:
/// `layers`' base levels followed by their reductions, layer major.
fn mip_chain_layers(
    pixels: &[u8],
    size: u32,
    settings: &[crate::mipmap::Settings],
    first: u32,
    layers: u32,
    levels: u32,
    layer_bytes: usize,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        (0..=levels).map(|l| layer_bytes >> (2 * l)).sum::<usize>() * layers as usize,
    );
    for layer in 0..layers as usize {
        let base = crate::mipmap::Image {
            width: size,
            height: size,
            pixels: pixels[layer * layer_bytes..(layer + 1) * layer_bytes]
                .as_chunks::<4>()
                .0
                .to_vec(),
        };
        let s = settings
            .get(first as usize + layer)
            .copied()
            .unwrap_or_default();
        let has_transparent = s.has_transparent || base.pixels.iter().any(|p| p[3] == 0);
        for image in crate::mipmap::generate(
            base,
            levels,
            crate::mipmap::Settings {
                has_transparent,
                ..s
            },
        ) {
            out.extend(image.pixels.iter().flatten());
        }
    }
    out
}
