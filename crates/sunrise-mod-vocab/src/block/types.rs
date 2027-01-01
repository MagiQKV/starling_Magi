// Types that lived in the API root before the domain split.
use crate::*;

/// A block requested once through [`Registrar::block_key`](BlocksRegistrar::block_key). Its load-owned slot survives reload.
// no wire: decoding validates the u32 slot with BlockKey::from_slot on the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its field is private, so only registration creates a key
pub struct BlockKey(pub(crate) u32);

impl BlockKey {
    /// Whether this block is in `tag` (`BlockState::is(TagKey)`), over `tags`'s current
    /// authoritative snapshot. An unknown tag is `Some(false)`; unavailable tags or mappings
    /// return `None`.
    pub fn is_in_tag(self, tags: &dyn Tags, tag: TagKey<BlockKey>) -> Option<bool> {
        tags.block_in_tag(self, tag)
    }
}

/// A block entity type requested at registration. Its slot remains stable for the process.
// no wire: decoding validates the u32 slot with BlockEntityTypeKey::from_slot on the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: only the load-owned table creates keys
pub struct BlockEntityTypeKey(pub(crate) u32);

/// What an explosion does to blocks (`Explosion.BlockInteraction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub enum BlockInteraction {
    /// Blocks are left alone.
    Keep,
    /// Blocks are destroyed and drop everything.
    Destroy,
    /// Blocks are destroyed and their drops may decay.
    DestroyWithDecay,
    /// A wind burst: it pushes, and triggers doors, buttons, bells and the like.
    TriggerBlock,
}

/// A depth-tested outline of the client's block selection shape.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub struct BlockRim {
    /// The block whose outline is drawn.
    pub pos: [i32; 3],
    /// The outline colour as `0xAARRGGBB`.
    pub argb: u32,
    /// The line width in pixels.
    pub width: f32,
}

impl BlockRim {
    /// An outline of the block at `pos` in `argb`, `width` pixels wide.
    pub const fn new(pos: [i32; 3], argb: u32, width: f32) -> Self {
        Self { pos, argb, width }
    }
}

/// Supported vanilla `Block.UPDATE_*` flags for a level block write.
// no wire: encodes the unsigned u32 bits() projection of the internal i32 flag word, preserving unknown bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct BlockUpdateFlags(pub(crate) i32);

impl BlockUpdateFlags {
    /// No update flags.
    pub const NONE: Self = Self(0);
    /// Notify neighboring blocks.
    pub const NEIGHBORS: Self = Self(1);
    /// Send the block update to clients.
    pub const CLIENTS: Self = Self(2);
    /// Suppress the client-side block update notification.
    pub const INVISIBLE: Self = Self(4);
    /// Skip neighbor shape updates.
    pub const KNOWN_SHAPE: Self = Self(16);
    /// Suppress drops caused by neighbor shape updates.
    pub const SUPPRESS_DROPS: Self = Self(32);
    /// The replacement is caused by a piston.
    pub const MOVE_BY_PISTON: Self = Self(64);
    /// Skip wire shape updates.
    pub const SKIP_SHAPE_UPDATE_ON_WIRE: Self = Self(128);
    /// Skip the removed block entity's side effects, including container spills.
    pub const SKIP_BLOCK_ENTITY_SIDE_EFFECTS: Self = Self(256);
    /// Skip the new block's on-place behavior.
    pub const SKIP_ON_PLACE: Self = Self(512);

    /// Returns whether all the requested flags are set.
    pub const fn contains(self, flags: Self) -> bool {
        self.0 & flags.0 == flags.0
    }

    // hidden: game-side conversion of the applied engine flag word, not part of the mod surface
    #[doc(hidden)]
    pub const fn from_bits_retain(bits: i32) -> Self {
        Self(bits)
    }

    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn bits(self) -> i32 {
        self.0
    }
}

impl std::ops::BitOr for BlockUpdateFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// The empty-context block shape requested from a level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub enum BlockShapeKind {
    /// Selection outline (`BlockState.getShape`).
    Outline,
    /// Collision shape (`BlockState.getCollisionShape`).
    Collision,
    /// Visual shape (`BlockState.getVisualShape`), the one `ClipBlock::Visual` rays stop on:
    /// the collision shape except for the blocks vanilla overrides (see `ClipBlock::Visual`).
    Visual,
}

/// A block face for a level support query.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, sunrise_mod_api_macros::Wire)]
pub enum BlockFace {
    /// Facing down (-y).
    Down,
    /// Facing up (+y).
    Up,
    /// Facing north (-z).
    North,
    /// Facing south (+z).
    South,
    /// Facing west (-x).
    West,
    /// Facing east (+x).
    East,
}

/// The support area tested on a block face.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, sunrise_mod_api_macros::Wire)]
pub enum SupportType {
    /// Full.
    Full,
    /// Center.
    Center,
    /// Rigid.
    Rigid,
}

/// One block entity in an open level, identified by its lifecycle generation.
/// Removal, replacement or chunk reload invalidates the handle, even at the same
/// position. In-place data edits and temporary tick take/put preserve identity.
/// Stale handles read as `None` (except `level()`, which returns captured identity); Result-returning methods report `Stale`.
#[derive(sunrise_mod_api_macros::Wire, Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct BlockEntityRef {
    pub(crate) level: LevelRef,
    pub(crate) position: [i32; 3],
    pub(crate) generation: u64,
}

impl BlockEntityRef {
    /// Captured level identity for this handle (returned even after removal; use `position(host)` to test liveness).
    pub fn level(self) -> LevelRef {
        self.level
    }
}

/// Why a block-entity operation could not resolve its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub enum BlockEntityError {
    /// The entity was removed, replaced, unloaded or belongs to another level epoch.
    Stale,
}

impl NoBackend for BlockEntityError {
    fn no_backend() -> Self {
        Self::Stale
    }
}

/// Why a contents watch could not be registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, sunrise_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum ContentsWatchError {
    /// The observer is no longer live or its level cannot be written here.
    Stale,
    /// No BlockPart on this observer subscribes to contents_changed.
    NotSubscribed,
}

impl NoBackend for ContentsWatchError {
    fn no_backend() -> Self {
        Self::Stale
    }
}

/// An effect a fake player's action is stopped from starting. Kinds may be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub enum FakeEffect {
    /// A menu or screen: a container, a station, a sign's editor.
    Menu,
    /// Sleeping in a bed.
    Sleep,
    /// Riding an entity or a vehicle.
    Ride,
    /// Going to another dimension.
    ChangeDimension,
}

/// Where a block use clicked, as vanilla's `BlockHitResult` says it. Fields
/// may be added: build one with [`BlockHit::new`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub struct BlockHit {
    /// The point clicked, in world coordinates (`getLocation`).
    pub point: [f64; 3],
    /// The face clicked, `[0, 1, 0]` for the top (`getDirection`).
    pub face: [i32; 3],
    /// The ray started inside the block's shape (`isInside`).
    pub inside: bool,
}

impl BlockHit {
    /// New.
    pub const fn new(point: [f64; 3], face: [i32; 3], inside: bool) -> Self {
        Self {
            point,
            face,
            inside,
        }
    }
}

/// The look a block presents to its neighbours' connected textures
/// (`LevelRef::set_appearance`): NeoForge's `BlockState.getAppearance` answer, published as data.
#[derive(sunrise_mod_api_macros::Wire, Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: the presented state and the sides it is presented toward are the whole value
pub struct Appearance {
    /// The state a connected texture reads in place of the block's own.
    pub state: BlockState,
    /// The sides it is presented toward, one bit per `Direction` ordinal (down 0, up 1, north 2,
    /// south 3, west 4, east 5). A neighbour sees it only when a side of this block that faces the
    /// neighbour is in the mask; an empty mask presents nothing.
    pub faces: u8,
}

impl Appearance {
    /// New.
    pub fn new(state: BlockState, faces: u8) -> Self {
        Self { state, faces }
    }
}

/// The result of previewing a tool's block transformation. Applying it is a separate action.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub struct BlockTransformPreview {
    /// The resulting block state.
    pub state: BlockState,
    /// Sound played by the action.
    pub sound: String,
    /// Optional loot table generated by the action.
    pub loot: Option<String>,
    /// Durability cost of the action.
    pub durability: u32,
    /// Particle or level-event identifier.
    pub particle: String,
}

impl BlockTransformPreview {
    /// Construct a transformation result from the engine's decision.
    pub fn new(
        state: BlockState,
        sound: String,
        loot: Option<String>,
        durability: u32,
        particle: String,
    ) -> Self {
        Self {
            state,
            sound,
            loot,
            durability,
            particle,
        }
    }
}

/// What used bone meal on a block (`BonemealSource`), for `bonemeal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub enum BonemealSource {
    /// Bone meal used through `BoneMealItem.growCrop`: by a player, a
    /// dispenser or a villager.
    Interaction,
    /// A mob growing the block itself.
    Mob,
}

/// One block a placement writes (`entity_place`'s `Placement::Multi`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub struct BlockPlacement {
    /// Where the block goes.
    pub pos: BlockPos,
    /// The state it is placed in.
    pub state: BlockState,
}

impl BlockPlacement {
    /// Create a placement for the game.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn new(pos: BlockPos, state: BlockState) -> Self {
        Self { pos, state }
    }
}

/// What an `entity_place` writes: one block, or the blocks of a multi-block
/// placement (`EntityMultiPlaceEvent`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub enum Placement {
    /// The placed block alone.
    Single,
    /// Every block the placement writes, the primary block first: a bed's
    /// foot and head, a door's halves, a tall plant's two halves.
    Multi(Vec<BlockPlacement>),
}

// no wire: borrowed call-scoped view; transport uses owned snapshots rather than serializing references.
/// A player's right click on a block, shared by the block's use behaviours
/// and `right_click_block` (`PlayerInteractEvent.RightClickBlock`). The
/// event hears it once per hand on the clicking client and on the server.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct BlockClick<'a> {
    /// The side running the click (`getSide`).
    pub side: LogicalSide,
    /// The clicking player's level (`getLevel`).
    pub dimension: LevelDimension,
    /// The block clicked (`getPos`).
    pub pos: [i32; 3],
    /// Where it was clicked (`getHitVec`); `hit.face` is `getFace`.
    pub hit: BlockHit,
    /// The hand clicking (`getHand`) and what it holds (`getItemStack`).
    pub hand: Hand,
    /// The stack.
    pub stack: Option<&'a ItemStack>,
    /// The clicking player's UUID and entity id (`getEntity`).
    pub player: u128,
    /// The player entity id.
    pub player_entity_id: i32,
}

/// The server's staged writes during a step-on Part call.
// hidden: the generated dispatch passes this buffer from the engine, never the Part.
#[doc(hidden)]
// no wire: the engine owns this call-local staging buffer; Parts only borrow it.
#[non_exhaustive]
#[derive(Clone, Default)]
pub struct StepOnWrites {
    server: bool,
    block: Vec<LandingWrite>,
    entity: Vec<EntityWrite>,
}

impl StepOnWrites {
    // hidden: only the engine chooses to lend server write access.
    #[doc(hidden)]
    pub fn server() -> Self {
        Self {
            server: true,
            ..Self::default()
        }
    }
}

impl StepOnEvent<'_> {
    // hidden: the game validates and drains one Part's outputs before invoking the next.
    #[doc(hidden)]
    pub fn __take_writes(&mut self) -> (Vec<LandingWrite>, Vec<EntityWrite>) {
        (
            std::mem::take(&mut self.writes.block),
            std::mem::take(&mut self.writes.entity),
        )
    }

    /// Queue a write to the contacted block. Returns false on the client.
    pub fn request(&mut self, write: LandingWrite) -> bool {
        if !self.writes.server {
            return false;
        }
        self.writes.block.push(write);
        true
    }

    /// Queue a write to the stepping entity, before inside-block effects.
    /// Returns false on the client. As with `entity_inside`, the body applies
    /// the writes it supports, in request order. Boats and minecarts take
    /// hurt from this contact only (#4177); armor stands and projectiles
    /// ignore contact hurt.
    pub fn write_entity(&mut self, write: EntityWrite) -> bool {
        if !self.writes.server {
            return false;
        }
        self.writes.entity.push(write);
        true
    }
}

impl FallOnEvent<'_> {
    /// Ask for a write at the block the entity landed on. It is applied once the entity's
    /// batch has ticked, in the order asked, if the block is still the state it landed on.
    pub fn request(&mut self, write: LandingWrite) {
        self.writes.push(write);
    }
}

/// Which client synchronization route supplied a block entity's data.
// exhaustive: the protocol supplies block entity tags through these two routes
#[derive(Clone, Copy, Debug, PartialEq, Eq, sunrise_mod_api_macros::Wire)]
pub enum BlockEntityDataSource {
    /// Initial synchronization in a chunk packet; empty tags send no notice.
    Chunk,
    /// A later block entity data packet; even an empty compound sends a notice.
    UpdatePacket,
}

impl EntityInsideEvent<'_> {
    /// Queue one of the five inside-block effect types (`InsideBlockEffectApplier.apply`).
    /// It applies to the swept entity inside its own tick, once per step, in the
    /// collector's step and type order.
    pub fn apply(&mut self, effect: InsideEffect) {
        self.effects.apply(effect);
    }
    /// Queue a callback that runs just before `effect` in the flush order
    /// (`InsideBlockEffectApplier.runBefore`), lent an [`InsideEntityView`] over the
    /// swept entity and its live level.
    pub fn run_before(
        &mut self,
        effect: InsideEffect,
        callback: impl FnMut(&mut InsideEntityView<'_>) + 'static,
    ) {
        self.effects.run_before(effect, callback);
    }
    /// Queue a callback that runs just after `effect` in the flush order
    /// (`InsideBlockEffectApplier.runAfter`), lent an [`InsideEntityView`] over the
    /// swept entity and its live level.
    pub fn run_after(
        &mut self,
        effect: InsideEffect,
        callback: impl FnMut(&mut InsideEntityView<'_>) + 'static,
    ) {
        self.effects.run_after(effect, callback);
    }
}

/// Context for a player tuning a note block.
#[derive(Clone, Copy, Debug)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: local hook context for note block tuning.
pub struct NoteBlockChange {
    /// The level the note block is in.
    pub dimension: LevelDimension,
    /// The note block's position.
    pub pos: BlockPos,
    /// The block's instrument before tuning.
    pub instrument: NoteInstrument,
    /// The note before tuning, in the range 0 through 24.
    pub old_note: i32,
}

/// A note block's instrument (`NoteBlockInstrument`), for `note_block_play`,
/// in the `instrument` property's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub enum NoteInstrument {
    /// The harp, over most blocks.
    Harp,
    /// The bass drum, over stone.
    Basedrum,
    /// The snare drum, over sand and gravel.
    Snare,
    /// The clicks, over glass.
    Hat,
    /// The double bass, over wood.
    Bass,
    /// The flute, over clay.
    Flute,
    /// The bell, over a gold block.
    Bell,
    /// The guitar, over wool.
    Guitar,
    /// The chime, over packed ice.
    Chime,
    /// The xylophone, over a bone block.
    Xylophone,
    /// The iron xylophone, over an iron block.
    IronXylophone,
    /// The cow bell, over soul sand.
    CowBell,
    /// The didgeridoo, over a pumpkin.
    Didgeridoo,
    /// The bit, over an emerald block.
    Bit,
    /// The banjo, over hay.
    Banjo,
    /// The pling, over glowstone.
    Pling,
    /// The trumpet, over a copper block.
    Trumpet,
    /// The trumpet, over an exposed copper block.
    TrumpetExposed,
    /// The trumpet, over an oxidized copper block.
    TrumpetOxidized,
    /// The trumpet, over a weathered copper block.
    TrumpetWeathered,
    /// A zombie's sound, over a zombie head.
    Zombie,
    /// A skeleton's sound, over a skeleton skull.
    Skeleton,
    /// A creeper's sound, over a creeper head.
    Creeper,
    /// The ender dragon's sound, over a dragon head.
    Dragon,
    /// A wither skeleton's sound, over its skull.
    WitherSkeleton,
    /// A piglin's sound, over a piglin head.
    Piglin,
    /// The sound set by a player head's own note block sound.
    CustomHead,
}

impl NoteInstrument {
    /// Every instrument, in the `instrument` property's order.
    pub const ALL: [Self; 27] = {
        use NoteInstrument::*;
        [
            Harp,
            Basedrum,
            Snare,
            Hat,
            Bass,
            Flute,
            Bell,
            Guitar,
            Chime,
            Xylophone,
            IronXylophone,
            CowBell,
            Didgeridoo,
            Bit,
            Banjo,
            Pling,
            Trumpet,
            TrumpetExposed,
            TrumpetOxidized,
            TrumpetWeathered,
            Zombie,
            Skeleton,
            Creeper,
            Dragon,
            WitherSkeleton,
            Piglin,
            CustomHead,
        ]
    };
    /// The `instrument` property's value (`harp`, `cow_bell`).
    pub fn name(self) -> &'static str {
        match self {
            Self::Harp => "harp",
            Self::Basedrum => "basedrum",
            Self::Snare => "snare",
            Self::Hat => "hat",
            Self::Bass => "bass",
            Self::Flute => "flute",
            Self::Bell => "bell",
            Self::Guitar => "guitar",
            Self::Chime => "chime",
            Self::Xylophone => "xylophone",
            Self::IronXylophone => "iron_xylophone",
            Self::CowBell => "cow_bell",
            Self::Didgeridoo => "didgeridoo",
            Self::Bit => "bit",
            Self::Banjo => "banjo",
            Self::Pling => "pling",
            Self::Trumpet => "trumpet",
            Self::TrumpetExposed => "trumpet_exposed",
            Self::TrumpetOxidized => "trumpet_oxidized",
            Self::TrumpetWeathered => "trumpet_weathered",
            Self::Zombie => "zombie",
            Self::Skeleton => "skeleton",
            Self::Creeper => "creeper",
            Self::Dragon => "dragon",
            Self::WitherSkeleton => "wither_skeleton",
            Self::Piglin => "piglin",
            Self::CustomHead => "custom_head",
        }
    }
}
