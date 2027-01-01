//! Shared GUI widgets drawn as HUD quads: nine-slice sprites (gui.scaling
//! metadata), buttons, sliders, tiled menu backgrounds, separators and the
//! EditBox text field with vanilla cursor, selection and scrolling.
use crate::{
    hud::{GuiSprite, HudAtlas, HudBatch, Rect, rgba},
    text::Text,
};
use mod_api::ButtonSprites;
use serde_json::value::RawValue;
use std::{collections::HashMap, time::Instant};
use sunrise_assets::resource_source::ResourceSource;
#[path = "ui/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;

/// `GuiSpriteScaling.NineSlice`: the sprite's size in GUI pixels, whatever
/// its texture's resolution, its borders (left, top, right, bottom) in the
/// same units, and whether the edges and centre stretch rather than tile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NineSlice {
    pub width: u32,
    pub height: u32,
    pub border: [u32; 4],
    pub stretch_inner: bool,
}
/// `GuiSpriteScaling` other than `Stretch`, which a sprite without `gui.scaling` metadata has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scaling {
    /// `GuiSpriteScaling.Tile`: the whole sprite repeated at `width` x `height` GUI pixels.
    Tile {
        width: u32,
        height: u32,
    },
    NineSlice(NineSlice),
}
/// What a GUI sprite's `.png.mcmeta` leaves `GuiGraphicsExtractor.blitSprite`, when it isn't a stretch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpriteMetadata {
    Scaled(Scaling),
    /// `SpriteResourceLoader` drops a sprite whose metadata doesn't decode: it draws as the missing sprite.
    Rejected,
}

type JsonObject = HashMap<String, Box<RawValue>>;
/// A JSON object; duplicate keys keep the last, as Gson's `JsonObject` does.
fn json_object(raw: &RawValue) -> Result<JsonObject, ()> {
    serde_json::from_str(raw.get()).map_err(|_| ())
}
/// A codec field: `JsonOps` reads a `null` member as an absent one.
fn json_field<'a>(object: &'a JsonObject, key: &str) -> Option<&'a RawValue> {
    object
        .get(key)
        .map(|raw| &**raw)
        .filter(|raw| raw.get() != "null")
}
/// `JsonOps.getNumberValue` then `Number.intValue` of the number's own text.
fn json_int(raw: &RawValue) -> Result<i32, ()> {
    match raw.get() {
        text if text.starts_with(|c: char| c == '-' || c.is_ascii_digit()) => {
            Ok(crate::java_text::Json::int_value(text))
        }
        _ => Err(()),
    }
}
/// `JsonOps.getBooleanValue`: a JSON boolean only.
fn json_bool(raw: &RawValue) -> Result<bool, ()> {
    serde_json::from_str(raw.get()).map_err(|_| ())
}
/// `ExtraCodecs.POSITIVE_INT`.
fn positive(raw: &RawValue) -> Result<u32, ()> {
    json_int(raw).and_then(|n| u32::try_from(n).ok().filter(|&n| n > 0).ok_or(()))
}
/// `ExtraCodecs.NON_NEGATIVE_INT`.
fn non_negative(raw: &RawValue) -> Result<u32, ()> {
    json_int(raw).and_then(|n| u32::try_from(n).map_err(|_| ()))
}
/// `ResourceMetadata.getSection(GuiMetadataSection.TYPE)` on a `.png.mcmeta`'s first value: the scaling
/// (`Ok(None)` for a stretch or no `gui` section), or an error that drops the sprite.
fn decode_metadata(raw: &RawValue) -> Result<Option<Scaling>, ()> {
    let Some(gui) = json_object(raw)?.remove("gui") else {
        return Ok(None);
    };
    let gui = json_object(&gui)?;
    let Some(scaling) = json_field(&gui, "scaling") else {
        return Ok(None);
    };
    let scaling = json_object(scaling)?;
    let field = |key: &str| json_field(&scaling, key).ok_or(());
    let kind: String = serde_json::from_str(field("type")?.get()).map_err(|_| ())?;
    match kind.as_str() {
        "stretch" => Ok(None),
        "tile" => Ok(Some(Scaling::Tile {
            width: positive(field("width")?)?,
            height: positive(field("height")?)?,
        })),
        "nine_slice" => {
            let (width, height) = (positive(field("width")?)?, positive(field("height")?)?);
            // `Border.CODEC`: one positive size for every side, else each side non-negative.
            let border = field("border")?;
            let border = match positive(border) {
                Ok(n) => [n; 4],
                Err(()) => {
                    let sides = json_object(border)?;
                    let side = |key: &str| json_field(&sides, key).ok_or(()).and_then(non_negative);
                    [side("left")?, side("top")?, side("right")?, side("bottom")?]
                }
            };
            let stretch_inner =
                json_field(&scaling, "stretch_inner").map_or(Ok(false), json_bool)?;
            // `NineSlice.validate` in Java's int arithmetic: borders that meet leave no centre slice.
            let [l, t, r, b] = border.map(|side| side as i32);
            if l.wrapping_add(r) >= width as i32 || t.wrapping_add(b) >= height as i32 {
                return Err(());
            }
            Ok(Some(Scaling::NineSlice(NineSlice {
                width,
                height,
                border,
                stretch_inner,
            })))
        }
        _ => Err(()),
    }
}
/// `ResourceMetadata.fromJsonStream` then `getSection(GuiMetadataSection.TYPE)` on `.png.mcmeta`
/// bytes: `None` for a stretch or no `gui` section, `Some(SpriteMetadata::Scaled(..))` for `tile`
/// or `nine_slice`, and `Some(SpriteMetadata::Rejected)` when it does not decode.
fn parse_sprite_metadata(bytes: &[u8]) -> Option<SpriteMetadata> {
    match crate::packs::first_json::<Box<RawValue>>(bytes)
        .map_err(|_| ())
        .and_then(|raw| decode_metadata(&raw))
    {
        Ok(None) => None,
        Ok(Some(scaling)) => Some(SpriteMetadata::Scaled(scaling)),
        Err(()) => Some(SpriteMetadata::Rejected),
    }
}
/// `ResourceMetadata.fromJsonStream` then `getSection(GuiMetadataSection.TYPE)` on `file`'s
/// `.mcmeta` (`format!("{file}.mcmeta")`): `None` when the file has no `.mcmeta` or scales as a
/// stretch, `Some(SpriteMetadata::Scaled(..))` for `tile` or `nine_slice`, and
/// `Some(SpriteMetadata::Rejected)` when the `.mcmeta` does not decode.
pub fn sprite_metadata_of(root: &ResourceSource, file: &str) -> Option<SpriteMetadata> {
    let bytes = match root.read(&format!("{file}.mcmeta")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(SpriteMetadata::Rejected),
    };
    parse_sprite_metadata(&bytes)
}
/// The region `[x, y, w, h]` of a sprite `size` GUI pixels large, in its own units:
/// `TextureAtlasSprite.getU((float)x / width)` to `getU((float)(x + w) / width)`, and the same for v.
fn sub(r: Rect, size: [f32; 2], [x, y, w, h]: [f32; 4]) -> Rect {
    let u = |offset: f32| r.u0 + (r.u1 - r.u0) * offset;
    let v = |offset: f32| r.v0 + (r.v1 - r.v0) * offset;
    Rect {
        u0: u(x / size[0]),
        v0: v(y / size[1]),
        u1: u((x + w) / size[0]),
        v1: v((y + h) / size[1]),
        w: w as u32,
        h: h as u32,
    }
}
/// `blitTiledSprite` and `TiledBlitRenderState.buildVertices`: `src` (a region of a sprite `size` large,
/// in its units) repeated over `dst` from its top left, column by column, the last row and column cut by
/// `Mth.lerp` between the whole copy's UVs.
pub fn tile(
    batch: &mut HudBatch,
    r: Rect,
    size: [f32; 2],
    src: [f32; 4],
    dst: [f32; 4],
    color: u32,
) {
    let [_, _, sw, sh] = src;
    let [dx, dy, dw, dh] = dst;
    if ![dx, dy, dw, dh, sw, sh].into_iter().all(f32::is_finite)
        || sw <= 0.0
        || sh <= 0.0
        || dw <= 0.0
        || dh <= 0.0
    {
        return;
    }
    let whole = sub(r, size, src);
    let lerp = |t: f32, a: f32, b: f32| a + t * (b - a);
    let mut x = 0.0;
    while x < dw {
        let left = dw - x;
        let (w, u1) = if sw <= left {
            (sw, whole.u1)
        } else {
            (left, lerp(left / sw, whole.u0, whole.u1))
        };
        let mut y = 0.0;
        while y < dh {
            let rest = dh - y;
            let (h, v1) = if sh <= rest {
                (sh, whole.v1)
            } else {
                (rest, lerp(rest / sh, whole.v0, whole.v1))
            };
            let uv = Rect {
                u1,
                v1,
                w: w as u32,
                h: h as u32,
                ..whole
            };
            batch.rect_uv(dx + x, dy + y, w, h, uv, color);
            let next_y = y + sh;
            if next_y == y {
                break;
            }
            y = next_y;
        }
        let next_x = x + sw;
        if next_x == x {
            break;
        }
        x = next_x;
    }
}
/// [`tile`] clipped to the batch's viewport (`0..batch.width`, `0..batch.height`), anchored in phase
/// to `dst`'s origin so oversized or offscreen widgets only extract visible tiles.
fn tile_viewport(
    batch: &mut HudBatch,
    r: Rect,
    size: [f32; 2],
    src: [f32; 4],
    dst: [f32; 4],
    color: u32,
) {
    let [_, _, sw, sh] = src;
    let [dx, dy, dw, dh] = dst.map(f64::from);
    let [tw, th] = [sw as f64, sh as f64];
    if ![dx, dy, dw, dh, tw, th].into_iter().all(f64::is_finite)
        || tw <= 0.0
        || th <= 0.0
        || dw <= 0.0
        || dh <= 0.0
    {
        return;
    }
    let vw = f64::from(batch.width);
    let vh = f64::from(batch.height);
    if dx >= 0.0 && dy >= 0.0 && dx + dw <= vw && dy + dh <= vh {
        tile(batch, r, size, src, dst, color);
        return;
    }
    // HudBatch has no retained scissor stack: its painters clip their ranges
    // after extraction. Start with the viewport, walking only intersecting tiles.
    let right = (dx + dw).min(vw);
    let bottom = (dy + dh).min(vh);
    if right <= dx.max(0.0) || bottom <= dy.max(0.0) {
        return;
    }
    let whole = sub(r, size, src);
    let lerp = |t: f32, a: f32, b: f32| a + t * (b - a);
    // Anchor the first tile to the original destination, not the clipped edge.
    let first = |origin: f64, step: f64| {
        if origin < 0.0 {
            -(-origin).rem_euclid(step)
        } else {
            origin
        }
    };
    let top_start = first(dy, th);
    let mut x = first(dx, tw);
    while x < right {
        let start = x.max(0.0);
        let next_x = x + tw;
        let end_x = next_x.min(right);
        let w = (end_x - start) as f32;
        let u0 = if start > x {
            lerp((start - x) as f32 / sw, whole.u0, whole.u1)
        } else {
            whole.u0
        };
        let u1 = if end_x < next_x {
            lerp((end_x - x) as f32 / sw, whole.u0, whole.u1)
        } else {
            whole.u1
        };
        let mut y = top_start;
        while y < bottom {
            let top = y.max(0.0);
            let next_y = y + th;
            let end_y = next_y.min(bottom);
            let h = (end_y - top) as f32;
            let v0 = if top > y {
                lerp((top - y) as f32 / sh, whole.v0, whole.v1)
            } else {
                whole.v0
            };
            let v1 = if end_y < next_y {
                lerp((end_y - y) as f32 / sh, whole.v0, whole.v1)
            } else {
                whole.v1
            };
            let uv = Rect {
                u0,
                v0,
                u1,
                v1,
                w: w as u32,
                h: h as u32,
            };
            batch.rect_uv(start as f32, top as f32, w, h, uv, color);
            if next_y == y {
                break;
            }
            y = next_y;
        }
        if next_x == x {
            break;
        }
        x = next_x;
    }
}
/// `GuiGraphicsExtractor.blitSprite`: a sprite over `w` × `h` as its `gui.scaling` says:
/// nine-sliced (corners at their size and edges/centre tiled or stretched with `stretch_inner`),
/// tiled (`tile`: whole copies from the top left), or stretched when it has no scaling, all in the
/// sprite's `gui.scaling` units so a high-resolution pack's sprite draws as the default one does.
/// The sprite the atlas published decides: a sprite its list removed or failed (including rejected
/// metadata) draws as the missing sprite, stretched, with no scaling of its own.
pub fn nine_slice(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    sprite: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: u32,
) {
    let Some(rect) = atlas.gui_draw_rect(sprite).copied() else {
        return;
    };
    let emit = SpriteEmit {
        sprite: ResolvedSprite {
            name: sprite,
            rect,
            scales: true,
        },
        region: SpriteRegion::Whole([x, y, w, h]),
        blend: &alpha_blend,
    };
    emit_sprite(batch, atlas, emit, color);
}
/// Draws `[u, v, w, h]` of logical `[tw, th]` GUI sprite `sprite` at `[x, y]`, honoring scaling and modifiers.
pub fn sprite_sub(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    sprite: &str,
    size: [f32; 2],
    sub: [f32; 4],
    at: [f32; 2],
    color: u32,
) {
    let Some(rect) = atlas.gui_draw_rect(sprite).copied() else {
        return;
    };
    let emit = SpriteEmit {
        sprite: ResolvedSprite {
            name: sprite,
            rect,
            scales: true,
        },
        region: SpriteRegion::Sub { size, sub, at },
        blend: &alpha_blend,
    };
    emit_sprite(batch, atlas, emit, color);
}
/// The atlas page a GUI sprite draws from, none for the base GUI atlas.
pub type AtlasPage = Option<usize>;
/// Which draw of one sprite's resolution a blend is chosen for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawRole {
    /// The sprite itself, as a Polytone modifier changed it or unchanged.
    Base,
    /// Another texture a Polytone modifier draws instead of the sprite.
    Replacement,
    /// A Polytone overlay drawn over the sprite.
    Overlay,
}
/// A GUI sprite resolved once: its name, its atlas rect and whether `gui.scaling` applies to it.
#[derive(Clone, Copy)]
pub struct ResolvedSprite<'a> {
    pub name: &'a str,
    pub rect: Rect,
    pub scales: bool,
}
/// Where a sprite lands in GUI-local pixels; the `GuiFrame` places and clips the batch once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpriteRegion {
    /// The whole sprite scaled to `[x, y, w, h]`.
    Whole([f32; 4]),
    /// `blitSprite`'s region: `sub = [u, v, w, h]` of a sprite of logical `size`, drawn at `at`.
    Sub {
        size: [f32; 2],
        sub: [f32; 4],
        at: [f32; 2],
    },
}
/// One sprite emission: what to draw, where, and the blend each of its draws takes.
pub struct SpriteEmit<'a> {
    pub sprite: ResolvedSprite<'a>,
    pub region: SpriteRegion,
    pub blend: &'a dyn Fn(DrawRole, AtlasPage) -> crate::hud::Blend,
}
/// The blend of `TRANSLUCENT` GUI sprites: the draw's own atlas page, or the base atlas.
pub fn alpha_blend(_: DrawRole, page: AtlasPage) -> crate::hud::Blend {
    match page {
        Some(page) => crate::hud::Blend::AtlasPage(page, crate::hud::AtlasBlend::Alpha),
        None => crate::hud::Blend::Alpha,
    }
}
/// The blend of `RenderPipelines.CROSSHAIR` sprites: the draw's own atlas page, or the base atlas.
pub fn invert_blend(_: DrawRole, page: AtlasPage) -> crate::hud::Blend {
    match page {
        Some(page) => crate::hud::Blend::AtlasPage(page, crate::hud::AtlasBlend::Invert),
        None => crate::hud::Blend::Invert,
    }
}
/// The one path every GUI sprite takes: modifier resolution, scaling, crop and a per-draw blend.
pub fn emit_sprite(batch: &mut HudBatch, atlas: &HudAtlas, emit: SpriteEmit<'_>, color: u32) {
    let SpriteEmit {
        sprite,
        region,
        blend,
    } = emit;
    let (full, crop) = match region {
        SpriteRegion::Whole(at) => (at, None),
        SpriteRegion::Sub {
            size: [tw, th],
            sub: [u, v, w, h],
            at: [x, y],
        } => {
            if w <= 0.0 || h <= 0.0 || tw <= 0.0 || th <= 0.0 {
                return;
            }
            ([x - u, y - v, tw, th], Some(([u, v, w, h], [tw, th])))
        }
    };
    let draw =
        |batch: &mut HudBatch, role: DrawRole, key: &str, rect: Rect, at: [f32; 4], color: u32| {
            let start = batch.vertices.len();
            if sprite.scales {
                draw_whole_sprite(batch, atlas, key, rect, at, color);
            } else {
                batch.rect_uv(at[0], at[1], at[2], at[3], rect, color);
            }
            if let Some(([u, v, w, h], [tw, th])) = crop {
                let (sx, sy) = (at[2] / tw, at[3] / th);
                let (cx, cy) = (at[0] + u * sx, at[1] + v * sy);
                clip_quads(
                    &mut batch.vertices,
                    start,
                    [cx, cy, cx + w * sx, cy + h * sy],
                );
            }
            batch.blend_since(start, blend(role, atlas.gui_atlas_page(key)));
        };
    match crate::hud::sprite_modifiers::draws(atlas, sprite.name, sprite.rect, full, color) {
        Some(draws) => {
            let name = sprite
                .name
                .strip_prefix("minecraft:")
                .unwrap_or(sprite.name);
            for (i, d) in draws.into_iter().enumerate() {
                let role = match (i, d.key == name) {
                    (0, true) => DrawRole::Base,
                    (0, false) => DrawRole::Replacement,
                    _ => DrawRole::Overlay,
                };
                draw(batch, role, &d.key, d.rect, d.at, d.color);
            }
        }
        None => draw(batch, DrawRole::Base, sprite.name, sprite.rect, full, color),
    }
}
fn clip_quads(
    vertices: &mut Vec<crate::hud::HudVertex>,
    start: usize,
    [cx0, cy0, cx1, cy1]: [f32; 4],
) {
    let mut write = start;
    let mut read = start;
    while read + 6 <= vertices.len() {
        let q = [
            vertices[read],
            vertices[read + 1],
            vertices[read + 2],
            vertices[read + 3],
            vertices[read + 4],
            vertices[read + 5],
        ];
        read += 6;
        let (x0, x1) = (q[0].pos[0], q[2].pos[0]);
        let (y0, y1) = (q[0].pos[1], q[2].pos[1]);
        let (nx0, nx1) = (x0.max(cx0), x1.min(cx1));
        let (ny0, ny1) = (y0.max(cy0), y1.min(cy1));
        if nx1 <= nx0 || ny1 <= ny0 || x1 <= x0 || y1 <= y0 {
            continue;
        }
        let (u0, u1) = (q[0].uv[0], q[2].uv[0]);
        let (v0, v1) = (q[0].uv[1], q[2].uv[1]);
        let nu0 = u0 + ((nx0 - x0) / (x1 - x0)) * (u1 - u0);
        let nu1 = u0 + ((nx1 - x0) / (x1 - x0)) * (u1 - u0);
        let nv0 = v0 + ((ny0 - y0) / (y1 - y0)) * (v1 - v0);
        let nv1 = v0 + ((ny1 - y0) / (y1 - y0)) * (v1 - v0);
        let pos = [[nx0, ny0], [nx1, ny0], [nx1, ny1], [nx0, ny1]];
        let uv = [[nu0, nv0], [nu1, nv0], [nu1, nv1], [nu0, nv1]];
        for (dst, i) in [0, 1, 2, 0, 2, 3].into_iter().enumerate() {
            let mut vtx = q[0];
            vtx.pos = pos[i];
            vtx.uv = uv[i];
            vertices[write + dst] = vtx;
        }
        write += 6;
    }
    vertices.truncate(write);
}
/// `blitSprite` of the whole GUI sprite `key`, found as `rect`: as its `gui.scaling` says. A
/// sprite the atlas published as missing already resolved to the missing sprite and has no
/// scaling, so it stretches.
pub fn draw_whole_sprite(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    key: &str,
    rect: Rect,
    at: [f32; 4],
    color: u32,
) {
    let scaling = match atlas.gui_lookup(key) {
        Some(GuiSprite::Present { scaling, .. }) => scaling,
        _ => None,
    };
    draw_sprite(batch, rect, scaling, at, color);
}
/// `GuiGraphicsExtractor.blitSprite`'s switch on the sprite's `GuiSpriteScaling`.
fn draw_sprite(
    batch: &mut HudBatch,
    r: Rect,
    scaling: Option<Scaling>,
    [x, y, w, h]: [f32; 4],
    color: u32,
) {
    match scaling {
        Some(Scaling::NineSlice(n)) => draw_nine_slice(batch, r, n, [x, y, w, h], color),
        // `blitTiledSprite(sprite, x, y, w, h, 0, 0, tileW, tileH, tileW, tileH)`.
        Some(Scaling::Tile { width, height }) => {
            let size = [width as f32, height as f32];
            tile_viewport(
                batch,
                r,
                size,
                [0.0, 0.0, size[0], size[1]],
                [x, y, w, h],
                color,
            );
        }
        None => batch.rect_uv(x, y, w, h, r, color),
    }
}
fn draw_nine_slice(
    batch: &mut HudBatch,
    r: Rect,
    n: NineSlice,
    [x, y, w, h]: [f32; 4],
    color: u32,
) {
    let size = [n.width as f32, n.height as f32];
    let [sw, sh] = size;
    let [l, t, rr, b] = n.border.map(|v| v as f32);
    let (half_w, half_h) = ((w / 2.0).floor(), (h / 2.0).floor());
    let (l, rr, t, b) = (l.min(half_w), rr.min(half_w), t.min(half_h), b.min(half_h));
    // blitSprite(sprite, width, height, textureX, textureY, x, y, w, h).
    let part = |batch: &mut HudBatch, tx: f32, ty: f32, dst: [f32; 4]| {
        if dst[2] != 0.0 && dst[3] != 0.0 {
            batch.rect_uv(
                dst[0],
                dst[1],
                dst[2],
                dst[3],
                sub(r, size, [tx, ty, dst[2], dst[3]]),
                color,
            );
        }
    };
    // blitNineSliceInnerSegment.
    let inner = |batch: &mut HudBatch, dst: [f32; 4], src: [f32; 4]| {
        if dst[2] <= 0.0 || dst[3] <= 0.0 {
            return;
        }
        if n.stretch_inner {
            batch.rect_uv(dst[0], dst[1], dst[2], dst[3], sub(r, size, src), color);
        } else {
            tile_viewport(batch, r, size, src, dst, color);
        }
    };
    if w == sw && h == sh {
        part(batch, 0.0, 0.0, [x, y, w, h]);
        return;
    }
    if h == sh {
        part(batch, 0.0, 0.0, [x, y, l, h]);
        inner(batch, [x + l, y, w - rr - l, h], [l, 0.0, sw - rr - l, sh]);
        part(batch, sw - rr, 0.0, [x + w - rr, y, rr, h]);
        return;
    }
    if w == sw {
        part(batch, 0.0, 0.0, [x, y, w, t]);
        inner(batch, [x, y + t, w, h - b - t], [0.0, t, sw, sh - b - t]);
        part(batch, 0.0, sh - b, [x, y + h - b, w, b]);
        return;
    }
    let (cw, ch) = (w - rr - l, h - b - t);
    let (scw, sch) = (sw - rr - l, sh - b - t);
    part(batch, 0.0, 0.0, [x, y, l, t]);
    inner(batch, [x + l, y, cw, t], [l, 0.0, scw, t]);
    part(batch, sw - rr, 0.0, [x + w - rr, y, rr, t]);
    part(batch, 0.0, sh - b, [x, y + h - b, l, b]);
    inner(batch, [x + l, y + h - b, cw, b], [l, sh - b, scw, b]);
    part(batch, sw - rr, sh - b, [x + w - rr, y + h - b, rr, b]);
    inner(batch, [x, y + t, l, ch], [0.0, t, l, sch]);
    inner(batch, [x + l, y + t, cw, ch], [l, t, scw, sch]);
    inner(batch, [x + w - rr, y + t, rr, ch], [sw - rr, t, rr, sch]);
}
/// Repeat a whole texture with each copy drawn `size` GUI pixels square.
pub fn tiled(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    sprite: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    size: f32,
    color: u32,
) {
    tiled_sized(batch, atlas, sprite, x, y, w, h, [size, size], color);
}
/// Repeat a texture using its width and height in GUI pixels.
#[allow(clippy::too_many_arguments)]
pub fn tiled_sized(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    sprite: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    size: [f32; 2],
    color: u32,
) {
    let Some(r) = atlas.gui_draw_rect(sprite).copied() else {
        return;
    };
    let start = batch.vertices.len();
    tile_viewport(
        batch,
        r,
        size,
        [0.0, 0.0, size[0], size[1]],
        [x, y, w, h],
        color,
    );
    batch.bind_gui_atlas(start, atlas, sprite);
}
/// Text drawn at `scale` times its size (a scaled pose).
pub fn text_scaled(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    x: f32,
    y: f32,
    scale: f32,
    color: u32,
) {
    let start = batch.vertices.len();
    batch.text_styled(atlas, text, 0.0, 0.0, color, true);
    for v in &mut batch.vertices[start..] {
        v.pos = [x + v.pos[0] * scale, y + v.pos[1] * scale];
    }
}
pub fn hovered(cursor: (f32, f32), x: f32, y: f32, w: f32, h: f32) -> bool {
    cursor.0 >= x && cursor.0 < x + w && cursor.1 >= y && cursor.1 < y + h
}
/// `TextAlignment.CENTER.calculateLeft` at the box's integer centre:
/// `x + w / 2 - width / 2`. Flooring `(w - width) / 2` sits odd-width labels
/// one pixel left of vanilla when `w` is even.
fn centered_left(x: f32, w: f32, width: f32) -> f32 {
    x + (w / 2.0).floor() - (width / 2.0).floor()
}

/// Centered text with a shadow, for titles and lines of text, which vanilla
/// never scrolls: one wider than `w` keeps the characters that fit. Widget
/// labels go through [`scrolling_text`] instead, as vanilla's do.
pub fn centered_text(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    x: f32,
    y: f32,
    w: f32,
    color: u32,
) {
    let text = text.resolved();
    let width = atlas.font.width_text(&text);
    if width <= w {
        batch.text_styled(atlas, &text, centered_left(x, w, width), y, color, true);
    } else {
        // Clip by characters: vanilla clips nothing here, but a title is as
        // wide as the window.
        let mut shown = Text::empty();
        let mut used = 0.0;
        for (i, (c, s)) in text.chars().enumerate() {
            used += atlas.font.advance(c, s);
            if used > w - 2.0 {
                break;
            }
            shown.push(text.slice(i, i + 1));
        }
        batch.text_styled(atlas, &shown, x + 1.0, y, color, true);
    }
}
/// `defaultScrollingHelper`'s `textTop`: `(top + bottom - 9) / 2 + 1` in Java
/// `int` arithmetic, where the division truncates toward zero (so a negative
/// sum rounds up, not down).
fn scrolling_text_top(top: f32, bottom: f32) -> f32 {
    ((top + bottom - 9.0) / 2.0).trunc() + 1.0
}

/// Where an overflowing label's left edge is drawn: `left - (int) pos`.
fn scrolled_left(left: f32, overflow: f32, now_ms: i64) -> f32 {
    left - crate::screen_draw::scroll_position(f64::from(overflow), now_ms) as i32 as f32
}

/// A widget's label as `AbstractWidget.extractScrollingStringOverContents`
/// draws it, at `now_ms`: centred between `left` and `right` when it fits,
/// else drawn from the left and slid (`defaultScrollingHelper`) inside the
/// widget's box. The label's top line is `(top + bottom - 9) / 2 + 1`.
#[allow(clippy::too_many_arguments)]
pub fn scrolling_text_at(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    now_ms: i64,
    color: u32,
) {
    // `acceptScrollingWithDefaultCenter`: `centerX = (left + right) / 2`.
    let center_x = ((left + right) / 2.0).trunc();
    scrolling_text_around_at(
        batch, atlas, text, center_x, left, right, top, bottom, now_ms, color,
    );
}

/// [`scrolling_text_at`] around an explicit `center_x`
/// (`ActiveTextCollector.acceptScrolling`, which `SpriteIconButton.TextAndIcon`
/// calls with the button's middle): a label that fits is centred on `center_x`
/// moved as far as it must to stay between `left` and `right`
/// (`Mth.clamp(centerX, left + lineWidth / 2, right - lineWidth / 2)`), so
/// beside an icon it ends where the icon's room begins. A wider one is drawn
/// from the left and slid inside the box.
#[allow(clippy::too_many_arguments)]
pub fn scrolling_text_around_at(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    center_x: f32,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    now_ms: i64,
    color: u32,
) {
    scrolling_text_with_offset(
        batch,
        atlas,
        text,
        LabelPlacement {
            center_x,
            clip: [left, top, right, bottom],
            offset: None,
        },
        now_ms,
        color,
    );
}

struct LabelPlacement {
    center_x: f32,
    clip: [f32; 4],
    offset: Option<[f32; 2]>,
}

fn scrolling_text_with_offset(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    placement: LabelPlacement,
    now_ms: i64,
    color: u32,
) {
    let LabelPlacement {
        center_x,
        clip: [left, top, right, bottom],
        offset,
    } = placement;
    let y = scrolling_text_top(top, bottom);
    let text = text.resolved();
    let width = atlas.font.width_text(&text);
    let room = right - left;
    let fits = width <= room;
    let x = if fits {
        let half = (width / 2.0).trunc();
        center_x.max(left + half).min(right - half) - half
    } else {
        scrolled_left(left, width - room, now_ms)
    };
    let [x, y] = match offset {
        Some([dx, dy]) => [x + dx, y + dy],
        None => [x, y],
    };
    let start = batch.vertices.len();
    batch.text_styled(atlas, &text, x, y, color, true);
    if !fits {
        // Scissored to the widget: what does not fit is read as the label slides.
        batch.clip_since(start, left, top, right, bottom);
    }
}

/// [`scrolling_text_at`] at `Util.getMillis`.
#[allow(clippy::too_many_arguments)]
pub fn scrolling_text(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &Text,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    color: u32,
) {
    scrolling_text_at(
        batch,
        atlas,
        text,
        left,
        right,
        top,
        bottom,
        crate::hud_overlays::now_ms(),
        color,
    );
}

/// `MenuTabBar.MenuTabButton.renderLabel` for the tab at `x, y`: its label
/// inside the tab less 1 px on each side, from the tab's top when selected
/// and 3 px lower when not (`acceptScrollingWithDefaultCenter`, so one wider
/// than the tab slides instead of running into the next tab). White, gray
/// for an inactive tab (`WithInactiveMessage`).
pub fn menu_tab_label(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    label: &Text,
    (x, y, width, height): (f32, f32, f32, f32),
    selected: bool,
    active: bool,
    now_ms: i64,
) {
    menu_tab_label_colored(
        batch,
        atlas,
        label,
        (x, y, width, height),
        selected,
        now_ms,
        if active { u32::MAX } else { 0xFFA0_A0A0 },
    );
}

fn menu_tab_label_colored(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    label: &Text,
    (x, y, width, height): (f32, f32, f32, f32),
    selected: bool,
    now_ms: i64,
    color: u32,
) {
    let top = y + if selected { 0.0 } else { 3.0 };
    let bottom = y + height;
    scrolling_text_at(
        batch,
        atlas,
        label,
        x + 1.0,
        x + width - 1.0,
        top,
        bottom,
        now_ms,
        color,
    );
}

/// Layout and visual flags for [`tab_button`] (`TabNavigationBar`'s `TabButton`).
pub struct TabButtonSpec<'a> {
    pub rect: [f32; 4],
    pub label: &'a Text,
    pub selected: bool,
    pub active: bool,
    pub hovered: bool,
    pub now_ms: i64,
    /// `true` for `CreateWorldScreen` and `RealmsConfigureWorldScreen` (fills selected tab with
    /// `menu_background` and draws a centred label-width underline at `y + h - 2`), `false` for
    /// `StatsScreen` (draws a full-width underline at `y + h - 3` after the label).
    pub header_bar: bool,
    /// Whether to record the tab in the frame's labelled widgets list.
    pub record_label: bool,
    /// Whether to register a focus target even when inactive.
    pub target_when_inactive: bool,
}

/// `TabButton`: draws one tab of a `TabNavigationBar`, resolving through the engine widget
/// collector and override table.
pub fn tab_button(batch: &mut HudBatch, atlas: &HudAtlas, spec: TabButtonSpec<'_>) {
    let (rect, message, active, hovered, alpha, label_text_color, override_hl) =
        match crate::widgets::resolve_engine_widget(crate::widgets::EngineWidgetInput {
            bucket: crate::widgets::WidgetBucket::Button,
            rect: spec.rect,
            label: Some(spec.label),
            explicit_key: None,
            active: spec.active,
            hovered: spec.hovered,
            focused: false,
            tab_order_group: 0,
        }) {
            crate::widgets::ResolvedEngineWidget::Skip => return,
            crate::widgets::ResolvedEngineWidget::Unchanged => {
                (spec.rect, None, spec.active, spec.hovered, 1.0, None, None)
            }
            crate::widgets::ResolvedEngineWidget::Draw(props) => (
                props.rect,
                props.message,
                props.active,
                props.hovered,
                props.alpha,
                props.label_text_color,
                props.override_render_highlighted_sprite,
            ),
        };
    let [x, y, w, h] = rect;
    let label = message.as_ref().unwrap_or(spec.label);
    if spec.record_label {
        crate::widgets::record(&label.plain(), rect, active);
    }
    if active || spec.target_when_inactive {
        crate::widgets::target_as(rect, crate::widgets::Kind::Tab(spec.selected));
    }
    let lit = override_hl.unwrap_or(hovered);
    let sprite = match (spec.selected, lit) {
        (true, true) => "widget/tab_selected_highlighted",
        (true, false) => "widget/tab_selected",
        (false, true) => "widget/tab_highlighted",
        (false, false) => "widget/tab",
    };
    let sprite_tint = crate::widgets::white_abgr_alpha(alpha);
    nine_slice(batch, atlas, sprite, x, y, w, h, sprite_tint);
    let label_color = crate::widgets::label_abgr_color(active, label_text_color, alpha);
    if spec.header_bar {
        if spec.selected {
            if alpha > 0.0 {
                menu_background(batch, atlas, x + 2.0, y + 2.0, w - 4.0, h - 2.0, false);
            }
            let lw = atlas.font.width_text(label).floor();
            let uw = lw.min(w - 4.0);
            batch.fill(
                atlas,
                x + ((w - uw) / 2.0).floor(),
                y + h - 2.0,
                uw,
                1.0,
                sprite_tint,
            );
        }
        menu_tab_label_colored(
            batch,
            atlas,
            label,
            (x, y, w, h),
            spec.selected,
            spec.now_ms,
            label_color,
        );
    } else {
        menu_tab_label_colored(
            batch,
            atlas,
            label,
            (x, y, w, h),
            spec.selected,
            spec.now_ms,
            label_color,
        );
        if spec.selected {
            batch.fill(atlas, x + 2.0, y + h - 3.0, w - 4.0, 1.0, sprite_tint);
        }
    }
}

/// Button (AbstractButton): nine-slice sprite plus the centred label.
pub fn button(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &Text,
    active: bool,
    hover: bool,
) {
    button_as(
        batch,
        atlas,
        [x, y, w, h],
        label,
        active,
        hover,
        None,
        |rect| crate::widgets::Narratable::button(label.plain(), rect, active),
    );
}
/// A [`button`] with optional custom art and narration. `narration` builds the record from the
/// button's rectangle, only while the narrator records (for example as a `CycleButton`).
#[allow(clippy::too_many_arguments)]
pub fn button_as(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    label: &Text,
    active: bool,
    hover: bool,
    sprites: Option<&ButtonSprites>,
    narration: impl FnOnce([f32; 4]) -> crate::widgets::Narratable,
) {
    button_focused_as(
        batch,
        atlas,
        rect,
        label,
        ButtonVisualState {
            active,
            hovered: hover,
            focused: false,
        },
        sprites,
        narration,
    );
}

#[derive(Clone, Copy, Debug)]
pub struct ButtonVisualState {
    pub active: bool,
    pub hovered: bool,
    pub focused: bool,
}

/// Optional icon drawn inside a button (`SpriteIconButton.CenteredIcon` / `TextAndIcon`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ButtonIcon {
    /// Centred icon with no text label (`SpriteIconButton.CenteredIcon`).
    Centered { sprite: &'static str, size: f32 },
    /// Right-aligned icon beside the scrolling label (`SpriteIconButton.TextAndIcon`).
    Trailing { sprite: &'static str, size: f32 },
}

/// Parameters for [`button_label_at`].
#[derive(Clone, Copy, Debug)]
pub struct ButtonLabelLayout {
    pub room: f32,
    pub trailing_width: Option<f32>,
    pub offset: Option<[f32; 2]>,
    pub now_ms: i64,
    pub color: u32,
    /// `UnicodeGlyphButton`'s `glyphScale`: the label's scale about its top-left, 1.0 for plain.
    pub glyph_scale: f32,
}

/// Button label placement at `now_ms`, shared between [`button`] and icon-bearing buttons
/// (`SpriteIconButton.TextAndIcon`).
pub fn button_label_at(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    [x, y, w, h]: [f32; 4],
    label: &Text,
    layout: ButtonLabelLayout,
) {
    let left = x + 2.0;
    let (center_x, right) = match layout.trailing_width {
        Some(size) => (x + (w / 2.0).floor(), x + w - size - 4.0),
        None => {
            let right = x + w - 2.0;
            // `acceptScrollingWithDefaultCenter`: `(left + right) / 2` with the
            // margin's 2 px each side, truncated toward zero.
            (((left + right) / 2.0).trunc(), right)
        }
    };
    let clip = [left + layout.room, y, right, y + h];
    if (layout.glyph_scale - 1.0).abs() <= f32::EPSILON {
        scrolling_text_with_offset(
            batch,
            atlas,
            label,
            LabelPlacement {
                center_x,
                clip,
                offset: layout.offset,
            },
            layout.now_ms,
            layout.color,
        );
        return;
    }
    // A scaled glyph is centred like the label and clipped to the same box; it does not scroll.
    let text = label.resolved();
    let width = atlas.font.width_text(&text) * layout.glyph_scale;
    let x = center_x - width / 2.0;
    let y = y + (h - 9.0 * layout.glyph_scale) / 2.0 + 1.0;
    let start = batch.vertices.len();
    text_scaled(batch, atlas, &text, x, y, layout.glyph_scale, layout.color);
    batch.clip_since(start, clip[0], clip[1], clip[2], clip[3]);
}

/// Extra visual/narration parameters for a styled or mounted button (`ButtonState` /
/// `EngineWidgetOverride`).
#[derive(Clone, Copy, Debug)]
pub struct ButtonStyle<'a> {
    pub alpha: f32,
    pub label_text_color: Option<u32>,
    pub sprites: Option<&'a ButtonSprites>,
    pub override_render_highlighted_sprite: Option<bool>,
    pub tab_order_group: i32,
    pub tooltip_narration: Option<&'a str>,
    pub icon: Option<ButtonIcon>,
    /// `UnicodeGlyphButton`'s `glyphScale`: the label's scale, 1.0 for plain buttons.
    pub glyph_scale: f32,
}

impl Default for ButtonStyle<'_> {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            label_text_color: None,
            sprites: None,
            override_render_highlighted_sprite: None,
            tab_order_group: 0,
            tooltip_narration: None,
            icon: None,
            glyph_scale: 1.0,
        }
    }
}

/// Draw a mounted mod `Button` through the same core painter as engine buttons, without running
/// engine widget collection or engine override lookup.
pub fn button_mounted(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    label: &Text,
    state: ButtonVisualState,
    style: ButtonStyle<'_>,
    narration: impl FnOnce([f32; 4]) -> crate::widgets::Narratable,
) {
    button_draw_resolved(batch, atlas, rect, label, state, style, |rect| {
        let mut n = narration(rect)
            .hovered(state.hovered || state.focused)
            .order(style.tab_order_group);
        if let Some(hint) = style.tooltip_narration {
            n = n.hint(hint);
        }
        n
    });
}

/// A button with optional action declaration, icon decoration, custom art, and narration.
/// Focus highlights its sprite while pointer hover alone drives cursor and hover narration.
pub fn button_decorated(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    label: &Text,
    state: ButtonVisualState,
    style: ButtonStyle<'_>,
    narration: impl FnOnce([f32; 4]) -> crate::widgets::Narratable,
) {
    button_core(batch, atlas, rect, label, state, style, |rect| {
        narration(rect).hovered(state.hovered)
    });
}

/// A button whose focus highlights its art but whose cursor depends only on pointer hover.
pub fn button_focused_as(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    label: &Text,
    ButtonVisualState {
        active,
        hovered,
        focused,
    }: ButtonVisualState,
    sprites: Option<&ButtonSprites>,
    narration: impl FnOnce([f32; 4]) -> crate::widgets::Narratable,
) {
    button_core(
        batch,
        atlas,
        rect,
        label,
        ButtonVisualState {
            active,
            hovered,
            focused,
        },
        ButtonStyle {
            sprites,
            ..ButtonStyle::default()
        },
        |rect| narration(rect).hovered(hovered || focused),
    );
}
/// An options button whose focus highlights it without changing the mouse cursor.
/// `AbstractWidget.handleCursor` tests hover, not `isHoveredOrFocused`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn focused_button(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    label: &Text,
    active: bool,
    hover: bool,
    focused: bool,
) {
    button_core(
        batch,
        atlas,
        rect,
        label,
        ButtonVisualState {
            active,
            hovered: hover,
            focused,
        },
        ButtonStyle::default(),
        |rect| {
            crate::widgets::Narratable::button(label.plain(), rect, active)
                .hovered(hover || focused)
        },
    );
}

fn button_core(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    label: &Text,
    state: ButtonVisualState,
    style: ButtonStyle<'_>,
    narration: impl FnOnce([f32; 4]) -> crate::widgets::Narratable,
) {
    let resolved = crate::widgets::resolve_engine_widget(crate::widgets::EngineWidgetInput {
        bucket: crate::widgets::WidgetBucket::Button,
        rect,
        label: Some(label),
        explicit_key: None,
        active: state.active,
        hovered: state.hovered,
        focused: state.focused,
        tab_order_group: style.tab_order_group,
    });
    match resolved {
        crate::widgets::ResolvedEngineWidget::Skip => {}
        crate::widgets::ResolvedEngineWidget::Unchanged => {
            button_draw_resolved(batch, atlas, rect, label, state, style, narration);
        }
        crate::widgets::ResolvedEngineWidget::Draw(props) => {
            let props_active = props.active;
            let props_hovered = props.hovered;
            let effective_label = props.message.as_ref().unwrap_or(label);
            let effective_state = ButtonVisualState {
                active: props_active,
                hovered: props_hovered,
                focused: state.focused,
            };
            let override_msg_plain = props.message.as_ref().map(Text::plain);
            let tab_order_group = props.tab_order_group;
            let tooltip_hint = props.tooltip_narration.clone();
            let clear_tooltip_hint = props.clear_tooltip_narration;
            let effective_style = ButtonStyle {
                alpha: props.alpha,
                label_text_color: props.label_text_color,
                sprites: props.sprites.as_ref().or(style.sprites),
                override_render_highlighted_sprite: props.override_render_highlighted_sprite,
                tab_order_group,
                tooltip_narration: props.tooltip_narration.as_deref(),
                icon: style.icon,
                glyph_scale: style.glyph_scale,
            };
            button_draw_resolved(
                batch,
                atlas,
                props.rect,
                effective_label,
                effective_state,
                effective_style,
                move |r| {
                    let mut n = narration(r);
                    crate::widgets::apply_narration_overrides(
                        &mut n,
                        r,
                        props_active,
                        props_hovered || state.focused,
                        override_msg_plain.as_deref(),
                        tab_order_group,
                        tooltip_hint,
                    );
                    if clear_tooltip_hint {
                        n.hint = None;
                    }
                    n
                },
            );
        }
    }
}

fn button_draw_resolved(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    [x, y, w, h]: [f32; 4],
    label: &Text,
    ButtonVisualState {
        active,
        hovered,
        focused,
    }: ButtonVisualState,
    style: ButtonStyle<'_>,
    narration: impl FnOnce([f32; 4]) -> crate::widgets::Narratable,
) {
    // Starling: the room a skin button keeps at its left for the face drawn there.
    let room = starling::left_room();
    let plain = label.plain();
    crate::widgets::record(&plain, [x, y, w, h], active);
    // An icon button has no label to record, and A presses it all the same.
    if active && plain.trim().is_empty() {
        crate::widgets::target([x, y, w, h]);
    }
    crate::widgets::narratable(|| narration([x, y, w, h]));
    crate::widgets::widget_cursor(hovered, active);
    let highlighted = match style.override_render_highlighted_sprite {
        Some(forced) => active && forced,
        None => active && (hovered || focused),
    };
    let sprite_tint = crate::widgets::white_abgr_alpha(style.alpha);
    let custom = style.sprites.and_then(|sprites| {
        let state = if !active {
            sprites.disabled.as_deref()
        } else if highlighted {
            sprites.highlighted.as_deref()
        } else {
            None
        };
        [state, Some(sprites.normal.as_str())]
            .into_iter()
            .flatten()
            .find_map(|id| match atlas.gui_lookup(id) {
                Some(GuiSprite::Present { rect, .. }) => Some(rect),
                _ => None,
            })
    });
    if let Some(sprite) = custom {
        batch.rect_uv(x, y, w, h, sprite, sprite_tint);
    } else {
        let vanilla = if !active {
            "widget/button_disabled"
        } else if highlighted {
            "widget/button_highlighted"
        } else {
            "widget/button"
        };
        let vanilla = button_take(vanilla, x.round() as i32, y.round() as i32);
        nine_slice(batch, atlas, &vanilla, x, y, w, h, sprite_tint);
    }
    let color = match pressed_label() {
        // A skin whose pressed buttons turn whiter writes on them in its dark ink.
        Some(rgb) if active && highlighted && style.label_text_color.is_none() => {
            crate::widgets::label_abgr_color(active, Some(0xFF00_0000 | rgb), style.alpha)
        }
        _ => crate::widgets::label_abgr_color(active, style.label_text_color, style.alpha),
    };
    if let Some(ButtonIcon::Centered { sprite, size }) = style.icon {
        // CenteredIcon divides the button and sprite sizes separately:
        // a 15px icon in a 20px button starts at 10 - 7 = 3, not 2.
        batch.sprite_scaled(
            atlas,
            sprite,
            x + (w / 2.0).floor() - (size / 2.0).floor(),
            y + (h / 2.0).floor() - (size / 2.0).floor(),
            size,
            size,
            sprite_tint,
        );
        return;
    }
    let trailing_width = match style.icon {
        Some(ButtonIcon::Trailing { size, .. }) => Some(size),
        _ => None,
    };
    // Centre the label (keeping it out from under a glyph), then apply the mod's offset.
    let offset = style
        .sprites
        .map(|sprites| sprites.label_offset)
        .filter(|offset| offset.iter().all(|coord| coord.is_finite()));
    if (color >> 24) != 0 {
        button_label_at(
            batch,
            atlas,
            [x, y, w, h],
            label,
            ButtonLabelLayout {
                room,
                trailing_width,
                offset,
                now_ms: crate::hud_overlays::now_ms(),
                color,
                glyph_scale: style.glyph_scale,
            },
        );
    }
    if let Some(ButtonIcon::Trailing { sprite, size }) = style.icon {
        // TextAndIcon: `x + width - spriteWidth - 2`, centred in the height.
        batch.sprite_scaled(
            atlas,
            sprite,
            x + w - size - 2.0,
            y + (h / 2.0).floor() - (size / 2.0).floor(),
            size,
            size,
            sprite_tint,
        );
    }
}
/// AbstractSliderButton: track, 8px handle at `value` (0..1) and the label.
pub fn slider(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    y: f32,
    w: f32,
    label: &Text,
    value: f32,
    hover: bool,
    active: bool,
    dragging: bool,
) {
    slider_ext(
        batch, atlas, x, y, w, label, value, hover, false, false, active, dragging,
    );
}

/// `AbstractSliderButton.extractWidgetRenderState`: track, 8px handle at `value` (0..1),
/// with support for keyboard focus and `canChangeValue`.
#[allow(clippy::too_many_arguments)]
pub fn slider_ext(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    y: f32,
    w: f32,
    label: &Text,
    value: f32,
    hover: bool,
    focused: bool,
    can_change_value: bool,
    active: bool,
    dragging: bool,
) {
    let orig_rect = [x, y, w, 20.0];
    let (
        [x, y, w, h],
        overridden_msg,
        hover,
        active,
        alpha,
        label_text_color,
        tab_order_group,
        tooltip_hint,
    ) = match crate::widgets::resolve_engine_widget(crate::widgets::EngineWidgetInput {
        bucket: crate::widgets::WidgetBucket::Slider,
        rect: orig_rect,
        label: Some(label),
        explicit_key: None,
        active,
        hovered: hover,
        focused,
        tab_order_group: 0,
    }) {
        crate::widgets::ResolvedEngineWidget::Skip => return,
        crate::widgets::ResolvedEngineWidget::Unchanged => {
            (orig_rect, None, hover, active, 1.0, None, 0, None)
        }
        crate::widgets::ResolvedEngineWidget::Draw(props) => (
            props.rect,
            props.message,
            props.hovered,
            props.active,
            props.alpha,
            props.label_text_color,
            props.tab_order_group,
            props.tooltip_narration,
        ),
    };
    let label = overridden_msg.as_ref().unwrap_or(label);
    let kind = crate::widgets::Kind::Slider {
        value,
        track: [x + 4.0, w - 8.0],
    };
    // The control socket's widget tree (`ui`): its label and value.
    crate::widgets::record_as(&label.plain(), [x, y, w, h], active, kind);
    crate::widgets::narratable(|| {
        let mut n = crate::widgets::Narratable::slider(label.plain(), [x, y, w, h], active)
            .hovered(hover)
            .order(tab_order_group);
        if let Some(hint) = tooltip_hint {
            n = n.hint(hint);
        }
        n
    });
    if active {
        // A controller's D-pad can focus it (Sunrise's controller support).
        crate::widgets::target_as([x, y, w, h], kind);
    }
    let sprite_tint = crate::widgets::white_abgr_alpha(alpha);
    let (track, handle) = slider_sprites_ext(hover, active, focused, can_change_value, dragging);
    nine_slice(batch, atlas, track, x, y, w, h, sprite_tint);
    nine_slice(
        batch,
        atlas,
        handle,
        x + (value.clamp(0.0, 1.0) * (w - 8.0)).floor(),
        y,
        8.0,
        h,
        sprite_tint,
    );
    let color = crate::widgets::label_abgr_color(active, label_text_color, alpha);
    if (color >> 24) != 0 {
        scrolling_text(batch, atlas, label, x + 2.0, x + w - 2.0, y, y + h, color);
    }
}
#[cfg(test)]
fn slider_sprites(hover: bool, active: bool, dragging: bool) -> (&'static str, &'static str) {
    slider_sprites_ext(hover, active, false, false, dragging)
}

/// `AbstractSliderButton.getSprite` and `getHandleSprite`: the track outline
/// lights while the slider is focused and its value cannot change
/// (`isActive() && isFocused() && !canChangeValue`), the handle while it is
/// hovered or its value can change (`isActive() && (isHovered || canChangeValue)`).
/// `canChangeValue` is set when the slider is focused with the mouse or Tab and
/// flipped by Enter (`setFocused`, `keyPressed`): Sunrise's `can_change_value`
/// for the keyboard, and a drag for the mouse, which focuses it with the value
/// free to change. So a dragged slider keeps its plain track.
pub(crate) fn slider_sprites_ext(
    hover: bool,
    active: bool,
    focused: bool,
    can_change_value: bool,
    dragging: bool,
) -> (&'static str, &'static str) {
    let can_change_value = can_change_value || dragging;
    let track = if active && focused && !can_change_value {
        "widget/slider_highlighted"
    } else {
        "widget/slider"
    };
    let handle = if active && (hover || can_change_value) {
        "widget/slider_handle_highlighted"
    } else {
        "widget/slider_handle"
    };
    (track, handle)
}
/// Slider value for a click at `cx` (AbstractSliderButton.setValueFromMouse).
pub fn slider_value(x: f32, w: f32, cx: f32) -> f64 {
    ((f64::from(cx) - (f64::from(x) + 4.0)) / (f64::from(w) - 8.0)).clamp(0.0, 1.0)
}
/// Screen.renderMenuBackground: in a world the translucent dark texture,
/// otherwise the dirt-like menu texture, tiled at 32 pixels.
#[sunrise_mod_api_macros::replaceable]
pub fn menu_background(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    in_world: bool,
) {
    let sprite = if in_world {
        "gui/inworld_menu_background"
    } else {
        "gui/menu_background"
    };
    if atlas.gui_rect(sprite).is_some() {
        tiled(batch, atlas, sprite, x, y, w, h, 32.0, u32::MAX);
    } else {
        batch.fill(atlas, x, y, w, h, rgba(0, 0, 0, 160));
    }
}
pub fn menu_background_full(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    w: f32,
    h: f32,
    in_world: bool,
) {
    let [x, y, w, h] = if batch.content_clip().is_some() {
        batch.target_rect()
    } else {
        [0.0, 0.0, w, h]
    };
    let start = batch.vertices.len();
    menu_background(batch, atlas, x, y, w, h, in_world);
    batch.full_target_since(start);
}

/// Header and footer separators of list screens.
pub fn separators(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    header_bottom: f32,
    footer_top: f32,
    in_world: bool,
) {
    let (header, footer) = if in_world {
        (
            "gui/inworld_header_separator",
            "gui/inworld_footer_separator",
        )
    } else {
        ("gui/header_separator", "gui/footer_separator")
    };
    let w = batch.width;
    tiled_sized(
        batch,
        atlas,
        header,
        0.0,
        header_bottom - 2.0,
        w,
        2.0,
        [32.0, 2.0],
        u32::MAX,
    );
    tiled_sized(
        batch,
        atlas,
        footer,
        0.0,
        footer_top,
        w,
        2.0,
        [32.0, 2.0],
        u32::MAX,
    );
}
/// List background between the separators.
pub fn list_background(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    top: f32,
    bottom: f32,
    in_world: bool,
) {
    let sprite = if in_world {
        "gui/inworld_menu_list_background"
    } else {
        "gui/menu_list_background"
    };
    tiled(
        batch,
        atlas,
        sprite,
        0.0,
        top,
        batch.width,
        bottom - top,
        32.0,
        u32::MAX,
    );
}
/// The visible scrollbar thumb, shared by painting and pointer input.
pub(crate) fn scrollbar_thumb(
    top: f32,
    bottom: f32,
    content: f32,
    scroll: f32,
) -> Option<(f32, f32)> {
    let height = bottom - top;
    if content <= height {
        return None;
    }
    let bar = (height * height / content)
        .clamp(32.0, height - 8.0)
        .floor();
    let y = top + ((scroll / (content - height)) * (height - bar)).floor();
    Some((y, bar))
}

/// `AbstractScrollArea`'s scrolling of a list `top..bottom` holding `content`
/// pixels: the amount, the mouse wheel and the held scrollbar.
#[derive(Clone, Copy, Debug, Default)]
pub struct Scroll {
    pub amount: f32,
    /// The pointer's last y while the scrollbar is held (`scrolling`).
    held: Option<f32>,
}
impl Scroll {
    fn max(top: f32, bottom: f32, content: f32) -> f32 {
        (content - (bottom - top)).max(0.0)
    }
    /// `setScrollAmount`: kept within the content.
    pub fn clamp(&mut self, top: f32, bottom: f32, content: f32) {
        self.amount = self.amount.clamp(0.0, Self::max(top, bottom, content));
    }
    /// `mouseScrolled`: `rate` pixels per wheel step.
    pub fn wheel(&mut self, delta: f32, rate: f32, top: f32, bottom: f32, content: f32) {
        self.amount -= delta * rate;
        self.clamp(top, bottom, content);
    }
    /// `updateScrolling`: a press on the scrollbar column at `bar_x` (when
    /// there is something to scroll) holds it.
    pub fn press(
        &mut self,
        (x, y): (f32, f32),
        bar_x: f32,
        top: f32,
        bottom: f32,
        content: f32,
    ) -> bool {
        let over = x >= bar_x && x <= bar_x + 6.0 && y >= top && y < bottom;
        self.held = (over && Self::max(top, bottom, content) > 0.0).then_some(y);
        self.held.is_some()
    }
    pub fn held(&self) -> bool {
        self.held.is_some()
    }
    /// `mouseDragged` while held: above or below the list jumps to an end,
    /// otherwise the thumb follows the pointer.
    pub fn drag(&mut self, y: f32, top: f32, bottom: f32, content: f32) -> bool {
        let Some(last) = self.held else { return false };
        let max = Self::max(top, bottom, content);
        if y < top {
            self.amount = 0.0;
        } else if y > bottom {
            self.amount = max;
        } else {
            let height = bottom - top;
            let bar = ((height * height / content).trunc()).clamp(32.0, height - 8.0);
            self.amount += (y - last) * (max.max(1.0) / (height - bar)).max(1.0);
        }
        self.clamp(top, bottom, content);
        self.held = Some(y);
        true
    }
    /// `onRelease`.
    pub fn release(&mut self) {
        self.held = None;
    }
}

/// Vertical scroll bar of a list (AbstractScrollArea): the sprites, and the
/// list is registered for the controller's focus (`widgets::scroll_area`).
pub fn scrollbar(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    top: f32,
    bottom: f32,
    content: f32,
    scroll: f32,
) {
    if content > bottom - top {
        crate::widgets::scroll_area(
            [0.0, top, x + 6.0, bottom - top],
            scroll,
            content - (bottom - top),
        );
    }
    scrollbar_sprites(batch, atlas, x, top, bottom, content, scroll);
}

/// The scroll bar's background and scroller sprites.
pub fn scrollbar_sprites(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    top: f32,
    bottom: f32,
    content: f32,
    scroll: f32,
) {
    let Some((y, bar)) = scrollbar_thumb(top, bottom, content, scroll) else {
        return;
    };
    let height = bottom - top;
    nine_slice(
        batch,
        atlas,
        "widget/scroller_background",
        x,
        top,
        6.0,
        height,
        u32::MAX,
    );
    nine_slice(batch, atlas, "widget/scroller", x, y, 6.0, bar, u32::MAX);
}

/// Screen tooltip (DefaultTooltipPositioner + TooltipRenderUtil): the
/// background and frame sprites around the lines, beside the cursor.
pub fn tooltip(batch: &mut HudBatch, atlas: &HudAtlas, lines: &[Text], cursor: (f32, f32)) {
    if lines.is_empty() {
        return;
    }
    let (w, h) = tooltip_size(atlas, lines);
    let mut x = cursor.0 + 12.0;
    let mut y = cursor.1 - 12.0;
    if x + w > batch.width {
        x = (cursor.0 - 24.0 - w).max(4.0);
    }
    if y + h + 3.0 > batch.height {
        y = batch.height - h - 3.0;
    }
    tooltip_box(batch, atlas, lines, x, y, w, h);
}
/// `WidgetTooltipHolder.createTooltipPositioner` for a hovered widget
/// (`MenuTooltipPositioner`): the tooltip follows the pointer's x and keeps
/// 3 to 5 px from the widget at `rect`.
pub fn tooltip_menu(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    lines: &[Text],
    cursor: (f32, f32),
    rect: [f32; 4],
) {
    tooltip_menu_styled(batch, atlas, lines, None, cursor, rect);
}
/// [`tooltip_menu`] with an optional custom tooltip style (`(namespace, path)`).
pub fn tooltip_menu_styled(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    lines: &[Text],
    style: Option<(&str, &str)>,
    cursor: (f32, f32),
    rect: [f32; 4],
) {
    if lines.is_empty() {
        return;
    }
    let (w, h) = tooltip_size(atlas, lines);
    let (x, y) = menu_tooltip_position(
        (batch.width as i32, batch.height as i32),
        (cursor.0 as i32, cursor.1 as i32),
        rect.map(|v| v as i32),
        (w.ceil() as i32, h.ceil() as i32),
    );
    tooltip_box_styled(batch, atlas, lines, style, [x as f32, y as f32, w, h]);
}
/// `BelowOrAboveWidgetTooltipPositioner.positionTooltip`: a keyboard-focused widget's tooltip.
pub fn tooltip_focused(batch: &mut HudBatch, atlas: &HudAtlas, lines: &[Text], rect: [f32; 4]) {
    tooltip_focused_styled(batch, atlas, lines, None, rect);
}
/// [`tooltip_focused`] with an optional custom tooltip style (`(namespace, path)`).
pub fn tooltip_focused_styled(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    lines: &[Text],
    style: Option<(&str, &str)>,
    rect: [f32; 4],
) {
    if lines.is_empty() {
        return;
    }
    let (w, h) = tooltip_size(atlas, lines);
    let (x, y) = focused_tooltip_position(
        (batch.width as i32, batch.height as i32),
        rect.map(|v| v as i32),
        (w.ceil() as i32, h.ceil() as i32),
    );
    tooltip_box_styled(batch, atlas, lines, style, [x as f32, y as f32, w, h]);
}

/// `BelowOrAboveWidgetTooltipPositioner.positionTooltip`: below, or above when it does not fit.
fn focused_tooltip_position(screen: (i32, i32), rect: [i32; 4], size: (i32, i32)) -> (i32, i32) {
    let [left, top, width, height] = rect;
    let mut x = left + 3;
    let mut y = top + height + 4;
    if y + size.1 + 3 > screen.1 {
        y = top - size.1 - 4;
    }
    if x + size.0 > screen.0 {
        x = (left + width - size.0 - 3).max(4);
    }
    (x, y)
}

/// `WidgetTooltipHolder.createTooltipPositioner`: which positioner a widget's tooltip uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidgetTooltipPositioner {
    /// `MenuTooltipPositioner`: beside the pointer, kept clear of the widget vertically.
    Menu,
    /// `BelowOrAboveWidgetTooltipPositioner`: below or above the focused widget, never over it.
    BelowOrAbove,
}

/// `WidgetTooltipHolder.createTooltipPositioner(screenRectangle, isHovered, isFocused)`:
/// returns `BelowOrAbove` when the widget is not hovered, is focused, and the last input
/// type is keyboard; otherwise `Menu`.
pub fn widget_tooltip_positioner(
    hovered: bool,
    focused: bool,
    last_input_is_keyboard: bool,
) -> WidgetTooltipPositioner {
    if !hovered && focused && last_input_is_keyboard {
        WidgetTooltipPositioner::BelowOrAbove
    } else {
        WidgetTooltipPositioner::Menu
    }
}

/// `WidgetTooltipHolder.refreshTooltipForNextRenderPass`: whether a widget's tooltip should
/// display, and which positioner (`Menu` or `BelowOrAbove`) it uses.
pub fn widget_tooltip_display(
    hovered: bool,
    focused: bool,
    last_input_is_keyboard: bool,
) -> Option<WidgetTooltipPositioner> {
    (hovered || (focused && last_input_is_keyboard))
        .then(|| widget_tooltip_positioner(hovered, focused, last_input_is_keyboard))
}

/// Draw a widget tooltip with the positioner chosen by [`widget_tooltip_positioner`].
pub fn tooltip_widget_styled(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    lines: &[Text],
    style: Option<(&str, &str)>,
    positioner: WidgetTooltipPositioner,
    cursor: (f32, f32),
    rect: [f32; 4],
) {
    match positioner {
        WidgetTooltipPositioner::BelowOrAbove => {
            tooltip_focused_styled(batch, atlas, lines, style, rect);
        }
        WidgetTooltipPositioner::Menu => {
            tooltip_menu_styled(batch, atlas, lines, style, cursor, rect);
        }
    }
}
/// `MenuTooltipPositioner.positionTooltip`: the tooltip's top left with the
/// pointer at `cursor`, the widget it belongs to at `rect`, and the screen.
/// `MARGIN` 5 and `MOUSE_OFFSET_X` 12 on the horizontal, and the
/// `MAX_OVERLAP_WITH_WIDGET` 3 and `MAX_DISTANCE_TO_WIDGET` 5 of the vertical
/// offset from the widget's top or bottom edge.
pub fn menu_tooltip_position(
    screen: (i32, i32),
    cursor: (i32, i32),
    rect: [i32; 4],
    size: (i32, i32),
) -> (i32, i32) {
    let [_, y, _, height] = rect;
    let height = height.max(1);
    let mut pos = (cursor.0 + 12, cursor.1);
    if pos.0 + size.0 > screen.0 - 5 {
        pos.0 = (cursor.0 - 12 - size.0).max(9);
    }
    pos.1 += 3;
    // `bottom() + 3 + getOffset(0, 0, height)` is the widget's edge, `height`
    // further down; below that the tooltip goes under it, else over it.
    let below = size.1 + 6;
    if y + 2 * height + below <= screen.1 - 5 {
        pos.1 += widget_offset(pos.1, y, height);
    } else {
        pos.1 -= below + widget_offset(pos.1, y + height, height);
    }
    pos
}
/// `MenuTooltipPositioner.getOffset`: how far the tooltip goes past the
/// widget's top (or bottom) edge, `height - 3` (`MAX_OVERLAP_WITH_WIDGET`)
/// with the pointer on the edge, down to `MAX_DISTANCE_TO_WIDGET` 5 a whole
/// height away. The distance over the height is a float division (`i2f`,
/// `fdiv` in 26.3's bytecode), so the offset moves smoothly with the pointer;
/// then `Mth.lerp` and Java's float rounding.
fn widget_offset(at: i32, edge: i32, height: i32) -> i32 {
    let distance = (at - edge).unsigned_abs().min(height as u32) as f32;
    let start = (height - 3) as f32;
    sunrise_core::jmath::round_f32(start + distance / height as f32 * (5.0 - start))
}
fn tooltip_size(atlas: &HudAtlas, lines: &[Text]) -> (f32, f32) {
    let w = lines
        .iter()
        .map(|l| atlas.font.width_text(l))
        .fold(0.0, f32::max);
    let h = if lines.len() == 1 {
        8.0
    } else {
        10.0 * lines.len() as f32
    };
    (w, h)
}
/// `TooltipRenderUtil.getBackgroundSprite` and `getFrameSprite` of a tooltip style
/// (`<namespace>:<path>`): `tooltip/<path>_background` and `tooltip/<path>_frame` in the style's
/// namespace, named by GUI id.
pub fn tooltip_style_sprites(namespace: &str, path: &str) -> [String; 2] {
    let prefix = match namespace {
        "minecraft" => String::new(),
        namespace => format!("{namespace}:"),
    };
    ["background", "frame"].map(|part| format!("{prefix}tooltip/{path}_{part}"))
}
/// One warning per tooltip sprite a pack removed or the atlas lacks; the box draws its solid fills instead.
fn warn_tooltip_sprites_absent(sprites: &[&str]) {
    static WARNED: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut warned = WARNED.lock().unwrap_or_else(|e| e.into_inner());
    for sprite in sprites {
        if warned.insert((*sprite).to_owned()) {
            log::warn!("tooltip sprite {sprite:?} is unavailable; drawing the solid-colour box");
        }
    }
}
/// `TooltipRenderUtil.renderTooltipBackground`: the background sprite, then the frame sprite,
/// each drawn by `blitSprite` (nine-sliced as its `gui.scaling` says, stretched without it)
/// 12 pixels out from the tooltip's contents `[x, y, w, h]` (`PADDING` 3 and `MARGIN` 9 on
/// every side). Whether the atlas has both sprites; one that lacks either draws nothing.
pub fn tooltip_sprites(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    [background, frame]: [&str; 2],
    [x, y, w, h]: [f32; 4],
) -> bool {
    let absent: Vec<&str> = [background, frame]
        .into_iter()
        .filter(|sprite| !matches!(atlas.gui_lookup(sprite), Some(GuiSprite::Present { .. })))
        .collect();
    if !absent.is_empty() {
        warn_tooltip_sprites_absent(&absent);
        return false;
    }
    for sprite in [background, frame] {
        nine_slice(
            batch,
            atlas,
            sprite,
            x - 12.0,
            y - 12.0,
            w + 24.0,
            h + 24.0,
            u32::MAX,
        );
    }
    true
}
/// The vanilla tooltip's background and the top and bottom border colours, as `0xAARRGGBB`.
pub const DEFAULT_TOOLTIP_ARGB: [u32; 3] = [0xf0100010, 0x505000ff, 0x5028007f];
/// [`tooltip_fills`] for `0xAARRGGBB` colours.
pub fn tooltip_fills_argb(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    rect: [f32; 4],
    colors: [u32; 3],
) {
    tooltip_fills(
        batch,
        atlas,
        rect,
        colors.map(|color| {
            let [a, r, g, b] = color.to_be_bytes();
            rgba(r, g, b, a)
        }),
    );
}
/// The legacy solid-colour tooltip box around contents `[x, y, w, h]`: the frame's four corner pixels stay background.
pub fn tooltip_fills(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    [x, y, w, h]: [f32; 4],
    [background, border_top, border_bottom]: [u32; 3],
) {
    batch.fill(atlas, x - 3.0, y - 4.0, w + 6.0, 1.0, background);
    batch.fill(atlas, x - 3.0, y + h + 3.0, w + 6.0, 1.0, background);
    batch.fill(atlas, x - 4.0, y - 3.0, w + 8.0, h + 6.0, background);
    batch.fill(atlas, x - 2.0, y - 3.0, w + 4.0, 1.0, border_top);
    batch.fill(atlas, x - 2.0, y + h + 2.0, w + 4.0, 1.0, border_bottom);
    batch.fill_gradient(
        atlas,
        (x - 3.0, y - 2.0, 1.0, h + 4.0),
        border_top,
        border_bottom,
    );
    batch.fill_gradient(
        atlas,
        (x + w + 2.0, y - 2.0, 1.0, h + 4.0),
        border_top,
        border_bottom,
    );
}
pub(crate) fn tooltip_box(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    lines: &[Text],
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) {
    tooltip_box_styled(batch, atlas, lines, None, [x, y, w, h]);
}
fn tooltip_box_styled(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    lines: &[Text],
    style: Option<(&str, &str)>,
    [x, y, w, h]: [f32; 4],
) {
    crate::widgets::frame_tooltip(lines);
    let custom = style.map(|(ns, path)| tooltip_style_sprites(ns, path));
    let drew = custom.as_ref().is_some_and(|sprites| {
        tooltip_sprites(
            batch,
            atlas,
            [sprites[0].as_str(), sprites[1].as_str()],
            [x, y, w, h],
        )
    });
    if !drew
        && !tooltip_sprites(
            batch,
            atlas,
            ["tooltip/background", "tooltip/frame"],
            [x, y, w, h],
        )
    {
        tooltip_fills_argb(batch, atlas, [x, y, w, h], DEFAULT_TOOLTIP_ARGB);
    }
    let mut ly = y;
    for (i, line) in lines.iter().enumerate() {
        batch.text_styled(atlas, line, x, ly, u32::MAX, true);
        ly += if i == 0 { 12.0 } else { 10.0 };
    }
}

/// The EditBox text field.
#[derive(Clone, Debug)]
pub struct EditBox {
    /// The text, cursor, selection anchor, maximum length and whether line breaks are kept (a
    /// book page's `MultiLineEditBox`): the editing core mods' text fields share. Its fields
    /// read and write through the box (`edit_box.value`).
    pub edit: mod_api::client::widgets::TextEdit,
    display: usize,
    pub bordered: bool,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub focused: bool,
    focused_at: Instant,
    /// Grey completion shown after the text (EditBox.setSuggestion).
    pub suggestion: Option<String>,
    pub text_color: u32,
    /// `EditBox.setCentered`: the text starts in the middle of the box's
    /// width, not at its left edge (`BookSignScreen`'s title).
    pub centered: bool,
    /// `EditBox.textColorUneditable`: the colour of a box `setEditable(false)`
    /// made read-only, which still shows its value and caret.
    pub text_color_uneditable: u32,
    /// `EditBox.isEditable`: a read-only box keeps the focus, the caret keys
    /// and copy, but takes no typed text, Backspace/Delete or paste (`AnvilScreen`
    /// sets it by its input slot).
    pub editable: bool,
    /// `getMessage`: what the narrator calls the box ("<message> edit box:
    /// <value>").
    pub message: String,
    /// `EditBox.setInvertHighlightedTextColor`: a selection draws its text
    /// inverted (the default) or in the box's own colour (`AnvilScreen`).
    pub invert_highlighted_text_color: bool,
    /// Where a borderless box drawn in a frame of its own focuses: a controller's outline goes
    /// round the frame, not over the text.
    pub frame: Option<[f32; 4]>,
}
/// The focused text field of a screen that keeps its values as `String`s
/// (the world list's search, world names, seeds, and the server screens): the `EditBox` state that
/// outlives a frame, its cursor, selection and scroll.
#[derive(Clone)]
pub struct Caret {
    field: Option<crate::clipboard::FieldId>,
    edit: EditBox,
    /// The last click's time and field, for double clicks.
    last_click: Option<(Instant, crate::clipboard::FieldId)>,
    /// The button is held since a press on the field (`onDrag`).
    held: bool,
}
impl Default for Caret {
    fn default() -> Self {
        Self {
            field: None,
            edit: EditBox::new(0.0, 0.0, 200.0, 20.0),
            last_click: None,
            held: false,
        }
    }
}
impl Caret {
    /// The box for field `id` holding `value`. A field newly focused, or
    /// whose value changed elsewhere, starts with its cursor at the end.
    fn sync(&mut self, id: crate::clipboard::FieldId, value: &str, max: usize) -> &mut EditBox {
        self.edit.max_length = max;
        if self.field != Some(id) || self.edit.value != value {
            self.edit.value = value.to_owned();
            self.edit.move_cursor_to_end(false);
            if self.field != Some(id) {
                self.edit.display = 0;
                self.field = Some(id);
            }
        }
        &mut self.edit
    }
    /// Edit field `id`'s `value` through its box; the value is written back.
    pub fn edit<R>(
        &mut self,
        id: crate::clipboard::FieldId,
        value: &mut String,
        max: usize,
        f: impl FnOnce(&mut EditBox) -> R,
    ) -> R {
        let edit = self.sync(id, value, max);
        let result = f(edit);
        value.clone_from(&edit.value);
        result
    }
    /// A press on field `id` at GUI `x` (`EditBox.onClick`): a second press
    /// within 250 ms is a double click (`MouseHandler`).
    pub fn press(
        &mut self,
        atlas: &HudAtlas,
        (id, value, max): (crate::clipboard::FieldId, &mut String, usize),
        rect: [f32; 4],
        x: f32,
        shift: bool,
    ) {
        let now = Instant::now();
        let double = self
            .last_click
            .is_some_and(|(at, field)| field == id && now.duration_since(at).as_millis() < 250);
        self.last_click = Some((now, id));
        self.held = true;
        self.edit(id, value, max, |edit| {
            [edit.x, edit.y, edit.width, edit.height] = rect;
            edit.click(atlas, x, shift, double);
        });
    }
    /// The pointer moved with the button held after a press on field `id`.
    pub fn drag(
        &mut self,
        atlas: &HudAtlas,
        (id, value, max): (crate::clipboard::FieldId, &mut String, usize),
        x: f32,
    ) -> bool {
        if self.held && self.last_click.is_some_and(|(_, field)| field == id) {
            self.edit(id, value, max, |edit| edit.drag_to(atlas, x));
            return true;
        }
        false
    }
    /// The button was released: drags no longer select.
    pub fn release(&mut self) -> bool {
        std::mem::take(&mut self.held)
    }
    /// Draw field `id` at `rect`: the focused one with its caret, the others
    /// showing the end of their text.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        (id, value, max): (crate::clipboard::FieldId, &str, usize),
        rect: [f32; 4],
        focused: bool,
        focused_at: Instant,
    ) {
        self.draw_color(
            batch,
            atlas,
            (id, value, max),
            rect,
            focused,
            focused_at,
            rgba(224, 224, 224, 255),
        );
    }
    /// [`Self::draw`] with the text in `color` (`EditBox.setTextColor`): the
    /// settings tab turns an invalid Realm name red.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_color(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        (id, value, max): (crate::clipboard::FieldId, &str, usize),
        rect: [f32; 4],
        focused: bool,
        focused_at: Instant,
        color: u32,
    ) {
        let mut idle;
        let edit = if focused {
            self.sync(id, value, max)
        } else {
            idle = EditBox::new(0.0, 0.0, 0.0, 0.0);
            idle.max_length = max;
            idle.set_value(value);
            &mut idle
        };
        [edit.x, edit.y, edit.width, edit.height] = rect;
        edit.focused = focused;
        edit.text_color = color;
        if edit.focused_at < focused_at {
            edit.focused_at = focused_at;
        }
        edit.draw(batch, atlas, None);
    }
}

/// `EditBox.extractWidgetRenderState` for Sunrise's append-only fields,
/// unbordered and with the cursor at the end: the text from (x, y), the
/// highlight when Select All covers the value (`invert_text` as
/// `setInvertHighlightedTextColor`), and the cursor, blinking from when the
/// field took the focus (`TextCursorUtils.isCursorVisible`): an underscore,
/// or a bar once the value is `max_chars` long. `shadow` is `setTextShadow`.
#[allow(clippy::too_many_arguments)]
pub fn append_field(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    value: &str,
    (x, y, width): (f32, f32, f32),
    (color, shadow): (u32, bool),
    max_chars: usize,
    selected: bool,
    invert_text: bool,
    focused_ms: u128,
) {
    let mut cursor_x = x;
    if !value.is_empty() {
        batch.text(atlas, value, x, y, color, shadow);
        cursor_x += HudBatch::text_width(atlas, value) + 1.0;
    }
    let insert = utf16_len(value) >= max_chars;
    if insert {
        cursor_x -= 1.0;
    }
    if selected && !value.is_empty() {
        let right = x + width;
        let (x0, x1) = (cursor_x.min(right), (x - 1.0).min(right));
        batch.text_highlight(atlas, (x1, y - 1.0, x0 - x1, 11.0), invert_text);
    }
    if (focused_ms / 300).is_multiple_of(2) {
        if insert {
            batch.fill(atlas, cursor_x, y - 1.0, 1.0, 11.0, color);
        } else {
            batch.text(atlas, "_", cursor_x, y, color, shadow);
        }
    }
}
// The editing core's helpers, shared with mods' text fields (`mod_api::client::widgets`).
use mod_api::client::widgets::byte_index;
pub use mod_api::client::widgets::{
    char_len, java_whitespace, multiline_word_position, utf16_len, utf16_prefix, word_position,
};
/// `EditBox.deleteWords(dir)` for an append-only field, whose caret is at the
/// end: removes the word in that direction. True when the value changed.
pub fn delete_words(value: &mut String, dir: isize) -> bool {
    let len = char_len(value);
    let to = word_position(value, dir, len);
    if to == len {
        return false;
    }
    value.truncate(byte_index(value, to));
    true
}
impl crate::clipboard::Editable for EditBox {
    fn select_all(&mut self) {
        self.move_cursor_to_end(false);
        self.highlight = 0;
    }
    fn selected_text(&self) -> String {
        self.edit.selected_text()
    }
    fn insert(&mut self, text: &str) -> bool {
        let before = self.value.clone();
        self.insert_text(text);
        self.value != before
    }
}
impl std::ops::Deref for EditBox {
    type Target = mod_api::client::widgets::TextEdit;
    fn deref(&self) -> &Self::Target {
        &self.edit
    }
}
impl std::ops::DerefMut for EditBox {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.edit
    }
}
/// Per-draw visual and narration parameters for [`EditBox::draw_mounted_at`].
#[derive(Clone, Copy)]
pub struct EditBoxDrawStyle<'a> {
    pub active: bool,
    pub alpha: f32,
    pub tab_order_group: i32,
    pub tooltip_hint: Option<&'a str>,
    /// `EditBox.TextFormatter`: each visible run of the value and its character offset, to the
    /// text drawn in its place. Narration reads the raw value.
    pub formatter: Option<&'a dyn Fn(&str, usize) -> Text>,
}

impl std::fmt::Debug for EditBoxDrawStyle<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditBoxDrawStyle")
            .field("active", &self.active)
            .field("alpha", &self.alpha)
            .field("tab_order_group", &self.tab_order_group)
            .field("tooltip_hint", &self.tooltip_hint)
            .field("formatter", &self.formatter.is_some())
            .finish()
    }
}

impl Default for EditBoxDrawStyle<'_> {
    fn default() -> Self {
        Self {
            active: true,
            alpha: 1.0,
            tab_order_group: 0,
            tooltip_hint: None,
            formatter: None,
        }
    }
}

impl EditBox {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            edit: mod_api::client::widgets::TextEdit::default(),
            display: 0,
            bordered: true,
            x,
            y,
            width,
            height,
            focused: true,
            focused_at: Instant::now(),
            suggestion: None,
            text_color: rgba(224, 224, 224, 255),
            centered: false,
            text_color_uneditable: rgba(112, 112, 112, 255),
            editable: true,
            message: String::new(),
            invert_highlighted_text_color: true,
            frame: None,
        }
    }
    pub fn inner_width(&self) -> f32 {
        if self.bordered {
            self.width - 8.0
        } else {
            self.width
        }
    }
    pub fn text_x(&self) -> f32 {
        if self.bordered { self.x + 4.0 } else { self.x }
    }
    pub fn text_y(&self) -> f32 {
        if self.bordered {
            self.y + ((self.height - 8.0) / 2.0).floor()
        } else {
            self.y
        }
    }
    /// `EditBox.updateTextPosition`: where the text starts, `(width - text
    /// width) / 2` in for a centred box (vanilla's `textX`), else at
    /// `text_x` (4 in from a border).
    pub fn text_start_x(&self, text_width: f32) -> f32 {
        if self.centered {
            self.x + ((self.width - text_width) / 2.0).floor()
        } else {
            self.text_x()
        }
    }
    pub fn reset_blink(&mut self) {
        self.reset_blink_at(Instant::now());
    }
    /// Start the visible phase at the supplied instant.
    pub fn reset_blink_at(&mut self, now: Instant) {
        self.focused_at = now;
    }
    /// The caret is showing (`EditBox`'s blink, on for 300 ms of every 600).
    pub fn cursor_visible(&self) -> bool {
        self.cursor_visible_at(Instant::now())
    }
    fn cursor_visible_at(&self, now: Instant) -> bool {
        self.focused
            && (now.saturating_duration_since(self.focused_at).as_millis() / 300).is_multiple_of(2)
    }
    /// After the core moved the cursor once: scroll to it and restart the blink, as
    /// `EditBox.moveCursorTo` does.
    fn moved(&mut self) {
        self.scroll_to(self.edit.cursor);
        self.reset_blink();
    }
    pub fn set_value(&mut self, value: &str) {
        self.edit.set_value(value);
        self.moved();
    }
    /// EditBox.insertText: replace the selection, respecting the maximum
    /// length. The limit is in UTF-16 code units, as Java's `String.length()`
    /// counts them.
    pub fn insert_text(&mut self, text: &str) {
        if !self.editable {
            return;
        }
        self.edit.insert_text(text);
        self.moved();
    }
    /// Delete `n` characters (negative: backwards) or the selection. A
    /// read-only box consumes the key without changing its value.
    pub fn delete_chars(&mut self, n: isize) {
        if !self.editable {
            return;
        }
        self.edit.delete_chars(n);
        self.moved();
    }
    pub fn set_cursor(&mut self, pos: usize, select: bool) {
        self.edit.set_cursor(pos, select);
        self.moved();
    }
    pub fn move_cursor_to_end(&mut self, select: bool) {
        self.edit.move_cursor_to_end(select);
        self.moved();
    }
    /// EditBox.findClickedPositionInText: the character boundary under GUI `x`.
    pub fn position_at(&mut self, atlas: &HudAtlas, x: f32) -> usize {
        self.layout(atlas);
        let rest: String = self.value.chars().skip(self.display).collect();
        let shown: String = rest
            .chars()
            .take(atlas.font.fit(&rest, self.inner_width()))
            .collect();
        let start = self.text_start_x(atlas.font.width_text(&Text::literal(shown.as_str())));
        let room = (x.floor() - start).min(self.inner_width());
        self.display + atlas.font.fit(&rest, room)
    }
    /// EditBox.onClick: the cursor to the pointer, extending the selection
    /// with Shift; a double click selects the word under it (`selectWord`).
    pub fn click(&mut self, atlas: &HudAtlas, x: f32, shift: bool, double: bool) {
        let pos = self.position_at(atlas, x);
        if double {
            let (start, end) = self.edit.word_at(pos);
            self.set_cursor(start, false);
            self.set_cursor(end, true);
        } else {
            self.set_cursor(pos, shift);
        }
    }
    /// `MultilineTextField.selectWordAtCursor` on a book page: the word before
    /// the cursor is selected, its end found past non-whitespace only
    /// (`getWordEndPosition`).
    pub fn select_word_at_cursor(&mut self) {
        let begin = multiline_word_position(&self.value, -1, self.cursor);
        let end = begin
            + self
                .value
                .chars()
                .skip(begin)
                .take_while(|c| !java_whitespace(*c))
                .count();
        self.set_cursor(begin, false);
        self.set_cursor(end, true);
    }
    /// EditBox.onDrag: the selection follows the pointer.
    pub fn drag_to(&mut self, atlas: &HudAtlas, x: f32) {
        let pos = self.position_at(atlas, x);
        self.set_cursor(pos, true);
    }
    fn scroll_to(&mut self, pos: usize) {
        // EditBox.scrollTo without font access is completed in `layout`.
        self.display = self.display.min(char_len(&self.value));
        if pos == self.display && pos > 0 {
            // A cursor on the first shown character steps back about a field's width
            // (`displayPos -= plainSubstrByWidth(value, width, true).length()`): `layout` scrolls
            // forward from the start until the cursor is at the right edge.
            self.display = 0;
        } else if pos < self.display {
            self.display = pos;
        }
    }
    fn layout(&mut self, atlas: &HudAtlas) {
        let len = char_len(&self.value);
        self.display = self.display.min(len);
        let (value, inner) = (self.value.clone(), self.inner_width());
        let visible = |d: usize| -> usize {
            let rest: String = value.chars().skip(d).collect();
            atlas.font.fit(&rest, inner)
        };
        while self.cursor > self.display + visible(self.display) && self.display < len {
            self.display += 1;
        }
        if self.cursor < self.display {
            self.display = self.cursor;
        }
    }
    /// Keyboard editing shared by every text field. Returns true if handled.
    pub fn key(&mut self, key: winit::keyboard::KeyCode, ctrl: bool, shift: bool) -> bool {
        use mod_api::client::widgets::EditKey;
        use winit::keyboard::KeyCode as K;
        let key = match key {
            K::Backspace => EditKey::Backspace,
            K::Delete => EditKey::Delete,
            K::ArrowLeft => EditKey::Left,
            K::ArrowRight => EditKey::Right,
            K::Home => EditKey::Home,
            K::End => EditKey::End,
            K::KeyA => EditKey::SelectAll,
            _ => return false,
        };
        if !self.editable && matches!(key, EditKey::Backspace | EditKey::Delete) {
            return true;
        }
        let handled = self.edit.key(key, ctrl, shift);
        if handled {
            self.moved();
        }
        handled
    }
    /// Ctrl+A/C/V/X (`EditBox.keyPressed`). True when the value changed.
    pub fn shortcut(
        &mut self,
        shortcut: crate::clipboard::EditShortcut,
        clipboard: &mut dyn crate::clipboard::Clipboard,
    ) -> bool {
        use crate::clipboard::EditShortcut;
        if !self.editable {
            match shortcut {
                // EditBox.keyPressed: Cut copies the selection, then does not
                // take it out of a read-only box.
                EditShortcut::Cut => {
                    clipboard.set(&self.selected_text());
                    return false;
                }
                EditShortcut::Paste => return false,
                EditShortcut::SelectAll | EditShortcut::Copy => {}
            }
        }
        let before = self.value.clone();
        crate::clipboard::apply(self, shortcut, clipboard);
        self.reset_blink();
        self.value != before
    }
    /// The first shown character after scrolling to the cursor, and the
    /// milliseconds since the field was focused (the cursor's blink).
    pub fn view_state(&mut self, atlas: &HudAtlas) -> (usize, u64) {
        self.layout(atlas);
        (self.display, self.focused_at.elapsed().as_millis() as u64)
    }
    /// Draw the field; `format` styles the visible text (command colouring).
    pub fn draw(&mut self, batch: &mut HudBatch, atlas: &HudAtlas, format: Option<&Text>) {
        self.draw_at(batch, atlas, format, Instant::now());
    }
    /// Draw the field with the blink phase sampled at this frame's instant.
    pub fn draw_at(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        format: Option<&Text>,
        now: Instant,
    ) {
        self.draw_skinned_caret(batch, atlas, format, self.cursor_visible_at(now), None);
    }
    /// Draw with a custom nine-slice background and the field's own caret blink.
    pub fn draw_with_skin(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        format: Option<&Text>,
        skin: Option<&str>,
    ) {
        let caret = self.cursor_visible();
        self.draw_skinned_caret(batch, atlas, format, caret, skin);
    }
    /// Draw a mounted mod `TextField` with explicit opacity, tab order group, and tooltip hint.
    pub fn draw_mounted_at(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        now: Instant,
        style: EditBoxDrawStyle<'_>,
    ) {
        let caret = style.active && self.cursor_visible_at(now);
        self.draw_resolved(batch, atlas, None, caret, None, style);
    }
    fn draw_skinned_caret(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        format: Option<&Text>,
        caret: bool,
        skin: Option<&str>,
    ) {
        let orig_rect = [self.x, self.y, self.width, self.height];
        let msg_text = (!self.message.is_empty()).then(|| Text::literal(self.message.as_str()));
        let resolved = crate::widgets::resolve_engine_widget(crate::widgets::EngineWidgetInput {
            bucket: crate::widgets::WidgetBucket::Field,
            rect: orig_rect,
            label: msg_text.as_ref(),
            explicit_key: None,
            active: true,
            hovered: false,
            focused: self.focused,
            tab_order_group: 0,
        });
        match resolved {
            crate::widgets::ResolvedEngineWidget::Skip => {}
            crate::widgets::ResolvedEngineWidget::Unchanged => {
                self.draw_resolved(
                    batch,
                    atlas,
                    format,
                    caret,
                    skin,
                    EditBoxDrawStyle::default(),
                );
            }
            crate::widgets::ResolvedEngineWidget::Draw(props) => {
                [self.x, self.y, self.width, self.height] = props.rect;
                let prev_message = props
                    .message
                    .as_ref()
                    .map(|m| std::mem::replace(&mut self.message, m.plain()));
                self.draw_resolved(
                    batch,
                    atlas,
                    format,
                    caret && props.active,
                    skin,
                    EditBoxDrawStyle {
                        active: props.active,
                        alpha: props.alpha,
                        tab_order_group: props.tab_order_group,
                        tooltip_hint: props.tooltip_narration.as_deref(),
                        formatter: None,
                    },
                );
                if let Some(prev) = prev_message {
                    self.message = prev;
                }
                [self.x, self.y, self.width, self.height] = orig_rect;
            }
        }
    }
    fn draw_resolved(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        format: Option<&Text>,
        caret: bool,
        skin: Option<&str>,
        EditBoxDrawStyle {
            active,
            alpha,
            tab_order_group,
            tooltip_hint,
            formatter,
        }: EditBoxDrawStyle<'_>,
    ) {
        self.layout(atlas);
        if active {
            crate::widgets::target_as(
                [self.x, self.y, self.width, self.height],
                crate::widgets::Kind::Field,
            );
        }
        crate::widgets::narratable(|| {
            // EditBox.updateWidgetNarration reads the raw value; the formatter only shapes
            // what is drawn.
            let mut n = crate::widgets::Narratable::edit_box(
                self.message.clone(),
                self.value.clone(),
                [self.x, self.y, self.width, self.height],
            )
            .focused(self.focused && active)
            .order(tab_order_group);
            if let crate::widgets::What::EditBox { active: a, .. } = &mut n.what {
                *a = active;
            }
            if let Some(hint) = tooltip_hint {
                n = n.hint(hint);
            }
            n
        });
        let sprite_tint = crate::widgets::white_abgr_alpha(alpha);
        if self.bordered {
            let sprite = skin.unwrap_or(if self.focused && active {
                "widget/text_field_highlighted"
            } else {
                "widget/text_field"
            });
            nine_slice(
                batch,
                atlas,
                sprite,
                self.x,
                self.y,
                self.width,
                self.height,
                sprite_tint,
            );
        }
        let color = crate::widgets::scale_abgr_alpha(
            if self.editable && active {
                self.text_color
            } else {
                self.text_color_uneditable
            },
            alpha,
        );
        let rest: String = self.value.chars().skip(self.display).collect();
        let shown_len = atlas.font.fit(&rest, self.inner_width());
        let displayed: String = rest.chars().take(shown_len).collect();
        let rel_cursor = self.cursor as isize - self.display as isize;
        let on_screen = rel_cursor >= 0 && rel_cursor as usize <= shown_len;
        let show_cursor = caret && on_screen;
        let styled = |from: usize, to: usize| -> Text {
            if let Some(f) = formatter {
                let run: String = displayed.chars().skip(from).take(to - from).collect();
                return f(&run, self.display + from);
            }
            match format {
                Some(t) => t.slice(self.display + from, self.display + to),
                None => Text::literal(
                    displayed
                        .chars()
                        .skip(from)
                        .take(to - from)
                        .collect::<String>(),
                ),
            }
        };
        let start = if self.centered {
            self.text_start_x(atlas.font.width_text(&Text::literal(displayed.as_str())))
        } else {
            self.text_x()
        };
        let (tx, ty) = (start, self.text_y());
        let mut draw_x = tx;
        if !displayed.is_empty() {
            let half = if on_screen {
                rel_cursor as usize
            } else {
                shown_len
            };
            let t = styled(0, half);
            batch.text_styled(atlas, &t, draw_x, ty, color, true);
            draw_x += atlas.font.width_text(&t) + 1.0;
        }
        // EditBox.extractWidgetRenderState: `value.length() >= maxLength`
        // is Java's length, so the caret turns into a bar at the unit count.
        let insert =
            self.cursor < char_len(&self.value) || utf16_len(&self.value) >= self.max_length;
        let mut cursor_x = draw_x;
        if !on_screen {
            cursor_x = if rel_cursor > 0 { tx + self.width } else { tx };
        } else if insert {
            cursor_x -= 1.0;
            draw_x -= 1.0;
        }
        if !displayed.is_empty() && on_screen && (rel_cursor as usize) < shown_len {
            batch.text_styled(
                atlas,
                &styled(rel_cursor as usize, shown_len),
                draw_x,
                ty,
                color,
                true,
            );
        }
        if !insert && let Some(s) = &self.suggestion {
            batch.text(atlas, s, cursor_x - 1.0, ty, rgba(128, 128, 128, 255), true);
        }
        let rel_highlight =
            (self.highlight as isize - self.display as isize).clamp(0, shown_len as isize) as usize;
        if rel_highlight as isize != rel_cursor {
            let hx = tx
                + atlas
                    .font
                    .width(&displayed.chars().take(rel_highlight).collect::<String>());
            // textHighlight between the cursor and the anchor, clipped at the right edge.
            let right = self.x + self.width;
            let (x0, x1) = (cursor_x.min(right), (hx - 1.0).min(right));
            let (a, b) = (x0.min(x1), x0.max(x1));
            batch.text_highlight(
                atlas,
                (a, ty - 1.0, b - a, 11.0),
                self.invert_highlighted_text_color,
            );
        }
        if show_cursor {
            if insert {
                batch.fill(atlas, cursor_x, ty - 1.0, 1.0, 11.0, color);
            } else {
                batch.text(atlas, "_", cursor_x, ty, color, true);
            }
        }
        if self.focused {
            crate::preedit::report_field([self.x, self.y, self.width, self.height]);
            crate::preedit::report_caret(cursor_x, ty, 10.0);
        }
    }
    /// Character index under GUI x (mouse click).
    pub fn index_at(&self, atlas: &HudAtlas, x: f32) -> usize {
        let rest: String = self.value.chars().skip(self.display).collect();
        self.display + atlas.font.fit(&rest, (x - self.text_x()).max(0.0))
    }
    /// GUI x of a character index (EditBox.getScreenX).
    pub fn screen_x(&self, atlas: &HudAtlas, index: usize) -> f32 {
        if index > char_len(&self.value) {
            return self.x;
        }
        let shown: String = self
            .value
            .chars()
            .skip(self.display)
            .take(index.saturating_sub(self.display))
            .collect();
        self.text_x() + atlas.font.width(&shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen_draw::scroll_position;
    use std::path::Path;

    #[test]
    fn notes_after_a_sprites_metadata_keep_its_nine_slice() {
        // Gson stops reading after the first value, so vanilla keeps this nine slice
        // (CozyUI+'s highlighted button, #3046).
        let root = std::env::temp_dir().join(format!("sunrise-ui-meta-{}", std::process::id()));
        let widget = root.join("assets/minecraft/textures/gui/sprites/widget");
        std::fs::create_dir_all(&widget).unwrap();
        std::fs::write(
            widget.join("button_highlighted.png.mcmeta"),
            "{\"gui\": {\"scaling\": {\"type\": \"nine_slice\", \"width\": 80, \"height\": 20,\n\
             \"border\": {\"left\": 34, \"top\": 8, \"right\": 34, \"bottom\": 8}}}}\n\n// 0  10\n// 1  8\n",
        )
        .unwrap();
        let text = std::fs::read(widget.join("button_highlighted.png.mcmeta")).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let Some(SpriteMetadata::Scaled(Scaling::NineSlice(slice))) = parse_sprite_metadata(&text)
        else {
            panic!("not a nine slice");
        };
        assert_eq!(
            (slice.width, slice.height, slice.border),
            (80, 20, [34, 8, 34, 8])
        );
    }

    /// The quads' destination rectangles and their UVs.
    fn quads(batch: &HudBatch) -> Vec<([f32; 4], [f32; 4])> {
        batch
            .vertices
            .chunks(6)
            .map(|q| {
                let (a, c) = (q[0], q[2]);
                (
                    [a.pos[0], a.pos[1], c.pos[0], c.pos[1]],
                    [a.uv[0], a.uv[1], c.uv[0], c.uv[1]],
                )
            })
            .collect()
    }
    /// Destination and UV rectangles equal to within f32 rounding.
    fn assert_quad(actual: ([f32; 4], [f32; 4]), expected: ([f32; 4], [f32; 4])) {
        let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        assert!(
            close(actual.0, expected.0) && close(actual.1, expected.1),
            "{actual:?} != {expected:?}"
        );
    }
    /// A sprite filling the atlas, `w x h` texels as a 32x pack draws it.
    fn sprite(w: u32, h: u32) -> Rect {
        Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w,
            h,
        }
    }
    /// `decode_metadata` on a `.png.mcmeta`'s text.
    fn decode(json: &str) -> Result<Option<Scaling>, ()> {
        decode_metadata(&serde_json::from_str::<Box<RawValue>>(json).unwrap())
    }
    fn faithful(json: &str) -> NineSlice {
        let Ok(Some(Scaling::NineSlice(n))) = decode(json) else {
            panic!("no nine slice");
        };
        n
    }
    #[test]
    fn centered_label_matches_vanilla_integer_center() {
        // Even box, odd text: (w - width) / 2 floors one pixel left of w/2 - width/2.
        assert_eq!(centered_left(0.0, 200.0, 9.0), 96.0);
        assert_eq!(centered_left(0.0, 200.0, 8.0), 96.0);
        assert_eq!(centered_left(10.0, 196.0, 9.0), 104.0);
        assert_eq!(centered_left(2.0, 196.0, 7.0), 97.0);
    }
    /// `defaultScrollingHelper`: one period every `max(overflow * 0.5, 3)`
    /// seconds, a full sine: the label starts with its end showing, shows its
    /// start half a period later, and never slides past either end.
    #[test]
    fn an_overflowing_label_slides_from_its_end_to_its_start_and_back() {
        let overflow = 40.0;
        // max(40 * 0.5, 3) = 20 s.
        assert_eq!(scroll_position(overflow, 0), 40.0);
        assert_eq!(scroll_position(overflow, 10_000), 0.0);
        assert_eq!(scroll_position(overflow, 20_000), 40.0);
        // A label one pixel too wide waits the floor of three seconds.
        assert_eq!(scroll_position(1.0, 1_500), 0.0);
        assert_eq!(scroll_position(1.0, 0), 1.0);
        // Java `Math.sin`/`Math.cos` give 7.745040016214215 for overflow 149 at
        // 176 938 ms; the host's trig gives ...223, so the old formula fails.
        assert_eq!(scroll_position(149.0, 176_938), 7.745040016214215);
        for ms in 0..40_000 {
            let offset = scroll_position(overflow, ms);
            assert!((0.0..=40.0).contains(&offset), "{ms} ms: {offset}");
        }
    }

    fn atlas() -> HudAtlas {
        HudAtlas::build(&sunrise_assets::resource_source::ResourceSource::directory(
            (std::path::Path::new("/nonexistent/sunrise-test-assets")).to_owned(),
        ))
        .unwrap()
    }

    #[test]
    fn oversized_tiled_nine_slice_extracts_only_visible_tiles_in_phase() {
        let mut batch = HudBatch::scratch([8, 5]);
        let sprite = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.75,
            v1: 0.5,
            w: 3,
            h: 2,
        };
        draw_nine_slice(
            &mut batch,
            sprite,
            NineSlice {
                width: 3,
                height: 2,
                border: [0; 4],
                stretch_inner: false,
            },
            [-536_870_912.0, 1.0, i32::MAX as f32, 6.0],
            u32::MAX,
        );
        let tiles = quads(&batch);
        assert_eq!(tiles.len(), 8);
        assert_eq!(tiles[0], ([0.0, 1.0, 1.0, 3.0], [0.5, 0.0, 0.75, 0.5]));
        assert_eq!(tiles[1], ([0.0, 3.0, 1.0, 5.0], [0.5, 0.0, 0.75, 0.5]));
        assert_eq!(tiles[2], ([1.0, 1.0, 4.0, 3.0], [0.0, 0.0, 0.75, 0.5]));
        assert_eq!(tiles[7], ([7.0, 3.0, 8.0, 5.0], [0.0, 0.0, 0.25, 0.5]));
    }

    #[test]
    fn button_art_selects_the_state_then_its_fallbacks() {
        let mut atlas = atlas();
        let scaling = Some(Scaling::NineSlice(NineSlice {
            width: 16,
            height: 16,
            border: [2, 3, 4, 5],
            stretch_inner: true,
        }));
        for (n, name) in [
            "test:normal",
            "test:hover",
            "test:disabled",
            "widget/button",
            "widget/button_highlighted",
            "widget/button_disabled",
        ]
        .into_iter()
        .enumerate()
        {
            atlas.gui.insert(
                name.into(),
                GuiSprite::Present {
                    rect: Rect {
                        u0: n as f32 / 8.0,
                        v0: 0.0,
                        u1: (n as f32 + 0.5) / 8.0,
                        v1: 0.25,
                        w: 16,
                        h: 16,
                    },
                    scaling,
                },
            );
        }
        atlas.gui.insert("test:removed".into(), GuiSprite::Missing);
        let draw = |active, highlighted, sprites: Option<&ButtonSprites>| {
            let mut batch = HudBatch::scratch([640, 480]);
            button_as(
                &mut batch,
                &atlas,
                [10.0, 20.0, 14.0, 15.0],
                &Text::empty(),
                active,
                highlighted,
                sprites,
                |rect| crate::widgets::Narratable::button("", rect, active),
            );
            batch
        };
        let mut art = ButtonSprites::new("test:normal");
        art.highlighted = Some("test:hover".into());
        art.disabled = Some("test:disabled".into());
        for (active, highlighted, u) in
            [(true, false, 0.0), (true, true, 0.125), (false, true, 0.25)]
        {
            assert_eq!(
                quads(&draw(active, highlighted, Some(&art))),
                [([10.0, 20.0, 24.0, 35.0], [u, 0.0, u + 0.0625, 0.25])],
                "custom art stretches even when its atlas entry has nine-slice metadata",
            );
        }
        for fallback in [None, Some("test:unknown"), Some("test:removed")] {
            art.highlighted = fallback.map(str::to_owned);
            art.disabled = fallback.map(str::to_owned);
            for active in [true, false] {
                assert_eq!(
                    quads(&draw(active, true, Some(&art))),
                    [([10.0, 20.0, 24.0, 35.0], [0.0, 0.0, 0.0625, 0.25])],
                    "state sprite {fallback:?} should fall back to normal (active={active})",
                );
            }
        }
        art.normal = "test:also_missing".into();
        for (active, highlighted, vanilla_u) in [
            (true, false, 0.375),
            (true, true, 0.5),
            (false, true, 0.625),
        ] {
            let vanilla = draw(active, highlighted, None);
            let slices = quads(&vanilla);
            assert_eq!(slices.len(), 9);
            // The 2×3 top-left corner keeps its size; the centre fills the inner 8×7.
            assert!(slices.contains(&(
                [10.0, 20.0, 12.0, 23.0],
                [vanilla_u, 0.0, vanilla_u + 2.0 / 256.0, 3.0 / 64.0],
            )));
            assert!(slices.contains(&(
                [12.0, 23.0, 20.0, 30.0],
                [
                    vanilla_u + 2.0 / 256.0,
                    3.0 / 64.0,
                    vanilla_u + 12.0 / 256.0,
                    11.0 / 64.0
                ],
            )));
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&draw(active, highlighted, Some(&art)).vertices),
                bytemuck::cast_slice::<_, u8>(&vanilla.vertices),
            );
        }
    }

    #[test]
    fn button_label_offset_moves_text_without_moving_the_overflow_clip() {
        let atlas = atlas();
        let short = Text::literal("Run");
        let button_text = |art: Option<&ButtonSprites>| {
            let mut batch = HudBatch::scratch([640, 480]);
            button_as(
                &mut batch,
                &atlas,
                [10.0, 20.0, 100.0, 20.0],
                &short,
                true,
                false,
                art,
                |rect| crate::widgets::Narratable::button("Run", rect, true),
            );
            batch.vertices
        };
        let centered = button_text(None);
        let mut art = ButtonSprites::new("test:missing");
        art.label_offset = [2.0, -1.0];
        let shifted = button_text(Some(&art));
        assert!(!centered.is_empty());
        assert_eq!(centered.len(), shifted.len());
        for (a, b) in centered.iter().zip(&shifted) {
            assert_eq!(b.pos, [a.pos[0] + 2.0, a.pos[1] - 1.0]);
        }
        art.label_offset = [f32::NAN, -1.0];
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&button_text(Some(&art))),
            bytemuck::cast_slice::<_, u8>(&centered),
        );

        let mut batch = HudBatch::scratch([640, 480]);
        scrolling_text_with_offset(
            &mut batch,
            &atlas,
            &Text::literal("MMMMMMMMMMMM"),
            LabelPlacement {
                center_x: 17.0,
                clip: [10.0, 20.0, 24.0, 40.0],
                offset: Some([5.0, 10.0]),
            },
            0,
            u32::MAX,
        );
        // Twelve missing glyphs advance 72 px. At time zero the 58 px overrun is fully
        // scrolled, so glyph 10 starts at x = 10 - 58 + 5 + 9*6 = 11, y = (20 + 40 - 9) / 2 + 1 + 10 = 36.
        // Its 5×8 SpecialGlyphs.MISSING quad keeps its whole box and UVs to y = 44, and the
        // unshifted clip [10, 20, 24, 40] is its scissor, as `GuiRenderer.executeDraw` leaves
        // geometry whole and gates the fragments. Its shadow at (12, 37) takes the same scissor.
        let missing = atlas.font.missing_rect().expect("missing glyph sprite");
        let whole = [missing.u0, missing.v0, missing.u1, missing.v1];
        let clip = Some([10.0, 20.0, 24.0, 40.0]);
        let drawn: Vec<_> = batch.quad_scissors().zip(quads(&batch)).collect();
        let glyph10 = drawn
            .iter()
            .find(|((bounds, _), _)| *bounds == [11.0, 36.0, 16.0, 44.0])
            .expect("offset glyph 10 whole below the unshifted clip");
        assert_eq!(glyph10.0.1, clip);
        assert_quad(glyph10.1, ([11.0, 36.0, 16.0, 44.0], whole));
        let shadow = drawn
            .iter()
            .find(|((bounds, _), _)| *bounds == [12.0, 37.0, 17.0, 45.0])
            .expect("glyph 10's shadow");
        assert_eq!(shadow.0.1, clip);
        assert!(
            batch
                .visible_quads()
                .flatten()
                .all(|[x0, y0, x1, y1]| { 10.0 <= x0 && x1 <= 24.0 && 20.0 <= y0 && y1 <= 40.0 })
        );
    }

    /// `defaultScrollingHelper` draws an overflowing label from `left` less the
    /// integer part of the slide, so it shows its end first and its start half
    /// a period later, and it moves a whole pixel at a time.
    #[test]
    fn an_overflowing_label_is_drawn_left_less_the_integer_slide() {
        // max(40 * 0.5, 3) = 20 s: at 0 s the whole overflow is slid, at 10 s none.
        assert_eq!(scrolled_left(10.0, 40.0, 0), -30.0);
        assert_eq!(scrolled_left(10.0, 40.0, 10_000), 10.0);
        // At 1 s the slide is between 39.5 and 40 px: truncate to 39, not 40.
        assert_eq!(scrolled_left(10.0, 40.0, 1_000), -29.0);
    }

    /// Slide in whole pixels, from vanilla 26.3's own `defaultScrollingHelper`
    /// arithmetic (`Math.sin`/`Math.cos`, `(int) pos`) run on a JVM, at fixed clocks.
    #[test]
    fn the_slide_matches_vanilla_at_fixed_clock_values() {
        #[rustfmt::skip]
        let vanilla: [(i32, i64, i32); 35] = [
            (1, 0, 1), (1, 1, 0), (1, 1234, 0), (1, 3000, 1), (1, 5000, 0), (1, 17777, 0), (1, 123456789, 0),
            (6, 0, 6), (6, 1, 5), (6, 1234, 0), (6, 3000, 6), (6, 5000, 0), (6, 17777, 5), (6, 123456789, 2),
            (40, 0, 40), (40, 1, 39), (40, 1234, 39), (40, 3000, 35), (40, 5000, 20), (40, 17777, 38), (40, 123456789, 34),
            (58, 0, 58), (58, 1, 57), (58, 1234, 57), (58, 3000, 56), (58, 5000, 48), (58, 17777, 2), (58, 123456789, 54),
            (100, 0, 100), (100, 1, 100), (100, 1234, 99), (100, 3000, 99), (100, 5000, 97), (100, 17777, 8), (100, 123456789, 92),
        ];
        for (overflow, ms, slid) in vanilla {
            assert_eq!(
                scrolled_left(7.0, overflow as f32, ms),
                7.0 - slid as f32,
                "overflow {overflow} at {ms} ms"
            );
        }
    }

    /// First glyph position of `label` drawn by [`button`] at `rect`.
    fn label_origin(rect: [f32; 4], label: &str) -> [f32; 2] {
        let atlas = atlas();
        let mut batch = HudBatch::scratch([640, 480]);
        let [x, y, w, h] = rect;
        button(
            &mut batch,
            &atlas,
            x,
            y,
            w,
            h,
            &Text::literal(label),
            true,
            false,
        );
        let mut text = batch.vertices.iter().filter(|v| v.text == 1);
        let first = text.next().expect("label glyphs").pos;
        let (mut lo_x, mut lo_y) = (first[0], first[1]);
        for v in text {
            lo_x = lo_x.min(v.pos[0]);
            lo_y = lo_y.min(v.pos[1]);
        }
        [lo_x, lo_y]
    }

    /// Top-left of the glyphs `text_styled` draws for `label` at `x, y`.
    fn glyph_origin(atlas: &HudAtlas, label: &str, x: f32, y: f32) -> [f32; 2] {
        let mut batch = HudBatch::scratch([640, 480]);
        batch.text_styled(
            atlas,
            &Text::literal(label).resolved(),
            x,
            y,
            u32::MAX,
            true,
        );
        let glyphs = || batch.vertices.iter().filter(|v| v.text == 1);
        [
            glyphs().map(|v| v.pos[0]).fold(f32::INFINITY, f32::min),
            glyphs().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min),
        ]
    }

    /// `defaultScrollingHelper`'s `textTop = (top + bottom - 9) / 2 + 1` is Java
    /// `int` arithmetic: a 15 px button at y = 20 starts its label at 24, and a
    /// negative sum truncates toward zero. Tops are vanilla's, written out.
    #[test]
    fn a_button_label_top_follows_vanilla_integer_division() {
        let atlas = atlas();
        for (y, h, top) in [
            (20.0, 15.0, 24.0),
            (20.0, 20.0, 26.0),
            (20.0, 16.0, 24.0),
            (20.0, 17.0, 25.0),
            (-30.0, 14.0, -26.0),
            (-30.0, 15.0, -26.0),
            (-31.0, 20.0, -24.0),
            (-4.0, 4.0, -5.0),
        ] {
            assert_eq!(scrolling_text_top(y, y + h), top, "y {y} h {h}");
            // "Hi" is 12 px: centred in x 10..70 it starts at 34.
            assert_eq!(
                label_origin([10.0, y, 60.0, h], "Hi"),
                glyph_origin(&atlas, "Hi", 34.0, top),
                "y {y} h {h}"
            );
        }
    }

    /// A short label's centre is `(left + right) / 2` and its half width, both
    /// Java `int` divisions: truncated toward zero, not floored, left of 0.
    #[test]
    fn a_button_label_x_truncates_toward_zero_for_negative_origins() {
        let atlas = atlas();
        assert_eq!(atlas.font.width_text(&Text::literal("Hi").resolved()), 12.0);
        // x = -31, w = 21: left -29, right -12, (left + right) / 2 = -20 (not -21).
        assert_eq!(
            label_origin([-31.0, 0.0, 21.0, 20.0], "Hi"),
            glyph_origin(&atlas, "Hi", -26.0, 6.0)
        );
        // x = 10, w = 21: (12 + 29) / 2 = 20.
        assert_eq!(
            label_origin([10.0, 0.0, 21.0, 20.0], "Hi"),
            glyph_origin(&atlas, "Hi", 14.0, 6.0)
        );
    }

    /// An overflowing label is drawn from `left - (int) pos`, from the same top.
    #[test]
    fn an_overflowing_button_label_is_drawn_at_the_vanilla_slide() {
        let atlas = atlas();
        let label = Text::literal("MMMMMMMMMMMM");
        let width = atlas.font.width_text(&label.resolved());
        // 12 missing glyphs: 72 px in a 40 px button (36 px of room): overflow 36.
        assert_eq!(width, 72.0);
        // Vanilla at 3 000 ms: period 18 s, alpha 0.8536, (int) 30.73 = 30, so the
        // label starts at 12 - 30 = -18.
        for (y, h, top) in [(20.0, 15.0, 24.0), (-30.0, 14.0, -26.0)] {
            let mut batch = HudBatch::scratch([640, 480]);
            scrolling_text_with_offset(
                &mut batch,
                &atlas,
                &label,
                LabelPlacement {
                    center_x: 30.0,
                    clip: [12.0, y, 48.0, y + h],
                    offset: None,
                },
                3_000,
                u32::MAX,
            );
            let mut want = HudBatch::scratch([640, 480]);
            want.text_styled(&atlas, &label.resolved(), -18.0, top, u32::MAX, true);
            let end = want.vertices.len() as u32;
            assert_eq!(
                batch.scissors_in(0..end).collect::<Vec<_>>(),
                [(0..end, Some([12.0, y, 48.0, y + h]))]
            );
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&batch.vertices),
                bytemuck::cast_slice::<_, u8>(&want.vertices),
                "y {y} h {h}"
            );
        }
    }

    /// A controller reaches an icon button only through its target, and can't press a disabled one.
    #[test]
    fn an_active_icon_button_is_a_focus_target_and_a_disabled_one_is_not() {
        let atlas = atlas();
        let mut batch = HudBatch::scratch([640, 480]);
        // Whatever this thread drew before is the last frame's, then gone.
        crate::widgets::end_frame(u64::MAX - 1);
        button(
            &mut batch,
            &atlas,
            10.0,
            20.0,
            20.0,
            20.0,
            &Text::empty(),
            true,
            false,
        );
        button(
            &mut batch,
            &atlas,
            40.0,
            20.0,
            20.0,
            20.0,
            &Text::empty(),
            false,
            false,
        );
        crate::widgets::end_frame(u64::MAX);
        let targets: Vec<[f32; 4]> = crate::widgets::last_targets()
            .iter()
            .map(|t| t.rect)
            .collect();
        assert_eq!(targets, [[10.0, 20.0, 20.0, 20.0]]);
    }

    #[test]
    fn button_decorated_handles_centered_and_trailing_icons() {
        let mut atlas = atlas();
        for (n, name) in [
            "widget/button",
            "widget/button_highlighted",
            "widget/button_disabled",
            "icon/centered",
            "icon/trailing",
        ]
        .into_iter()
        .enumerate()
        {
            atlas.gui.insert(
                name.into(),
                GuiSprite::Present {
                    rect: Rect {
                        u0: n as f32 / 8.0,
                        v0: 0.0,
                        u1: (n as f32 + 0.5) / 8.0,
                        v1: 0.25,
                        w: 16,
                        h: 16,
                    },
                    scaling: None,
                },
            );
        }
        let saved = crate::widgets::take();
        crate::widgets::set_narrating(true);
        crate::widgets::end_frame(9_001);
        crate::widgets::begin_screen(|| crate::widgets::ScreenInfo::new("title", "Title"));
        let mut batch = HudBatch::scratch([640, 480]);
        // Focused-only button highlights sprite but keeps hover narration false and cursor Arrow.
        button_decorated(
            &mut batch,
            &atlas,
            [10.0, 20.0, 20.0, 20.0],
            &Text::empty(),
            ButtonVisualState {
                active: true,
                hovered: false,
                focused: true,
            },
            ButtonStyle {
                icon: Some(ButtonIcon::Centered {
                    sprite: "icon/centered",
                    size: 15.0,
                }),
                ..Default::default()
            },
            |rect| crate::widgets::Narratable::button("Language", rect, true),
        );
        assert_eq!(crate::widgets::take_cursor(), crate::widgets::Cursor::Arrow);
        // Trailing-icon hovered button requests pointing hand and records label.
        button_decorated(
            &mut batch,
            &atlas,
            [40.0, 20.0, 100.0, 20.0],
            &Text::literal("Options"),
            ButtonVisualState {
                active: true,
                hovered: true,
                focused: false,
            },
            ButtonStyle {
                icon: Some(ButtonIcon::Trailing {
                    sprite: "icon/trailing",
                    size: 16.0,
                }),
                ..Default::default()
            },
            |rect| crate::widgets::Narratable::button("Options", rect, true),
        );
        assert_eq!(
            crate::widgets::take_cursor(),
            crate::widgets::Cursor::PointingHand
        );
        crate::widgets::end_frame(9_002);
        let widgets = crate::widgets::last();
        // `widgets::record` records labelled buttons only; the empty-label icon button registers as a focus target.
        assert_eq!(widgets.len(), 1);
        assert_eq!(widgets[0].label, "Options");
        let targets: Vec<[f32; 4]> = crate::widgets::last_targets()
            .iter()
            .map(|t| t.rect)
            .collect();
        assert_eq!(targets, [[10.0, 20.0, 20.0, 20.0]]);
        let narration = crate::widgets::take_last_narration();
        assert_eq!(narration.items.len(), 2);
        assert_eq!(narration.items[0].hovered, Some(false));
        assert_eq!(narration.items[1].hovered, Some(true));
        crate::widgets::set_narrating(false);
        crate::widgets::put(saved);
    }

    #[test]
    fn unlabelled_button_collected_moved_and_hidden_via_override_table() {
        let atlas = atlas();
        let saved = crate::widgets::take();
        let draw_two = |batch: &mut HudBatch| {
            for (x, name) in [(10.0, "First"), (40.0, "Second")] {
                button_decorated(
                    batch,
                    &atlas,
                    [x, 20.0, 20.0, 20.0],
                    &Text::empty(),
                    ButtonVisualState {
                        active: true,
                        hovered: false,
                        focused: false,
                    },
                    ButtonStyle::default(),
                    |rect| crate::widgets::Narratable::button(name, rect, true),
                );
            }
        };

        let mut scratch = HudBatch::scratch([640, 480]);
        let ((), collected) = crate::widgets::with_widget_collector(|| draw_two(&mut scratch));
        assert_eq!(collected.len(), 2);
        assert_eq!(collected[0].key.key, "");
        assert_eq!(collected[0].key.occurrence, 0);
        assert!(collected[0].message.is_none());
        assert_eq!(collected[1].key.key, "");
        assert_eq!(collected[1].key.occurrence, 1);
        assert!(collected[1].message.is_none());

        let mut maps = crate::widgets::EngineOverrideMaps::default();
        maps.overrides.insert(
            collected[0].key.clone(),
            crate::widgets::EngineWidgetOverride {
                visible: Some(false),
                ..Default::default()
            },
        );
        let moved_rect = [200.0, 80.0, 20.0, 20.0];
        maps.overrides.insert(
            collected[1].key.clone(),
            crate::widgets::EngineWidgetOverride {
                rect: Some(moved_rect),
                ..Default::default()
            },
        );
        crate::widgets::end_frame(9_010);
        crate::widgets::set_narrating(true);
        crate::widgets::begin_screen(|| crate::widgets::ScreenInfo::new("test", "Test"));
        let mut batch = HudBatch::scratch([640, 480]);
        let ((), output) = crate::widgets::with_widget_overrides(
            &mut maps,
            (205.0, 85.0),
            std::time::Instant::now(),
            || draw_two(&mut batch),
        );
        crate::widgets::end_frame(9_011);
        crate::widgets::set_narrating(false);

        assert_eq!(output.hits.len(), 2);
        assert!(!output.hits[0].interactive && output.hits[0].blocks_original);
        assert!(output.hits[1].interactive && output.hits[1].blocks_original);
        assert_eq!(output.hits[1].resolved_rect, moved_rect);
        let targets: Vec<[f32; 4]> = crate::widgets::last_targets()
            .iter()
            .map(|t| t.rect)
            .collect();
        assert_eq!(targets, [moved_rect]);
        let narration = crate::widgets::take_last_narration();
        assert_eq!(narration.items.len(), 1);
        assert_eq!(narration.items[0].rect, moved_rect);
        crate::widgets::put(saved);
    }

    #[test]
    fn a_label_wider_than_its_widget_stays_inside_it() {
        let atlas = atlas();
        let label = Text::literal("Graphics API: Prefer Vulkan (Experimental)");
        assert!(atlas.font.width_text(&label.resolved()) > 96.0);
        let mut batch = HudBatch::scratch([640, 480]);
        scrolling_text_at(
            &mut batch,
            &atlas,
            &label,
            10.0,
            106.0,
            20.0,
            40.0,
            0,
            u32::MAX,
        );
        assert!(!batch.vertices.is_empty());
        for [x0, y0, x1, y1] in batch.visible_quads().flatten() {
            assert!(
                10.0 <= x0 && x1 <= 106.0 && 20.0 <= y0 && y1 <= 40.0,
                "{:?} outside the widget",
                [x0, y0, x1, y1]
            );
        }
        // A label that fits is centred and not cut: every glyph is drawn.
        let mut batch = HudBatch::scratch([640, 480]);
        let short = Text::literal("Done");
        scrolling_text_at(
            &mut batch,
            &atlas,
            &short,
            10.0,
            106.0,
            20.0,
            40.0,
            0,
            u32::MAX,
        );
        // Four 6 px advances put the start at 58 - 12 = 46; the text top is 26.
        let mut expected = HudBatch::scratch([640, 480]);
        expected.text_styled(&atlas, &short.resolved(), 46.0, 26.0, u32::MAX, true);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&batch.vertices),
            bytemuck::cast_slice::<_, u8>(&expected.vertices),
        );
    }

    /// `MenuTabButton.renderLabel` on a 24 px tab: centred on the tab, its
    /// text top at `(0 + 24 - 9) / 2 + 1 = 8` when selected and at
    /// `(3 + 24 - 9) / 2 + 1 = 10` when not; white on an active tab, selected
    /// or not, `0xA0A0A0` on an inactive one (`WithInactiveMessage`). The
    /// Statistics tabs drew every label at 8 and an active unselected one gray.
    #[test]
    fn a_tab_label_sits_lower_on_an_unselected_tab_and_is_gray_only_when_inactive() {
        let atlas = atlas();
        let label = Text::literal("Items");
        let half = (atlas.font.width_text(&label.resolved()) / 2.0).floor();
        // A 124 px tab at x = 100: `(left + right) / 2 = (101 + 223) / 2 = 162`.
        let left = 162.0 - half;
        for (selected, active, y, color) in [
            (true, true, 8.0, u32::MAX),
            (false, true, 10.0, u32::MAX),
            (false, false, 10.0, 0xFFA0_A0A0),
        ] {
            let mut tab = HudBatch::scratch([640, 480]);
            menu_tab_label(
                &mut tab,
                &atlas,
                &label,
                (100.0, 0.0, 124.0, 24.0),
                selected,
                active,
                0,
            );
            let mut want = HudBatch::scratch([640, 480]);
            want.text_styled(&atlas, &label.resolved(), left, y, color, true);
            let glyphs = |b: &HudBatch| -> Vec<([u32; 2], u32)> {
                b.vertices
                    .iter()
                    .filter(|v| v.text == 1)
                    .map(|v| ([v.pos[0].to_bits(), v.pos[1].to_bits()], v.color))
                    .collect()
            };
            assert!(!glyphs(&want).is_empty());
            assert_eq!(
                glyphs(&tab),
                glyphs(&want),
                "selected {selected}, active {active}"
            );
        }
    }

    /// `AbstractSliderButton.getSprite`/`getHandleSprite`: a focused slider
    /// whose value can't change lights its track, a hovered one or one whose
    /// value can change (Tab or Enter, or the mouse's drag) lights its handle.
    #[test]
    fn slider_sprites_follow_focus_and_the_drag() {
        // Hovered, at rest: plain track, lit handle.
        let (track, handle) = slider_sprites(true, true, false);
        assert_eq!(track, "widget/slider");
        assert_eq!(handle, "widget/slider_handle_highlighted");
        // Dragged: still a plain track, lit handle.
        let (track, handle) = slider_sprites(true, true, true);
        assert_eq!(track, "widget/slider");
        assert_eq!(handle, "widget/slider_handle_highlighted");
        // Focused with the arrow keys: the value can't change, the track lights.
        let (track, handle) = slider_sprites_ext(false, true, true, false, false);
        assert_eq!(track, "widget/slider_highlighted");
        assert_eq!(handle, "widget/slider_handle");
        // Focused with Tab, or Enter pressed on it: the value can change, the handle lights.
        let (track, handle) = slider_sprites_ext(false, true, true, true, false);
        assert_eq!(track, "widget/slider");
        assert_eq!(handle, "widget/slider_handle_highlighted");
        // Focused while the mouse drags: the track stays plain.
        let (track, _) = slider_sprites_ext(true, true, true, false, true);
        assert_eq!(track, "widget/slider");
        // Not hovered, not dragged: nothing is lit.
        let (track, handle) = slider_sprites(false, true, false);
        assert_eq!(track, "widget/slider");
        assert_eq!(handle, "widget/slider_handle");
        // An inactive slider highlights neither, even when focused.
        let (track, handle) = slider_sprites_ext(true, false, true, true, true);
        assert_eq!(track, "widget/slider");
        assert_eq!(handle, "widget/slider_handle");
    }
    #[test]
    fn separator_tiles_sample_both_rows_and_clip_the_last_column() {
        let mut batch = HudBatch::scratch([640, 480]);
        tile(
            &mut batch,
            sprite(32, 2),
            [32.0, 2.0],
            [0.0, 0.0, 32.0, 2.0],
            [0.0, 5.0, 40.0, 2.0],
            u32::MAX,
        );
        let q = quads(&batch);
        assert_eq!(q.len(), 2);
        assert_quad(q[0], ([0.0, 5.0, 32.0, 7.0], [0.0, 0.0, 1.0, 1.0]));
        assert_quad(q[1], ([32.0, 5.0, 40.0, 7.0], [0.0, 0.0, 0.25, 1.0]));
    }
    #[test]
    fn a_border_that_leaves_no_centre_slice_rejects_the_sprite() {
        // NineSlice.validate rejects 12 + 12 >= 20: the metadata fails, and SpriteResourceLoader drops the sprite.
        let json = r#"{"gui": {"scaling": {"type": "nine_slice", "width": 20, "height": 20, "border": 12}}}"#;
        assert_eq!(decode(json), Err(()));
        // 9 + 9 < 20 still leaves a centre slice.
        let json = r#"{"gui": {"scaling": {"type": "nine_slice", "width": 20, "height": 20, "border": 9}}}"#;
        assert_eq!(faithful(json).border, [9; 4]);
    }
    #[test]
    fn a_high_resolution_button_slices_in_its_gui_units() {
        // Faithful 32x's widget/button: 400x40 texels, gui.scaling 200x20.
        let n = faithful(
            r#"{"gui":{"scaling":{"type":"nine_slice","width":200,"height":20,
                "border":{"left":20,"top":4,"right":20,"bottom":4}}}}"#,
        );
        let mut batch = HudBatch::scratch([640, 480]);
        draw_nine_slice(
            &mut batch,
            sprite(400, 40),
            n,
            [10.0, 5.0, 150.0, 20.0],
            u32::MAX,
        );
        let q = quads(&batch);
        // Full height: left border, the centre tiled, right border
        // (blitNineSlicedSprite's height == nineSlice.height case).
        assert_quad(q[0], ([10.0, 5.0, 30.0, 25.0], [0.0, 0.0, 0.1, 1.0]));
        assert_quad(q[1], ([30.0, 5.0, 140.0, 25.0], [0.1, 0.0, 0.65, 1.0]));
        assert_quad(q[2], ([140.0, 5.0, 160.0, 25.0], [0.9, 0.0, 1.0, 1.0]));
        assert_eq!(q.len(), 3);
    }
    #[test]
    fn nine_slice_corners_and_a_stretched_centre() {
        // Faithful 32x's tooltip/frame: 200x200 texels, 100x100, border 12, stretched.
        let n = faithful(
            r#"{"gui":{"scaling":{"type":"nine_slice","width":100,"height":100,"border":12,"stretch_inner":true}}}"#,
        );
        let mut batch = HudBatch::scratch([640, 480]);
        draw_nine_slice(
            &mut batch,
            sprite(200, 200),
            n,
            [0.0, 0.0, 300.0, 40.0],
            u32::MAX,
        );
        let q = quads(&batch);
        assert_eq!(q.len(), 9);
        // Top left corner: 12 GUI pixels, 12/100 of the sprite.
        assert_quad(q[0], ([0.0, 0.0, 12.0, 12.0], [0.0, 0.0, 0.12, 0.12]));
        // The centre is one stretched quad (blitNineSliceInnerSegment, stretch_inner).
        assert_quad(q[7], ([12.0, 12.0, 288.0, 28.0], [0.12, 0.12, 0.88, 0.88]));
        // Bottom right corner.
        assert_quad(q[5], ([288.0, 28.0, 300.0, 40.0], [0.88, 0.88, 1.0, 1.0]));
    }
    #[test]
    fn a_sprite_drawn_at_its_own_size_is_one_quad() {
        let n = NineSlice {
            width: 50,
            height: 50,
            border: [10; 4],
            stretch_inner: false,
        };
        let mut batch = HudBatch::scratch([640, 480]);
        draw_nine_slice(
            &mut batch,
            sprite(100, 100),
            n,
            [4.0, 4.0, 50.0, 50.0],
            u32::MAX,
        );
        let q = quads(&batch);
        assert_eq!(q.len(), 1);
        assert_quad(q[0], ([4.0, 4.0, 54.0, 54.0], [0.0, 0.0, 1.0, 1.0]));
    }
    #[test]
    fn blit_sprite_nine_slices_a_sprite_whose_metadata_says_so() {
        // Vanilla's tooltip/frame: 100x100, border 10, stretched centre.
        let n = faithful(
            r#"{"gui":{"scaling":{"type":"nine_slice","width":100,"height":100,"border":10,"stretch_inner":true}}}"#,
        );
        let mut batch = HudBatch::scratch([640, 480]);
        draw_sprite(
            &mut batch,
            sprite(100, 100),
            Some(Scaling::NineSlice(n)),
            [10.0, 10.0, 160.0, 26.0],
            u32::MAX,
        );
        let q = quads(&batch);
        assert_eq!(q.len(), 9);
        // The corners keep their 10 pixels instead of stretching with the box.
        assert_quad(q[0], ([10.0, 10.0, 20.0, 20.0], [0.0, 0.0, 0.1, 0.1]));
        assert_quad(q[5], ([160.0, 26.0, 170.0, 36.0], [0.9, 0.9, 1.0, 1.0]));
    }
    #[test]
    fn blit_sprite_tiles_a_sprite_whose_metadata_says_tile() {
        // `GuiSpriteScaling.Tile` 16x16 over 40x20 (vanilla 26.3 `tile-0` in `test_gui_sprite_scaling_parity.py`):
        // whole copies from the top left, column by column, the last column and row cut to what is left.
        let tile = decode(r#"{"gui":{"scaling":{"type":"tile","width":16,"height":16}}}"#).unwrap();
        assert_eq!(
            tile,
            Some(Scaling::Tile {
                width: 16,
                height: 16
            })
        );
        let mut batch = HudBatch::scratch([640, 480]);
        draw_sprite(
            &mut batch,
            sprite(32, 32),
            tile,
            [0.0, 0.0, 40.0, 20.0],
            u32::MAX,
        );
        let expected: [([f32; 4], [f32; 4]); 6] = [
            ([0.0, 0.0, 16.0, 16.0], [0.0, 0.0, 1.0, 1.0]),
            ([0.0, 16.0, 16.0, 20.0], [0.0, 0.0, 1.0, 0.25]),
            ([16.0, 0.0, 32.0, 16.0], [0.0, 0.0, 1.0, 1.0]),
            ([16.0, 16.0, 32.0, 20.0], [0.0, 0.0, 1.0, 0.25]),
            ([32.0, 0.0, 40.0, 16.0], [0.0, 0.0, 0.5, 1.0]),
            ([32.0, 16.0, 40.0, 20.0], [0.0, 0.0, 0.5, 0.25]),
        ];
        let bits = |q: ([f32; 4], [f32; 4])| (q.0.map(f32::to_bits), q.1.map(f32::to_bits));
        assert_eq!(
            quads(&batch).into_iter().map(bits).collect::<Vec<_>>(),
            expected.into_iter().map(bits).collect::<Vec<_>>()
        );
        // `ExtraCodecs.POSITIVE_INT`: a zero size fails the codec, which drops the sprite.
        assert_eq!(
            decode(r#"{"gui":{"scaling":{"type":"tile","width":0,"height":16}}}"#),
            Err(())
        );
    }
    #[test]
    fn blit_sprite_stretches_a_sprite_without_metadata() {
        let mut batch = HudBatch::scratch([640, 480]);
        draw_sprite(
            &mut batch,
            sprite(9, 9),
            None,
            [0.0, 0.0, 27.0, 18.0],
            u32::MAX,
        );
        let q = quads(&batch);
        assert_eq!(q.len(), 1);
        assert_quad(q[0], ([0.0, 0.0, 27.0, 18.0], [0.0, 0.0, 1.0, 1.0]));
    }
    /// A GUI sprite draws as the sprite the atlas published says: an alias of a file with
    /// nine-slice or tile metadata uses that scaling, explicit stretch or a generated sprite
    /// (a cut of that file) carries none of it and stretches, and a sprite whose origin or
    /// metadata failed draws the missing sprite stretched, whatever the failed file's metadata said.
    #[test]
    fn a_sprite_is_scaled_by_the_metadata_of_the_sprite_the_atlas_published() {
        let root = std::env::temp_dir().join(format!("sunrise-ui-scaling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let textures = root.join("assets/demo/textures/gui");
        std::fs::create_dir_all(&textures).unwrap();
        std::fs::create_dir_all(root.join("assets/minecraft/atlases")).unwrap();
        let nine = r#""gui":{"scaling":{"type":"nine_slice","width":6,"height":6,"border":2,"stretch_inner":true}}"#;
        let tiled = r#""gui":{"scaling":{"type":"tile","width":6,"height":6}}"#;
        let stretched = r#""gui":{"scaling":{"type":"stretch"}}"#;
        let bad_tile = r#""gui":{"scaling":{"type":"tile","width":0,"height":6}}"#;
        for (name, mcmeta) in [
            ("panel", format!("{{{nine}}}")),
            ("tiled", format!("{{{tiled}}}")),
            ("stretched", format!("{{{stretched}}}")),
            (
                "bad",
                format!(r#"{{"animation":{{"width":4,"height":4}},{nine}}}"#),
            ),
            ("rejected", "invalid".to_owned()),
            ("rejected_tile", format!("{{{bad_tile}}}")),
        ] {
            let mut encoder = png::Encoder::new(
                std::fs::File::create(textures.join(format!("{name}.png"))).unwrap(),
                6,
                6,
            );
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[255; 6 * 6 * 4])
                .unwrap();
            std::fs::write(textures.join(format!("{name}.png.mcmeta")), mcmeta).unwrap();
        }
        std::fs::write(
            root.join("assets/minecraft/atlases/blocks.json"),
            r#"{"sources":[]}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("assets/minecraft/atlases/items.json"),
            r#"{"sources":[]}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("assets/minecraft/atlases/gui.json"),
            r#"{"sources":[
                {"type":"minecraft:single","resource":"demo:gui/panel","sprite":"demo:alias"},
                {"type":"minecraft:single","resource":"demo:gui/tiled","sprite":"demo:tiled"},
                {"type":"minecraft:single","resource":"demo:gui/stretched","sprite":"demo:stretched"},
                {"type":"minecraft:unstitch","resource":"demo:gui/panel","divisor_x":1,"divisor_y":1,
                 "regions":[{"sprite":"demo:made","x":0,"y":0,"width":6,"height":6}]},
                {"type":"minecraft:single","resource":"demo:gui/bad","sprite":"demo:failed"},
                {"type":"minecraft:single","resource":"demo:gui/rejected","sprite":"demo:rejected"},
                {"type":"minecraft:single","resource":"demo:gui/rejected_tile","sprite":"demo:rejected_tile"}]}"#,
        )
        .unwrap();
        let atlas = HudAtlas::build(&sunrise_assets::resource_source::ResourceSource::directory(
            root.clone(),
        ))
        .unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let drawn = |id: &str| {
            let mut batch = HudBatch::scratch([640, 480]);
            nine_slice(&mut batch, &atlas, id, 0.0, 0.0, 20.0, 20.0, u32::MAX);
            quads(&batch)
        };
        let hud_drawn = |id: &str| {
            let mut batch = HudBatch::scratch([640, 480]);
            crate::hud_layout::paint(
                &mut batch,
                &atlas,
                &[crate::hud_layout::GuiDraw::Sprite {
                    sprite: std::borrow::Cow::Owned(id.to_owned()),
                    x: 0,
                    y: 0,
                    w: 20,
                    h: 20,
                    region: None,
                    color: u32::MAX,
                    blend: crate::hud_layout::Blend::Textured,
                }],
            );
            quads(&batch)
        };
        // The alias carries its file's nine-slice: nine quads, the corners 2 GUI pixels.
        let alias = drawn("demo:alias");
        assert_eq!(alias.len(), 9);
        assert_eq!(alias[0].0, [0.0, 0.0, 2.0, 2.0]);
        // The tiled sprite repeats 6x6 over 20x20: 4 columns by 4 rows = 16 quads, on both UI and HUD paths.
        let tiled = drawn("demo:tiled");
        assert_eq!(tiled.len(), 16);
        assert_eq!(tiled[0].0, [0.0, 0.0, 6.0, 6.0]);
        assert_eq!(hud_drawn("demo:tiled"), tiled);
        // Explicit stretch and the generated cut draw as one stretched quad.
        for id in ["demo:stretched", "demo:made"] {
            let stretched = drawn(id);
            assert_eq!(stretched.len(), 1, "{id}");
            assert_eq!(stretched[0].0, [0.0, 0.0, 20.0, 20.0], "{id}");
        }
        // A failed origin or rejected metadata is rejected at atlas load and draws the missing sprite stretched.
        let missing = atlas.sprites[crate::hud::MISSING_SPRITE];
        for id in ["demo:failed", "demo:rejected", "demo:rejected_tile"] {
            assert!(
                matches!(atlas.gui_lookup(id), Some(GuiSprite::Missing)),
                "{id}"
            );
            for rendered in [drawn(id), hud_drawn(id)] {
                assert_eq!(rendered.len(), 1, "{id}");
                assert_eq!(
                    rendered[0].1,
                    [missing.u0, missing.v0, missing.u1, missing.v1],
                    "{id}"
                );
            }
        }
    }
    #[test]
    fn borders_shrink_to_half_the_drawn_size() {
        let n = NineSlice {
            width: 20,
            height: 20,
            border: [8; 4],
            stretch_inner: true,
        };
        let mut batch = HudBatch::scratch([640, 480]);
        // 9 wide: borders of floor(9 / 2) = 4, as vanilla's integer division.
        draw_nine_slice(
            &mut batch,
            sprite(20, 20),
            n,
            [0.0, 0.0, 9.0, 30.0],
            u32::MAX,
        );
        let q = quads(&batch);
        assert_quad(q[0], ([0.0, 0.0, 4.0, 8.0], [0.0, 0.0, 0.2, 0.4]));
        assert_quad(q[2], ([5.0, 0.0, 9.0, 8.0], [0.8, 0.0, 1.0, 0.4]));
    }
    #[test]
    fn append_fields_highlight_the_whole_value_and_blink_their_cursor() {
        use crate::hud::Blend;
        let atlas = HudAtlas::build(&sunrise_assets::resource_source::ResourceSource::directory(
            (Path::new("/nonexistent/sunrise-test-assets")).to_owned(),
        ))
        .unwrap();
        let end = 10.0 + HudBatch::text_width(&atlas, "abc") + 1.0;
        let span = |b: &HudBatch, r: &std::ops::Range<u32>| {
            let v = &b.vertices[r.start as usize..r.end as usize];
            let xs = v.iter().map(|v| v.pos[0]);
            let ys = v.iter().map(|v| v.pos[1]);
            (
                xs.clone().fold(f32::MAX, f32::min),
                xs.fold(f32::MIN, f32::max),
                ys.clone().fold(f32::MAX, f32::min),
                ys.fold(f32::MIN, f32::max),
            )
        };
        // Select All in the creative search: inverted white, then blue added,
        // from one pixel before the text to the cursor, 11 high.
        let mut b = HudBatch::scratch([854, 480]);
        append_field(
            &mut b,
            &atlas,
            "abc",
            (10.0, 20.0, 80.0),
            (u32::MAX, true),
            50,
            true,
            true,
            0,
        );
        let blends: Vec<_> = b.blends.iter().map(|(_, blend)| *blend).collect();
        assert_eq!(blends, vec![Blend::Invert, Blend::Additive]);
        for (r, _) in &b.blends {
            assert_eq!(span(&b, r), (9.0, end, 19.0, 30.0));
        }
        // The anvil keeps its text colour; 300 ms later the cursor is hidden.
        let mut b = HudBatch::scratch([854, 480]);
        append_field(
            &mut b,
            &atlas,
            "abc",
            (10.0, 20.0, 103.0),
            (u32::MAX, true),
            50,
            true,
            false,
            300,
        );
        let blends: Vec<_> = b.blends.iter().map(|(_, blend)| *blend).collect();
        assert_eq!(blends, vec![Blend::Additive]);
        let quads = |ms| {
            let mut b = HudBatch::scratch([854, 480]);
            append_field(
                &mut b,
                &atlas,
                "abc",
                (10.0, 20.0, 103.0),
                (0, true),
                50,
                false,
                false,
                ms,
            );
            b.vertices.len()
        };
        assert!(quads(300) < quads(600));
        // A full field shows a bar on its last pixel instead of an underscore.
        let mut b = HudBatch::scratch([854, 480]);
        append_field(
            &mut b,
            &atlas,
            "abc",
            (10.0, 20.0, 80.0),
            (u32::MAX, true),
            3,
            false,
            true,
            0,
        );
        let bar = b.vertices.len() as u32 - 6..b.vertices.len() as u32;
        assert_eq!(span(&b, &bar), (end - 1.0, end, 19.0, 30.0));
    }
    #[test]
    fn held_scrollbars_follow_the_pointer_and_stop_at_the_ends() {
        // A 100-pixel list holding 400: the thumb is 25 -> 32 high, so a
        // pixel of drag scrolls 300 / 68 pixels (AbstractScrollArea.mouseDragged).
        let (top, bottom, content) = (0.0, 100.0, 400.0);
        let mut s = Scroll::default();
        assert!(!s.press((50.0, 10.0), 100.0, top, bottom, content));
        assert!(s.press((103.0, 10.0), 100.0, top, bottom, content));
        s.drag(20.0, top, bottom, content);
        assert!((s.amount - 10.0 * 300.0 / 68.0).abs() < 1e-3);
        s.drag(150.0, top, bottom, content);
        assert_eq!(s.amount, 300.0);
        s.drag(-5.0, top, bottom, content);
        assert_eq!(s.amount, 0.0);
        s.release();
        s.drag(50.0, top, bottom, content);
        assert_eq!(s.amount, 0.0);
        // Nothing to scroll: the column doesn't take the press.
        assert!(!s.press((103.0, 10.0), 100.0, top, bottom, 90.0));
        s.wheel(-2.0, 18.0, top, bottom, content);
        assert_eq!(s.amount, 36.0);
    }
    #[test]
    fn edit_box_clicks_place_the_cursor_and_select() {
        let atlas = HudAtlas::build(&sunrise_assets::resource_source::ResourceSource::directory(
            (Path::new("/nonexistent/sunrise-test-assets")).to_owned(),
        ))
        .unwrap();
        let mut e = EditBox::new(10.0, 0.0, 200.0, 20.0);
        e.set_value("hello world");
        let at = |e: &EditBox, s: &str| e.text_x() + atlas.font.width(s);
        // findClickedPositionInText: the characters left of the pointer.
        e.click(&atlas, at(&e, "hello "), false, false);
        assert_eq!((e.cursor, e.highlight), (6, 6));
        // Shift extends the selection from the anchor.
        e.click(&atlas, at(&e, "hello wor"), true, false);
        assert_eq!(e.selected_text(), "wor");
        // selectWord: the word and the spaces after it.
        e.click(&atlas, at(&e, "he"), false, true);
        assert_eq!(e.selected_text(), "hello ");
        // onDrag from a click: left of the text is its start.
        e.click(&atlas, at(&e, "hello "), false, false);
        e.drag_to(&atlas, e.text_x() - 5.0);
        assert_eq!((e.cursor, e.highlight), (0, 6));
    }
    /// `EditBox.scrollTo`: a cursor on the first shown character steps back a field's width,
    /// so replacing all of a scrolled text shows the new text, and walking left past the
    /// shown start pages back.
    #[test]
    fn edit_box_steps_back_when_the_cursor_reaches_the_first_shown_character() {
        let atlas = HudAtlas::build(&sunrise_assets::resource_source::ResourceSource::directory(
            (Path::new("/nonexistent/sunrise-test-assets")).to_owned(),
        ))
        .unwrap();
        let mut e = EditBox::new(0.0, 0.0, 60.0, 20.0);
        e.set_value("the quick brown fox jumps over");
        e.layout(&atlas);
        let scrolled = e.display;
        assert!(scrolled > 0);
        assert!(e.key(winit::keyboard::KeyCode::KeyA, true, false));
        e.insert_text("a");
        e.layout(&atlas);
        assert_eq!((e.value.as_str(), e.cursor, e.display), ("a", 1, 0));
        e.set_value("the quick brown fox jumps over");
        e.layout(&atlas);
        e.set_cursor(scrolled, false);
        e.layout(&atlas);
        assert!(e.display < scrolled);
        assert!(e.cursor > e.display);
    }
    #[test]
    fn edit_box_editing() {
        let mut e = EditBox::new(0.0, 0.0, 100.0, 20.0);
        e.max_length = 10;
        e.insert_text("hello world");
        assert_eq!(e.value, "hello worl");
        e.set_cursor(5, false);
        assert_eq!(e.word_position(-1), 0);
        assert_eq!(e.word_position(1), 6);
        e.delete_chars(-2);
        assert_eq!(e.value, "hel worl");
        e.set_cursor(0, false);
        e.set_cursor(3, true);
        assert_eq!(e.selected_text(), "hel");
        e.insert_text("é§x");
        assert_eq!(e.value, "éx worl");
        assert_eq!(e.cursor, 2);
    }
    #[test]
    fn word_position_steps_over_a_word_and_its_spaces() {
        assert_eq!(word_position("hello world", -1, 11), 6);
        assert_eq!(word_position("hello world", -1, 6), 0);
        assert_eq!(word_position("hello   world", -1, 13), 8);
        assert_eq!(word_position("hello   world", 1, 5), 8);
        // From inside a word: back to its start, forward past it and its spaces.
        assert_eq!(word_position("hello world", -1, 8), 6);
        assert_eq!(word_position("hello world", 1, 2), 6);
        // The ends, and a position past the end.
        assert_eq!(word_position("hello", -1, 0), 0);
        assert_eq!(word_position("hello", 1, 5), 5);
        assert_eq!(word_position("hi", -1, 99), 0);
        assert_eq!(word_position("hi", 1, 99), 2);
    }
    #[test]
    fn multiline_words_split_at_any_whitespace() {
        // Ctrl+Backspace at the end of `one\ntwo` deletes `two` only.
        assert_eq!(multiline_word_position("one\ntwo", -1, 7), 4);
        // From the end the search starts at the last character, as vanilla's does.
        assert_eq!(multiline_word_position("one\n", -1, 4), 0);
        assert_eq!(multiline_word_position("a b", -1, 3), 0);
        assert_eq!(multiline_word_position("one\n\ntwo", 1, 0), 5);
        assert_eq!(multiline_word_position("one\u{a0}two", 1, 0), 7);
        assert_eq!(multiline_word_position("", -1, 0), 0);
    }
    #[test]
    fn delete_words_removes_the_word_before_the_end() {
        let mut v = "stone bricks".to_string();
        assert!(delete_words(&mut v, -1));
        assert_eq!(v, "stone ");
        assert!(delete_words(&mut v, -1));
        assert_eq!(v, "");
        assert!(!delete_words(&mut v, -1));
        // Characters, not bytes.
        let mut v = "a é§x".to_string();
        assert!(delete_words(&mut v, -1));
        assert_eq!(v, "a ");
        // Nothing after the end to delete.
        let mut v = "stone".to_string();
        assert!(!delete_words(&mut v, 1));
        assert_eq!(v, "stone");
    }
    #[test]
    fn a_keyboard_focused_tooltip_uses_vanillas_widget_edges() {
        let screen = (320, 240);
        assert_eq!(
            focused_tooltip_position(screen, [7, 160, 98, 20], (170, 40)),
            (10, 184)
        );
        // Exact fit below; one pixel taller goes above.
        assert_eq!(
            focused_tooltip_position(screen, [7, 160, 98, 20], (170, 53)),
            (10, 184)
        );
        assert_eq!(
            focused_tooltip_position(screen, [7, 160, 98, 20], (170, 54)),
            (10, 102)
        );
        // Right overflow aligns against the widget's right edge, not the screen's.
        assert_eq!(
            focused_tooltip_position(screen, [250, 100, 60, 20], (170, 40)),
            (137, 124)
        );
        assert_eq!(
            focused_tooltip_position((120, 240), [7, 160, 98, 20], (170, 40)),
            (4, 184)
        );
    }

    #[test]
    fn widget_tooltip_selector_matches_vanilla_holder() {
        // WidgetTooltipHolder.createTooltipPositioner & refreshTooltipForNextRenderPass:
        assert_eq!(widget_tooltip_display(false, false, false), None);
        assert_eq!(widget_tooltip_display(false, false, true), None);
        // Mouse-clicked focus does not display without hover.
        assert_eq!(widget_tooltip_display(false, true, false), None);
        // Keyboard focus without hover uses BelowOrAboveWidgetTooltipPositioner.
        assert_eq!(
            widget_tooltip_display(false, true, true),
            Some(WidgetTooltipPositioner::BelowOrAbove)
        );
        // Any mouse hover uses MenuTooltipPositioner, even when also focused.
        assert_eq!(
            widget_tooltip_display(true, false, false),
            Some(WidgetTooltipPositioner::Menu)
        );
        assert_eq!(
            widget_tooltip_display(true, true, true),
            Some(WidgetTooltipPositioner::Menu)
        );
        assert_eq!(
            widget_tooltip_positioner(false, true, true),
            WidgetTooltipPositioner::BelowOrAbove
        );
        assert_eq!(
            widget_tooltip_positioner(true, true, true),
            WidgetTooltipPositioner::Menu
        );
    }
    /// `MenuTooltipPositioner.positionTooltip`: the pointer's 12 px offset,
    /// the 5 px screen margin, and the 3 to 5 px the tooltip keeps from the
    /// widget's top or bottom edge.
    #[test]
    fn a_menu_tooltip_stays_by_its_widget() {
        let screen = (427, 240);
        let widget = [100, 100, 150, 20];
        let size = (80, 10);
        // Pointer at the widget's top edge: the tooltip drops 3 px to 103,
        // then `getOffset` adds round(lerp(3 / 20, 17, 5)) = round(15.2) = 15.
        assert_eq!(
            menu_tooltip_position(screen, (100, 100), widget, size),
            (112, 118)
        );
        // Near the right edge its left side mirrors to the pointer's left.
        assert_eq!(
            menu_tooltip_position(screen, (400, 100), widget, size),
            (308, 118)
        );
        // Halfway down the offset follows the pointer: 113 + round(9.2).
        assert_eq!(
            menu_tooltip_position(screen, (100, 110), widget, size),
            (112, 122)
        );
        // A whole widget height from the edge, the offset is 5.
        assert_eq!(
            menu_tooltip_position(screen, (100, 117), widget, size),
            (112, 125)
        );
        // A widget too close to the bottom: the tooltip goes above it,
        // 203 - (10 + 6) - round(lerp(17 / 20, 17, 5)) = 203 - 16 - 7.
        assert_eq!(
            menu_tooltip_position(screen, (100, 200), [100, 200, 150, 20], size),
            (112, 180)
        );
    }
    #[test]
    fn nine_slice_metadata_reads_resolved_resource_names_without_files() {
        use sunrise_assets::resource_source::Resource;
        let source = ResourceSource::indexed(std::collections::BTreeMap::from([
            (
                "assets/minecraft/textures/gui/sprites/widget/button.png.mcmeta".to_owned(),
                Resource::bytes(
                    br#"{"gui":{"scaling":{"type":"nine_slice","width":20,"height":12,"border":3}}}"#
                        .to_vec(),
                ),
            ),
            (
                "assets/minecraft/textures/gui/sprites/broken.png.mcmeta".to_owned(),
                Resource::bytes(b"invalid".to_vec()),
            ),
            (
                "assets/minecraft/textures/block/stone.png.mcmeta".to_owned(),
                Resource::bytes(b"{}".to_vec()),
            ),
            (
                "assets/lobby/textures/gui/sprites/tooltip/gold_frame.png.mcmeta".to_owned(),
                Resource::bytes(
                    br#"{"gui":{"scaling":{"type":"nine_slice","width":40,"height":40,"border":6}}}"#
                        .to_vec(),
                ),
            ),
        ]));
        assert_eq!(
            sprite_metadata_of(&source, "assets/minecraft/textures/gui/sprites/plain.png"),
            None
        );
        assert_eq!(
            sprite_metadata_of(&source, "assets/minecraft/textures/block/stone.png"),
            None
        );
        // Metadata that isn't JSON fails `ResourceMetadata`, which drops the sprite.
        assert_eq!(
            sprite_metadata_of(&source, "assets/minecraft/textures/gui/sprites/broken.png"),
            Some(SpriteMetadata::Rejected)
        );
        let Some(SpriteMetadata::Scaled(Scaling::NineSlice(button))) = sprite_metadata_of(
            &source,
            "assets/minecraft/textures/gui/sprites/widget/button.png",
        ) else {
            panic!("no nine slice");
        };
        assert_eq!(
            (button.width, button.height, button.border),
            (20, 12, [3; 4])
        );
        let Some(SpriteMetadata::Scaled(Scaling::NineSlice(frame))) = sprite_metadata_of(
            &source,
            "assets/lobby/textures/gui/sprites/tooltip/gold_frame.png",
        ) else {
            panic!("no nine slice");
        };
        assert_eq!((frame.width, frame.border), (40, [6; 4]));
    }
    #[test]
    fn a_removed_tooltip_sprite_draws_nothing_so_the_fills_take_over() {
        let mut atlas = atlas();
        let rect = sprite(16, 16);
        for (background, frame) in [
            (GuiSprite::Missing, GuiSprite::Missing),
            (
                GuiSprite::Missing,
                GuiSprite::Present {
                    rect,
                    scaling: None,
                },
            ),
            (
                GuiSprite::Present {
                    rect,
                    scaling: None,
                },
                GuiSprite::Missing,
            ),
        ] {
            atlas.gui.insert("tooltip/background".into(), background);
            atlas.gui.insert("tooltip/frame".into(), frame);
            let mut batch = HudBatch::scratch([640, 480]);
            assert!(!tooltip_sprites(
                &mut batch,
                &atlas,
                ["tooltip/background", "tooltip/frame"],
                [20.0, 20.0, 50.0, 8.0]
            ));
            assert!(batch.vertices.is_empty());
        }
    }
    #[test]
    fn a_tooltip_box_draws_its_fills_when_the_default_frame_is_removed() {
        let mut atlas = atlas();
        atlas.gui.insert("tooltip/frame".into(), GuiSprite::Missing);
        let mut batch = HudBatch::scratch([640, 480]);
        tooltip_box_styled(&mut batch, &atlas, &[], None, [20.0, 20.0, 50.0, 8.0]);
        assert_eq!(batch.vertices.len(), 7 * 6);
    }
    #[test]
    fn a_tooltip_fill_box_leaves_its_four_inner_corner_pixels_background() {
        let atlas = atlas();
        for h in [8.0, 18.0, 40.0] {
            let mut batch = HudBatch::scratch([640, 480]);
            let (x, y, w) = (20.0, 30.0, 50.0);
            tooltip_fills(&mut batch, &atlas, [x, y, w, h], [1, 2, 3]);
            let q = quads(&batch);
            let covers = |px: f32, py: f32, from: usize| {
                q[from..]
                    .iter()
                    .any(|(r, _)| r[0] <= px && px < r[2] && r[1] <= py && py < r[3])
            };
            // Quads 0..3 are background; the border rows and side columns follow them.
            for (px, py) in [
                (x - 3.0, y - 3.0),
                (x + w + 2.0, y - 3.0),
                (x - 3.0, y + h + 2.0),
                (x + w + 2.0, y + h + 2.0),
            ] {
                assert!(covers(px, py, 0), "background missing at {px},{py}");
                assert!(!covers(px, py, 3), "border paints corner {px},{py}");
            }
            assert!(covers(x - 2.0, y - 3.0, 3) && covers(x + w + 1.0, y + h + 2.0, 3));
            assert!(covers(x - 3.0, y - 2.0, 3) && covers(x + w + 2.0, y + h + 1.0, 3));
        }
    }
    /// A tooltip style names its sprites as `TooltipRenderUtil` does, by GUI id;
    /// the box draws the background, then the frame, 12 pixels out from the contents, each
    /// stretched when it has no `gui.scaling` (`GuiMetadataSection.DEFAULT`), and nothing
    /// without either sprite.
    #[test]
    fn a_tooltip_style_draws_its_own_background_and_frame() {
        assert_eq!(
            tooltip_style_sprites("minecraft", "fancy"),
            ["tooltip/fancy_background", "tooltip/fancy_frame"]
        );
        let [background, frame] = tooltip_style_sprites("lobby", "gold");
        assert_eq!(
            [background.as_str(), frame.as_str()],
            ["lobby:tooltip/gold_background", "lobby:tooltip/gold_frame"]
        );
        let mut atlas = atlas();
        let mut batch = HudBatch::scratch([640, 480]);
        assert!(!tooltip_sprites(
            &mut batch,
            &atlas,
            [&background, &frame],
            [20.0, 20.0, 50.0, 8.0]
        ));
        assert!(batch.vertices.is_empty());
        // Two 16 × 16 sprites without metadata, in different places on the atlas.
        let region = |u0: f32| Rect {
            u0,
            v0: 0.0,
            u1: u0 + 0.25,
            v1: 0.25,
            w: 16,
            h: 16,
        };
        // A background without its frame would draw a box with no border.
        atlas.sprites.insert(background.clone(), region(0.0));
        assert!(!tooltip_sprites(
            &mut batch,
            &atlas,
            [&background, &frame],
            [20.0, 20.0, 50.0, 8.0]
        ));
        assert!(batch.vertices.is_empty());
        atlas.sprites.insert(frame.clone(), region(0.5));
        assert!(tooltip_sprites(
            &mut batch,
            &atlas,
            [&background, &frame],
            [20.0, 20.0, 50.0, 8.0]
        ));
        // Each is one stretched picture over the whole box, the background under the frame.
        let box_ = [8.0, 8.0, 82.0, 40.0];
        assert_eq!(
            quads(&batch),
            [
                (box_, [0.0, 0.0, 0.25, 0.25]),
                (box_, [0.5, 0.0, 0.75, 0.25])
            ]
        );
    }

    /// `EditBox.maxLength` counts Java `String.length()`: UTF-16 code units.
    /// A pasted emoji takes two of them and is never split (vanilla's
    /// `Character.isHighSurrogate` guard drops the half it would keep).
    #[test]
    fn an_edit_box_maximum_counts_utf16_units() {
        assert_eq!(utf16_len("ab😀"), 4);
        assert_eq!(utf16_prefix("ab😀", 3), "ab");
        assert_eq!(utf16_prefix("ab😀", 4), "ab😀");
        let mut edit = EditBox::new(0.0, 0.0, 200.0, 20.0);
        edit.max_length = 3;
        edit.insert_text("ab😀");
        assert_eq!(edit.value, "ab", "three units: a, b and one of the emoji's");
        edit.set_value("");
        edit.max_length = 4;
        edit.insert_text("ab😀");
        assert_eq!(edit.value, "ab😀", "four units, both of the emoji's");
        // The selection's own units give their room back: with "ab"
        // selected there are two units left, enough for the emoji, not
        // for the emoji and the x.
        edit.set_cursor(0, false);
        edit.set_cursor(2, true);
        edit.insert_text("😀x");
        assert_eq!(edit.value, "😀😀");
    }

    /// `EditBox.setInvertHighlightedTextColor`: a selection inverts its text
    /// unless the box asks it not to (the anvil's rename box).
    #[test]
    fn a_selection_inverts_its_text_unless_the_box_says_not_to() {
        let mut edit = EditBox::new(0.0, 0.0, 100.0, 20.0);
        assert!(edit.invert_highlighted_text_color);
        edit.invert_highlighted_text_color = false;
        edit.set_value("name");
        edit.set_cursor(0, false);
        edit.set_cursor(4, true);
        assert_eq!(edit.selected_text(), "name");
        assert!(!edit.invert_highlighted_text_color);
    }

    /// `EditBox.setEditable(false)`: the box keeps the focus, the caret keys
    /// and copy, but `charTyped`/paste/Backspace/Delete do nothing, and Cut
    /// copies without taking the text out. A value and the caret still show,
    /// in `textColorUneditable`.
    #[test]
    fn a_read_only_edit_box_keeps_the_caret_and_copy_but_refuses_editing() {
        use crate::clipboard::{EditShortcut, MemoryClipboard};
        let mut edit = EditBox::new(0.0, 0.0, 100.0, 20.0);
        edit.set_value("name");
        edit.editable = false;
        let mut clipboard = MemoryClipboard("pasted".into());
        // The caret keys still work.
        assert!(edit.key(winit::keyboard::KeyCode::ArrowLeft, false, false));
        assert_eq!(edit.cursor, 3);
        assert!(edit.key(winit::keyboard::KeyCode::Home, false, false));
        assert_eq!(edit.cursor, 0);
        // Backspace and Delete are consumed but change nothing.
        assert!(edit.key(winit::keyboard::KeyCode::Backspace, false, false));
        assert!(edit.key(winit::keyboard::KeyCode::Delete, false, false));
        assert_eq!(edit.value, "name");
        // Typed text (and an IME commit) goes through insert_text: refused.
        edit.insert_text("typed");
        assert_eq!(edit.value, "name");
        edit.delete_chars(-1);
        assert_eq!(edit.value, "name");
        // Paste changes nothing; Cut copies and keeps the text; Copy copies.
        edit.set_cursor(0, false);
        edit.set_cursor(4, true);
        assert!(!edit.shortcut(EditShortcut::Paste, &mut clipboard));
        assert_eq!(edit.value, "name");
        assert!(!edit.shortcut(EditShortcut::Cut, &mut clipboard));
        assert_eq!(edit.value, "name");
        assert_eq!(clipboard.0, "name");
        edit.set_cursor(0, false);
        edit.set_cursor(4, true);
        assert!(!edit.shortcut(EditShortcut::Copy, &mut clipboard));
        assert_eq!(clipboard.0, "name");
        // An editable box does all of it again. (Set the caret past the
        // selection first: insertion replaces a selection.)
        edit.editable = true;
        edit.set_cursor(4, false);
        edit.insert_text("x");
        assert_eq!(edit.value, "namex");
        assert!(edit.key(winit::keyboard::KeyCode::Backspace, false, false));
        assert_eq!(edit.value, "name");
    }

    /// `EditBox.setCentered` (`BookSignScreen`'s title box): with the flag the
    /// text starts `(width - text width) / 2` in, which is also where a click
    /// maps; without it the text starts at the box's left edge.
    #[test]
    fn a_centred_box_starts_its_text_in_the_middle() {
        let mut edit = EditBox::new(10.0, 0.0, 114.0, 9.0);
        edit.bordered = false;
        assert_eq!(edit.text_start_x(0.0), 10.0);
        edit.centered = true;
        assert_eq!(edit.text_start_x(0.0), 67.0);
        assert_eq!(edit.text_start_x(18.0), 58.0);
        // (114 - 5) / 2 = 54.5, rounded down.
        assert_eq!(edit.text_start_x(5.0), 64.0);
    }
}
