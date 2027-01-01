//! Disposable, versioned snapshots of resolved data: the behaviour tables
//! and the block-state registry.
//!
//! The source resources remain authoritative. Failed reads, unsupported
//! versions, corrupt payloads and write failures always use the normal loader.
//! Snapshots live in the game's own cache folder ([`set_dir`]), never in the
//! resource folder: that one is shared by worktrees and copied between installed
//! versions by the launcher. Its key is the format version plus a hash of the
//! filesystem and embedded resources the snapshot is resolved from.
use super::*;
use crate::registry::snapshot as registry_snapshot;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    time::SystemTime,
};

// Bump a version and its file name for format changes or resolution changes not reflected by the fingerprint.
const MAGIC: &[u8; 8] = b"HZBEHAV\0";
const VERSION: u32 = 10;
const FILE_NAME: &str = "behaviours-v10.bin";
const REGISTRY_MAGIC: &[u8; 8] = b"HZREGIS\0";
const REGISTRY_VERSION: u32 = 1;
const REGISTRY_FILE_NAME: &str = "registry-v1.bin";
const MAX_FILE_BYTES: usize = 128 * 1024 * 1024;
const MAX_DECODED_BYTES: usize = 256 * 1024 * 1024;
static NEXT_TEMP: AtomicU32 = AtomicU32::new(0);
static CACHE: OnceLock<Cache> = OnceLock::new();

/// Snapshot directory and its per-cache source-digest memo.
pub(super) struct Cache {
    dir: PathBuf,
    /// Source hashes already computed for this cache: the client's tables and
    /// the world generator's are loaded from the same folder, and hashing its
    /// 70 MB again took a third of a second on a 4-thread laptop. A file whose
    /// length or modification time changed is read again.
    sources: Mutex<Vec<Sources>>,
}

impl Cache {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            sources: Mutex::new(Vec::new()),
        }
    }
}

/// Keep snapshots in `dir` (the client passes `<game folder>/.sunrise-cache`).
/// Without it (tests, tools, servers), `Behaviours::load` and `load_registry`
/// always use the source loaders.
pub(in crate::level) fn set_dir(dir: PathBuf) {
    let _ = CACHE.set(Cache::new(dir));
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    tags: HashMap<String, Vec<u64>>,
    facts: Vec<Fact>,
    placement_events: Vec<String>,
    shapes: Vec<Shape>,
    shape_info: Vec<[u8; 3]>,
    fluid_tags: [u8; 6],
    item_axes: Vec<String>,
    fluid_definitions: HashMap<String, crate::fluid_definitions::FluidDefinition>,
    blocks: Vec<Block>,
    items: HashMap<String, Item>,
}

#[derive(Serialize, Deserialize)]
struct Fact {
    flags: u32,
    sturdy: u32,
    weak: u32,
    strong: u32,
    fluid_kind: u8,
    fluid_amount: u8,
    fluid_falling: bool,
    emission: u8,
    dampening: u8,
    hardness: f32,
    placement_sound: (usize, f32, f32),
    push: u8,
    instrument: u8,
    shape: i32,
    collision_offset: Option<(f32, f32)>,
}

#[derive(Serialize, Deserialize)]
struct Shape {
    coords: [Vec<f64>; 3],
    occupied: Vec<bool>,
    cube: bool,
    coordinate_cubes: [bool; 3],
    min: [i32; 3],
    max: [i32; 3],
    /// Preserve the shared singleton identities used by vanilla shape shortcuts.
    singleton: u8,
}

#[derive(Serialize, Deserialize)]
struct SetTypeSnapshot {
    name: String,
    can_open_by_hand: bool,
    can_open_by_wind_charge: bool,
    arrows: bool,
    mobs_only: bool,
    door_open: String,
    door_close: String,
    trapdoor_open: String,
    trapdoor_close: String,
    plate_on: String,
    plate_off: String,
    button_on: String,
    button_off: String,
}

#[derive(Serialize, Deserialize)]
struct Block {
    chain: Vec<u16>,
    interfaces: u16,
    set_type: Option<SetTypeSnapshot>,
    gate_open: [Option<String>; 3],
    gate_close: [Option<String>; 3],
    open_sound: Option<String>,
    close_sound: Option<String>,
    ticks_to_stay_pressed: i32,
    max_weight: i32,
    link: Option<u16>,
    link2: Option<u16>,
    support_tag: Option<Vec<u64>>,
    support_tag2: Option<Vec<u64>>,
    feature: Option<String>,
    grow_probability: f64,
    growth_direction: u8,
    schedule_fluid_ticks: bool,
    declared_waterlogged: bool,
    weather: u8,
    ignite_odds: i32,
    burn_odds: i32,
    item: String,
    dynamic_shape: bool,
    declared_vegetation: bool,
    declared_redstone_conductor: Option<bool>,
}

#[derive(Serialize, Deserialize)]
struct Item {
    block: u16,
    wall_block: Option<u16>,
    attachment: Option<u8>,
    kind: u8,
    game_master: bool,
}

/// The source files the snapshot is resolved from, as their lengths and
/// modification times, and the hash of their contents.
type Sources = (Vec<(PathBuf, u64, Option<SystemTime>)>, [u8; 32]);

const RESOLVED_INPUT_FILES: &[&str] = &[
    "facts.json",
    "block-behaviours.json",
    "gameplay-facts.json",
    "block-tags.json",
    "cached-collision.nbt",
];
#[cfg(test)]
const FLUID_TAGS_DIR: &str = "data/minecraft/tags/fluid";

impl Cache {
    fn fingerprint(&self, registry: &BlockRegistry, root: &Path) -> io::Result<[u8; 32]> {
        let mut hasher = Sha256::new();
        hasher.update(b"sunrise resolved behaviours 3");
        hasher.update(self.sources_digest(root)?);
        for kind in ["block", "fluid", "item"] {
            let entries = crate::tag_layers::convention::json_entries(kind);
            hash_str(&mut hasher, kind);
            hasher.update((entries.len() as u64).to_le_bytes());
            for (id, json) in entries {
                hash_str(&mut hasher, id);
                hash_str(&mut hasher, json);
            }
        }
        // The registry argument may be modified independently of facts.json.
        hasher.update((registry.len() as u64).to_le_bytes());
        let mut seen = sunrise_core::fast_hash::FxHashSet::default(); // LOOKUP
        for index in 0..registry.len() {
            let state = registry
                .state(BlockStateId(index as u32))
                .ok_or_else(|| invalid("missing registry state"))?;
            hash_str(&mut hasher, &state.name);
            let mut props: Vec<_> = state.properties.iter().collect();
            props.sort_by_key(|(key, _)| *key);
            hasher.update((props.len() as u32).to_le_bytes());
            for (key, value) in props {
                hash_str(&mut hasher, key);
                hash_str(&mut hasher, value);
            }
            if seen.insert(state.name.as_str()) {
                let default = registry
                    .default_state(&state.name)
                    .ok_or_else(|| invalid("missing default state"))?;
                hasher.update(default.0.to_le_bytes());
            }
        }
        Ok(hasher.finalize().into())
    }

    fn sources_digest(&self, root: &Path) -> io::Result<[u8; 32]> {
        let mut paths: Vec<PathBuf> = RESOLVED_INPUT_FILES
            .iter()
            .map(|relative| root.join(relative))
            .collect();
        let data = root.join("data");
        let mut tag_files = Vec::new();
        for namespace in crate::json_folder::namespaces(&data) {
            for kind in ["fluid", "item"] {
                match crate::json_folder::list(&data.join(&namespace).join("tags").join(kind)) {
                    Ok(files) => tag_files.extend(files.into_iter().map(|(_, path)| path)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
        tag_files.sort();
        paths.extend(tag_files);
        self.paths_digest(root, &paths)
    }

    /// `paths` as the hash of their names (relative to `root`), lengths and
    /// contents. Digests already computed for this cache are kept by the files'
    /// lengths and modification times: a file that changed is read again.
    fn paths_digest(&self, root: &Path, paths: &[PathBuf]) -> io::Result<[u8; 32]> {
        let stamps = paths
            .iter()
            .map(|path| {
                let meta = fs::metadata(path)?;
                Ok((path.clone(), meta.len(), meta.modified().ok()))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let known = self.sources.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, digest)) = known.iter().find(|(s, _)| *s == stamps) {
            return Ok(*digest);
        }
        drop(known);
        let mut hasher = Sha256::new();
        for path in paths {
            hash_file(&mut hasher, root, path)?;
        }
        let digest: [u8; 32] = hasher.finalize().into();
        self.sources
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((stamps, digest));
        Ok(digest)
    }
}

fn hash_str(hasher: &mut Sha256, text: &str) {
    hasher.update((text.len() as u64).to_le_bytes());
    hasher.update(text.as_bytes());
}

fn hash_file(hasher: &mut Sha256, root: &Path, path: &Path) -> io::Result<()> {
    let relative = path
        .strip_prefix(root)
        .map_err(|e| invalid(e.to_string()))?;
    hash_str(hasher, &relative.to_string_lossy());
    let bytes = fs::read(path)?;
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(hash_contents(&bytes));
    Ok(())
}

/// A content hash's piece: files bigger than this hash piece by piece across
/// the idle cores — one SHA-256 stream over tens of megabytes is the
/// fingerprint's cost.
const HASH_PIECE: usize = 4 << 20;

/// `bytes`' digest: one SHA-256 up to [`HASH_PIECE`]; bigger, the SHA-256 of
/// the per-piece digests in order. The scheme is a function of the bytes
/// alone, so every machine keys the same file to the same fingerprint.
fn hash_contents(bytes: &[u8]) -> [u8; 32] {
    let pieces: Vec<&[u8]> = bytes.chunks(HASH_PIECE).collect();
    if pieces.len() <= 1 {
        return Sha256::digest(bytes).into();
    }
    let workers = pieces
        .len()
        .min(std::thread::available_parallelism().map_or(1, |n| n.get()));
    if workers <= 1 {
        let mut hasher = Sha256::new();
        for piece in pieces {
            hasher.update(Sha256::digest(piece));
        }
        return hasher.finalize().into();
    }
    let span = pieces.len().div_ceil(workers);
    std::thread::scope(|scope| {
        // The last span hashes here while the workers run.
        let (rest, last) = pieces.split_at(pieces.len() - span);
        let tasks: Vec<_> = rest
            .chunks(span)
            .map(|run| scope.spawn(move || run.iter().map(Sha256::digest).collect::<Vec<_>>()))
            .collect();
        let last: Vec<_> = last.iter().map(Sha256::digest).collect();
        let mut hasher = Sha256::new();
        for task in tasks {
            for digest in task.join().unwrap() {
                hasher.update(digest);
            }
        }
        for digest in last {
            hasher.update(digest);
        }
        hasher.finalize().into()
    })
}

fn direction(index: u8) -> io::Result<Direction> {
    Direction::ALL
        .get(index as usize)
        .copied()
        .ok_or_else(|| invalid("cached direction out of range"))
}
fn direction_index(direction: Direction) -> u8 {
    Direction::ALL.iter().position(|d| *d == direction).unwrap() as u8
}
fn class(index: u16) -> io::Result<Class> {
    Class::ALL
        .get(index as usize)
        .copied()
        .ok_or_else(|| invalid("cached block class out of range"))
}
fn kind(index: u8) -> io::Result<ItemKind> {
    Ok(match index {
        0 => ItemKind::Block,
        1 => ItemKind::DoubleHigh,
        2 => ItemKind::StandingAndWall,
        3 => ItemKind::Scaffolding,
        4 => ItemKind::PlaceOnWater,
        5 => ItemKind::HangingSign,
        6 => ItemKind::SolidBucket,
        7 => ItemKind::Other,
        _ => return Err(invalid("cached item kind out of range")),
    })
}
fn kind_index(kind: ItemKind) -> u8 {
    match kind {
        ItemKind::Block => 0,
        ItemKind::DoubleHigh => 1,
        ItemKind::StandingAndWall => 2,
        ItemKind::Scaffolding => 3,
        ItemKind::PlaceOnWater => 4,
        ItemKind::HangingSign => 5,
        ItemKind::SolidBucket => 6,
        ItemKind::Other => 7,
    }
}
fn push(index: u8) -> io::Result<PushReaction> {
    Ok(match index {
        0 => PushReaction::PushPull,
        1 => PushReaction::Push,
        2 => PushReaction::Popped,
        3 => PushReaction::Immoveable,
        4 => PushReaction::IgnoreEntity,
        _ => return Err(invalid("cached push reaction out of range")),
    })
}
fn push_index(push: PushReaction) -> u8 {
    match push {
        PushReaction::PushPull => 0,
        PushReaction::Push => 1,
        PushReaction::Popped => 2,
        PushReaction::Immoveable => 3,
        PushReaction::IgnoreEntity => 4,
    }
}

impl From<&SetType> for SetTypeSnapshot {
    fn from(value: &SetType) -> Self {
        Self {
            name: value.name.to_string(),
            can_open_by_hand: value.can_open_by_hand,
            can_open_by_wind_charge: value.can_open_by_wind_charge,
            arrows: value.arrows,
            mobs_only: value.mobs_only,
            door_open: value.door_open.to_string(),
            door_close: value.door_close.to_string(),
            trapdoor_open: value.trapdoor_open.to_string(),
            trapdoor_close: value.trapdoor_close.to_string(),
            plate_on: value.plate_on.to_string(),
            plate_off: value.plate_off.to_string(),
            button_on: value.button_on.to_string(),
            button_off: value.button_off.to_string(),
        }
    }
}
impl From<SetTypeSnapshot> for SetType {
    fn from(value: SetTypeSnapshot) -> Self {
        Self {
            name: value.name.into(),
            can_open_by_hand: value.can_open_by_hand,
            can_open_by_wind_charge: value.can_open_by_wind_charge,
            arrows: value.arrows,
            mobs_only: value.mobs_only,
            door_open: Arc::from(value.door_open),
            door_close: Arc::from(value.door_close),
            trapdoor_open: Arc::from(value.trapdoor_open),
            trapdoor_close: Arc::from(value.trapdoor_close),
            plate_on: Arc::from(value.plate_on),
            plate_off: Arc::from(value.plate_off),
            button_on: Arc::from(value.button_on),
            button_off: Arc::from(value.button_off),
        }
    }
}
impl Snapshot {
    fn capture(behaviours: &Behaviours) -> Self {
        let tags = behaviours
            .all_tags
            .iter()
            .map(|(key, value)| (key.clone(), value.0.clone()))
            .collect();
        let mut events = HashMap::new();
        let mut placement_events = Vec::new();
        let facts = behaviours
            .facts
            .iter()
            .map(|fact| Fact {
                flags: fact.flags,
                sturdy: fact.sturdy,
                weak: fact.weak,
                strong: fact.strong,
                // A mod fluid's kind is rebuilt from its block's name on load.
                fluid_kind: fact.fluid.kind().vanilla_index().unwrap_or(0),
                fluid_amount: fact.fluid.amount(),
                fluid_falling: fact.fluid.falling(),
                emission: fact.emission,
                dampening: fact.dampening,
                hardness: fact.hardness,
                placement_sound: {
                    let sound = &fact.placement_sound;
                    let name = sound.event.as_str();
                    let index = *events.entry(name).or_insert_with(|| {
                        let index = placement_events.len();
                        placement_events.push(name.to_owned());
                        index
                    });
                    (index, sound.volume, sound.pitch)
                },
                push: push_index(fact.push),
                instrument: fact.instrument,
                shape: fact.shape,
                collision_offset: fact.collision_offset,
            })
            .collect();
        let shapes = behaviours
            .shapes
            .iter()
            .map(|shape| {
                let sizes = shape.sizes();
                let mut occupied = Vec::with_capacity(sizes.iter().product());
                for x in 0..sizes[0] {
                    for y in 0..sizes[1] {
                        for z in 0..sizes[2] {
                            occupied.push(shape.is_full(x as i32, y as i32, z as i32));
                        }
                    }
                }
                let (min, max) = shape.discrete_bounds();
                Shape {
                    coords: std::array::from_fn(|axis| {
                        shape
                            .coordinates(
                                [
                                    sunrise_core::geometry::Axis::X,
                                    sunrise_core::geometry::Axis::Y,
                                    sunrise_core::geometry::Axis::Z,
                                ][axis],
                            )
                            .to_vec()
                    }),
                    occupied,
                    cube: shape.is_cube(),
                    coordinate_cubes: shape.cube_coordinate_axes(),
                    min,
                    max,
                    singleton: if shape.same_identity(&VoxelShape::block()) {
                        1
                    } else if shape.same_identity(&VoxelShape::empty()) {
                        2
                    } else {
                        0
                    },
                }
            })
            .collect();
        let shape_info = behaviours
            .shape_info
            .iter()
            .map(|info| [info.full_faces, info.nonempty_faces, info.wall_cover])
            .collect();
        let mut item_axes: Vec<String> = behaviours.item_axes.iter().cloned().collect();
        item_axes.sort();
        let f = behaviours.fluid_tags;
        let fluid_tags = [
            f.water,
            f.lava,
            f.supports_frogspawn,
            f.supports_lily_pad,
            f.supports_sugar_cane_adjacently,
            f.bubble_column_can_occupy,
        ];
        let blocks = behaviours
            .blocks
            .iter()
            .map(|block| Block {
                chain: block.chain.iter().map(|class| *class as u16).collect(),
                interfaces: block.interfaces,
                set_type: block
                    .set_type
                    .as_ref()
                    .map(|value| SetTypeSnapshot::from(value.as_ref())),
                gate_open: std::array::from_fn(|i| {
                    block.gate_open[i].as_ref().map(|v| v.to_string())
                }),
                gate_close: std::array::from_fn(|i| {
                    block.gate_close[i].as_ref().map(|v| v.to_string())
                }),
                open_sound: block.open_sound.as_ref().map(|v| v.to_string()),
                close_sound: block.close_sound.as_ref().map(|v| v.to_string()),
                ticks_to_stay_pressed: block.ticks_to_stay_pressed,
                max_weight: block.max_weight,
                link: block.link.map(|v| v.0),
                link2: block.link2.map(|v| v.0),
                support_tag: block.support_tag.as_ref().map(|v| v.0.clone()),
                support_tag2: block.support_tag2.as_ref().map(|v| v.0.clone()),
                feature: block.feature.as_ref().map(|v| v.to_string()),
                grow_probability: block.grow_probability,
                growth_direction: direction_index(block.growth_direction),
                schedule_fluid_ticks: block.schedule_fluid_ticks,
                declared_waterlogged: block.declared_waterlogged,
                weather: block.weather,
                ignite_odds: block.ignite_odds,
                burn_odds: block.burn_odds,
                item: block.item.to_string(),
                dynamic_shape: block.dynamic_shape,
                declared_vegetation: block.declared_vegetation,
                declared_redstone_conductor: block.declared_redstone_conductor,
            })
            .collect();
        let items = behaviours
            .items
            .iter()
            .map(|(name, item)| {
                (
                    name.clone(),
                    Item {
                        block: item.block.0,
                        wall_block: item.wall_block.map(|v| v.0),
                        attachment: item.attachment.map(direction_index),
                        kind: kind_index(item.kind),
                        game_master: item.game_master,
                    },
                )
            })
            .collect();
        Self {
            tags,
            facts,
            placement_events,
            shapes,
            shape_info,
            fluid_tags,
            item_axes,
            fluid_definitions: behaviours.fluid_definitions.clone(),
            blocks,
            items,
        }
    }

    fn restore(self, registry: &BlockRegistry) -> io::Result<Behaviours> {
        let mut table = StateTable::new(registry)?;
        let props = Props::resolve(&mut table);
        let named = Named::resolve(&table)?;
        if self.facts.len() != table.state_count()
            || self.blocks.len() != table.block_count()
            || self.shape_info.len() != self.shapes.len()
        {
            return Err(invalid("cached behaviour table size mismatch"));
        }
        // LOOKUP
        let all_tags: FxHashMap<String, Arc<BlockSet>> = self
            .tags
            .into_iter()
            .map(|(key, value)| (key, Arc::new(BlockSet(value))))
            .collect();
        let tags = Tags::resolve(&all_tags);
        let shapes = self
            .shapes
            .into_iter()
            .map(|wire| {
                let shape = match wire.singleton {
                    1 => VoxelShape::block(),
                    2 => VoxelShape::empty(),
                    0 => {
                        if wire.cube {
                            let sizes = std::array::from_fn(|axis| {
                                wire.coords[axis].len().saturating_sub(1)
                            });
                            VoxelShape::from_cube(sizes, &wire.occupied)
                                .map_err(|e| invalid(e.to_string()))?
                        } else {
                            VoxelShape::from_mixed_grid(
                                wire.coords,
                                &wire.occupied,
                                wire.coordinate_cubes,
                            )
                            .map_err(|e| invalid(e.to_string()))?
                        }
                    }
                    _ => return Err(invalid("invalid cached shape identity")),
                };
                shape
                    .with_discrete_bounds(wire.min, wire.max)
                    .map_err(|e| invalid(e.to_string()))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let shape_info = self
            .shape_info
            .into_iter()
            .map(|row| ShapeInfo {
                full_faces: row[0],
                nonempty_faces: row[1],
                wall_cover: row[2],
            })
            .collect();
        let placement_events = self
            .placement_events
            .iter()
            .map(|name| {
                SoundEventKey::parse(name).ok_or_else(|| invalid("invalid cached placement event"))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let facts = self
            .facts
            .into_iter()
            .enumerate()
            .map(|(id, wire)| {
                if wire.shape < -1 || wire.shape >= shapes.len() as i32 {
                    return Err(invalid("cached shape index out of range"));
                }
                if wire
                    .collision_offset
                    .is_some_and(|limits| !crate::collision::valid_offset_limits(limits))
                {
                    return Err(invalid("invalid cached collision offset limits"));
                }
                let fluid_kind = FluidKind::from_tick_id(wire.fluid_kind.into())
                    .ok_or_else(|| invalid("cached fluid kind out of range"))?;
                let fluid = registry
                    .state(BlockStateId(id as u32))
                    .map(crate::fluid::mod_fluid_of_block)
                    .transpose()?
                    .flatten()
                    .unwrap_or_else(|| {
                        FluidState::new(fluid_kind, wire.fluid_amount, wire.fluid_falling)
                    });
                let (event, volume, pitch) = wire.placement_sound;
                let event = placement_events
                    .get(event)
                    .ok_or_else(|| invalid("cached placement event index out of range"))?
                    .clone();
                Ok(StateFacts {
                    flags: wire.flags,
                    sturdy: wire.sturdy,
                    weak: wire.weak,
                    strong: wire.strong,
                    fluid,
                    emission: wire.emission,
                    dampening: wire.dampening,
                    hardness: wire.hardness,
                    placement_sound: BlockSound {
                        event,
                        volume,
                        pitch,
                    },
                    push: push(wire.push)?,
                    resolved_push: super::super::piston_reactions::CachedReaction::new(push(
                        wire.push,
                    )?),
                    instrument: wire.instrument,
                    shape: wire.shape,
                    collision_offset: wire.collision_offset,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let f = self.fluid_tags;
        let fluid_tags = FluidTags {
            water: f[0],
            lava: f[1],
            supports_frogspawn: f[2],
            supports_lily_pad: f[3],
            supports_sugar_cane_adjacently: f[4],
            bubble_column_can_occupy: f[5],
        };
        let blocks = self
            .blocks
            .into_iter()
            .map(|wire| {
                let chain = wire
                    .chain
                    .into_iter()
                    .map(class)
                    .collect::<io::Result<Vec<_>>>()?;
                let mut classes = ClassSet::default();
                for class in &chain {
                    classes.insert(*class);
                }
                let class = chain.first().copied().unwrap_or(Class::Block);
                for link in [wire.link, wire.link2].into_iter().flatten() {
                    if link as usize >= table.block_count() {
                        return Err(invalid("cached block link out of range"));
                    }
                }
                Ok(BlockData {
                    class,
                    chain,
                    classes,
                    interfaces: wire.interfaces,
                    set_type: wire.set_type.map(|v| Arc::new(SetType::from(v))),
                    gate_open: wire.gate_open.map(|v| v.map(Arc::from)),
                    gate_close: wire.gate_close.map(|v| v.map(Arc::from)),
                    open_sound: wire.open_sound.map(Arc::from),
                    close_sound: wire.close_sound.map(Arc::from),
                    ticks_to_stay_pressed: wire.ticks_to_stay_pressed,
                    max_weight: wire.max_weight,
                    link: wire.link.map(BlockId),
                    link2: wire.link2.map(BlockId),
                    support_tag: wire.support_tag.map(|v| Arc::new(BlockSet(v))),
                    support_tag2: wire.support_tag2.map(|v| Arc::new(BlockSet(v))),
                    feature: wire.feature.map(Arc::from),
                    grow_probability: wire.grow_probability,
                    growth_direction: direction(wire.growth_direction)?,
                    schedule_fluid_ticks: wire.schedule_fluid_ticks,
                    declared_waterlogged: wire.declared_waterlogged,
                    weather: wire.weather,
                    ignite_odds: wire.ignite_odds,
                    burn_odds: wire.burn_odds,
                    item: Arc::from(wire.item),
                    dynamic_shape: wire.dynamic_shape,
                    declared_vegetation: wire.declared_vegetation,
                    declared_redstone_conductor: wire.declared_redstone_conductor,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let items = self
            .items
            .into_iter()
            .map(|(name, wire)| {
                if wire.block as usize >= table.block_count()
                    || wire
                        .wall_block
                        .is_some_and(|id| id as usize >= table.block_count())
                {
                    return Err(invalid("cached item block out of range"));
                }
                Ok((
                    name,
                    ItemBinding {
                        block: BlockId(wire.block),
                        wall_block: wire.wall_block.map(BlockId),
                        attachment: wire.attachment.map(direction).transpose()?,
                        kind: kind(wire.kind)?,
                        game_master: wire.game_master,
                    },
                ))
            })
            .collect::<io::Result<FxHashMap<_, _>>>()?;
        let liquid_blocks = FluidBlockBindings::new(registry)?;
        // LOOKUP
        let mut dynamic = FxHashMap::default();
        for (id, fact) in facts.iter().enumerate() {
            if fact.shape < 0 {
                let state = BlockStateId(id as u32);
                if let Some(support) = crate::dynamic_support::DynamicSupport::from_state(
                    registry.state(state).unwrap(),
                )? {
                    dynamic.insert(state, support);
                }
            }
        }
        let potted_by_content = super::potted_by_content(&blocks, &table);
        let behaviours = Behaviours {
            table,
            props,
            named,
            tags,
            item_axes: Arc::new(self.item_axes.into_iter().collect()),
            all_tags,
            facts,
            shapes,
            shape_info,
            fluid_tags,
            fluid_definitions: self.fluid_definitions,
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
}

/// `bytes`' decompressed payload when it is a `magic`/`version` snapshot made
/// for `fingerprint`; anything else — short, another key, a corrupt body —
/// is no snapshot.
fn decode_snapshot(
    bytes: &[u8],
    magic: &[u8; 8],
    version: u32,
    fingerprint: &[u8; 32],
) -> Option<Vec<u8>> {
    // Validate bounds before decoding untrusted cache contents.
    if bytes.len() < 8 + 4 + 32 + 32 || bytes.len() > MAX_FILE_BYTES {
        return None;
    }
    if &bytes[..8] != magic
        || u32::from_le_bytes(bytes[8..12].try_into().ok()?) != version
        || bytes[12..44] != fingerprint[..]
    {
        return None;
    }
    let body = &bytes[76..];
    if Sha256::digest(body).as_slice() != &bytes[44..76] {
        return None;
    }
    let expanded_len = u32::from_le_bytes(body.get(..4)?.try_into().ok()?) as usize;
    if expanded_len > MAX_DECODED_BYTES {
        return None;
    }
    lz4_flex::decompress_size_prepended(body).ok()
}

fn write_snapshot(
    dir: &Path,
    file_name: &str,
    magic: &[u8; 8],
    version: u32,
    fingerprint: &[u8; 32],
    serialized: &[u8],
) -> io::Result<()> {
    let body = lz4_flex::compress_prepend_size(serialized);
    if body.len() + 76 > MAX_FILE_BYTES {
        return Err(invalid("snapshot cache too large"));
    }
    let mut bytes = Vec::with_capacity(76 + body.len());
    bytes.extend_from_slice(magic);
    bytes.extend_from_slice(&version.to_le_bytes());
    bytes.extend_from_slice(fingerprint);
    bytes.extend_from_slice(&Sha256::digest(&body));
    bytes.extend_from_slice(&body);
    fs::create_dir_all(dir)?;
    let path = dir.join(file_name);
    let tmp = dir.join(format!(
        "{file_name}.tmp-{}-{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// The registry and each state's `(air, fluid)` facts.json columns.
type RegistryLoad = (BlockRegistry, Vec<(bool, bool)>);

impl Cache {
    pub(super) fn load(&self, registry: &BlockRegistry, root: &Path) -> Option<Behaviours> {
        let bytes = fs::read(self.dir.join(FILE_NAME)).ok()?;
        let fingerprint = self.fingerprint(registry, root).ok()?;
        let expanded = decode_snapshot(&bytes, MAGIC, VERSION, &fingerprint)?;
        let snapshot: Snapshot = postcard::from_bytes(&expanded).ok()?;
        snapshot.restore(registry).ok()
    }

    pub(super) fn write(
        &self,
        registry: &BlockRegistry,
        root: &Path,
        behaviours: &Behaviours,
    ) -> io::Result<()> {
        let fingerprint = self.fingerprint(registry, root)?;
        let snapshot = Snapshot::capture(behaviours);
        let serialized = postcard::to_allocvec(&snapshot).map_err(|e| invalid(e.to_string()))?;
        write_snapshot(
            &self.dir,
            FILE_NAME,
            MAGIC,
            VERSION,
            &fingerprint,
            &serialized,
        )
    }

    /// `facts.json` is the registry's only source.
    fn registry_fingerprint(&self, root: &Path) -> io::Result<[u8; 32]> {
        let mut hasher = Sha256::new();
        hasher.update(b"sunrise block registry 1");
        hasher.update(self.paths_digest(root, &[root.join("facts.json")])?);
        Ok(hasher.finalize().into())
    }

    fn load_registry(&self, root: &Path) -> Option<RegistryLoad> {
        let bytes = fs::read(self.dir.join(REGISTRY_FILE_NAME)).ok()?;
        let fingerprint = self.registry_fingerprint(root).ok()?;
        let expanded = decode_snapshot(&bytes, REGISTRY_MAGIC, REGISTRY_VERSION, &fingerprint)?;
        let snapshot: registry_snapshot::Snapshot = postcard::from_bytes(&expanded).ok()?;
        registry_snapshot::restore(snapshot).ok()
    }

    fn write_registry(
        &self,
        root: &Path,
        registry: &BlockRegistry,
        flags: &[(bool, bool)],
    ) -> io::Result<()> {
        if flags.len() != registry.len() {
            return Err(invalid("registry flags do not match its states"));
        }
        let fingerprint = self.registry_fingerprint(root)?;
        let snapshot = registry_snapshot::capture(registry, flags);
        let serialized = postcard::to_allocvec(&snapshot).map_err(|e| invalid(e.to_string()))?;
        write_snapshot(
            &self.dir,
            REGISTRY_FILE_NAME,
            REGISTRY_MAGIC,
            REGISTRY_VERSION,
            &fingerprint,
            &serialized,
        )
    }
}

pub(super) fn load(registry: &BlockRegistry, root: &Path) -> Option<Behaviours> {
    CACHE.get()?.load(registry, root)
}

pub(super) fn store(registry: &BlockRegistry, root: &Path, behaviours: &Behaviours) {
    if let Some(cache) = CACHE.get() {
        let _ = cache.write(registry, root, behaviours);
    }
}

pub(super) fn load_registry(root: &Path) -> Option<RegistryLoad> {
    CACHE.get()?.load_registry(root)
}

pub(super) fn store_registry(root: &Path, registry: &BlockRegistry, flags: &[(bool, bool)]) {
    if let Some(cache) = CACHE.get() {
        let _ = cache.write_registry(root, registry, flags);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prepared_test_root;
    use std::sync::atomic::AtomicU32;

    static NEXT_FIXTURE: AtomicU32 = AtomicU32::new(0);

    struct FixtureDir(PathBuf);
    impl FixtureDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "sunrise-{name}-test-{}-{}",
                std::process::id(),
                NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for FixtureDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> FixtureDir {
        let source = prepared_test_root::prepared_root(&[RESOLVED_INPUT_FILES, &[FLUID_TAGS_DIR]]);
        let dir = FixtureDir::new("behaviour-cache");
        fs::create_dir_all(dir.0.join(FLUID_TAGS_DIR)).unwrap();
        for file in RESOLVED_INPUT_FILES {
            fs::copy(source.join(file), dir.0.join(file)).unwrap();
        }
        for entry in fs::read_dir(source.join(FLUID_TAGS_DIR)).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                fs::copy(
                    entry.path(),
                    dir.0.join(FLUID_TAGS_DIR).join(entry.file_name()),
                )
                .unwrap();
            }
        }
        dir
    }

    /// The key is the format version and the resource bytes: no resources needed.
    #[test]
    fn key_follows_the_format_version_and_the_resource_bytes() {
        let dir = FixtureDir::new("snapshot-key");
        let cache = Cache::new(dir.0.clone());
        fs::write(dir.0.join("facts.json"), b"[1]").unwrap();
        let key = cache.registry_fingerprint(&dir.0).unwrap();
        assert_eq!(key, cache.registry_fingerprint(&dir.0).unwrap());
        write_snapshot(
            &dir.0,
            "k.bin",
            REGISTRY_MAGIC,
            REGISTRY_VERSION,
            &key,
            b"payload",
        )
        .unwrap();
        let bytes = fs::read(dir.0.join("k.bin")).unwrap();
        let read = |version| decode_snapshot(&bytes, REGISTRY_MAGIC, version, &key);
        assert_eq!(read(REGISTRY_VERSION).as_deref(), Some(&b"payload"[..]));
        assert!(read(REGISTRY_VERSION + 1).is_none());
        fs::write(dir.0.join("facts.json"), b"[1, 2]").unwrap();
        assert_ne!(key, cache.registry_fingerprint(&dir.0).unwrap());
    }

    #[test]
    #[ignore = "daily"]
    fn resolved_snapshot_roundtrips_all_fields() {
        let root = fixture();
        let registry = super::super::load_registry(&root.0).unwrap();
        let original = super::super::load_uncached(&registry, &root.0).unwrap();
        let captured = Snapshot::capture(&original);
        let restored = captured.restore(&registry).unwrap();
        assert_eq!(
            serde_json::to_value(Snapshot::capture(&original)).unwrap(),
            serde_json::to_value(Snapshot::capture(&restored)).unwrap(),
            "all resolved fields, shape grids and identities should roundtrip",
        );
    }

    #[test]
    #[ignore = "daily"]
    fn declared_vegetation_survives_a_warm_cache() {
        let root = fixture();
        let path = root.0.join("block-behaviours.json");
        let mut behaviour: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let glass = behaviour["blocks"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|block| block["name"] == "minecraft:glass")
            .unwrap();
        glass["declared_vegetation"] = serde_json::Value::Bool(true);
        fs::write(path, serde_json::to_vec(&behaviour).unwrap()).unwrap();

        let registry = super::super::load_registry(&root.0).unwrap();
        let vegetation = registry.default_state("minecraft:glass").unwrap();
        let ordinary = registry.default_state("minecraft:stone").unwrap();
        let cold = super::super::load_uncached(&registry, &root.0).unwrap();
        assert!(cold.data(vegetation).declared_vegetation);
        let cache = Cache::new(root.0.join("game/.sunrise-cache"));
        cache.write(&registry, &root.0, &cold).unwrap();
        let warm = cache.load(&registry, &root.0).expect("cache hit");
        assert!(warm.data(vegetation).declared_vegetation);
        assert!(!warm.data(ordinary).declared_vegetation);
    }

    /// A folder's sources are hashed once while they stay as they are; a
    /// file rewritten at the same length is hashed again.
    #[test]
    fn sources_are_hashed_once_until_a_file_changes() {
        let root = FixtureDir::new("sources-digest");
        let cache = Cache::new(root.0.clone());
        fs::create_dir_all(root.0.join(FLUID_TAGS_DIR)).unwrap();
        for file in RESOLVED_INPUT_FILES {
            fs::write(root.0.join(file), b"[]").unwrap();
        }
        let entries = || cache.sources.lock().unwrap().len();
        let first = cache.sources_digest(&root.0).unwrap();
        assert_eq!(cache.sources_digest(&root.0).unwrap(), first);
        assert_eq!(entries(), 1);
        let tags = root.0.join("block-tags.json");
        let mut bytes = fs::read(&tags).unwrap();
        bytes[0] ^= 1;
        fs::write(&tags, bytes).unwrap();
        // The cache keys on metadata, so make the same-length rewrite visible even on
        // filesystems whose timestamp resolution is coarser than the test's writes.
        fs::File::options()
            .write(true)
            .open(&tags)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        assert_ne!(cache.sources_digest(&root.0).unwrap(), first);
        assert_eq!(entries(), 2);
    }

    /// A fluid tag in another namespace, or in a nested folder, is a source of the
    /// snapshot: adding it or changing it changes the digest.
    #[test]
    fn fluid_tags_in_other_namespaces_and_nested_folders_change_the_digest() {
        let root = FixtureDir::new("fluid-tag-sources");
        let cache = Cache::new(root.0.clone());
        for file in RESOLVED_INPUT_FILES {
            fs::write(root.0.join(file), b"[]").unwrap();
        }
        let mut previous = cache.sources_digest(&root.0).unwrap();
        for relative in [
            "data/testmod/tags/fluid/wet.json",
            "data/minecraft/tags/fluid/nested/extra.json",
        ] {
            let path = root.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            for contents in [&b"{}"[..], b"{\"values\":[]}"] {
                fs::write(&path, contents).unwrap();
                let digest = cache.sources_digest(&root.0).unwrap();
                assert_ne!(digest, previous, "{relative}: {} bytes", contents.len());
                previous = digest;
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn cache_invalidates_sources_and_recovers_from_corruption() {
        let root = fixture();
        // The game's cache folder, apart from the resources.
        let dir = root.0.join("game/.sunrise-cache");
        let cache = Cache::new(dir.clone());
        let registry = super::super::load_registry(&root.0).unwrap();
        // What `data::load` does once `set_dir` gave it a folder.
        let load_or_build = || {
            cache.load(&registry, &root.0).unwrap_or_else(|| {
                let built = super::super::load_uncached(&registry, &root.0).unwrap();
                cache.write(&registry, &root.0, &built).unwrap();
                built
            })
        };
        assert!(cache.load(&registry, &root.0).is_none());
        let initial = load_or_build();
        assert!(dir.join(FILE_NAME).is_file());
        assert!(
            !root.0.join(FILE_NAME).exists(),
            "the resource folder stays untouched"
        );
        let hit = cache.load(&registry, &root.0).expect("cache hit");
        assert_eq!(initial.table.state_count(), hit.table.state_count());
        let tags = root.0.join("block-tags.json");
        fs::OpenOptions::new()
            .append(true)
            .open(&tags)
            .unwrap()
            .write_all(b"\n")
            .unwrap();
        assert!(
            cache.load(&registry, &root.0).is_none(),
            "changed resource must invalidate"
        );
        load_or_build();
        assert!(
            cache.load(&registry, &root.0).is_some(),
            "fallback should replace cache"
        );
        let cache_file = dir.join(FILE_NAME);
        let mut bytes = fs::read(&cache_file).unwrap();
        bytes[80] ^= 0x80;
        fs::write(&cache_file, bytes).unwrap();
        assert!(
            cache.load(&registry, &root.0).is_none(),
            "checksum failure must invalidate"
        );
        load_or_build();
        assert!(cache.load(&registry, &root.0).is_some());
        // A snapshot written under another key (another build of the game,
        // other resources) is never trusted.
        let mut other = fs::read(&cache_file).unwrap();
        other[12] ^= 1;
        fs::write(&cache_file, other).unwrap();
        assert!(cache.load(&registry, &root.0).is_none());
    }

    /// The content digest depends on the bytes alone: a small file is its
    /// SHA-256, a bigger one the digest of its 4 MB pieces' digests — the same
    /// on any machine and thread count.
    #[test]
    fn content_hash_pieces_in_order() {
        assert_eq!(
            hash_contents(b"abc"),
            <[u8; 32]>::from(Sha256::digest(b"abc"))
        );
        let bytes = vec![7u8; HASH_PIECE * 2 + 3];
        let mut hasher = Sha256::new();
        for piece in bytes.chunks(HASH_PIECE) {
            hasher.update(Sha256::digest(piece));
        }
        assert_eq!(hash_contents(&bytes), <[u8; 32]>::from(hasher.finalize()));
    }

    /// `facts.json` alone is a registry fixture's whole resource root.
    fn facts_fixture() -> FixtureDir {
        let source = prepared_test_root::prepared_root(&[&["facts.json"]]);
        let dir = FixtureDir::new("registry-cache");
        fs::copy(source.join("facts.json"), dir.0.join("facts.json")).unwrap();
        dir
    }

    #[test]
    #[ignore = "daily"]
    fn registry_snapshot_roundtrips_and_recovers_from_corruption() {
        let root = facts_fixture();
        let (registry, flags) = BlockRegistry::from_facts_json_with_flags(
            std::fs::File::open(root.0.join("facts.json")).unwrap(),
        )
        .unwrap();
        // The game's cache folder, apart from the resources.
        let dir = root.0.join("game/.sunrise-cache");
        let cache = Cache::new(dir.clone());
        assert!(cache.load_registry(&root.0).is_none());
        cache.write_registry(&root.0, &registry, &flags).unwrap();
        assert!(
            !root.0.join(REGISTRY_FILE_NAME).exists(),
            "the resource folder stays untouched"
        );
        let (hit, hit_flags) = cache.load_registry(&root.0).expect("cache hit");
        assert_eq!(hit.len(), registry.len());
        assert_eq!(hit_flags, flags);
        let mut names = std::collections::BTreeSet::new();
        for i in 0..registry.len() as u32 {
            let id = BlockStateId(i);
            assert_eq!(hit.state(id), registry.state(id));
            assert_eq!(hit.id(registry.state(id).unwrap()), Some(id));
            names.insert(&registry.state(id).unwrap().name);
        }
        for name in names {
            assert_eq!(hit.default_state(name), registry.default_state(name));
        }
        // A changed source invalidates; the loader rebuilds and replaces it.
        fs::OpenOptions::new()
            .append(true)
            .open(root.0.join("facts.json"))
            .unwrap()
            .write_all(b"\n")
            .unwrap();
        assert!(
            cache.load_registry(&root.0).is_none(),
            "changed resource must invalidate"
        );
        cache.write_registry(&root.0, &registry, &flags).unwrap();
        assert!(cache.load_registry(&root.0).is_some());
        let cache_file = dir.join(REGISTRY_FILE_NAME);
        let mut bytes = fs::read(&cache_file).unwrap();
        bytes[80] ^= 0x80;
        fs::write(&cache_file, bytes).unwrap();
        assert!(
            cache.load_registry(&root.0).is_none(),
            "checksum failure must invalidate"
        );
        // A snapshot written under another key is never trusted.
        cache.write_registry(&root.0, &registry, &flags).unwrap();
        let mut other = fs::read(&cache_file).unwrap();
        other[12] ^= 1;
        fs::write(&cache_file, other).unwrap();
        assert!(cache.load_registry(&root.0).is_none());
    }
}
