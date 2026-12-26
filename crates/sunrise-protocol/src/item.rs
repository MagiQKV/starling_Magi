//! Item stacks on the wire (ItemStack.OPTIONAL_STREAM_CODEC): a count, the
//! item's registry id and a data component patch, plus the hashed form the
//! client sends back in container clicks (HashedStack).
use crate::{
    Result,
    buf::{Codec, Reader, pack_block_pos, unpack_block_pos},
};
use std::sync::Arc;
use sunrise_core::nbt::Tag;
use sunrise_core::vanilla_bytes::Writer;

/// `minecraft:data_component_type` registry ids, generated from the jar.
pub use sunrise_world::component_value::component;
#[cfg(test)]
mod component_tests;
#[doc(hidden)]
pub mod consume_effects;
pub mod custom;
mod hash;
pub mod persistent;
mod skip;
mod trim;
pub use trim::{TrimHolder, TrimMaterial, TrimPattern};

pub use hash::{Names, NoNames};

/// How deep values may sit inside one another while an item is decoded: stacks in a stack's components (a
/// bundle in a bundle, a use_remainder's use_remainder) and a mob effect's hidden effects. Those codecs
/// call each other with no limit of their own. In vanilla a payload nested past the stack ends in a
/// StackOverflowError, which the decoder turns into a disconnect; in Rust a stack overflow aborts the
/// process, so a single packet from a peer would end the game, or a whole server and all its players.
/// Real items stay far below it (a survival bundle holds bundles about 16 deep at most).
const MAX_NESTING: u32 = 64;

thread_local! {
    static NESTING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// One level of [`MAX_NESTING`] while it lives. Counted per thread rather than in the [`Reader`], because a
/// delimited or rewritten component is read through a reader of its own.
struct Nested;
impl Nested {
    fn enter() -> Result<Self> {
        NESTING.with(|n| {
            let depth = n.get();
            if depth >= MAX_NESTING {
                return Err(crate::Error::new("item data nested too deeply"));
            }
            n.set(depth + 1);
            Ok(Nested)
        })
    }
}
impl Drop for Nested {
    fn drop(&mut self) {
        NESTING.with(|n| n.set(n.get() - 1));
    }
}

/// `EquipmentSlotGroup`'s serialized names by network id (`EquipmentSlotGroup.BY_ID`): the slot
/// group an [`component::ATTRIBUTE_MODIFIERS`] entry applies in.
pub const EQUIPMENT_SLOT_GROUPS: [&str; 11] = [
    "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
    "saddle",
];
/// `AttributeModifier.Operation`'s serialized names by network id (`Operation.BY_ID`).
pub const ATTRIBUTE_OPERATIONS: [&str; 3] =
    ["add_value", "add_multiplied_base", "add_multiplied_total"];

/// A written book's content (`WrittenBookContent.STREAM_CODEC`). The raw title
/// and pages are what a book shows; the filtered variants (`Filterable.filtered`,
/// which a server sends when chat filtering is on) are kept only so that the
/// component hashes as the server holds it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WrittenBook {
    pub title: String,
    pub title_filtered: Option<String>,
    pub author: String,
    pub generation: i32,
    /// Each page's text component.
    pub pages: Vec<Tag>,
    /// Each page's filtered variant: empty (none filtered) or one per page.
    pub pages_filtered: Vec<Option<Tag>>,
    pub resolved: bool,
}

/// The value of one patched data component. Components whose stream codec
/// Sunrise does not implement make the whole stack (and packet) undecodable.
#[derive(Clone, Debug, PartialEq)]
pub enum Component {
    Int(i32),
    Unit,
    Bool(bool),
    Text(Tag),
    Nbt(Tag),
    Ident(String),
    Lore(Vec<Tag>),
    Enchantments(Vec<(i32, i32)>),
    AttackRange([f32; 6]),
    /// `PotionContents`: the potion's `minecraft:potion` id and the custom
    /// colour; the custom effects and name stay their encoded bytes.
    Potion {
        potion: Option<i32>,
        color: Option<i32>,
        rest: Vec<u8>,
    },
    Profile(Profile),
    CustomModelData {
        floats: Vec<f32>,
        flags: Vec<bool>,
        strings: Vec<String>,
        colors: Vec<i32>,
    },
    TooltipDisplay {
        hide: bool,
        hidden: Vec<i32>,
    },
    /// `WritableBookContent`: the pages (raw text) and their filtered variants
    /// (empty, or one per page).
    WritableBook {
        pages: Vec<String>,
        filtered: Vec<Option<String>>,
    },
    WrittenBook(WrittenBook),
    /// `ChargedProjectiles`: a loaded crossbow's ammunition, as templates.
    Stacks(Vec<Stack>),
    /// `Fireworks`: flight duration and its explosions.
    Fireworks {
        flight: i32,
        explosions: Vec<FireworkExplosion>,
    },
    /// `FireworkExplosion` (a firework star).
    FireworkExplosion(FireworkExplosion),
    /// `LodestoneTracker`: the target's dimension and block, and whether it
    /// follows the lodestone.
    LodestoneTracker {
        target: Option<(String, [i32; 3])>,
        tracked: bool,
    },
    /// `ArmorTrim` naming its material and pattern by registry id (`trim_material`,
    /// `trim_pattern`); direct holders use [`Component::TrimDirect`].
    Trim {
        material: i32,
        pattern: i32,
    },
    /// ArmorTrim with a direct holder. Named-only trims keep `Trim` unchanged.
    TrimDirect {
        material: TrimHolder<TrimMaterial>,
        pattern: TrimHolder<TrimPattern>,
    },
    /// `SuspiciousStewEffects`: each entry's `minecraft:mob_effect` id and
    /// duration in ticks.
    StewEffects(Vec<(i32, i32)>),
    /// `InstrumentComponent` naming its instrument by `minecraft:instrument`
    /// registry id; a direct instrument stays [`Component::Raw`].
    Instrument(i32),
    /// `BannerPatternLayers`: each layer's `banner_pattern` registry id and
    /// its dye id (`DyeColor.getId`). A layer with a direct pattern has no
    /// registry name: that value stays [`Component::Raw`].
    BannerPatterns(Vec<(i32, i32)>),
    /// `painting/variant` naming its `painting_variant` by registry id; a
    /// direct variant stays [`Component::Raw`].
    PaintingVariant(i32),
    /// A component Sunrise reads past without interpreting it: its encoded
    /// bytes, written back as they came.
    Raw(Vec<u8>),
}

/// `FireworkExplosion.STREAM_CODEC`: shape id, colors, fade colors, trail
/// and twinkle (FireworkExplosion.Shape's BY_ID order).
#[derive(Clone, Debug, PartialEq)]
pub struct FireworkExplosion {
    pub shape: i32,
    pub colors: Vec<i32>,
    pub fade: Vec<i32>,
    pub trail: bool,
    pub twinkle: bool,
}
impl FireworkExplosion {
    fn read(r: &mut Reader) -> Result<Self> {
        let ints = |r: &mut Reader| -> Result<Vec<i32>> {
            let n = r.count(1024)?;
            (0..n).map(|_| r.i32()).collect()
        };
        Ok(Self {
            shape: r.varint()?,
            colors: ints(r)?,
            fade: ints(r)?,
            trail: r.bool()?,
            twinkle: r.bool()?,
        })
    }
    fn write(&self, w: &mut Writer) {
        w.varint(self.shape);
        w.varint(self.colors.len() as i32);
        self.colors.iter().for_each(|c| w.i32(*c));
        w.varint(self.fade.len() as i32);
        self.fade.iter().for_each(|c| w.i32(*c));
        w.bool(self.trail);
        w.bool(self.twinkle);
    }
}

/// `Filterable.streamCodec`: the raw value, then an optional filtered one.
fn filterable<T>(
    r: &mut Reader,
    value: impl Fn(&mut Reader) -> Result<T>,
) -> Result<(T, Option<T>)> {
    let raw = value(r)?;
    let filtered = if r.bool()? { Some(value(r)?) } else { None };
    Ok((raw, filtered))
}
/// The filtered variants of a list of pages, or none when no page has one.
fn filtered_variants<T>(pages: &mut Vec<(T, Option<T>)>) -> (Vec<T>, Vec<Option<T>>) {
    let any = pages.iter().any(|(_, f)| f.is_some());
    let (raw, filtered): (Vec<_>, Vec<_>) = pages.drain(..).unzip();
    (raw, if any { filtered } else { Vec::new() })
}

/// `ResolvableProfile`: an optional name and UUID and the profile's property
/// list, followed by `PlayerSkin.Patch`'s four optional textures.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: Option<String>,
    pub id: Option<u128>,
    pub properties: Vec<(String, String, Option<String>)>,
    pub skin: SkinPatch,
}
/// `PlayerSkin.Patch`: the optional body, cape and elytra texture ids and the
/// model type (`true` for slim).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkinPatch {
    pub body: Option<String>,
    pub cape: Option<String>,
    pub elytra: Option<String>,
    pub slim: Option<bool>,
}
impl SkinPatch {
    fn read(r: &mut Reader) -> Result<Self> {
        let texture = |r: &mut Reader| -> Result<Option<String>> {
            if r.bool()? {
                Ok(Some(r.string(32767)?))
            } else {
                Ok(None)
            }
        };
        let (body, cape, elytra) = (texture(r)?, texture(r)?, texture(r)?);
        let slim = if r.bool()? { Some(r.bool()?) } else { None };
        Ok(Self {
            body,
            cape,
            elytra,
            slim,
        })
    }
    fn write(&self, w: &mut Writer) {
        for texture in [&self.body, &self.cape, &self.elytra] {
            w.bool(texture.is_some());
            if let Some(texture) = texture {
                w.string(texture);
            }
        }
        w.bool(self.slim.is_some());
        if let Some(slim) = self.slim {
            w.bool(slim);
        }
    }
}
impl Component {
    pub(crate) fn read(kind: i32, r: &mut Reader) -> Result<Self> {
        use component::*;
        match kind {
            CHARGED_PROJECTILES | BUNDLE_CONTENTS => {
                // Each template needs bytes; the codec has no item-count cap.
                let n = r.count(r.remaining())?;
                let mut stacks = Vec::with_capacity(n.min(1024));
                for _ in 0..n {
                    stacks.push(Template::read(r)?);
                }
                Ok(Self::Stacks(stacks))
            }
            CAN_PLACE_ON | CAN_BREAK | USE_REMAINDER | SULFUR_CUBE_CONTENT | POT_DECORATIONS
            | CONTAINER => Self::read_raw(kind, r),
            _ => Self::read_flat(kind, r),
        }
    }
    fn read_raw(kind: i32, r: &mut Reader) -> Result<Self> {
        let start = r.position();
        skip::component(kind, r)?;
        Ok(Self::Raw(r.since(start).to_vec()))
    }
    // Keep the large typed decoder's locals off every recursive template/predicate frame.
    #[inline(never)]
    fn read_flat(kind: i32, r: &mut Reader) -> Result<Self> {
        use component::*;
        Ok(match kind {
            MAX_STACK_SIZE
            | MAX_DAMAGE
            | DAMAGE
            | RARITY
            | REPAIR_COST
            | MAP_ID
            | MAP_POST_PROCESSING
            | OMINOUS_BOTTLE_AMPLIFIER => Self::Int(r.varint()?),
            WRITABLE_BOOK_CONTENT => {
                let n = r.count(100)?;
                let mut pages = (0..n)
                    .map(|_| filterable(r, |r| r.string(1024)))
                    .collect::<Result<Vec<_>>>()?;
                let (pages, filtered) = filtered_variants(&mut pages);
                Self::WritableBook { pages, filtered }
            }
            WRITTEN_BOOK_CONTENT => {
                let (title, title_filtered) = filterable(r, |r| r.string(32))?;
                let author = r.string(32767)?;
                let generation = r.varint()?;
                let n = r.count(r.remaining())?;
                let mut pages = (0..n)
                    .map(|_| filterable(r, |r| r.nbt()))
                    .collect::<Result<Vec<_>>>()?;
                let (pages, pages_filtered) = filtered_variants(&mut pages);
                Self::WrittenBook(WrittenBook {
                    title,
                    title_filtered,
                    author,
                    generation,
                    pages,
                    pages_filtered,
                    resolved: r.bool()?,
                })
            }
            DYED_COLOR => Self::Int(r.i32()?),
            UNBREAKABLE | CREATIVE_SLOT_LOCK => Self::Unit,
            ENCHANTMENT_GLINT_OVERRIDE => Self::Bool(r.bool()?),
            CUSTOM_NAME | ITEM_NAME => Self::Text(r.nbt()?),
            CUSTOM_DATA => Self::Nbt(r.nbt()?),
            // A tooltip style names the `tooltip/<path>_background` and `_frame` sprites.
            ITEM_MODEL | TOOLTIP_STYLE => Self::Ident(r.string(32767)?),
            LORE => {
                let n = r.count(256)?;
                Self::Lore((0..n).map(|_| r.nbt()).collect::<Result<_>>()?)
            }
            SUSPICIOUS_STEW_EFFECTS => {
                let n = r.count(r.remaining())?;
                Self::StewEffects(
                    (0..n)
                        .map(|_| Ok((r.varint()?, r.varint()?)))
                        .collect::<Result<_>>()?,
                )
            }
            ENCHANTMENTS | STORED_ENCHANTMENTS => {
                let n = r.count(r.remaining())?;
                Self::Enchantments(
                    (0..n)
                        .map(|_| Ok((r.varint()?, r.varint()?)))
                        .collect::<Result<_>>()?,
                )
            }
            POTION_CONTENTS => {
                let potion = if r.bool()? { Some(r.varint()?) } else { None };
                let color = if r.bool()? { Some(r.i32()?) } else { None };
                let start = r.position();
                skip::potion_effects_and_name(r)?;
                // No custom effects and no name: an empty tail.
                let rest = match r.since(start) {
                    [0, 0] => Vec::new(),
                    bytes => bytes.to_vec(),
                };
                Self::Potion {
                    potion,
                    color,
                    rest,
                }
            }
            // In the record's field order.
            ATTACK_RANGE => {
                let mut values = [0.0f32; 6];
                for v in &mut values {
                    *v = r.f32()?;
                }
                Self::AttackRange(values)
            }
            PROFILE => {
                fn properties(r: &mut Reader) -> Result<Vec<(String, String, Option<String>)>> {
                    let n = r.count(1024)?;
                    let mut out = Vec::with_capacity(n);
                    for _ in 0..n {
                        let name = r.string(32767)?;
                        let value = r.string(32767)?;
                        let signature = if r.bool()? {
                            Some(r.string(32767)?)
                        } else {
                            None
                        };
                        out.push((name, value, signature));
                    }
                    Ok(out)
                }
                // 0 is the partial profile, anything else the resolved one.
                let (name, id, properties) = if r.u8()? == 0 {
                    let name = if r.bool()? { Some(r.string(64)?) } else { None };
                    let id = if r.bool()? { Some(r.uuid()?) } else { None };
                    (name, id, properties(r)?)
                } else {
                    let id = Some(r.uuid()?);
                    let name = Some(r.string(64)?);
                    (name, id, properties(r)?)
                };
                Self::Profile(Profile {
                    name,
                    id,
                    properties,
                    skin: SkinPatch::read(r)?,
                })
            }
            CUSTOM_MODEL_DATA => {
                let n = r.count(r.remaining())?;
                let floats = (0..n).map(|_| r.f32()).collect::<Result<_>>()?;
                let n = r.count(r.remaining())?;
                let flags = (0..n).map(|_| r.bool()).collect::<Result<_>>()?;
                let n = r.count(r.remaining())?;
                let strings = (0..n).map(|_| r.string(32767)).collect::<Result<_>>()?;
                let n = r.count(r.remaining())?;
                let colors = (0..n).map(|_| r.i32()).collect::<Result<_>>()?;
                Self::CustomModelData {
                    floats,
                    flags,
                    strings,
                    colors,
                }
            }
            TOOLTIP_DISPLAY => {
                let hide = r.bool()?;
                let n = r.count(r.remaining())?;
                let mut hidden = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    hidden.push(r.varint()?);
                }
                Self::TooltipDisplay { hide, hidden }
            }
            FIREWORKS => {
                let flight = r.varint()?;
                let n = r.count(256)?;
                Self::Fireworks {
                    flight,
                    explosions: (0..n)
                        .map(|_| FireworkExplosion::read(r))
                        .collect::<Result<_>>()?,
                }
            }
            FIREWORK_EXPLOSION => Self::FireworkExplosion(FireworkExplosion::read(r)?),
            LODESTONE_TRACKER => {
                let target = if r.bool()? {
                    Some((r.string(32767)?, unpack_block_pos(r.i64()?)))
                } else {
                    None
                };
                Self::LodestoneTracker {
                    target,
                    tracked: r.bool()?,
                }
            }
            TRIM => {
                let material = TrimHolder::read(r, TrimMaterial::read)?;
                let pattern = TrimHolder::read(r, TrimPattern::read)?;
                match (material, pattern) {
                    (TrimHolder::Id(material), TrimHolder::Id(pattern)) => {
                        Self::Trim { material, pattern }
                    }
                    (material, pattern) => Self::TrimDirect { material, pattern },
                }
            }
            // A direct instrument has no registry name, so it stays raw.
            INSTRUMENT => {
                let start = r.position();
                skip::component(INSTRUMENT, r)?;
                let bytes = r.since(start);
                let mut ids = Reader::new(bytes);
                match ids.varint() {
                    Ok(id @ 1..) if ids.remaining() == 0 => Self::Instrument(id - 1),
                    _ => Self::Raw(bytes.to_vec()),
                }
            }
            // A direct variant has no registry name, so it stays raw.
            PAINTING_VARIANT => {
                let start = r.position();
                skip::component(PAINTING_VARIANT, r)?;
                let bytes = r.since(start);
                let mut ids = Reader::new(bytes);
                match ids.varint() {
                    Ok(id @ 1..) if ids.remaining() == 0 => Self::PaintingVariant(id - 1),
                    _ => Self::Raw(bytes.to_vec()),
                }
            }
            BASE_COLOR => Self::Int(r.varint()?),
            BANNER_PATTERNS => {
                let start = r.position();
                skip::component(BANNER_PATTERNS, r)?;
                let bytes = r.since(start);
                match Self::banner_layers(bytes) {
                    Some(layers) => Self::BannerPatterns(layers),
                    None => Self::Raw(bytes.to_vec()),
                }
            }
            other if custom::contains(other) => Self::Nbt(r.nbt()?),
            other => Self::read_raw(other, r)?,
        })
    }
    /// The layers of encoded `BannerPatternLayers` whose patterns are all
    /// registry references (`None` when one is direct).
    fn banner_layers(bytes: &[u8]) -> Option<Vec<(i32, i32)>> {
        let mut r = Reader::new(bytes);
        let n = r.count(r.remaining() / 2).ok()?;
        let mut layers = Vec::with_capacity(n);
        for _ in 0..n {
            let pattern = r.varint().ok()?;
            let color = r.varint().ok()?;
            if pattern < 1 {
                return None;
            }
            layers.push((pattern - 1, color));
        }
        (r.remaining() == 0).then_some(layers)
    }
    pub(crate) fn write(&self, kind: i32, w: &mut Writer) {
        match self {
            Self::Raw(bytes) => w.bytes(bytes),
            Self::BannerPatterns(layers) => {
                w.varint(layers.len() as i32);
                for (pattern, color) in layers {
                    w.varint(pattern + 1);
                    w.varint(*color);
                }
            }
            Self::Trim { material, pattern } => {
                w.varint(material + 1);
                w.varint(pattern + 1);
            }
            Self::TrimDirect { material, pattern } => {
                material.write(w, TrimMaterial::write);
                pattern.write(w, TrimPattern::write);
            }
            Self::Instrument(id) => w.varint(id + 1),
            Self::PaintingVariant(id) => w.varint(id + 1),
            Self::Int(v) if kind == component::DYED_COLOR => w.i32(*v),
            Self::Int(v) => w.varint(*v),
            Self::Unit => {}
            Self::Bool(v) => w.bool(*v),
            Self::Text(t) | Self::Nbt(t) => w.nbt(t),
            Self::Ident(s) => w.string(s),
            Self::Lore(lines) => {
                w.varint(lines.len() as i32);
                lines.iter().for_each(|l| w.nbt(l));
            }
            Self::Enchantments(list) | Self::StewEffects(list) => {
                w.varint(list.len() as i32);
                for (e, level) in list {
                    w.varint(*e);
                    w.varint(*level);
                }
            }
            Self::AttackRange(values) => values.iter().for_each(|v| w.f32(*v)),
            Self::Potion {
                potion,
                color,
                rest,
            } => {
                w.bool(potion.is_some());
                if let Some(id) = potion {
                    w.varint(*id);
                }
                w.bool(color.is_some());
                if let Some(color) = color {
                    w.i32(*color);
                }
                // An empty tail is no custom effects and no name.
                if rest.is_empty() {
                    w.varint(0);
                    w.bool(false);
                } else {
                    w.bytes(rest);
                }
            }
            Self::Profile(p) => {
                w.u8(0);
                w.bool(p.name.is_some());
                if let Some(name) = &p.name {
                    w.string(name);
                }
                w.bool(p.id.is_some());
                if let Some(id) = p.id {
                    w.uuid(id);
                }
                w.varint(p.properties.len() as i32);
                for (name, value, signature) in &p.properties {
                    w.string(name);
                    w.string(value);
                    w.bool(signature.is_some());
                    if let Some(signature) = signature {
                        w.string(signature);
                    }
                }
                p.skin.write(w);
            }
            Self::CustomModelData {
                floats,
                flags,
                strings,
                colors,
            } => {
                w.varint(floats.len() as i32);
                floats.iter().for_each(|f| w.f32(*f));
                w.varint(flags.len() as i32);
                flags.iter().for_each(|f| w.bool(*f));
                w.varint(strings.len() as i32);
                strings.iter().for_each(|s| w.string(s));
                w.varint(colors.len() as i32);
                colors.iter().for_each(|c| w.i32(*c));
            }
            Self::TooltipDisplay { hide, hidden } => {
                w.bool(*hide);
                w.varint(hidden.len() as i32);
                hidden.iter().for_each(|h| w.varint(*h));
            }
            Self::Stacks(stacks) => {
                w.varint(stacks.len() as i32);
                stacks.iter().for_each(|s| Template::write(s, w));
            }
            Self::Fireworks { flight, explosions } => {
                w.varint(*flight);
                w.varint(explosions.len() as i32);
                explosions.iter().for_each(|e| e.write(w));
            }
            Self::FireworkExplosion(e) => e.write(w),
            Self::LodestoneTracker { target, tracked } => {
                w.bool(target.is_some());
                if let Some((dimension, pos)) = target {
                    w.string(dimension);
                    w.i64(pack_block_pos(*pos));
                }
                w.bool(*tracked);
            }
            Self::WritableBook { pages, filtered } => {
                w.varint(pages.len() as i32);
                for (i, page) in pages.iter().enumerate() {
                    w.string(page);
                    match filtered.get(i).and_then(Option::as_ref) {
                        Some(f) => {
                            w.bool(true);
                            w.string(f);
                        }
                        None => w.bool(false),
                    }
                }
            }
            Self::WrittenBook(b) => {
                w.string(&b.title);
                match &b.title_filtered {
                    Some(f) => {
                        w.bool(true);
                        w.string(f);
                    }
                    None => w.bool(false),
                }
                w.string(&b.author);
                w.varint(b.generation);
                w.varint(b.pages.len() as i32);
                for (i, page) in b.pages.iter().enumerate() {
                    w.nbt(page);
                    match b.pages_filtered.get(i).and_then(Option::as_ref) {
                        Some(f) => {
                            w.bool(true);
                            w.nbt(f);
                        }
                        None => w.bool(false),
                    }
                }
                w.bool(b.resolved);
            }
        }
    }
}

/// A component patch as `DelimitedSlot` writes it (both counts, then each
/// value behind its length), kept from a stack that was read so one nobody
/// edited goes back byte for byte. It is no part of a stack's equality.
#[derive(Clone, Debug, Default)]
pub struct WirePatch(pub Option<Arc<[u8]>>);
impl WirePatch {
    /// Whether a patch in this form sets component `kind`.
    pub fn adds(patch: &[u8], kind: i32) -> bool {
        let mut r = Reader::new(patch);
        let Ok(positive) = r.count(65536) else {
            return false;
        };
        if r.count(65536).is_err() {
            return false;
        }
        (0..positive).any(|_| {
            let Ok(k) = r.varint() else {
                return false;
            };
            let Ok(len) = r.count(r.remaining()) else {
                return false;
            };
            r.bytes(len).is_ok() && k == kind
        })
    }
}
/// The `negative` removed component types of a patch.
fn read_removed(r: &mut Reader, negative: usize) -> Result<Vec<i32>> {
    let mut removed = Vec::with_capacity(negative.min(64));
    for _ in 0..negative {
        removed.push(r.varint()?);
    }
    Ok(removed)
}

/// An added component `kind` and its value from `r`: the value and its bytes.
fn read_added<'a>(kind: i32, r: &mut Reader<'a>) -> Result<(Component, &'a [u8])> {
    // Every way a stack holds another passes through here.
    let _nested = Nested::enter()?;
    let start = r.position();
    let component = Component::read(kind, r)?;
    Ok((component, r.since(start)))
}

impl WirePatch {
    /// The components and removals a patch in this form holds, read as
    /// [`DelimitedSlot`] does.
    pub fn decode(patch: &[u8]) -> Result<(Vec<(i32, Component)>, Vec<i32>)> {
        Self::decode_reader(Reader::new(patch))
    }

    pub fn decode_reader(r: Reader<'_>) -> Result<(Vec<(i32, Component)>, Vec<i32>)> {
        Self::select(r, |_| true)
    }

    /// Read selected components of a patch whose values were already framed.
    pub fn select(
        mut r: Reader<'_>,
        include: impl Fn(i32) -> bool,
    ) -> Result<(Vec<(i32, Component)>, Vec<i32>)> {
        let positive = r.count(65536)?;
        let negative = r.count(65536)?;
        let mut added = Vec::with_capacity(positive.min(64));
        for _ in 0..positive {
            let kind = r.varint()?;
            let len = r.count(r.remaining())?;
            let mut value = r.subreader(len)?;
            if !include(kind) {
                continue;
            }
            let (component, _) = read_added(kind, &mut value)?;
            if value.remaining() != 0 {
                return Err(crate::Error::new("trailing retained component data"));
            }
            added.push((kind, component));
        }
        let removed = read_removed(&mut r, negative)?;
        if r.remaining() != 0 {
            return Err(crate::Error::new("trailing retained patch data"));
        }
        Ok((added, removed))
    }
}
impl PartialEq for WirePatch {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

// The stream reads every set before every removal, into one map. Walking the
// retained wire groups must give the same last-entry result.
fn effective_wire_patch<'a>(
    sets: &'a [(i32, Component)],
    removals: &[i32],
) -> (impl Iterator<Item = &'a (i32, Component)>, Vec<i32>) {
    let mut seen = std::collections::HashSet::with_capacity(sets.len() + removals.len());
    let mut removed: Vec<_> = removals
        .iter()
        .rev()
        .copied()
        .filter(|kind| seen.insert(*kind))
        .collect();
    removed.reverse();
    let sets = sets
        .iter()
        .rev()
        .filter(move |(kind, _)| seen.insert(*kind));
    (sets, removed)
}

/// A non-empty item stack.
#[derive(Clone, Debug, PartialEq)]
pub struct Stack {
    pub item: i32,
    pub count: i32,
    pub added: Vec<(i32, Component)>,
    pub removed: Vec<i32>,
    /// The patch as it was read; [`DelimitedSlot`] writes it in place of
    /// `added` and `removed` when set. Only for a stack nobody has edited.
    pub wire: WirePatch,
}
impl Stack {
    pub fn new(item: i32, count: i32) -> Self {
        Self {
            item,
            count,
            added: Vec::new(),
            removed: Vec::new(),
            wire: WirePatch::default(),
        }
    }
    pub fn component(&self, kind: i32) -> Option<&Component> {
        self.added.iter().find(|(k, _)| *k == kind).map(|(_, c)| c)
    }
    pub fn damage(&self) -> i32 {
        match self.component(component::DAMAGE) {
            Some(Component::Int(d)) => *d,
            _ => 0,
        }
    }
}
/// ItemStack.OPTIONAL_STREAM_CODEC: `None` is the empty stack (count 0).
pub struct Slot;
impl Codec<Option<Stack>> for Slot {
    fn read(r: &mut Reader) -> Result<Option<Stack>> {
        read_stack(r, false)
    }
    fn write(v: &Option<Stack>, w: &mut Writer) {
        write_slot(v.as_ref(), w);
    }
}
fn write_slot(v: Option<&Stack>, w: &mut Writer) {
    let Some(s) = v else {
        w.varint(0);
        return;
    };
    w.varint(s.count);
    w.varint(s.item);
    write_patch(s, w);
}

/// A stack's components.
fn write_patch(s: &Stack, w: &mut Writer) {
    w.varint(s.added.len() as i32);
    w.varint(s.removed.len() as i32);
    for (kind, c) in &s.added {
        w.varint(*kind);
        c.write(*kind, w);
    }
    for kind in &s.removed {
        w.varint(*kind);
    }
}

/// A stack of either optional codec: with `delimited` each component value
/// has a length in front (DataComponentPatch.DELIMITED_STREAM_CODEC). The
/// patch is also kept, in the delimited form, for [`Stack::wire`].
fn read_stack(r: &mut Reader, delimited: bool) -> Result<Option<Stack>> {
    let count = r.varint()?;
    if count <= 0 {
        return Ok(None);
    }
    let item = r.varint()?;
    let positive = r.count(65536)?;
    let negative = r.count(65536)?;
    let mut added = Vec::with_capacity(positive.min(64));
    let mut values = Vec::with_capacity(positive.min(64));
    for _ in 0..positive {
        let kind = r.varint()?;
        let (component, value) = if delimited {
            let len = r.count(r.remaining())?;
            let mut component_reader = r.subreader(len)?;
            let read = read_added(kind, &mut component_reader)?;
            if custom::contains(kind) && component_reader.remaining() != 0 {
                return Err(crate::Error::new("trailing custom component data"));
            }
            read
        } else {
            read_added(kind, r)?
        };
        values.push(value);
        added.push((kind, component));
    }
    let removed = read_removed(r, negative)?;
    let mut patch = Writer::new();
    patch.varint(added.len() as i32);
    patch.varint(removed.len() as i32);
    for ((kind, _), value) in added.iter().zip(&values) {
        patch.varint(*kind);
        patch.byte_array(value);
    }
    removed.iter().for_each(|kind| patch.varint(*kind));
    let wire = (!added.is_empty() || !removed.is_empty()).then(|| patch.data.into());
    Ok(Some(Stack {
        item,
        count,
        added,
        removed,
        wire: WirePatch(wire),
    }))
}

/// ItemStack.OPTIONAL_UNTRUSTED_STREAM_CODEC (`SetCreativeModeSlot`): as [`Slot`],
/// but every component value goes behind its byte length
/// (DataComponentPatch.DELIMITED_STREAM_CODEC), so a server skips what it can't read.
pub struct DelimitedSlot;
impl Codec<Option<Stack>> for DelimitedSlot {
    fn read(r: &mut Reader) -> Result<Option<Stack>> {
        read_stack(r, true)
    }
    fn write(v: &Option<Stack>, w: &mut Writer) {
        let Some(s) = v else {
            w.varint(0);
            return;
        };
        w.varint(s.count);
        w.varint(s.item);
        if let Some(patch) = &s.wire.0 {
            w.bytes(patch);
            return;
        }
        w.varint(s.added.len() as i32);
        w.varint(s.removed.len() as i32);
        for (kind, c) in &s.added {
            w.varint(*kind);
            let mut value = Writer::new();
            c.write(*kind, &mut value);
            w.byte_array(&value.data);
        }
        for kind in &s.removed {
            w.varint(*kind);
        }
    }
}

/// ItemStackTemplate.STREAM_CODEC: the item, the count, then the patch.
pub struct Template;
impl Codec<Stack> for Template {
    fn read(r: &mut Reader) -> Result<Stack> {
        let item = r.varint()?;
        let count = r.varint()?;
        if item <= 0 || count == 0 {
            return Err(crate::Error::new(
                "item template must have a non-air item and nonzero count",
            ));
        }
        let positive = r.count(65536)?;
        let negative = r.count(65536)?;
        let mut added = Vec::with_capacity(positive.min(64));
        for _ in 0..positive {
            let kind = r.varint()?;
            let (component, _) = read_added(kind, r)?;
            added.push((kind, component));
        }
        let removed = read_removed(r, negative)?;
        Ok(Stack {
            item,
            count,
            added,
            removed,
            wire: WirePatch::default(),
        })
    }
    fn write(s: &Stack, w: &mut Writer) {
        w.varint(s.item);
        w.varint(s.count);
        write_patch(s, w);
    }
}

/// HashedStack: what the client believes a slot holds. Component values are
/// sent as hashes ([`Hashed::create`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Hashed {
    pub item: i32,
    pub count: i32,
    pub added: Vec<(i32, i32)>,
    pub removed: Vec<i32>,
}
/// The wire patch or a component's persistent hash could not be produced.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StackHashError {
    Wire(crate::Error),
    Component(i32),
}
impl std::fmt::Display for StackHashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Wire(error) => write!(f, "invalid retained item patch: {error}"),
            Self::Component(id) => write!(f, "cannot hash component {id}"),
        }
    }
}
impl std::error::Error for StackHashError {}
impl Hashed {
    /// Hash a stack with only components that don't require registry names.
    pub fn of(stack: &Stack) -> std::result::Result<Self, StackHashError> {
        Self::create(stack, &NoNames)
    }
}
pub struct HashedSlot;
impl Codec<Option<Hashed>> for HashedSlot {
    fn read(r: &mut Reader) -> Result<Option<Hashed>> {
        if !r.bool()? {
            return Ok(None);
        }
        let item = r.varint()?;
        let count = r.varint()?;
        // HashedPatchMap.STREAM_CODEC reads a map (last value wins) and a set.
        let n = r.count(256)?;
        let mut added = Vec::with_capacity(n);
        for _ in 0..n {
            let id = r.varint()?;
            let hash = r.i32()?;
            if let Some((_, previous)) = added.iter_mut().find(|(key, _)| *key == id) {
                *previous = hash;
            } else {
                added.push((id, hash));
            }
        }
        let n = r.count(256)?;
        let mut removed = Vec::with_capacity(n);
        for _ in 0..n {
            let id = r.varint()?;
            if !removed.contains(&id) {
                removed.push(id);
            }
        }
        Ok(Some(Hashed {
            item,
            count,
            added,
            removed,
        }))
    }
    fn write(v: &Option<Hashed>, w: &mut Writer) {
        w.bool(v.is_some());
        if let Some(h) = v {
            w.varint(h.item);
            w.varint(h.count);
            w.varint(h.added.len() as i32);
            for (k, hash) in &h.added {
                w.varint(*k);
                w.i32(*hash);
            }
            w.varint(h.removed.len() as i32);
            for k in &h.removed {
                w.varint(*k);
            }
        }
    }
}

// Generated retained-allocation traversals; regenerate with protocol-retained-gen.
impl crate::retained::OwnedHeap for Nested {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for WrittenBook {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            title,
            title_filtered,
            author,
            generation,
            pages,
            pages_filtered,
            resolved,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(title))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(title_filtered))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(author))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(generation))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pages))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pages_filtered))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(resolved))
    }
}
impl crate::retained::OwnedHeap for Component {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::Int(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Unit => 0usize,
            Self::Bool(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Text(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Nbt(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Ident(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Lore(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Enchantments(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::AttackRange(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Potion {
                potion,
                color,
                rest,
            } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(potion))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(color))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(rest)),
            Self::Profile(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::CustomModelData {
                floats,
                flags,
                strings,
                colors,
            } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(floats))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(flags))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(strings))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(colors)),
            Self::TooltipDisplay { hide, hidden } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(hide))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(hidden)),
            Self::WritableBook { pages, filtered } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pages))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(filtered)),
            Self::WrittenBook(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Stacks(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Fireworks { flight, explosions } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(flight))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(explosions)),
            Self::FireworkExplosion(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::LodestoneTracker { target, tracked } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(target))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(tracked)),
            Self::Trim { material, pattern } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(material))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pattern)),
            Self::TrimDirect { material, pattern } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(material))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pattern)),
            Self::StewEffects(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Instrument(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::BannerPatterns(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::PaintingVariant(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Raw(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
        }
    }
}
impl crate::retained::OwnedHeap for FireworkExplosion {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            shape,
            colors,
            fade,
            trail,
            twinkle,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(shape))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(colors))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(fade))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(trail))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(twinkle))
    }
}
impl crate::retained::OwnedHeap for Profile {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            name,
            id,
            properties,
            skin,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(name))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(id))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(properties))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(skin))
    }
}
impl crate::retained::OwnedHeap for SkinPatch {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            body,
            cape,
            elytra,
            slim,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(body))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(cape))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(elytra))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(slim))
    }
}
impl crate::retained::OwnedHeap for WirePatch {
    fn owned_heap_bytes(&self) -> usize {
        let Self(field_0) = self;
        0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
    }
}
impl crate::retained::OwnedHeap for Stack {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            item,
            count,
            added,
            removed,
            wire,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(item))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(count))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(added))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(removed))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(wire))
    }
}
impl crate::retained::OwnedHeap for Slot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for DelimitedSlot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for Template {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for Hashed {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            item,
            count,
            added,
            removed,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(item))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(count))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(added))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(removed))
    }
}
impl crate::retained::OwnedHeap for HashedSlot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
// End generated retained traversals.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashed_slot_decodes_a_map_and_a_set() {
        let packet = [
            1, 20, 4, 3, // present, item id, count, three added entries
            5, 0, 0, 0, 17, // 5 -> 17 (overwritten)
            6, 0, 0, 0, 99, // 6 -> 99
            5, 255, 255, 255, 255, // 5 -> -1
            3, 9, 10, 9, // three removal entries, two unique
        ];
        let mut reader = Reader::new(&packet);
        assert_eq!(
            HashedSlot::read(&mut reader).unwrap(),
            Some(Hashed {
                item: 20,
                count: 4,
                added: vec![(5, -1), (6, 99)],
                removed: vec![9, 10],
            })
        );
        assert_eq!(reader.remaining(), 0);
    }

    #[test]
    fn hashed_slot_rejects_over_limit_wire_counts_even_with_duplicate_keys() {
        let mut added = Writer::new();
        added.bytes(&[1, 20, 4]); // present, item, count
        added.varint(257);
        for _ in 0..257 {
            added.varint(5);
            added.i32(17);
        }
        added.varint(0);
        assert!(HashedSlot::read(&mut Reader::new(&added.data)).is_err());

        let mut removed = Writer::new();
        removed.bytes(&[1, 20, 4]);
        removed.varint(0);
        removed.varint(257);
        for _ in 0..257 {
            removed.varint(9);
        }
        assert!(HashedSlot::read(&mut Reader::new(&removed.data)).is_err());
    }
    use crate::text::literal;

    fn round<T: PartialEq + std::fmt::Debug, C: Codec<T>>(v: T) {
        let mut w = Writer::new();
        C::write(&v, &mut w);
        let mut r = Reader::new(&w.data);
        assert_eq!(C::read(&mut r).unwrap(), v);
        assert_eq!(r.remaining(), 0);
    }

    /// A stack holding bundles `depth` deep, each the only stack in the one around it.
    fn nested_bundles(depth: usize) -> Vec<u8> {
        // count (or item) 1, item (or count) 1, one added component, none removed: bundle_contents, one stack.
        let level = [1, 1, 1, 0, component::BUNDLE_CONTENTS as u8, 1];
        let mut bytes = level.repeat(depth);
        bytes.extend([1, 1, 0, 0]);
        bytes
    }

    /// Decodes `bytes` as a slot on a thread with the 2 MiB stack network threads get.
    fn read_on_network_stack(bytes: Vec<u8>) -> Result<Option<Stack>> {
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || Slot::read(&mut Reader::new(&bytes)))
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn items_nested_without_end_are_refused_instead_of_overflowing_the_stack() {
        // About 1.2 MB, under the 2 MiB frame cap: without a limit this aborts the process.
        assert!(read_on_network_stack(nested_bundles(200_000)).is_err());
        // A potion whose effect hides an effect that hides another, 200,000 times over.
        let mut potion = vec![1, 1, 1, 0, component::POTION_CONTENTS as u8, 0, 0, 1, 5];
        potion.extend([0, 1, 0, 0, 0, 1].repeat(200_000));
        potion.extend([0, 1, 0, 0, 0, 0, 0]);
        assert!(read_on_network_stack(potion).is_err());
        // A can_break predicate whose exact component matcher holds another can_break, 200,000 deep.
        let mut predicate = vec![1, 1, 1, 0, component::CAN_BREAK as u8];
        predicate.extend([1, 0, 0, 0, 1, component::CAN_BREAK as u8].repeat(200_000));
        predicate.extend([0]);
        assert!(read_on_network_stack(predicate).is_err());
    }

    #[test]
    fn deeply_nested_bundles_still_decode() {
        let bytes = nested_bundles(MAX_NESTING as usize);
        let mut stack = read_on_network_stack(bytes.clone()).unwrap().unwrap();
        let mut depth = 0;
        while let Some(Component::Stacks(inner)) = stack.component(component::BUNDLE_CONTENTS) {
            stack = inner[0].clone();
            depth += 1;
        }
        assert_eq!(depth, MAX_NESTING);
        // A refused stack leaves nothing counted behind on its thread.
        assert!(Slot::read(&mut Reader::new(&nested_bundles(MAX_NESTING as usize + 1))).is_err());
        assert!(Slot::read(&mut Reader::new(&bytes)).unwrap().is_some());
    }

    #[test]
    fn a_wire_patch_tells_what_it_adds() {
        // Two added components (damage 3, then can_break's bytes as read)
        // and one removed.
        let mut w = Writer::new();
        w.varint(2);
        w.varint(1);
        w.varint(component::DAMAGE);
        w.byte_array(&[3]);
        w.varint(component::CAN_BREAK);
        w.byte_array(&[1, 0, 0, 0, 0, 0]);
        w.varint(component::ENCHANTMENTS);
        assert!(WirePatch::adds(&w.data, component::DAMAGE));
        assert!(WirePatch::adds(&w.data, component::CAN_BREAK));
        assert!(!WirePatch::adds(&w.data, component::ENCHANTMENTS));
        assert!(!WirePatch::adds(&[], component::CAN_BREAK));
    }

    #[test]
    fn potion_contents_round_trip() {
        let mut arrow = Stack::new(7, 3);
        arrow.added.push((
            component::POTION_CONTENTS,
            Component::Potion {
                potion: Some(31),
                color: None,
                rest: Vec::new(),
            },
        ));
        round::<Option<Stack>, Slot>(Some(arrow));
        // A custom colour, one custom effect (speed II for 600 ticks, shown,
        // no hidden effect) and a custom name survive as they came.
        let mut w = Writer::new();
        w.bool(false);
        w.bool(true);
        w.i32(0x00FF_8800);
        w.varint(1);
        for v in [1, 1, 600] {
            w.varint(v);
        }
        for b in [false, true, true, false] {
            w.bool(b);
        }
        w.bool(true);
        w.string("Tea");
        let mut r = Reader::new(&w.data);
        let read = Component::read(component::POTION_CONTENTS, &mut r).unwrap();
        assert_eq!(r.remaining(), 0);
        let Component::Potion {
            potion,
            color,
            rest,
        } = &read
        else {
            panic!("{read:?}");
        };
        assert_eq!((*potion, *color), (None, Some(0x00FF_8800)));
        assert!(!rest.is_empty());
        let mut again = Writer::new();
        read.write(component::POTION_CONTENTS, &mut again);
        assert_eq!(again.data, w.data);
    }

    #[test]
    fn stacks_round_trip() {
        round::<Option<Stack>, Slot>(None);
        round::<Option<Stack>, Slot>(Some(Stack::new(42, 64)));
        let mut sword = Stack::new(900, 1);
        sword.added.push((component::DAMAGE, Component::Int(17)));
        sword.added.push((
            component::CUSTOM_NAME,
            Component::Text(literal("Excalibur")),
        ));
        sword.added.push((
            component::ENCHANTMENTS,
            Component::Enchantments(vec![(5, 3), (12, 1)]),
        ));
        sword
            .added
            .push((component::DYED_COLOR, Component::Int(-6265536)));
        sword.added.push((
            component::LORE,
            Component::Lore(vec![literal("a"), literal("b")]),
        ));
        sword.removed.push(component::REPAIR_COST);
        let mut book = Stack::new(1100, 1);
        book.added.push((
            component::WRITTEN_BOOK_CONTENT,
            Component::WrittenBook(WrittenBook {
                title: "Notes".into(),
                author: "Guest".into(),
                generation: 1,
                pages: vec![literal("one"), literal("two")],
                pages_filtered: vec![None, Some(literal("2"))],
                title_filtered: Some("N".into()),
                resolved: true,
            }),
        ));
        book.added
            .push((component::MAP_POST_PROCESSING, Component::Int(1)));
        round::<Option<Stack>, Slot>(Some(book));
        // OminousBottleAmplifier.STREAM_CODEC: a VarInt.
        let mut bottle = Stack::new(1200, 1);
        bottle
            .added
            .push((component::OMINOUS_BOTTLE_AMPLIFIER, Component::Int(3)));
        let mut w = Writer::new();
        Slot::write(&Some(bottle.clone()), &mut w);
        assert_eq!(w.data, [1, 0xb0, 0x09, 1, 0, 65, 3]);
        round::<Option<Stack>, Slot>(Some(bottle));
        let mut quill = Stack::new(1099, 1);
        quill.added.push((
            component::WRITABLE_BOOK_CONTENT,
            Component::WritableBook {
                pages: vec!["a".into(), String::new()],
                filtered: vec![None, Some("b".into())],
            },
        ));
        round::<Option<Stack>, Slot>(Some(quill));
        assert_eq!(sword.damage(), 17);
        round::<Option<Stack>, Slot>(Some(sword.clone()));
        let names = persistent::NameLookup::new(&|registry, id| match (registry, id) {
            ("minecraft:enchantment", 5) => Some("minecraft:sharpness".into()),
            ("minecraft:enchantment", 12) => Some("minecraft:looting".into()),
            _ => None,
        });
        round::<Option<Hashed>, HashedSlot>(Some(Hashed::create(&sword, &names).unwrap()));
        round::<Option<Hashed>, HashedSlot>(None);
    }

    #[test]
    fn fireworks_components_round_trip() {
        let mut rocket = Stack::new(42, 1);
        rocket.added.push((
            component::FIREWORKS,
            Component::Fireworks {
                flight: 3,
                explosions: vec![
                    FireworkExplosion {
                        shape: 4,
                        colors: vec![0xff0000, 0x00ff00],
                        fade: vec![0x0000ff],
                        trail: true,
                        twinkle: false,
                    },
                    FireworkExplosion {
                        shape: 0,
                        colors: vec![],
                        fade: vec![],
                        trail: false,
                        twinkle: true,
                    },
                ],
            },
        ));
        rocket.added.push((
            component::FIREWORK_EXPLOSION,
            Component::FireworkExplosion(FireworkExplosion {
                shape: 2,
                colors: vec![7],
                fade: vec![],
                trail: false,
                twinkle: false,
            }),
        ));
        round::<Option<Stack>, Slot>(Some(rocket));
    }

    #[test]
    fn charged_projectiles_are_item_stack_templates() {
        // A crossbow (id 7) loaded with one arrow (id 9): ChargedProjectiles
        // is a list of ItemStackTemplate, the item before the count.
        let bytes = [1, 7, 1, 0, 51, 1, 9, 1, 0, 0];
        let stack = Slot::read(&mut Reader::new(&bytes)).unwrap().unwrap();
        assert_eq!(
            stack.component(component::CHARGED_PROJECTILES),
            Some(&Component::Stacks(vec![Stack::new(9, 1)]))
        );
        let mut w = Writer::new();
        Slot::write(&Some(stack), &mut w);
        assert_eq!(w.data, bytes);
    }

    #[test]
    fn bundle_contents_are_item_stack_templates() {
        // A bundle (id 7) holding 32 of item 9: BundleContents is a list of
        // ItemStackTemplate, as ChargedProjectiles is.
        let bytes = [1, 7, 1, 0, 52, 1, 9, 32, 0, 0];
        let stack = Slot::read(&mut Reader::new(&bytes)).unwrap().unwrap();
        assert_eq!(
            stack.component(component::BUNDLE_CONTENTS),
            Some(&Component::Stacks(vec![Stack::new(9, 32)]))
        );
        let mut w = Writer::new();
        Slot::write(&Some(stack), &mut w);
        assert_eq!(w.data, bytes);
    }

    #[test]
    fn filtered_book_pages_are_read_and_kept() {
        // A writable book with one page "hi" and its filtered "**".
        let bytes = [1, 7, 1, 0, 56, 1, 2, b'h', b'i', 1, 2, b'*', b'*'];
        let stack = Slot::read(&mut Reader::new(&bytes)).unwrap().unwrap();
        assert_eq!(
            stack.component(component::WRITABLE_BOOK_CONTENT),
            Some(&Component::WritableBook {
                pages: vec!["hi".into()],
                filtered: vec![Some("**".into())],
            })
        );
    }

    #[test]
    fn empty_stack_is_a_zero_count() {
        let mut w = Writer::new();
        Slot::write(&None, &mut w);
        assert_eq!(w.data, [0]);
        let mut w = Writer::new();
        Slot::write(&Some(Stack::new(1, 2)), &mut w);
        assert_eq!(w.data, [2, 1, 0, 0]);
    }

    #[test]
    fn unknown_components_are_errors() {
        // 122 is past DataComponents' last id (cushion_color, 121).
        let bytes = [1, 5, 1, 0, 122];
        assert!(Slot::read(&mut Reader::new(&bytes)).is_err());
    }

    #[test]
    fn attack_range_and_profiles_round_trip() {
        let mut sword = Stack::new(900, 1);
        sword.added.push((
            component::ATTACK_RANGE,
            Component::AttackRange([0.0, 3.0, 0.0, 4.0, 0.1, 1.0]),
        ));
        sword.added.push((
            component::PROFILE,
            Component::Profile(Profile {
                name: Some("Player53470".into()),
                id: Some(0x7a5d_6a1a_30d7_4187_88c5_efe9_1201_8922),
                properties: vec![("textures".into(), "dGV4dHVyZXM=".into(), None)],
                skin: SkinPatch {
                    body: Some("minecraft:entity/player/wide/steve".into()),
                    cape: None,
                    elytra: None,
                    slim: Some(true),
                },
            }),
        ));
        round::<Option<Stack>, Slot>(Some(sword));
    }

    #[test]
    fn a_partial_profile_decodes_from_the_wire() {
        // count 1, item 1, one added component of kind 72 (profile): a partial
        // profile with an empty name, a UUID, one unsigned texture property
        // and an empty skin patch.
        let uuid = [
            0x7a, 0x5d, 0x6a, 0x1a, 0x30, 0xd7, 0x41, 0x87, 0x88, 0xc5, 0xef, 0xe9, 0x12, 0x01,
            0x89, 0x22,
        ];
        let mut bytes = vec![1, 1, 1, 0, 72, 0, 1, 0, 1];
        bytes.extend_from_slice(&uuid);
        bytes.extend_from_slice(&[1, 8]);
        bytes.extend_from_slice(b"textures");
        bytes.extend_from_slice(&[1, b'x', 0, 0, 0, 0, 0]);
        let mut r = Reader::new(&bytes);
        let stack = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        let Some(Component::Profile(profile)) = stack.component(component::PROFILE) else {
            panic!("the profile component did not decode");
        };
        assert_eq!(profile.name.as_deref(), Some(""));
        assert_eq!(profile.id, Some(0x7a5d_6a1a_30d7_4187_88c5_efe9_1201_8922));
        assert_eq!(
            profile.properties,
            [("textures".to_owned(), "x".to_owned(), None)]
        );
    }

    #[test]
    fn direct_trim_decodes_complete_official_inventory_stack_payload() {
        // Slot portion of our actual Java26.3 ClientboundContainerSetSlotPacket;
        // complete packet and official client decode retained with H284 proof.
        let hex = "01bd080200000a0300046b6565700000011c003a000e6d696e6563726166743a676f6c6408000f496e6c696e65206d6174657269616c000f6d696e6563726166743a636f61737408000e496e6c696e65207061747465726e00";
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let mut reader = Reader::new(&bytes);
        let stack = Slot::read(&mut reader).unwrap();
        assert_eq!(reader.remaining(), 0);
        let component = stack.as_ref().unwrap().component(component::TRIM).unwrap();
        assert_eq!(
            component,
            &Component::TrimDirect {
                material: TrimHolder::Direct(TrimMaterial {
                    palette_id: "minecraft:gold".into(),
                    description: Tag::String("Inline material".into()),
                }),
                pattern: TrimHolder::Direct(TrimPattern {
                    asset_id: "minecraft:coast".into(),
                    description: Tag::String("Inline pattern".into()),
                    decal: false,
                }),
            }
        );
        let mut writer = Writer::new();
        Slot::write(&stack, &mut writer);
        assert_eq!(writer.data, bytes);
        // Existing direct HashOps path is reused unchanged.
        let mut raw = Writer::new();
        component.write(component::TRIM, &mut raw);
        let code = component.code(component::TRIM, &NoNames);
        assert!(code.is_some());
        assert_eq!(
            code,
            Component::Raw(raw.data).code(component::TRIM, &NoNames)
        );
    }

    #[test]
    fn components_read_past_keep_their_bytes() {
        // Vanilla 26.3's encoding (tools/test_item_wire_parity.py) of a chestplate's
        // armour trim (decoded: both holders are references), a banner's patterns
        // (one direct), a pot's sherds and a stew's effects: one server's
        // inventory, recipe book and advancements had them.
        for (hex, kind) in [
            ("01bd0801003a0502", 58),
            ("01890b01004a02200e000b6d696e6563726166743a7801790b", 74),
            ("01880301004c01f60801000001be0c0100000001d30c010000", 76),
            ("01a408010037020f6412a001", 55),
            // A goat horn's instrument by reference (InstrumentComponent's holder).
            ("01bd0801003f02", 63),
        ] {
            let bytes: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            let mut r = Reader::new(&bytes);
            let stack = Slot::read(&mut r).unwrap();
            assert_eq!(r.remaining(), 0, "component {kind}");
            let expected = |c: &Component| match kind {
                58 => {
                    *c == Component::Trim {
                        material: 4,
                        pattern: 1,
                    }
                }
                // night_vision for 100 ticks, poison for the default 160.
                55 => *c == Component::StewEffects(vec![(15, 100), (18, 160)]),
                63 => *c == Component::Instrument(1),
                _ => matches!(c, Component::Raw(_)),
            };
            assert!(
                stack
                    .as_ref()
                    .and_then(|s| s.component(kind))
                    .is_some_and(expected)
            );
            let mut w = Writer::new();
            Slot::write(&stack, &mut w);
            assert_eq!(w.data, bytes, "component {kind}");
        }
    }

    #[test]
    fn negative_holder_ids_and_holder_set_sizes_are_refused() {
        // Vanilla 26.3's ByteBufCodecs.holder looks a nonzero id up with
        // `byIdOrThrow(id - 1)`, and holderSet sizes its list with `new ArrayList(size)`:
        // neither takes a negative value. `1` is a valid value at the same place.
        let slot = |kind: i32, component: &[u8]| {
            // Count 1, item 1, one added component, none removed.
            let mut w = Writer::new();
            for v in [1, 1, 1, 0, kind] {
                w.varint(v);
            }
            w.data.extend_from_slice(component);
            let mut r = Reader::new(&w.data);
            Slot::read(&mut r).map(|stack| (stack, r.remaining()))
        };
        for (value, valid) in [(1, true), (-1, false), (i32::MIN, false)] {
            let mut v = Writer::new();
            v.varint(value);
            // kinetic_weapon: default fields, then a sound holder (`value`) and no hit sound.
            let mut kinetic = vec![10, 0, 0, 0, 0, 0, 0, 0, 0, 0x3f, 0x80, 0, 0, 1];
            kinetic.extend_from_slice(&v.data);
            kinetic.push(0);
            // can_break: one predicate whose blocks are a holder set (`value`, an empty
            // list when 1), with no properties, NBT or component matchers.
            let mut can_break = vec![1, 1];
            can_break.extend_from_slice(&v.data);
            can_break.extend([0, 0, 0, 0]);
            for (kind, bytes) in [
                (component::KINETIC_WEAPON, kinetic),
                (component::CAN_BREAK, can_break),
            ] {
                let read = slot(kind, &bytes);
                if valid {
                    assert!(
                        matches!(read, Ok((Some(_), 0))),
                        "component {kind}: {read:?}"
                    );
                } else {
                    assert!(read.is_err(), "component {kind} with {value}: {read:?}");
                }
            }
        }
    }

    #[test]
    fn painting_variants_decode_by_reference() {
        // Holder<PaintingVariant>: a reference (its id plus one) is typed; a
        // direct variant (0, width, height, asset id, no title, no author)
        // is read past. Both encode back to the same bytes.
        let asset = b"minecraft:x";
        let mut direct = vec![1u8, 7, 1, 0, 109, 0, 2, 1, asset.len() as u8];
        direct.extend_from_slice(asset);
        direct.extend_from_slice(&[0, 0]);
        for (bytes, expected) in [
            (
                vec![1u8, 7, 1, 0, 109, 5],
                Some(Component::PaintingVariant(4)),
            ),
            (direct, None),
        ] {
            let mut r = Reader::new(&bytes);
            let stack = Slot::read(&mut r).unwrap();
            assert_eq!(r.remaining(), 0);
            let c = stack
                .as_ref()
                .and_then(|s| s.component(component::PAINTING_VARIANT))
                .unwrap();
            match &expected {
                Some(e) => assert_eq!(c, e),
                None => assert!(matches!(c, Component::Raw(_))),
            }
            let mut w = Writer::new();
            Slot::write(&stack, &mut w);
            assert_eq!(w.data, bytes);
        }
    }
}
