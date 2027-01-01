//! Dropped items and experience orbs: their turns (`tick_item_body`, `tick_orb_body`, `tick_experience`), the stacks a destroyed container lets fall, and spawning and merging orbs.
use super::*;
use crate::game::deflect::with_flag;
use crate::game::server_side::lan_entities::advance_entity_id_counter;
use sunrise_gameplay_common::game::collision_source::Mover;
use sunrise_gameplay_common::game::creatures;
use sunrise_sim::store::{
    base::{BaseFlags, EntityBase, RemovalReason, SHARED_FLAG_ON_FIRE},
    classes_generated::{EntityC, ExperienceOrbC, ItemEntityC},
    cold::ColdBase,
    entity_store::{ExperienceOrbBody, FamilyBody},
    family::Family,
    key::EntityKey,
    occupant::ServerOccupant,
    query::{FamilyTest, QueryControl, QueryHit, QueryRoute},
    synced::family_slots::FamilySynced,
};

/// The base row fields a dropped body's turn reads and writes back once.
struct BodyState {
    pos: Vec3,
    vel: Vec3,
    fall: f64,
    fire: i32,
    ticks: u32,
    on_ground: bool,
}

impl BodyState {
    fn of(base: &EntityBase) -> Self {
        Self {
            pos: base.position(),
            vel: base.velocity,
            fall: base.fall_distance,
            fire: base.fire_ticks,
            ticks: base.tick_count,
            on_ground: false,
        }
    }
}

fn entity_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    match lp.common.lv.store.by_id(mod_api::EntityId::new(id)?)? {
        ServerOccupant::Entity(key) => Some(key),
        ServerOccupant::Player(_) => None,
    }
}

fn body_live(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> bool {
    lp.common
        .lv
        .store
        .base(key)
        .is_some_and(|base| !base.is_removed())
}

fn orbs_in(lp: &crate::game::server_side::ServerTurn, area: Aabb) -> Vec<EntityKey> {
    let mut keys = Vec::new();
    lp.common.lv.store.visit(
        area,
        QueryRoute::Typed {
            test: &FamilyTest(Family::Orb),
            max: 0,
        },
        |hit| {
            if let QueryHit::Occupant(ServerOccupant::Entity(key)) = hit {
                keys.push(key);
            }
            QueryControl::Continue
        },
    );
    keys
}

fn mergeable(item: &ItemEntity, age: i32, max_stack: u32) -> bool {
    item.stack.count > 0
        && &*item.stack.item != "minecraft:air"
        && item.pickup_delay != ItemEntity::INFINITE_PICKUP_DELAY
        && age != ItemEntity::INFINITE_LIFETIME
        && age < ItemEntity::LIFETIME
        && item.stack.count < max_stack
}

impl crate::game::ServerGame<'_> {
    /// An item that joined during this tick's entity pass: it first ticks on the next one.
    pub fn joined_during_entity_pass(&self, id: u32) -> bool {
        id > self.server.ticked_entities_through || self.server.contact_drops.contains(&id)
    }

    /// `ItemEntity.tick` after `baseTick`: the move and its block contacts, `mergeWithNeighbours`, then expiry.
    pub fn tick_item_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> std::io::Result<()> {
        let merging = self.common.is_logical_server();
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return Ok(());
        };
        let id = base.id.get();
        if !lp.common.lv.bodies.items.contains(key)
            || (merging && self.joined_during_entity_pass(id))
        {
            return Ok(());
        }
        let update_hook =
            merging && mod_api::__private::has_part_hook(mod_api::HookId::OnEntityItemUpdate);
        if update_hook && self.item_update_halts(lp, key) {
            return Ok(());
        }
        let Some(item) = lp
            .common
            .lv
            .bodies
            .items
            .get(key)
            .filter(|_| body_live(lp, key))
        else {
            return Ok(());
        };
        if item.stack.count == 0 || &*item.stack.item == "minecraft:air" {
            self.discard_item_body(lp, key, "discarded");
            return Ok(());
        }
        self.tick_saved_invulnerable_time(lp, id);
        let void = f64::from(lp.common.lv.world.shape.min_y - 64);
        let Some(mut item) = lp.common.lv.bodies.items.remove(key) else {
            return Ok(());
        };
        let mut state = BodyState::of(
            lp.common
                .lv
                .store
                .base(key)
                .expect("a live item has a base"),
        );
        let reach = item
            .bounds_at(state.pos)
            .expand_towards(state.vel)
            .inflate(Vec3::new(1.0, 1.0, 1.0));
        let mut nearby = Vec::new();
        let mut obstacles =
            sunrise_sim::entities::ObstacleGrid::new(self.entity_collisions(lp, Mover::Passive));
        obstacles.near(reach, &mut nearby);
        let no_physics = merging
            && item.inside_block(
                id,
                state.pos,
                &lp.common.lv.world,
                self.common.collision,
                &nearby,
                Some(lp.common.lv.border.geometry()),
            );
        let escape_speed = no_physics.then(|| {
            lp.common
                .lv
                .store
                .random_mut(key)
                .map_or(0.0, |random| random.next_float())
                * 0.2
                + 0.1
        });
        let mut entered = Vec::new();
        let (alive, discarded) = self.tick_item_with_block_contacts(
            lp,
            &mut item,
            id,
            (
                &mut state.pos,
                &mut state.vel,
                &mut state.fall,
                &mut state.fire,
                &mut state.ticks,
            ),
            escape_speed,
            &nearby,
            false,
            &mut |splash| entered.push(splash),
        );
        state.on_ground = item.ground.on_ground;
        let (previous, health, age, bounds) = (
            item.previous,
            item.health,
            item.age,
            item.bounds_at(state.pos),
        );
        let stack_item = item.stack.item.clone();
        lp.common.lv.bodies.items.insert(key, item);
        self.commit_body_state(lp, key, &state);
        self.sync_item_slots(lp, key, false);
        for splash in entered {
            if let sunrise_sim::entities::ItemSplash::Sound { at, volume, pitch } = splash {
                self.server_play_sound("minecraft:entity.generic.splash", at, volume, pitch);
            }
        }
        if discarded {
            let destroyed = merging
                && health <= 0
                && mod_api::__private::item_listens(mod_api::HookId::ItemDestroyed, &stack_item);
            let damage_type = self
                .server
                .item_destroyed_damage
                .take_if(|(destroyed_id, _)| *destroyed_id == id)
                .map(|(_, ty)| ty);
            if destroyed {
                let damage_type = damage_type.unwrap_or_else(|| "minecraft:generic".to_owned());
                let drops = self.destroy_item_entity_drops(lp, key, &damage_type);
                self.discard_item_body(lp, key, "discarded");
                self.spawn_destroyed_contents(
                    lp,
                    drops.into_iter().map(|stack| (stack, state.pos)).collect(),
                );
            } else {
                self.discard_item_body(lp, key, "discarded");
            }
            return Ok(());
        }
        if merging && !no_physics {
            self.item_landing_event(lp, id, previous, state.pos, state.on_ground);
            self.entity_powder_snow_particles(lp, previous, state.pos, bounds, state.vel, false);
        }
        if merging {
            let tops: Vec<_> = sunrise_sim::motion::bubble_column_surfaces(
                &lp.common.lv.world,
                self.common.pack.assets.registry,
                self.common.res.facts(),
                self.common.collision,
                bounds,
            )
            .into_iter()
            .collect();
            for top in tops {
                self.bubble_column_particles(lp, top);
            }
        }
        let cell = |v: Vec3| (v.x.floor(), v.y.floor(), v.z.floor());
        let rate = if cell(previous) == cell(state.pos) {
            40
        } else {
            2
        };
        if merging
            && (alive || age <= ItemEntity::LIFETIME && state.pos.y >= void)
            && state.ticks.is_multiple_of(rate)
        {
            self.merge_item_neighbours(lp, key, true);
        }
        let mut alive = alive
            || lp
                .common
                .lv
                .bodies
                .items
                .get(key)
                .is_some_and(|item| item.age < item.lifespan && state.pos.y >= void);
        let expiring = merging
            && body_live(lp, key)
            && lp
                .common
                .lv
                .bodies
                .items
                .get(key)
                .is_some_and(|item| item.age >= item.lifespan)
            && state.pos.y >= void;
        if expiring {
            let lifespan = lp.common.lv.bodies.items.get(key).map_or(0, |i| i.lifespan);
            let mut extra_life = 0;
            if mod_api::__private::listened(mod_api::HookId::ItemExpire)
                && let Some(epoch) = self.common.native_lifecycle.epoch()
            {
                let item = mod_api::ItemEntityRef::new(mod_api::EntityRef::new(
                    epoch,
                    mod_api::EntityId::new(id).expect("a live item has a wire id"),
                    mod_api::Incarnation::ENTITY,
                ));
                self.native_item_expire(lp, item, &mut extra_life);
            }
            if !body_live(lp, key) {
                return Ok(());
            }
            let Some(item) = lp.common.lv.bodies.items.get_mut(key) else {
                return Ok(());
            };
            item.lifespan = lifespan
                .wrapping_add(extra_life)
                .clamp(0, ItemEntity::MAX_LIFESPAN);
            alive = item.age < item.lifespan && state.pos.y >= void && item.stack.count > 0;
        }
        if !alive || !body_live(lp, key) {
            self.discard_item_body(lp, key, "discarded");
            return Ok(());
        }
        let Some(now) = lp.common.lv.store.base(key).map(|base| base.position()) else {
            return Ok(());
        };
        let live = self.entity_section_step_visible(
            lp,
            id,
            [previous.x, previous.y, previous.z],
            [now.x, now.y, now.z],
        );
        if !live {
            self.discard_item_body(lp, key, "discarded");
        }
        Ok(())
    }

    /// Mirrors a dropped item's fire flag and gravity into its synced slots, and its stack (`DATA_ITEM`) when `stack_changed`.
    pub(in crate::game) fn sync_item_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        stack_changed: bool,
    ) {
        let Some(item) = lp.common.lv.bodies.items.get(key) else {
            return;
        };
        let (fire, no_gravity) = (item.synced_fire, item.no_gravity);
        let stack = stack_changed.then(|| item.stack.clone());
        if let Some(stack) = stack {
            self.assign_item_stack(lp, key, &stack);
        }
        let mut edit = self.edit_server(lp);
        let Some(mut synced) = edit.synced(ServerOccupant::Entity(key)) else {
            return;
        };
        if let Some(mut view) = synced.view::<EntityC>() {
            let on_fire = SHARED_FLAG_ON_FIRE as i8;
            let flags = view.get(EntityC::DATA_SHARED_FLAGS_ID);
            let flags = if fire {
                flags | on_fire
            } else {
                flags & !on_fire
            };
            view.set(EntityC::DATA_SHARED_FLAGS_ID, flags);
            view.set(EntityC::DATA_NO_GRAVITY, no_gravity);
        }
    }

    /// `ItemEntity.setItem`: the synced `DATA_ITEM` takes `stack` as a distinct value.
    pub(in crate::game) fn assign_item_stack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        stack: &ItemStack,
    ) {
        let assign = self.display_item_assign(&Some(stack.clone()));
        let mut edit = self.edit_server(lp);
        let Some(mut synced) = edit.synced(ServerOccupant::Entity(key)) else {
            return;
        };
        if let Some(mut view) = synced.view::<ItemEntityC>() {
            view.assign(ItemEntityC::DATA_ITEM, assign);
        }
    }

    /// Writes a turn's position, velocity, fall, fire, tick count and ground flag back through the store.
    fn commit_body_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        state: &BodyState,
    ) {
        let mut edit = self.edit_server(lp);
        let _ = edit.set_position(ServerOccupant::Entity(key), state.pos);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            *actor.tick_count_mut() = state.ticks;
            actor.set_velocity(state.vel);
            actor.set_fall_distance(state.fall);
            actor.set_fire_ticks(state.fire);
            actor.set_on_ground(state.on_ground);
        }
    }

    /// `Entity.setSharedFlagOnFire` for the orb `key`: the synced flag follows its fire ticks or visual fire, written only on a change.
    fn sync_orb_fire(&mut self, lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) {
        let mut edit = self.edit_server(lp);
        let on_fire = edit
            .base(key)
            .is_some_and(|b| b.fire_ticks > 0 || b.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
        let Some(mut synced) = edit.synced(ServerOccupant::Entity(key)) else {
            return;
        };
        if let Some(mut view) = synced.view::<EntityC>() {
            let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
            let next = with_flag(shared, SHARED_FLAG_ON_FIRE as i8, on_fire);
            if next != shared {
                view.set(EntityC::DATA_SHARED_FLAGS_ID, next);
            }
        }
    }

    /// `ItemEntity.mergeWithNeighbours` for the item `key`, neighbours from the section query; `age_is_ticked` when its tick already counted this tick's age, never for a teleport arrival (`ItemEntity.teleport`).
    pub(in crate::game) fn merge_item_neighbours(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        age_is_ticked: bool,
    ) {
        // ItemEntity.isMergable asks isAlive: a stack a handle discarded is gone before the removal sweep.
        if crate::game::ordered_tick::entity_removed(lp, key) {
            return;
        }
        let (Some(base), Some(me)) = (
            lp.common.lv.store.base(key),
            lp.common.lv.bodies.items.get(key),
        ) else {
            return;
        };
        let pos = base.position();
        let ticked_age = |item: &ItemEntity, is_me: bool| {
            if is_me && age_is_ticked && item.age != i16::MIN as i32 {
                item.age.wrapping_sub(1)
            } else {
                item.age
            }
        };
        if !mergeable(
            me,
            ticked_age(me, true),
            self.stack_max_size(&me.stack).max(1),
        ) {
            return;
        }
        let area = me.bounds_at(pos).inflate(Vec3::new(0.5, 0.0, 0.5));
        let mut near = Vec::new();
        lp.common.lv.store.visit(
            area,
            QueryRoute::Typed {
                test: &FamilyTest(Family::Item),
                max: 0,
            },
            |hit| {
                if let QueryHit::Occupant(ServerOccupant::Entity(other)) = hit
                    && other != key
                {
                    near.push(other);
                }
                QueryControl::Continue
            },
        );
        for other in near {
            if crate::game::ordered_tick::entity_removed(lp, key) {
                break;
            }
            if crate::game::ordered_tick::entity_removed(lp, other) {
                continue;
            }
            let Some(other_pos) = lp.common.lv.store.base(other).map(|b| b.position()) else {
                continue;
            };
            let Some((this, that)) = lp.common.lv.bodies.items.get_pair_mut(key, other) else {
                continue;
            };
            let (this_max, that_max) = (
                self.stack_max_size(&this.stack).max(1),
                self.stack_max_size(&that.stack).max(1),
            );
            if !that.bounds_at(other_pos).intersects(area) || !mergeable(that, that.age, that_max) {
                continue;
            }
            if this.target != that.target
                || this.stack.count + that.stack.count > that_max
                || !this.stack.same_item_same_components(&that.stack)
            {
                continue;
            }
            // ItemEntity.tryToMerge: the smaller stack goes into the larger, into the other on a tie.
            let this_is_to = that.stack.count < this.stack.count;
            let (to_key, from_key) = if this_is_to {
                (key, other)
            } else {
                (other, key)
            };
            let (to, from, to_max) = if this_is_to {
                (this, that, this_max)
            } else {
                (that, this, that_max)
            };
            let room = i64::from(to_max.min(64)) - i64::from(to.stack.count);
            let moved = room.min(i64::from(from.stack.count));
            let (delay, from_age, to_age) = (
                from.pickup_delay,
                ticked_age(from, !this_is_to),
                ticked_age(to, this_is_to),
            );
            to.stack.count = (i64::from(to.stack.count) + moved) as u32;
            from.stack.count = (i64::from(from.stack.count) - moved) as u32;
            to.pickup_delay = to.pickup_delay.max(delay);
            to.age = to_age
                .min(from_age)
                .wrapping_add(i32::from(this_is_to && age_is_ticked));
            let emptied = from.stack.count == 0;
            self.sync_item_slots(lp, to_key, true);
            if emptied {
                self.discard_item_body(lp, from_key, "discarded");
            } else {
                self.sync_item_slots(lp, from_key, true);
            }
        }
    }

    /// `Entity.discard` of the dropped item `key`: out of the store and its column, mods told.
    #[cfg_attr(not(feature = "state-digest"), allow(unused_variables))]
    pub(in crate::game) fn discard_item_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        reason: &'static str,
    ) -> Option<ItemEntity> {
        let id = lp
            .common
            .lv
            .store
            .base(key)
            .filter(|b| !b.is_removed())?
            .id
            .get();
        self.edit_server(lp).remove(key, RemovalReason::Discarded);
        let item = lp.common.lv.bodies.items.remove(key)?;
        crate::game::record_departure!(lp.common.lv.dim(), id, "minecraft:item", Some(reason));
        self.native_entity_left(lp, id);
        Some(item)
    }

    /// `Entity.discard` of the experience orb `key`: out of the store and its column, mods told.
    #[cfg_attr(not(feature = "state-digest"), allow(unused_variables))]
    pub(in crate::game) fn discard_orb_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        reason: &'static str,
    ) -> Option<ExperienceOrb> {
        let id = lp
            .common
            .lv
            .store
            .base(key)
            .filter(|b| !b.is_removed())?
            .id
            .get();
        self.edit_server(lp).remove(key, RemovalReason::Discarded);
        let orb = lp.common.lv.bodies.orbs.remove(key)?;
        crate::game::record_departure!(
            lp.common.lv.dim(),
            id,
            "minecraft:experience_orb",
            Some(reason)
        );
        self.native_entity_left(lp, id);
        Some(orb)
    }

    /// A hopper takes the dropped item `key` out of the level.
    pub(in crate::game) fn remove_item_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        self.discard_item_body(lp, key, "discarded");
    }

    /// `ExperienceOrb.tick` after `baseTick`: the merge scan, the pull towards a player, the move and its landing.
    pub fn tick_orb_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> std::io::Result<()> {
        if !body_live(lp, key) || !lp.common.lv.bodies.orbs.contains(key) {
            return Ok(());
        }
        let server = self.common.is_logical_server();
        {
            let mut edit = self.edit_server(lp);
            let Some((mut actor, _)) = edit.turn_view(key) else {
                return Ok(());
            };
            *actor.tick_count_mut() = actor.tick_count_mut().wrapping_add(1);
        }
        if server {
            self.merge_orb(lp, key);
            if !body_live(lp, key) {
                return Ok(());
            }
        }
        let followed = self.orb_followed(lp);
        let target = self.orb_target(lp, key, &followed);
        let (Some(base), Some(orb)) = (
            lp.common.lv.store.base(key).filter(|b| !b.is_removed()),
            lp.common.lv.bodies.orbs.get(key),
        ) else {
            return Ok(());
        };
        let id = base.id.get();
        let mut state = BodyState::of(base);
        let reach = orb
            .bounds_at(state.pos)
            .expand_towards(state.vel)
            .inflate(Vec3::new(1.0, 1.0, 1.0));
        let mut nearby = Vec::new();
        let mut obstacles =
            sunrise_sim::entities::ObstacleGrid::new(self.entity_collisions(lp, Mover::Passive));
        obstacles.near(reach, &mut nearby);
        let vanilla = self.saved_refuses_damage(lp, id, "minecraft:lava", false);
        // Asked only on a burn tick: `hurtServer` refuses an invulnerable orb.
        let burn_tick = server && state.fire > 0 && state.fire % 20 == 0;
        // In lava `move_before_fall` skips the burn: the scan only spares mods the ask.
        let asks_mods = burn_tick
            && mod_api::__private::listened(mod_api::HookId::EntityInvulnerabilityCheck)
            && !lp.common.lv.bodies.orbs.get(key).is_some_and(|orb| {
                orb.in_lava_for_base_tick(
                    state.pos,
                    state.vel,
                    state.ticks.saturating_sub(1),
                    &lp.common.lv.world,
                    &self.common.res.motion().fluids,
                    &self.common.loop_context,
                )
            });
        let refuses_burn = burn_tick && {
            let vanilla = self.saved_refuses_damage(lp, id, "minecraft:on_fire", false);
            if asks_mods {
                let source = sunrise_sim::health::HurtSource {
                    damage_type: "minecraft:on_fire",
                    causing: 0,
                    direct: 0,
                    position: None,
                    direct_type: None,
                };
                self.native_nonliving_invulnerable(
                    lp,
                    id,
                    "minecraft:experience_orb",
                    source,
                    vanilla,
                )
            } else {
                vanilla
            }
        };
        if asks_mods && !body_live(lp, key) {
            return Ok(());
        }
        let tick = {
            let side = server_game_side!(lp; self);
            let motion = sunrise_sim::motion::BodyMotion {
                world: &lp.common.lv.world,
                collision: self.common.collision,
                facts: self.common.res.facts(),
                blocks: Some(&self.common.res.motion().blocks),
                context: &self.common.loop_context,
                side: Some(&side),
            };
            let store = &mut lp.common.lv.store;
            let mut next_float = || store.random_mut(key).map_or(0.0, |r| r.next_float());
            let Some(orb) = lp.common.lv.bodies.orbs.get_mut(key) else {
                return Ok(());
            };
            let mut orb_ticks = state.ticks.saturating_sub(1);
            let mut orb_base = sunrise_sim::entities::OrbBase {
                id,
                pos: &mut state.pos,
                vel: &mut state.vel,
                fall_distance: &mut state.fall,
                fire_ticks: &mut state.fire,
                tick_count: &mut orb_ticks,
            };
            let tick = orb.move_before_fall(
                motion,
                &mut orb_base,
                target,
                server,
                refuses_burn,
                &mut next_float,
                Some(lp.common.lv.border.geometry()),
                &self.common.res.motion().fluids,
                &nearby,
            );
            state.ticks = orb_ticks;
            state.on_ground = orb.ground.on_ground;
            tick
        };
        self.commit_body_state(lp, key, &state);
        if server {
            self.orb_fall(lp, key, tick.step, tick.movement.effect);
        }
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return Ok(());
        };
        state = BodyState {
            on_ground: state.on_ground,
            ..BodyState::of(base)
        };
        let Some(response) = lp.common.lv.bodies.orbs.get(key).map(|orb| {
            orb.move_restitution(
                self.common.body_motion(&lp.common, &game_side!(lp; self)),
                id,
                state.vel,
                state.fall,
                tick,
            )
        }) else {
            return Ok(());
        };
        let entity = (id, "minecraft:experience_orb");
        let mut velocity = self.finish_body_restitution(lp, entity, state.pos, response);
        let Some((footprint, ground)) = lp
            .common
            .lv
            .bodies
            .orbs
            .get(key)
            .filter(|_| body_live(lp, key))
            .map(|orb| ((state.pos, orb.bounds_at(state.pos)), orb.ground))
        else {
            return Ok(());
        };
        self.common
            .body_motion(&lp.common, &game_side!(lp; self))
            .apply_block_speed(state.pos, &mut velocity);
        if !tick.burnt_out {
            let writes = self.body_step_on(lp, entity, footprint, &ground, &mut velocity);
            for write in writes {
                match write {
                    mod_api::EntityWrite::Hurt {
                        damage_type,
                        amount,
                    } => {
                        let Some(name) =
                            mod_api::__private::parts_installation::damage_type_name(damage_type)
                        else {
                            continue;
                        };
                        let Some(kind) = self.common.health_resources.damage.id(name) else {
                            continue;
                        };
                        let source = sunrise_sim::health::HurtSource {
                            damage_type: name,
                            causing: 0,
                            direct: 0,
                            position: None,
                            direct_type: None,
                        };
                        let vanilla =
                            self.resident_item_or_orb_immune(lp, id, entity.1, kind, false);
                        let invulnerable =
                            self.native_nonliving_invulnerable(lp, id, entity.1, source, vanilla);
                        let Some(orb) = lp.common.lv.bodies.orbs.get_mut(key) else {
                            return Ok(());
                        };
                        if !invulnerable && orb.hurt(amount) {
                            self.discard_orb_body(lp, key, "killed");
                            return Ok(());
                        }
                    }
                    mod_api::EntityWrite::Push([x, y, z]) => {
                        velocity = velocity.add_vector(Vec3::new(x, y, z))
                    }
                    mod_api::EntityWrite::SetMovement([x, y, z]) => velocity = Vec3::new(x, y, z),
                    mod_api::EntityWrite::ResetFallDistance => state.fall = 0.0,
                    mod_api::EntityWrite::SetFireTicks(ticks) => state.fire = ticks,
                    _ => {}
                }
            }
        }
        state.vel = velocity;
        let silent = self.entity_silent(lp, id);
        let registry = self.common.pack.assets.registry;
        let game_time = self.common.level_data.game_time;
        let tags = server_world_items!(self);
        let block_registries = &self.common.pack.block_registries;
        let hooks = &self.common.damage_hooks;
        let damage_tags = server_damage_tags!(self);
        let clocks = self.common.ui.clocks.loot_values();
        let side = server_game_side!(lp; self);
        let pending_sounds = &mut self.server.pending_sounds;
        let capture_active = self.server.audio_capture_active;
        let store = &mut lp.common.lv.store;
        let mut next_float = || store.random_mut(key).map_or(0.0, |r| r.next_float());
        let Some(orb) = lp.common.lv.bodies.orbs.get_mut(key) else {
            return Ok(());
        };
        let mut orb_base = sunrise_sim::entities::OrbBase {
            id,
            pos: &mut state.pos,
            vel: &mut state.vel,
            fall_distance: &mut state.fall,
            fire_ticks: &mut state.fire,
            tick_count: &mut state.ticks,
        };
        let mut bubble_tops = Vec::new();
        let stays = orb.finish_tick(
            &mut orb_base,
            &mut &mut lp.common.lv.world,
            (
                self.common.collision,
                self.common.res.facts(),
                &self.common.loop_context,
                &side,
                Some(&self.common.res.motion().blocks),
            ),
            &self.common.res.motion().fluids,
            tick,
            server,
            sunrise_sim::entities::OrbLavaEffects {
                bubble_tops: &mut bubble_tops,
                next_float: &mut next_float,
                on_sound: &mut |pos, pitch| {
                    if capture_active {
                        pending_sounds.push(sunrise_game_data::sound_source::ServerSound::new(
                            "minecraft:entity.generic.burn",
                            pos,
                            0.4,
                            pitch,
                        ));
                    }
                },
                invulnerable: &mut |world| {
                    let source = sunrise_sim::health::HurtSource {
                        damage_type: "minecraft:lava",
                        causing: 0,
                        direct: 0,
                        position: None,
                        direct_type: None,
                    };
                    sunrise_sim::health::DamageLevel::of(
                        world,
                        game_time,
                        registry,
                        Some(tags),
                        Some(block_registries),
                        hooks,
                        damage_tags,
                        &sunrise_sim::mobs::EmptyRides,
                    )
                    .with_clocks(clocks.clone())
                    .no_push()
                    .invulnerability_check(
                        sunrise_sim::health::Hurting::Entity(
                            id as i32,
                            "minecraft:experience_orb",
                            source,
                        ),
                        vanilla,
                    )
                },
                silent: &mut || silent,
            },
        );
        state.on_ground = orb.ground.on_ground;
        let (previous, bounds) = (orb.previous, orb.bounds_at(state.pos));
        self.commit_body_state(lp, key, &state);
        if server {
            self.sync_orb_fire(lp, key);
        }
        for top in bubble_tops {
            self.bubble_column_particles(lp, top);
        }
        self.entity_powder_snow_particles(lp, previous, state.pos, bounds, state.vel, false);
        self.entity_section_step(
            lp,
            id,
            [previous.x, previous.y, previous.z],
            [state.pos.x, state.pos.y, state.pos.z],
        );
        if !stays {
            self.discard_orb_body(lp, key, "discarded");
        }
        Ok(())
    }

    /// The authoritative impact of an orb's move, before the captured state's restitution.
    pub(in crate::game) fn orb_fall(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        step: sunrise_sim::entities::OrbMove,
        effect: sunrise_sim::motion::BodyContact,
    ) {
        let (Some(base), Some(orb)) = (
            lp.common.lv.store.base(key),
            lp.common.lv.bodies.orbs.get(key),
        ) else {
            return;
        };
        let (id, position, bounds) = (
            base.id.get(),
            base.position(),
            orb.bounds_at(base.position()),
        );
        let on_ground = orb.ground.on_ground;
        let mut fall =
            self.common
                .vehicle_fall_reset(&lp.common, base.fall_distance, step.from, step.moved);
        if !step.in_water && step.moved.y < 0.0 {
            fall -= f64::from(step.moved.y as f32);
        }
        let landed = if on_ground { 0.0 } else { fall };
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_fall_distance(landed);
        }
        if on_ground && fall > 0.0 {
            self.nonliving_fall_on(lp, id, position, effect);
            self.post_landing_event(lp, position, bounds, false);
        }
    }

    /// `ItemUtils.onContainerDestroyed`: spilled stacks use their own constructor
    /// motion (0.2 up and ±0.1 sideways), leaving the level random untouched.
    pub fn spawn_destroyed_contents(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut destroyed: Vec<(ItemStack, Vec3)>,
    ) {
        self.spawn_destroyed_contents_drain(lp, &mut destroyed);
    }

    fn spawn_destroyed_contents_drain(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        destroyed: &mut Vec<(ItemStack, Vec3)>,
    ) {
        for (stack, at) in destroyed.drain(..) {
            self.spawn_item_own(lp, stack, [at.x, at.y, at.z], 0);
        }
    }

    /// `ExperienceOrb.award`: orbs of the largest sizes; each draws the id
    /// `tryMergeToExisting` compares from the level random, then moves with
    /// its own random.
    pub fn spawn_orbs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        value: u32,
    ) {
        self.spawn_orbs_toward(lp, at, [0.0; 3], value);
    }

    /// `ExperienceOrb.awardWithDirection`: `award` whose fresh orbs start
    /// `roughly` that way (`new ExperienceOrb(level, pos, roughly, value)`).
    pub(in crate::game::server_side) fn spawn_orbs_toward(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        roughly: [f64; 3],
        mut value: u32,
    ) {
        while value > 0 {
            let v = ExperienceOrb::split(value);
            value -= v;
            let merge_id = lp
                .common
                .lv
                .world
                .random
                .get_mut()
                .next_int_bound(40)
                .unwrap_or(0);
            if !self.merge_new_orb(lp, at, v, merge_id) {
                self.add_orb_toward(lp, at, roughly, v);
            }
        }
    }

    /// `ExperienceOrb.tryMergeToExisting`: an orb of the same value within a
    /// 1 block box of `at`, whose id is a multiple of 40 from `merge_id`, takes
    /// the new one as one more in its count (and restarts its age); otherwise
    /// a fresh orb spawns.
    pub fn award_orb(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        value: u32,
        merge_id: i32,
    ) {
        if !self.merge_new_orb(lp, at, value, merge_id) {
            self.add_orb(lp, at, value);
        }
    }

    /// `tryMergeToExisting`: true when an orb took the new one.
    pub(in crate::game::server_side) fn merge_new_orb(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        value: u32,
        merge_id: i32,
    ) -> bool {
        let centre = Vec3::new(at[0], at[1], at[2]);
        let half = Vec3::new(0.5, 0.5, 0.5);
        let area = Aabb::new(centre.subtract(half), centre.add_vector(half));
        // A server's orbs are its own; a LAN or server guest only shows them.
        if !self.common.is_logical_server() {
            return false;
        }
        for key in orbs_in(lp, area) {
            let (Some(base), Some(o)) = (
                lp.common.lv.store.base(key).filter(|b| !b.is_removed()),
                lp.common.lv.bodies.orbs.get(key),
            ) else {
                continue;
            };
            if !o.bounds_at(base.position()).intersects(area) {
                continue;
            }
            let id = base.id.get();
            let vanilla = o.can_merge(id, merge_id as u32, value as i32);
            let (count, age, orb_value) = (o.count, o.age, o.value);
            self.journal_orb_merge(lp, key, (orb_value, count, age));
            if !self.orb_merges(lp, id, orb_value, count, 0, value as i32, 1, vanilla) {
                self.restore_orb(lp, key, orb_value, count, age);
                continue;
            }
            let Some(o) = lp.common.lv.bodies.orbs.get_mut(key) else {
                continue;
            };
            // A mod's write in the merge hook is the merged orb; else one more in its count.
            if (o.value, o.count) == (orb_value, count) {
                if count >= sunrise_sim::orb_limits::MAX_COUNT {
                    continue;
                }
                o.count += 1;
            }
            o.age = 0;
            let value = o.value;
            self.with_synced(lp, key, |s, _| {
                if let Some(mut view) = FamilySynced::<_, ExperienceOrbC>::of(s) {
                    let _ = view.set(ExperienceOrbC::DATA_VALUE, value);
                }
            });
            return true;
        }
        false
    }

    /// Puts back what a merge hook may have written to orb `key` when the merge is refused.
    pub(in crate::game::server_side) fn restore_orb(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        value: i32,
        count: u32,
        age: i32,
    ) {
        if let Some(orb) = lp.common.lv.bodies.orbs.get_mut(key) {
            (orb.value, orb.count, orb.age) = (value, count, age);
        }
        self.with_synced(lp, key, |s, _| {
            if let Some(mut view) = FamilySynced::<_, ExperienceOrbC>::of(s) {
                let _ = view.set(ExperienceOrbC::DATA_VALUE, value);
            }
        });
    }

    /// Whether orb `into` takes orb `from` (0: a spawning orb of `from_value`),
    /// given vanilla's `canMerge` answer: the mods may flip it, then cancel the merge.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game::server_side) fn orb_merges(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        into: u32,
        into_value: i32,
        into_count: u32,
        from: u32,
        from_value: i32,
        from_count: u32,
        vanilla: bool,
    ) -> bool {
        let dimension = lp.common.lv.dim().id();
        let mut can_merge = vanilla;
        self.native_experience_orb_can_merge(
            lp,
            dimension,
            into,
            from,
            into_value,
            from_value,
            &mut can_merge,
        );
        if !can_merge {
            return false;
        }
        let mut canceled = false;
        self.native_experience_orb_merge(
            lp,
            mod_api::__private::ExperienceOrbMergeCall {
                dimension,
                into,
                from,
                into_value,
                into_count,
                from_value,
                from_count,
                canceled: &mut canceled,
            },
        );
        !canceled
    }

    /// `ExperienceOrb.tick`'s merge scan, once every twenty ticks, re-resolving orbs by key.
    pub fn merge_orb(&mut self, lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) {
        let grow = Vec3::new(0.5, 0.5, 0.5);
        let (Some(base), Some(orb)) = (
            lp.common.lv.store.base(key).filter(|b| !b.is_removed()),
            lp.common.lv.bodies.orbs.get(key),
        ) else {
            return;
        };
        if base.tick_count % 20 != 1 {
            return;
        }
        let area = orb.bounds_at(base.position()).inflate(grow);
        let candidates: Vec<EntityKey> = orbs_in(lp, area)
            .into_iter()
            .filter(|&from| from != key)
            .collect();
        for from in candidates {
            if !body_live(lp, key) {
                return;
            }
            if !body_live(lp, from) {
                continue;
            }
            let store = &lp.common.lv.store;
            let (Some(into_base), Some(from_base), Some(a), Some(b)) = (
                store.base(key),
                store.base(from),
                lp.common.lv.bodies.orbs.get(key),
                lp.common.lv.bodies.orbs.get(from),
            ) else {
                continue;
            };
            let (into, into_value, into_count, into_age) =
                (into_base.id.get(), a.value, a.count, a.age);
            let (from_id, from_value, from_count) = (from_base.id.get(), b.value, b.count);
            let vanilla = b.can_merge(from_id, into, a.value);
            if !self.orb_merges(
                lp, into, into_value, into_count, from_id, from_value, from_count, vanilla,
            ) {
                self.restore_orb(lp, key, into_value, into_count, into_age);
                continue;
            }
            if !body_live(lp, key) {
                return;
            }
            let written = lp
                .common
                .lv
                .bodies
                .orbs
                .get(key)
                .is_some_and(|a| (a.value, a.count) != (into_value, into_count));
            let store = &lp.common.lv.store;
            let fresh = match (
                store.base(key),
                store.base(from).filter(|b| !b.is_removed()),
                lp.common.lv.bodies.orbs.get(key),
                lp.common.lv.bodies.orbs.get(from),
            ) {
                (Some(ab), Some(bb), Some(a), Some(b))
                    if (b.value, b.count) == (from_value, from_count)
                        && b.bounds_at(bb.position())
                            .intersects(a.bounds_at(ab.position()).inflate(grow)) =>
                {
                    Some(b.age)
                }
                _ => None,
            };
            // A mod's write in the merge hook is the merged orb; else `into` adds the
            // source's count. A stale source, or a count past what a save holds, refuses
            // the merge and puts a written `into` back.
            let count = if written {
                lp.common.lv.bodies.orbs.get(key).map(|a| a.count)
            } else {
                into_count
                    .checked_add(from_count)
                    .filter(|&c| c <= sunrise_sim::orb_limits::MAX_COUNT)
            };
            let (Some(age), Some(count)) = (fresh, count) else {
                self.restore_orb(lp, key, into_value, into_count, into_age);
                continue;
            };
            if let Some(a) = lp.common.lv.bodies.orbs.get_mut(key) {
                a.count = count;
                a.age = a.age.min(age);
            }
            self.discard_orb_body(lp, from, "discarded");
        }
    }

    /// `Entity.unstuckIfPossible`, which `ExperienceOrb`'s constructor runs on an
    /// orb whose box is in a block: the free spot nearest its box's centre. An
    /// orb in open air keeps its position.
    pub(in crate::game::server_side) fn unstuck_orb(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        at: [f64; 3],
    ) -> [f64; 3] {
        let b = self.common.res.behaviours();
        let border = self.border_bounds(lp);
        ExperienceOrb::unstuck(Vec3::new(at[0], at[1], at[2]), &border, |p| {
            b.collision_shape(lp.common.lv.world.block(p.x, p.y, p.z))
                .map(|s| s.moved(Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z))))
        })
        .map_or(at, |p| [p.x, p.y, p.z])
    }

    /// `new ExperienceOrb(level, pos, Vec3.ZERO, value)`: yaw and motion from
    /// the orb's own random.
    pub fn add_orb(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        value: u32,
    ) {
        self.add_orb_toward(lp, at, [0.0; 3], value);
    }

    /// `new ExperienceOrb(level, pos, roughly, value)`: a random motion that
    /// points against `roughly` is turned round, and the orb starts half its
    /// size (0.25) along `roughly`, unstuck if it collides there.
    pub(in crate::game::server_side) fn add_orb_toward(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        roughly: [f64; 3],
        value: u32,
    ) {
        let len_sqr = roughly.iter().map(|v| v * v).sum::<f64>();
        // Vec3.normalize: a vector shorter than 1e-5 has no direction.
        let len = len_sqr.sqrt();
        let unit = if len < 1.0e-5 {
            [0.0; 3]
        } else {
            roughly.map(|v| v / len)
        };
        let at = self.unstuck_orb(lp, [0, 1, 2].map(|a| at[a] + unit[a] * 0.25));
        let mut r = random_source::entity();
        let _yaw = r.next_float();
        let p = Vec3::new(at[0], at[1], at[2]);
        let mut velocity = Vec3::new(
            (r.next_double() * 0.2 - 0.1) * 2.0,
            r.next_double() * 0.2 * 2.0,
            (r.next_double() * 0.2 - 0.1) * 2.0,
        );
        let dot = roughly[0] * velocity.x + roughly[1] * velocity.y + roughly[2] * velocity.z;
        if len_sqr > 0.0 && dot < 0.0 {
            velocity = Vec3::new(-velocity.x, -velocity.y, -velocity.z);
        }
        advance_entity_id_counter(&mut self.server.next_entity);
        let id = self.server.next_entity;
        let Some(entity_id) = mod_api::EntityId::new(id) else {
            return;
        };
        let uuid = sunrise_sim::save::insecure_uuid(&mut random_source::entity());
        let mut base = EntityBase::new(
            entity_id,
            mod_api::__private::entity_types::EXPERIENCE_ORB,
            uuid,
            p,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        base.velocity = velocity;
        // `getExperienceValue` sizes: 1 to 2477.
        let orb = ExperienceOrb::new(p, value as i32);
        let bounds = orb.bounds_at(p);
        let mut edit = self.edit_server_tx(lp);
        let body = FamilyBody::ExperienceOrb(ExperienceOrbBody::new().with_value(orb.value));
        let Ok(key) = edit.spawn_with_body(base, ColdBase::new(), bounds, body, true) else {
            return;
        };
        if edit.commit().is_none() {
            return;
        }
        lp.common.lv.bodies.orbs.insert(key, orb);
        // ServerLevel.addFreshEntity.
        self.native_joins_flush(lp, false, 0);
        self.lan_add_joined(lp, key);
    }

    /// The host player's orb pickup, `Player.aiStep`'s touch: the orbs' own turns run in the entity walk.
    pub fn tick_experience(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if lp.pl.xp_delay > 0 {
            lp.pl.xp_delay -= 1;
        }
        let spectator = self.common.spectator(&lp.common);
        let player = lp
            .common
            .pl
            .player
            .as_ref()
            .filter(|p| !p.health.dead_or_dying() && !spectator);
        // Player.aiStep: standing, the pickup area is the player's box
        // inflated by (1, 0.5, 1); riding, the union with the vehicle's box
        // inflated by (1, 0, 1).
        let area = player.map(|p| {
            let w = f64::from(p.dimensions.width) / 2.0;
            let own = Aabb::new(
                Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
                Vec3::new(
                    p.position.x + w,
                    p.position.y + f64::from(p.dimensions.height),
                    p.position.z + w,
                ),
            );
            match self.riding_box(lp) {
                Some(vehicle) => own.union_bounds(vehicle).inflate(Vec3::new(1.0, 0.0, 1.0)),
                None => own.inflate(Vec3::new(1.0, 0.5, 1.0)),
            }
        });
        // ExperienceOrb.playerTouch takes nothing while takeXpDelay runs: one orb a tick.
        let touched = area.filter(|_| lp.pl.xp_delay == 0).and_then(|area| {
            let (min, max) = (area.min_position(), area.max_position());
            orbs_in(lp, area).into_iter().find(|&key| {
                lp.common.lv.store.base(key).is_some_and(|base| {
                    let at = base.position();
                    at.x + 0.25 > min.x
                        && at.x - 0.25 < max.x
                        && at.y + 0.5 > min.y
                        && at.y < max.y
                        && at.z + 0.25 > min.z
                        && at.z - 0.25 < max.z
                })
            })
        });
        if let Some(key) = touched {
            self.host_take_orb(lp, key);
        }
    }

    /// `ExperienceOrb.playerTouch` for the host's player and orb `key`; false when a mod vetoed or removed it.
    pub(in crate::game) fn host_take_orb(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some(orb_id) = lp.common.lv.store.base(key).map(|base| base.id.get()) else {
            return false;
        };
        // On a server only (the guests' pass asks the same), and only when a mod hears it.
        let server = self.common.is_logical_server()
            || self.server.serving.is_some()
            || self.common.options.dedicated.is_some();
        if server
            && mod_api::__private::listened(mod_api::HookId::PickupXp)
            && let Some(epoch) = self.common.native_lifecycle.epoch()
        {
            let orb = mod_api::ExperienceOrbRef::new(mod_api::EntityRef::new(
                epoch,
                mod_api::EntityId::new(orb_id).expect("a live orb has a wire id"),
                mod_api::Incarnation::ENTITY,
            ));
            let mut canceled = false;
            let player = self.native_acting_id(lp);
            let dimension = lp.common.lv.dim().id();
            self.native_pickup_xp(lp, player, dimension, orb, &mut canceled);
            if canceled {
                return false;
            }
        }
        // Callbacks can discard (mark) or kill (remove row), so check both slot and marks.
        let live = |game: &Self, lp: &crate::game::server_side::ServerTurn| {
            !game.server.held_out.contains(&orb_id)
                && body_live(lp, key)
                && game.resident_source_target_visible(
                    lp,
                    lp.common.lv.dim().key(),
                    crate::game::commands::Target::Orb(orb_id),
                )
        };
        if !live(self, lp) {
            return false;
        }
        let Some(o) = lp.common.lv.bodies.orbs.get(key).cloned() else {
            return false;
        };
        lp.pl.xp_delay = 2;
        // ClientPacketListener.handleTakeItemEntity: every orb taken sounds at the orb, whether
        // Mending took its points or not.
        let mut r = random_source::create();
        let pitch = (r.next_float() - r.next_float()) * 0.35 + 0.9;
        let at = lp
            .common
            .lv
            .store
            .base(key)
            .map_or([0.0; 3], |base| base.position().components());
        self.server_play_sound("minecraft:entity.experience_orb.pickup", at, 0.1, pitch);
        let value = o.value;
        // ExperienceOrb.playerTouch repairs with the signed value, whatever it is.
        let rest = self.mending(lp, value);
        if rest > 0 {
            self.give_experience_points(lp, rest);
        }
        if !live(self, lp) {
            return false;
        }
        // A merged orb gives its value once per count and goes at zero.
        match lp.common.lv.bodies.orbs.get_mut(key) {
            Some(orb) if orb.count > 1 => orb.count -= 1,
            Some(_) => {
                self.remove_orb(lp, key);
            }
            None => {}
        }
        true
    }

    /// `ExperienceOrb.playerTouch` now, for the player in place (the host's own, or the guest
    /// whose turn it is) and the resident orb `id`: what the pass does for the orb it takes,
    /// whether or not the orb is in reach. False while `takeXpDelay` runs, for a player with no
    /// body here, and when a mod vetoes the pickup through `pickup_xp`.
    pub(in crate::game) fn native_touch_orb_now(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        let Some(orb) = entity_key(lp, id).filter(|&key| lp.common.lv.bodies.orbs.contains(key))
        else {
            return false;
        };
        // In a guest's turn, `xp_delay` is the guest's own `takeXpDelay`.
        if lp.pl.xp_delay > 0 {
            return false;
        }
        if let Some(conn) = self.server.players.actor_conn() {
            let Some(host) = self.server.lan.as_ref() else {
                return false;
            };
            let records = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            let Some(guest) = host.hub.guest_read(conn, &records) else {
                return false;
            };
            let (collector, position, uuid, name) = (
                guest.entity_id,
                guest.position(),
                guest.uuid,
                guest.name.clone(),
            );
            return self.guest_take_orb(lp, conn, collector, position, uuid, &name, orb);
        }
        if lp.common.pl.player.is_none() {
            return false;
        }
        self.host_take_orb(lp, orb)
    }

    /// `ServerLevel.addFreshEntity` of the item `id` that `push_item_entity`
    /// made, with the stack it holds now.
    /// Whether the item entity is in the level after its join: false when a join listener kept
    /// it out (or no such item entity was made).
    pub(in crate::game) fn join_item_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        position: [f64; 3],
    ) -> bool {
        self.announce_item_entity(lp, id, position, false)
    }

    pub(in crate::game) fn join_removal_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        position: [f64; 3],
    ) {
        self.announce_item_entity(lp, id, position, true);
    }

    pub(in crate::game) fn announce_item_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        position: [f64; 3],
        in_removal: bool,
    ) -> bool {
        let Some(key) = entity_key(lp, id) else {
            return false;
        };
        let Some((item, count)) = lp
            .common
            .lv
            .bodies
            .items
            .get(key)
            .map(|d| (d.stack.item.clone(), d.stack.count as i32))
        else {
            return false;
        };
        self.sync_item_slots(lp, key, true);
        if !mod_api::__private::mods().is_empty() {
            self.common.native_lifecycle.pending_item_spawns.push((
                id,
                item.to_string(),
                count,
                position,
            ));
            let kept = if in_removal {
                self.flush_removal_join(lp, id)
            } else {
                self.native_joins_flush(lp, false, id)
            };
            if kept {
                self.lan_add_joined(lp, key);
            }
            kept
        } else if self.native_joins_flush(lp, false, id) {
            self.lan_add_joined(lp, key);
            self.native_item_spawn(lp, id, &item, count, position);
            true
        } else {
            false
        }
    }

    /// `Player.dropEquipment` for the player who died: unless keep_inventory
    /// is on, `destroyVanishingCursedItems`, then `Inventory.dropAll` from
    /// `at` (the eyes less 0.3): slots 0..36, armor feet to head (36..39),
    /// the off hand (40), each thrown in a random direction. The mods hear
    /// the drops (`native_living_drops`) before they join the level.
    pub fn drop_inventory(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        dying: &creatures::DyingDrops<'_>,
    ) {
        let mut stacks: Vec<ItemStack> = Vec::new();
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::KEEP_INVENTORY)
        {
            stacks.extend(lp.common.pl.inventory.iter_mut().filter_map(Option::take));
            stacks.extend(lp.common.pl.armor.iter_mut().rev().filter_map(Option::take));
            stacks.extend(lp.common.pl.offhand.take());
            stacks.extend(lp.common.pl.equipment.take_all());
            stacks.retain(|s| s.enchantment_level("minecraft:vanishing_curse") == 0);
            self.apply_equipment(lp);
        }
        let stacks = stacks.into_iter().map(|stack| (stack, at, 0)).collect();
        let mut random = random_source::entity();
        self.drop_death_items(lp, dying, stacks, 40, |_game, lp| {
            Some(sunrise_sim::entities::drop_motion(
                &mut random,
                lp.common.pl.yaw,
                lp.common.pl.pitch,
                true,
            ))
        });
    }

    /// Item entity `key` leaves the level (`Entity.discard`); mods hear it.
    pub fn remove_dropped(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<ItemEntity> {
        self.discard_item_body(lp, key, "discarded")
    }

    /// Experience orb `key` leaves the level (`Entity.discard`); mods hear it.
    pub(in crate::game) fn remove_orb(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<ExperienceOrb> {
        self.discard_orb_body(lp, key, "discarded")
    }

    /// The item entity `spawn_item` just added, unless a native mod kept it
    /// out of the level (`native_entity_join_level`).
    pub(in crate::game) fn just_spawned_item_key(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<EntityKey> {
        entity_key(lp, self.server.next_entity)
    }

    pub(in crate::game) fn just_spawned_item<'a>(
        &mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
    ) -> Option<&'a mut ItemEntity> {
        let key = self.just_spawned_item_key(lp)?;
        lp.common.lv.bodies.items.get_mut(key)
    }

    /// `new ItemEntity(level, x, y, z, stack, dx, dy, dz)`.
    pub fn spawn_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: ItemStack,
        position: [f64; 3],
        velocity: [f64; 3],
        pickup_delay: i32,
    ) {
        self.add_item_entity(lp, stack, position, Some(velocity), pickup_delay);
    }

    /// `new ItemEntity(level, x, y, z, stack)`: the item leaves with its own
    /// random's motion, which this returns.
    pub fn spawn_item_own(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: ItemStack,
        position: [f64; 3],
        pickup_delay: i32,
    ) -> [f64; 3] {
        self.add_item_entity(lp, stack, position, None, pickup_delay)
    }

    /// The dispenser constructs default motion before replacing it with the throw.
    pub(in crate::game) fn spawn_item_thrown(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: ItemStack,
        position: [f64; 3],
        velocity: [f64; 3],
    ) {
        let random = sunrise_gameplay_common::game::spill_common::prepare_item_random(None);
        self.add_item_entity_prepared(lp, stack, position, Some(velocity), 0, Some(random));
    }

    pub fn add_item_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: ItemStack,
        position: [f64; 3],
        velocity: Option<[f64; 3]>,
        pickup_delay: i32,
    ) -> [f64; 3] {
        self.add_item_entity_prepared(lp, stack, position, velocity, pickup_delay, None)
    }

    /// Block.popResource
    pub(in crate::game) fn pop_resource(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        stack: ItemStack,
    ) {
        let block_drops = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::BLOCK_DROPS);
        if let Some(at) = sunrise_gameplay_common::game::spill_common::admitted_pop_position(
            lp.common.lv.world.random.get_mut(),
            pos,
            block_drops,
        ) {
            self.spawn_item_own(lp, stack, at, 10);
        }
    }

    /// `Containers.dropItemStack`: a crafting remainder leaves from inside the
    /// block, split by the level random, and can be picked up at once. Unlike
    /// `Block.popResource` it has no `block_drops` test.
    pub(in crate::game::server_side) fn drop_item_stack_containers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        stack: ItemStack,
    ) {
        let count = stack.count;
        let at = [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])];
        for piece in sunrise_world::level::removal::drop_item_stack_at(
            lp.common.lv.world.random.get_mut(),
            at,
            count,
        ) {
            self.spawn_item_thrown(
                lp,
                ItemStack {
                    count: piece.count,
                    ..stack.clone()
                },
                piece.pos,
                piece.motion,
            );
        }
    }

    /// `Block.popResourceFromFace`: the loot leaves the clicked face with the
    /// face's own motion instead of the item's random one.
    pub(in crate::game::server_side) fn pop_resource_from_face(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        face: [i32; 3],
        stack: ItemStack,
    ) {
        let (p, v) = sunrise_gameplay_common::game::spill_common::pop_position_from_face(
            lp.common.lv.world.random.get_mut(),
            pos,
            face,
        );
        // The private overload checks the gamerule after the offsets are drawn.
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::BLOCK_DROPS)
        {
            return;
        }
        self.spawn_item(lp, stack, p, v, 10);
    }

    /// Player.drop: thrown from the eyes along the view direction. True when
    /// the selected stack's `on_dropped_by_player` Part kept it in the slot
    /// (`ServerPlayer.drop(boolean)`, as NeoForge asks it).
    pub fn drop_held_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        all: bool,
    ) -> bool {
        if self.common.eye_position(&lp.common).is_none() {
            return false;
        }
        let spectator = self.common.spectator(&lp.common);
        if !spectator && self.native_dropped_by_player_event(lp, all) {
            return true;
        }
        let Some(thrown) = sunrise_items::items::take_held_drop(
            &mut lp.common.pl.inventory[lp.common.pl.selected],
            all,
            spectator,
        ) else {
            return false;
        };
        self.player_drop(lp, thrown);
        false
    }

    /// A guest's drop key. A drop the held item's Part refused sends the
    /// inventory back, undoing the removal the client predicted.
    pub fn guest_drop_held(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        conn: u32,
        all: bool,
    ) {
        let kept = self.as_player(lp, conn, |g, lp| g.drop_held_item(lp, all)) == Some(true);
        if let Some(host) = self.server.lan.as_mut() {
            let mut players = crate::game::server_side::players::ServerPlayers::new(
                &mut self.server.players,
                &mut lp.common.pl,
                &mut lp.pl,
            );
            if kept {
                host.hub.send_inventory(gi, &mut players);
            } else {
                let player = host.hub.guests[gi].player;
                let view = sunrise_sim::lan::PlayerRecords::view(&players, player)
                    .expect("a listed guest row has a reachable player record");
                host.hub.guests.update(gi, |g| g.told_selected(view));
            }
        }
    }

    /// `Player.createItemStackToDrop`: an item entity thrown from the eyes
    /// along the view direction. `thrown_from_hand` (`drop(stack, true)`, the
    /// drop key) names the player as the thrower; `drop(stack, false)`, for
    /// what no longer fits in the inventory, does not.
    pub fn throw_from_eyes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        thrown: ItemStack,
        eye: [f64; 3],
        randomly: bool,
        thrown_from_hand: bool,
    ) -> Option<u32> {
        let v = self.player_drop_motion(lp, randomly);
        let at = [eye[0], eye[1] - f64::from(0.3f32), eye[2]];
        let uuid = thrown_from_hand.then(|| self.acting_player_uuid(lp));
        // Only `drop(.., false)` tosses ask `item_toss`: a death's scatter (`randomly`) does not.
        let id = if randomly {
            self.spawn_item(lp, thrown, at, v, 40);
            self.server.next_entity
        } else {
            self.toss_item(lp, thrown, at, v, uuid)?
        };
        let item = entity_key(lp, id).and_then(|key| lp.common.lv.bodies.items.get_mut(key))?;
        item.thrower = uuid;
        Some(id)
    }

    /// `LivingEntity.createItemStackToDrop` draws the spread from the player's own random.
    pub(in crate::game) fn player_drop_motion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        randomly: bool,
    ) -> [f64; 3] {
        match lp.common.pl.player.as_mut() {
            Some(player) => sunrise_sim::entities::drop_motion(
                &mut player.random,
                lp.common.pl.yaw,
                lp.common.pl.pitch,
                randomly,
            ),
            None => sunrise_sim::entities::drop_motion(
                &mut random_source::entity(),
                lp.common.pl.yaw,
                lp.common.pl.pitch,
                randomly,
            ),
        }
    }

    /// `FurnaceResultSlot.checkTakeAchievements`: the player took from the output of the
    /// furnace at `pos`, which pops the experience of what it made at them
    /// (`awardUsedRecipesAndPopExperience`) and forgets it.
    #[must_use = "the used recipes are awarded to the extracting player"]
    pub(in crate::game::server_side) fn award_furnace_recipes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: (i32, i32, i32),
        at: [f64; 3],
    ) -> Vec<String> {
        let (used, recipes) = match lp.common.lv.world.block_entities.get_mut(&pos) {
            Some(BlockEntity::Furnace(f)) => {
                let recipes_table = match self.server.world_tables.0.as_ref() {
                    Some(tables) => &tables.recipes,
                    None => self.common.res.recipes(),
                };
                let used = f.recipe_experience(recipes_table);
                let mut recipes: Vec<String> = f.recipes_used.keys().cloned().collect();
                recipes.sort();
                f.recipes_used.clear();
                (used, recipes)
            }
            _ => return Vec::new(),
        };
        for (count, experience) in used {
            let xp = sunrise_level::containers::create_experience(
                count,
                experience,
                lp.common.lv.world.random.get_mut(),
            );
            self.spawn_orbs(lp, at, xp);
        }
        recipes
    }
}

use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt1 as _;

use sunrise_gameplay_common::game::entity_common::EntityCommonGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;
