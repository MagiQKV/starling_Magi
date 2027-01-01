use super::{Hit, InteractTarget, Keys};
use crate::game::deflect::with_flag;
use crate::game::server_side::ServerTurn;
use crate::game::server_side::lan_entities::advance_entity_id_counter;
use mod_api::EntityId;
use sunrise_core::{
    geometry::{Aabb, Vec3, trig},
    mth,
    position::BlockPos,
    random::{EntityRandom, RandomSource},
};
use sunrise_game_data::scoreboard::pushable_by;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::minecarts::CART_KEY_Y;
use sunrise_gameplay_common::game::minecarts::CartKind;
use sunrise_gameplay_common::game::minecarts::Minecart;
use sunrise_gameplay_common::game::minecarts::Rail;
use sunrise_gameplay_common::game::minecarts::Shape;
use sunrise_gameplay_common::game::minecarts::can_ride_cart;
use sunrise_gameplay_common::game::minecarts::cart_key;
use sunrise_gameplay_common::game::minecarts::cart_push_from;
use sunrise_gameplay_common::game::minecarts::container_keep;
use sunrise_gameplay_common::game::minecarts::furnace_fuel_after;
use sunrise_gameplay_common::game::minecarts::furnace_speed;
use sunrise_gameplay_common::game::minecarts::java_degrees;
use sunrise_gameplay_common::game::minecarts::offered_pickup;
use sunrise_gameplay_common::game::minecarts::pickup_instead_of_push;
use sunrise_gameplay_common::game::minecarts::push_along;
use sunrise_gameplay_common::game::minecarts::takes_push_from_cart;
use sunrise_gameplay_common::game::minecarts::tnt_ignites_by_collision;
use sunrise_gameplay_common::game::powder_snow::extinguish_pitch;
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_gameplay_common::game::{
    api_values::TryIntoApi, cart_rails::dispatch_cart_rail_direction,
    native_level_signals::ReadLevel,
};
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
use sunrise_sim::entity_rules::EntityRules;
use sunrise_sim::mobs::seen_grid::SeenGrid;
use sunrise_sim::mobs::{Species, Who};
use sunrise_sim::store::base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase, SHARED_FLAG_ON_FIRE};
use sunrise_sim::store::classes_generated::EntityC;
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::column::SlotColumn;
use sunrise_sim::store::entity_store::{EntityStore, FamilyBody};
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ServerOccupant;
use sunrise_sim::store::query::{FamilyTest, QueryControl, QueryHit, QueryRoute};
use sunrise_world::registry::BlockStateId;

#[path = "minecarts/save_lending_server.rs"]
pub(in crate::game) mod save_lending;

#[cfg(test)]
#[path = "minecarts/hit_server.rs"]
pub(in crate::game) mod hit;

#[path = "minecarts/section_steps.rs"]
pub(in crate::game) mod section_steps;

/// The wire id of the live cart `key`.
fn cart_id(lp: &ServerTurn, key: EntityKey) -> Option<u32> {
    lp.common.lv.store.base(key).map(|base| base.id.get())
}

/// Where the store holds the cart `key`.
fn cart_position(lp: &ServerTurn, key: EntityKey) -> Vec3 {
    lp.common
        .lv
        .store
        .base(key)
        .map_or(Vec3::ZERO, |base| base.position())
}

/// The velocity the store holds for the cart `key`.
fn cart_velocity(lp: &ServerTurn, key: EntityKey) -> Vec3 {
    lp.common
        .lv
        .store
        .base(key)
        .map_or(Vec3::ZERO, |base| base.velocity)
}

/// The cart whose wire id is `wire`, while it is in the level.
fn cart_key_of_wire(lp: &ServerTurn, wire: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(EntityId::new(wire)?)?
        .entity_key()
        .filter(|&key| lp.common.lv.bodies.carts.contains(key))
}

/// The entity whose wire id is `wire`, unless it is leaving the level.
fn live_key_of_wire(lp: &ServerTurn, wire: u32) -> Option<EntityKey> {
    let key = lp
        .common
        .lv
        .store
        .by_id(EntityId::new(wire)?)?
        .entity_key()?;
    lp.common
        .lv
        .store
        .base(key)
        .is_some_and(|base| !base.is_removed())
        .then_some(key)
}

/// The carts' boxes for one tick's cart pushes, so a cart reads its neighbours instead of every cart of the level.
#[derive(Default)]
pub struct CartIndex {
    carts: Option<(SeenGrid, Vec<EntityKey>)>,
    carts_pool: Option<(SeenGrid, Vec<EntityKey>)>,
    slot_index: Vec<u32>,
    hits: Vec<u32>,
    stamp: Option<i64>,
    pub(in crate::game) near: Vec<EntityKey>,
}

/// Reusable grid and pusher buffers for [`crate::game::ServerGame::push_carts`].
#[derive(Default)]
pub(in crate::game) struct CartPushScratch {
    grid: SeenGrid,
    keys: Vec<EntityKey>,
    pushers: Vec<(Vec3, Aabb)>,
    near: Vec<u32>,
}

impl CartPushScratch {
    /// Rebuild the grid over every cart of the level, in column order.
    fn rebuild(&mut self, store: &EntityStore<ServerOccupant>, carts: &SlotColumn<Minecart>) {
        self.keys.clear();
        self.keys.extend(carts.iter().map(|(key, _)| key));
        self.grid
            .rebuild(self.keys.iter().map(|&key| cart_box(store, key)));
    }
}

fn cart_box(store: &EntityStore<ServerOccupant>, key: EntityKey) -> Aabb {
    store
        .bounds(key)
        .unwrap_or_else(|| Aabb::new(Vec3::ZERO, Vec3::ZERO))
}

/// What a cart does with the living entities it meets ([`ServerGame::cart_meets_mobs`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum MobMeet {
    /// `OldMinecartBehavior`: each boards or is pushed.
    Both,
    /// `NewMinecartBehavior.pickupEntities`: the first that boards ends it.
    Pickup,
    /// `NewMinecartBehavior.pushEntities`: only those that cannot board.
    Push,
}

/// The `DamageSource` a cart took, as `VehicleEntity.hurtServer` and `chestVehicleDestroyed` read it.
#[derive(Clone, Copy, Default)]
pub struct CartHit {
    pub(in crate::game) by: Option<Target>,
    pub(in crate::game) by_player: bool,
}

impl CartHit {
    /// `/damage`'s `DamageSource`: `by` is its direct entity, `causing` the causing entity.
    pub(in crate::game) fn command(by: Option<Target>, causing: Option<Target>) -> Self {
        Self {
            by: causing,
            by_player: matches!(by, Some(Target::Player)),
        }
    }
    /// A hit whose causing entity is `by` and whose direct entity is no player.
    pub(in crate::game) fn attributed(by: Option<Target>) -> Self {
        Self {
            by,
            by_player: false,
        }
    }
    /// The acting player's own hit (`Player.attack`'s `playerAttack`).
    pub fn player() -> Self {
        Self {
            by: Some(Target::Player),
            by_player: true,
        }
    }
    /// A projectile's hit: `getEntity()` is its owner, `getDirectEntity()` the projectile, so it angers no piglin.
    pub fn projectile(owner: Option<Who>, guest: Option<u32>) -> Self {
        let by = match owner {
            Some(Who::Player) => Some(guest.map_or(Target::Player, Target::Guest)),
            Some(Who::Mob(id)) => Some(Target::Mob(id)),
            None => None,
        };
        Self {
            by,
            by_player: false,
        }
    }
}

fn horizontal(v: Vec3) -> f64 {
    sunrise_core::geometry::length(v.x, v.z)
}

impl CartIndex {
    /// The carts whose box may meet `area` for the cart `key` (just moved), in column order.
    pub fn carts_near(
        &mut self,
        store: &EntityStore<ServerOccupant>,
        carts: &SlotColumn<Minecart>,
        key: EntityKey,
        area: Aabb,
        out: &mut Vec<EntityKey>,
    ) {
        out.clear();
        if Self::usable() && self.refresh(store, carts, key) {
            let index = self.slot_index[key.slot() as usize] as usize;
            if let Some((grid, keys)) = &mut self.carts {
                grid.update(index, cart_box(store, key));
                if grid.candidates(area, &mut self.hits) {
                    out.extend(self.hits.iter().map(|&j| keys[j as usize]));
                    if out.iter().all(|&k| carts.contains(k)) {
                        return;
                    }
                    out.clear();
                    self.forget_carts();
                }
            }
        }
        out.extend(carts.iter().map(|(key, _)| key));
    }
    /// Make the snapshot match the column and hold `key`; false when it cannot.
    fn refresh(
        &mut self,
        store: &EntityStore<ServerOccupant>,
        carts: &SlotColumn<Minecart>,
        key: EntityKey,
    ) -> bool {
        let held = |this: &Self| {
            this.carts.as_ref().is_some_and(|(_, keys)| {
                keys.len() == carts.len()
                    && this
                        .slot_index
                        .get(key.slot() as usize)
                        .is_some_and(|&i| keys.get(i as usize) == Some(&key))
            })
        };
        if held(self) {
            return true;
        }
        if !carts.contains(key) {
            return false;
        }
        let (mut grid, mut keys) = self
            .carts
            .take()
            .or_else(|| self.carts_pool.take())
            .unwrap_or_default();
        keys.clear();
        keys.extend(carts.iter().map(|(key, _)| key));
        grid.rebuild(keys.iter().map(|&k| cart_box(store, k)));
        self.slot_index.clear();
        let slots = keys
            .iter()
            .map(|k| k.slot() as usize + 1)
            .max()
            .unwrap_or(0);
        self.slot_index.resize(slots, u32::MAX);
        for (i, k) in keys.iter().enumerate() {
            self.slot_index[k.slot() as usize] = i as u32;
        }
        self.carts = Some((grid, keys));
        true
    }
    pub fn forget_carts(&mut self) {
        if let Some(stale) = self.carts.take() {
            self.carts_pool = Some(stale);
        }
    }
    /// The cart `key` has these bounds now.
    pub fn moved(&mut self, key: EntityKey, bounds: Aabb) {
        if let Some((grid, keys)) = &mut self.carts
            && let Some(&i) = self.slot_index.get(key.slot() as usize)
            && keys.get(i as usize) == Some(&key)
        {
            grid.update(i as usize, bounds);
        }
    }
    pub(in crate::game::server_side) fn usable() -> bool {
        mod_api::__private::mods().is_empty()
    }
}

impl crate::game::ServerGame<'_> {
    /// Move the store's copy of body `key` to `to`.
    pub(in crate::game) fn put_body_position(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        to: Vec3,
    ) {
        if lp
            .common
            .lv
            .store
            .base(key)
            .is_none_or(|base| base.position() == to)
        {
            return;
        }
        let _ = self
            .edit_server(lp)
            .set_position(ServerOccupant::Entity(key), to);
    }

    /// Publish body `key`'s velocity into its base.
    pub(in crate::game) fn put_body_velocity(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        velocity: Vec3,
    ) {
        if lp
            .common
            .lv
            .store
            .base(key)
            .is_none_or(|base| base.velocity == velocity)
        {
            return;
        }
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_velocity(velocity);
        }
    }

    /// Publish cart `key`'s rotation, ground state, fall distance, fire ticks and fire flag into its base.
    pub(in crate::game::server_side) fn put_cart_pose(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &Minecart,
    ) {
        let Some(base) = lp.common.lv.store.base(key) else {
            return;
        };
        let on_fire = c.fire_ticks > 0 || base.flags.contains(BaseFlags::HAS_VISUAL_FIRE);
        let fire_flag_dirty = base.synced().shared_flag(SHARED_FLAG_ON_FIRE) != on_fire;
        let pose_dirty = base.yaw != c.yaw
            || base.pitch != c.pitch
            || base.flags.contains(BaseFlags::ON_GROUND) != c.ground.on_ground
            || base.fall_distance != c.fall_distance
            || base.fire_ticks != c.fire_ticks;
        if !pose_dirty && !fire_flag_dirty {
            return;
        }
        let mut edit = self.edit_server(lp);
        if pose_dirty && let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_rotation(c.yaw, c.pitch);
            actor.set_on_ground(c.ground.on_ground);
            actor.set_fall_distance(c.fall_distance);
            actor.set_fire_ticks(c.fire_ticks);
        }
        if fire_flag_dirty
            && let Some(mut synced) = edit.synced(ServerOccupant::Entity(key))
            && let Some(mut view) = synced.view::<EntityC>()
        {
            let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
            let _ = view.set(
                EntityC::DATA_SHARED_FLAGS_ID,
                with_flag(shared, SHARED_FLAG_ON_FIRE as i8, on_fire),
            );
        }
    }

    pub(in crate::game) fn server_cart_rail_direction(
        &self,
        lp: &ServerTurn,
        cart: Option<u32>,
        state: BlockStateId,
        pos: sunrise_core::position::BlockPos,
        text: &str,
        vanilla: Shape,
    ) -> Shape {
        let (Some(level), Some(epoch), Ok(api_state)) = (
            self.level(lp, lp.common.lv.dim().id()),
            self.common.native_lifecycle.epoch(),
            state.try_into_api(),
        ) else {
            return vanilla;
        };
        let read = ReadLevel::new(lp, self, level, &lp.common.lv.world);
        let side = mod_api::LevelSide::Server(&read);
        let cart = cart.and_then(EntityId::new).map(|id| {
            mod_api::__private::game::entity_ref(epoch, id, mod_api::Incarnation::ENTITY)
        });
        dispatch_cart_rail_direction(side, lp.common.lv.dim().level(), api_state, pos, cart, text)
    }

    /// Closing the cart's container open under `key` copies the items back.
    pub fn close_cart_container(&mut self, lp: &mut ServerTurn, key: (i32, i32, i32)) {
        if key.1 != CART_KEY_Y {
            return;
        }
        self.common.store_cart_items(&mut lp.common, key);
        let guest_viewers = self.server.lan.as_ref().is_some_and(|host| {
            sunrise_gameplay_common::game::CommonGame::vehicle_has_other_viewers(
                None,
                &host.hub.guests,
                None,
                key,
            )
        });
        if !guest_viewers {
            lp.common.lv.world.block_entities.remove(&key);
        }
    }

    /// `activateMinecart` on an activator rail.
    pub fn activate_cart(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        powered: bool,
    ) {
        let Some(id) = cart_id(lp, key) else {
            return;
        };
        match c.kind {
            CartKind::Rideable if powered => {
                if self.server_acting_vehicle_id(lp) == Some(id) {
                    let _ = self.stop_acting_riding(lp, false);
                }
                for (_, rider, player) in self.seated_passengers(lp, id) {
                    if !player && live_key_of_wire(lp, rider).is_some() {
                        self.dismount_mob_from_cart(lp, rider, id, c);
                    }
                }
                if c.hurt_time == 0 {
                    c.hurt_dir = -c.hurt_dir;
                    c.hurt_time = 10;
                    c.damage = 50.0;
                }
            }
            CartKind::Tnt if powered && c.fuse < 0 => self.prime_cart(lp, key, c),
            CartKind::Hopper => c.enabled = !powered,
            CartKind::CommandBlock if powered && c.tick_count - c.last_activated >= 4 => {
                c.command_due = true;
                c.last_activated = c.tick_count;
            }
            _ => {}
        }
    }
    /// `NewMinecartBehavior.adjustToRails`: snap on the first tick or when entering rails; curves project onto the segment between exits.
    pub(in crate::game::server_side) fn adjust_cart_to_rails(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        pos: [i32; 3],
        shape: Shape,
    ) {
        let (e0, e1) = shape.exits();
        let exit =
            |e: [i32; 3]| Vec3::new(f64::from(e[0]), f64::from(e[1]), f64::from(e[2])).scale(0.5);
        let old = cart_position(lp, key);
        let velocity = cart_velocity(lp, key);
        let mut position = old;
        let (exit0, exit1) = (exit(e0), exit(e1));
        let center = Vec3::new(
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]),
            f64::from(pos[2]) + 0.5,
        );
        let mut out = Vec3::new(exit0.x, 0.0, exit0.z);
        let mut into = Vec3::new(exit1.x, 0.0, exit1.z);
        if velocity.length() > f64::from(1.0e-5_f32) && velocity.dot(out) < velocity.dot(into)
            || Self::is_descending(into, shape)
        {
            std::mem::swap(&mut out, &mut into);
        }
        let mut yaw = 180.0 - java_degrees(out.z, out.x) as f32;
        if exit0.x != exit1.x && exit0.z != exit1.z {
            let along = exit1.subtract(exit0);
            let from = position.subtract(center).subtract(exit0);
            let projected = along.scale(along.dot(from) / along.dot(along));
            position = center.add_vector(exit0).add_vector(projected);
            yaw = 180.0 - java_degrees(projected.z, projected.x) as f32;
        } else {
            if exit0.z != exit1.z {
                position.x = center.x;
            }
            if exit0.x != exit1.x {
                position.z = center.z;
            }
            position.y = center.y;
        }
        let pitch = if shape.is_slope() {
            position.y += center.add_vector(into).distance(position) + 0.1;
            if c.flipped { 45.0 } else { -45.0 }
        } else {
            position.y += 0.1;
            0.0
        };
        self.put_body_position(lp, key, position);
        Self::set_cart_rotation(c, yaw + if c.flipped { 180.0 } else { 0.0 }, pitch);
        let distance = old.distance(position);
        if distance > 0.0 {
            Self::record_cart_step(
                c,
                position,
                velocity,
                if c.first_tick { 0.0 } else { distance as f32 },
            );
        }
    }
    /// An arrow hit cart `key` (`MinecartTNT.hurtServer`, then `VehicleEntity.hurtServer`): a burning arrow sets off a TNT minecart.
    pub fn arrow_hits_cart(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        damage: f32,
        arrow_velocity: Vec3,
        burning: bool,
        creative: bool,
        owner: Option<Who>,
        guest: Option<u32>,
    ) {
        let Some(kind) = lp.common.lv.bodies.carts.get(key).map(|c| c.kind) else {
            return;
        };
        if burning && kind == CartKind::Tnt {
            let Some(mut c) = lp.common.lv.bodies.carts.get(key).cloned() else {
                return;
            };
            if self.explode_cart(lp, key, &mut c, arrow_velocity.length_squared()) {
                return;
            }
        }
        let hit = CartHit::projectile(owner, guest);
        self.hurt_cart(lp, key, damage, creative, false, hit);
    }
    /// `applyEffectsFromBlocks` for a cart: the `stepOn` of the block under it (a block contact's `EntityWrite::Hurt` lands now, [`Self::hurt_ticked_cart`]); with `sense`, the entity-sensing blocks' `entityInside` ([`Self::cart_inside_blocks`]), which `checkInsideBlocks` runs before `applyAndClear`; a bubble column lifts or drags it and resets the fall distance, then the pass's lava and fire ([`Self::cart_fire_pass`]). `old` is the cart's `oldPosition`, which only a `NewMinecartBehavior` pass sweeps from. Returns false when a hurt took the cart out of the level.
    pub(in crate::game::server_side) fn cart_block_effects(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        old: Vec3,
        sense: bool,
    ) -> bool {
        let Some((id, position, mut velocity)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| (base.id.get(), base.position(), base.velocity))
        else {
            return false;
        };
        let writes = self.body_step_on(
            lp,
            (id, c.kind.id()),
            (position, c.bounds_at(position)),
            &c.ground,
            &mut velocity,
        );
        let (writes, hurts) = crate::game::entity_server::split_contact_hurts(writes);
        super::entity::apply_contact_writes(
            writes,
            &mut velocity,
            Some(&mut c.fall_distance),
            Some(&mut c.stuck),
            Some(&mut c.fire_ticks),
        );
        self.put_body_velocity(lp, key, velocity);
        let target = super::commands::Target::Cart(id);
        let mut hurts = hurts.into_iter().map(|(damage_type, amount)| {
            crate::game::entity_server::ContactHurt {
                target,
                damage_type,
                amount,
                lava: false,
            }
        });
        if !self.hurt_ticked_cart(lp, key, c, &mut hurts) {
            // A `stepOn` that broke the cart skips its inside blocks but still ends the pass.
            if self.hurt_broke(id) {
                self.cart_pass_finish(lp, key, c, c.fire_ticks, c.ticks_frozen > 0);
                c.recorded_moves.clear();
            }
            return false;
        }
        if sense {
            let here = cart_position(lp, key);
            self.cart_inside_blocks(lp, key, c, here, here);
        }
        let position = cart_position(lp, key);
        let bounds = c.bounds_at(position);
        let mut velocity = cart_velocity(lp, key);
        if sunrise_sim::motion::bubble_column_push_over(
            &lp.common.lv.world,
            self.common.pack.assets.registry,
            self.common.res.facts(),
            self.common.collision,
            bounds,
            &mut velocity,
            |_| {},
        ) {
            c.fall_distance = 0.0;
        }
        self.put_body_velocity(lp, key, velocity);
        // WebBlock.entityInside: makeStuckInBlock(0.25, 0.05, 0.25) for every cobweb the box (deflated by 1.0E-5) is in; it resets the fall distance.
        let b = bounds.deflate(Vec3::new(1e-5, 1e-5, 1e-5));
        let (lo, hi) = (b.min_position(), b.max_position());
        let facts = self.common.res.facts();
        for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
            for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
                for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                    if &*facts.get(lp.common.lv.world.block(x, y, z)).name == "minecraft:cobweb" {
                        c.fall_distance = 0.0;
                        c.stuck = Vec3::new(0.25, f64::from(0.05_f32), 0.25);
                    }
                }
            }
        }
        self.cart_fire_pass(lp, key, c, old)
    }
    /// `AbstractMinecart.tick`'s own lava check, after the behaviour and `updateFluidInteraction`, for a cart in lava fluid (`isInLava`; a lava cauldron holds none): `Entity::lavaIgnite` (`igniteForSeconds(15)`, whose `igniteForTicks` clears the frost), `Entity::lavaHurt` ([`Self::hurt_ticked_cart`]), and the fall halved. It comes on top of the lava its passes met and outside `applyEffectsFromBlocks`, so no extinguish sound follows. Returns false when the hurt took the cart out of the level. For a cart a pass already broke, see [`Self::broken_cart_lava_hurt`].
    pub(in crate::game::server_side) fn cart_in_lava(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
    ) -> bool {
        let Some(id) = cart_id(lp, key) else {
            return false;
        };
        c.fire_ticks = c.fire_ticks.max(300);
        c.ticks_frozen = 0;
        let lava = crate::game::entity_server::ContactHurt::lava(super::commands::Target::Cart(id));
        let alive = self.hurt_ticked_cart(lp, key, c, &mut std::iter::once(lava));
        c.fall_distance *= 0.5;
        alive
    }
    /// Whether a block hurt in this tick took the cart `id` out of the level ([`Self::hurt_ticked_cart`]).
    pub(in crate::game) fn hurt_broke(&self, id: u32) -> bool {
        self.server.broken_cart.as_ref().is_some_and(|b| b.id == id)
    }
    /// Where the cart `id` is in its tick: where a hurt that took its row out left it, else the store's.
    fn ticked_position(&self, lp: &ServerTurn, key: EntityKey, id: u32) -> Vec3 {
        self.server
            .broken_cart
            .as_ref()
            .filter(|b| b.id == id)
            .and_then(|b| b.left.as_ref())
            .map_or_else(|| cart_position(lp, key), |(at, _)| *at)
    }
    /// `AbstractMinecart.tick`'s lava check on the cart `id` a hurt broke: ignite, burn sound, half fall.
    pub(in crate::game) fn broken_cart_lava_hurt(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        id: u32,
        c: &mut Minecart,
    ) {
        c.fire_ticks = c.fire_ticks.max(300);
        c.ticks_frozen = 0;
        let audible = self
            .server
            .broken_cart
            .as_ref()
            .filter(|b| b.id == id && !b.silent)
            .map(|b| b.left.is_some());
        if let Some(left) = audible {
            let burn = if left {
                self.server
                    .broken_cart
                    .as_mut()
                    .and_then(|b| b.left.as_mut())
                    .map(|(at, random)| (*at, super::boats::lava_hurt_pitch(random)))
            } else {
                let at = cart_position(lp, key);
                lp.common
                    .lv
                    .store
                    .random_mut(key)
                    .map(|random| (at, super::boats::lava_hurt_pitch(random)))
            };
            if let Some((at, pitch)) = burn {
                self.burn_sound([at.x, at.y, at.z], pitch);
            }
        }
        c.fall_distance *= 0.5;
    }
    /// Runs `action` with the ticked copy of a cart in its row (at the key it is given), where a cart a block hurt broke stays, removed, until its tick ends: code that reads the cart from its row (its push, its command) works on it as its tick has left it, and `c` takes back what `action` changed. The row holds the cart as it is, so mods may reach it meanwhile. Nothing runs once the row is gone. False when the row is gone afterwards; `c` is then not the cart's.
    pub(in crate::game::server_side) fn with_ticked_cart_row(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        action: impl FnOnce(&mut Self, &mut ServerTurn),
    ) -> bool {
        use crate::game::entity_server::trade_with_row;
        let Some(id) = cart_id(lp, key) else {
            return false;
        };
        self.put_cart_pose(lp, key, c);
        let Some(stored) = lp.common.lv.bodies.carts.get_mut(key) else {
            return false;
        };
        trade_with_row(stored, c);
        let held = self.server.held_out.last() == Some(&id);
        if held {
            self.server.held_out.pop();
        }
        action(self, lp);
        if held {
            self.server.held_out.push(id);
        }
        let Some(stored) = lp.common.lv.bodies.carts.get_mut(key) else {
            return false;
        };
        trade_with_row(stored, c);
        true
    }
    /// `MinecartCommandBlock::activateMinecart`'s `performCommand`, where the tick calls it ([`Self::activate_cart`] marks it due): before the tick's later block passes, on the cart's row holding the ticked copy. False when the command took the cart out of the list.
    pub(in crate::game::server_side) fn run_activated_command(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        index: &mut CartIndex,
    ) -> bool {
        if !std::mem::take(&mut c.command_due) {
            return true;
        }
        let Some(id) = cart_id(lp, key) else {
            return false;
        };
        let listed = self.with_ticked_cart_row(lp, key, c, |game, lp| {
            game.perform_cart_command(lp, id);
        });
        // The command can move or replace any cart.
        index.forget_carts();
        listed
    }
    /// The lava, fire blocks, water and powder snow of one `applyEffectsFromBlocks` of a cart. A `NewMinecartBehavior` pass goes to `Entity::applyEffectsFromBlocks`, which sweeps the moves `Entity.move` recorded since the last pass (and on to where the cart is), or with none from `old` (`oldPosition`) to where it is. An `OldMinecartBehavior` pass (`AbstractMinecart.applyEffectsFromBlocks`) looks at the box where the cart is and drops the recorded moves. The walk's steps ([`Self::vehicle_inside_steps`]) apply in order, each in `InsideBlockEffectType` order: powder snow freezes the cart (FREEZE), fire and lava thaw it (CLEAR_FREEZE), a fire block lights it (`BaseFireBlock::fireIgnite`) and hurts it (`inFire`), lava lights it (`LAVA_IGNITE`, `igniteForSeconds(15)`) and hurts it (`Entity::lavaHurt`), and a burning cart melts the powder snow (with `mob_griefing`, `PowderSnowBlock.entityInside`'s `runBefore`) before water and powder snow put it out (EXTINGUISH). The hurts land there and then ([`Self::hurt_ticked_cart`]); a hurt that breaks the cart ends the steps, as `applyAndClear` stops at a dead entity. Then rain puts it out. A pass that put the cart out or thawed it ends with the extinguish sound (`wasOnFire && !isOnFire() || wasFreezing && !isFreezing()`, no `Silent` check, its pitch from the cart's own random), after the burn sounds and whether or not a hurt broke the cart, and a cart neither burning nor lit this pass ends at 0 (`-getFireImmuneTicks()`, [`Minecart::settle_fire`]). Returns false when a hurt took the cart out of the level. The cart's own lava check at the end of its tick is [`Self::cart_in_lava`].
    pub(in crate::game::server_side) fn cart_fire_pass(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        old: Vec3,
    ) -> bool {
        use sunrise_sim::entities::Movement;
        let Some(id) = cart_id(lp, key) else {
            return false;
        };
        let at = cart_position(lp, key);
        // The log's buffer goes back to the cart, emptied, for the next pass.
        let mut swept = std::mem::take(&mut c.recorded_moves);
        let still = [Movement {
            from: at,
            to: at,
            wanted: None,
        }];
        let moves: &[Movement] = if self.minecart_improvements() {
            match swept.last() {
                None => swept.push(Movement {
                    from: old,
                    to: at,
                    wanted: None,
                }),
                Some(last) if last.to.distance_squared(at) > f64::from(9.999_999_4e-11_f32) => {
                    let from = last.to;
                    swept.push(Movement {
                        from,
                        to: at,
                        wanted: None,
                    });
                }
                Some(_) => {}
            }
            &swept
        } else {
            &still
        };
        let steps =
            self.vehicle_inside_steps(lp, moves, |p| c.bounds_at(p), c.fall_distance, true, true);
        let griefing = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING);
        let (before, was_freezing) = (c.fire_ticks, c.ticks_frozen > 0);
        let target = super::commands::Target::Cart(id);
        let lava_hurt = crate::game::entity_server::ContactHurt::lava(target);
        let mut alive = true;
        for step in &steps {
            if !step.snow.is_empty() {
                c.ticks_frozen = (c.ticks_frozen + 1)
                    .min(sunrise_sim::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE);
            }
            if step.thaws() {
                c.ticks_frozen = 0;
            }
            if !step.fire.is_empty() {
                // `BaseFireBlock.fireIgnite`: a cooldown counts up, then `igniteForSeconds(8)`.
                if c.fire_ticks < 0 {
                    c.fire_ticks += 1;
                }
                if c.fire_ticks >= 0 {
                    c.fire_ticks = c.fire_ticks.max(160);
                }
                let mut hurts =
                    step.fire
                        .iter()
                        .map(|&amount| crate::game::entity_server::ContactHurt {
                            target,
                            damage_type: "minecraft:in_fire",
                            amount,
                            lava: false,
                        });
                if !self.hurt_ticked_cart(lp, key, c, &mut hurts) {
                    alive = false;
                    break;
                }
            }
            if step.lava > 0 {
                // `igniteForTicks` clears the frost too; then each block's `lavaHurt`.
                c.fire_ticks = c.fire_ticks.max(300);
                if !self.hurt_ticked_cart(
                    lp,
                    key,
                    c,
                    &mut std::iter::repeat_n(lava_hurt, step.lava),
                ) {
                    alive = false;
                    break;
                }
            }
            if griefing && c.fire_ticks > 0 {
                for &cell in &step.snow {
                    self.powder_snow_melt(lp, cell);
                }
            }
            if step.extinguishes() {
                // clearFire
                c.fire_ticks = c.fire_ticks.min(0);
            }
        }
        self.reuse_inside_steps(steps);
        self.cart_pass_finish(lp, key, c, before, was_freezing);
        swept.clear();
        c.recorded_moves = swept;
        alive
    }
    /// The end of `Entity::applyEffectsFromBlocks`, run even when the pass broke the cart.
    pub(in crate::game::server_side) fn cart_pass_finish(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        before: i32,
        was_freezing: bool,
    ) {
        // Where the cart is now: a mod a hurt called may have moved it.
        let at = cart_position(lp, key);
        // Rain (`clearFire`); a cart not burning has nothing to put out.
        if c.fire_ticks > 0 && self.in_rain(lp, at, c.bounds_at(at).max_position().y) {
            c.fire_ticks = 0;
        }
        if (before > 0 && c.fire_ticks <= 0) || (was_freezing && c.ticks_frozen <= 0) {
            let pitch = lp.common.lv.store.random_mut(key).map(extinguish_pitch);
            if let Some(pitch) = pitch {
                self.extinguish_sound_at([at.x, at.y, at.z], pitch);
            }
        }
        // Not burning and not lit this pass: `setRemainingFireTicks(-getFireImmuneTicks())`.
        c.settle_fire(before);
    }
    /// `Entity.checkInsideBlocks` for a recorded move of the cart `key` from `from` to `to`: sensing blocks on the path run `entityInside`.
    pub(in crate::game::server_side) fn cart_inside_blocks(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        from: Vec3,
        to: Vec3,
    ) {
        let shrink = f64::from(1.0e-5f32);
        let bounds = c.bounds_at(to).deflate(Vec3::new(shrink, shrink, shrink));
        let mut hits = Vec::new();
        let behaviours = self.common.res.behaviours();
        let world = &lp.common.lv.world;
        let _ = sunrise_core::geometry::sweep_intersected_blocks(
            from,
            to,
            bounds,
            1_000_000,
            |p, _| {
                if behaviours.senses_entities(world.block(p.x, p.y, p.z)) {
                    hits.push(p);
                }
                true
            },
        );
        if hits.is_empty() {
            return;
        }
        let Some(stored) = lp.common.lv.bodies.carts.get_mut(key) else {
            return;
        };
        std::mem::swap(stored, c);
        self.with_level(lp, |b, level, ticks| {
            for p in hits {
                b.entity_inside(level, ticks, p);
            }
        });
        if let Some(stored) = lp.common.lv.bodies.carts.get_mut(key) {
            std::mem::swap(stored, c);
        }
        let _ = self.server_process_level_events(lp);
    }
    /// `AbstractMinecart.getMaxSpeed`: the behavior's, which a furnace minecart cuts (`MinecartFurnace::getMaxSpeed`).
    pub(in crate::game::server_side) fn cart_max_speed(&self, c: &Minecart) -> f64 {
        if self.minecart_improvements() {
            furnace_speed(c, self.max_speed_new(c))
        } else {
            self.max_speed(c)
        }
    }
    /// `comeOffTrack`. Returns false when the cart left the level in its move, unless a block hurt broke it there.
    pub(in crate::game::server_side) fn come_off_track(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        index: &mut CartIndex,
    ) -> bool {
        let Some(id) = cart_id(lp, key) else {
            return false;
        };
        let max = self.cart_max_speed(c);
        let mut v = cart_velocity(lp, key);
        v.x = v.x.clamp(-max, max);
        v.z = v.z.clamp(-max, max);
        if c.ground.on_ground {
            v = Vec3::new(v.x * 0.5, v.y * 0.5, v.z * 0.5);
        }
        self.put_body_velocity(lp, key, v);
        // A cart the move's block hurt broke still takes the drag.
        if !self.move_ticked_cart(lp, key, c, v, index) && !self.hurt_broke(id) {
            return false;
        }
        if !c.ground.on_ground {
            let drag = f64::from(0.95_f32);
            let v = cart_velocity(lp, key);
            self.put_body_velocity(lp, key, Vec3::new(v.x * drag, v.y * drag, v.z * drag));
        }
        true
    }
    /// `AbstractMinecart.isRedstoneConductor`: the block state's own flag.
    pub(in crate::game::server_side) fn conductor(
        &self,
        lp: &ServerTurn,
        x: i32,
        y: i32,
        z: i32,
    ) -> bool {
        self.common
            .res
            .behaviours()
            .facts(lp.common.lv.world.block(x, y, z))
            .flags
            & sunrise_world::level::data::state_flags::CONDUCTOR
            != 0
    }
    /// `NewMinecartBehavior.moveAlongTrack`: each step has its own rotation and interpolation weight.
    pub(in crate::game::server_side) fn finish_cart_step(
        &self,
        lp: &ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        old: Vec3,
        initial: Vec3,
    ) {
        let position = cart_position(lp, key);
        let delta = old.vector_to(position);
        let length = delta.length();
        if length > f64::from(1.0e-5_f32) {
            if delta.horizontal_distance_squared() > f64::from(1.0e-5_f32) {
                let yaw = 180.0 - java_degrees(delta.z, delta.x) as f32
                    + if c.flipped { 180.0 } else { 0.0 };
                let pitch = if c.ground.on_ground && !c.on_rails {
                    0.0
                } else {
                    (90.0 - java_degrees(delta.horizontal_distance(), delta.y) as f32)
                        * if c.flipped { -1.0 } else { 1.0 }
                };
                Self::set_cart_rotation(c, yaw, pitch);
            } else if !c.on_rails {
                c.pitch = if c.ground.on_ground {
                    0.0
                } else {
                    c.pitch + 0.2 * mth::wrap_degrees_f32(-c.pitch)
                };
            }
            Self::record_cart_step(
                c,
                position,
                cart_velocity(lp, key),
                length.min(self.max_speed_new(c)) as f32,
            );
        } else if initial.horizontal_distance_squared() > 0.0 {
            Self::record_cart_step(c, position, cart_velocity(lp, key), 1.0);
        }
    }
    /// `interact`: ride, open or fuel the cart under the crosshair, or the one a guest's interact packet named.
    pub fn interact_cart(&mut self, lp: &mut ServerTurn, target: Option<InteractTarget>) -> bool {
        let Some((key, d)) = (match target {
            Some(t) => u32::try_from(t.id)
                .ok()
                .and_then(|id| cart_key_of_wire(lp, id))
                .map(|key| (key, 0.0)),
            None => self.cart_hit(lp),
        }) else {
            return false;
        };
        if target.is_none() && !self.before_block(lp, d) {
            return false;
        }
        let (Some(id), Some(kind)) = (
            cart_id(lp, key),
            lp.common.lv.bodies.carts.get(key).map(|c| c.kind),
        ) else {
            return false;
        };
        let sneaking = self.server_acting_sneak(lp);
        let held = self.common.held(&lp.common).cloned();
        match kind {
            CartKind::Rideable => {
                if sneaking
                    || self.server_acting_vehicle_id(lp).is_some()
                    || self.has_seated_passengers(lp, id)
                {
                    return false;
                }
                self.start_riding_target(
                    lp,
                    super::commands::Target::Player,
                    super::commands::Target::Cart(id),
                    false,
                );
            }
            CartKind::Chest | CartKind::Hopper => self.open_cart_container(lp, key),
            CartKind::Furnace => {
                let fuel = held
                    .as_ref()
                    .is_some_and(|s| matches!(&*s.item, "minecraft:coal" | "minecraft:charcoal"));
                let position = cart_position(lp, key);
                let player = lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .map_or(position, |p| p.position);
                let fueled = lp.common.lv.bodies.carts.get_mut(key).is_some_and(|c| {
                    if !fuel {
                        return false;
                    }
                    let Some(next) = furnace_fuel_after(c.fuel) else {
                        return false;
                    };
                    c.fuel = next;
                    if c.fuel > 0 {
                        c.push = Vec3::new(position.x - player.x, 0.0, position.z - player.z);
                    }
                    true
                });
                if fueled && !lp.common.pl.creative {
                    self.consume_held(lp);
                }
            }
            CartKind::Tnt => return false,
            CartKind::CommandBlock => return self.common.can_use_game_master_blocks(&lp.common),
            CartKind::Spawner => return false,
        }
        self.swing_arm(lp);
        true
    }
    /// `NewMinecartBehavior.isDecending`: the movement goes down the shape's rise.
    pub(in crate::game) fn is_descending(movement: Vec3, shape: Shape) -> bool {
        match shape {
            Shape::AscendingEast => movement.x < 0.0,
            Shape::AscendingWest => movement.x > 0.0,
            Shape::AscendingNorth => movement.z > 0.0,
            Shape::AscendingSouth => movement.z < 0.0,
            _ => false,
        }
    }
    pub(in crate::game) fn max_speed(&self, c: &Minecart) -> f64 {
        let base = if c.in_water { 0.2 } else { 0.4 };
        furnace_speed(c, base)
    }
    /// `NewMinecartBehavior.getMaxSpeed`: the game rule over water's half, every cart alike.
    pub(in crate::game::server_side) fn max_speed_new(&self, c: &Minecart) -> f64 {
        f64::from(
            self.common
                .ui
                .rules
                .int_at(sunrise_game_data::gamerules::vanilla::MAX_MINECART_SPEED),
        ) * if c.in_water { 0.5 } else { 1.0 }
            / 20.0
    }
    /// `OldMinecartBehavior.moveAlongTrack`. Returns false when the cart left the level in its move, unless a block hurt broke it there.
    pub(in crate::game::server_side) fn move_along_track(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        pos: [i32; 3],
        rail: &Rail,
        intent: [f64; 2],
    ) -> bool {
        let Some(id) = cart_id(lp, key) else {
            return false;
        };
        c.fall_distance = 0.0;
        let ridden = self.has_seated_passengers(lp, id);
        let start = cart_position(lp, key);
        let mut v = cart_velocity(lp, key);
        let (x, z) = (start.x, start.z);
        let old = self.rail_pos(lp, Some(id), x, start.y, z);
        let mut y = f64::from(pos[1]);
        let (mut power, mut halt) = (false, false);
        if &*rail.name == "minecraft:powered_rail" {
            power = rail.powered;
            halt = !power;
        }
        let slide = if c.in_water {
            0.0078125 * 0.2
        } else {
            0.0078125
        };
        match rail.shape {
            Shape::AscendingEast => v.x -= slide,
            Shape::AscendingWest => v.x += slide,
            Shape::AscendingNorth => v.z += slide,
            Shape::AscendingSouth => v.z -= slide,
            _ => {}
        }
        if rail.shape.is_slope() {
            y += 1.0;
        }
        let (e0, e1) = rail.shape.exits();
        let (mut xd, mut zd) = (f64::from(e1[0] - e0[0]), f64::from(e1[2] - e0[2]));
        let length = sunrise_core::geometry::length(xd, zd);
        if v.x * xd + v.z * zd < 0.0 {
            xd = -xd;
            zd = -zd;
        }
        let pow = horizontal(v).min(2.0);
        v = Vec3::new(pow * xd / length, v.y, pow * zd / length);
        if ridden && (intent[0] != 0.0 || intent[1] != 0.0) && v.x.powi(2) + v.z.powi(2) < 0.01 {
            v.x += intent[0] * 0.001;
            v.z += intent[1] * 0.001;
            halt = false;
        }
        if halt {
            if horizontal(v) < 0.03 {
                v = Vec3::ZERO;
            } else {
                v = Vec3::new(v.x * 0.5, 0.0, v.z * 0.5);
            }
        }
        let (fx, fz) = (f64::from(pos[0]), f64::from(pos[2]));
        let x0 = fx + 0.5 + f64::from(e0[0]) * 0.5;
        let z0 = fz + 0.5 + f64::from(e0[2]) * 0.5;
        let x1 = fx + 0.5 + f64::from(e1[0]) * 0.5;
        let z1 = fz + 0.5 + f64::from(e1[2]) * 0.5;
        let (xd, zd) = (x1 - x0, z1 - z0);
        let progress = if xd == 0.0 {
            z - fz
        } else if zd == 0.0 {
            x - fx
        } else {
            ((x - x0) * xd + (z - z0) * zd) * 2.0
        };
        self.put_body_position(
            lp,
            key,
            Vec3::new(x0 + xd * progress, y, z0 + zd * progress),
        );
        self.put_body_velocity(lp, key, v);
        let scale = if ridden { 0.75 } else { 1.0 };
        let max = self.max_speed(c);
        let delta = Vec3::new(
            (scale * v.x).clamp(-max, max),
            0.0,
            (scale * v.z).clamp(-max, max),
        );
        // A hurt-broken cart moves on: `OldMinecartBehavior.moveAlongTrack` has no `isAlive` check. `AbstractMinecart.move`'s pass senses at the rail's top height (below it is lowered).
        if !self.move_cart(lp, key, c, delta, true) && !self.hurt_broke(id) {
            return false;
        }
        let mut here = cart_position(lp, key);
        let at = |e: [i32; 3], p: Vec3| {
            p.x.floor() as i32 - pos[0] == e[0] && p.z.floor() as i32 - pos[2] == e[2]
        };
        if e0[1] != 0 && at(e0, here) {
            here.y += f64::from(e0[1]);
        } else if e1[1] != 0 && at(e1, here) {
            here.y += f64::from(e1[1]);
        }
        let mut v = self.natural_slowdown(c, cart_velocity(lp, key), ridden, 0.96);
        if let (Some(new), Some(old)) = (self.rail_pos(lp, Some(id), here.x, here.y, here.z), old) {
            let speed = (old[1] - new[1]) * 0.05;
            let h = horizontal(v);
            if h > 0.0 {
                v.x *= (h + speed) / h;
                v.z *= (h + speed) / h;
            }
            here.y = new[1];
        }
        self.put_body_position(lp, key, here);
        let (xn, zn) = (here.x.floor() as i32, here.z.floor() as i32);
        if xn != pos[0] || zn != pos[2] {
            let h = horizontal(v);
            v = Vec3::new(h * f64::from(xn - pos[0]), v.y, h * f64::from(zn - pos[2]));
        }
        if power {
            let h = horizontal(v);
            if h > 0.01 {
                v.x += v.x / h * 0.06;
                v.z += v.z / h * 0.06;
            } else if rail.shape == Shape::EastWest {
                if self.conductor(lp, pos[0] - 1, pos[1], pos[2]) {
                    v.x = 0.02;
                } else if self.conductor(lp, pos[0] + 1, pos[1], pos[2]) {
                    v.x = -0.02;
                }
            } else if rail.shape == Shape::NorthSouth {
                if self.conductor(lp, pos[0], pos[1], pos[2] - 1) {
                    v.z = 0.02;
                } else if self.conductor(lp, pos[0], pos[1], pos[2] + 1) {
                    v.z = -0.02;
                }
            }
        }
        self.put_body_velocity(lp, key, v);
        true
    }
    /// `NewMinecartBehavior.moveAlongTrack`: keeps moving while distance is left, over as many rails as it takes.
    pub(in crate::game::server_side) fn move_along_track_new(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        intent: [f64; 2],
        index: &mut CartIndex,
    ) -> bool {
        let mut first = true;
        let mut movement_left = 0.0;
        let mut slope_done = false;
        let mut halted = false;
        let mut boosted = false;
        let mut step_start = c.previous;
        while first || movement_left > f64::from(1.0e-5_f32) {
            let Some(id) = cart_id(lp, key) else {
                return false;
            };
            let initial = cart_velocity(lp, key);
            let pos = self.rail_block(lp, cart_position(lp, key), true);
            let Some(rail) = self.rail(lp, Some(id), pos[0], pos[1], pos[2]) else {
                c.on_rails = false;
                if !self.come_off_track(lp, key, c, index) {
                    return false;
                }
                self.finish_cart_step(lp, key, c, step_start, initial);
                if (first || cart_position(lp, key).distance(step_start) > f64::from(1.0e-5_f32))
                    && !self.cart_block_passes(lp, key, c, step_start)
                {
                    return false;
                }
                return true;
            };
            if !c.on_rails {
                c.on_rails = true;
                self.adjust_cart_to_rails(lp, key, c, pos, rail.shape);
            }
            c.fall_distance = 0.0;
            step_start = cart_position(lp, key);
            self.note_cart_pass(lp, id, pos);
            if &*rail.name == "minecraft:activator_rail" {
                self.activate_cart(lp, key, c, rail.powered);
                if !self.run_activated_command(lp, key, c, index) {
                    return false;
                }
            }
            let ridden = self.has_seated_passengers(lp, id);
            let current = cart_velocity(lp, key);
            let initial_h = current.horizontal_distance();
            let mut v = Vec3::new(current.x, 0.0, current.z);
            if !slope_done {
                let slide =
                    0.0078125_f64.max(initial_h * 0.02) * if c.in_water { 0.2 } else { 1.0 };
                let before = v.horizontal_distance_squared();
                match rail.shape {
                    Shape::AscendingEast => v.x -= slide,
                    Shape::AscendingWest => v.x += slide,
                    Shape::AscendingNorth => v.z += slide,
                    Shape::AscendingSouth => v.z -= slide,
                    _ => {}
                }
                slope_done = v.horizontal_distance_squared() != before;
                if !slope_done {
                    v = Vec3::new(current.x, 0.0, current.z);
                }
            }
            if first
                && ridden
                && (intent[0] != 0.0 || intent[1] != 0.0)
                && v.x * v.x + v.z * v.z < 0.01
            {
                let input = Vec3::new(intent[0], 0.0, intent[1])
                    .normalize()
                    .scale(0.001);
                let pushed = v.add_vector(input);
                if pushed.horizontal_distance_squared() != v.horizontal_distance_squared() {
                    v = pushed;
                    halted = true;
                }
            }
            if !halted && &*rail.name == "minecraft:powered_rail" && !rail.powered {
                let before = sunrise_core::geometry::length(v.x, v.z);
                if before < 0.03 {
                    v = Vec3::ZERO;
                } else {
                    v = Vec3::new(v.x * 0.5, v.y, v.z * 0.5);
                }
                halted = sunrise_core::geometry::length(v.x, v.z) != before;
            }
            if first {
                v = self.natural_slowdown(c, v, ridden, 0.975);
                if v.length_squared() > 0.0 {
                    let speed = v.length().min(self.cart_max_speed(c));
                    v = v.normalize().scale(speed);
                }
            }
            if !boosted && &*rail.name == "minecraft:powered_rail" && rail.powered {
                let before = v;
                let len = v.length();
                if len > 0.01 {
                    v = v.normalize().scale(len + 0.06);
                } else {
                    let dir = self.redstone_direction(lp, pos, rail.shape);
                    if dir != Vec3::ZERO {
                        v = dir.scale(len + 0.2);
                    }
                }
                boosted = v.horizontal_distance_squared() != before.horizontal_distance_squared();
                if !boosted {
                    v = before;
                }
            }
            self.put_body_velocity(lp, key, v);
            let new_h = v.horizontal_distance();
            movement_left = if first {
                new_h
            } else {
                movement_left + (new_h - initial_h)
            };
            let Some(left) =
                self.new_step_along_track(lp, key, c, pos, &rail, movement_left, index)
            else {
                return false;
            };
            movement_left = left;
            self.finish_cart_step(lp, key, c, step_start, initial);
            // NewMinecartBehavior.moveAlongTrack applies block effects twice, after recording the step, including a stationary first step. The loop goes on only while the cart `isAlive`.
            if (first || cart_position(lp, key).distance(step_start) > f64::from(1.0e-5_f32))
                && !self.cart_block_passes(lp, key, c, step_start)
            {
                return false;
            }
            first = false;
        }
        true
    }
    /// `NewMinecartBehavior.moveAlongTrack`'s two `applyEffectsFromBlocks` after a track step. A cart the first one breaks is removed, so the second does nothing (`Entity::isAffectedByBlocks`). Returns false when a hurt took the cart out of the level.
    fn cart_block_passes(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        step_start: Vec3,
    ) -> bool {
        self.cart_block_effects(lp, key, c, step_start, false)
            && self.cart_block_effects(lp, key, c, step_start, false)
    }
    /// `applyNaturalSlowdown` (with `MinecartFurnace`'s push) of a cart moving at `velocity`; `factor` is `getSlowdownFactor`: 0.997 riding, the empty cart's own by behavior.
    pub fn natural_slowdown(
        &self,
        c: &mut Minecart,
        velocity: Vec3,
        ridden: bool,
        factor: f64,
    ) -> Vec3 {
        let mut v = velocity;
        let water = c.in_water;
        if c.kind == CartKind::Furnace {
            if c.push.length_squared() > 1.0e-7 {
                c.push = push_along(c.push, v);
                v = Vec3::new(v.x * 0.8 + c.push.x, 0.0, v.z * 0.8 + c.push.z);
                if water {
                    v = Vec3::new(v.x * 0.1, 0.0, v.z * 0.1);
                }
            } else {
                v = Vec3::new(v.x * 0.98, 0.0, v.z * 0.98);
            }
        }
        if matches!(c.kind, CartKind::Chest | CartKind::Hopper) {
            let signal = Minecart::container_signal(&c.items, self.items());
            let keep = container_keep(signal, c.loot.is_some(), water);
            return Vec3::new(v.x * keep, 0.0, v.z * keep);
        }
        let f = if ridden { 0.997 } else { factor };
        let mut out = Vec3::new(v.x * f, 0.0, v.z * f);
        if water {
            let drag = f64::from(0.95_f32);
            out = Vec3::new(out.x * drag, 0.0, out.z * drag);
        }
        out
    }
    /// `NewMinecartBehavior.stepAlongTrack`: toward the rail's exit, the hill's Y projected, a V of opposing slopes resting a slow cart.
    pub(in crate::game::server_side) fn new_step_along_track(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        pos: [i32; 3],
        rail: &Rail,
        mut movement_left: f64,
        index: &mut CartIndex,
    ) -> Option<f64> {
        if movement_left < f64::from(1.0e-5_f32) {
            return Some(0.0);
        }
        let id = cart_id(lp, key)?;
        let old = cart_position(lp, key);
        let velocity = cart_velocity(lp, key);
        let (e0, e1) = rail.shape.exits();
        let movement = Vec3::new(velocity.x, 0.0, velocity.z);
        if movement.length() < f64::from(1.0e-5_f32) {
            self.put_body_velocity(lp, key, Vec3::ZERO);
            return Some(0.0);
        }
        let in_hill = e0[1] != e1[1];
        let mut out_dir = Vec3::new(f64::from(e0[0]) * 0.5, 0.0, f64::from(e0[2]) * 0.5);
        let in_dir = Vec3::new(f64::from(e1[0]) * 0.5, 0.0, f64::from(e1[2]) * 0.5);
        if movement.dot(out_dir) < movement.dot(in_dir) {
            out_dir = in_dir;
        }
        let out_len = sunrise_core::geometry::length(out_dir.x, out_dir.z);
        let mut out_pos = Vec3::new(
            f64::from(pos[0]) + 0.5 + out_dir.x + out_dir.x / out_len * f64::from(1.0e-5_f32),
            f64::from(pos[1]) + 0.1,
            f64::from(pos[2]) + 0.5 + out_dir.z + out_dir.z / out_len * f64::from(1.0e-5_f32),
        );
        if in_hill && !Self::is_descending(velocity, rail.shape) {
            out_pos.y += 1.0;
        }
        let towards_out = old.vector_to(out_pos).normalize();
        let h_speed = sunrise_core::geometry::length(movement.x, movement.z);
        let th = sunrise_core::geometry::length(towards_out.x, towards_out.z);
        let movement = towards_out.scale(h_speed / th);
        let mut new_pos = if in_hill {
            old.add_vector(
                movement
                    .normalize()
                    .scale(movement_left * f64::from(std::f32::consts::SQRT_2)),
            )
        } else {
            old.add_vector(movement.normalize().scale(movement_left))
        };
        if out_pos.distance(old) <= new_pos.distance(old) {
            movement_left = out_pos.vector_to(new_pos).horizontal_distance();
            new_pos = out_pos;
        } else {
            movement_left = 0.0;
        }
        if !self.move_ticked_cart(lp, key, c, old.vector_to(new_pos), index) {
            return None;
        }
        let mut now = cart_position(lp, key);
        if in_hill {
            let new_block = [
                new_pos.x.floor() as i32,
                new_pos.y.floor() as i32,
                new_pos.z.floor() as i32,
            ];
            if let Some(new_rail) =
                self.rail(lp, Some(id), new_block[0], new_block[1], new_block[2])
            {
                let moving = cart_velocity(lp, key);
                if moving.length_squared() < 0.005
                    && new_rail.shape.is_slope()
                    && Self::is_descending(moving, rail.shape)
                    && !Self::is_descending(moving, new_rail.shape)
                {
                    self.put_body_velocity(lp, key, Vec3::ZERO);
                    return Some(0.0);
                }
            }
            let h_dist = sunrise_core::geometry::length(out_pos.x - now.x, out_pos.z - now.z);
            let project = out_pos.y
                + if Self::is_descending(movement, rail.shape) {
                    h_dist
                } else {
                    -h_dist
                };
            if now.y < project {
                now.y = project;
                self.put_body_position(lp, key, now);
            }
        }
        if now.distance(old) < f64::from(1.0e-5_f32)
            && new_pos.distance(old) > f64::from(1.0e-5_f32)
        {
            self.put_body_velocity(lp, key, Vec3::ZERO);
            return Some(0.0);
        }
        self.put_body_velocity(lp, key, movement);
        Some(movement_left)
    }
    /// The cart `id` passes over the rail at `pos`: `minecart_pass`, delivered after its batch.
    pub(in crate::game::server_side) fn note_cart_pass(
        &self,
        lp: &ServerTurn,
        id: u32,
        pos: [i32; 3],
    ) {
        sunrise_sim::block_contact::minecart_pass(
            id as i32,
            lp.common.lv.world.block(pos[0], pos[1], pos[2]),
            BlockPos::new(pos[0], pos[1], pos[2]),
        );
    }
    /// `AbstractMinecartContainer.interact`: the menu opens over the cart's own slots, kept under a placeholder key until it closes.
    pub fn open_cart_container(&mut self, lp: &mut ServerTurn, key: EntityKey) {
        self.unpack_cart_loot(lp, key);
        let (Some(id), Some(c)) = (
            cart_id(lp, key),
            lp.common.lv.bodies.carts.get(key).cloned(),
        ) else {
            return;
        };
        let container = (i32::MAX - 15, CART_KEY_Y, id as i32);
        if !lp.common.lv.world.block_entities.contains_key(&container) {
            lp.common
                .lv
                .world
                .block_entities
                .insert(container, BlockEntity::Chest(c.items.clone()));
        }
        lp.common.pl.container = Some(container);
        self.server_set_acting_use(lp, false);
        if c.kind == CartKind::Chest {
            let p = cart_position(lp, key);
            let ctx = self.player_context(lp, None);
            self.post_game_event(lp, "minecraft:container_open", [p.x, p.y, p.z], ctx);
            self.anger_piglins(lp, true);
        }
    }
    /// `OldMinecartBehavior.pushAndPickupEntities` for living entities in cart `key`'s box (0.2 wider on each side): an eligible mob boards a moving rideable cart; others get `Entity.push`.
    pub fn pickup_from_cart(&mut self, lp: &mut ServerTurn, key: EntityKey) {
        let (Some(bounds), Some(kind)) = (
            lp.common.lv.store.bounds(key),
            lp.common.lv.bodies.carts.get(key).map(|c| c.kind),
        ) else {
            return;
        };
        let v = cart_velocity(lp, key);
        if kind != CartKind::Rideable || v.x * v.x + v.z * v.z < 0.01 {
            return;
        }
        let reach = f64::from(0.2f32);
        let hitbox = bounds.inflate(Vec3::new(reach, 0.0, reach));
        self.cart_meets_mobs(lp, key, hitbox, MobMeet::Both);
    }
    /// The living entities in `hitbox` that rideable cart `key` meets, as `meet` says: each eligible mob boards it (`startRiding`) and the others get `Entity.push(cart)`. True when a mob boarded (`Pickup`) or one was pushed (`Push`), as `NewMinecartBehavior` counts them.
    fn cart_meets_mobs(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        hitbox: Aabb,
        meet: MobMeet,
    ) -> bool {
        let Some(id) = cart_id(lp, key) else {
            return false;
        };
        let pos = cart_position(lp, key);
        let cart_at = ServerOccupant::Entity(key);
        let mut occupied = self.has_seated_passengers(lp, id);
        let mut near = Vec::new();
        lp.common.lv.store.visit(
            hitbox,
            QueryRoute::Typed {
                test: &FamilyTest(Family::Mob),
                max: 0,
            },
            |hit| {
                if let QueryHit::Occupant(ServerOccupant::Entity(mob)) = hit {
                    near.push(mob);
                }
                QueryControl::Continue
            },
        );
        let candidates: Vec<EntityKey> = {
            let store = &lp.common.lv.store;
            near.retain(|&mob| {
                store.base(mob).is_some_and(|b| !b.is_removed())
                    && store.riding().vehicle_of(ServerOccupant::Entity(mob)) != Some(cart_at)
                    && store.bounds(mob).is_some_and(|b| hitbox.intersects(b))
            });
            if near.is_empty() {
                Vec::new()
            } else {
                let at = crate::game::server_side::ServerAtRef { g: self, lp: &*lp };
                let teams = at.teams_view();
                let own = self.team_with_owner(lp, id, || None);
                let rides = self.mob_rides(lp);
                near.iter()
                    .copied()
                    .filter(|&mob| {
                        let (Some(m), Some(base), Some(synced)) = (
                            lp.common.lv.bodies.mobs.get(mob),
                            store.base(mob),
                            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, mob),
                        ) else {
                            return false;
                        };
                        offered_pickup(
                            m.pushable(synced, base.id.get(), &rides),
                            m.species(),
                            synced.alive(),
                        ) && pushable_by(own, teams.of(Who::Mob(base.id.get())), true)
                    })
                    .collect()
            }
        };
        let mut met = false;
        for mob in candidates {
            let Some(m) = lp.common.lv.bodies.mobs.get(mob) else {
                continue;
            };
            let Some(mob_base) = lp.common.lv.store.base(mob).filter(|b| !b.is_removed()) else {
                continue;
            };
            let (mob_id, other) = (mob_base.id, mob_base.position());
            let species = m.species();
            let player = &*m.kind.id == "minecraft:player";
            let cooldown = m.extra.boarding_cooldown;
            let passenger = lp
                .common
                .lv
                .store
                .riding()
                .vehicle_of(ServerOccupant::Entity(mob))
                .is_some();
            if pickup_instead_of_push(species, passenger, occupied) && !player {
                if meet == MobMeet::Push {
                    continue;
                }
                if can_ride_cart(species, cooldown)
                    && let Some(cart_eid) = lp.common.lv.store.base(key).map(|b| b.id)
                    && self
                        .start_riding_actor(
                            lp,
                            super::actors::ActorRef::Entity(mob_id),
                            super::actors::ActorRef::Entity(cart_eid),
                            false,
                            super::ride_transitions::RideCause::VehiclePickup,
                        )
                        .is_ok()
                {
                    occupied = true;
                    self.vehicle_picked_up();
                    if meet == MobMeet::Pickup {
                        return true;
                    }
                }
                continue;
            }
            if meet == MobMeet::Pickup {
                continue;
            }
            met = true;
            if !takes_push_from_cart(species) {
                continue;
            }
            let Some(v) = sunrise_gameplay_common::game::boats_common::push_impulse(pos, other)
            else {
                continue;
            };
            if !occupied {
                let now = cart_velocity(lp, key);
                self.put_body_velocity(lp, key, now.subtract(v));
            }
            let pushable = lp.common.lv.bodies.mobs.get(mob).is_some_and(|m| {
                let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, mob);
                synced.is_some_and(|s| m.pushable(s, mob_id.get(), &self.mob_rides(lp)))
            });
            if pushable {
                let now = lp
                    .common
                    .lv
                    .store
                    .base(mob)
                    .map_or(Vec3::ZERO, |b| b.velocity);
                self.put_body_velocity(lp, mob, now.add_vector(v));
            }
        }
        met
    }
    /// `NewMinecartBehavior.pushAndPickupEntities` for cart `key`, in `AbstractMinecart::move` after its first `Entity.move`: an empty rideable cart takes the first mob it can in its box grown 0.2 sideways (no speed needed); only a cart that `collided` pushes, the carts and the mobs it cannot take in its box grown 1.0E-7. True when the move goes on: a mob boarded and nothing was pushed.
    fn push_and_pickup_new(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        collided: bool,
        index: &mut CartIndex,
    ) -> bool {
        let (Some(id), Some(bounds), Some(rideable)) = (
            cart_id(lp, key),
            lp.common.lv.store.bounds(key),
            lp.common
                .lv
                .bodies
                .carts
                .get(key)
                .map(|c| c.kind == CartKind::Rideable),
        ) else {
            return false;
        };
        let picked = rideable && !self.has_seated_passengers(lp, id) && {
            let reach = f64::from(0.2f32);
            let hitbox = bounds.inflate(Vec3::new(reach, 0.0, reach));
            self.cart_meets_mobs(lp, key, hitbox, MobMeet::Pickup)
        };
        if !collided {
            return false;
        }
        // The mount hooks may have taken the cart out of its row.
        let Some(bounds) = lp
            .common
            .lv
            .store
            .bounds(key)
            .filter(|_| lp.common.lv.bodies.carts.contains(key))
        else {
            return false;
        };
        let reach = 1.0e-7;
        let hitbox = bounds.inflate(Vec3::new(reach, reach, reach));
        let mut pushed = rideable && self.cart_meets_mobs(lp, key, hitbox, MobMeet::Push);
        if rideable && lp.common.lv.bodies.carts.contains(key) {
            pushed |= self.push_players_and_boats_new(lp, key, hitbox);
        }
        if lp.common.lv.bodies.carts.contains(key) {
            pushed |= self.push_carts_in(lp, key, hitbox, index, true);
        }
        picked && !pushed
    }
    /// `NewMinecartBehavior.pushEntities` for players and (while occupied) boats in `hitbox`, under team collision rules.
    fn push_players_and_boats_new(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        hitbox: Aabb,
    ) -> bool {
        let Some(id) = cart_id(lp, key) else {
            return false;
        };
        let pos = cart_position(lp, key);
        let occupied = self.has_seated_passengers(lp, id);
        let host_hit = self.server_acting_vehicle_id(lp) != Some(id)
            && !self.common.spectator(&lp.common)
            && lp
                .common
                .pl
                .player
                .as_ref()
                .is_some_and(|p| !p.health.dead_or_dying() && hitbox.intersects(p.bounds()));
        let guest_hits: Vec<(Vec3, String)> = match self.server.lan.as_ref() {
            Some(host) => {
                let players = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                let level = lp.lv.hub_level();
                host.hub
                    .guests
                    .iter()
                    .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &players))
                    .filter(|g| {
                        host.hub.here(level, g)
                            && g.loaded
                            && !g.body.death.dead
                            && !g.spectator()
                            && self.server_player_vehicle_id(lp, g.row.player) != Some(id)
                            && hitbox.intersects(g.bounds())
                    })
                    .map(|g| {
                        let [x, y, z] = g.position();
                        (Vec3::new(x, y, z), g.name.clone())
                    })
                    .collect()
            }
            None => Vec::new(),
        };
        let boat_hits: Vec<(EntityKey, u32, Vec3)> = if occupied {
            let store = &lp.common.lv.store;
            lp.common
                .lv
                .bodies
                .boats
                .iter()
                .filter_map(|(boat, _)| {
                    let (base, bounds) = (store.base(boat)?, store.bounds(boat)?);
                    hitbox
                        .intersects(bounds)
                        .then(|| (boat, base.id.get(), base.position()))
                })
                .collect()
        } else {
            Vec::new()
        };
        if !host_hit && guest_hits.is_empty() && boat_hits.is_empty() {
            return false;
        }
        let own = self.team_with_owner(lp, id, || None);
        let host_allowed = host_hit && pushable_by(own, self.player_team(lp), true);
        let guest_positions: Vec<Vec3> = guest_hits
            .into_iter()
            .filter(|(_, name)| pushable_by(own, self.common.score.board.players_team(name), true))
            .map(|(g_pos, _)| g_pos)
            .collect();
        let allowed_boats: Vec<(EntityKey, u32, Vec3)> = boat_hits
            .into_iter()
            .filter(|(_, b_id, _)| pushable_by(own, self.team_with_owner(lp, *b_id, || None), true))
            .collect();
        let mut pushed = false;
        if host_allowed {
            pushed = true;
            if let Some(p_pos) = lp.common.pl.player.as_ref().map(|p| p.position)
                && let Some(v) =
                    sunrise_gameplay_common::game::boats_common::push_impulse(pos, p_pos)
            {
                if !occupied {
                    let now = cart_velocity(lp, key);
                    self.put_body_velocity(lp, key, now.subtract(v));
                }
                if let Some(p) = lp.common.pl.player.as_mut() {
                    p.velocity = p.velocity.add_vector(v);
                }
            }
        }
        for g_pos in guest_positions {
            pushed = true;
            if !occupied
                && let Some(v) =
                    sunrise_gameplay_common::game::boats_common::push_impulse(pos, g_pos)
            {
                let now = cart_velocity(lp, key);
                self.put_body_velocity(lp, key, now.subtract(v));
            }
        }
        for (boat, b_id, b_pos) in allowed_boats {
            pushed = true;
            if !self.has_seated_passengers(lp, b_id)
                && let Some(v) =
                    sunrise_gameplay_common::game::boats_common::push_impulse(pos, b_pos)
            {
                let now = cart_velocity(lp, boat);
                self.put_body_velocity(lp, boat, now.add_vector(v));
            }
        }
        pushed
    }
    /// `AbstractMinecart::move` for a ticked cart: `Entity.move`, then under `minecart_improvements` `pushAndPickupEntities` on the cart's row, and the rest of the move when it goes on. False when the cart left the level.
    pub(in crate::game::server_side) fn move_ticked_cart(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        delta: Vec3,
        index: &mut CartIndex,
    ) -> bool {
        // `OldMinecartBehavior`'s move applies block effects, the sensing blocks too.
        if !self.minecart_improvements() {
            return self.move_cart(lp, key, c, delta, true);
        }
        let to = cart_position(lp, key).add_vector(delta);
        let (moved, vertical) = self.move_cart_colliding(lp, key, c, delta, false);
        if !moved {
            return false;
        }
        let collided = c.ground.horizontal_collision || vertical;
        let mut go_on = false;
        if !self.with_ticked_cart_row(lp, key, c, |game, lp| {
            go_on = game.push_and_pickup_new(lp, key, collided, index);
        }) {
            return false;
        }
        if go_on {
            let rest = cart_position(lp, key).vector_to(to);
            return self.move_cart(lp, key, c, rest, false);
        }
        true
    }
    /// A cart as a new entity: its base and cold state into the store and the directory, its body into the level's cart column.
    pub fn admit_new_cart(
        &mut self,
        lp: &mut ServerTurn,
        base: EntityBase,
        cold: ColdBase,
        cart: Minecart,
    ) -> EntityKey {
        let bounds = cart.bounds_at(base.position());
        let kind = base.kind;
        let key = super::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            cold,
            bounds,
            FamilyBody::for_kind(kind),
            &[],
            true,
            move |bodies: &mut LevelBodies, key| {
                bodies.carts.insert(key, cart);
            },
        )
        .expect("a new cart's id and UUID are free in its pinned level");
        self.sync_cart_slots(lp, key);
        key
    }
    /// `MinecartItem.useOn`: a cart on the clicked rail.
    pub(in crate::game::server_side) fn place_minecart(
        &mut self,
        lp: &mut ServerTurn,
        hit: &Hit,
        stack: &ItemStack,
    ) -> bool {
        let Some(kind) = CartKind::from_id(&stack.item) else {
            return false;
        };
        let Some(rail) = self.rail(lp, None, hit.pos[0], hit.pos[1], hit.pos[2]) else {
            return false;
        };
        let offset = if rail.shape.is_slope() { 0.5 } else { 0.0 };
        let at = Vec3::new(
            f64::from(hit.pos[0]) + 0.5,
            f64::from(hit.pos[1]) + 0.0625 + offset,
            f64::from(hit.pos[2]) + 0.5,
        );
        advance_entity_id_counter(&mut self.server.next_entity);
        let id = self.server.next_entity;
        let Some(entity_id) = EntityId::new(id) else {
            return false;
        };
        let base = EntityBase::new(
            entity_id,
            cart_key(kind),
            sunrise_sim::save::random_uuid(),
            at,
            DEFAULT_MAX_AIR,
        );
        let cold = ColdBase::with_random(EntityRandom::own(sunrise_level::random_source::entity()));
        lp.common
            .lv
            .world
            .modified
            .insert((hit.pos[0] >> 4, hit.pos[2] >> 4));
        let key = self.admit_new_cart(lp, base, cold, Minecart::new(kind, at));
        self.apply_item_stack_config(
            lp,
            super::commands::Target::Cart(id),
            kind.id(),
            stack,
            true,
        );
        self.lan_add_joined(lp, key);
        if self.server.serving.is_some() || self.common.options.dedicated.is_some() {
            self.native_vehicle_create(lp, kind.id(), [at.x, at.y, at.z]);
        }
        let below = lp
            .common
            .lv
            .world
            .block(hit.pos[0], hit.pos[1] - 1, hit.pos[2]);
        self.post_block_game_event(
            lp,
            "minecraft:entity_place",
            hit.pos,
            self.sculk_actor(),
            Some(below),
        );
        if !lp.common.pl.creative {
            self.consume_held(lp);
        }
        self.award_stat(lp, "used", &stack.item, 1);
        self.swing_arm(lp);
        true
    }
    /// `AbstractMinecart.push` from each player walking into a cart (`LivingEntity.pushEntities`), then from each mob.
    pub fn push_carts(&mut self, lp: &mut ServerTurn) {
        if lp.common.lv.bodies.carts.is_empty() {
            return;
        }
        let mut scratch = std::mem::take(&mut self.server.cart_push_scratch);
        scratch.pushers.clear();
        scratch.near.clear();
        if self.server_acting_vehicle_id(lp).is_none()
            && let Some(p) = lp.common.pl.player.as_ref()
        {
            scratch.pushers.push((p.position, p.bounds()));
        }
        if let Some(host) = self.server.lan.as_ref() {
            let players = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            let level = lp.lv.hub_level();
            for g in host
                .hub
                .guests
                .iter()
                .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &players))
                .filter(|g| {
                    host.hub.here(level, g)
                        && g.loaded
                        && !g.body.death.dead
                        && !g.spectator()
                        && self.server_player_vehicle_id(lp, g.row.player).is_none()
                })
            {
                let [x, y, z] = g.position();
                scratch.pushers.push((Vec3::new(x, y, z), g.bounds()));
            }
        }
        let has_mobs = !lp.common.lv.bodies.mobs.is_empty();
        if !scratch.pushers.is_empty() || has_mobs {
            scratch.rebuild(&lp.common.lv.store, &lp.common.lv.bodies.carts);
            let pushers = std::mem::take(&mut scratch.pushers);
            for &(feet, bb) in &pushers {
                self.cart_grid_candidates(&mut scratch, bb);
                for k in 0..scratch.near.len() {
                    let cart = scratch.keys[scratch.near[k] as usize];
                    self.player_pushes_cart(lp, cart, feet, bb);
                }
            }
            scratch.pushers = pushers;
            scratch.pushers.clear();
            if has_mobs {
                self.push_carts_from_mobs(lp, &mut scratch);
            }
            scratch.near.clear();
        }
        self.server.cart_push_scratch = scratch;
    }
    /// Fill `scratch.near` with the grid's carts that may meet `bb`, or every cart when the grid cannot say.
    fn cart_grid_candidates(&self, scratch: &mut CartPushScratch, bb: Aabb) {
        if !scratch.grid.candidates(bb, &mut scratch.near) {
            scratch.near.clear();
            scratch.near.extend(0..scratch.keys.len() as u32);
        }
    }
    /// `AbstractMinecart.push(player)`: the cart loses the push, the player's own copy is not touched.
    fn player_pushes_cart(&mut self, lp: &mut ServerTurn, cart: EntityKey, feet: Vec3, bb: Aabb) {
        let (Some(base), Some(bounds)) = (
            lp.common.lv.store.base(cart),
            lp.common.lv.store.bounds(cart),
        ) else {
            return;
        };
        if !bb.intersects(bounds) {
            return;
        }
        let (mut xa, mut za) = (feet.x - base.position().x, feet.z - base.position().z);
        let dd = xa * xa + za * za;
        if dd < f64::from(1.0e-4f32) {
            return;
        }
        let d = dd.sqrt();
        let pow = (1.0 / d).min(1.0);
        xa = xa / d * pow * f64::from(0.1f32) * 0.5;
        za = za / d * pow * f64::from(0.1f32) * 0.5;
        let v = base.velocity;
        self.put_body_velocity(lp, cart, Vec3::new(v.x - xa, v.y, v.z - za));
    }
    /// `AbstractMinecart.push(mob)` from each mob walking into a cart: the cart gets the push and a mob that carries no one a quarter of it back; bats push nothing.
    fn push_carts_from_mobs(&mut self, lp: &mut ServerTurn, scratch: &mut CartPushScratch) {
        let pushers: Vec<(EntityKey, Vec3, Aabb)> = {
            let at = crate::game::server_side::ServerAtRef { g: self, lp: &*lp };
            let teams = at.teams_view();
            let store = &lp.common.lv.store;
            lp.common
                .lv
                .bodies
                .mobs
                .iter()
                .filter_map(|(key, m)| {
                    let base = store.base(key).filter(|b| !b.is_removed())?;
                    (sunrise_sim::mobs::mob_synced_ref(store, key).is_some_and(|s| s.alive())
                        && m.species() != Species::Bat
                        && pushable_by(teams.of(Who::Mob(base.id.get())), None, true))
                    .then(|| (key, base.position(), m.bounds(base)))
                })
                .collect()
        };
        for (mob, feet, bb) in pushers {
            self.cart_grid_candidates(scratch, bb);
            for k in 0..scratch.near.len() {
                let cart = scratch.keys[scratch.near[k] as usize];
                self.mob_pushes_cart(lp, mob, cart, feet, bb);
            }
        }
    }
    fn mob_pushes_cart(
        &mut self,
        lp: &mut ServerTurn,
        mob: EntityKey,
        cart: EntityKey,
        feet: Vec3,
        bb: Aabb,
    ) {
        let store = &lp.common.lv.store;
        let (mob_at, cart_at) = (ServerOccupant::Entity(mob), ServerOccupant::Entity(cart));
        if store.riding().vehicle_of(mob_at) == Some(cart_at) {
            return;
        }
        let (Some(cart_base), Some(cart_bounds), Some(mob_base)) =
            (store.base(cart), store.bounds(cart), store.base(mob))
        else {
            return;
        };
        if !bb.intersects(cart_bounds) {
            return;
        }
        let Some((xa, za)) = cart_push_from(feet, cart_base.position()) else {
            return;
        };
        let carries = store.riding().has_passengers(mob_at);
        let (cart_velocity, mob_velocity, mob_id) =
            (cart_base.velocity, mob_base.velocity, mob_base.id.get());
        let pushable = lp.common.lv.bodies.mobs.get(mob).is_some_and(|m| {
            let synced = sunrise_sim::mobs::mob_synced_ref(store, mob);
            synced.is_some_and(|s| m.pushable(s, mob_id, &self.mob_rides(lp)))
        });
        self.put_body_velocity(
            lp,
            cart,
            Vec3::new(cart_velocity.x - xa, cart_velocity.y, cart_velocity.z - za),
        );
        if pushable && !carries {
            self.put_body_velocity(
                lp,
                mob,
                Vec3::new(
                    mob_velocity.x + xa / 4.0,
                    mob_velocity.y,
                    mob_velocity.z + za / 4.0,
                ),
            );
        }
    }
    /// `OldMinecartBehavior.pushAndPickupEntities` for carts, at the end of cart `key`'s own tick: each other cart in its box gets `push(cart key)`, then the mobs it meets.
    pub fn push_from_cart(&mut self, lp: &mut ServerTurn, key: EntityKey, index: &mut CartIndex) {
        let Some(bounds) = lp.common.lv.store.bounds(key) else {
            return;
        };
        let reach = f64::from(0.2f32);
        let hitbox = bounds.inflate(Vec3::new(reach, 0.0, reach));
        self.push_carts_in(lp, key, hitbox, index, false);
        self.pickup_from_cart(lp, key);
    }
    /// Each other cart in `hitbox` gets `push(cart key)`: `pushOtherMinecart` along cart `key`'s facing only, or under `new` (`minecart_improvements`) from its own movement in any direction. True when a cart was in it.
    fn push_carts_in(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        hitbox: Aabb,
        index: &mut CartIndex,
        new: bool,
    ) -> bool {
        let mut near = std::mem::take(&mut index.near);
        index.carts_near(
            &lp.common.lv.store,
            &lp.common.lv.bodies.carts,
            key,
            hitbox,
            &mut near,
        );
        let allowed = self.cart_push_allowed(lp, key, &near, new);
        let mut pushed = false;
        for (k, &other_key) in near.iter().enumerate() {
            if !allowed[k] || other_key == key {
                continue;
            }
            let store = &lp.common.lv.store;
            let (Some(this_bounds), Some(this), Some(other)) = (
                store.bounds(other_key),
                store.base(other_key),
                store.base(key),
            ) else {
                continue;
            };
            if !hitbox.intersects(this_bounds) {
                continue;
            }
            pushed = true;
            let (this_kind, this_yaw) = lp
                .common
                .lv
                .bodies
                .carts
                .get(other_key)
                .map_or((CartKind::Rideable, 0.0), |c| (c.kind, c.yaw));
            let other_kind = lp
                .common
                .lv
                .bodies
                .carts
                .get(key)
                .map_or(CartKind::Rideable, |c| c.kind);
            let (this_pos, other_pos) = (this.position(), other.position());
            let (mut xa, mut za) = (other_pos.x - this_pos.x, other_pos.z - this_pos.z);
            let dd = xa * xa + za * za;
            if dd < f64::from(1.0e-4f32) {
                continue;
            }
            let d = dd.sqrt();
            xa /= d;
            za /= d;
            let pow = (1.0 / d).min(1.0);
            xa = xa * pow * f64::from(0.1f32) * 0.5;
            za = za * pow * f64::from(0.1f32) * 0.5;
            // pushOtherMinecart (old movement): only along this cart's facing.
            if !new {
                let dir = glam::DVec2::new(other_pos.x - this_pos.x, other_pos.z - this_pos.z)
                    .normalize_or_zero();
                let r = f64::from(this_yaw * 0.017453292f32);
                let facing = glam::DVec2::new(f64::from(trig::cos(r)), f64::from(trig::sin(r)))
                    .normalize_or_zero();
                if dir.dot(facing).abs() < f64::from(0.8f32) {
                    continue;
                }
            }
            let (mt, mo) = (this.velocity, other.velocity);
            let (ft, fo) = (
                this_kind == CartKind::Furnace,
                other_kind == CartKind::Furnace,
            );
            let (nt, no) = if fo && !ft {
                (
                    Vec3::new(mt.x * 0.2 + (mo.x - xa), mt.y, mt.z * 0.2 + (mo.z - za)),
                    Vec3::new(mo.x * 0.95, mo.y, mo.z * 0.95),
                )
            } else if !fo && ft {
                (
                    Vec3::new(mt.x * 0.95, mt.y, mt.z * 0.95),
                    Vec3::new(mo.x * 0.2 + (mt.x + xa), mo.y, mo.z * 0.2 + (mt.z + za)),
                )
            } else {
                let (xdd, zdd) = ((mo.x + mt.x) / 2.0, (mo.z + mt.z) / 2.0);
                (
                    Vec3::new(mt.x * 0.2 + (xdd - xa), mt.y, mt.z * 0.2 + (zdd - za)),
                    Vec3::new(mo.x * 0.2 + (xdd + xa), mo.y, mo.z * 0.2 + (zdd + za)),
                )
            };
            self.put_body_velocity(lp, other_key, nt);
            self.put_body_velocity(lp, key, no);
        }
        index.near = near;
        pushed
    }
    /// The carts (as `near` holds them) that cart `key` pushes, as `EntitySelector.pushableBy(cart)` filters them: a rideable cart keeps only what its own team's and the target's collision rules allow, under `new` (`NewMinecartBehavior.pushEntities`) at any speed and otherwise (`OldMinecartBehavior.pushAndPickupEntities`) only while moving; any other cart pushes every minecart in its box.
    fn cart_push_allowed(
        &self,
        lp: &ServerTurn,
        key: EntityKey,
        near: &[EntityKey],
        new: bool,
    ) -> Vec<bool> {
        let v = cart_velocity(lp, key);
        let filtered = lp
            .common
            .lv
            .bodies
            .carts
            .get(key)
            .is_some_and(|c| c.kind == CartKind::Rideable)
            && (new || v.x * v.x + v.z * v.z >= 0.01);
        if !filtered {
            return vec![true; near.len()];
        }
        let own = cart_id(lp, key).and_then(|id| self.team_with_owner(lp, id, || None));
        near.iter()
            .map(|&target| {
                let team = cart_id(lp, target).and_then(|id| self.team_with_owner(lp, id, || None));
                pushable_by(own, team, true)
            })
            .collect()
    }
    /// Runs `push_from_cart` for the cart `id` being ticked (`c` is a copy of the stored one): the stored cart takes `c` for the push and `c` takes back what the push changed. The rolled loot stays with `c`: the stored cart is without it for the whole tick, and a mineshaft's chest cart carries its whole roll as NBT. A legacy cart a block hurt broke in this tick pushes from its row, still listed but removed ([`Self::with_ticked_cart_row`]).
    pub(in crate::game::server_side) fn push_from_ticked_cart(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        id: u32,
        c: &mut Minecart,
        index: &mut CartIndex,
    ) {
        if self.hurt_broke(id) {
            self.with_ticked_cart_row(lp, key, c, |game, lp| game.push_from_cart(lp, key, index));
            return;
        }
        if !lp.common.lv.bodies.carts.contains(key) {
            return;
        }
        let loot = c.loot.take();
        if !self.common.store_cart_back(&mut lp.common, key, c.clone()) {
            return;
        }
        self.push_from_cart(lp, key, index);
        if let Some(stored) = lp.common.lv.bodies.carts.get(key) {
            *c = stored.clone();
        }
        c.loot = loot;
    }
    /// `NewMinecartBehavior.MinecartStep`: wire rotations use ROTATION_BYTE.
    pub(in crate::game::server_side) fn record_cart_step(
        c: &mut Minecart,
        position: Vec3,
        velocity: Vec3,
        weight: f32,
    ) {
        use sunrise_protocol::buf::pack_degrees;
        c.lerp_steps
            .push(sunrise_protocol::packets::play::MinecartStep {
                position: position.components(),
                movement: velocity.components(),
                yaw: pack_degrees(c.yaw),
                pitch: pack_degrees(c.pitch),
                weight,
            });
    }
    /// `AbstractMinecart.getRedstoneDirection`: which way a powered rail pushes a resting cart.
    pub fn redstone_direction(&self, lp: &ServerTurn, pos: [i32; 3], shape: Shape) -> Vec3 {
        let (dx, dz) = match shape {
            Shape::NorthSouth => (0, 1),
            Shape::EastWest => (1, 0),
            _ => return Vec3::ZERO,
        };
        if self.conductor(lp, pos[0] - dx, pos[1], pos[2] - dz) {
            Vec3::new(f64::from(dx), 0.0, f64::from(dz))
        } else if self.conductor(lp, pos[0] + dx, pos[1], pos[2] + dz) {
            Vec3::new(f64::from(-dx), 0.0, f64::from(-dz))
        } else {
            Vec3::ZERO
        }
    }
    /// `NewMinecartBehavior.setRotation`: preserve the cart's facing when motion reverses, including the pitch sign on a slope.
    pub(in crate::game::server_side) fn set_cart_rotation(
        c: &mut Minecart,
        mut yaw: f32,
        mut pitch: f32,
    ) {
        if (175.0..=185.0).contains(&f64::from((yaw - c.yaw).abs())) {
            c.flipped = !c.flipped;
            yaw -= 180.0;
            pitch = -pitch;
        }
        c.yaw = yaw % 360.0;
        c.pitch = pitch.clamp(-45.0, 45.0) % 360.0;
    }
    /// `AbstractMinecart.tick` for the cart `key`; returns false once it is gone. The block hurts of its passes land as they come ([`Self::hurt_ticked_cart`]); when one took the cart out of the level, `ServerState::broken_cart` names it afterwards, and its row, which stayed listed (removed) for the rest of the tick, leaves it now.
    pub fn tick_cart(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
        intent: [f64; 2],
        index: &mut CartIndex,
    ) -> bool {
        let Some(id) = cart_id(lp, key) else {
            return false;
        };
        let alive = self.tick_cart_steps(lp, key, id, c, intent, index);
        self.put_cart_pose(lp, key, c);
        if self
            .server
            .broken_cart
            .as_ref()
            .is_some_and(|b| b.id == id && b.kept)
        {
            let target = super::commands::Target::Cart(id);
            {
                self.edit_server(lp).clear_life_bits(
                    key,
                    sunrise_sim::store::entity_store::RuntimeBits::REMOVAL_PENDING,
                );
                lp.common
                    .lv
                    .persist
                    .removals
                    .retain(|&(entry, entry_key)| entry != target && entry_key != Some(key));
            }
            // Unless taken out meanwhile, the row leaves holding the cart as its tick left it.
            let notified = sunrise_gameplay_common::game::resident_memory::take_vehicle_notified(
                &mut self.edit_server(lp),
                id,
            );
            if notified {
                // The tick has ended: the row may leave now.
                let held = self.server.broken_cart.take();
                self.with_ticked_cart_row(lp, key, c, |game, lp| {
                    game.take_destroyed_vehicle_row(lp, target, id);
                });
                self.server.broken_cart = held;
            }
        }
        alive
    }
    /// [`Self::tick_cart`] before a broken cart's row leaves the list; `id` is the cart's wire id.
    fn tick_cart_steps(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
        id: u32,
        c: &mut Minecart,
        intent: [f64; 2],
        index: &mut CartIndex,
    ) -> bool {
        self.server.broken_cart = None;
        c.tick_count += 1;
        c.previous = cart_position(lp, key);
        c.previous_yaw = c.yaw;
        c.previous_pitch = c.pitch;
        if c.hurt_time > 0 {
            c.hurt_time -= 1;
        }
        if c.damage > 0.0 {
            c.damage -= 1.0;
        }
        let improved = self.minecart_improvements();
        if improved && c.first_tick {
            let pos = self.rail_block(lp, cart_position(lp, key), true);
            if let Some(rail) = self.rail(lp, Some(id), pos[0], pos[1], pos[2]) {
                c.on_rails = true;
                self.adjust_cart_to_rails(lp, key, c, pos, rail.shape);
            } else {
                c.on_rails = false;
            }
        }
        let gravity = c.get_gravity();
        let v = cart_velocity(lp, key);
        self.put_body_velocity(lp, key, Vec3::new(v.x, v.y - gravity, v.z));
        // A hurt-broken cart ticks on, minus later passes and track steps; other removals end it.
        if improved {
            if !self.move_along_track_new(lp, key, c, intent, index) && !self.hurt_broke(id) {
                return false;
            }
        } else {
            let pos = self.rail_block(lp, cart_position(lp, key), false);
            let rail = self.rail(lp, Some(id), pos[0], pos[1], pos[2]);
            c.on_rails = rail.is_some();
            if let Some(rail) = rail {
                if !self.move_along_track(lp, key, c, pos, &rail, intent) && !self.hurt_broke(id) {
                    return false;
                }
                self.note_cart_pass(lp, id, pos);
                if &*rail.name == "minecraft:activator_rail" {
                    self.activate_cart(lp, key, c, rail.powered);
                    if !self.run_activated_command(lp, key, c, index) {
                        return false;
                    }
                }
            } else if !self.come_off_track(lp, key, c, index) && !self.hurt_broke(id) {
                return false;
            }
        }
        // `isInLava` below still reads the first tick's `firstTick`.
        let first_tick = std::mem::replace(&mut c.first_tick, false);
        if !improved {
            c.pitch = 0.0;
            let position = self.ticked_position(lp, key, id);
            let (xd, zd) = (c.previous.x - position.x, c.previous.z - position.z);
            if xd * xd + zd * zd > 0.001 {
                c.yaw = sunrise_core::geometry::trig::atan2_degrees_double(zd, xd);
                if c.flipped {
                    c.yaw += 180.0;
                }
            }
            let diff = mth::wrap_degrees_f32(c.yaw - c.previous_yaw);
            if !(-170.0..170.0).contains(&diff) {
                c.yaw += 180.0;
                c.flipped = !c.flipped;
            }
            c.yaw %= 360.0;
            c.pitch %= 360.0;
        }
        if !improved && !self.hurt_broke(id) {
            let here = cart_position(lp, key);
            if !self.cart_block_effects(lp, key, c, here, true) && !self.hurt_broke(id) {
                return false;
            }
        }
        // `OldMinecartBehavior.tick` pushes and picks up here, a broken cart too; `NewMinecartBehavior` in its moves.
        let broken = self.hurt_broke(id);
        if !improved {
            self.push_from_ticked_cart(lp, key, id, c, index);
        }
        let position = self.ticked_position(lp, key, id);
        let bounds = c.bounds_at(position);
        let mut velocity = cart_velocity(lp, key);
        let (water, lava, _) = sunrise_sim::entities::update_entity_fluids(
            bounds,
            position,
            bounds.max_position().y,
            &mut velocity,
            &lp.common.lv.world,
            &self.common.res.motion().fluids,
            &self.common.loop_context,
        );
        self.put_body_velocity(lp, key, velocity);
        c.in_water = water > 0.0;
        if c.in_water {
            c.fall_distance = 0.0;
        }
        // `isInLava` is false on the first tick.
        if lava > 0.0 && !first_tick {
            if broken {
                self.broken_cart_lava_hurt(lp, key, id, c);
            } else if !self.cart_in_lava(lp, key, c) && !self.hurt_broke(id) {
                return false;
            }
        }
        // `MinecartFurnace`/`TNT`/`Spawner` ticks follow `super.tick()` with no `isAlive` check.
        let broken = self.hurt_broke(id);
        let position = self.ticked_position(lp, key, id);
        let bounds = c.bounds_at(position);
        let velocity = cart_velocity(lp, key);
        if !broken {
            self.entity_powder_snow_particles(lp, c.previous, position, bounds, velocity, false);
        }
        match c.kind {
            CartKind::Furnace => {
                if c.fuel > 0 {
                    c.fuel -= 1;
                }
                if c.fuel <= 0 {
                    c.push = Vec3::ZERO;
                }
                if c.fuel > 0
                    && let Some(random) = lp.common.lv.store.random_mut(key)
                {
                    let _ = random.next_int_bound(4);
                }
            }
            CartKind::Tnt => {
                if c.fuse > 0 {
                    c.fuse -= 1;
                } else if c.fuse == 0 {
                    let speed = velocity.x * velocity.x + velocity.z * velocity.z;
                    if self.explode_cart(lp, key, c, speed) {
                        return false;
                    }
                }
                let speed = velocity.horizontal_distance_squared();
                if tnt_ignites_by_collision(c.ground.horizontal_collision, speed)
                    && self.explode_cart(lp, key, c, speed)
                {
                    return false;
                }
            }
            CartKind::Spawner => {
                if !broken
                    && c.spawner.as_ref().is_some_and(|s| s.spawn_delay <= 0)
                    && (mod_api::__private::listened(mod_api::HookId::MobSpawnPositionCheck)
                        || mod_api::__private::listened(mod_api::HookId::FinalizeSpawn))
                    && let Some(stored) = lp.common.lv.bodies.carts.get_mut(key)
                {
                    // The stored cart takes the fluid state for the shared spawner hooks; mutable hooks cannot touch it until the tick finishes.
                    stored.in_water = c.in_water;
                    stored.fall_distance = c.fall_distance;
                }
                if let Some(mut spawner) = c.spawner.take() {
                    let block = (
                        position.x.floor() as i32,
                        position.y.floor() as i32,
                        position.z.floor() as i32,
                    );
                    let _ = self.server_tick_spawner_of(lp, block, &mut spawner, Some(id));
                    c.spawner = Some(spawner);
                }
            }
            _ => {}
        }
        !broken
    }
    /// The rider's tick: the cart moves with the rider's input as its push.
    pub fn tick_cart_riding(&mut self, lp: &mut ServerTurn, keys: Keys) -> bool {
        let vehicle = self.server_acting_vehicle_id(lp);
        let Some(key) = vehicle.and_then(|wire| cart_key_of_wire(lp, wire)) else {
            return false;
        };
        if keys.shift {
            self.dismount_cart(lp, key);
            return true;
        }
        let left = f64::from(i8::from(keys.left) - i8::from(keys.right));
        let forward = f64::from(i8::from(keys.forward) - i8::from(keys.backward));
        let input = sunrise_core::geometry::Vec3::new(left, 0.0, forward);
        let v = sunrise_world::living_air::input_vector(input, 1.0, lp.common.pl.yaw);
        let intent = [v.x, v.z];
        #[cfg_attr(not(feature = "state-digest"), allow(unused_variables))]
        let (Some(id), Some(kind)) = (
            cart_id(lp, key),
            lp.common.lv.bodies.carts.get(key).map(|c| c.kind.id()),
        ) else {
            return false;
        };
        crate::game::record_turn!(lp.common.lv.dim(), id, kind, None);
        let result = section_steps::tick_riding(lp, self, key, intent);
        // A block hurt that broke the cart in its tick ends the ride's turn.
        if self.server.broken_cart.take().is_some_and(|b| b.id == id) {
            return true;
        }
        let Some((alive, cart_step, player_step)) = result else {
            return true;
        };
        section_steps::tell(lp, self, id, cart_step);
        section_steps::tell_player(lp, self, player_step);
        if alive
            && self.server_acting_vehicle_id(lp).is_none()
            && lp.common.lv.bodies.carts.contains(key)
        {
            self.dismount_cart(lp, key);
        }
        true
    }
    /// `AbstractMinecart.tick` as one scheduled turn; a cart a player rides ticks with its rider.
    pub fn tick_cart_body(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        let (Some(id), Some(kind)) = (
            cart_id(lp, key),
            lp.common.lv.bodies.carts.get(key).map(|c| c.kind.id()),
        ) else {
            return Ok(());
        };
        let ridden = self.server_acting_vehicle_id(lp) == Some(id)
            || lp
                .common
                .lv
                .store
                .riding()
                .passengers_of(ServerOccupant::Entity(key))
                .iter()
                .any(|rider| rider.player().is_some());
        if !ridden {
            sunrise_threads::work::set_entity(sunrise_threads::work::entity_id(kind));
            let mut index = std::mem::take(&mut self.server.cart_index);
            let game_time = self.level_data.game_time;
            if index.stamp != Some(game_time) {
                index.forget_carts();
                index.stamp = Some(game_time);
            }
            let step = section_steps::tick(lp, self, key, &mut index);
            // A cart a block hurt removed tells no section step; the turn's `entity_tick_post` still follows.
            let broke = self.server.broken_cart.take().is_some_and(|b| b.id == id);
            if !broke && lp.common.lv.bodies.carts.contains(key) {
                section_steps::tell(lp, self, id, step);
            }
            self.server.cart_index = index;
            sunrise_threads::work::clear_work();
        }
        Ok(())
    }
    pub(in crate::game::server_side) fn unpack_cart_loot(
        &mut self,
        lp: &mut ServerTurn,
        key: EntityKey,
    ) {
        let Some(id) = cart_id(lp, key) else {
            return;
        };
        self.unpack_loot(
            lp,
            sunrise_gameplay_common::game::container_loot_level::LootTarget::Cart(id),
            self.native_acting_player(lp),
        );
    }
}

#[cfg(any(test, feature = "test-support"))]
#[path = "minecarts/minecart_tnt_tests_server.rs"]
pub mod minecart_tnt_tests;

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::cart_rails::CartRailsGameExt1 as _;

use sunrise_gameplay_common::game::entity_common::EntityCommonGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

use sunrise_gameplay_common::game::scoreboard_common::CommonGameExt1 as _;

use sunrise_gameplay_common::game::minecarts::MinecartRailGameExt as _;
