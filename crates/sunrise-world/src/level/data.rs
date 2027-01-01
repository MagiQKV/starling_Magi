//! Behaviour tables built once from the pinned client resources.
use super::{
    Behaviours, GameplayStateSource,
    classes::{Class, ClassSet, Interface},
    states::{BlockId, PropKey, StateTable},
};
use crate::{
    collision::CachedCollisionRegistry,
    compression::invalid,
    fluid::{FluidBlockBindings, FluidKind, FluidState},
    registry::{BlockRegistry, BlockStateId, BlockTableFile},
    worldgen::tags::TagDefinitions,
};
use mod_api::{BlockSoundCause, BlockSoundType, SoundEventKey};
use serde_json::Value;
use std::{collections::HashMap, fs, io, path::Path, sync::Arc};
use sunrise_core::fast_hash::{FxHashMap, FxHashSet};
use sunrise_core::geometry::{Aabb, Direction, ShapeOp, Vec3, VoxelShape};
#[path = "data/cache.rs"]
mod cache;
pub(super) use cache::set_dir as set_cache_dir;

/// Per-state flags read from vanilla accessors over an empty level.
pub mod state_flags {
    pub const SOLID: u32 = 1;
    pub const AIR: u32 = 1 << 1;
    pub const CONDUCTOR: u32 = 1 << 2;
    pub const SIGNAL_SOURCE: u32 = 1 << 3;
    pub const ANALOG_OUTPUT: u32 = 1 << 4;
    pub const COLLISION_EMPTY: u32 = 1 << 5;
    pub const SUFFOCATING: u32 = 1 << 6;
    pub const REPLACEABLE: u32 = 1 << 7;
    pub const RANDOM_TICKS: u32 = 1 << 8;
    pub const SOLID_RENDER: u32 = 1 << 9;
    pub const LIQUID: u32 = 1 << 10;
    pub const BLOCK_ENTITY: u32 = 1 << 11;
    pub const IGNITED_BY_LAVA: u32 = 1 << 12;
    pub const CAN_OCCLUDE: u32 = 1 << 13;
    pub const FULL_COLLISION: u32 = 1 << 14;
    pub const SKYLIGHT_DOWN: u32 = 1 << 15;
    pub const REQUIRES_TOOL: u32 = 1 << 16;
    pub const SHAPE_OCCLUSION: u32 = 1 << 17;
    // `VanillaBlockBehaviourExporter`: the predicate could not run on an empty level.
    pub const CONDUCTOR_ERROR: u32 = 1 << 20;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushReaction {
    PushPull,
    Push,
    Popped,
    Immoveable,
    IgnoreEntity,
}

#[derive(Clone, Debug)]
pub struct StateFacts {
    pub flags: u32,
    /// isFaceSturdy bits: support type (FULL, CENTER, RIGID) * 6 + direction.
    pub sturdy: u32,
    /// getSignal / getDirectSignal over an empty level, 4 bits per direction.
    pub weak: u32,
    pub strong: u32,
    pub fluid: FluidState,
    pub emission: u8,
    pub dampening: u8,
    pub hardness: f32,
    pub placement_sound: BlockSound,
    /// Original properties reaction, retained when a reload removes an override.
    pub push: PushReaction,
    pub(crate) resolved_push: super::piston_reactions::CachedReaction,
    pub instrument: u8,
    /// Index into `Behaviours::shapes`, or -1 for an uncached (dynamic) shape.
    pub shape: i32,
    /// Column-offset limits for the declared default collision, not the cached metadata.
    pub(crate) collision_offset: Option<(f32, f32)>,
}

impl StateFacts {
    /// Whether a random tick at a block in this state can do anything
    /// ([`super::Behaviours::random_tick_candidate`]): a randomly ticking block, or lava.
    pub fn random_tick_candidate(&self) -> bool {
        self.flags & state_flags::RANDOM_TICKS != 0
            || super::fluids::fluid_randomly_ticks(self.fluid.kind())
    }
}

#[derive(Clone, Debug)]
pub struct SetType {
    pub name: Box<str>,
    pub can_open_by_hand: bool,
    pub can_open_by_wind_charge: bool,
    pub arrows: bool,
    /// true: MOBS sensitivity (living entities only); false: EVERYTHING.
    pub mobs_only: bool,
    pub door_open: Arc<str>,
    pub door_close: Arc<str>,
    pub trapdoor_open: Arc<str>,
    pub trapdoor_close: Arc<str>,
    pub plate_on: Arc<str>,
    pub plate_off: Arc<str>,
    pub button_on: Arc<str>,
    pub button_off: Arc<str>,
}

/// A block sound type's selected event and base levels for one action.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockSound {
    pub event: SoundEventKey,
    pub volume: f32,
    pub pitch: f32,
}

impl BlockSound {
    pub fn from_type(sound: &BlockSoundType, cause: BlockSoundCause) -> Self {
        Self {
            event: sound.event(cause).clone(),
            volume: sound.volume,
            pitch: sound.pitch,
        }
    }

    /// `BlockItem.place`: use the placing item's event override, but retain the
    /// contextual sound type's levels for the placement volume and pitch.
    pub fn for_placement(mut self, item: &str) -> Self {
        use std::sync::LazyLock;
        // `SolidBucketItem.getPlaceSound`: powder snow is vanilla's solid bucket.
        static EMPTY_POWDER_SNOW: LazyLock<SoundEventKey> = LazyLock::new(|| {
            SoundEventKey::parse("minecraft:item.bucket.empty_powder_snow").unwrap()
        });
        if item == "minecraft:powder_snow_bucket" {
            self.event = EMPTY_POWDER_SNOW.clone();
        }
        self.volume = (self.volume + 1.0) / 2.0;
        self.pitch *= 0.8;
        self
    }
}

/// Precomputed queries over one cached collision shape.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShapeInfo {
    /// `Block.isFaceFull(shape, direction)` per direction bit.
    pub full_faces: u8,
    /// `!shape.getFaceShape(direction).isEmpty()` per direction bit.
    pub nonempty_faces: u8,
    /// WallBlock `isCovered(shape.getFaceShape(DOWN), test)` for the post (bit 0)
    /// and the north/east/south/west wall tests (bits 1..=4).
    pub wall_cover: u8,
}

pub(crate) fn analyse_shape(shape: &VoxelShape) -> io::Result<ShapeInfo> {
    let err = |e: sunrise_core::geometry::ShapeError| invalid(e.to_string());
    let mut info = ShapeInfo::default();
    let block = VoxelShape::block();
    // The faces are not kept on the shape: only these facts are.
    for direction in Direction::ALL {
        let face = shape.face_shape_transient(direction).map_err(err)?;
        if !block.join_is_not_empty(&face, ShapeOp::XOR).map_err(err)? {
            info.full_faces |= 1 << direction as u8;
        }
        if !face.is_empty() {
            info.nonempty_faces |= 1 << direction as u8;
        }
    }
    let above = shape.face_shape_transient(Direction::Down).map_err(err)?;
    let px = |v: f64| v / 16.0;
    let tests = [
        (7.0, 7.0, 9.0, 9.0),
        (7.0, 0.0, 9.0, 9.0),
        (7.0, 7.0, 16.0, 9.0),
        (7.0, 7.0, 9.0, 16.0),
        (0.0, 7.0, 9.0, 9.0),
    ];
    for (bit, (x0, z0, x1, z1)) in tests.into_iter().enumerate() {
        let test = VoxelShape::from_box(Aabb::new(
            Vec3::new(px(x0), 0.0, px(z0)),
            Vec3::new(px(x1), 1.0, px(z1)),
        ))
        .map_err(err)?;
        if !test
            .join_is_not_empty(&above, ShapeOp::ONLY_FIRST)
            .map_err(err)?
        {
            info.wall_cover |= 1 << bit;
        }
    }
    Ok(info)
}

/// Fluid tags as masks over `FluidKind::mask`.
#[derive(Clone, Copy, Debug, Default)]
pub struct FluidTags {
    pub water: u8,
    pub lava: u8,
    pub supports_frogspawn: u8,
    pub supports_lily_pad: u8,
    pub supports_sugar_cane_adjacently: u8,
    pub bubble_column_can_occupy: u8,
}

/// A set of blocks (a resolved block tag).
#[derive(Clone, Debug, Default)]
pub struct BlockSet(Vec<u64>);
impl BlockSet {
    pub fn with_capacity(blocks: usize) -> Self {
        Self(vec![0; blocks.div_ceil(64)])
    }
    pub fn insert(&mut self, block: BlockId) {
        let i = block.0 as usize;
        if i / 64 >= self.0.len() {
            self.0.resize(i / 64 + 1, 0);
        }
        self.0[i / 64] |= 1 << (i % 64);
    }
    pub fn contains(&self, block: BlockId) -> bool {
        let i = block.0 as usize;
        self.0.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }
}

/// Index into a fence gate's load-resolved sounds.
#[derive(Clone, Copy, Debug)]
pub enum GateSoundSite {
    Use,
    Explosion,
    Redstone,
}

#[derive(Clone, Debug)]
pub struct BlockData {
    pub class: Class,
    /// Recognised classes of the Java class chain, most derived first; ported
    /// overrides dispatch along it so `super` calls reach the next override.
    pub chain: Vec<Class>,
    pub classes: ClassSet,
    pub interfaces: u16,
    pub set_type: Option<Arc<SetType>>,
    /// Resolved sounds in use, explosion, redstone order.
    pub gate_open: [Option<Arc<str>>; 3],
    pub gate_close: [Option<Arc<str>>; 3],
    pub open_sound: Option<Arc<str>>,
    pub close_sound: Option<Arc<str>>,
    pub ticks_to_stay_pressed: i32,
    pub max_weight: i32,
    /// Block-valued configuration: concrete (powder), fruit (stems), potted
    /// content, dead coral, stair base, candle (candle cakes), required nylium.
    pub link: Option<BlockId>,
    /// Second block link: attached stem (stems) or stem (attached stems).
    pub link2: Option<BlockId>,
    /// Support blocks (stems, plants); a content mod's connecting block's
    /// `connects_to` (a `PipeBlock` alone in its chain).
    pub support_tag: Option<Arc<BlockSet>>,
    pub support_tag2: Option<Arc<BlockSet>>,
    pub feature: Option<Arc<str>>,
    pub grow_probability: f64,
    pub growth_direction: Direction,
    pub schedule_fluid_ticks: bool,
    /// A declared boolean waterlogged property adds placement and shape defaults.
    pub declared_waterlogged: bool,
    pub weather: u8,
    pub ignite_odds: i32,
    pub burn_odds: i32,
    pub item: Arc<str>,
    pub dynamic_shape: bool,
    /// A content block opts into base VegetationBlock survival instead of its
    /// template's survival. The loader leaves native vegetation chains alone.
    pub(super) declared_vegetation: bool,
    /// Explicit block-wide `redstone_conductor` override for state-only queries.
    pub(super) declared_redstone_conductor: Option<bool>,
}
impl BlockData {
    pub fn is(&self, class: Class) -> bool {
        self.class == class || self.classes.contains(class)
    }
    pub fn implements(&self, interface: Interface) -> bool {
        self.interfaces & interface.mask() != 0
    }
}

/// Item-to-block placement bindings (BlockItem and its subclasses).
#[derive(Clone, Debug)]
pub struct ItemBinding {
    pub block: BlockId,
    pub wall_block: Option<BlockId>,
    /// StandingAndWallBlockItem.attachmentDirection (DOWN for torches/signs, UP for hanging signs).
    pub attachment: Option<Direction>,
    pub kind: ItemKind,
    /// GameMasterBlockItem (command/structure/jigsaw blocks): only placeable
    /// by players that can use game master blocks.
    pub game_master: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Block,
    DoubleHigh,
    StandingAndWall,
    Scaffolding,
    PlaceOnWater,
    HangingSign,
    SolidBucket,
    Other,
}

macro_rules! named_blocks {
    ($($field:ident = $name:literal,)*) => {
        /// Blocks referenced by identity in vanilla code (`Blocks.X`).
        #[derive(Clone, Copy, Debug)]
        pub struct Named { $(pub $field: BlockId,)* }
        impl Named {
            #[cfg(test)]
            const TEST_NAMES: &'static [&'static str] = &[$(concat!("minecraft:", $name),)*];

            pub(super) fn resolve(table: &StateTable) -> io::Result<Self> {
                Ok(Self { $($field: table.block_by_name(concat!("minecraft:", $name)).ok_or_else(|| invalid(concat!("missing block ", $name)))?,)* })
            }
        }
    };
}
named_blocks! {
    air = "air",
    cave_air = "cave_air",
    void_air = "void_air",
    water = "water",
    lava = "lava",
    stone = "stone",
    cobblestone = "cobblestone",
    obsidian = "obsidian",
    basalt = "basalt",
    soul_soil = "soul_soil",
    blue_ice = "blue_ice",
    ice = "ice",
    frosted_ice = "frosted_ice",
    snow = "snow",
    snow_block = "snow_block",
    powder_snow = "powder_snow",
    dirt = "dirt",
    grass_block = "grass_block",
    mycelium = "mycelium",
    podzol = "podzol",
    farmland = "farmland",
    dirt_path = "dirt_path",
    mud = "mud",
    clay = "clay",
    sponge = "sponge",
    wet_sponge = "wet_sponge",
    fire = "fire",
    soul_fire = "soul_fire",
    redstone_wire = "redstone_wire",
    comparator = "comparator",
    repeater = "repeater",
    redstone_torch = "redstone_torch",
    redstone_wall_torch = "redstone_wall_torch",
    redstone_block = "redstone_block",
    redstone_lamp = "redstone_lamp",
    observer = "observer",
    piston = "piston",
    sticky_piston = "sticky_piston",
    piston_head = "piston_head",
    moving_piston = "moving_piston",
    tnt = "tnt",
    magma_block = "magma_block",
    soul_sand = "soul_sand",
    bubble_column = "bubble_column",
    kelp = "kelp",
    kelp_plant = "kelp_plant",
    seagrass = "seagrass",
    tall_seagrass = "tall_seagrass",
    cactus = "cactus",
    cactus_flower = "cactus_flower",
    sugar_cane = "sugar_cane",
    bamboo = "bamboo",
    bamboo_sapling = "bamboo_sapling",
    scaffolding = "scaffolding",
    melon = "melon",
    pumpkin = "pumpkin",
    carved_pumpkin = "carved_pumpkin",
    jack_o_lantern = "jack_o_lantern",
    barrier = "barrier",
    cake = "cake",
    flower_pot = "flower_pot",
    cauldron = "cauldron",
    water_cauldron = "water_cauldron",
    lava_cauldron = "lava_cauldron",
    powder_snow_cauldron = "powder_snow_cauldron",
    dragon_egg = "dragon_egg",
    tripwire = "tripwire",
    tripwire_hook = "tripwire_hook",
    slime_block = "slime_block",
    honey_block = "honey_block",
    hopper = "hopper",
    note_block = "note_block",
    chorus_plant = "chorus_plant",
    chorus_flower = "chorus_flower",
    end_stone = "end_stone",
    vine = "vine",
    lily_pad = "lily_pad",
    small_dripleaf = "small_dripleaf",
    big_dripleaf = "big_dripleaf",
    big_dripleaf_stem = "big_dripleaf_stem",
    pointed_dripstone = "pointed_dripstone",
    ladder = "ladder",
    sweet_berry_bush = "sweet_berry_bush",
    torchflower = "torchflower",
    pitcher_plant = "pitcher_plant",
    pitcher_crop = "pitcher_crop",
    moss_block = "moss_block",
    short_grass = "short_grass",
    tall_grass = "tall_grass",
    fern = "fern",
    large_fern = "large_fern",
    dead_bush = "dead_bush",
    netherrack = "netherrack",
    soul_campfire = "soul_campfire",
    campfire = "campfire",
    light = "light",
    sculk_sensor = "sculk_sensor",
    calibrated_sculk_sensor = "calibrated_sculk_sensor",
    sculk_shrieker = "sculk_shrieker",
    sculk_catalyst = "sculk_catalyst",
    sculk = "sculk",
    sculk_vein = "sculk_vein",
    lectern = "lectern",
    target = "target",
    daylight_detector = "daylight_detector",
    lever = "lever",
    beehive = "beehive",
    bee_nest = "bee_nest",
    composter = "composter",
    respawn_anchor = "respawn_anchor",
    end_portal_frame = "end_portal_frame",
    crafter = "crafter",
    copper_bulb = "copper_bulb",
    glow_lichen = "glow_lichen",
    hanging_roots = "hanging_roots",
    mangrove_roots = "mangrove_roots",
    big_dripleaf_fallback = "big_dripleaf",
    nether_portal = "nether_portal",
    chain_command_block = "chain_command_block",
    frogspawn = "frogspawn",
    turtle_egg = "turtle_egg",
    sniffer_egg = "sniffer_egg",
    sea_pickle = "sea_pickle",
    coarse_dirt = "coarse_dirt",
    rooted_dirt = "rooted_dirt",
    crimson_nylium = "crimson_nylium",
    warped_nylium = "warped_nylium",
}

macro_rules! tags {
    ($($field:ident = $name:literal,)*) => {
        /// Block tags consulted by ported behaviour.
        #[derive(Clone, Debug, Default)]
        pub struct Tags { $(pub $field: Arc<BlockSet>,)* }
        impl Tags {
            pub(super) fn resolve(all: &FxHashMap<String, Arc<BlockSet>>) -> Self {
                Self { $($field: all.get(concat!("minecraft:", $name)).cloned().unwrap_or_default(),)* }
            }
        }
    };
}
tags! {
    leaves = "leaves",
    logs = "logs",
    prevents_nearby_leaf_decay = "prevents_nearby_leaf_decay",
    walls = "walls",
    fences = "fences",
    wooden_fences = "wooden_fences",
    fence_gates = "fence_gates",
    stairs = "stairs",
    slabs = "slabs",
    doors = "doors",
    trapdoors = "trapdoors",
    rails = "rails",
    beds = "beds",
    wall_post_override = "wall_post_override",
    replaceable = "replaceable",
    dirt = "dirt",
    sand = "sand",
    ice = "ice",
    snow = "snow",
    soul_fire_base_blocks = "soul_fire_base_blocks",
    washed_away_by_fluids = "washed_away_by_fluids",
    blocks_fluid_flow = "blocks_fluid_flow",
    blocks_motion = "blocks_motion",
    unstable_bottom_center = "unstable_bottom_center",
    cannot_support_snow_layer = "cannot_support_snow_layer",
    support_override_snow_layer = "support_override_snow_layer",
    maintains_farmland = "maintains_farmland",
    supports_vegetation = "supports_vegetation",
    supports_crops = "supports_crops",
    supports_cactus = "supports_cactus",
    supports_sugar_cane = "supports_sugar_cane",
    supports_sugar_cane_adjacently = "supports_sugar_cane_adjacently",
    supports_bamboo = "supports_bamboo",
    supports_cocoa = "supports_cocoa",
    supports_azalea = "supports_azalea",
    supports_dry_vegetation = "supports_dry_vegetation",
    supports_nether_sprouts = "supports_nether_sprouts",
    supports_nether_wart = "supports_nether_wart",
    supports_wither_rose = "supports_wither_rose",
    supports_lily_pad = "supports_lily_pad",
    supports_frogspawn = "supports_frogspawn",
    supports_big_dripleaf = "supports_big_dripleaf",
    supports_small_dripleaf = "supports_small_dripleaf",
    supports_mangrove_propagule = "supports_mangrove_propagule",
    supports_hanging_mangrove_propagule = "supports_hanging_mangrove_propagule",
    supports_chorus_plant = "supports_chorus_plant",
    supports_chorus_flower = "supports_chorus_flower",
    support_override_cactus_flower = "support_override_cactus_flower",
    cannot_support_seagrass = "cannot_support_seagrass",
    cannot_support_kelp = "cannot_support_kelp",
    overrides_mushroom_light_requirement = "overrides_mushroom_light_requirement",
    enables_bubble_column_push_up = "enables_bubble_column_push_up",
    enables_bubble_column_drag_down = "enables_bubble_column_drag_down",
    shulker_boxes = "shulker_boxes",
    pale_oak_logs = "pale_oak_logs",
    convertible_to_mud = "convertible_to_mud",
    grows_crops = "grows_crops",
    candles = "candles",
    candle_cakes = "candle_cakes",
    campfires = "campfires",
    buttons = "buttons",
    pressure_plates = "pressure_plates",
    wool = "wool",
    crops = "crops",
    small_flowers = "small_flowers",
    flowers = "flowers",
    saplings = "saplings",
    anvil = "anvil",
    lanterns = "lanterns",
    climbable = "climbable",
    nylium = "nylium",
    mushroom_grow_block = "mushroom_grow_block",
    guarded_by_piglins = "guarded_by_piglins",
    copper = "copper",
    copper_chests = "copper_chests",
    copper_golem_statues = "copper_golem_statues",
}

/// Property keys interned at load.
macro_rules! props {
    ($($field:ident = $name:literal,)*) => {
        #[derive(Clone, Copy, Debug)]
        pub struct Props { $(pub $field: PropKey,)* }
        impl Props {
            pub(super) fn resolve(table: &mut StateTable) -> Self {
                Self { $($field: table.key($name),)* }
            }
        }
    };
}
props! {
    waterlogged = "waterlogged",
    facing = "facing",
    half = "half",
    shape = "shape",
    open = "open",
    powered = "powered",
    hinge = "hinge",
    in_wall = "in_wall",
    axis = "axis",
    age = "age",
    level = "level",
    layers = "layers",
    snowy = "snowy",
    north = "north",
    south = "south",
    east = "east",
    west = "west",
    up = "up",
    down = "down",
    distance = "distance",
    persistent = "persistent",
    moisture = "moisture",
    face = "face",
    lit = "lit",
    power = "power",
    delay = "delay",
    locked = "locked",
    mode = "mode",
    triggered = "triggered",
    extended = "extended",
    kind = "type",
    part = "part",
    occupied = "occupied",
    hanging = "hanging",
    attached = "attached",
    candles = "candles",
    pickles = "pickles",
    eggs = "eggs",
    hatch = "hatch",
    note = "note",
    instrument = "instrument",
    bites = "bites",
    rotation = "rotation",
    stage = "stage",
    leaves = "leaves",
    bottom = "bottom",
    falling = "falling",
    drag = "drag",
    tilt = "tilt",
    attachment = "attachment",
    vertical_direction = "vertical_direction",
    thickness = "thickness",
    berries = "berries",
    flower_amount = "flower_amount",
    segment_amount = "segment_amount",
    charges = "charges",
    eye = "eye",
    has_bottle_0 = "has_bottle_0",
    disarmed = "disarmed",
    inverted = "inverted",
    enabled = "enabled",
    conditional = "conditional",
    short = "short",
    unstable = "unstable",
    tip = "tip",
    honey_level = "honey_level",
    bloom = "bloom",
    natural = "natural",
    creaking_heart_state = "creaking_heart_state",
    cracked = "cracked",
    has_book = "has_book",
    has_record = "has_record",
    signal_fire = "signal_fire",
    orientation = "orientation",
    crafting = "crafting",
    side_chain = "side_chain",
    slot_0_occupied = "slot_0_occupied",
    slot_1_occupied = "slot_1_occupied",
    slot_2_occupied = "slot_2_occupied",
    slot_3_occupied = "slot_3_occupied",
    slot_4_occupied = "slot_4_occupied",
    slot_5_occupied = "slot_5_occupied",
    copper_golem_pose = "copper_golem_pose",
    sculk_sensor_phase = "sculk_sensor_phase",
    shrieking = "shrieking",
    can_summon = "can_summon",
    potent_sulfur_state = "potent_sulfur_state",
}

fn fail(message: &str) -> io::Error {
    invalid(message)
}

/// From the file's bytes in memory: several times faster than through a
/// reader on gameplay-facts.json (55 MB), which a first start parses.
fn read_json(path: &Path) -> io::Result<Value> {
    serde_json::from_slice(&fs::read(path)?).map_err(|e| invalid(e.to_string()))
}

fn interned(cache: &mut FxHashMap<String, Arc<str>>, text: &str) -> Arc<str> {
    cache
        .entry(text.to_owned())
        .or_insert_with(|| Arc::from(text))
        .clone()
}

fn set_type(value: &Value, cache: &mut FxHashMap<String, Arc<str>>) -> Option<SetType> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("");
    Some(SetType {
        name: value.get("name")?.as_str()?.into(),
        can_open_by_hand: value.get("canOpenByHand")?.as_bool()?,
        can_open_by_wind_charge: value.get("canOpenByWindCharge")?.as_bool()?,
        arrows: value.get("canButtonBeActivatedByArrows")?.as_bool()?,
        mobs_only: value.get("pressurePlateSensitivity")?.as_str()? == "MOBS",
        door_open: interned(cache, text("doorOpen")),
        door_close: interned(cache, text("doorClose")),
        trapdoor_open: interned(cache, text("trapdoorOpen")),
        trapdoor_close: interned(cache, text("trapdoorClose")),
        plate_on: interned(cache, text("pressurePlateClickOn")),
        plate_off: interned(cache, text("pressurePlateClickOff")),
        button_on: interned(cache, text("buttonClickOn")),
        button_off: interned(cache, text("buttonClickOff")),
    })
}

/// Build the block-state registry from the resources' `facts.json` (the
/// same source the native client uses): the cache folder's snapshot when it
/// matches the file and this build, the streamed JSON otherwise.
pub fn load_registry(root: &Path) -> io::Result<BlockRegistry> {
    Ok(load_registry_with_flags(root)?.0)
}

/// [`load_registry`] with each state's `(air, fluid)` columns.
pub fn load_registry_with_flags(root: &Path) -> io::Result<(BlockRegistry, Vec<(bool, bool)>)> {
    if let Some(cached) = cache::load_registry(root) {
        return Ok(cached);
    }
    // Read whole, then parsed from the slice: see `BlockRegistry::from_facts_json_bytes`.
    let loaded = BlockRegistry::from_facts_json_bytes(&fs::read(root.join("facts.json"))?)?;
    cache::store_registry(root, &loaded.0, &loaded.1);
    Ok(loaded)
}

pub(super) fn load(registry: &BlockRegistry, root: &Path) -> io::Result<Behaviours> {
    cached(registry, root, || load_uncached(registry, root))
}

/// [`load`] with `block-behaviours.json` already parsed by the caller.
pub(super) fn load_with_behaviour_json(
    registry: &BlockRegistry,
    root: &Path,
    behaviour: &Value,
) -> io::Result<Behaviours> {
    cached(registry, root, || {
        build_with_behaviour_json(registry, root, behaviour)
    })
}

/// [`load`] with the client's typed gameplay projection. The snapshot is
/// still tried first: on a hit the projection is not needed.
pub(super) fn load_with_gameplay<G: GameplayStateSource>(
    registry: &BlockRegistry,
    root: &Path,
    behaviour: &Value,
    gameplay_states: &[G],
) -> io::Result<Behaviours> {
    cached(registry, root, || {
        build_with_gameplay(registry, root, behaviour, gameplay_states)
    })
}

/// The snapshot when it matches, else `build` and refresh the snapshot.
fn cached(
    registry: &BlockRegistry,
    root: &Path,
    build: impl FnOnce() -> io::Result<Behaviours>,
) -> io::Result<Behaviours> {
    if let Some(behaviours) = cache::load(registry, root) {
        return Ok(behaviours);
    }
    let behaviours = build()?;
    cache::store(registry, root, &behaviours);
    Ok(behaviours)
}

fn load_uncached(registry: &BlockRegistry, root: &Path) -> io::Result<Behaviours> {
    let behaviour = read_json(&root.join("block-behaviours.json"))?;
    build_with_behaviour_json(registry, root, &behaviour)
}

fn build_with_behaviour_json(
    registry: &BlockRegistry,
    root: &Path,
    behaviour: &Value,
) -> io::Result<Behaviours> {
    let gameplay = read_json(&root.join("gameplay-facts.json"))?;
    let gameplay_states = gameplay["states"]
        .as_array()
        .ok_or_else(|| fail("missing gameplay states"))?;
    build_with_gameplay(registry, root, behaviour, gameplay_states)
}

fn build_with_gameplay<G: GameplayStateSource>(
    registry: &BlockRegistry,
    root: &Path,
    behaviour: &Value,
    gameplay_states: &[G],
) -> io::Result<Behaviours> {
    let mut table = StateTable::new(registry)?;
    let props = Props::resolve(&mut table);
    let named = Named::resolve(&table)?;
    let blocks_json = behaviour["blocks"]
        .as_array()
        .ok_or_else(|| fail("missing behaviour blocks"))?;
    let states_json = behaviour["states"]
        .as_array()
        .ok_or_else(|| fail("missing behaviour states"))?;
    if blocks_json.len() != table.block_count()
        || states_json.len() != table.state_count()
        || gameplay_states.len() != table.state_count()
    {
        return Err(fail("behaviour exports do not match the block registry"));
    }
    // Fluid registry order fixes the fluid tick type IDs.
    let fluids: Vec<&str> = behaviour["fluids"]
        .as_array()
        .ok_or_else(|| fail("missing fluid registry"))?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if fluids
        .iter()
        .copied()
        .ne(FluidKind::ALL.iter().map(|k| k.name()))
    {
        return Err(fail("fluid registry order differs from Sunrise's"));
    }

    let fluid_state_definitions = crate::fluid_definitions::load(behaviour, &fluids)?;

    // Tags.
    let bundle = read_json(&root.join("block-tags.json"))?;
    let mut definitions =
        TagDefinitions::with_conventions("block").map_err(|e| invalid(e.to_string()))?;
    for (name, text) in bundle
        .as_object()
        .ok_or_else(|| fail("invalid block tag bundle"))?
    {
        definitions
            .apply_json(
                name,
                "vanilla",
                text.as_str()
                    .ok_or_else(|| fail("invalid block tag text"))?,
            )
            .map_err(|e| invalid(e.to_string()))?;
    }
    let built = definitions.bind(|name, _| table.block_by_name(name).map(|_| name.to_owned()));
    let mut all_tags = FxHashMap::default(); // LOOKUP
    for (name, members) in &built.tags {
        let mut set = BlockSet::with_capacity(table.block_count());
        for member in members {
            if let Some(block) = table.block_by_name(member) {
                set.insert(block);
            }
        }
        all_tags.insert(name.clone(), Arc::new(set));
    }
    let tags = Tags::resolve(&all_tags);
    let tag = |name: &str| -> Option<Arc<BlockSet>> {
        all_tags
            .get(name.strip_prefix('#').unwrap_or(name))
            .cloned()
    };

    // Collision shapes.
    let collision_file = BlockTableFile::open(&root.join("cached-collision.nbt"), registry)?;
    let cached = CachedCollisionRegistry::from_table(collision_file.table("collision")?)?;
    let mut shapes: Vec<VoxelShape> = Vec::new();
    let mut shape_ids = Vec::with_capacity(table.state_count());
    for id in 0..table.state_count() {
        let Some(shape) = cached.cached_shape(BlockStateId(id as u32))? else {
            shape_ids.push(-1);
            continue;
        };
        let index = match shapes.iter().position(|s| s.same_identity(shape)) {
            Some(index) => index,
            None => {
                shapes.push(shape.clone());
                shapes.len() - 1
            }
        };
        shape_ids.push(index as i32);
    }

    let shape_info = shapes
        .iter()
        .map(analyse_shape)
        .collect::<io::Result<Vec<_>>>()?;

    let fluid_tags = load_fluid_tags(root)?;
    let item_axes = load_item_axes(root)?;

    // Per-state facts.
    let mut facts = Vec::with_capacity(table.state_count());
    let mut sound_keys: FxHashMap<String, SoundEventKey> = FxHashMap::default(); // LOOKUP
    let mut resolve_sound = |name: &str| {
        if let Some(key) = sound_keys.get(name) {
            return Ok(key.clone());
        }
        let key = SoundEventKey::parse(name)
            .ok_or_else(|| invalid(format!("invalid block sound event identifier: {name:?}")))?;
        sound_keys.insert(name.to_owned(), key.clone());
        Ok(key)
    };
    for (id, (exported, game)) in states_json.iter().zip(gameplay_states).enumerate() {
        let row = exported
            .as_array()
            .ok_or_else(|| fail("invalid behaviour state row"))?;
        let int = |i: usize| row.get(i).and_then(Value::as_i64).unwrap_or(0);
        let gb = |key: &str| game.flag(key);
        let mut flags = int(1) as u32 & (0x7f | state_flags::CONDUCTOR_ERROR);
        for (key, bit) in [
            ("replaceable", state_flags::REPLACEABLE),
            ("random_ticks", state_flags::RANDOM_TICKS),
            ("solid_render", state_flags::SOLID_RENDER),
            ("liquid", state_flags::LIQUID),
            ("block_entity", state_flags::BLOCK_ENTITY),
            ("ignited_by_lava", state_flags::IGNITED_BY_LAVA),
            ("can_occlude", state_flags::CAN_OCCLUDE),
            ("full_collision", state_flags::FULL_COLLISION),
            ("skylight_down", state_flags::SKYLIGHT_DOWN),
            ("requires_tool", state_flags::REQUIRES_TOOL),
            ("shape_occlusion", state_flags::SHAPE_OCCLUSION),
        ] {
            if gb(key) {
                flags |= bit;
            }
        }
        let fluid_kind = FluidKind::ALL
            .get(int(2) as usize)
            .copied()
            .ok_or_else(|| fail("invalid exported fluid"))?;
        let fluid = FluidState::new(
            fluid_kind,
            int(3) as u8,
            row.get(4).and_then(Value::as_bool).unwrap_or(false),
        );
        let fluid = registry
            .state(BlockStateId(id as u32))
            .map(crate::fluid::mod_fluid_of_block)
            .transpose()?
            .flatten()
            .unwrap_or(fluid);
        let push = match game.text("push") {
            "PUSH" => PushReaction::Push,
            "POPPED" => PushReaction::Popped,
            "IMMOVEABLE" => PushReaction::Immoveable,
            "IGNORE_ENTITY" => PushReaction::IgnoreEntity,
            _ => PushReaction::PushPull,
        };
        facts.push(StateFacts {
            resolved_push: super::piston_reactions::CachedReaction::new(push),
            flags,
            sturdy: int(0) as u32,
            weak: int(5) as u32,
            strong: int(6) as u32,
            fluid,
            emission: game.unsigned("emission") as u8,
            dampening: game.unsigned("dampening") as u8,
            hardness: game.number("hardness") as f32,
            placement_sound: game.placement_sound(&mut resolve_sound)?,
            push,
            instrument: instrument_index(row.get(8).and_then(Value::as_str).unwrap_or("HARP")),
            shape: shape_ids[id],
            collision_offset: cached.offset_limits(
                BlockStateId(id as u32),
                crate::collision::ShapeChannel::Collision,
            ),
        });
    }

    // Per-block data.
    let fire = &behaviour["fire"];
    let odds = |key: &str, name: &str| -> i32 {
        fire.get(key)
            .and_then(|m| m.get(name))
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32
    };
    let mut strings: FxHashMap<String, Arc<str>> = FxHashMap::default(); // LOOKUP
    let mut blocks = Vec::with_capacity(table.block_count());
    for (index, json) in blocks_json.iter().enumerate() {
        let block = BlockId(index as u16);
        let name = json["name"]
            .as_str()
            .ok_or_else(|| fail("block without name"))?;
        if name != &*table.info(block).name {
            return Err(fail("behaviour block order differs from registry"));
        }
        let mut classes = ClassSet::default();
        let mut chain = Vec::new();
        for java in json["class"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(c) = Class::from_java(java) {
                classes.insert(c);
                chain.push(c);
            }
        }
        let class = chain.first().copied().unwrap_or(Class::Block);
        let mut interfaces = 0;
        for java in json["interfaces"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(i) = Interface::from_java(java) {
                interfaces |= i.mask();
            }
        }
        let fields = &json["fields"];
        let field = |key: &str| fields.get(key);
        let block_field = |key: &str| {
            field(key)
                .and_then(Value::as_str)
                .and_then(|n| table.block_by_name(n))
        };
        let wood = field("type").filter(|t| t.get("setType").is_some());
        let set_type = match wood {
            Some(wood) => set_type(&wood["setType"], &mut strings),
            None => field("type").and_then(|t| set_type(t, &mut strings)),
        }
        .map(Arc::new);
        // LOOKUP
        let text = |value: Option<&Value>, strings: &mut FxHashMap<String, Arc<str>>| {
            value.and_then(Value::as_str).map(|s| interned(strings, s))
        };
        let mut gate_sounds = |key: &str, vanilla: &str| {
            let fallback = wood.and_then(|w| w.get(vanilla));
            std::array::from_fn(|site| {
                let value = field(key)
                    .and_then(|v| v.get(site))
                    .filter(|v| !v.is_null());
                text(value.or(fallback), &mut strings)
            })
        };
        let gate_open = gate_sounds("gateOpenSounds", "fenceGateOpen");
        let gate_close = gate_sounds("gateCloseSounds", "fenceGateClose");
        let open_sound = text(field("openSound"), &mut strings);
        let close_sound = text(field("closeSound"), &mut strings);
        let link = [
            "concrete",
            "fruit",
            "potted",
            "deadBlock",
            "base",
            "candleBlock",
            "requiredBlock",
            "baseBlock",
        ]
        .into_iter()
        .find_map(block_field)
        .or_else(|| {
            let state = field("blockToGrowOn")?.get("state")?.as_u64()?;
            (state < table.state_count() as u64).then(|| table.block(BlockStateId(state as u32)))
        });
        let link2 = ["attachedStem", "stem"].into_iter().find_map(block_field);
        let support_tag = ["stemSupportBlocks", "supportBlocks", "connectsTo"]
            .into_iter()
            .find_map(|k| field(k).and_then(Value::as_str))
            .and_then(tag);
        let support_tag2 = field("fruitSupportBlocks")
            .and_then(Value::as_str)
            .and_then(tag);
        let feature = field("feature")
            .and_then(Value::as_str)
            .or_else(|| {
                field("treeGrower")
                    .and_then(|g| g.get("name"))
                    .and_then(Value::as_str)
            })
            .map(|s| interned(&mut strings, s));
        let growth_direction = match field("growthDirection").and_then(Value::as_str) {
            Some("DOWN") => Direction::Down,
            _ => Direction::Up,
        };
        blocks.push(BlockData {
            class,
            chain,
            classes,
            declared_vegetation: json["declared_vegetation"].as_bool() == Some(true)
                && !classes.contains(Class::Vegetation),
            declared_redstone_conductor: json["declared_redstone_conductor"].as_bool(),
            interfaces,
            set_type,
            gate_open,
            gate_close,
            open_sound,
            close_sound,
            ticks_to_stay_pressed: field("ticksToStayPressed")
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32,
            max_weight: field("maxWeight").and_then(Value::as_i64).unwrap_or(0) as i32,
            link,
            link2,
            support_tag,
            support_tag2,
            feature,
            grow_probability: field("growPerTickProbability")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            growth_direction,
            declared_waterlogged: field("declaredWaterlogged")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            schedule_fluid_ticks: field("scheduleFluidTicks")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            // `WeatheringCopper.getAge`: copper golem statues name the field
            // `weatheringState`.
            weather: match field("weatherState")
                .or_else(|| field("weatheringState"))
                .and_then(Value::as_str)
            {
                Some("EXPOSED") => 1,
                Some("WEATHERED") => 2,
                Some("OXIDIZED") => 3,
                _ => 0,
            },
            ignite_odds: odds("igniteOdds", name),
            burn_odds: odds("burnOdds", name),
            item: interned(
                &mut strings,
                json["item"].as_str().unwrap_or("minecraft:air"),
            ),
            dynamic_shape: json["dynamic_shape"].as_bool().unwrap_or(false),
        });
    }

    // Item bindings.
    let mut items = FxHashMap::default(); // LOOKUP
    // ORDER-FREE: keyed inserts from unique JSON object keys
    for (item, binding) in behaviour["items"]
        .as_object()
        .ok_or_else(|| fail("missing item bindings"))?
    {
        let fields = &binding["fields"];
        let Some(block) = fields
            .get("block")
            .and_then(Value::as_str)
            .and_then(|n| table.block_by_name(n))
        else {
            continue;
        };
        let classes: Vec<&str> = binding["class"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let has = |name: &str| classes.contains(&name);
        let kind = if has("HangingSignItem") {
            ItemKind::HangingSign
        } else if has("StandingAndWallBlockItem") {
            ItemKind::StandingAndWall
        } else if has("DoubleHighBlockItem") {
            ItemKind::DoubleHigh
        } else if has("ScaffoldingBlockItem") {
            ItemKind::Scaffolding
        } else if has("PlaceOnWaterBlockItem") {
            ItemKind::PlaceOnWater
        } else if has("SolidBucketItem") {
            ItemKind::SolidBucket
        } else if has("BlockItem") {
            ItemKind::Block
        } else {
            ItemKind::Other
        };
        items.insert(
            item.clone(),
            ItemBinding {
                block,
                wall_block: fields
                    .get("wallBlock")
                    .and_then(Value::as_str)
                    .and_then(|n| table.block_by_name(n)),
                attachment: match fields.get("attachmentDirection").and_then(Value::as_str) {
                    Some("UP") => Some(Direction::Up),
                    Some("DOWN") => Some(Direction::Down),
                    _ => None,
                },
                kind,
                game_master: has("GameMasterBlockItem"),
            },
        );
    }

    let potted_by_content = potted_by_content(&blocks, &table);
    let liquid_blocks = FluidBlockBindings::new(registry)?;
    let mut dynamic = FxHashMap::default(); // LOOKUP
    for (id, fact) in facts.iter().enumerate() {
        if fact.shape < 0 {
            let state = BlockStateId(id as u32);
            if let Some(support) =
                crate::dynamic_support::DynamicSupport::from_state(registry.state(state).unwrap())?
            {
                dynamic.insert(state, support);
            }
        }
    }
    let behaviours = Behaviours {
        table,
        props,
        named,
        tags,
        item_axes,
        all_tags,
        facts,
        shapes,
        shape_info,
        fluid_tags,
        fluid_definitions: fluid_state_definitions,
        blocks,
        items,
        potted_by_content,
        liquid_blocks,
        dynamic,
        occlusion_cache: Default::default(),
        growth: Default::default(),
        block_maps: Default::default(),
        fluid_interactions: Default::default(),
    };
    behaviours.install_vanilla_fluid_interactions();
    Ok(behaviours)
}

pub(super) fn potted_by_content(
    blocks: &[BlockData],
    table: &StateTable,
) -> FxHashMap<BlockId, BlockId> {
    let air = table.block_by_name("minecraft:air");
    let mut map = FxHashMap::default(); // LOOKUP
    for (index, block) in blocks.iter().enumerate() {
        if block.is(Class::FlowerPot)
            && let Some(potted) = block.link
            && Some(potted) != air
        {
            map.insert(potted, BlockId(index as u16));
        }
    }
    map
}

/// `NoteBlockInstrument` serialized names in declaration order.
pub const INSTRUMENTS: [&str; 27] = [
    "harp",
    "basedrum",
    "snare",
    "hat",
    "bass",
    "flute",
    "bell",
    "guitar",
    "chime",
    "xylophone",
    "iron_xylophone",
    "cow_bell",
    "didgeridoo",
    "bit",
    "banjo",
    "pling",
    "trumpet",
    "trumpet_exposed",
    "trumpet_oxidized",
    "trumpet_weathered",
    "zombie",
    "skeleton",
    "creeper",
    "dragon",
    "wither_skeleton",
    "piglin",
    "custom_head",
];
/// `NoteBlockInstrument.worksAboveNoteBlock` (mob heads and custom heads).
pub fn instrument_works_above(index: u8) -> bool {
    index >= 20
}
fn instrument_index(name: &str) -> u8 {
    INSTRUMENTS
        .iter()
        .position(|n| n.eq_ignore_ascii_case(name))
        .map_or(0, |i| i as u8)
}

/// Resolve gameplay fluid tags with the shared namespace, path and convention rules.
fn load_fluid_tags(root: &Path) -> io::Result<FluidTags> {
    let bound = crate::tag_layers::load(root, "fluid", &crate::loot::PackOverlay::NONE, |name| {
        FluidKind::from_name(name).is_some()
    })?;
    let mask = |name: &str| -> u8 {
        bound
            .get(name)
            .into_iter()
            .flatten()
            .filter_map(|id| FluidKind::from_name(id).and_then(FluidKind::vanilla_index))
            .fold(0, |mask, kind| mask | 1 << kind)
    };
    Ok(FluidTags {
        water: mask("minecraft:water"),
        lava: mask("minecraft:lava"),
        supports_frogspawn: mask("minecraft:supports_frogspawn"),
        supports_lily_pad: mask("minecraft:supports_lily_pad"),
        supports_sugar_cane_adjacently: mask("minecraft:supports_sugar_cane_adjacently"),
        bubble_column_can_occupy: mask("minecraft:bubble_column_can_occupy"),
    })
}

/// Members of the `minecraft:axes` item tag, the items that skip a copper statue's pose change.
fn load_item_axes(root: &Path) -> io::Result<Arc<FxHashSet<String>>> {
    let mut bound =
        crate::tag_layers::load(root, "item", &crate::loot::PackOverlay::NONE, |_| true)?;
    Ok(Arc::new(
        bound
            .remove("minecraft:axes")
            .into_iter()
            .flatten()
            .collect(),
    ))
}

/// Minimal in-memory behaviour tables for an unsupported plant carried by a piston.
#[cfg(test)]
pub(super) fn inert_support_fixture() -> Behaviours {
    use serde_json::{Map, json};

    let mut states = Vec::new();
    let mut defaults = Map::new();
    for &name in Named::TEST_NAMES.iter().chain(&["test:plant", "test:soil"]) {
        if defaults.contains_key(name) {
            continue;
        }
        defaults.insert(name.into(), json!(states.len()));
        if matches!(name, "minecraft:water" | "minecraft:lava") {
            for level in 0..16 {
                states.push(json!([name, false, false, "", {
                    "id": name, "properties": {"level": level.to_string()}
                }]));
            }
        } else {
            states.push(json!([name, false, false, "", name]));
        }
    }
    let registry = BlockRegistry::from_facts_json(
        json!({"defaults": defaults, "states": states})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let mut table = StateTable::new(&registry).unwrap();
    let props = Props::resolve(&mut table);
    let named = Named::resolve(&table).unwrap();
    let plant = table.block_by_name("test:plant").unwrap();
    let blocks = (0..table.block_count())
        .map(|index| {
            let block = BlockId(index as u16);
            let class = if block == plant {
                Class::Vegetation
            } else if block == named.moving_piston {
                Class::MovingPiston
            } else {
                Class::Block
            };
            BlockData {
                class,
                chain: vec![class],
                classes: ClassSet::default(),
                interfaces: 0,
                set_type: None,
                gate_open: [None, None, None],
                gate_close: [None, None, None],
                open_sound: None,
                close_sound: None,
                ticks_to_stay_pressed: 0,
                max_weight: 0,
                link: None,
                link2: None,
                support_tag: None,
                support_tag2: None,
                feature: None,
                grow_probability: 0.0,
                growth_direction: Direction::Up,
                schedule_fluid_ticks: false,
                declared_waterlogged: false,
                weather: 0,
                ignite_odds: 0,
                burn_odds: 0,
                item: "".into(),
                dynamic_shape: false,
                declared_vegetation: false,
                declared_redstone_conductor: None,
            }
        })
        .collect();
    let silent = SoundEventKey::parse("").unwrap();
    let facts = (0..table.state_count())
        .map(|index| StateFacts {
            flags: if table.block(BlockStateId(index as u32)) == named.air {
                state_flags::AIR
            } else {
                0
            },
            sturdy: 0,
            weak: 0,
            strong: 0,
            fluid: FluidState::EMPTY,
            emission: 0,
            dampening: 0,
            hardness: 0.0,
            placement_sound: BlockSound {
                event: silent.clone(),
                volume: 0.0,
                pitch: 0.0,
            },
            push: PushReaction::PushPull,
            resolved_push: super::piston_reactions::CachedReaction::new(PushReaction::PushPull),
            instrument: 0,
            shape: -1,
            collision_offset: None,
        })
        .collect();
    Behaviours {
        table,
        props,
        named,
        tags: Tags::default(),
        item_axes: Arc::default(),
        all_tags: FxHashMap::default(),
        facts,
        shapes: Vec::new(),
        shape_info: Vec::new(),
        fluid_tags: FluidTags::default(),
        fluid_definitions: HashMap::new(),
        blocks,
        items: FxHashMap::default(),
        potted_by_content: FxHashMap::default(),
        liquid_blocks: FluidBlockBindings::new(&registry).unwrap(),
        dynamic: FxHashMap::default(),
        occlusion_cache: Default::default(),
        growth: Default::default(),
        block_maps: Default::default(),
        fluid_interactions: Default::default(),
    }
}

/// Minimal in-memory behaviour tables for `Behaviours::can_place` unit tests
/// (air, redstone ore, stone, replaceable short grass, slab, candle).
#[cfg(test)]
pub(super) fn can_place_fixture() -> (BlockRegistry, Behaviours) {
    use serde_json::{Map, json};

    let mut states = Vec::new();
    let mut defaults = Map::new();
    for &name in Named::TEST_NAMES.iter().chain(&[
        "minecraft:redstone_ore",
        "minecraft:stone",
        "minecraft:short_grass",
        "minecraft:oak_slab",
        "minecraft:white_candle",
    ]) {
        if defaults.contains_key(name) {
            continue;
        }
        defaults.insert(name.into(), json!(states.len()));
        if matches!(name, "minecraft:water" | "minecraft:lava") {
            for level in 0..16 {
                states.push(json!([name, false, false, "", {
                    "id": name, "properties": {"level": level.to_string()}
                }]));
            }
        } else if name == "minecraft:oak_slab" {
            for kind in ["bottom", "top", "double"] {
                states.push(json!([name, false, false, "", {
                    "id": name, "properties": {"type": kind}
                }]));
            }
        } else if name == "minecraft:white_candle" {
            for candles in 1..=4 {
                states.push(json!([name, false, false, "", {
                    "id": name, "properties": {"candles": candles.to_string()}
                }]));
            }
        } else {
            states.push(json!([name, false, false, "", name]));
        }
    }
    let registry = BlockRegistry::from_facts_json(
        json!({"defaults": defaults, "states": states})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let mut table = StateTable::new(&registry).unwrap();
    let props = Props::resolve(&mut table);
    let named = Named::resolve(&table).unwrap();
    let slab = table.block_by_name("minecraft:oak_slab").unwrap();
    let candle = table.block_by_name("minecraft:white_candle").unwrap();
    let grass = table.block_by_name("minecraft:short_grass").unwrap();
    let blocks = (0..table.block_count())
        .map(|index| {
            let block = BlockId(index as u16);
            let name = table.info(block).name.clone();
            let class = if block == slab {
                Class::Slab
            } else if block == candle {
                Class::Candle
            } else {
                Class::Block
            };
            let item: Arc<str> = if matches!(
                &*name,
                "minecraft:redstone_ore"
                    | "minecraft:stone"
                    | "minecraft:short_grass"
                    | "minecraft:oak_slab"
                    | "minecraft:white_candle"
            ) {
                Arc::from(&*name)
            } else {
                "".into()
            };
            BlockData {
                class,
                chain: vec![class],
                classes: ClassSet::default(),
                interfaces: 0,
                set_type: None,
                gate_open: [None, None, None],
                gate_close: [None, None, None],
                open_sound: None,
                close_sound: None,
                ticks_to_stay_pressed: 0,
                max_weight: 0,
                link: None,
                link2: None,
                support_tag: None,
                support_tag2: None,
                feature: None,
                grow_probability: 0.0,
                growth_direction: Direction::Up,
                schedule_fluid_ticks: false,
                declared_waterlogged: false,
                weather: 0,
                ignite_odds: 0,
                burn_odds: 0,
                item,
                dynamic_shape: false,
                declared_vegetation: false,
                declared_redstone_conductor: None,
            }
        })
        .collect();
    let silent = SoundEventKey::parse("").unwrap();
    let facts = (0..table.state_count())
        .map(|index| {
            let block = table.block(BlockStateId(index as u32));
            let flags = if block == named.air {
                state_flags::AIR | state_flags::REPLACEABLE
            } else if block == grass {
                state_flags::REPLACEABLE
            } else {
                0
            };
            StateFacts {
                flags,
                sturdy: 0,
                weak: 0,
                strong: 0,
                fluid: FluidState::EMPTY,
                emission: 0,
                dampening: 0,
                hardness: 0.0,
                placement_sound: BlockSound {
                    event: silent.clone(),
                    volume: 0.0,
                    pitch: 0.0,
                },
                push: PushReaction::PushPull,
                resolved_push: super::piston_reactions::CachedReaction::new(PushReaction::PushPull),
                instrument: 0,
                shape: -1,
                collision_offset: None,
            }
        })
        .collect();
    let liquid_blocks = FluidBlockBindings::new(&registry).unwrap();
    let behaviours = Behaviours {
        table,
        props,
        named,
        tags: Tags::default(),
        item_axes: Arc::default(),
        all_tags: FxHashMap::default(),
        facts,
        shapes: Vec::new(),
        shape_info: Vec::new(),
        fluid_tags: FluidTags::default(),
        fluid_definitions: HashMap::new(),
        blocks,
        items: FxHashMap::default(),
        potted_by_content: FxHashMap::default(),
        liquid_blocks,
        dynamic: FxHashMap::default(),
        occlusion_cache: Default::default(),
        growth: Default::default(),
        block_maps: Default::default(),
        fluid_interactions: Default::default(),
    };
    (registry, behaviours)
}

impl GameplayStateSource for Value {
    fn flag(&self, name: &str) -> bool {
        self.get(name).and_then(Value::as_bool).unwrap_or(false)
    }
    fn unsigned(&self, name: &str) -> u64 {
        self.get(name).and_then(Value::as_u64).unwrap_or(0)
    }
    fn number(&self, name: &str) -> f64 {
        self.get(name).and_then(Value::as_f64).unwrap_or(0.0)
    }
    fn text(&self, name: &str) -> &str {
        self.get(name).and_then(Value::as_str).unwrap_or("")
    }
    fn placement_sound(
        &self,
        resolve: &mut dyn FnMut(&str) -> io::Result<SoundEventKey>,
    ) -> io::Result<BlockSound> {
        let sound = &self["sound"];
        Ok(BlockSound {
            event: resolve(sound["place"]["id"].as_str().unwrap_or(""))?,
            volume: sound["volume"].as_f64().unwrap_or(1.0) as f32,
            pitch: sound["pitch"].as_f64().unwrap_or(1.0) as f32,
        })
    }
}

#[cfg(test)]
mod fluid_tag_tests {
    use super::*;

    #[test]
    fn gameplay_fluid_tags_read_every_namespace_and_nested_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (path, json) in [
            (
                "minecraft/tags/fluid/water.json",
                r#"{"values":["minecraft:water","minecraft:flowing_water"]}"#,
            ),
            (
                "minecraft/tags/fluid/lava.json",
                r#"{"values":["minecraft:lava","minecraft:flowing_lava"]}"#,
            ),
            (
                "c/tags/fluid/water.json",
                r#"{"values":["minecraft:lava"]}"#,
            ),
            (
                "minecraft/tags/fluid/supports_frogspawn.json",
                r##"{"replace":true,"values":["#c:water"]}"##,
            ),
            (
                "testmod/tags/fluid/wet.json",
                r#"{"values":["minecraft:flowing_lava"]}"#,
            ),
            (
                "minecraft/tags/fluid/supports_lily_pad.json",
                r##"{"replace":true,"values":["#testmod:wet"]}"##,
            ),
            (
                "minecraft/tags/fluid/nested/extra.json",
                r#"{"values":["minecraft:water"]}"#,
            ),
            (
                "minecraft/tags/fluid/bubble_column_can_occupy.json",
                r##"{"replace":true,"values":["#minecraft:nested/extra"]}"##,
            ),
        ] {
            let path = root.join("data").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, json).unwrap();
        }

        let tags = load_fluid_tags(root).unwrap();
        assert_eq!(tags.water, 4 | 2);
        assert_eq!(tags.lava, 16 | 8);
        assert_eq!(tags.supports_frogspawn, 2 | 4 | 16);
        assert_eq!(tags.supports_lily_pad, 8);
        assert_eq!(tags.bubble_column_can_occupy, 4);
        assert_eq!(tags.supports_sugar_cane_adjacently, 0);
    }

    /// Decoded `Behaviours` honours an explicit `declared_redstone_conductor` override before shulker-box and error checks.
    #[test]
    fn declared_redstone_conductor_overrides_shulker_box_and_error_flags() {
        use serde_json::{Map, json};
        use sunrise_core::nbt::{Compound, JavaString, Limits, NamedTag, Tag, write_named};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("data/minecraft/tags/fluid")).unwrap();
        fs::write(root.join("block-tags.json"), b"{}").unwrap();

        let extra = [
            "minecraft:shulker_box",
            "test:shulker_false",
            "test:shulker_true",
            "test:error_false",
            "test:error_unset",
        ];
        let mut facts_states = Vec::new();
        let mut defaults = Map::new();
        let mut blocks_json = Vec::new();
        let mut behaviour_states = Vec::new();
        let mut gameplay_states = Vec::new();
        let mut nbt_states = Vec::new();

        for &name in Named::TEST_NAMES.iter().chain(&extra) {
            if defaults.contains_key(name) {
                continue;
            }
            defaults.insert(name.into(), json!(facts_states.len()));
            let mut block_entry = json!({
                "name": name,
                "class": if matches!(name, "minecraft:shulker_box" | "test:shulker_false" | "test:shulker_true") {
                    json!(["ShulkerBoxBlock", "Block"])
                } else {
                    json!(["Block"])
                },
                "interfaces": [],
                "fields": {},
            });
            if name == "test:shulker_false" || name == "test:error_false" {
                block_entry["declared_redstone_conductor"] = json!(false);
            } else if name == "test:shulker_true" {
                block_entry["declared_redstone_conductor"] = json!(true);
            }
            blocks_json.push(block_entry);

            let push_state = |state_flags: u32,
                              level_prop: Option<u8>,
                              facts_states: &mut Vec<Value>,
                              behaviour_states: &mut Vec<Value>,
                              gameplay_states: &mut Vec<Value>,
                              nbt_states: &mut Vec<Tag>| {
                let mut entry = Compound::new();
                entry.insert(JavaString::from("id"), Tag::String(name.into()));
                if let Some(level) = level_prop {
                    let level_str = level.to_string();
                    let mut props = Compound::new();
                    props.insert(
                        JavaString::from("level"),
                        Tag::String(level_str.as_str().into()),
                    );
                    entry.insert(JavaString::from("properties"), Tag::Compound(props));
                    facts_states.push(json!([name, false, false, "", {
                        "id": name, "properties": {"level": level_str}
                    }]));
                } else {
                    facts_states.push(json!([name, false, false, "", name]));
                }
                nbt_states.push(Tag::Compound(entry));
                behaviour_states.push(json!([0, state_flags, 0, 0, false, 0, 0, 0, "HARP"]));
                gameplay_states.push(json!({
                    "emission": 0,
                    "dampening": 0,
                    "hardness": 0.0,
                    "push": "NORMAL",
                    "sound": {"place": {"id": ""}, "volume": 1.0, "pitch": 1.0},
                }));
            };

            if matches!(name, "minecraft:water" | "minecraft:lava") {
                for level in 0..16 {
                    push_state(
                        0,
                        Some(level),
                        &mut facts_states,
                        &mut behaviour_states,
                        &mut gameplay_states,
                        &mut nbt_states,
                    );
                }
            } else {
                let flags = match name {
                    "minecraft:shulker_box" => state_flags::CONDUCTOR,
                    "test:shulker_false" => state_flags::CONDUCTOR_ERROR,
                    "test:shulker_true" => state_flags::CONDUCTOR,
                    "test:error_false" => state_flags::CONDUCTOR_ERROR,
                    "test:error_unset" => state_flags::CONDUCTOR_ERROR,
                    _ => 0,
                };
                push_state(
                    flags,
                    None,
                    &mut facts_states,
                    &mut behaviour_states,
                    &mut gameplay_states,
                    &mut nbt_states,
                );
            }
        }

        let facts_doc = json!({"defaults": defaults, "states": facts_states});
        fs::write(
            root.join("facts.json"),
            serde_json::to_vec(&facts_doc).unwrap(),
        )
        .unwrap();
        let behaviour_doc = json!({
            "blocks": blocks_json,
            "states": behaviour_states,
            "fluids": [
                "minecraft:empty",
                "minecraft:flowing_water",
                "minecraft:water",
                "minecraft:flowing_lava",
                "minecraft:lava",
            ],
            "fluid_state_definitions": {
                "minecraft:empty": {"properties": {}, "default": {"id": "minecraft:empty"}},
                "minecraft:flowing_water": {
                    "properties": {"falling": ["false", "true"], "level": ["1","2","3","4","5","6","7","8"]},
                    "default": {"id": "minecraft:flowing_water", "properties": {"falling": "false", "level": "8"}}
                },
                "minecraft:water": {
                    "properties": {"falling": ["false", "true"]},
                    "default": {"id": "minecraft:water", "properties": {"falling": "false"}}
                },
                "minecraft:flowing_lava": {
                    "properties": {"falling": ["false", "true"], "level": ["1","2","3","4","5","6","7","8"]},
                    "default": {"id": "minecraft:flowing_lava", "properties": {"falling": "false", "level": "8"}}
                },
                "minecraft:lava": {
                    "properties": {"falling": ["false", "true"]},
                    "default": {"id": "minecraft:lava", "properties": {"falling": "false"}}
                }
            },
            "items": {},
            "fire": {"burnOdds": {}, "igniteOdds": {}},
        });
        fs::write(
            root.join("block-behaviours.json"),
            serde_json::to_vec(&behaviour_doc).unwrap(),
        )
        .unwrap();
        fs::write(
            root.join("gameplay-facts.json"),
            serde_json::to_vec(&json!({"states": gameplay_states})).unwrap(),
        )
        .unwrap();

        let empty = VoxelShape::empty();
        let mut empty_shape = Compound::new();
        empty_shape.insert(JavaString::from("canonical"), Tag::Byte(1));
        for (name, axis) in [
            ("x", sunrise_core::geometry::Axis::X),
            ("y", sunrise_core::geometry::Axis::Y),
            ("z", sunrise_core::geometry::Axis::Z),
        ] {
            empty_shape.insert(
                JavaString::from(name),
                Tag::LongArray(
                    empty
                        .coordinates(axis)
                        .iter()
                        .map(|v| v.to_bits() as i64)
                        .collect(),
                ),
            );
        }
        empty_shape.insert(JavaString::from("occupied"), Tag::ByteArray(Vec::new()));
        let axes = empty.cube_coordinate_axes();
        let cube_axes = i8::from(axes[0]) | (i8::from(axes[1]) << 1) | (i8::from(axes[2]) << 2);
        empty_shape.insert(JavaString::from("cube_axes"), Tag::Byte(cube_axes));
        empty_shape.insert(
            JavaString::from("discrete_min"),
            Tag::IntArray(vec![0, 0, 0]),
        );
        empty_shape.insert(
            JavaString::from("discrete_max"),
            Tag::IntArray(vec![0, 0, 0]),
        );
        empty_shape.insert(
            JavaString::from("cube"),
            Tag::Byte(i8::from(empty.is_cube())),
        );

        let mut collision_root = Compound::new();
        collision_root.insert(
            JavaString::from("DataVersion"),
            Tag::Int(sunrise_core::version::DATA_VERSION),
        );
        collision_root.insert(
            JavaString::from("shapes"),
            Tag::List(vec![Tag::Compound(empty_shape)]),
        );
        collision_root.insert(
            JavaString::from("cached_shapes"),
            Tag::IntArray(vec![0; nbt_states.len()]),
        );
        collision_root.insert(JavaString::from("states"), Tag::List(nbt_states));
        let nbt_bytes = write_named(
            &NamedTag {
                name: JavaString::from(""),
                tag: Tag::Compound(collision_root),
            },
            Limits::tables(),
        )
        .unwrap();
        fs::write(root.join("cached-collision.nbt"), nbt_bytes).unwrap();

        let registry = load_registry(root).unwrap();
        let cold = load_uncached(&registry, root).unwrap();
        let cache = cache::Cache::new(root.join("cache"));
        cache.write(&registry, root, &cold).unwrap();
        let warm = cache.load(&registry, root).expect("warm cache hit");

        for behaviours in [&cold, &warm] {
            let shulker = registry.default_state("minecraft:shulker_box").unwrap();
            let shulker_false = registry.default_state("test:shulker_false").unwrap();
            let shulker_true = registry.default_state("test:shulker_true").unwrap();
            let error_false = registry.default_state("test:error_false").unwrap();
            let error_unset = registry.default_state("test:error_unset").unwrap();

            assert_eq!(behaviours.state_redstone_conductor(shulker), None);
            assert_eq!(
                behaviours.state_redstone_conductor(shulker_false),
                Some(false)
            );
            assert!(!behaviours.is_redstone_conductor(shulker_false));
            assert_eq!(
                behaviours.state_redstone_conductor(shulker_true),
                Some(true)
            );
            assert!(behaviours.is_redstone_conductor(shulker_true));
            assert_eq!(
                behaviours.state_redstone_conductor(error_false),
                Some(false)
            );
            assert!(!behaviours.is_redstone_conductor(error_false));
            assert_eq!(behaviours.state_redstone_conductor(error_unset), None);
        }
    }
}
