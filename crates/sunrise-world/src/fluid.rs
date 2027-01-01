//! Fluid states carried by the pinned vanilla block-state registry.
//! Flow updates, spreading and entity interaction are separate simulation work.
use crate::{
    chunk::BlockState,
    compression::invalid,
    registry::{BlockRegistry, BlockStateId},
};
use std::{
    io,
    sync::{
        RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

/// What a mod's world fluid does when it flows, as `FlowingFluid`'s overridable getters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModFluidRules {
    /// `Fluid.getTickDelay`.
    pub tick_delay: i32,
    /// `FlowingFluid.getDropOff`: the amount lost per block.
    pub drop_off: i32,
    /// `FlowingFluid.getSlopeFindDistance`.
    pub slope_find_distance: i32,
    /// `FlowingFluid.canConvertToSource`.
    pub converts_to_source: bool,
}

/// A world fluid a mod registered: its two registry names, the block that holds it in the
/// world and the bucket that carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModFluidType {
    /// `<namespace>:<path>`.
    pub id: String,
    /// `<namespace>:flowing_<path>`.
    pub flowing_id: String,
    /// Its liquid block's id: the fluid's own unless the mod names another.
    pub block_id: String,
    /// The filled bucket, when the fluid has one.
    pub bucket: Option<String>,
    pub rules: ModFluidRules,
}

/// A registered [`ModFluidType`]: small and copied around as vanilla's kinds are. Saved and
/// cached by name, because its number is only good for this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ModFluid(u16);

/// Leaked so that names stay `&'static str`, as vanilla's are; there is one entry per fluid id.
static MOD_FLUIDS: RwLock<Vec<&'static ModFluidType>> = RwLock::new(Vec::new());
static MOD_FLUID_REVISION: AtomicU64 = AtomicU64::new(0);

fn mod_fluid_table() -> std::sync::RwLockReadGuard<'static, Vec<&'static ModFluidType>> {
    MOD_FLUIDS.read().unwrap_or_else(|e| e.into_inner())
}

/// Registers a mod's fluid before any block table is built from the registry. Registering an id
/// again replaces what it does and keeps its number.
pub fn register_mod_fluid(fluid: ModFluidType) -> Result<ModFluid, ModFluidRegistrationError> {
    let mut table = MOD_FLUIDS.write().unwrap_or_else(|e| e.into_inner());
    let registered = register_in(&mut table, fluid)?;
    MOD_FLUID_REVISION.fetch_add(1, Ordering::Relaxed);
    Ok(registered)
}

pub fn mod_fluid_revision() -> u64 {
    MOD_FLUID_REVISION.load(Ordering::Relaxed)
}

/// A fluid registration was refused without changing the registry.
#[derive(Debug, PartialEq, Eq)]
pub enum ModFluidRegistrationError {
    /// Source or flowing names collide.
    NameCollision,
    /// All process-lifetime fluid identifiers are occupied.
    Capacity,
}
impl std::fmt::Display for ModFluidRegistrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "world fluid registration refused: {self:?}")
    }
}
impl std::error::Error for ModFluidRegistrationError {}

fn register_in(
    table: &mut Vec<&'static ModFluidType>,
    fluid: ModFluidType,
) -> Result<ModFluid, ModFluidRegistrationError> {
    let at = table.iter().position(|known| known.id == fluid.id);
    if fluid.id == fluid.flowing_id
        || table.iter().enumerate().any(|(i, known)| {
            Some(i) != at
                && (known.id == fluid.flowing_id
                    || known.flowing_id == fluid.id
                    || known.flowing_id == fluid.flowing_id)
        })
    {
        return Err(ModFluidRegistrationError::NameCollision);
    }
    if at.is_none() && table.len() > usize::from(u16::MAX) {
        return Err(ModFluidRegistrationError::Capacity);
    }
    let leaked: &'static ModFluidType = Box::leak(Box::new(fluid));
    match at {
        Some(at) => {
            table[at] = leaked;
            Ok(ModFluid(at as u16))
        }
        None => {
            table.push(leaked);
            Ok(ModFluid((table.len() - 1) as u16))
        }
    }
}

/// Every registered mod fluid, in registration order.
pub fn mod_fluids() -> Vec<(ModFluid, &'static ModFluidType)> {
    mod_fluid_table()
        .iter()
        .enumerate()
        .map(|(at, fluid)| (ModFluid(at as u16), *fluid))
        .collect()
}

/// The mod fluid whose source fluid is `id` (its registry name as a fluid). A liquid block's
/// name goes through [`mod_fluid_of_block_name`]: the two differ when the mod names its block.
pub fn mod_fluid_named(id: &str) -> Option<ModFluid> {
    named_in(&mod_fluid_table(), id)
}

/// The mod fluid whose liquid block is named `name` ([`ModFluidType::block_id`]).
pub fn mod_fluid_of_block_name(name: &str) -> Option<ModFluid> {
    of_block_name_in(&mod_fluid_table(), name)
}

/// [`mod_fluid_named`] over `table`.
fn named_in(table: &[&ModFluidType], id: &str) -> Option<ModFluid> {
    table
        .iter()
        .position(|fluid| fluid.id == id)
        .map(|at| ModFluid(at as u16))
}

/// [`mod_fluid_of_block_name`] over `table`.
fn of_block_name_in(table: &[&ModFluidType], name: &str) -> Option<ModFluid> {
    table
        .iter()
        .position(|fluid| fluid.block_id == name)
        .map(|at| ModFluid(at as u16))
}

/// The mod fluid a filled bucket holds.
pub fn mod_fluid_of_bucket(bucket: &str) -> Option<ModFluid> {
    mod_fluid_table()
        .iter()
        .position(|fluid| fluid.bucket.as_deref() == Some(bucket))
        .map(|at| ModFluid(at as u16))
}

impl ModFluid {
    /// Constructs a [`ModFluid`] handle for unit tests that supply their own
    /// local fluid table without mutating the process-wide fluid registry.
    #[cfg(any(test, feature = "test-support"))]
    pub const fn for_test(index: u16) -> Self {
        Self(index)
    }
    /// Its place in [`mod_fluids`], for a table built from that list.
    pub const fn index(self) -> usize {
        self.0 as usize
    }
    /// What was registered for this fluid.
    pub fn get(self) -> &'static ModFluidType {
        mod_fluid_table()[usize::from(self.0)]
    }
}
impl serde::Serialize for ModFluid {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.get().id)
    }
}
impl<'de> serde::Deserialize<'de> for ModFluid {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        mod_fluid_named(&id)
            .ok_or_else(|| serde::de::Error::custom(format!("unregistered mod fluid {id}")))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FluidKind {
    Empty,
    FlowingWater,
    Water,
    FlowingLava,
    Lava,
    /// A mod's fluid, as a source.
    Mod(ModFluid),
    /// A mod's fluid, flowing.
    ModFlowing(ModFluid),
}
impl FluidKind {
    /// Vanilla's registry, in its order. A mod's fluids come after it (`mod_fluids`).
    pub const ALL: [Self; 5] = [
        Self::Empty,
        Self::FlowingWater,
        Self::Water,
        Self::FlowingLava,
        Self::Lava,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Empty => "minecraft:empty",
            Self::FlowingWater => "minecraft:flowing_water",
            Self::Water => "minecraft:water",
            Self::FlowingLava => "minecraft:flowing_lava",
            Self::Lava => "minecraft:lava",
            Self::Mod(fluid) => &fluid.get().id,
            Self::ModFlowing(fluid) => &fluid.get().flowing_id,
        }
    }
    /// Vanilla's five first; the mod-fluid table is locked only on a miss.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::vanilla_named(name).or_else(|| Self::mod_named_in(&mod_fluid_table(), name))
    }
    fn vanilla_named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
    /// The mod fluid in `table` that `name` is the source or flowing form of.
    fn mod_named_in(table: &[&ModFluidType], name: &str) -> Option<Self> {
        table.iter().enumerate().find_map(|(at, fluid)| {
            let id = ModFluid(at as u16);
            (fluid.id == name)
                .then_some(Self::Mod(id))
                .or((fluid.flowing_id == name).then_some(Self::ModFlowing(id)))
        })
    }
    /// [`Self::from_name`] over a table a test builds, leaving the process's fluids alone.
    #[cfg(test)]
    pub(crate) fn from_name_in_test_table(table: &[&ModFluidType], name: &str) -> Option<Self> {
        Self::vanilla_named(name).or_else(|| Self::mod_named_in(table, name))
    }
    /// Its place in vanilla's fluid registry, the order of [`Self::ALL`]; a mod's fluid has none.
    pub const fn vanilla_index(self) -> Option<u8> {
        Some(match self {
            Self::Empty => 0,
            Self::FlowingWater => 1,
            Self::Water => 2,
            Self::FlowingLava => 3,
            Self::Lava => 4,
            Self::Mod(_) | Self::ModFlowing(_) => return None,
        })
    }
    /// The number a scheduled tick carries: vanilla's registry id, then the mods' fluids. Only
    /// good within a process; a save holds [`Self::name`].
    pub const fn tick_id(self) -> u32 {
        match self {
            Self::Mod(fluid) => 5 + 2 * fluid.0 as u32,
            Self::ModFlowing(fluid) => 6 + 2 * fluid.0 as u32,
            Self::Empty => 0,
            Self::FlowingWater => 1,
            Self::Water => 2,
            Self::FlowingLava => 3,
            Self::Lava => 4,
        }
    }
    /// The kind whose [`Self::tick_id`] is `id`.
    pub fn from_tick_id(id: u32) -> Option<Self> {
        if let Some(&kind) = Self::ALL.get(id as usize) {
            return Some(kind);
        }
        let at = (id - 5) / 2;
        let fluid = ModFluid(u16::try_from(at).ok()?);
        (usize::from(fluid.0) < mod_fluid_table().len()).then_some(if id % 2 == 1 {
            Self::Mod(fluid)
        } else {
            Self::ModFlowing(fluid)
        })
    }
    /// The mod fluid this is a form of.
    pub const fn mod_fluid(self) -> Option<ModFluid> {
        match self {
            Self::Mod(fluid) | Self::ModFlowing(fluid) => Some(fluid),
            _ => None,
        }
    }
    pub const fn same_family(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Empty, Self::Empty)
                | (
                    Self::Water | Self::FlowingWater,
                    Self::Water | Self::FlowingWater
                )
                | (
                    Self::Lava | Self::FlowingLava,
                    Self::Lava | Self::FlowingLava
                )
        ) || match (self.mod_fluid(), other.mod_fluid()) {
            (Some(a), Some(b)) => a.0 == b.0,
            _ => false,
        }
    }
    /// Legacy vanilla bit in a 5-bit fluid mask; mod fluids return 0.
    pub const fn mask(self) -> u8 {
        match self.vanilla_index() {
            Some(index) => 1 << index,
            None => 0,
        }
    }
    /// Process-local fluid registry index: vanilla's five, then each mod fluid's source and flowing.
    pub const fn registry_index(self) -> u32 {
        self.tick_id()
    }
}

/// Set of fluids for a fluid tag or holder set (`HolderSet<Fluid>`), covering vanilla and mod fluids.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FluidSet {
    vanilla: u8,
    /// Mod fluids' registry indices, sorted.
    mods: Vec<u32>,
}
impl FluidSet {
    pub fn insert(&mut self, kind: FluidKind) {
        self.insert_index(kind.registry_index());
    }
    /// Adds the fluid at registry index `index` ([`FluidKind::registry_index`]).
    pub fn insert_index(&mut self, index: u32) {
        if index < 5 {
            self.vanilla |= 1 << index;
        } else if let Err(at) = self.mods.binary_search(&index) {
            self.mods.insert(at, index);
        }
    }
    /// `FluidState.is(HolderSet)` for a state of `kind`.
    pub fn contains(&self, kind: FluidKind) -> bool {
        match kind.vanilla_index() {
            Some(_) => self.vanilla & kind.mask() != 0,
            None => self.mods.binary_search(&kind.registry_index()).is_ok(),
        }
    }
    /// Its members' registry indices, vanilla's first.
    pub fn indices(&self) -> Vec<u32> {
        (0..5)
            .filter(|bit| self.vanilla & (1 << bit) != 0)
            .chain(self.mods.iter().copied())
            .collect()
    }
    /// Every fluid this process has registered: vanilla's and each mod fluid's two.
    pub fn every() -> Self {
        let mut set = Self::default();
        for index in 0..5 + 2 * mod_fluids().len() as u32 {
            set.insert_index(index);
        }
        set
    }
}
impl FromIterator<FluidKind> for FluidSet {
    fn from_iter<I: IntoIterator<Item = FluidKind>>(kinds: I) -> Self {
        let mut set = Self::default();
        for kind in kinds {
            set.insert(kind);
        }
        set
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FluidState {
    kind: FluidKind,
    amount: u8,
    falling: bool,
}
impl FluidState {
    /// Native fluid states require an object; properties decode leniently.
    pub fn from_json(json: &str) -> io::Result<Self> {
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| invalid(e.to_string()))?;
        let name = value
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| invalid("missing fluid identifier"))?;
        let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
        let name = format!(
            "{}:{path}",
            if namespace.is_empty() {
                "minecraft"
            } else {
                namespace
            }
        );
        let kind =
            FluidKind::from_name(&name).ok_or_else(|| invalid("unknown fluid identifier"))?;
        if kind == FluidKind::Empty {
            return Ok(Self::EMPTY);
        }
        let flowing = matches!(
            kind,
            FluidKind::FlowingWater | FluidKind::FlowingLava | FluidKind::ModFlowing(_)
        );
        let mut state = Self {
            kind,
            amount: if flowing { 1 } else { 8 },
            falling: true,
        };
        if let Some(properties) = value
            .get("properties")
            .and_then(serde_json::Value::as_object)
        {
            if let Some(value) = properties
                .get("falling")
                .and_then(serde_json::Value::as_str)
            {
                match value {
                    "true" => state.falling = true,
                    "false" => state.falling = false,
                    _ => {}
                }
            }
            if flowing
                && let Some(value) = properties
                    .get("level")
                    .and_then(serde_json::Value::as_str)
                    .and_then(crate::registry::java_integer)
                    .filter(|v| (1..=8).contains(v))
            {
                state.amount = value as u8;
            }
        }
        Ok(state)
    }
    pub fn to_json(self) -> io::Result<String> {
        let mut value = serde_json::json!({"id": self.kind.name()});
        if self.kind != FluidKind::Empty {
            let mut properties = serde_json::json!({"falling": self.falling.to_string()});
            if !self.is_source() {
                properties["level"] = self.amount.to_string().into();
            }
            value["properties"] = properties;
        }
        serde_json::to_string(&value).map_err(|e| invalid(e.to_string()))
    }
    /// A fluid state from its parts; the empty fluid ignores amount and falling.
    pub const fn new(kind: FluidKind, amount: u8, falling: bool) -> Self {
        if matches!(kind, FluidKind::Empty) {
            return Self::EMPTY;
        }
        Self {
            kind,
            amount,
            falling,
        }
    }
    pub const EMPTY: Self = Self {
        kind: FluidKind::Empty,
        amount: 0,
        falling: false,
    };
    pub const WATER: Self = Self {
        kind: FluidKind::Water,
        amount: 8,
        falling: false,
    };
    pub const fn kind(self) -> FluidKind {
        self.kind
    }
    pub const fn amount(self) -> u8 {
        self.amount
    }
    pub const fn falling(self) -> bool {
        self.falling
    }
    pub const fn is_source(self) -> bool {
        matches!(
            self.kind,
            FluidKind::Water | FluidKind::Lava | FluidKind::Mod(_)
        )
    }
    pub const fn is_full(self) -> bool {
        self.amount == 8
    }
    pub fn height_at<W: FluidHeightWorld>(
        self,
        world: &mut W,
        position: [i32; 3],
    ) -> Result<f32, W::Error> {
        if self.kind == FluidKind::Empty {
            return Ok(0.0);
        }
        let above = [position[0], position[1].wrapping_add(1), position[2]];
        Ok(if self.kind.same_family(world.fluid(above)?.kind) {
            1.0
        } else {
            self.own_height()
        })
    }
    pub fn camera_height_at<W: FluidHeightWorld>(
        self,
        world: &mut W,
        position: [i32; 3],
    ) -> Result<f32, W::Error> {
        if self.is_source() {
            let above = [position[0], position[1].wrapping_add(1), position[2]];
            if world.sturdy_down(above)? {
                return Ok(1.0);
            }
        }
        self.height_at(world, position)
    }
    pub fn own_height(self) -> f32 {
        f32::from(self.amount) / 9.0
    }
    pub fn from_block(state: &BlockState) -> io::Result<Self> {
        Self::from_block_with(state, mod_fluid_of_block_name)
    }
    /// [`Self::from_block`] with `mod_fluid_of_block` naming the mod fluid a block holds.
    pub fn from_block_with(
        state: &BlockState,
        mod_fluid_of_block: impl Fn(&str) -> Option<ModFluid>,
    ) -> io::Result<Self> {
        let water = state.name == "minecraft:water";
        let mod_fluid = mod_fluid_of_block(&state.name);
        if water || state.name == "minecraft:lava" || mod_fluid.is_some() {
            let level = state
                .properties
                .get("level")
                .and_then(|v| v.parse::<u8>().ok())
                .filter(|v| *v <= 15)
                .ok_or_else(|| invalid("invalid liquid block level"))?;
            let kind = match (mod_fluid, water, level == 0) {
                (Some(fluid), _, true) => FluidKind::Mod(fluid),
                (Some(fluid), _, false) => FluidKind::ModFlowing(fluid),
                (None, true, true) => FluidKind::Water,
                (None, true, false) => FluidKind::FlowingWater,
                (None, false, true) => FluidKind::Lava,
                (None, false, false) => FluidKind::FlowingLava,
            };
            return Ok(Self {
                kind,
                amount: if level == 0 || level >= 8 {
                    8
                } else {
                    8 - level
                },
                falling: level >= 8,
            });
        }
        if matches!(
            state.name.as_str(),
            "minecraft:kelp"
                | "minecraft:kelp_plant"
                | "minecraft:seagrass"
                | "minecraft:tall_seagrass"
                | "minecraft:bubble_column"
        ) {
            return Ok(Self::WATER);
        }
        match state.properties.get("waterlogged").map(String::as_str) {
            Some("true") => {
                // The pinned copper-grate blocks use falling source water.
                let falling = matches!(
                    state.name.as_str(),
                    "minecraft:copper_grate"
                        | "minecraft:exposed_copper_grate"
                        | "minecraft:weathered_copper_grate"
                        | "minecraft:oxidized_copper_grate"
                        | "minecraft:waxed_copper_grate"
                        | "minecraft:waxed_exposed_copper_grate"
                        | "minecraft:waxed_weathered_copper_grate"
                        | "minecraft:waxed_oxidized_copper_grate"
                );
                Ok(Self {
                    falling,
                    ..Self::WATER
                })
            }
            None | Some("false") => Ok(Self::EMPTY),
            _ => Err(invalid("invalid waterlogged block property")),
        }
    }
}
/// `state`'s fluid when its block is a mod fluid's, whose rows copy a vanilla liquid's.
pub fn mod_fluid_of_block(state: &BlockState) -> io::Result<Option<FluidState>> {
    match mod_fluid_of_block_name(&state.name) {
        Some(_) => FluidState::from_block(state).map(Some),
        None => Ok(None),
    }
}
/// Queries required by fluid surface height and camera immersion. The caller
/// owns block shape/support behavior and world-query failures.
pub trait FluidHeightWorld {
    type Error;
    fn fluid(&mut self, position: [i32; 3]) -> Result<FluidState, Self::Error>;
    fn sturdy_down(&mut self, position: [i32; 3]) -> Result<bool, Self::Error>;
}
#[derive(Debug)]
pub struct FluidStateTable(Vec<FluidState>);
impl FluidStateTable {
    pub fn new(registry: &BlockRegistry) -> io::Result<Self> {
        (0..registry.len())
            .map(|i| FluidState::from_block(registry.state(BlockStateId(i as u32)).unwrap()))
            .collect::<io::Result<Vec<_>>>()
            .map(Self)
    }
    pub fn get(&self, state: BlockStateId) -> Option<FluidState> {
        self.0.get(state.0 as usize).copied()
    }
}

/// Bound identities for converting fluid states into their legacy liquid blocks.
pub struct FluidBlockBindings {
    air: BlockStateId,
    water: [BlockStateId; 16],
    lava: [BlockStateId; 16],
    /// Each mod fluid's block by level, by registration order; none when this registry lacks it.
    mods: Vec<Option<[BlockStateId; 16]>>,
}
impl FluidBlockBindings {
    pub fn new(registry: &BlockRegistry) -> io::Result<Self> {
        let levels = |name: &str| -> io::Result<[BlockStateId; 16]> {
            let default = registry
                .default_state(name)
                .ok_or_else(|| invalid("missing liquid block"))?;
            let mut state = registry.state(default).unwrap().clone();
            let mut result = [default; 16];
            for (level, id) in result.iter_mut().enumerate() {
                state.properties.insert("level".into(), level.to_string());
                *id = registry
                    .id(&state)
                    .ok_or_else(|| invalid("missing liquid block level"))?;
            }
            Ok(result)
        };
        Ok(Self {
            air: registry
                .default_state("minecraft:air")
                .ok_or_else(|| invalid("missing air block"))?,
            water: levels("minecraft:water")?,
            lava: levels("minecraft:lava")?,
            mods: mod_fluids()
                .into_iter()
                .map(|(_, fluid)| levels(&fluid.block_id).ok())
                .collect(),
        })
    }
    pub fn block(&self, state: FluidState) -> BlockStateId {
        if state.kind == FluidKind::Empty {
            return self.air;
        }
        let level = if state.is_source() {
            0
        } else {
            8 - state.amount.min(8) + if state.falling { 8 } else { 0 }
        } as usize;
        if let Some(fluid) = state.kind.mod_fluid() {
            return self
                .mods
                .get(usize::from(fluid.0))
                .copied()
                .flatten()
                .map_or(self.air, |levels| levels[level]);
        }
        if state.kind.same_family(FluidKind::Water) {
            self.water[level]
        } else {
            self.lava[level]
        }
    }
}

/// A fluid state as its parts: kind, amount and falling.
impl From<&FluidState> for (FluidKind, u8, bool) {
    fn from(state: &FluidState) -> Self {
        (state.kind, state.amount, state.falling)
    }
}

/// A fluid state from its parts (`FluidState::new`).
impl From<(FluidKind, u8, bool)> for FluidState {
    fn from((kind, amount, falling): (FluidKind, u8, bool)) -> Self {
        Self::new(kind, amount, falling)
    }
}

#[cfg(test)]
mod mod_fluid_tests {
    use super::*;

    fn oil(id: &str, flowing_id: &str) -> ModFluid {
        register_mod_fluid(ModFluidType {
            id: id.into(),
            flowing_id: flowing_id.into(),
            block_id: id.into(),
            bucket: Some(format!("{id}_bucket")),
            rules: ModFluidRules {
                tick_delay: 20,
                drop_off: 2,
                slope_find_distance: 2,
                converts_to_source: false,
            },
        })
        .unwrap()
    }
    /// #6039: a mod fluid whose liquid block has its own id is found by that block's name,
    /// not by the fluid's, and the block's `level` gives source and flowing as water's does.
    /// Registers into a table of its own, leaving the process's fluid table alone.
    #[test]
    fn a_liquid_block_with_its_own_id_names_its_fluid() {
        let mut table = Vec::new();
        let essence = register_in(
            &mut table,
            ModFluidType {
                id: "blockname:essence_fluid".into(),
                flowing_id: "blockname:flowing_essence_fluid".into(),
                block_id: "blockname:essence_block".into(),
                bucket: None,
                rules: ModFluidRules {
                    tick_delay: 5,
                    drop_off: 1,
                    slope_find_distance: 4,
                    converts_to_source: false,
                },
            },
        )
        .unwrap();
        assert_eq!(
            of_block_name_in(&table, "blockname:essence_block"),
            Some(essence)
        );
        assert_eq!(of_block_name_in(&table, "blockname:essence_fluid"), None);
        assert_eq!(named_in(&table, "blockname:essence_fluid"), Some(essence));
        assert_eq!(named_in(&table, "blockname:essence_block"), None);
        let block = |name: &str, level: &str| BlockState {
            name: name.into(),
            properties: [("level".to_owned(), level.to_owned())]
                .into_iter()
                .collect(),
        };
        let lookup = |name: &str| of_block_name_in(&table, name);
        let source =
            FluidState::from_block_with(&block("blockname:essence_block", "0"), lookup).unwrap();
        assert_eq!(source.kind, FluidKind::Mod(essence));
        let flowing =
            FluidState::from_block_with(&block("blockname:essence_block", "3"), lookup).unwrap();
        assert_eq!(flowing.kind, FluidKind::ModFlowing(essence));
        let own_id =
            FluidState::from_block_with(&block("blockname:essence_fluid", "0"), lookup).unwrap();
        assert_eq!(
            own_id.kind,
            FluidKind::Empty,
            "the fluid's own id is no liquid block"
        );
    }

    #[test]
    fn fluid_registration_refuses_collisions_and_capacity_atomically() {
        let a = oil("refusal:oil", "refusal:flowing_oil").get();
        let before = mod_fluids();
        let mut collision = a.clone();
        collision.id = a.flowing_id.clone();
        collision.flowing_id = "refusal:flowing_flowing_oil".into();
        assert_eq!(
            register_mod_fluid(collision),
            Err(ModFluidRegistrationError::NameCollision)
        );
        for (id, _) in before {
            for kind in [FluidKind::Mod(id), FluidKind::ModFlowing(id)] {
                assert_eq!(FluidKind::from_name(kind.name()), Some(kind));
            }
        }
        // The last representable id is valid, and replacement works at capacity.
        let mut almost_full = vec![a; usize::from(u16::MAX)];
        let mut last = a.clone();
        last.id = "refusal:last".into();
        last.flowing_id = "refusal:flowing_last".into();
        assert_eq!(
            register_in(&mut almost_full, last.clone()),
            Ok(ModFluid(u16::MAX))
        );
        assert_eq!(register_in(&mut almost_full, last), Ok(ModFluid(u16::MAX)));
        // A full process-lifetime table, even if only one fluid is live now.
        let mut table = vec![a; 65536];
        let snapshot = table.clone();
        let mut next = a.clone();
        next.id = "refusal:new".into();
        next.flowing_id = "refusal:flowing_new".into();
        assert_eq!(
            register_in(&mut table, next),
            Err(ModFluidRegistrationError::Capacity)
        );
        assert_eq!(table, snapshot);
        table.truncate(1);
        assert_eq!(register_in(&mut table, a.clone()), Ok(ModFluid(0)));
    }

    #[test]
    fn fluid_shape_cache_keeps_each_registry_entry_separate() {
        use sunrise_core::position::BlockPos;
        struct Above(FluidState);
        impl FluidHeightWorld for Above {
            type Error = std::convert::Infallible;
            fn fluid(&mut self, _: [i32; 3]) -> Result<FluidState, Self::Error> {
                Ok(self.0)
            }
            fn sturdy_down(&mut self, _: [i32; 3]) -> Result<bool, Self::Error> {
                Ok(false)
            }
        }
        let a = FluidState::new(FluidKind::Mod(oil("shape:a", "shape:flowing_a")), 8, false);
        let b = FluidState::new(FluidKind::Mod(oil("shape:b", "shape:flowing_b")), 8, false);
        let water = FluidState::new(FluidKind::Water, 8, false);
        for order in [[a, water, b], [water, b, a], [b, a, water]] {
            let mut cache = crate::fluid_shape::FluidShapeCache::default();
            for state in order {
                let above = if state == a { a } else { FluidState::EMPTY };
                let expected = if state == a {
                    1.0
                } else {
                    f64::from(8.0_f32 / 9.0)
                };
                let shape = cache
                    .shape(&mut Above(above), state, BlockPos::new(0, 0, 0))
                    .unwrap();
                assert_eq!(
                    shape.bounds().unwrap().max(sunrise_core::geometry::Axis::Y),
                    expected
                );
            }
        }
    }

    fn block(name: &str, level: u8) -> BlockState {
        BlockState {
            name: name.into(),
            properties: [("level".to_string(), level.to_string())].into(),
        }
    }

    #[test]
    fn a_mod_fluids_block_states_read_as_vanilla_liquids_do() {
        let fluid = oil("test:oil", "test:flowing_oil");
        let source = FluidState::from_block(&block("test:oil", 0)).unwrap();
        assert_eq!(source.kind(), FluidKind::Mod(fluid));
        assert!(source.is_source());
        let flowing = FluidState::from_block(&block("test:oil", 3)).unwrap();
        assert_eq!(flowing.kind(), FluidKind::ModFlowing(fluid));
        assert_eq!((flowing.amount(), flowing.falling()), (5, false));
        let falling = FluidState::from_block(&block("test:oil", 8)).unwrap();
        assert_eq!((falling.amount(), falling.falling()), (8, true));
        assert_eq!(
            FluidState::from_block(&block("test:other", 0)).unwrap(),
            FluidState::EMPTY
        );
    }

    #[test]
    fn a_mod_fluid_is_its_own_family_and_in_no_vanilla_tag() {
        let a = oil("test:a", "test:flowing_a");
        let b = oil("test:b", "test:flowing_b");
        assert!(FluidKind::Mod(a).same_family(FluidKind::ModFlowing(a)));
        assert!(!FluidKind::Mod(a).same_family(FluidKind::Mod(b)));
        assert!(!FluidKind::Mod(a).same_family(FluidKind::Water));
        assert!(!FluidKind::Water.same_family(FluidKind::ModFlowing(a)));
        assert_eq!(FluidKind::Mod(a).mask(), 0);
    }

    #[test]
    fn names_and_tick_ids_round_trip_and_vanilla_keeps_its_registry_ids() {
        for (id, kind) in FluidKind::ALL.into_iter().enumerate() {
            assert_eq!(kind.tick_id(), id as u32);
            assert_eq!(kind.vanilla_index(), Some(id as u8));
            assert_eq!(kind.mask(), 1 << id);
            assert_eq!(FluidKind::from_tick_id(id as u32), Some(kind));
        }
        let fluid = oil("test:round", "test:flowing_round");
        for kind in [FluidKind::Mod(fluid), FluidKind::ModFlowing(fluid)] {
            assert_eq!(FluidKind::from_name(kind.name()), Some(kind));
            assert_eq!(FluidKind::from_tick_id(kind.tick_id()), Some(kind));
            assert_eq!(kind.vanilla_index(), None);
        }
        assert_eq!(FluidKind::from_tick_id(u32::MAX), None);
        assert_eq!(FluidKind::from_name("test:unregistered"), None);
    }

    #[test]
    fn registering_an_id_again_keeps_its_number_and_a_saved_state_decodes_by_name() {
        let first = oil("test:again", "test:flowing_again");
        assert_eq!(oil("test:again", "test:flowing_again"), first);
        let state = FluidState::new(FluidKind::ModFlowing(first), 3, false);
        let json = state.to_json().unwrap();
        assert!(json.contains("test:flowing_again"));
        assert_eq!(FluidState::from_json(&json).unwrap(), state);
        let bytes = postcard::to_allocvec(&FluidKind::Mod(first)).unwrap();
        assert_eq!(
            postcard::from_bytes::<FluidKind>(&bytes).unwrap(),
            FluidKind::Mod(first)
        );
    }
}
