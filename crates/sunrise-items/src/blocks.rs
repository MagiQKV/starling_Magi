//! Per-state gameplay facts exported from vanilla's own block-state accessors
//! (`gameplay-facts.json`), indexed by registry state ID.
mod decode;
use crate::Result;
use mod_vocab::{BlockSoundCause, BlockSoundType, BlockSoundTypeIdentity, SoundEventKey};
use serde_json::Value;
use std::{io, path::Path, sync::Arc};
use sunrise_core::fast_hash::FxHashMap;
use sunrise_world::{
    level::{Behaviours, GameplayStateSource, data::BlockSound},
    registry::{BlockRegistry, BlockStateId},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderShape {
    Model,
    Invisible,
    Animated,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fluid {
    None,
    Water,
    Lava,
    /// A mod's world fluid: a fluid to a bucket's ray, neither water nor lava to anything else.
    Modded,
}
/// `SignBlockEntity.createDefaultSignText` of a content sign: the `DyeColor` id and glow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SignTextDefaults {
    pub color: u8,
    pub glowing: bool,
}
#[derive(Clone, Debug)]
pub struct StateFacts {
    pub name: Arc<str>,
    pub emission: u8,
    /// The block declares `dynamic_light`: its parts' `light_emission` answers what a cell emits
    /// (`IBlockExtension.hasDynamicLightEmission`); `emission` is the light of a cell without one.
    pub dynamic_light: bool,
    pub dampening: u8,
    pub skylight_down: bool,
    pub shape_occlusion: bool,
    pub can_occlude: bool,
    pub solid_render: bool,
    pub hardness: f32,
    pub requires_tool: bool,
    pub replaceable: bool,
    pub random_ticks: bool,
    pub block_entity: bool,
    pub render_shape: RenderShape,
    /// `BlockState.shouldSpawnTerrainParticles`: default hit and destroy debris.
    pub spawn_terrain_particles: bool,
    /// Whether the breaking crack is drawn on the block (`false`: a content
    /// block declared `destroy_overlay: false`).
    pub destroy_overlay: bool,
    pub full_collision: bool,
    pub friction: f32,
    pub explosion_resistance: f32,
    pub item: Arc<str>,
    /// The item pick-block takes (`BlockState.getCloneItemStack`): `item` unless the block
    /// declares its own, as a crop picks its seed.
    pub pick_item: Arc<str>,
    pub sounds: BlockSoundType,
    pub fluid: Fluid,
    /// Fluid amount 1..=8 (8 = source/falling surface), 0 when there is no fluid.
    pub fluid_level: u8,
    pub fluid_falling: bool,
    pub waterlogged: bool,
    /// `hasOffsetFunction`: the model is jittered per column.
    pub random_offset: bool,
    /// Explicit load-time offset limits; absent for vanilla rows with class-derived defaults.
    pub offset_limits: Option<(f32, f32)>,
    /// Whether the outline, not just the model, follows BlockState.getOffset.
    pub outline_offset: bool,
    /// `BlockState.isSolid()` (legacy solidity; fluid surfaces read it).
    pub legacy_solid: bool,
    /// `isFaceSturdy(.., SupportType.FULL)` by Direction ordinal.
    pub sturdy_full: u8,
    /// The block's class chain (`TransparentBlock`, `LeavesBlock`, ...), most specific first.
    pub classes: Arc<[Arc<str>]>,
    /// The classes hot paths test per state, [`BlockClass::of`] `classes`.
    pub class_bits: BlockClass,
    /// `getShape` (the outline used for picking) as boxes in block space,
    /// without the random offset; and its edges as LevelRenderer draws them.
    pub outline: Arc<[[f64; 6]]>,
    pub outline_edges: Arc<[[f64; 6]]>,
    /// `getMapColor(..).id` (0 = NONE).
    pub map_color: u8,
}
/// `MapColor.col` by id.
pub const MAP_COLORS: [u32; 62] = [
    0, 8368696, 16247203, 13092807, 16711680, 10526975, 10987431, 31744, 16777215, 10791096,
    9923917, 7368816, 4210943, 9402184, 16776437, 14188339, 11685080, 6724056, 15066419, 8375321,
    15892389, 5000268, 10066329, 5013401, 8339378, 3361970, 6704179, 6717235, 10040115, 1644825,
    16445005, 6085589, 4882687, 55610, 8476209, 7340544, 13742497, 10441252, 9787244, 7367818,
    12223780, 6780213, 10505550, 3746083, 8874850, 5725276, 8014168, 4996700, 4993571, 5001770,
    9321518, 2430480, 12398641, 9715553, 6035741, 1474182, 3837580, 5647422, 1356933, 6579300,
    14200723, 8365974,
];
/// The 12 edges of the unit cube (outline data predating the export).
pub fn cube_edges() -> Vec<[f64; 6]> {
    let mut edges = Vec::new();
    for a in 0..3 {
        for (u, v) in [(0., 0.), (1., 0.), (0., 1.), (1., 1.)] {
            let mut from = [0.0f64; 3];
            let (b, c) = ((a + 1) % 3, (a + 2) % 3);
            from[b] = u;
            from[c] = v;
            let mut to = from;
            to[a] = 1.0;
            edges.push([from[0], from[1], from[2], to[0], to[1], to[2]]);
        }
    }
    edges
}
/// The shape `BlockBehaviour.getVisualShape` answers ([`StateFacts::visual_shape`]): the one
/// `ClipContext.Block.VISUAL` rays (the camera's, a mod's `ClipBlock::Visual`) stop on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisualShape {
    /// `BlockBehaviour.getVisualShape`'s default: the collision shape, with the ray's context.
    Collision,
    /// `Shapes.empty()`: nothing, the ray passes.
    Empty,
    /// `Shapes.block()`: the full cube.
    Block,
    /// The selection outline (`getShape`), with its column offset.
    Outline,
}
/// The classes of a state's chain that per-entity and per-block paths test, as bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockClass(u8);

impl BlockClass {
    /// `PowderSnowBlock`.
    pub const POWDER_SNOW: Self = Self(1);

    /// The bits of the classes in `chain`.
    pub fn of(chain: &[Arc<str>]) -> Self {
        let bit = |class: &str| match class {
            "PowderSnowBlock" => Self::POWDER_SNOW.0,
            _ => 0,
        };
        Self(chain.iter().fold(0, |bits, class| bits | bit(class)))
    }

    /// Whether every bit of `class` is set.
    pub const fn contains(self, class: Self) -> bool {
        self.0 & class.0 == class.0
    }
}

/// Which of the four `SignBlock` subclasses a block is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignForm {
    /// `CeilingHangingSignBlock` or `WallHangingSignBlock`.
    pub hanging: bool,
    /// `WallSignBlock` or `WallHangingSignBlock`.
    pub wall: bool,
}
impl SignForm {
    /// The block entity type its `newBlockEntity` makes.
    pub fn block_entity_type(self) -> &'static str {
        if self.hanging {
            "minecraft:hanging_sign"
        } else {
            "minecraft:sign"
        }
    }
}
impl StateFacts {
    pub fn has_class(&self, name: &str) -> bool {
        self.classes.iter().any(|c| &**c == name)
    }
    /// A pane-shaped block: one of the `IronBarsBlock` class, which glass panes, stained glass
    /// panes and iron bars share, and a mod block declared on that template belongs to. Whatever
    /// reads connected textures treats them alike.
    pub fn is_pane(&self) -> bool {
        self.has_class("IronBarsBlock")
    }
    /// Which shape `BlockBehaviour.getVisualShape` gives this state (`ClipContext.Block.VISUAL`),
    /// from the first class of the chain that overrides it: `TransparentBlock` (glass, stained
    /// and tinted glass, copper grates), `IronBarsBlock` (bars and panes) and `PowderSnowBlock`
    /// give nothing, `SoulSandBlock` and `MudBlock` a full block, `SnowLayerBlock` and
    /// `FenceBlock` their outline (`getShape`). Any other block, a mod block on one of
    /// these templates included, keeps vanilla's default, its collision shape.
    pub fn visual_shape(&self) -> VisualShape {
        self.classes
            .iter()
            .find_map(|class| match &**class {
                "TransparentBlock" | "IronBarsBlock" | "PowderSnowBlock" => {
                    Some(VisualShape::Empty)
                }
                "SoulSandBlock" | "MudBlock" => Some(VisualShape::Block),
                "SnowLayerBlock" | "FenceBlock" => Some(VisualShape::Outline),
                _ => None,
            })
            .unwrap_or(VisualShape::Collision)
    }
    /// `OffsetType.XZ`/`XYZ` with `getMaxHorizontalOffset` and
    /// `getMaxVerticalOffset`, as (max horizontal, max vertical): vertical 0
    /// for XZ. None without an offset function.
    pub fn max_offset(&self) -> Option<(f32, f32)> {
        self.random_offset.then(|| {
            self.offset_limits.unwrap_or_else(|| {
                inherited_offset_limits(&self.name, self.has_class("SpeleothemBlock"))
            })
        })
    }
    /// `BlockState.getOffset(pos)`: the column's jitter, zero without an
    /// offset function.
    pub fn offset_at(&self, x: i32, z: i32) -> [f64; 3] {
        self.max_offset().map_or([0.0; 3], |max| {
            sunrise_core::random::column_offset(max, x, z)
        })
    }
}
/// The prepared vanilla rows predate explicit offset limits; preserve their class defaults.
pub fn inherited_offset_limits(name: &str, speleothem: bool) -> (f32, f32) {
    let horizontal = if speleothem { 0.125 } else { 0.25 };
    let vertical = match name.strip_prefix("minecraft:").unwrap_or(name) {
        "small_dripleaf" => 0.1,
        "short_grass" | "fern" | "short_dry_grass" | "tall_dry_grass" => 0.2,
        _ => 0.0,
    };
    (horizontal, vertical)
}

impl StateFacts {
    /// A `SignBlock`'s form, by class: a mod's sign has its template's,
    /// whatever its name.
    pub fn sign_form(&self) -> Option<SignForm> {
        self.has_class("SignBlock").then(|| SignForm {
            hanging: self.has_class("CeilingHangingSignBlock")
                || self.has_class("WallHangingSignBlock"),
            wall: self.has_class("WallSignBlock") || self.has_class("WallHangingSignBlock"),
        })
    }
}
/// Compact, owned behaviour inputs retained until the normal behaviour startup stage.
/// No borrowed gameplay JSON survives the fact loader. Test resource loads may
/// memoize these owned tables; normal game builds retain no process-wide fact cache.
/// That memo bypasses itself only for the one registration-dependent input today, mod
/// fluids: a new input that depends on registrations must join its key or its bypass.
#[derive(Clone, Debug, PartialEq)]
pub struct GameplayProjection {
    flags: u16,
    emission: u64,
    dampening: u64,
    hardness: f64,
    push: Arc<str>,
    placement_sound: BlockSound,
}

impl GameplayProjection {
    fn from_entry(
        entry: &decode::Entry<'_>,
        state: &StateFacts,
        strings: &mut FxHashMap<String, Arc<str>>, // LOOKUP
    ) -> Self {
        fn intern(strings: &mut FxHashMap<String, Arc<str>>, value: &str) -> Arc<str> {
            if let Some(existing) = strings.get(value) {
                return Arc::clone(existing);
            }
            let value_arc: Arc<str> = Arc::from(value);
            strings.insert(value.to_owned(), Arc::clone(&value_arc));
            value_arc
        }
        Self {
            flags: [
                entry.replaceable,
                entry.random_ticks,
                entry.solid_render,
                entry.liquid,
                entry.block_entity,
                entry.ignited_by_lava,
                entry.can_occlude,
                entry.full_collision,
                entry.skylight_down,
                entry.requires_tool,
                entry.shape_occlusion,
            ]
            .into_iter()
            .enumerate()
            .fold(0, |flags, (i, set)| flags | (u16::from(set) << i)),
            emission: entry.emission.as_u64().unwrap_or(0),
            dampening: entry.dampening.as_u64().unwrap_or(0),
            hardness: entry.hardness.as_f64().unwrap_or(0.0),
            push: intern(strings, entry.push.as_deref().unwrap_or("")),
            placement_sound: BlockSound::from_type(&state.sounds, BlockSoundCause::Place),
        }
    }
}

impl GameplayStateSource for GameplayProjection {
    fn flag(&self, name: &str) -> bool {
        const FLAGS: [&str; 11] = [
            "replaceable",
            "random_ticks",
            "solid_render",
            "liquid",
            "block_entity",
            "ignited_by_lava",
            "can_occlude",
            "full_collision",
            "skylight_down",
            "requires_tool",
            "shape_occlusion",
        ];
        FLAGS
            .iter()
            .position(|field| *field == name)
            .is_some_and(|index| self.flags & (1 << index) != 0)
    }
    fn unsigned(&self, name: &str) -> u64 {
        match name {
            "emission" => self.emission,
            "dampening" => self.dampening,
            _ => 0,
        }
    }
    fn number(&self, name: &str) -> f64 {
        if name == "hardness" {
            self.hardness
        } else {
            0.0
        }
    }
    fn text(&self, name: &str) -> &str {
        if name == "push" { &self.push } else { "" }
    }
    fn placement_sound(
        &self,
        _: &mut dyn FnMut(&str) -> io::Result<SoundEventKey>,
    ) -> io::Result<BlockSound> {
        Ok(self.placement_sound.clone())
    }
}

#[derive(Clone)]
pub struct BlockFacts {
    pub states: Vec<StateFacts>,
    pub air: BlockStateId,
    /// Each sign block's `SignBlock.getWoodType` name.
    pub woods: FxHashMap<Arc<str>, Arc<str>>, // LOOKUP
    /// The text a new sign of a content block starts with, for the signs that declare it.
    pub sign_texts: FxHashMap<Arc<str>, SignTextDefaults>, // LOOKUP
}
impl BlockFacts {
    pub fn load(root: &Path, registry: &BlockRegistry) -> Result<Self> {
        let behaviours: Value =
            sunrise_world::json_file::read(&root.join("block-behaviours.json"))?;
        Self::load_with_behaviour_json(root, registry, &behaviours)
    }

    /// Load both tables from one resource root, sharing each JSON decode.
    /// No data is cached across calls: changes to prepared packs or mods are read again.
    pub fn load_pair(root: &Path, registry: &BlockRegistry) -> Result<(Self, Behaviours)> {
        let behaviours: Value =
            sunrise_world::json_file::read(&root.join("block-behaviours.json"))?;
        Self::load_with_behaviours(root, registry, &behaviours)
    }

    /// Decode state facts once, retaining only the small owned fields needed later.
    /// `parallel`: the JSON validation pass may run on a thread of its own.
    pub fn load_with_projection(
        root: &Path,
        registry: &BlockRegistry,
        behaviours: &Value,
        parallel: bool,
    ) -> Result<(Self, Vec<GameplayProjection>)> {
        Self::load_with_callback(root, registry, behaviours, parallel, |entries, states| {
            let mut strings = FxHashMap::default(); // LOOKUP
            Ok(entries
                .iter()
                .zip(states)
                .map(|(entry, state)| GameplayProjection::from_entry(entry, state, &mut strings))
                .collect())
        })
    }

    pub fn load_with_behaviour_json(
        root: &Path,
        registry: &BlockRegistry,
        behaviours: &Value,
    ) -> Result<Self> {
        Ok(Self::load_with_callback(root, registry, behaviours, true, |_, _| Ok(()))?.0)
    }

    /// Build both tables from the same behaviour document and gameplay decoder.
    pub fn load_with_behaviours(
        root: &Path,
        registry: &BlockRegistry,
        behaviours: &Value,
    ) -> Result<(Self, Behaviours)> {
        let (facts, gameplay) = Self::load_with_projection(root, registry, behaviours, true)?;
        let behaviours = Behaviours::load_with_gameplay(registry, root, behaviours, &gameplay)?;
        Ok((facts, behaviours))
    }

    fn load_with_callback<T>(
        root: &Path,
        registry: &BlockRegistry,
        behaviours: &Value,
        parallel: bool,
        callback: impl FnOnce(&[decode::Entry<'_>], &[StateFacts]) -> Result<T>,
    ) -> Result<(Self, T)> {
        let path = root.join("gameplay-facts.json");
        let bytes = sunrise_world::json_file::read_bytes(&path)?;
        let validate =
            || sunrise_world::json_file::parse::<decode::Validate>(&path, &bytes).map(drop);
        if !parallel {
            validate()?;
            return Self::decode_with_callback(&path, &bytes, registry, behaviours, callback);
        }
        // The validation pass (a third of the load) only reports errors: it
        // reads the file beside the decode, and its error still wins.
        std::thread::scope(|scope| {
            let validated = scope.spawn(validate);
            let decoded = Self::decode_with_callback(&path, &bytes, registry, behaviours, callback);
            validated
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
            decoded
        })
    }

    fn decode_with_callback<T>(
        path: &Path,
        bytes: &[u8],
        registry: &BlockRegistry,
        behaviours: &Value,
        callback: impl FnOnce(&[decode::Entry<'_>], &[StateFacts]) -> Result<T>,
    ) -> Result<(Self, T)> {
        let raw: decode::Gameplay<'_> = sunrise_world::json_file::parse(path, bytes)?;
        let entries = raw
            .states
            .0
            .as_ref()
            .ok_or("missing gameplay state facts")?;
        if entries.len() != registry.len() {
            return Err("gameplay facts do not match the block registry".into());
        }
        // Class chains and per-state behaviour flags exported from the actual block objects.
        let behaviour_states = behaviours["states"]
            .as_array()
            .filter(|s| s.len() == registry.len())
            .ok_or("block behaviour facts do not match the block registry")?;
        let mut class_names: FxHashMap<String, Arc<str>> = FxHashMap::default(); // LOOKUP
        // LOOKUP
        let chains: FxHashMap<&str, Arc<[Arc<str>]>> = behaviours["blocks"]
            .as_array()
            .ok_or("missing block behaviour classes")?
            .iter()
            .filter_map(|b| {
                let chain = b["class"]
                    .as_array()?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|c| {
                        class_names
                            .entry(c.to_owned())
                            .or_insert_with(|| Arc::from(c))
                            .clone()
                    });
                Some((b["name"].as_str()?, chain.collect()))
            })
            .collect();
        let woods = behaviours["blocks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| {
                b["class"]
                    .as_array()
                    .is_some_and(|chain| chain.iter().any(|c| c == "SignBlock"))
            })
            .filter_map(|b| {
                Some((
                    Arc::from(b["name"].as_str()?),
                    Arc::from(b["fields"]["type"]["name"].as_str()?),
                ))
            })
            .collect();
        let sign_texts = behaviours["blocks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|b| {
                let fields = &b["fields"];
                Some((
                    Arc::from(b["name"].as_str()?),
                    SignTextDefaults {
                        color: u8::try_from(fields["sign_text_color"].as_u64()?).ok()?,
                        glowing: fields["sign_text_glow"].as_bool()?,
                    },
                ))
            })
            .collect();
        let mut names: FxHashMap<String, Arc<str>> = FxHashMap::default(); // LOOKUP
        let mut intern = |s: &str| -> Arc<str> {
            if let Some(name) = names.get(s) {
                return name.clone();
            }
            let name: Arc<str> = Arc::from(s);
            names.insert(s.to_owned(), name.clone());
            name
        };
        let mut sound_events: FxHashMap<String, SoundEventKey> = FxHashMap::default(); // LOOKUP
        let mut sound_event = |id: Option<&str>| -> Result<SoundEventKey> {
            let name = id.unwrap_or("");
            if let Some(key) = sound_events.get(name) {
                return Ok(key.clone());
            }
            let key = SoundEventKey::parse(name)
                .ok_or_else(|| format!("invalid block sound event identifier: {name:?}"))?;
            sound_events.insert(name.to_owned(), key.clone());
            Ok(key)
        };
        let mut shapes = decode::Shapes::default();
        let mut states = Vec::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            let id = BlockStateId(index as u32);
            if entry.id != Some(index as u64) {
                return Err("gameplay facts are not in registry order".into());
            }
            let state = registry.state(id).ok_or("missing registry state")?;
            let sound = &entry.sound;
            let identity = match sound.identity.as_deref() {
                Some("other") => BlockSoundTypeIdentity::Other,
                Some("wood") => BlockSoundTypeIdentity::Wood,
                Some("nether_wood") => BlockSoundTypeIdentity::NetherWood,
                Some("stem") => BlockSoundTypeIdentity::Stem,
                Some("cherry_wood") => BlockSoundTypeIdentity::CherryWood,
                Some("bamboo_wood") => BlockSoundTypeIdentity::BambooWood,
                Some(other) => {
                    return Err(format!(
                        "{}: block state {index} has unknown sound type identity {other:?}",
                        path.display()
                    )
                    .into());
                }
                None => {
                    return Err(format!(
                        "{}: block state {index} is missing its sound type identity. \
                         Prepare these resources again with the launcher or sunrise-prepare --prepare",
                        path.display()
                    )
                    .into());
                }
            };
            let prop = |k: &str| state.properties.get(k).map(String::as_str);
            let (fluid, fluid_level, fluid_falling) = match state.name.as_str() {
                "minecraft:water" | "minecraft:lava" => {
                    let level: u8 = prop("level").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let kind = if state.name == "minecraft:water" {
                        Fluid::Water
                    } else {
                        Fluid::Lava
                    };
                    // LiquidBlock: level 0 is the source; 1..7 flowing; >=8 falling.
                    if level == 0 {
                        (kind, 8, false)
                    } else if level >= 8 {
                        (kind, 8, true)
                    } else {
                        (kind, 8 - level, false)
                    }
                }
                "minecraft:bubble_column"
                | "minecraft:kelp"
                | "minecraft:kelp_plant"
                | "minecraft:seagrass"
                | "minecraft:tall_seagrass" => (Fluid::Water, 8, false),
                _ if prop("waterlogged") == Some("true") => (Fluid::Water, 8, false),
                name if sunrise_world::fluid::mod_fluid_of_block_name(name).is_some() => {
                    let level: u8 = prop("level").and_then(|v| v.parse().ok()).unwrap_or(0);
                    match level {
                        0 => (Fluid::Modded, 8, false),
                        1..=7 => (Fluid::Modded, 8 - level, false),
                        _ => (Fluid::Modded, 8, true),
                    }
                }
                _ => (Fluid::None, 0, false),
            };
            let air = matches!(
                state.name.as_str(),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            );
            let cube = move || {
                if air {
                    Vec::new()
                } else {
                    vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]
                }
            };
            let edges = move || if air { Vec::new() } else { cube_edges() };
            let outline = shapes.intern(entry.outline, cube)?;
            let outline_edges = shapes.intern(entry.outline_edges, edges)?;
            // The export holds MapColor.col; ids are positions in MAP_COLORS.
            let col = entry.map_color.unwrap_or(0) as u32;
            let map_color = if col == 0 {
                0
            } else {
                MAP_COLORS.iter().position(|c| *c == col).unwrap_or(0) as u8
            };
            let chain = chains
                .get(state.name.as_str())
                .cloned()
                .ok_or("missing block behaviour class chain")?;
            states.push(StateFacts {
                map_color,
                outline,
                outline_edges,
                name: intern(&state.name),
                emission: entry.emission.as_f64().unwrap_or(0.0) as u8,
                dynamic_light: entry.dynamic_light,
                dampening: entry.dampening.as_f64().unwrap_or(0.0) as u8,
                skylight_down: entry.skylight_down,
                shape_occlusion: entry.shape_occlusion,
                can_occlude: entry.can_occlude,
                solid_render: entry.solid_render,
                hardness: entry.hardness.as_f64().unwrap_or(0.0) as f32,
                requires_tool: entry.requires_tool,
                replaceable: entry.replaceable,
                random_ticks: entry.random_ticks,
                block_entity: entry.block_entity,
                render_shape: match entry.render_shape.as_deref() {
                    Some("INVISIBLE") => RenderShape::Invisible,
                    Some("ENTITYBLOCK_ANIMATED") => RenderShape::Animated,
                    _ => RenderShape::Model,
                },
                spawn_terrain_particles: entry.spawn_terrain_particles.unwrap_or(true),
                destroy_overlay: !entry.no_destroy_overlay,
                full_collision: entry.full_collision,
                friction: entry.friction as f32,
                explosion_resistance: entry.explosion_resistance as f32,
                item: intern(entry.item.as_deref().unwrap_or("minecraft:air")),
                pick_item: intern(
                    entry
                        .pick_item
                        .as_deref()
                        .or(entry.item.as_deref())
                        .unwrap_or("minecraft:air"),
                ),
                sounds: BlockSoundType {
                    identity,
                    volume: sound.volume as f32,
                    pitch: sound.pitch as f32,
                    break_sound: sound_event(sound.r#break.id.as_deref())?,
                    step: sound_event(sound.step.id.as_deref())?,
                    place: sound_event(sound.place.id.as_deref())?,
                    hit: sound_event(sound.hit.id.as_deref())?,
                    fall: sound_event(sound.fall.id.as_deref())?,
                },
                fluid,
                fluid_level,
                fluid_falling,
                waterlogged: prop("waterlogged") == Some("true"),
                random_offset: entry.offset,
                offset_limits: entry.offset_limits.as_ref().map(|limits| limits.0),
                outline_offset: entry.outline_offset.unwrap_or(entry.offset),
                legacy_solid: behaviour_states[index][1].as_u64().unwrap_or(0) & 1 != 0,
                sturdy_full: (behaviour_states[index][0].as_u64().unwrap_or(0) & 63) as u8,
                class_bits: BlockClass::of(&chain),
                classes: chain,
            });
        }
        let extra = callback(entries, &states)?;
        Ok((
            Self {
                states,
                air: registry
                    .default_state("minecraft:air")
                    .ok_or("missing air")?,
                woods,
                sign_texts,
            },
            extra,
        ))
    }
    /// A state the registry doesn't have (a server with mods we lack sent it)
    /// has air's facts.
    #[inline]
    pub fn get(&self, id: BlockStateId) -> &StateFacts {
        self.states
            .get(id.0 as usize)
            .unwrap_or_else(|| &self.states[self.air.0 as usize])
    }
    /// `SignBlock.getWoodType`'s name for a sign block.
    pub fn wood_type(&self, block: &str) -> Option<&str> {
        self.woods.get(block).map(|wood| &**wood)
    }
    /// A content sign's default text, when it declares one.
    pub fn sign_text(&self, block: &str) -> Option<SignTextDefaults> {
        self.sign_texts.get(block).copied()
    }
    pub fn is_air(&self, id: BlockStateId) -> bool {
        matches!(
            &*self.get(id).name,
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        )
    }
}

#[cfg(test)]
mod pane_tests {
    use super::*;

    fn state(name: &str, classes: &[&str]) -> StateFacts {
        let text = |s: &str| -> Arc<str> { s.into() };
        let classes: Arc<[Arc<str>]> = classes.iter().map(|c| text(c)).collect();
        let sound = SoundEventKey::parse("").unwrap();
        StateFacts {
            name: text(name),
            emission: 0,
            dynamic_light: false,
            dampening: 0,
            skylight_down: false,
            shape_occlusion: false,
            can_occlude: false,
            solid_render: false,
            hardness: 0.0,
            requires_tool: false,
            replaceable: false,
            random_ticks: false,
            block_entity: false,
            render_shape: RenderShape::Model,
            spawn_terrain_particles: true,
            destroy_overlay: true,
            full_collision: false,
            friction: 0.6,
            explosion_resistance: 0.0,
            item: text("minecraft:air"),
            pick_item: text("minecraft:air"),
            sounds: BlockSoundType {
                identity: BlockSoundTypeIdentity::Other,
                volume: 1.0,
                pitch: 1.0,
                break_sound: sound.clone(),
                step: sound.clone(),
                place: sound.clone(),
                hit: sound.clone(),
                fall: sound,
            },
            fluid: Fluid::None,
            fluid_level: 0,
            fluid_falling: false,
            waterlogged: false,
            random_offset: false,
            offset_limits: None,
            outline_offset: false,
            legacy_solid: false,
            sturdy_full: 0,
            class_bits: BlockClass::of(&classes),
            classes,
            outline: Arc::from([]),
            outline_edges: Arc::from([]),
            map_color: 0,
        }
    }

    #[test]
    fn a_pane_is_a_block_of_the_iron_bars_class_whatever_its_name() {
        let pane = ["IronBarsBlock", "Block"];
        for name in [
            "minecraft:glass_pane",
            "minecraft:iron_bars",
            "mymod:crystal_lattice",
        ] {
            assert!(state(name, &pane).is_pane(), "{name}");
        }
        // A stained pane's class chain starts at its own subclass.
        assert!(
            state(
                "minecraft:red_stained_glass_pane",
                &["StainedGlassPaneBlock", "IronBarsBlock"]
            )
            .is_pane()
        );
        assert!(!state("mymod:fake_glass_pane", &["Block"]).is_pane());
    }

    #[test]
    fn powder_snow_is_a_bit_of_the_class_chain_whatever_the_name() {
        let snow = |name: &str, classes: &[&str]| {
            state(name, classes)
                .class_bits
                .contains(BlockClass::POWDER_SNOW)
        };
        assert!(snow("minecraft:powder_snow", &["PowderSnowBlock", "Block"]));
        assert!(snow("mymod:slush", &["PowderSnowBlock", "Block"]));
        assert!(!snow("minecraft:snow_block", &["Block"]));
    }
}
