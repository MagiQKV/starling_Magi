//! Common boat physics, fluid/status queries, placement clip, and collision helpers shared by server and client.
use super::collision_source::Mover;
use std::{f32::consts::PI, io, sync::Arc};
use sunrise_core::nbt::Tag;
use sunrise_core::{
    geometry::{Aabb, ShapeOp, Vec3, VoxelShape},
    position::BlockPos,
    random::RandomSource,
};
use sunrise_items::{blocks::Fluid, items::ItemStack};
use sunrise_level::collisions::{EntityCollisions, SceneCollisions, no_collision_with_context};
use sunrise_sim::mobs::{
    leash::{Holder, Pending},
    riders,
};
use sunrise_sim::{
    entity_rules::EntityRules,
    motion::{BubbleColumn, bubble_column_at},
    store::{base::EntityBase, key::EntityKey},
};
use sunrise_world::{
    collision_context::CollisionContext,
    linear_interpolation::LinearInterpolation,
    registry::BlockStateId,
    stepped_interpolation::PosRot,
    world_ray::{RayBlockMode, RayFluidMode, RayWorld, clip_world},
};

pub(in crate::game) struct OutlineFluidRay<'a, 'r, S: crate::game::SideGame<'r>>(
    pub(in crate::game) &'a S,
    pub std::marker::PhantomData<fn(&'r ()) -> &'r ()>,
    pub &'a crate::game::Turn<S::TurnSide>,
);

impl<'__carrier, S: crate::game::SideGame<'__carrier>> RayWorld
    for OutlineFluidRay<'_, '__carrier, S>
{
    type Error = io::Error;
    type Block = BlockStateId;
    type Fluid = Option<(f32, bool, Fluid)>;
    fn block_state(&mut self, p: BlockPos) -> io::Result<BlockStateId> {
        Ok(self.2.common.lv.world.block(p.x, p.y, p.z))
    }
    fn fluid_state(&mut self, p: BlockPos) -> io::Result<Self::Fluid> {
        Ok(self
            .0
            .fluid_height_of(&self.2.common, p.x, p.y, p.z, None)
            .map(|(h, source)| {
                (
                    h,
                    source,
                    self.0
                        .res
                        .facts()
                        .get(self.2.common.lv.world.block(p.x, p.y, p.z))
                        .fluid,
                )
            }))
    }
    fn block_shape(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
        _: RayBlockMode,
    ) -> io::Result<VoxelShape> {
        // LiquidBlock.getShape is empty. Waterlogged blocks retain their outline.
        if matches!(
            &*self.0.res.facts().get(state).name,
            "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column"
        ) {
            return Ok(VoxelShape::empty());
        }
        let mut shape = VoxelShape::empty();
        for b in self.0.outline_boxes(self.2, [p.x, p.y, p.z]) {
            let b: [f64; 6] = std::array::from_fn(|i| b[i] - f64::from([p.x, p.y, p.z][i % 3]));
            let part = VoxelShape::from_box(Aabb::new(
                Vec3::new(b[0], b[1], b[2]),
                Vec3::new(b[3], b[4], b[5]),
            ))
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
            shape = shape
                .join(&part, ShapeOp::OR)
                .map_err(|e| io::Error::other(format!("{e:?}")))?;
        }
        Ok(shape)
    }
    fn interaction_shape(&mut self, _: BlockStateId, _: BlockPos) -> io::Result<VoxelShape> {
        Ok(VoxelShape::empty())
    }
    fn fluid_is_source(&mut self, s: Self::Fluid) -> io::Result<bool> {
        Ok(s.is_some_and(|s| s.1))
    }
    fn fluid_is_empty(&mut self, s: Self::Fluid) -> io::Result<bool> {
        Ok(s.is_none())
    }
    fn fluid_is_water(&mut self, s: Self::Fluid) -> io::Result<bool> {
        Ok(s.is_some_and(|s| s.2 == Fluid::Water))
    }
    fn fluid_shape(&mut self, s: Self::Fluid, _: BlockPos) -> io::Result<VoxelShape> {
        match s {
            None => Ok(VoxelShape::empty()),
            Some((h, _, _)) => {
                VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, f64::from(h), 1.0)))
                    .map_err(|e| io::Error::other(format!("{e:?}")))
            }
        }
    }
}

impl crate::game::CommonGame<'_> {
    pub fn fluid_height(
        &self,
        lp: &crate::game::CommonTurn,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<(f32, bool)> {
        self.fluid_height_of(lp, x, y, z, Some(Fluid::Water))
    }
    /// `FluidState.getHeight` and whether it is a source, for `fluid` or,
    /// with `None`, any fluid (`ClipContext.Fluid.ANY`).
    pub fn fluid_height_of(
        &self,
        lp: &crate::game::CommonTurn,
        x: i32,
        y: i32,
        z: i32,
        fluid: Option<Fluid>,
    ) -> Option<(f32, bool)> {
        let f = self.res.facts().get(lp.lv.world.block(x, y, z));
        if f.fluid == Fluid::None || fluid.is_some_and(|want| f.fluid != want) {
            return None;
        }
        let above = self
            .res
            .facts()
            .get(lp.lv.world.block(x, y.wrapping_add(1), z));
        // FluidState.getHeight: 1 under the same fluid, else amount / 9.
        let height = if above.fluid == f.fluid {
            1.0
        } else {
            f32::from(f.fluid_level) / 9.0
        };
        Some((height, f.fluid_level == 8 && !f.fluid_falling))
    }

    /// `getWaterLevelAbove`: the top of the water column the hull is in.
    /// A float, as vanilla's: the block's y plus its water height in float.
    pub(in crate::game) fn water_level_above(
        &self,
        lp: &crate::game::CommonTurn,
        b: &Boat,
        pos: Vec3,
    ) -> f32 {
        let bb = b.bounds_at(pos);
        let (lo, hi) = (bb.min_position(), bb.max_position());
        let (y0, y1) = (hi.y.floor() as i32, hi.y.ceil() as i32);
        'rows: for y in y0..y1 {
            let mut height = 0.0f32;
            for x in lo.x.floor() as i32..hi.x.ceil() as i32 {
                for z in lo.z.floor() as i32..hi.z.ceil() as i32 {
                    if let Some((h, _)) = self.fluid_height(lp, x, y, z) {
                        height = height.max(h);
                    }
                    if height >= 1.0 {
                        continue 'rows;
                    }
                }
            }
            if height < 1.0 {
                return y as f32 + height;
            }
        }
        (i64::from(y1) + 1) as f32
    }

    /// `Entity::move`'s fall reset for an entity that keeps a fall and moves on
    /// by `moved` from `from`: a move of a block or more casts up to 8 blocks
    /// of it (`ClipContext.Block.FALLDAMAGE_RESETTING`, `ClipContext.Fluid.WATER`)
    /// and a hit resets the fall, before the move's own drop counts.
    pub fn vehicle_fall_reset(
        &self,
        lp: &crate::game::CommonTurn,
        fall: f64,
        from: Vec3,
        moved: Vec3,
    ) -> f64 {
        let length = moved.length_squared();
        if fall == 0.0 || length < 1.0 {
            return fall;
        }
        let reset = &self.res.motion().fall_reset;
        let fluids = &self.res.motion().fluids;
        let to = from.add_vector(moved.normalize().scale(length.sqrt().min(8.0)));
        let hit = sunrise_core::geometry::traverse_blocks(from, to, 1_000_000, |p| {
            // A tagged block clips as a full block, not its collider.
            let name = &self.res.facts().get(lp.lv.world.block(p.x, p.y, p.z)).name;
            if reset.contains(&**name) && VoxelShape::block().clip(from, to, p).is_some() {
                return Some(());
            }
            // The water's shape, through the shared fluid shape cache.
            sunrise_sim::entities::water_clip(&lp.lv.world, fluids, from, to, p).then_some(())
        });
        if matches!(hit, Ok(Some(()))) {
            0.0
        } else {
            fall
        }
    }

    /// `AbstractBoat.checkFallDamage` after a move that went `moved_y` (with
    /// `b` already where it landed): on the ground the fall resets; a move
    /// down over anything but water (the block under its `blockPosition`)
    /// adds to it.
    pub fn boat_fall(
        &self,
        lp: &crate::game::CommonTurn,
        b: &Boat,
        pos: Vec3,
        moved_y: f64,
    ) -> f64 {
        if b.ground.on_ground {
            return 0.0;
        }
        if moved_y < 0.0 {
            let below = self.res.facts().get(lp.lv.world.block(
                pos.x.floor() as i32,
                (pos.y.floor() as i32).wrapping_sub(1),
                pos.z.floor() as i32,
            ));
            if below.fluid != Fluid::Water {
                return b.fall_distance - f64::from(moved_y as f32);
            }
        }
        b.fall_distance
    }

    /// Refuse a removed tick target before carrying its body back into the column.
    pub fn store_boat_back(
        &mut self,
        lp: &mut crate::game::CommonTurn,
        key: EntityKey,
        id: u32,
        boat: Boat,
    ) -> bool {
        if lp
            .lv
            .persist
            .contains_removal(&crate::game::commands_common::Target::Boat(id))
        {
            return false;
        }
        lp.lv.bodies.boats.insert(key, boat);
        true
    }

    /// `BubbleColumnBlock.entityInside`: the bubble columns a boat at `pos` touches.
    pub fn boat_bubble_columns(
        &self,
        lp: &crate::game::CommonTurn,
        b: &Boat,
        pos: Vec3,
    ) -> Vec<BubbleColumn> {
        let b = b.bounds_at(pos).deflate(Vec3::new(
            f64::from(1.0e-5f32),
            f64::from(1.0e-5f32),
            f64::from(1.0e-5f32),
        ));
        let (lo, hi) = (b.min_position(), b.max_position());
        let mut columns = Vec::new();
        for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
            for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
                for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                    if let Some(column) = bubble_column_at(
                        &lp.lv.world,
                        self.pack.assets.registry,
                        self.res.facts(),
                        self.collision,
                        BlockPos::new(x, y, z),
                    ) {
                        columns.push(column);
                    }
                }
            }
        }
        columns
    }

    /// `AbstractBoat.onAboveBubbleColumn`: whether the splash comes up, 1 in 100 above water.
    pub fn boat_splash_roll(&mut self, lp: &mut crate::game::CommonTurn, key: EntityKey) -> bool {
        lp.lv
            .bodies
            .boats
            .get(key)
            .is_some_and(|b| !b.under_water())
            && lp
                .lv
                .world
                .random
                .get_mut()
                .next_int_bound(100)
                .unwrap_or(1)
                == 0
    }

    /// `Entity.makeStuckInBlock` from powder snow and cobweb cells a boat reaches into.
    pub fn boat_stuck_in_blocks(&self, lp: &crate::game::CommonTurn, b: &mut Boat, pos: Vec3) {
        let mut cells = Vec::new();
        if b.previous != pos {
            cells.extend(reached_cells(b.bounds_at(b.previous), |_| true));
        }
        for cell in reached_cells(b.bounds_at(pos), |_| true) {
            if !cells.contains(&cell) {
                cells.push(cell);
            }
        }
        for cell in cells {
            let name = &*self
                .res
                .facts()
                .get(lp.lv.world.block(cell[0], cell[1], cell[2]))
                .name;
            b.stuck = match name {
                "minecraft:powder_snow" => powder_snow_stuck(),
                "minecraft:cobweb" => sunrise_sim::falling_block::web_multiplier(),
                _ => continue,
            };
            b.fall_distance = 0.0;
        }
    }

    /// Whether the player's vehicle is a chest boat (`HasCustomInventoryScreen`).
    pub fn riding_chest_boat(&self, lp: &crate::game::CommonTurn, vehicle: EntityKey) -> bool {
        lp.lv.bodies.boats.get(vehicle).is_some_and(|b| b.chest)
    }
}

pub trait BoatsCommonGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// `AbstractInterpolationHandler.interpolate` for the boat this client
    /// drives: its own moves since the last step carry the target along (where
    /// the boat fits there), then `LinearInterpolationHandler.doInterpolate`
    /// takes a `1 / steps` share of the way.
    fn interpolate_driven_boat(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        id: u32,
        b: &mut Boat,
        pos: &mut Vec3,
    ) {
        let Some(mut l) = b.lerp.take() else {
            return;
        };
        let entity = PosRot {
            position: pos.components(),
            yaw: b.yaw,
            pitch: b.pitch,
        };
        let at = l.step(entity, |to| {
            self.boat_lerp_target_fits(lp, id, b, *pos, Vec3::new(to[0], to[1], to[2]))
        });
        if let Some(at) = at {
            *pos = Vec3::new(at.position[0], at.position[1], at.position[2]);
            // Entity.setRot
            b.yaw = at.yaw % 360.0;
            b.pitch = (at.pitch % 360.0).clamp(-90.0, 90.0);
        }
        if l.active() {
            b.lerp = Some(l);
        }
    }

    /// `AbstractInterpolationHandler.adjustInterpolationPosition`: check the
    /// shifted target against blocks, entities and the border at the boat's live pose.
    fn boat_lerp_target_fits(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        id: u32,
        boat: &Boat,
        pos: Vec3,
        target: Vec3,
    ) -> bool {
        let bounds = boat.bounds_at(target);
        let scene = SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.collision,
            subject: None,
        };
        let mut collisions =
            EntityCollisions::with_border(scene, lp.common.lv.border.geometry(), [pos.x, pos.z]);
        let e = sunrise_core::geometry::COLLISION_EPSILON;
        let boxes = self.entity_collisions(
            lp,
            Mover::Boat {
                id,
                area: bounds.inflate(Vec3::new(e, e, e)),
            },
        );
        collisions.entities = &boxes;
        no_collision_with_context(&mut collisions, bounds, CollisionContext::position(pos.y))
    }

    /// `Entity.recordMovement` for a both-side lid push: move an active
    /// interpolation target by the displacement, if the boat fits there.
    fn record_driven_boat_lid_movement(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        key: EntityKey,
        delta: Vec3,
    ) -> bool {
        let Some(base) = self.side_entity_base(lp, key) else {
            return false;
        };
        let (id, pos) = (base.id.get(), base.position());
        let Some(boat) = lp.common.lv.bodies.boats.get(key) else {
            return false;
        };
        let Some(mut lerp) = boat.lerp else {
            return false;
        };
        lerp.apply_predicted_movement(delta.components(), |to| {
            self.boat_lerp_target_fits(lp, id, boat, pos, Vec3::new(to[0], to[1], to[2]))
        });
        if let Some(boat) = lp.common.lv.bodies.boats.get_mut(key) {
            boat.lerp = Some(lerp);
        }
        true
    }

    fn tick_boat(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        key: EntityKey,
        b: &mut Boat,
        pos: &mut Vec3,
        vel: &mut Vec3,
        controlled: bool,
    ) {
        let id = self
            .side_entity_base(lp, key)
            .expect("a ticking boat keeps its store base")
            .id
            .get();
        b.previous = *pos;
        // Only the passes empty `movementThisTick`: a server boat keeps its driver's packet moves.
        if controlled {
            b.recorded_moves.clear();
        }
        b.previous_yaw = b.yaw;
        // Entity.commonTick: the client's interpolation, before the boat ticks.
        if controlled {
            let from = *pos;
            self.interpolate_driven_boat(lp, id, b, pos);
            // A step that crosses a section is filed where it happens, not folded into
            // the end-of-tick scan with the boat's own move.
            if from != *pos {
                self.entity_section_step(lp, id, [from.x, from.y, from.z], [pos.x, pos.y, pos.z]);
            }
        }
        // Entity.baseTick ends with Leashable.tickLeash, on a server only
        // (a ridden boat's lead ticks in `tick_boats`).
        if !controlled {
            self.side_tick_boat_leash(lp, id, b, *pos, vel);
        }
        let had_status = std::mem::replace(&mut b.status_known, true);
        b.old_status = b.status;
        let (mut water_level, mut land_friction) = (b.water_level, b.land_friction);
        let base = self
            .side_entity_base(lp, key)
            .expect("a ticking boat keeps its store base");
        b.status = self.boat_status(lp, b, base, *pos, &mut water_level, &mut land_friction);
        (b.water_level, b.land_friction) = (water_level, land_friction);
        b.tick_submersion();
        // `tick_boats_now` wears it off for the boats it ticks, before they burn.
        if controlled {
            b.wear_off_hurt();
        }
        // A remote client gets the controller from the passenger packet, even when
        // this window occupies the second seat. Local worlds derive it here.
        if !self.side_has_remote() {
            b.paddle_controller = controlled;
        }
        if !controlled {
            b.paddling = [false; 2];
            b.input = [false; 4];
        }
        // `Entity.baseTick`: the boat is immersed and pushed by the current it
        // sits in (`isPushedByFluid`), before `floatBoat` scales the velocity.
        // updateFluidInteraction: in water the fall resets.
        let fluid_bounds = b.bounds_at(*pos);
        let (water, _, _) = sunrise_sim::entities::update_entity_fluids(
            fluid_bounds,
            *pos,
            fluid_bounds.max_position().y,
            vel,
            &lp.common.lv.world,
            &self.res.motion().fluids,
            &self.loop_context,
        );
        if water > 0.0 {
            b.fall_distance = 0.0;
        }
        // floatBoat
        // `-getGravity()`: none with NoGravity.
        let mut vspeed = 0.0 - b.get_gravity();
        let mut buoyancy = 0.0;
        let inv_friction: f32;
        let obstacles = self.boat_move_obstacles(lp, id, b, *pos, *vel);
        let mut scene = SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.collision,
            subject: None,
        };
        if had_status
            && b.old_status == Status::InAir
            && b.status != Status::InAir
            && b.status != Status::OnLand
        {
            // getY(1.0): the top of its box.
            b.water_level = pos.y + HEIGHT;
            // getWaterLevelAbove() - getBbHeight(): a float subtraction.
            let target =
                f64::from(self.water_level_above(&lp.common, b, *pos) - HEIGHT as f32) + 0.101;
            let bounds = b.bounds_at(*pos);
            let moved = Aabb::new(
                Vec3::new(bounds.min_position().x, target, bounds.min_position().z),
                Vec3::new(
                    bounds.max_position().x,
                    target + HEIGHT,
                    bounds.max_position().z,
                ),
            );
            if scene.unobstructed(moved).unwrap_or(false) {
                pos.y = target;
                vel.y = 0.0;
            }
            b.status = Status::InWater;
        } else {
            match b.status {
                Status::InWater => {
                    buoyancy = (b.water_level - pos.y) / HEIGHT;
                    inv_friction = 0.9;
                }
                Status::UnderFlowingWater => {
                    vspeed = -7.0e-4;
                    inv_friction = 0.9;
                }
                Status::UnderWater => {
                    buoyancy = f64::from(0.01_f32);
                    inv_friction = 0.45;
                }
                Status::InAir => inv_friction = 0.9,
                Status::OnLand => {
                    inv_friction = b.land_friction;
                    if controlled {
                        b.land_friction /= 2.0;
                    }
                }
            }
            let f = f64::from(inv_friction);
            *vel = Vec3::new(vel.x * f, vel.y + vspeed, vel.z * f);
            b.delta_rotation *= inv_friction;
            if buoyancy > 0.0 {
                vel.y = (vel.y + buoyancy * (0.04 / 0.65)) * 0.75;
            }
        }
        // controlBoat
        if controlled {
            let [left, right, up, down] = b.input;
            let mut acceleration = 0.0f32;
            if left {
                b.delta_rotation -= 1.0;
            }
            if right {
                b.delta_rotation += 1.0;
            }
            if right != left && !up && !down {
                acceleration += 0.005;
            }
            b.yaw += b.delta_rotation;
            if up {
                acceleration += 0.04;
            }
            if down {
                acceleration -= 0.005;
            }
            // AbstractBoat.controlBoat: Mth's sine table, at the float angle.
            use sunrise_core::geometry::trig;
            vel.x += f64::from(trig::sin(f64::from(-b.yaw * trig::DEG_TO_RAD)) * acceleration);
            vel.z += f64::from(trig::cos(f64::from(b.yaw * trig::DEG_TO_RAD)) * acceleration);
            b.paddling = [right && !left || up, left && !right || up];
        }
        let mut scene = EntityCollisions {
            blocks: scene,
            entities: &obstacles,
            border: Some((lp.common.lv.border.geometry(), [pos.x, pos.z])),
        };
        let movement = b.take_movement(vel);
        let mut gate = sunrise_sim::move_gate::armed_with_controlled(
            &self.loop_context,
            id,
            || std::borrow::Cow::Owned(b.entity_type()),
            sunrise_world::entity_move::MoverType::SelfMovement,
            movement,
            controlled,
        );
        let movement = gate.delta();
        if let Ok(moved) = sunrise_sim::move_gate::entities_resolve(
            &mut gate,
            &mut scene,
            b.bounds_at(*pos),
            movement,
            0.0,
            b.ground.on_ground,
        ) {
            b.fall_distance = self.vehicle_fall_reset(&lp.common, b.fall_distance, *pos, moved);
            let from = *pos;
            *pos = Vec3::new(pos.x + moved.x, pos.y + moved.y, pos.z + moved.z);
            // Only a server's `applyEffectsFromBlocks` reads the moves.
            if self.is_logical_server() {
                b.record_move(from, movement, moved);
            }
            let side = game_side!(lp; self, self.side_game_side_fields(&lp.common, &lp.pl));
            let motion = sunrise_sim::motion::BodyMotion {
                world: &lp.common.lv.world,
                collision: self.collision,
                facts: self.res.facts(),
                blocks: Some(&self.motion.blocks),
                context: &self.loop_context,
                side: Some(&side),
            };
            if !gate.skipped() {
                motion.record_move(
                    sunrise_sim::motion::BodyCollision {
                        footprint: (*pos, b.bounds_at(*pos)),
                        movement: (movement, moved),
                        authoritative: true,
                        context: sunrise_sim::motion::BodyMotion::entity_context(id, *pos),
                        subject: None,
                    },
                    &mut b.ground,
                );
            }
            let effect = motion.legacy_contact(*pos, &b.ground);
            b.fall_distance = self.boat_fall(&lp.common, b, *pos, moved.y);
            let entity = (id, b.entity_type_name());
            let response = motion.restitute(
                entity,
                sunrise_sim::motion::BodyMove {
                    wanted: movement,
                    moved,
                    effect,
                },
                b.get_gravity(),
                1.0_f32,
                *vel,
                b.fall_distance,
            );
            *vel = self.side_finish_body_restitution(lp, entity, *pos, response);
        }
        self.body_motion(
            &lp.common,
            &game_side!(lp; self, self.side_game_side_fields(&lp.common, &lp.pl)),
        )
        .apply_block_speed(*pos, vel);
        self.boat_step_on(lp, key, id, b, *pos, vel);
        self.boat_stuck_in_blocks(&lp.common, b, *pos);
    }

    /// `Entity.canSimulateMovement`: for a boat (`AUTHORITATIVE_SIDE`).
    fn boat_can_simulate_movement(&self, lp: &crate::game::Turn<Self::TurnSide>, id: u32) -> bool {
        self.side_boat_can_simulate_movement(lp, id)
    }

    /// `AbstractBoat.canAddPassenger`: a seat is free and the boat is not under water.
    fn boat_has_room(&self, lp: &crate::game::Turn<Self::TurnSide>, key: EntityKey) -> bool {
        self.side_boat_has_room(lp, key)
    }

    /// Where the player in boat `key` sits: in the middle alone, in front of a mob.
    fn player_boat_seat(&self, lp: &crate::game::Turn<Self::TurnSide>, key: EntityKey) -> Vec3 {
        self.side_player_boat_seat(lp, key)
    }

    /// `Entity.handleOnInsideBubbleColumn`.
    fn boat_inside_bubble_column(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        key: EntityKey,
        column: BubbleColumn,
        vel: &mut Vec3,
    ) {
        let Some(id) = self.side_entity_base(lp, key).map(|base| base.id.get()) else {
            return;
        };
        if self.boat_can_simulate_movement(lp, id) {
            column.push(vel);
        }
    }

    /// `AbstractBoat.handleBubbleColumnEffect`: up at 0.6, down by -0.7.
    fn handle_bubble_column_effect(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        key: EntityKey,
        drag_down: bool,
        vel: &mut Vec3,
    ) {
        let Some(id) = self.side_entity_base(lp, key).map(|base| base.id.get()) else {
            return;
        };
        if !self.boat_can_simulate_movement(lp, id) {
            return;
        }
        if drag_down {
            vel.y += -0.7;
        } else {
            vel.y = 0.6;
        }
    }

    fn boat_step_on(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        key: EntityKey,
        id: u32,
        boat: &mut Boat,
        pos: Vec3,
        vel: &mut Vec3,
    ) {
        let mut velocity = *vel;
        let writes = self.body_step_on(
            lp,
            (id, boat.entity_type_name()),
            (pos, boat.bounds_at(pos)),
            &boat.ground,
            &mut velocity,
        );
        let (writes, hurts) = split_boat_contact_hurts(writes);
        *vel = velocity;
        let was = self
            .side_entity_base(lp, key)
            .map_or(0, |base| base.fire_ticks);
        let mut fire = was;
        boat.apply_step_writes(vel, writes, &mut fire);
        if fire != was {
            self.side_set_boat_fire_ticks(lp, key, fire);
        }
        self.side_queue_boat_contact_hurts(id, hurts);
    }

    /// The second `applyEffectsFromBlocks` of `AbstractBoat.tick` uses the movement left by the first.
    fn boat_second_step(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        key: EntityKey,
        vel: &mut Vec3,
    ) -> bool {
        let Some(base) = self.side_entity_base(lp, key) else {
            return false;
        };
        let (id, pos, was) = (base.id.get(), base.position(), base.fire_ticks);
        let Some(b) = lp.common.lv.bodies.boats.get(key) else {
            return false;
        };
        if b.ground.on_ground {
            let mut velocity = *vel;
            let (kind, footprint, ground) =
                (b.shared_type_name(), (pos, b.bounds_at(pos)), b.ground);
            let writes = self.body_step_on(lp, (id, &kind), footprint, &ground, &mut velocity);
            let (writes, hurts) = split_boat_contact_hurts(writes);
            *vel = velocity;
            let mut fire = was;
            if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
                b.apply_step_writes(vel, writes, &mut fire);
            }
            if fire != was {
                self.side_set_boat_fire_ticks(lp, key, fire);
            }
            self.side_queue_boat_contact_hurts(id, hurts);
            // The stored row is current here, so the hurt applies at once; a
            // breaking hit stops the rest of the tick.
            return self.side_apply_boat_contact_hurts(lp, id);
        }
        false
    }

    /// The boat `BoatItem.use` would place for `stack` and where (the server caller admits it with its entity id).
    fn boat_to_place(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        stack: &ItemStack,
    ) -> Option<(Boat, Vec3)> {
        let (wood, chest) = registered_boat_item(&stack.item, self.res.items())?;
        let hit = self.boat_item_hit(lp)?;
        let at = Vec3::new(hit[0], hit[1], hit[2]);
        let mut boat = Boat::new(Arc::from(wood), at, lp.common.pl.yaw);
        if chest {
            boat = boat.with_chest();
        }
        let bb = boat.bounds_at(at);
        let (lo, hi) = (bb.min_position(), bb.max_position());
        let e = 1.0e-7;
        let inner = Aabb::new(
            Vec3::new(lo.x + e, lo.y + e, lo.z + e),
            Vec3::new(hi.x - e, hi.y - e, hi.z - e),
        );
        let mut scene = SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.collision,
            subject: None,
        };
        if !scene.unobstructed(inner).unwrap_or(false) || self.boat_entity_collision(lp, bb) {
            return None;
        }
        Some((boat, at))
    }

    /// What boat `id`, `b` at `pos` going `vel`, may run into this tick.
    fn boat_move_obstacles(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        id: u32,
        b: &Boat,
        pos: Vec3,
        vel: Vec3,
    ) -> Vec<Aabb> {
        let reach = vel.length() + 1.0;
        self.entity_collisions(
            lp,
            Mover::Boat {
                id,
                area: b.bounds_at(pos).inflate(Vec3::new(reach, reach, reach)),
            },
        )
    }

    /// `noEntityCollision(boat, box)` for a new boat (`BoatItem.use`).
    fn boat_entity_collision(&self, lp: &crate::game::Turn<Self::TurnSide>, bb: Aabb) -> bool {
        // EntityGetter.getEntityCollisions: the box grown by 1e-7.
        let area = bb.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        !self
            .entity_collisions(lp, Mover::Boat { id: u32::MAX, area })
            .is_empty()
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> BoatsCommonGameExt1<'__sg> for G {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    InWater,
    UnderWater,
    UnderFlowingWater,
    OnLand,
    InAir,
}
#[derive(Clone, Debug)]
pub struct Boat {
    /// `Entity.xRot`: kept for `/tp` and `Rotation`; the kind turns only in yaw.
    pub pitch: f32,
    pub attachment_lifetime: sunrise_mod_runtime::attachments::AttachmentLifetime,
    /// Wood type (`oak`, `bamboo` for the raft).
    pub wood: Arc<str>,
    pub(in crate::game) type_names: [Arc<str>; 2],
    pub previous: Vec3,
    /// The moves `Entity::move` recorded since the last `applyEffectsFromBlocks` (`Entity.movementThisTick`), which its first pass sweeps: the boat's own move in its tick, or each accepted move of its driver's packets.
    pub recorded_moves: Vec<sunrise_sim::entities::Movement>,
    pub yaw: f32,
    pub previous_yaw: f32,
    pub delta_rotation: f32,
    pub status: Status,
    pub(in crate::game) old_status: Status,
    /// `AbstractBoat.oldStatus` is null until the first tick has set a status.
    pub(in crate::game) status_known: bool,
    pub(in crate::game) water_level: f64,
    pub(in crate::game) land_friction: f32,
    pub out_of_control: f32,
    /// `AbstractBoat.DATA_ID_BUBBLE_TIME` (synched): the ticks of `BUBBLE_TIME`
    /// left before a bubble column lifts or drags the boat; 0 when it is not
    /// over one.
    pub bubble_time: i32,
    /// `AbstractBoat.isAboveBubbleColumn`, set by `onAboveBubbleColumn` and
    /// cleared by `tickBubbleColumn` (the server's).
    pub above_bubble_column: bool,
    /// `AbstractBoat.bubbleColumnDirectionIsDown`.
    pub bubble_down: bool,
    /// The server asked a rider whose client moves it (a player) to get out:
    /// `guest_vehicle_tick` honors it (`Entity.ejectPassengers`).
    pub eject_riders: bool,
    /// `Entity.tickCount`, counted where the wobble is (a client's tick).
    pub(in crate::game) tick_count: i32,
    /// `AbstractBoat.bubbleMultiplier`, `bubbleAngle` and `bubbleAngleO`
    /// (a client's).
    pub bubble_multiplier: f32,
    pub bubble_angle: f32,
    pub bubble_angle_old: f32,
    pub hurt_time: i32,
    pub hurt_dir: i32,
    pub damage: f32,
    /// `Entity.ticksFrozen` (`TicksFrozen` in its save): powder snow builds it up (`InsideBlockEffectType.FREEZE`) and lava clears it (`CLEAR_FREEZE`); only a living entity thaws on its own.
    pub ticks_frozen: i32,
    /// `Entity.noGravity` (`NoGravity` in its save).
    pub no_gravity: bool,
    pub paddles: [f32; 2],
    pub paddling: [bool; 2],
    /// Whether this boat has a player controlling its paddles.
    pub paddle_controller: bool,
    /// left, right, up, down
    pub input: [bool; 4],
    pub ground: sunrise_world::ground_support::GroundState,
    /// `Entity.fallDistance`: counted by `AbstractBoat.checkFallDamage`, saved
    /// and loaded (`fall_distance`).
    pub fall_distance: f64,
    /// `Entity.stuckSpeedMultiplier`: set where the boat sits in powder snow
    /// (`PowderSnowBlock.entityInside`) or a cobweb (`WebBlock.entityInside`),
    /// spent by the next move.
    pub stuck: Vec3,
    /// `ChestBoat`: a chest with 27 slots in the back seat.
    pub chest: bool,
    pub items: Vec<Option<ItemStack>>,
    /// `AbstractBoat.leashData`: who holds its lead (`boat_leads.rs`).
    pub leash: Option<Holder>,
    /// Entity id of the specific leash knot instance when `leash == Some(Holder::Knot(_))`.
    pub leash_knot_id: Option<u32>,
    /// The player a `Holder::Player` lead is tied to (their UUID).
    pub leash_player: Option<[i32; 4]>,
    /// A holder read from a save that is not in the world yet.
    pub leash_pending: Option<Pending>,
    /// `LeashData.angularMomentum`.
    pub leash_spin: f64,
    /// `Entity.tickCount`, for the 100 ticks a saved holder is waited for.
    pub age: i32,
    /// The server teleport the boat this client drives is easing to.
    pub lerp: Option<LinearInterpolation>,
    /// What `entity_size` answered at its last size refresh (`EntityEvent.Size`): its box takes
    /// the answer while it holds for its vanilla size.
    pub(in crate::game) size_answer: Option<sunrise_sim::pose::SizeAnswer>,
}
/// `LinearInterpolationHandler.DEFAULT_INTERPOLATION_STEPS`, the length
/// `AbstractBoat.createInterpolationHandler` gives it.
pub(in crate::game) const LERP_STEPS: u32 = 3;
/// `ChestBoat.CONTAINER_SIZE`.
pub const CHEST_SLOTS: usize = 27;
/// `AbstractBoat.BUBBLE_TIME`: the ticks over a bubble column before it
/// lifts or drags the boat.
pub const BUBBLE_TIME: i32 = 60;
/// `EntityEvent` 71 and 72, which `AbstractBoat.tickBubbleColumn` broadcasts
/// for a down and an up column.
pub const BUBBLE_DOWN_EVENT: i8 = 71;
pub const BUBBLE_UP_EVENT: i8 = 72;
/// What `PowderSnowBlock.entityInside` passes to `makeStuckInBlock`.
pub fn powder_snow_stuck() -> Vec3 {
    Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32))
}
/// The cells a box reaches into (deflated by 1e-5, as `Entity.checkInsideBlocks` does),
/// in x, y, z order.
pub fn reached_cells(bounds: Aabb, is: impl Fn([i32; 3]) -> bool) -> Vec<[i32; 3]> {
    let e = f64::from(1.0e-5_f32);
    let bounds = bounds.deflate(Vec3::new(e, e, e));
    let (lo, hi) = (bounds.min_position(), bounds.max_position());
    let mut cells = Vec::new();
    for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
        for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
            for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                if is([x, y, z]) {
                    cells.push([x, y, z]);
                }
            }
        }
    }
    cells
}
/// `Entity.load`'s `TicksFrozen` (an int; 0 when absent).
pub fn saved_ticks_frozen(tag: &Tag) -> i32 {
    sunrise_sim::save::number(tag.get("TicksFrozen")).unwrap_or(0) as i32
}
/// `Entity.saveWithoutId`: `TicksFrozen` is written only while positive.
pub(in crate::game) fn put_ticks_frozen(map: &mut sunrise_core::nbt::Compound, ticks: i32) {
    if ticks > 0 {
        map.insert("TicksFrozen".into(), Tag::Int(ticks));
    } else {
        map.remove(&"TicksFrozen".into());
    }
}
pub const WIDTH: f64 = 1.375;
pub const HEIGHT: f64 = 0.5625;
impl Boat {
    /// `Entity::move`'s recording of a move from `from` that asked for `wanted` and went `moved`, unless it was blocked outright. Past 100 moves (`addMovementThisTick`), the first two are joined into one.
    pub fn record_move(&mut self, from: Vec3, wanted: Vec3, moved: Vec3) {
        if moved.length_squared() <= 1.0e-7
            && wanted.length_squared() - moved.length_squared() >= 1.0e-7
        {
            return;
        }
        if self.recorded_moves.len() >= 100 {
            let second = self.recorded_moves.remove(1);
            self.recorded_moves[0] = sunrise_sim::entities::Movement {
                from: self.recorded_moves[0].from,
                to: second.to,
                wanted: None,
            };
        }
        self.recorded_moves.push(sunrise_sim::entities::Movement {
            from,
            to: from.add_vector(moved),
            wanted: Some(wanted),
        });
    }
    /// `Entity.removeLatestMovementRecording`: drops the last recorded move, if any.
    pub fn remove_latest_move(&mut self) {
        self.recorded_moves.pop();
    }
    pub(in crate::game) fn apply_step_writes(
        &mut self,
        velocity: &mut Vec3,
        writes: Vec<mod_api::EntityWrite>,
        fire_ticks: &mut i32,
    ) {
        super::entity::apply_contact_writes(
            writes,
            velocity,
            Some(&mut self.fall_distance),
            Some(&mut self.stuck),
            Some(fire_ticks),
        );
    }

    /// `AbstractBoat.tick`: the hurt wobble and the damage wear off, before
    /// `Entity.baseTick` can burn the boat.
    pub fn wear_off_hurt(&mut self) {
        self.hurt_time = (self.hurt_time - 1).max(0);
        self.damage = (self.damage - 1.0).max(0.0);
    }
    /// `AbstractBoat.tick`: passengers lose control after 60 consecutive
    /// underwater ticks; any other status resets the counter.
    pub(in crate::game) fn tick_submersion(&mut self) {
        self.out_of_control =
            if matches!(self.status, Status::UnderWater | Status::UnderFlowingWater) {
                self.out_of_control + 1.0
            } else {
                0.0
            };
    }

    /// A boat that has not been placed: `position` only seeds `previous`.
    pub fn new(wood: Arc<str>, position: Vec3, yaw: f32) -> Self {
        assert!(
            boat_keys(&wood).is_some(),
            "boat wood from any_boat_wood or a vanilla literal"
        );
        let suffix = if &*wood == "bamboo" { "raft" } else { "boat" };
        let type_names = [
            format!("minecraft:{wood}_{suffix}").into(),
            format!("minecraft:{wood}_chest_{suffix}").into(),
        ];
        Self {
            size_answer: None,
            pitch: 0.0,
            attachment_lifetime: Default::default(),
            wood,
            type_names,
            previous: position,
            recorded_moves: Vec::new(),
            yaw,
            previous_yaw: yaw,
            delta_rotation: 0.0,
            status: Status::InAir,
            old_status: Status::InAir,
            status_known: false,
            water_level: 0.0,
            land_friction: 0.0,
            out_of_control: 0.0,
            bubble_time: 0,
            above_bubble_column: false,
            bubble_down: false,
            eject_riders: false,
            tick_count: 0,
            bubble_multiplier: 0.0,
            bubble_angle: 0.0,
            bubble_angle_old: 0.0,
            hurt_time: 0,
            hurt_dir: 1,
            damage: 0.0,
            ticks_frozen: 0,
            no_gravity: false,
            paddles: [0.0; 2],
            paddling: [false; 2],
            paddle_controller: false,
            input: [false; 4],
            ground: Default::default(),
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            chest: false,
            items: Vec::new(),
            leash: None,
            leash_knot_id: None,
            leash_player: None,
            leash_pending: None,
            leash_spin: 0.0,
            age: 0,
            lerp: None,
        }
    }
    /// Starts or updates the boat's linear interpolation from `from`, a no-op when already easing there.
    pub fn interpolate_to(&mut self, from: Vec3, target: Vec3, yaw: f32, pitch: f32) {
        let mut l = self.lerp.unwrap_or_default();
        l.set_length(LERP_STEPS);
        l.interpolate_to(
            PosRot {
                position: from.components(),
                yaw: self.yaw,
                pitch: self.pitch,
            },
            Some(target.components()),
            Some((yaw, pitch)),
        );
        self.lerp = l.active().then_some(l);
    }
    /// The client took over the boat at `from`: its interpolation toward `target` goes on with `steps` left.
    pub fn go_on_easing(&mut self, from: Vec3, target: Vec3, rotation: (f32, f32), steps: u32) {
        if steps == 0 || self.lerp.is_some() {
            return;
        }
        let mut l = LinearInterpolation::new(steps);
        l.interpolate_to(
            PosRot {
                position: from.components(),
                yaw: self.yaw,
                pitch: self.pitch,
            },
            Some(target.components()),
            Some(rotation),
        );
        self.lerp = l.active().then_some(l);
    }
    /// `Entity.getClientPositionAndRotation` of the boat at `pos`.
    pub fn client_position(&self, pos: Vec3) -> (Vec3, f32, f32) {
        self.lerp
            .and_then(|l| l.target())
            .map_or((pos, self.yaw, self.pitch), |t| {
                (
                    Vec3::new(t.position[0], t.position[1], t.position[2]),
                    t.yaw,
                    t.pitch,
                )
            })
    }
    /// A chest boat or chest raft.
    pub fn with_chest(mut self) -> Self {
        self.chest = true;
        self.items = vec![None; CHEST_SLOTS];
        self
    }
    /// The entity type of this boat: the plain or the chest key of its wood.
    pub fn kind(&self) -> mod_api::EntityTypeKey {
        boat_keys(&self.wood).expect("boat wood from any_boat_wood or a vanilla literal")
            [usize::from(self.chest)]
    }
    /// `EntityType.OAK_BOAT & co`'s `getDimensions()`: width, height and eye height.
    pub(in crate::game) const DIMENSIONS: [f32; 3] = [1.375, 0.5625, 0.5625];
    /// The box of this boat were its position `p`.
    pub fn bounds_at(&self, p: Vec3) -> Aabb {
        let w = WIDTH / 2.0;
        let vanilla = Aabb::new(
            Vec3::new(p.x - w, p.y, p.z - w),
            Vec3::new(p.x + w, p.y + HEIGHT, p.z + w),
        );
        sunrise_sim::pose::SizeAnswer::sized_box(self.size_answer, Self::DIMENSIONS, p, vanilla)
    }
    /// `Entity.saveWithoutId` with `AbstractChestBoat`'s items: the loaded
    /// compound `raw` under the live fields.
    pub fn to_nbt(
        &self,
        base: &EntityBase,
        raw: Option<&Tag>,
        items: &sunrise_items::items::Items,
    ) -> Tag {
        let mut tag = sunrise_sim::entity_nbt::boat_to_nbt(
            &self.entity_type(),
            base.position(),
            base.velocity,
            [base.yaw, base.pitch],
            (self.ground.on_ground, self.fall_distance),
            base.uuid,
            raw,
            self.chest.then_some(&self.items[..]),
            items,
        );
        sunrise_sim::entity_nbt::write_saved_flags(
            &mut tag,
            self.ground.on_ground,
            self.no_gravity,
        );
        if let Tag::Compound(map) = &mut tag {
            map.insert("Fire".into(), Tag::Short(base.fire_ticks as i16));
            put_ticks_frozen(map, self.ticks_frozen);
        }
        tag
    }
    /// The start of `Entity::move`: a boat made stuck since its last move goes its
    /// velocity times the multiplier, and its velocity and the multiplier are spent.
    pub fn take_movement(&mut self, vel: &mut Vec3) -> Vec3 {
        if self.stuck.length_squared() <= 1.0e-7 {
            return *vel;
        }
        let movement = vel.multiply(self.stuck);
        self.stuck = Vec3::ZERO;
        *vel = Vec3::ZERO;
        movement
    }
    /// `isUnderWater`; it stands in for `canAddPassenger`'s
    /// `isEyeInFluid(WATER)` too.
    pub fn under_water(&self) -> bool {
        matches!(self.status, Status::UnderWater | Status::UnderFlowingWater)
    }
    /// `Entity.isInLiquid`, for `Leashable.angularFriction`.
    pub fn in_liquid(&self) -> bool {
        matches!(
            self.status,
            Status::InWater | Status::UnderWater | Status::UnderFlowingWater
        )
    }
    /// `getMaxPassengers`: two, one beside a chest.
    pub fn max_passengers(&self) -> usize {
        if self.chest { 1 } else { 2 }
    }
    /// `rideHeight`: a third of a boat's height, 8/9 of a raft's.
    pub(in crate::game) fn ride_height(&self) -> f64 {
        let height = HEIGHT as f32;
        f64::from(if &*self.wood == "bamboo" {
            height * 0.888_888_9
        } else {
            height / 3.0
        })
    }
    /// Where passenger `index` of `count` stands, with the boat at `pos` (or at `previous`).
    pub fn seat(
        &self,
        pos: Vec3,
        index: usize,
        count: usize,
        animal: bool,
        rider_offset: f64,
        previous: bool,
    ) -> Vec3 {
        let mut z = if self.chest { 0.15f32 } else { 0.0 };
        if count > 1 {
            z = if index == 0 { 0.2 } else { -0.6 };
            if animal {
                z += 0.2;
            }
        }
        let (at, yaw) = if previous {
            (self.previous, self.previous_yaw)
        } else {
            (pos, self.yaw)
        };
        riders::seat(
            [0.0, self.ride_height(), f64::from(z)],
            rider_offset,
            at,
            yaw,
        )
    }
    /// `AbstractBoat.getBubbleAngle`: the wobble, in degrees, `a` of the way
    /// from the last tick's to this one's.
    pub fn bubble_angle(&self, a: f32) -> f32 {
        self.bubble_angle_old + a * (self.bubble_angle - self.bubble_angle_old)
    }
    /// `AbstractBoat.tickBubbleColumn`: on a client, the wobble grows by 0.05 a
    /// tick while the synched bubble time runs and fades by 0.1 otherwise.
    pub fn tick_bubble_wobble(&mut self) {
        self.tick_count += 1;
        if self.bubble_time > 0 {
            self.bubble_multiplier += 0.05;
        } else {
            self.bubble_multiplier -= 0.1;
        }
        self.bubble_multiplier = self.bubble_multiplier.clamp(0.0, 1.0);
        self.bubble_angle_old = self.bubble_angle;
        self.bubble_angle = 10.0
            * sunrise_core::jmath::sin(0.5 * f64::from(self.tick_count)) as f32
            * self.bubble_multiplier;
    }
    /// `AbstractBoat.tickBubbleColumn`'s countdown on the server: the bubble
    /// time drops while the boat stays over a column and resets when it leaves.
    /// `Some(down)` on the tick it runs out: the boat is thrown up (`false`) or
    /// pulled down (`true`).
    pub fn tick_bubble_countdown(&mut self) -> Option<bool> {
        if !self.above_bubble_column {
            self.bubble_time = 0;
        }
        if self.bubble_time <= 0 {
            return None;
        }
        self.bubble_time -= 1;
        let diff = BUBBLE_TIME - self.bubble_time - 1;
        let fired = (diff > 0 && self.bubble_time == 0).then_some(self.bubble_down);
        self.above_bubble_column = false;
        fired
    }
    /// `getRowingTime`.
    pub fn paddle_state(&self, side: usize) -> bool {
        self.paddling[side] && self.paddle_controller
    }
    pub fn rowing_time(&self, side: usize, a: f32) -> f32 {
        if self.paddle_state(side) {
            let current = self.paddles[side];
            let previous = current - PI / 8.0;
            previous + a.clamp(0.0, 1.0) * (current - previous)
        } else {
            0.0
        }
    }
}
/// Item id -> (boat entity id, wood).
impl Boat {
    /// The vanilla entity type id (`oak_boat`, `bamboo_chest_raft`), also
    /// the item it drops.
    pub fn entity_type(&self) -> String {
        self.entity_type_name().to_owned()
    }

    pub fn entity_type_name(&self) -> &str {
        &self.type_names[usize::from(self.chest)]
    }

    pub fn shared_type_name(&self) -> Arc<str> {
        Arc::clone(&self.type_names[usize::from(self.chest)])
    }
}
/// The wood of a boat or chest boat item or entity type, and whether it
/// carries a chest.
pub fn any_boat_wood(item: &str) -> Option<(&str, bool)> {
    let name = item.strip_prefix("minecraft:")?;
    if let Some(wood) = name
        .strip_suffix("_chest_boat")
        .or_else(|| name.strip_suffix("_chest_raft"))
    {
        return boat_keys(wood).map(|_| (wood, true));
    }
    boat_wood(item).map(|w| (w, false))
}
pub(in crate::game) fn boat_wood(item: &str) -> Option<&str> {
    let name = item.strip_prefix("minecraft:")?;
    name.strip_suffix("_boat")
        .or_else(|| name.strip_suffix("_raft"))
        .filter(|w| boat_keys(w).is_some())
}
/// `EntityType.<WOOD>_BOAT` and `<WOOD>_CHEST_BOAT` (rafts for bamboo): the plain and chest keys of a vanilla wood.
pub fn boat_keys(wood: &str) -> Option<[mod_api::EntityTypeKey; 2]> {
    use mod_api::__private::entity_types as types;
    Some(match wood {
        "acacia" => [types::ACACIA_BOAT, types::ACACIA_CHEST_BOAT],
        "bamboo" => [types::BAMBOO_RAFT, types::BAMBOO_CHEST_RAFT],
        "birch" => [types::BIRCH_BOAT, types::BIRCH_CHEST_BOAT],
        "cherry" => [types::CHERRY_BOAT, types::CHERRY_CHEST_BOAT],
        "dark_oak" => [types::DARK_OAK_BOAT, types::DARK_OAK_CHEST_BOAT],
        "jungle" => [types::JUNGLE_BOAT, types::JUNGLE_CHEST_BOAT],
        "mangrove" => [types::MANGROVE_BOAT, types::MANGROVE_CHEST_BOAT],
        "oak" => [types::OAK_BOAT, types::OAK_CHEST_BOAT],
        "pale_oak" => [types::PALE_OAK_BOAT, types::PALE_OAK_CHEST_BOAT],
        "poplar" => [types::POPLAR_BOAT, types::POPLAR_CHEST_BOAT],
        "spruce" => [types::SPRUCE_BOAT, types::SPRUCE_CHEST_BOAT],
        _ => return None,
    })
}
/// `EntityType.by`: a boat-shaped id still needs a registered entity type.
pub fn registered_boat<'a>(
    kind: &'a str,
    registry: &sunrise_game_data::registries::Registries,
) -> Option<(&'a str, bool)> {
    let boat = any_boat_wood(kind)?;
    registry
        .ids("minecraft:entity_type")
        .binary_search_by(|id| id.as_str().cmp(kind))
        .ok()?;
    Some(boat)
}

/// The boat item and its matching vanilla entity type are both registered.
pub fn registered_boat_item<'a>(
    id: &'a str,
    items: &sunrise_items::items::Items,
) -> Option<(&'a str, bool)> {
    let boat = registered_boat(id, &items.component_registry)?;
    items.get(id)?;
    Some(boat)
}

sunrise_mod_runtime::impl_attachment_lifetime!(Boat);

impl EntityRules for Boat {
    fn is_no_gravity(&self) -> bool {
        self.no_gravity
    }
    /// `AbstractBoat.getDefaultGravity`.
    fn get_default_gravity(&self) -> f64 {
        0.04
    }
}

/// `Player.DEFAULT_VEHICLE_ATTACHMENT`: how far below the seat a player's
/// feet are.
pub const PLAYER_RIDING_OFFSET: f64 = 0.6;

/// `Entity.push(Entity)`: the push `other` gets from `this` (which takes the
/// opposite one), or None when they stand on nearly the same spot.
pub fn push_impulse(this: Vec3, other: Vec3) -> Option<Vec3> {
    let (mut xa, mut za) = (other.x - this.x, other.z - this.z);
    let mut dd = xa.abs().max(za.abs());
    if dd < f64::from(0.01_f32) {
        return None;
    }
    dd = dd.sqrt();
    xa /= dd;
    za /= dd;
    let pow = (1.0 / dd).min(1.0);
    let k = f64::from(0.05_f32);
    Some(Vec3::new(xa * pow * k, 0.0, za * pow * k))
}
/// `AbstractBoat.push`: another boat is pushed while it is lower than this
/// boat's top, anything else while its feet are no higher than the boat's.
pub fn boat_pushes(boat: Aabb, other: Aabb, other_is_boat: bool) -> bool {
    if other_is_boat {
        other.min_position().y < boat.max_position().y
    } else {
        other.min_position().y <= boat.min_position().y
    }
}

use crate::game::side_ops::mobs_rest::MobsRestSideGameExt as _;

use crate::game::side_ops::modapi_hooks::ModapiHooksSideGameExt as _;

use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;

use crate::game::GameGameExt1 as _;

use crate::game::collision_source::CollisionSourceGameExt1 as _;

use crate::game::entity_common::EntityCommonGameExt1 as _;

use crate::game::entity_sections::EntitySectionsGameExt1 as _;

pub trait BoatItemHitGameExt<'g>: crate::game::SideGame<'g> {
    /// `Item.getPlayerPOVHitResult`: float view vector, OUTLINE and Fluid.ANY.
    fn boat_item_hit(&self, lp: &crate::game::Turn<Self::TurnSide>) -> Option<[f64; 3]> {
        let [x, y, z] = self.eye_position(&lp.common)?;
        let start = Vec3::new(x, y, z);
        let dir = sunrise_world::view_direction::view_vector(lp.common.pl.pitch, lp.common.pl.yaw);
        let end = start.add_vector(dir.scale(self.reach(&lp.common)));
        let hit = clip_world(
            &mut OutlineFluidRay(self, std::marker::PhantomData, lp),
            start,
            end,
            RayBlockMode::Outline,
            RayFluidMode::Any,
            256,
        )
        .ok()?;
        (!hit.miss).then_some([hit.hit.location.x, hit.hit.location.y, hit.hit.location.z])
    }
}
impl<'g, G: crate::game::SideGame<'g>> BoatItemHitGameExt<'g> for G {}

use crate::game::native_surface::BoatFrictionGameExt as _;

pub trait BoatStatusGameExt<'g>: crate::game::SideGame<'g> {
    fn boat_status(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        b: &Boat,
        base: &EntityBase,
        pos: Vec3,
        water_level: &mut f64,
        land_friction: &mut f32,
    ) -> Status {
        let bb = b.bounds_at(pos);
        let (lo, hi) = (bb.min_position(), bb.max_position());
        // isUnderwater
        let max_y = hi.y + 0.001;
        let mut under = false;
        for x in lo.x.floor() as i32..hi.x.ceil() as i32 {
            for y in hi.y.floor() as i32..max_y.ceil() as i32 {
                for z in lo.z.floor() as i32..hi.z.ceil() as i32 {
                    if let Some((h, source)) = self.fluid_height(&lp.common, x, y, z)
                        && max_y < f64::from(y as f32 + h)
                    {
                        if !source {
                            *water_level = hi.y;
                            return Status::UnderFlowingWater;
                        }
                        under = true;
                    }
                }
            }
        }
        if under {
            *water_level = hi.y;
            return Status::UnderWater;
        }
        // checkInWater
        let mut in_water = false;
        *water_level = -f64::MAX;
        for x in lo.x.floor() as i32..hi.x.ceil() as i32 {
            for y in lo.y.floor() as i32..(lo.y + 0.001).ceil() as i32 {
                for z in lo.z.floor() as i32..hi.z.ceil() as i32 {
                    if let Some((h, _)) = self.fluid_height(&lp.common, x, y, z) {
                        // `float height = y + getHeight`: summed in float.
                        let level = f64::from(y as f32 + h);
                        *water_level = water_level.max(level);
                        in_water |= lo.y < level;
                    }
                }
            }
        }
        if in_water {
            return Status::InWater;
        }

        let friction = self.boat_ground_friction(lp, b, base, bb);
        if friction > 0.0 {
            *land_friction = friction;
            Status::OnLand
        } else {
            Status::InAir
        }
    }

    /// `AbstractBoat.getGroundFriction`: average friction of the blocks whose
    /// collision shape meets a thin slab just under the hull (lily pads skipped).
    fn boat_ground_friction(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        b: &Boat,
        base: &EntityBase,
        bb: Aabb,
    ) -> f32 {
        let (lo, hi) = (bb.min_position(), bb.max_position());
        let ground = Aabb::new(
            Vec3::new(lo.x, lo.y - 0.001, lo.z),
            Vec3::new(hi.x, lo.y, hi.z),
        );
        let (g_lo, g_hi) = (ground.min_position(), ground.max_position());
        let (x0, x1, y0, y1, z0, z1) = (
            (g_lo.x.floor() - 1.0) as i32,
            (g_hi.x.ceil() + 1.0) as i32,
            (g_lo.y.floor() - 1.0) as i32,
            (g_hi.y.ceil() + 1.0) as i32,
            (g_lo.z.floor() - 1.0) as i32,
            (g_hi.z.ceil() + 1.0) as i32,
        );
        let slab = VoxelShape::from_box(ground).unwrap_or_else(|_| VoxelShape::empty());
        let mut scene = SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.collision,
            subject: None,
        };
        let (mut friction, mut count) = (0.0f32, 0);
        for x in x0..x1 {
            for z in z0..z1 {
                let edges = i32::from(x == x0 || x == x1 - 1) + i32::from(z == z0 || z == z1 - 1);
                if edges == 2 {
                    continue;
                }
                for y in y0..y1 {
                    if edges == 1 && (y == y0 || y == y1 - 1) {
                        continue;
                    }
                    let state = lp.common.lv.world.block(x, y, z);
                    let f = self.res.facts().get(state);
                    if f.name.as_ref() == "minecraft:air" || f.has_class("LilyPadBlock") {
                        continue;
                    }
                    let Ok(shape) = self.collision.collision_shape_with_context(
                        &mut scene,
                        state,
                        BlockPos::new(x, y, z),
                        &CollisionContext::empty(false),
                    ) else {
                        continue;
                    };
                    let world_shape =
                        shape.moved(Vec3::new(f64::from(x), f64::from(y), f64::from(z)));
                    if world_shape
                        .join_is_not_empty(&slab, ShapeOp::AND)
                        .unwrap_or(false)
                    {
                        friction += self.boat_friction(
                            lp,
                            b,
                            base,
                            BlockPos::new(x, y, z),
                            state,
                            f.friction,
                        );
                        count += 1;
                    }
                }
            }
        }
        if count > 0 {
            friction / count as f32
        } else {
            0.0
        }
    }

    /// `AbstractBoat.tick`: `status = getStatus()` for a boat this window does not tick.
    fn refresh_boat_status(&mut self, lp: &mut crate::game::Turn<Self::TurnSide>, key: EntityKey) {
        let Some(base) = self.side_entity_base(lp, key) else {
            return;
        };
        let pos = base.position();
        let Some(boat) = lp.common.lv.bodies.boats.get(key) else {
            return;
        };
        let (mut water_level, mut land_friction) = (0.0, 0.0);
        let status = self.boat_status(lp, boat, base, pos, &mut water_level, &mut land_friction);
        if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
            b.status = status;
            b.status_known = true;
            b.tick_submersion();
        }
    }
}
impl<'g, G: crate::game::SideGame<'g>> BoatStatusGameExt<'g> for G {}

fn split_boat_contact_hurts(
    writes: Vec<mod_api::EntityWrite>,
) -> (Vec<mod_api::EntityWrite>, Vec<(&'static str, f32)>) {
    let mut rest = Vec::with_capacity(writes.len());
    let mut hurts = Vec::new();
    for write in writes {
        match write {
            mod_api::EntityWrite::Hurt {
                damage_type,
                amount,
            } => {
                if let Some(name) =
                    mod_api::__private::parts_installation::damage_type_name(damage_type)
                {
                    hurts.push((name, amount));
                }
            }
            other => rest.push(other),
        }
    }
    (rest, hurts)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WOODS: [&str; 11] = [
        "acacia", "bamboo", "birch", "cherry", "dark_oak", "jungle", "mangrove", "oak", "pale_oak",
        "poplar", "spruce",
    ];

    #[test]
    fn boat_key_every_wood() {
        use mod_api::__private::entity_types::vanilla_key;
        let mut seen = std::collections::HashSet::new();
        for wood in WOODS {
            let suffix = if wood == "bamboo" { "raft" } else { "boat" };
            let keys = boat_keys(wood).unwrap();
            assert_eq!(
                Some(keys[0]),
                vanilla_key(&format!("minecraft:{wood}_{suffix}"))
            );
            assert_eq!(
                Some(keys[1]),
                vanilla_key(&format!("minecraft:{wood}_chest_{suffix}"))
            );
            assert!(seen.insert(keys[0]) && seen.insert(keys[1]));
            let boat = Boat::new(wood.into(), Vec3::ZERO, 0.0);
            assert_eq!(boat.kind(), keys[0]);
            assert_eq!(boat.with_chest().kind(), keys[1]);
        }
        assert!(boat_keys("crimson").is_none());
        assert!(any_boat_wood("minecraft:crimson_boat").is_none());
    }
}
