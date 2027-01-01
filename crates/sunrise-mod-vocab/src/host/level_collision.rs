//! The `level_collision` area: block shapes, collision and rays through them. Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;
/// The handles' reads of the `level_collision` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[sunrise_mod_api_macros::host_area]
pub trait LevelCollisionBackend {
    /// Side: both.
    /// Visit the block's empty-context collision shape (`BlockState.getCollisionShape`,
    /// `VoxelShape.forAllBoxes`). Each box is block-local
    /// `[min_x, min_y, min_z, max_x, max_y, max_z]`. Returning `Break(())` stops the
    /// walk and is returned to the caller. No chunk is loaded and an unloaded block
    /// or unavailable shape yields no boxes. Works in resident server levels and
    /// the client's current and viewed levels.
    fn level_visit_block_collision(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        visit: &mut dyn FnMut([f64; 6]) -> core::ops::ControlFlow<()>,
    ) -> Result<core::ops::ControlFlow<()>, LevelReadError>;
    /// Side: both.
    /// `BlockGetter.getBlockFloorHeight` with the normal collision shapes and an empty
    /// entity context. The result is relative to the block: negative infinity means no floor.
    /// None for a stale level, an unloaded column or a position outside build height.
    /// Reads parked server levels and the current client level without loading chunks.
    fn level_block_floor_height(&self, level: LevelRef, pos: [i32; 3]) -> Option<f64>;
    /// Side: both.
    /// Visit the supplied state's block-local outline, collision or visual boxes at `pos`,
    /// with an empty context (`BlockState.getShape` / `getCollisionShape` /
    /// `getVisualShape`). The state need not be the block stored there; level-dependent
    /// shapes still read the real level. Pass `block_state(host, pos)` to query the
    /// state at that position. Interaction, occlusion and support shapes are not exposed. Reads open server levels and the current client level.
    /// Returns None for an unknown state, a stale handle or an unavailable level.
    /// Collision errors return no boxes.
    /// A visitor break ends the walk immediately.
    fn level_visit_block_shape(
        &self,
        level: LevelRef,
        state: BlockState,
        pos: [i32; 3],
        kind: BlockShapeKind,
        visit: &mut dyn FnMut([f64; 6]) -> core::ops::ControlFlow<()>,
    ) -> Option<core::ops::ControlFlow<()>>;
    /// Side: both.
    /// Visit the collision boxes (`BlockState.getCollisionShape(level, pos, context)`) a proposed
    /// `state` would have at `pos`, block-local `[min_x, min_y, min_z, max_x, max_y, max_z]`.
    /// The state need not be the block stored there; nothing is placed. `context` is as for
    /// [`LevelRef::clip`]: an entity's shape for scaffolding, powder snow or a mod's
    /// `BlockPart::collision_shape`, or the empty context. Level-dependent shapes read the real
    /// level and the block entity now at `pos`.
    ///
    /// `Ok` with no visit means the shape is empty (passable); a shape that cannot be answered
    /// is always an error: `Err(Stale)` for a stale level or entity handle, `Err(Unavailable)`
    /// for an unknown state, an unloaded or out-of-height `pos`, a level this side cannot read,
    /// an entity that is live but not in `level` (a player counts by the level it is in), or a
    /// shape the collision engine cannot evaluate. The entity's facts come from its own level.
    /// Loads no chunk. Reads open server
    /// levels, the client's current level and its viewed levels. A visitor break ends the walk.
    fn level_visit_state_collision(
        &self,
        level: LevelRef,
        state: BlockState,
        pos: [i32; 3],
        context: CollisionContext,
        visit: &mut dyn FnMut([f64; 6]) -> core::ops::ControlFlow<()>,
    ) -> Result<core::ops::ControlFlow<()>, LevelReadError>;
    /// Side: both.
    /// `BlockState.isSuffocating(level, pos)` of the supplied `state` at `pos`: the block's own
    /// predicate (`BlockBehaviour.Properties.isSuffocating`) as the level's suffocation rules
    /// bind it, with the level read where the predicate reads it: on the server the open
    /// world's rules, its data packs' `#minecraft:causes_suffocation` included; on the client
    /// the game's built-in rules until the client receives the world's tables
    /// (#6597). The arguments come in `visit_block_shape`'s order,
    /// state then position. The state need not be the block stored there, so a camouflaged
    /// block can ask about the state it shows. A shulker box (`Blocks.shulkerBox`'s predicate)
    /// suffocates unless a `ShulkerBoxBlockEntity` at `pos` is not closed (opening, open or
    /// closing); a block whose collision shape a block entity publishes or a declared offset
    /// moves is tested with its shape at `pos`. A predicate that ignores the level answers as
    /// `BlockStates::is_suffocating`, which reads the same rules. Reads open
    /// server levels (active or parked) and the client's current level; never loads chunks.
    /// None for an unknown state, a stale handle or an unavailable level, an unloaded or
    /// out-of-height `pos`, and collision data that cannot answer (a collision query error, as
    /// `visit_block_shape` returns no boxes for one).
    fn level_state_is_suffocating(
        &self,
        level: LevelRef,
        state: BlockState,
        pos: [i32; 3],
    ) -> Option<bool>;
    /// Side: both.
    /// Clip a ray from `from` to `to` against collider, outline or visual shapes
    /// (`ClipContext.Block.COLLIDER`, `OUTLINE`, `VISUAL`) and fluids (`BlockGetter.clip` /
    /// `BlockGetter.clipWithInteractionOverride`, not `CollisionGetter.clipIncludingBorder`).
    /// `fluids` selects which fluid states stop the ray (`ClipFluid`), using
    /// `FluidState.getShape` with neighbour-dependent height; in each cell, block and fluid hits
    /// compare squared distance at the actual hit point and the block wins a tie. No traversal
    /// cell cap or length limit is applied.
    ///
    /// `context` is the collision context block shapes answer to: `CollisionContext::Empty` is
    /// `CollisionContext.empty()`, `CollisionContext::Entity(entity)` is
    /// `CollisionContext.of(entity)`, so scaffolding, powder snow and a mod's
    /// `BlockPart::collision_shape` answer for that entity. Collider mode reads dynamic collision
    /// shapes too (bamboo, shulker boxes, moving pistons, published block-entity shapes).
    ///
    /// Reads the named resident world and loads nothing. Cells above or below build height read
    /// as air (`BlockGetter.getBlockState`). A cell in a column that is not loaded stops the
    /// ray at once with [`ClipOutcome::Unloaded`], naming that cell: it is neither a miss nor
    /// air. This holds on a client (including a viewed level from `host.level`) and on a
    /// server (including a parked level). Collider mode uses the full collision registry;
    /// visual mode reads `BlockState.getVisualShape` (see `ClipBlock::Visual`): a block that
    /// keeps vanilla's default clips as in collider mode, a block whose visual shape is its
    /// outline as in outline mode.
    ///
    /// `Err(ClipError::NonFiniteRay)` when an endpoint is NaN or infinite.
    /// `Err(ClipError::StaleLevel)` for a stale or unreadable level or a stale entity in
    /// `context`, and for a ray that reaches
    /// a shape the level cannot answer (outline mode on a block with dynamic outline geometry
    /// and no outline implementation, or a shape query error): no miss is invented for it.
    fn level_clip(
        &self,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        blocks: ClipBlock,
        fluids: ClipFluid,
        context: CollisionContext,
    ) -> Result<ClipOutcome, ClipError>;
    /// Side: both.
    /// `BlockState.isFaceSturdy` in an open server level or the current client level,
    /// including shapes published by local block entities. None for stale or unavailable
    /// levels, unloaded or out-of-height blocks, or a shape query error. Never loads chunks.
    fn level_block_face_sturdy(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        face: BlockFace,
        support: SupportType,
    ) -> Option<bool>;
    /// Side: both.
    /// Visit intersecting block collision shapes in `CollisionGetter.getBlockCollisions`
    /// order, with an empty collision context, without entities or the world border.
    /// `aabb` is `[min_x, min_y, min_z, max_x, max_y, max_z]`. Each borrowed shape is
    /// in world coordinates and is not clipped to `aabb`. Clone it only if it must outlive
    /// the callback.
    ///
    /// Reads the named world, including a parked server level or a viewed client level.
    /// Skips missing chunks without loading them. `Some(Continue(()))` means the scan
    /// finished, including when empty; `Some(Break(()))` stops at the visitor's first
    /// break with no further reads. `None` means invalid bounds (including ones outside
    /// vanilla `Cursor3D`'s positive signed-int domain), unavailable world access (such as
    /// a stale handle), or a query error. On a query error, earlier visits stand.
    fn level_visit_block_collisions(
        &self,
        level: LevelRef,
        aabb: [f64; 6],
        visit: &mut dyn FnMut(&VoxelShape) -> std::ops::ControlFlow<()>,
    ) -> Option<std::ops::ControlFlow<()>>;
    /// Side: server.
    /// Whether nothing solid lies on the segment `from`..`to`: delegates to
    /// [`LevelRef::clip`] with `ClipBlock::Collider`, `ClipFluid::None` and
    /// `CollisionContext::Empty`: true for `ClipOutcome::Miss`, false for a hit. This
    /// two-position empty-context query has no 128-block entity distance check (unlike
    /// `LivingEntity.hasLineOfSight(Entity)`). Fluids, entities and the world border do not
    /// block it; out-of-height cells read as air. Returns `None` when `clip` returns an error
    /// or `ClipOutcome::Unloaded`: an unloaded column is not an answer either way.
    fn level_line_of_sight(&self, level: LevelRef, from: [f64; 3], to: [f64; 3]) -> Option<bool>;
    /// Side: both.
    /// Whether the block collision walk finds a shape for `aabb` (`[min_x, min_y, min_z,
    /// max_x, max_y, max_z]`): `CollisionGetter.noBlockCollision(null, aabb)`, negated.
    /// Like [`LevelRef::visit_block_collisions`], it skips missing chunks, ignores entities
    /// and the world border, and returns `None` for unavailable levels, invalid bounds or
    /// query errors. Stops at the first hit without lending or collecting geometry.
    fn level_has_collisions(&self, level: LevelRef, aabb: [f64; 6]) -> Option<bool>;
    /// Side: server.
    /// Whether no entity that blocks building is in `state`'s collision shape at `pos`:
    /// `CollisionGetter.isUnobstructed(state, pos, CollisionContext.empty())`, which is
    /// `EntityGetter.isUnobstructed(null, shape)` over `state.getCollisionShape(level, pos,
    /// context).move(pos)`. It is the empty-context form of the test `BlockItem.canPlace` makes
    /// with `CollisionContext.placementContext(player)`: no player context is exposed, so a shape
    /// that depends on the entity context is its empty-context shape. The state need not be the
    /// block stored there. An entity counts when it is alive, not a
    /// spectator and `Entity.blocksBuilding` (players, mobs, minecarts, boats, armor stands that
    /// are not markers, end crystals, primed TNT, falling blocks that landed from a fall), and
    /// when its bounding box overlaps the shape itself, not merely the shape's bounds. A state
    /// with an empty collision shape is always unobstructed. No entity is excepted, as with
    /// `null`. Reads open server levels, active or parked, and loads nothing.
    /// `Err(Stale)` for a stale handle, `Err(Unavailable)` on a client, when the level cannot be
    /// read or when the state's collision shape cannot be evaluated.
    fn level_is_unobstructed(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
    ) -> Result<bool, LevelReadError>;
}
