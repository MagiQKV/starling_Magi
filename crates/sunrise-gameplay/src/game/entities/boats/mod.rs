//! Boats and rafts (`AbstractBoat`) on the server: ticking, effects, riding, placement, hurting and breaking.
pub(in crate::game) mod below_world;

use super::InteractTarget;
use super::actors::ActorRef;
use super::boat_leads::boat_key_by_id;
use crate::game::deflect::with_flag;
use crate::game::server_side::lan_entities::commit_next_entity_id;
use std::sync::Arc;
use sunrise_core::nbt::Tag;
use sunrise_core::{
    geometry::{Aabb, Vec3},
    random::{EntityRandom, RandomSource},
};
use sunrise_gameplay_common::game::boats_common::{
    BUBBLE_DOWN_EVENT, BUBBLE_TIME, BUBBLE_UP_EVENT, Boat, WIDTH, reached_cells,
};
use sunrise_gameplay_common::game::powder_snow::extinguish_pitch;
use sunrise_gameplay_common::game::resident_memory::{
    is_destroying_vehicle, is_preparing_vehicle_removal, is_removal_pending,
};
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_items::{blocks::Fluid, items::ItemStack};
use sunrise_sim::entities::Movement;
use sunrise_sim::motion::RiddenBoat;
use sunrise_sim::store::{
    base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase, SHARED_FLAG_ON_FIRE},
    classes_generated::{AbstractBoatC, EntityC, VehicleEntityC},
    cold::ColdBase,
    entity_store::{FamilyBody, ServerEdit},
    key::EntityKey,
    occupant::ServerOccupant,
};
use sunrise_sim::turn_changes::{ChangeDomain, ChangeReason};

/// Records in the level's change feed that the boat `key` moved, steered, changed riders or left.
fn stamp_boat(lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) {
    lp.common.lv.store.note_change(
        ChangeDomain::Boat,
        ChangeReason::BoatUpdate,
        Some(ServerOccupant::Entity(key)),
    );
}

/// Writes the synced slots of the boat `key` from its row.
fn write_boat_slots(edit: &mut ServerEdit<'_>, bodies: &LevelBodies, key: EntityKey) {
    let Some(b) = bodies.boats.get(key) else {
        return;
    };
    let on_fire = edit
        .base(key)
        .is_some_and(|base| base.fire_ticks > 0 || base.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
    let Some(mut synced) = edit.synced(ServerOccupant::Entity(key)) else {
        return;
    };
    if let Some(mut view) = synced.view::<EntityC>() {
        let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
        let _ = view.set(
            EntityC::DATA_SHARED_FLAGS_ID,
            with_flag(shared, SHARED_FLAG_ON_FIRE as i8, on_fire),
        );
        let _ = view.set(EntityC::DATA_TICKS_FROZEN, b.ticks_frozen);
        let _ = view.set(EntityC::DATA_NO_GRAVITY, b.no_gravity);
    }
    if let Some(mut view) = synced.view::<VehicleEntityC>() {
        let _ = view.set(VehicleEntityC::DATA_ID_HURT, b.hurt_time);
        let _ = view.set(VehicleEntityC::DATA_ID_HURTDIR, b.hurt_dir);
        let _ = view.set(VehicleEntityC::DATA_ID_DAMAGE, b.damage);
    }
    if let Some(mut view) = synced.view::<AbstractBoatC>() {
        let _ = view.set(AbstractBoatC::DATA_ID_PADDLE_LEFT, b.paddling[0]);
        let _ = view.set(AbstractBoatC::DATA_ID_PADDLE_RIGHT, b.paddling[1]);
        let _ = view.set(AbstractBoatC::DATA_ID_BUBBLE_TIME, b.bubble_time);
    }
}

/// The base and boat body of the live boat `key`.
fn boat_row(
    lp: &crate::game::server_side::ServerTurn,
    key: EntityKey,
) -> Option<(&EntityBase, &Boat)> {
    let base = lp.common.lv.store.base(key).filter(|b| !b.is_removed())?;
    Some((base, lp.common.lv.bodies.boats.get(key)?))
}

/// The store's fire ticks of the boat `key`.
fn boat_fire(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> i32 {
    lp.common.lv.store.base(key).map_or(0, |b| b.fire_ticks)
}

/// The frost ticks of the boat `key`.
fn boat_frozen(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> i32 {
    lp.common
        .lv
        .bodies
        .boats
        .get(key)
        .map_or(0, |b| b.ticks_frozen)
}

/// The moves the two `applyEffectsFromBlocks` in `AbstractBoat.tick` walk. The first takes the moves recorded since the last one (`movementThisTick`: the boat's own move in its tick, or each accepted move of a `driven` boat's packets), and a last one to where the boat is when it is elsewhere; with none recorded, the line from where the tick started (`oldPosition`) to where it is. That empties `movementThisTick`, so the second sweeps that straight line. A driven boat doesn't move in its tick: `commonTick` set its `oldPosition` where the packets left it, so its straight line stays there.
fn boat_pass_moves(
    lp: &mut crate::game::server_side::ServerTurn,
    key: EntityKey,
    driven: bool,
) -> Option<(Vec<Movement>, Movement)> {
    let to = boat_row(lp, key)?.0.position();
    let b = lp.common.lv.bodies.boats.get_mut(key)?;
    let (recorded, previous) = (std::mem::take(&mut b.recorded_moves), b.previous);
    let from = if driven { to } else { previous };
    let straight = Movement {
        from,
        to,
        wanted: None,
    };
    let mut first = recorded;
    match first.last() {
        None => first.push(straight),
        Some(last) if last.to.distance_squared(to) > f64::from(9.999_999_4e-11_f32) => {
            first.push(Movement {
                from: last.to,
                to,
                wanted: None,
            });
        }
        Some(_) => {}
    }
    Some((first, straight))
}

/// The snowflake `PowderSnowBlock::entityInside` sends for an entity whose known movement is `known`.
pub(in crate::game::server_side) fn snowflake_velocity(
    known: Vec3,
    random: &mut impl RandomSource,
) -> Option<[f64; 3]> {
    if (known.x == 0.0 && known.z == 0.0) || !random.next_boolean() {
        return None;
    }
    let xa = (random.next_float() * 2.0 - 1.0) * 0.083_333_336_f32;
    let za = (random.next_float() * 2.0 - 1.0) * 0.083_333_336_f32;
    Some([f64::from(xa), f64::from(0.05_f32), f64::from(za)])
}
/// `Entity.lavaHurt`'s burn sound pitch, `2.0 + random.nextFloat() * 0.4`, drawn from the hurt entity's own random (`Entity::random`).
pub(in crate::game) fn lava_hurt_pitch(random: &mut impl RandomSource) -> f32 {
    2.0 + random.next_float() * 0.4
}
/// How a boat came out of one pass's steps ([`crate::game::ServerGame::boat_fire_passes`]).
enum PassEnd {
    /// Still in the level.
    Stands,
    /// A hurt broke it: its random as it broke, and its fire and frost then.
    Broke {
        random: EntityRandom,
        fire: i32,
        frozen: i32,
    },
    /// A hook took it out of the level.
    Gone,
}
/// `Entity.load`'s `Fire` (a short; 0 when absent).
pub(in crate::game::server_side) fn saved_fire(tag: &Tag) -> i32 {
    i32::from(sunrise_sim::save::number(tag.get("Fire")).unwrap_or(0) as i16)
}
impl crate::game::ServerGame<'_> {
    /// Mirrors the boat `key`'s row into its synced slots; unchanged values write nothing.
    pub(in crate::game) fn sync_boat_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        self.edit_server_with_bodies(lp, |edit, bodies| write_boat_slots(edit, bodies, key));
    }

    pub(in crate::game) fn record_boat_lid_movement(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        delta: Vec3,
    ) {
        self.record_driven_boat_lid_movement(lp, key, delta);
    }

    /// `Entity.lavaHurt`'s sound once the hurt went through.
    pub(in crate::game) fn lava_hurt_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
    ) {
        let pitch = lava_hurt_pitch(lp.common.lv.world.random.get_mut());
        self.burn_sound(at, pitch);
    }
    /// `Entity.lavaHurt`'s burn sound at `pitch` ([`lava_hurt_pitch`]).
    pub(in crate::game) fn burn_sound(&mut self, at: [f64; 3], pitch: f32) {
        self.server_play_sound("minecraft:entity.generic.burn", at, 0.4, pitch);
    }
    /// `Entity::playEntityOnFireExtinguishedSound` at `pitch` (`extinguish_pitch` from the entity's own random).
    pub(in crate::game) fn extinguish_sound_at(&mut self, at: [f64; 3], pitch: f32) {
        self.server_play_sound("minecraft:entity.generic.extinguish_fire", at, 0.7, pitch);
    }

    pub fn server_tick_boat_leash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        b: &mut Boat,
        pos: Vec3,
        vel: &mut Vec3,
    ) {
        if let Some(key) = mod_api::EntityId::new(id)
            .and_then(|eid| lp.common.lv.store.by_id(eid))
            .and_then(ServerOccupant::entity_key)
        {
            self.journal_boat_snapshot(lp, key, b);
        }
        self.tick_boat_leash(lp, id, b, pos, vel);
    }

    /// Whether the server moves boat `id`: no server player rides it, whose client does.
    pub(in crate::game) fn server_boat_can_simulate_movement(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        !self.guest_vehicles(lp).contains(&id)
    }

    /// `AbstractBoat.tick` after `Entity.baseTick`, for the boat `key`: its move, then the passes on it.
    pub fn tick_boat_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        let Some((base, _)) = boat_row(lp, key) else {
            return Ok(());
        };
        let (id, mut pos, mut vel) = (base.id.get(), base.position(), base.velocity);
        let pose_before = (
            [pos.x.to_bits(), pos.y.to_bits(), pos.z.to_bits()],
            [vel.x.to_bits(), vel.y.to_bits(), vel.z.to_bits()],
            base.yaw.to_bits(),
            base.pitch.to_bits(),
            base.flags.contains(BaseFlags::ON_GROUND),
            base.fall_distance.to_bits(),
        );
        self.journal_boat(lp, key);
        if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
            b.wear_off_hurt();
        }
        self.sync_boat_slots(lp, key);
        if self.boat_fire_tick(lp, key) || self.boat_below_world(lp, key) {
            return Ok(());
        }
        let driven = !self.server_boat_can_simulate_movement(lp, id);
        if !driven {
            let from = pos;
            let Some(mut b) = lp.common.lv.bodies.boats.remove(key) else {
                return Ok(());
            };
            self.journal_boat_snapshot(lp, key, &b);
            self.with_entity_held_out(lp, id, |game, lp| {
                game.tick_boat(lp, key, &mut b, &mut pos, &mut vel, false);
            });
            let (yaw, pitch, on_ground, fall) =
                (b.yaw, b.pitch, b.ground.on_ground, b.fall_distance);
            let stored = self.store_boat_back(&mut lp.common, key, id, b);
            if stored {
                self.sync_boat_slots(lp, key);
                let mut edit = self.edit_server(lp);
                let _ = edit.set_position(ServerOccupant::Entity(key), pos);
                if let Some((mut actor, _)) = edit.turn_view(key) {
                    actor.set_velocity(vel);
                    actor.set_rotation(yaw, pitch);
                    actor.set_on_ground(on_ground);
                    actor.set_fall_distance(fall);
                }
            }
            let pose_after = (
                [pos.x.to_bits(), pos.y.to_bits(), pos.z.to_bits()],
                [vel.x.to_bits(), vel.y.to_bits(), vel.z.to_bits()],
                yaw.to_bits(),
                pitch.to_bits(),
                on_ground,
                fall.to_bits(),
            );
            if !stored || pose_after != pose_before {
                stamp_boat(lp, key);
            }
            // A contact hurt lands on the stored body, so it applies after the store.
            if self.apply_vehicle_contact_hurts(lp, super::commands::Target::Boat(id)) || !stored {
                return Ok(());
            }
            if from != pos {
                self.entity_section_step(lp, id, [from.x, from.y, from.z], [pos.x, pos.y, pos.z]);
            }
        }
        self.boat_server_passes(lp, key, driven);
        Ok(())
    }

    /// Admits a boat the server built into the level's store, with its body in the boat column.
    pub fn admit_new_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        base: EntityBase,
        cold: ColdBase,
        boat: Boat,
    ) -> EntityKey {
        let bounds = boat.bounds_at(base.position());
        let kind = base.kind;
        let key = crate::game::server_side::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            cold,
            bounds,
            FamilyBody::for_kind(kind),
            &[],
            true,
            move |bodies, key| {
                bodies.boats.insert(key, boat);
            },
        )
        .expect("a new boat's id and UUID are free in its pinned level");
        self.sync_boat_slots(lp, key);
        stamp_boat(lp, key);
        key
    }

    /// The rest of `AbstractBoat.tick` for the boat `key`: lava, fire, snow, ejection, bubble columns and contacts.
    pub(in crate::game::server_side) fn boat_server_passes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        driven: bool,
    ) {
        if boat_row(lp, key).is_none() {
            return;
        }
        self.journal_boat(lp, key);
        let Some(moves) = boat_pass_moves(lp, key, driven) else {
            return;
        };
        if self.boat_fire_passes(lp, key, moves) {
            return;
        }
        self.boat_powder_snow_snowflakes(lp, key);
        if driven {
            self.refresh_boat_status(lp, key);
        }
        if lp
            .common
            .lv
            .bodies
            .boats
            .get(key)
            .is_some_and(|b| b.out_of_control >= 60.0)
        {
            self.eject_boat_riders(lp, key);
        }
        if !self.boat_bubble_tick(lp, key) {
            return;
        }
        self.boat_contacts(lp, key);
    }

    /// Writes `vel` as the motion of the boat `key` through one store edit.
    fn set_boat_velocity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        vel: Vec3,
    ) {
        let changed = lp
            .common
            .lv
            .store
            .base(key)
            .is_some_and(|base| base.velocity != vel);
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_velocity(vel);
        }
        if changed {
            stamp_boat(lp, key);
        }
    }

    /// `AbstractBoat.onAboveBubbleColumn`: the column is remembered, the countdown starts and the splash goes to the listeners.
    pub(in crate::game::server_side) fn boat_above_bubble_column(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        drag_down: bool,
    ) {
        self.journal_boat(lp, key);
        let Some(b) = lp.common.lv.bodies.boats.get_mut(key) else {
            return;
        };
        b.above_bubble_column = true;
        b.bubble_down = drag_down;
        if b.bubble_time == 0 {
            b.bubble_time = BUBBLE_TIME;
        }
        self.sync_boat_slots(lp, key);
        if !self.common.boat_splash_roll(&mut lp.common, key) {
            return;
        }
        let Some((base, _)) = boat_row(lp, key) else {
            return;
        };
        let (id, p) = (base.id.get(), base.position());
        let ctx = if self.server_acting_vehicle_id(lp) == Some(id) && lp.common.pl.player.is_some()
        {
            self.player_context(lp, None)
        } else {
            self.who_context(lp, None, None)
        };
        self.post_game_event(lp, "minecraft:splash", [p.x, p.y, p.z], ctx);
    }

    /// `Entity.ejectPassengers`: the mobs get out here, the acting player gets out, and a server player is asked to.
    pub fn eject_boat_riders(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        self.eject_boat_mobs(lp, key);
        let Some((base, _)) = boat_row(lp, key) else {
            return;
        };
        let id = base.id.get();
        if self.server_acting_vehicle_id(lp) == Some(id) && lp.common.pl.player.is_some() {
            self.dismount_boat(lp, id);
        } else if self.guest_rides(lp, id) {
            self.journal_boat(lp, key);
            if let Some(b) = lp.common.lv.bodies.boats.get_mut(key)
                && !std::mem::replace(&mut b.eject_riders, true)
            {
                stamp_boat(lp, key);
            }
        }
    }

    /// `AbstractBoat.tickBubbleColumn`: a boat over a column for `BUBBLE_TIME` ticks is thrown up or pulled down.
    pub(in crate::game::server_side) fn tick_boat_bubble_column(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        vel: &mut Vec3,
    ) {
        self.journal_boat(lp, key);
        let counted = lp
            .common
            .lv
            .bodies
            .boats
            .get_mut(key)
            .and_then(Boat::tick_bubble_countdown);
        self.sync_boat_slots(lp, key);
        let Some(down) = counted else {
            return;
        };
        let Some((base, _)) = boat_row(lp, key) else {
            return;
        };
        let (id, p) = (base.id.get(), base.position());
        let event = if down {
            BUBBLE_DOWN_EVENT
        } else {
            BUBBLE_UP_EVENT
        };
        if down {
            self.eject_boat_riders(lp, key);
        }
        self.lan_entity_event(lp, id as i32, event, [p.x, p.y, p.z]);
        self.handle_bubble_column_effect(lp, key, down, vel);
    }

    /// `AbstractBoat.tick`'s second `applyEffectsFromBlocks`, the bubble columns and `tickBubbleColumn`; false when the boat broke.
    pub(in crate::game::server_side) fn boat_bubble_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some((base, b)) = boat_row(lp, key) else {
            return false;
        };
        let (id, pos, mut vel) = (base.id.get(), base.position(), base.velocity);
        let touches = self.common.boat_bubble_columns(&lp.common, b, pos);
        if !self.guest_rides(lp, id)
            && lp
                .common
                .lv
                .bodies
                .boats
                .get(key)
                .is_some_and(|b| b.eject_riders)
        {
            self.journal_boat(lp, key);
            if let Some(b) = lp.common.lv.bodies.boats.get_mut(key)
                && std::mem::replace(&mut b.eject_riders, false)
            {
                stamp_boat(lp, key);
            }
        }
        for pass in 0..2 {
            if pass == 1 && self.boat_second_step(lp, key, &mut vel) {
                return false;
            }
            for &column in &touches {
                if column.surface {
                    self.boat_above_bubble_column(lp, key, column.drag);
                } else {
                    self.boat_inside_bubble_column(lp, key, column, &mut vel);
                }
            }
        }
        self.tick_boat_bubble_column(lp, key, &mut vel);
        self.set_boat_velocity(lp, key, vel);
        if self.common.options.execution_role.is_client() {
            self.journal_boat(lp, key);
            if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
                b.tick_bubble_wobble();
            }
        }
        true
    }
    /// `PowderSnowBlock::entityInside` for a boat at `pos`: the powder snow cells its box, and its box before its move, reach into.
    pub(in crate::game::server_side) fn boat_powder_snow_cells(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        b: &Boat,
        pos: Vec3,
    ) -> Vec<[i32; 3]> {
        self.boat_reached_cells(b, pos, |p| self.common.is_powder_snow(&lp.common, p))
    }
    /// The cells a boat's box at `pos`, and the box it had before its move, reach into, in x, y, z order.
    pub(in crate::game::server_side) fn boat_reached_cells(
        &self,
        b: &Boat,
        pos: Vec3,
        is: impl Fn([i32; 3]) -> bool,
    ) -> Vec<[i32; 3]> {
        let mut cells = reached_cells(b.bounds_at(pos), &is);
        if b.previous != pos {
            for p in reached_cells(b.bounds_at(b.previous), &is) {
                if !cells.contains(&p) {
                    cells.push(p);
                }
            }
        }
        cells
    }
    /// `BaseFireBlock.fireDamage` of a fire block at `p`.
    pub(in crate::game::server_side) fn fire_damage_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        p: [i32; 3],
    ) -> Option<f32> {
        match &*self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(p[0], p[1], p[2]))
            .name
        {
            "minecraft:fire" => Some(1.0),
            "minecraft:soul_fire" => Some(2.0),
            _ => None,
        }
    }
    /// `Entity.baseTick` on a burning boat `key`: 1 fire damage every 20 ticks (none in lava), then a tick burns down; true when the fire broke it or a hook took it out of the level.
    pub(in crate::game::server_side) fn boat_fire_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some((base, b)) = boat_row(lp, key) else {
            return false;
        };
        let fire = base.fire_ticks;
        if fire <= 0 {
            return false;
        }
        let burn = fire % 20 == 0 && !self.in_lava(lp, b.bounds_at(base.position()));
        self.set_store_fire_ticks(lp, key, fire - 1);
        burn && (self.burn_boat(lp, key, 1.0, "minecraft:on_fire") || boat_row(lp, key).is_none())
    }
    /// The two `applyEffectsFromBlocks` in `AbstractBoat.tick`, over the `moves` of [`boat_pass_moves`]. Each pass walks its moves ([`Self::vehicle_inside_steps`]) and applies each step in `InsideBlockEffectType` order: powder snow freezes the boat (FREEZE), lava and fire thaw it (CLEAR_FREEZE), fire lights it (`BaseFireBlock.fireIgnite`, a cooldown tick at a time) and each fire block burns it, lava lights and hurts it ([`Self::boat_lava_pass`]), and a burning boat melts the powder snow (with `mob_griefing`) before water and powder snow put it out (EXTINGUISH). A hurt that breaks it ends the pass's steps. Then rain puts it out, and a boat neither burning nor lit has its cooldown cleared. A pass that put the boat out or thawed it ends with the extinguish sound (`wasOnFire && !isOnFire() || wasFreezing && !isFreezing()`, no `Silent` check, its pitch from the boat's own random). Rain and the sound come after `applyAndClear`, so they follow a pass that broke the boat too. The boat this game's own player rides meets lava like any other. True when the lava or the fire broke the boat, or a hook took it out of the level.
    pub(in crate::game::server_side) fn boat_fire_passes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        (mut recorded, straight): (Vec<Movement>, Movement),
    ) -> bool {
        let Some((base, b)) = boat_row(lp, key) else {
            return true;
        };
        let at = base.position();
        let top = b.bounds_at(at).max_position().y;
        // `isInRain`, asked once a pass ends with the boat burning: putting out one that isn't changes nothing.
        let mut rain = None;
        let griefing = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING);
        for movement in [&recorded[..], std::slice::from_ref(&straight)] {
            let Some((base, b)) = boat_row(lp, key) else {
                return true;
            };
            let (before, was_freezing) = (base.fire_ticks, b.ticks_frozen > 0);
            let steps = self.vehicle_inside_steps(
                lp,
                movement,
                |p| b.bounds_at(p),
                b.fall_distance,
                true,
                true,
            );
            let end = self.boat_pass_steps(lp, key, &steps, griefing);
            // Every way out of the steps hands their buffer back.
            self.reuse_inside_steps(steps);
            match end {
                PassEnd::Stands => {}
                PassEnd::Gone => return true,
                // After a break, rain and the extinguish sound still run on the broken boat.
                PassEnd::Broke {
                    mut random,
                    fire,
                    frozen,
                } => {
                    let burning =
                        fire > 0 && !*rain.get_or_insert_with(|| self.in_rain(lp, at, top));
                    if (before > 0 && !burning) || (was_freezing && frozen <= 0) {
                        let pitch = extinguish_pitch(&mut random);
                        self.extinguish_sound_at([at.x, at.y, at.z], pitch);
                    }
                    return true;
                }
            }
            let lit = boat_fire(lp, key) > 0;
            let put_out = lit && *rain.get_or_insert_with(|| self.in_rain(lp, at, top));
            let stored = boat_fire(lp, key);
            let now = if put_out { stored.min(0) } else { stored };
            let settled = if now <= 0 && now <= before { 0 } else { now };
            if settled != stored {
                self.set_store_fire_ticks(lp, key, settled);
            }
            self.sync_boat_slots(lp, key);
            let frozen = boat_frozen(lp, key);
            if (before > 0 && now <= 0) || (was_freezing && frozen <= 0) {
                let pitch = lp.common.lv.store.random_mut(key).map(extinguish_pitch);
                if let Some(pitch) = pitch {
                    self.extinguish_sound_at([at.x, at.y, at.z], pitch);
                }
            }
        }
        // The log's buffer goes back to the boat, emptied, for its next moves.
        recorded.clear();
        self.journal_boat(lp, key);
        if let Some(b) = lp.common.lv.bodies.boats.get_mut(key)
            && b.recorded_moves.is_empty()
        {
            b.recorded_moves = recorded;
        }
        false
    }
    /// One `applyAndClear` of [`Self::boat_fire_passes`]: `steps` in order, until the boat goes.
    fn boat_pass_steps(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        steps: &[crate::game::entity_server::InsideStep],
        griefing: bool,
    ) -> PassEnd {
        for step in steps {
            if !step.snow.is_empty() || step.thaws() {
                self.journal_boat(lp, key);
                if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
                    if !step.snow.is_empty() {
                        b.ticks_frozen = (b.ticks_frozen + 1)
                            .min(sunrise_sim::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE);
                    }
                    if step.thaws() {
                        b.ticks_frozen = 0;
                    }
                }
            }
            if !step.fire.is_empty() {
                let stored = boat_fire(lp, key);
                let mut fire = stored;
                if fire < 0 {
                    fire += 1;
                }
                if fire >= 0 {
                    // igniteForSeconds(8)
                    fire = fire.max(160);
                }
                if fire != stored {
                    self.set_store_fire_ticks(lp, key, fire);
                }
            }
            for &damage in &step.fire {
                let Some(random) = lp.common.lv.store.random_mut(key).map(|r| r.clone()) else {
                    return PassEnd::Gone;
                };
                let (fire, frozen) = (boat_fire(lp, key), boat_frozen(lp, key));
                if self.burn_boat(lp, key, damage, "minecraft:in_fire") {
                    return PassEnd::Broke {
                        random,
                        fire,
                        frozen,
                    };
                }
                if boat_row(lp, key).is_none() {
                    return PassEnd::Gone;
                }
            }
            if step.lava > 0
                && let Some(random) = self.boat_lava_pass(lp, key, step.lava)
            {
                // Lava lit it (300 ticks at least) and thawed it before the hurt that broke it.
                return PassEnd::Broke {
                    random,
                    fire: 300,
                    frozen: 0,
                };
            }
            if boat_row(lp, key).is_none() {
                return PassEnd::Gone;
            }
            if griefing && boat_fire(lp, key) > 0 && !step.snow.is_empty() {
                for &cell in &step.snow {
                    self.powder_snow_melt(lp, cell);
                }
                // The melt's level and game events run hooks, which may have removed the boat.
                if boat_row(lp, key).is_none() {
                    return PassEnd::Gone;
                }
            }
            if step.extinguishes() && boat_fire(lp, key) > 0 {
                // clearFire
                self.set_store_fire_ticks(lp, key, 0);
            }
        }
        PassEnd::Stands
    }
    /// `VehicleEntity.hurtServer` for fire (`inFire`, `onFire`), which an `Invulnerable` boat ignores; true when the boat broke.
    pub(in crate::game::server_side) fn burn_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        damage: f32,
        damage_type: &str,
    ) -> bool {
        let Some((base, b)) = boat_row(lp, key) else {
            return false;
        };
        let (id, kind) = (base.id.get(), b.entity_type());
        let invulnerable = self.saved_refuses_damage(lp, id, damage_type, false);
        let source = sunrise_sim::health::HurtSource {
            damage_type,
            causing: 0,
            direct: 0,
            position: None,
            direct_type: None,
        };
        if self.native_nonliving_invulnerable(lp, id, &kind, source, invulnerable) {
            return false;
        }
        // The hook may have removed the boat, which takes no hurt.
        boat_row(lp, key).is_some() && self.hurt_boat(lp, key, damage, false)
    }
    /// `PowderSnowBlock::entityInside`'s `ServerLevel.sendParticles`: a boat moving sideways in powder snow throws snowflakes.
    pub(in crate::game::server_side) fn boat_powder_snow_snowflakes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some((base, b)) = boat_row(lp, key) else {
            return;
        };
        let pos = base.position();
        let cells = self.boat_powder_snow_cells(lp, b, pos);
        if cells.is_empty() {
            return;
        }
        let known = pos.subtract(b.previous);
        for _ in 0..2 {
            for cell in &cells {
                if let Some(velocity) =
                    snowflake_velocity(known, lp.common.lv.world.random.get_mut())
                {
                    self.lan_snowflake([pos.x, f64::from(cell[1] + 1), pos.z], velocity, lp);
                }
            }
        }
    }
    /// `LavaFluid.entityInside` for a boat, or the same from a filled lava cauldron (`LavaCauldronBlock.entityInside`), the `count` of them one `applyEffectsFromBlocks` meets: `LAVA_IGNITE` lights it (`Entity.lavaIgnite`: `igniteForSeconds(15)`, which keeps a longer fire), then each block's `Entity.lavaHurt` runs until one breaks it (`InsideBlockEffectApplier.StepBasedCollector` stops at a dead entity). `VehicleEntity.hurtServer` adds ten times the 4 damage and breaks the boat past 40, so two hurts break it. A hurt it refuses (`Invulnerable`, or a mod cancelling it) plays no sound, and a silent boat plays none either; the sound's pitch comes from the boat's own random. Lava's `CLEAR_FREEZE` has already thawed it; `lavaIgnite`'s `igniteForTicks` clears the frost too. When a hurt broke it, the boat's random as it was then (nothing draws from it while it breaks), for the pass's extinguish sound. A boat a hook took out of the level takes no more hurts; the caller finds that out from its row.
    pub(in crate::game::server_side) fn boat_lava_pass(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        count: usize,
    ) -> Option<EntityRandom> {
        boat_row(lp, key)?;
        let fire = boat_fire(lp, key);
        self.journal_boat(lp, key);
        if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
            b.ticks_frozen = 0;
        }
        self.set_store_fire_ticks(lp, key, fire.max(300));
        self.sync_boat_slots(lp, key);
        for _ in 0..count {
            // A hook in the last hurt may have removed the boat.
            let (base, b) = boat_row(lp, key)?;
            let (p, id, kind) = (base.position(), base.id.get(), b.entity_type());
            let vanilla = self.saved_refuses_damage(lp, id, "minecraft:lava", false);
            if self.refuses_lava_hurt(lp, id, &kind, vanilla) {
                continue;
            }
            // So may the invulnerability hook.
            boat_row(lp, key)?;
            // Breaking takes the boat out of the level; its random stays here.
            let mut random = lp.common.lv.store.random_mut(key)?.clone();
            // A hit a mod cancels (`native_vehicle_damage`) is refused too.
            let Some(broke) = self.hurt_boat_result(lp, key, 4.0, false) else {
                continue;
            };
            if !self.entity_silent(lp, id) {
                let pitch = match lp.common.lv.store.random_mut(key) {
                    Some(live) if !broke => lava_hurt_pitch(live),
                    _ => lava_hurt_pitch(&mut random),
                };
                self.burn_sound([p.x, p.y, p.z], pitch);
            }
            if broke {
                return Some(random);
            }
        }
        None
    }
    /// Whether a vehicle's box, deflated by 1e-5, reaches into lava below its surface (`Entity.collidedWithFluid`).
    pub(in crate::game) fn in_lava(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        bb: Aabb,
    ) -> bool {
        let (lo, hi) = (bb.min_position(), bb.max_position());
        let e = 1.0e-5;
        for x in (lo.x + e).floor() as i32..=(hi.x - e).floor() as i32 {
            for y in (lo.y + e).floor() as i32..=(hi.y - e).floor() as i32 {
                for z in (lo.z + e).floor() as i32..=(hi.z - e).floor() as i32 {
                    if let Some((height, _)) =
                        self.common
                            .fluid_height_of(&lp.common, x, y, z, Some(Fluid::Lava))
                        && lo.y + e < f64::from(y) + f64::from(height)
                    {
                        return true;
                    }
                }
            }
        }
        false
    }
    /// `AbstractBoat.modifyPassengerFluidInteractionBox`: the ridden boat's box and whether it is underwater.
    pub(in crate::game::server_side) fn riding_boat_fluid_box(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<RiddenBoat> {
        let key = boat_key_by_id(lp, self.server_acting_vehicle_id(lp)?)?;
        let (base, b) = boat_row(lp, key)?;
        Some(RiddenBoat {
            under_water: b.under_water(),
            max_y: b.bounds_at(base.position()).max_position().y,
        })
    }
    /// The acting player gets out of boat `boat_wire`: in front of it if there is floor there, else on top of the boat.
    pub(in crate::game) fn dismount_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        boat_wire: u32,
    ) {
        if self.server_acting_vehicle_id(lp) != Some(boat_wire) {
            return;
        }
        let Some(key) = boat_key_by_id(lp, boat_wire) else {
            return;
        };
        let Some(ServerOccupant::Player(body)) = self.acting_player_occupant(lp) else {
            return;
        };
        // The ride transition asks a mod's mount hook and keeps the player seated on a veto.
        if !matches!(
            self.stop_riding_actor(lp, ActorRef::Player(body), false),
            Ok(true)
        ) {
            return;
        }
        self.journal_boat(lp, key);
        stamp_boat(lp, key);
        // `AbstractBoat.tick`'s non-authoritative branch: a boat nobody drives drops its cached motion.
        self.set_boat_velocity(lp, key, Vec3::ZERO);
        if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
            b.delta_rotation = 0.0;
        }
        let Some(at) = lp.common.lv.store.base(key).map(EntityBase::position) else {
            return;
        };
        if self.dismount_in_portal(lp, at) {
            return;
        }
        let target = self.boat_player_dismount_target(lp, key, lp.common.pl.yaw);
        if let Some(p) = lp.common.pl.player.as_mut() {
            p.position = target;
            p.velocity = Vec3::ZERO;
        }
    }
    /// Where the boat `key` lets a player facing `yaw` off.
    pub(in crate::game) fn boat_player_dismount_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
        yaw: f32,
    ) -> Vec3 {
        self.boat_dismount_target(lp, key, f64::from(0.6_f32), yaw)
    }
    /// `AbstractBoat.getDismountLocationForPassenger` of the boat `key` for a passenger `width` wide facing `yaw`.
    pub(in crate::game) fn boat_dismount_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
        width: f64,
        yaw: f32,
    ) -> Vec3 {
        let (base, b) = boat_row(lp, key).expect("a dismount target is asked of a live boat");
        let pos = base.position();
        let sqrt_of_two = 2.0_f64.sqrt() as f32;
        let escape = sunrise_world::living_air::escape_vector(
            f64::from(WIDTH as f32 * sqrt_of_two),
            width,
            yaw,
        );
        let (x, z) = (pos.x + escape.x, pos.z + escape.z);
        let top = b.bounds_at(pos).max_position().y;
        let (bx, by, bz) = (x.floor() as i32, top.floor() as i32, z.floor() as i32);
        let below = self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(bx, by - 1, bz));
        let here = self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(bx, by, bz));
        if below.fluid != Fluid::Water
            && !here.full_collision
            && (below.full_collision || below.legacy_solid)
        {
            Vec3::new(x, f64::from(by), z)
        } else {
            Vec3::new(pos.x, top, pos.z)
        }
    }
    /// `Entity.setYRot` on a boat just made (its old rotation moves with it).
    pub(in crate::game::server_side) fn set_boat_yaw(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        yaw: f32,
    ) {
        let Some(key) = boat_key_by_id(lp, id) else {
            return;
        };
        self.journal_boat(lp, key);
        let Some(b) = lp.common.lv.bodies.boats.get_mut(key) else {
            return;
        };
        b.yaw = yaw;
        b.previous_yaw = yaw;
        let pitch = b.pitch;
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_rotation(yaw, pitch);
        }
        stamp_boat(lp, key);
    }
    /// `handlePaddleBoat`: the paddles of the boat `boat`, set by the client that controls it.
    pub(in crate::game) fn server_set_boat_paddles(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        boat: EntityKey,
        paddles: [bool; 2],
    ) {
        if lp
            .common
            .lv
            .bodies
            .boats
            .get(boat)
            .is_some_and(|b| (b.paddling, b.paddle_controller) != (paddles, true))
        {
            self.journal_boat(lp, boat);
            if let Some(b) = lp.common.lv.bodies.boats.get_mut(boat) {
                b.paddling = paddles;
                b.paddle_controller = true;
            }
            stamp_boat(lp, boat);
        }
        self.sync_boat_slots(lp, boat);
    }
    /// `handleMoveVehicle` for a boat once its client move is applied: its previous pose, ground and fall (`AbstractBoat.checkFallDamage`).
    pub(in crate::game) fn server_boat_after_client_move(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        boat: EntityKey,
        previous: Vec3,
        previous_yaw: f32,
        resolved_y: f64,
    ) {
        let Some(base) = lp.common.lv.store.base(boat) else {
            return;
        };
        let (pos, yaw, pitch) = (base.position(), base.yaw, base.pitch);
        let (on_ground, mut probe) = (base.flags.contains(BaseFlags::ON_GROUND), base.velocity);
        self.journal_boat(lp, boat);
        let Some(b) = lp.common.lv.bodies.boats.get_mut(boat) else {
            return;
        };
        let before = (
            [
                b.previous.x.to_bits(),
                b.previous.y.to_bits(),
                b.previous.z.to_bits(),
            ],
            b.previous_yaw.to_bits(),
            b.yaw.to_bits(),
            b.pitch.to_bits(),
            b.ground.on_ground,
            b.fall_distance.to_bits(),
        );
        let moved = (
            [
                previous.x.to_bits(),
                previous.y.to_bits(),
                previous.z.to_bits(),
            ],
            previous_yaw.to_bits(),
            b.pitch.to_bits(),
        ) != (
            [pos.x.to_bits(), pos.y.to_bits(), pos.z.to_bits()],
            yaw.to_bits(),
            pitch.to_bits(),
        );
        b.previous = previous;
        b.previous_yaw = previous_yaw;
        b.yaw = yaw;
        b.pitch = pitch;
        b.ground.on_ground = on_ground;
        let bounds = b.bounds_at(pos);
        // The server's baseTick resets the fall in water, which this boat's skipped tick does not run.
        let (water, _, _) = sunrise_sim::entities::update_entity_fluids(
            bounds,
            pos,
            bounds.max_position().y,
            &mut probe,
            &lp.common.lv.world,
            &self.common.res.motion().fluids,
            &self.common.loop_context,
        );
        let fall = match lp.common.lv.bodies.boats.get(boat) {
            Some(_) if water > 0.0 => 0.0,
            Some(b) => self.common.boat_fall(&lp.common, b, pos, resolved_y),
            None => return,
        };
        let mut changed = moved;
        if let Some(b) = lp.common.lv.bodies.boats.get_mut(boat) {
            b.fall_distance = fall;
            let after = (
                [
                    b.previous.x.to_bits(),
                    b.previous.y.to_bits(),
                    b.previous.z.to_bits(),
                ],
                b.previous_yaw.to_bits(),
                b.yaw.to_bits(),
                b.pitch.to_bits(),
                b.ground.on_ground,
                b.fall_distance.to_bits(),
            );
            changed |= after != before;
        }
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(boat) {
            actor.set_fall_distance(fall);
        }
        if changed {
            stamp_boat(lp, boat);
        }
    }
    /// `BoatItem.use`: aim at a block or the water surface.
    pub(in crate::game::server_side) fn place_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) -> bool {
        let Some((boat, at)) = self.boat_to_place(lp, stack) else {
            return false;
        };
        let id = commit_next_entity_id(&mut self.server.next_entity);
        let Some(entity_id) = mod_api::EntityId::new(id) else {
            return false;
        };
        let uuid = self.mob_uuid(lp, id);
        let (kind, yaw) = (boat.entity_type(), boat.yaw);
        let mut base = EntityBase::new(entity_id, boat.kind(), uuid, at, DEFAULT_MAX_AIR);
        base.yaw = yaw;
        let chunk = (at.x.floor() as i32 >> 4, at.z.floor() as i32 >> 4);
        lp.common.lv.world.modified.insert(chunk);
        let key = self.admit_new_boat(lp, base, ColdBase::new(), boat);
        self.apply_item_stack_config(lp, super::commands::Target::Boat(id), &kind, stack, true);
        // BoatItem.use: setYRot(player.getYRot()) after the stack's config.
        self.set_boat_yaw(lp, id, yaw);
        self.lan_add_joined(lp, key);
        if self.server.serving.is_some() || self.common.options.dedicated.is_some() {
            self.native_vehicle_create(lp, &kind, [at.x, at.y, at.z]);
        }
        // BoatItem.use: ENTITY_PLACE at the hit (the boat's position), by the player.
        let ctx = self.player_context(lp, None);
        self.post_game_event(lp, "minecraft:entity_place", [at.x, at.y, at.z], ctx);
        if !lp.common.pl.creative {
            self.consume_held(lp);
        }
        self.award_stat(lp, "used", &stack.item, 1);
        self.swing_arm(lp);
        true
    }
    /// `AbstractBoat.interact`: board the boat under the crosshair, or the one a guest's interact packet named.
    pub(in crate::game::server_side) fn interact_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Option<InteractTarget>,
    ) -> bool {
        let Some((key, d)) = (match target {
            Some(t) => u32::try_from(t.id)
                .ok()
                .and_then(|id| boat_key_by_id(lp, id))
                .map(|key| (key, 0.0)),
            None => self.server_boat_hit(lp),
        }) else {
            return false;
        };
        let Some((base, b)) = boat_row(lp, key) else {
            return false;
        };
        let (id, chest, out_of_control) = (base.id.get(), b.chest, b.out_of_control);
        let sneaking = self.server_acting_sneak(lp);
        // Only a client's own pick is stopped by a block: the range check passed.
        if target.is_none() && !self.before_block(lp, d) {
            return false;
        }
        // AbstractBoat.interact starts with Entity.interact: the lead.
        if self.interact_boat_leash(lp, key) {
            self.swing_arm(lp);
            return true;
        }
        let riding = self.acting_vehicle(lp).is_some();
        // ChestBoat.interact: sneaking (or a full seat) opens the chest.
        if chest && (sneaking || riding || !self.boat_has_room(lp, key)) {
            self.open_chest_boat_container(lp, key);
            self.swing_arm(lp);
            return true;
        }
        if sneaking || out_of_control >= 60.0 || riding || !self.boat_has_room(lp, key) {
            return false;
        }
        self.start_riding_target(
            lp,
            super::commands::Target::Player,
            super::commands::Target::Boat(id),
            false,
        );
        true
    }
    /// `ContainerEntity.interactWithContainerVehicle` (`AbstractChestBoat`): its 27 slots go under a placeholder key that the menu edits.
    pub(in crate::game::server_side) fn open_chest_boat_container(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some((base, b)) = boat_row(lp, key) else {
            return;
        };
        let slot = (
            i32::MAX - 15,
            super::minecarts::CART_KEY_Y,
            base.id.get() as i32,
        );
        let at = base.position().components();
        let items = b.items.clone();
        // `startOpen` shares one container, it does not reset it.
        if !lp.common.lv.world.block_entities.contains_key(&slot) {
            lp.common
                .lv
                .world
                .block_entities
                .insert(slot, sunrise_level::containers::BlockEntity::Chest(items));
        }
        lp.common.pl.container = Some(slot);
        self.server_set_acting_use(lp, false);
        let ctx = self.player_context(lp, None);
        self.post_game_event(lp, "minecraft:container_open", at, ctx);
        self.anger_piglins(lp, true);
    }
    /// `AbstractChestBoat.openCustomInventoryScreen`: the inventory key while riding a chest boat opens its chest.
    pub(in crate::game::server_side) fn open_ridden_chest_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        let Some(key) = self.acting_vehicle(lp).and_then(ServerOccupant::entity_key) else {
            return false;
        };
        if !lp.common.lv.bodies.boats.get(key).is_some_and(|b| b.chest) {
            return false;
        }
        self.open_chest_boat_container(lp, key);
        true
    }
    /// `VehicleEntity.hurtServer` from the player's attack.
    pub(in crate::game::server_side) fn attack_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        let Some((key, d)) = self.server_boat_hit(lp) else {
            return false;
        };
        if !self.before_block(lp, d) || self.mob_hit(lp).is_some_and(|m| m.1 < d) {
            return false;
        }
        self.strike_boat(lp, key);
        self.swing_arm(lp);
        true
    }
    /// The accepted boat target, shared by aimed attacks and headless parity.
    pub(in crate::game) fn strike_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some((base, b)) = boat_row(lp, key) else {
            return;
        };
        let (id, kind, chest) = (base.id.get() as i32, b.entity_type(), b.chest);
        let area = b.bounds_at(base.position());
        // Player.attack's full damage against the boat's entity type.
        let (damage, scale, _, magic) = self.melee_damage(lp, &kind, false, Some(id as u32));
        let sweep = self.sweep_before_hit(lp, &kind, false);
        let attacker = self.own_entity_id(lp);
        let source = sunrise_sim::health::HurtSource {
            damage_type: "minecraft:player_attack",
            causing: attacker,
            direct: attacker,
            position: None,
            direct_type: None,
        };
        let vanilla = self.saved_refuses_damage(
            lp,
            id as u32,
            "minecraft:player_attack",
            lp.common.pl.creative,
        );
        let invulnerable = crate::game::entity_server::damage_level_of!(lp;
            self,
            lp.pl.combat.0.attack(),
            no_push,
            None
        )
        .invulnerability_check(
            sunrise_sim::health::Hurting::Entity(id, &kind, source),
            vanilla,
        );
        let hurt = if invulnerable {
            None
        } else {
            self.hurt_boat_result(lp, key, damage, lp.common.pl.creative)
        };
        // AbstractChestBoat.destroy: a hit that breaks a chest boat angers the piglins that see it.
        if chest
            && hurt == Some(true)
            && !lp.common.pl.creative
            && self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS)
        {
            self.anger_piglins(lp, true);
        }
        self.vehicle_attack_sounds(lp, area, sweep, magic.then_some(id));
        if damage > 0.0
            && let Some(destroyed) = hurt
        {
            let (knockback, _) =
                self.extra_knockback(lp, &kind, id as u32, scale, Some("minecraft:player_attack"));
            if knockback > 0.0 {
                // Player.causeExtraKnockback uses Entity.push for a boat, not LivingEntity.knockback.
                if !destroyed {
                    let (x, z) = self.extra_knockback_direction(lp);
                    if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
                        let velocity = actor.velocity_mut();
                        velocity.x += f64::from(-(x as f32) * knockback);
                        velocity.y += 0.1;
                        velocity.z += f64::from(-(z as f32) * knockback);
                    }
                    stamp_boat(lp, key);
                }
                self.special_attack_slowdown(lp, knockback);
            }
            self.remember_player_target(lp, None);
            self.special_attack_exhaustion(lp);
        }
        // Player.onAttack: the hit starts the attack strength again.
        lp.pl.attack_ticks = 0;
    }
    /// `VehicleEntity.hurtServer`: wobble, add the damage and break past 40; true when the boat was removed.
    pub fn hurt_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        damage: f32,
        creative: bool,
    ) -> bool {
        self.hurt_boat_result(lp, key, damage, creative)
            .unwrap_or(false)
    }
    /// Whether a spectator must be refused this boat's menu.
    pub(in crate::game) fn boat_loot_pending(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        matches!(
            self.common.persist_raw(&lp.common, id),
            Some(sunrise_core::nbt::Tag::Compound(map)) if map.contains_key(&"LootTable".into())
        )
    }

    /// Existing boat access routes all use the shared unpack operation.
    pub fn unpack_boat_loot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        player: bool,
    ) {
        let Some((base, _)) = boat_row(lp, key) else {
            return;
        };
        let id = base.id.get();
        let player = player.then(|| self.native_acting_player(lp)).flatten();
        self.unpack_loot(
            lp,
            sunrise_gameplay_common::game::container_loot_level::LootTarget::Boat(id),
            player,
        );
    }

    /// `VehicleEntity.hurtServer` for the boat `key`: `Some(removed)`, or `None` when a mod canceled the damage.
    pub fn hurt_boat_result(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        mut damage: f32,
        creative: bool,
    ) -> Option<bool> {
        let id = lp.common.lv.store.base(key)?.id.get();
        let target = super::commands::Target::Boat(id);
        let (store, persist) = (&lp.common.lv.store, &lp.common.lv.persist);
        if is_destroying_vehicle(store, persist, &target)
            || is_preparing_vehicle_removal(store, persist, &target)
        {
            return Some(true);
        }
        let mut cancel = false;
        self.native_vehicle_damage(lp, "boat", &mut damage, &mut cancel);
        if cancel {
            return None;
        }
        // A hook may have removed the boat.
        if is_removal_pending(&lp.common.lv.store, &lp.common.lv.persist, &target)
            || boat_row(lp, key).is_none()
        {
            return Some(true);
        }
        self.journal_boat(lp, key);
        let b = lp.common.lv.bodies.boats.get_mut(key)?;
        b.hurt_dir = -b.hurt_dir;
        b.hurt_time = 10;
        b.damage += damage * 10.0;
        let destroyed = creative || b.damage > 40.0;
        let (item, slots) = (b.entity_type(), b.items.len());
        self.sync_boat_slots(lp, key);
        let at = lp.common.lv.store.base(key)?.position().components();
        if destroyed {
            self.native_vehicle_destroy(lp, "boat", at);
            let hooked_away = boat_row(lp, key).is_none();
            let killed = !hooked_away && self.kill_vehicle_object(lp, target);
            if hooked_away || killed {
                stamp_boat(lp, key);
            }
            if !killed {
                return Some(true);
            }
            // `VehicleEntity.destroy`: `kill` (the boat's own ENTITY_DIE), then the boat item on the death path only.
            if !creative {
                self.entity_killed_event(lp, at, false);
            }
            // The item drops only with `entity_drops` on, by `spawnAtLocation`.
            if !creative
                && self
                    .common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS)
            {
                self.spawn_item_own(
                    lp,
                    ItemStack {
                        item: Arc::from(item.as_str()),
                        count: 1,
                        damage: 0,
                        extra: None,
                    },
                    at,
                    10,
                );
                // AbstractChestBoat.destroy: `chestVehicleDestroyed` drops the emptied chest again, which only draws each slot's spot.
                if slots != 0 {
                    self.drop_vehicle_contents(lp, at, &vec![None; slots]);
                }
            }
        }
        Some(destroyed)
    }
}

use sunrise_gameplay_common::game::side_ops::lan::LanSideGameExt as _;

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::boats_common::BoatsCommonGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

use sunrise_gameplay_common::game::boats_common::BoatStatusGameExt as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use sunrise_gameplay_common::game::server_side::boats::tests::boat;

    use super::*;
    use sunrise_gameplay_common::game::boats_common::{
        powder_snow_stuck, registered_boat, saved_ticks_frozen,
    };

    fn oak(at: Vec3) -> Boat {
        Boat::new("oak".into(), at, 0.0)
    }

    #[test]
    fn boat_admission_uses_registered_entity_ids() {
        let registry = sunrise_game_data::registries::Registries {
            entity_types: vec![
                "minecraft:bamboo_chest_raft".into(),
                "minecraft:oak_boat".into(),
                "minecraft:pig".into(),
            ],
            ..Default::default()
        };
        assert_eq!(
            registered_boat("minecraft:oak_boat", &registry),
            Some(("oak", false))
        );
        assert_eq!(
            registered_boat("minecraft:bamboo_chest_raft", &registry),
            Some(("bamboo", true))
        );
        assert_eq!(registered_boat("minecraft:bamboo_boat", &registry), None);
        assert_eq!(registered_boat("minecraft:pig", &registry), None);
    }

    /// `AbstractBoat.tickBubbleColumn` on a client: the wobble grows while the bubble time runs and fades after.
    #[test]
    fn the_wobble_grows_while_the_bubble_time_runs_and_fades_after() {
        let mut b = boat();
        b.bubble_time = BUBBLE_TIME;
        for _ in 0..30 {
            b.tick_bubble_wobble();
        }
        // 0.05 a tick, capped at 1.
        assert_eq!(b.bubble_multiplier, 1.0);
        // 10 * sin(0.5 * tickCount) * multiplier.
        let expected = 10.0 * (0.5 * 30.0f64).sin() as f32;
        assert!((b.bubble_angle - expected).abs() < 1.0e-4);
        // The render angle lerps between the last two ticks.
        let mid = b.bubble_angle(0.5);
        assert!((mid - (b.bubble_angle_old + b.bubble_angle) / 2.0).abs() < 1.0e-5);
        // Once the bubble time is 0 the multiplier fades by 0.1 a tick.
        b.bubble_time = 0;
        for _ in 0..4 {
            b.tick_bubble_wobble();
        }
        assert!((b.bubble_multiplier - 0.6).abs() < 1.0e-5);
        for _ in 0..10 {
            b.tick_bubble_wobble();
        }
        assert_eq!(b.bubble_multiplier, 0.0);
        assert_eq!(b.bubble_angle, 0.0);
    }

    /// `AbstractBoat.tickBubbleColumn` on the server: a boat held over a column fires on the 60th tick, then restarts.
    #[test]
    fn the_bubble_countdown_fires_every_sixty_ticks_over_a_column() {
        for down in [false, true] {
            let mut b = boat();
            let mut fired = Vec::new();
            for tick in 1..=130 {
                // What boat_above_bubble_column does each tick.
                b.above_bubble_column = true;
                b.bubble_down = down;
                if b.bubble_time == 0 {
                    b.bubble_time = BUBBLE_TIME;
                }
                if let Some(d) = b.tick_bubble_countdown() {
                    fired.push((tick, d));
                }
                assert!(!b.above_bubble_column);
            }
            assert_eq!(fired, vec![(60, down), (120, down)]);
        }
    }

    /// Leaving the column resets the time: nothing fires, and a boat with no time left does nothing over a column.
    #[test]
    fn leaving_the_column_resets_the_bubble_countdown() {
        let mut b = boat();
        b.bubble_time = BUBBLE_TIME;
        for _ in 0..30 {
            b.above_bubble_column = true;
            assert_eq!(b.tick_bubble_countdown(), None);
        }
        assert_eq!(b.bubble_time, 30);
        // A tick away from the column.
        assert_eq!(b.tick_bubble_countdown(), None);
        assert_eq!(b.bubble_time, 0);
        b.above_bubble_column = true;
        assert_eq!(b.tick_bubble_countdown(), None);
        assert!(b.above_bubble_column);
    }

    #[test]
    fn a_boat_that_never_saw_a_column_does_not_wobble() {
        let mut b = boat();
        for _ in 0..10 {
            b.tick_bubble_wobble();
        }
        assert_eq!(b.bubble_angle, 0.0);
        assert_eq!(b.bubble_angle(0.5), 0.0);
    }

    /// #8156: the powder snow cells a boat's box reaches into, its box deflated by 1e-5.
    #[test]
    fn a_boat_reaches_the_powder_snow_cells_its_box_touches() {
        let at = Vec3::new(10.5, 64.0, 10.5);
        let b = oak(at);
        let snow = |cells: &'static [[i32; 3]]| move |p: [i32; 3]| cells.contains(&p);
        // Inside, a corner cell, and a cell the box only ends against.
        assert_eq!(
            reached_cells(b.bounds_at(at), snow(&[[10, 64, 10]])),
            vec![[10, 64, 10]]
        );
        assert_eq!(
            reached_cells(
                b.bounds_at(at),
                snow(&[[9, 64, 11], [12, 64, 10], [10, 65, 10]])
            ),
            vec![[9, 64, 11]],
            "the cell beyond the edge and the one above the box are not reached"
        );
        let edge_at = Vec3::new(11.3125, 64.0, 10.5);
        let edge = oak(edge_at);
        assert!(reached_cells(edge.bounds_at(edge_at), snow(&[[12, 64, 10]])).is_empty());
        // x, y, z order.
        let all = reached_cells(b.bounds_at(at), |_| true);
        assert_eq!(all.len(), 9);
        assert_eq!((all[0], all[8]), ([9, 64, 9], [11, 64, 11]));
    }

    /// `Entity.move`: a boat made stuck goes its velocity times the multiplier once, and loses its velocity.
    #[test]
    fn a_stuck_boat_moves_a_part_of_its_velocity_once() {
        let mut b = oak(Vec3::ZERO);
        let mut vel = Vec3::new(1.0, 0.5, 2.0);
        assert_eq!(b.take_movement(&mut vel), Vec3::new(1.0, 0.5, 2.0));
        assert_eq!(vel, Vec3::new(1.0, 0.5, 2.0));
        b.stuck = powder_snow_stuck();
        let moved = b.take_movement(&mut vel);
        let slow = f64::from(0.9_f32);
        assert_eq!(moved, Vec3::new(slow, 0.75, 2.0 * slow));
        assert_eq!((vel, b.stuck), (Vec3::ZERO, Vec3::ZERO));
        vel = Vec3::new(0.0, 0.1, 1.0);
        assert_eq!(b.take_movement(&mut vel), Vec3::new(0.0, 0.1, 1.0), "spent");
    }

    /// `Entity.saveWithoutId` writes `TicksFrozen` only while positive; `Entity.load` reads it.
    #[test]
    fn a_boat_saves_and_loads_ticks_frozen() {
        let at = Vec3::new(0.0, 64.0, 0.0);
        let mut b = oak(at);
        let base = EntityBase::new(
            mod_api::EntityId::new(1).unwrap(),
            b.kind(),
            [0; 4],
            at,
            DEFAULT_MAX_AIR,
        );
        assert_eq!(
            b.to_nbt(&base, None, &Default::default())
                .get("TicksFrozen"),
            None
        );
        b.ticks_frozen = 6;
        let saved = b.to_nbt(&base, None, &Default::default());
        assert_eq!(saved.get("TicksFrozen"), Some(&Tag::Int(6)));
        assert_eq!(saved_ticks_frozen(&saved), 6);
        b.ticks_frozen = 0;
        assert_eq!(
            b.to_nbt(&base, Some(&saved), &Default::default())
                .get("TicksFrozen"),
            None
        );
    }
    /// `PowderSnowBlock.entityInside`'s snowflake: only for an entity that moved sideways, and then only when a coin falls so.
    #[test]
    fn a_boat_moving_sideways_in_powder_snow_throws_snowflakes_now_and_then() {
        use sunrise_core::random::LegacyRandom;
        // Still or only rising: no coin is drawn.
        let mut random = LegacyRandom::new(7);
        let mut untouched = LegacyRandom::new(7);
        assert_eq!(
            snowflake_velocity(Vec3::new(0.0, 0.4, 0.0), &mut random),
            None
        );
        assert_eq!(random.next_int(), untouched.next_int());
        let known = Vec3::new(0.1, 0.0, 0.0);
        // One stream, as the server's: about half the calls draw a snowflake.
        let mut stream = LegacyRandom::new(42);
        let flakes: Vec<[f64; 3]> = (0..200)
            .filter_map(|_| snowflake_velocity(known, &mut stream))
            .collect();
        assert!(
            (60..=140).contains(&flakes.len()),
            "about half the seeds: {}",
            flakes.len()
        );
        let limit = f64::from(0.083_333_336_f32);
        for [x, y, z] in flakes {
            assert!(x.abs() <= limit && z.abs() <= limit);
            assert_eq!(y, f64::from(0.05_f32));
        }
        // Either horizontal axis is enough.
        assert!(
            (0..64)
                .any(|_| { snowflake_velocity(Vec3::new(0.0, 0.0, -0.1), &mut stream).is_some() })
        );
    }

    #[test]
    #[ignore = "daily"]
    fn client_move_stamps_boat_on_ground_and_fall_distance_changes() {
        use crate::game::native_entity_refs::tests::with_game;
        use sunrise_sim::turn_changes::ConsumerId;

        with_game(|game| {
            game.with_turn(|game, lp| {
                let pos = Vec3::new(0.5, 64.0, 0.5);
                let boat = oak(pos);
                let id = commit_next_entity_id(&mut game.server.next_entity);
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    boat.kind(),
                    [0, 0, 0, id as i32],
                    pos,
                    DEFAULT_MAX_AIR,
                );
                let key = game.admit_new_boat(lp, base, ColdBase::new(), boat);

                if let Some((mut actor, _)) = game.edit_server(lp).turn_view(key) {
                    actor.set_on_ground(true);
                }
                if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
                    b.ground.on_ground = false;
                    b.fall_distance = 0.0;
                }
                lp.common
                    .lv
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::Seen);
                game.server_boat_after_client_move(lp, key, pos, 0.0, 0.0);
                assert!(
                    lp.common
                        .lv
                        .store
                        .turn_changes()
                        .is_consumer_dirty(ConsumerId::Seen, ChangeDomain::Boat)
                );

                if let Some((mut actor, _)) = game.edit_server(lp).turn_view(key) {
                    actor.set_on_ground(false);
                }
                if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
                    b.ground.on_ground = false;
                    b.fall_distance = 0.0;
                }
                lp.common
                    .lv
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::Seen);
                game.server_boat_after_client_move(lp, key, pos, 0.0, -3.0);
                let feed = lp.common.lv.store.turn_changes();
                assert!(feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::Boat));
                assert!(feed.pending_for(ConsumerId::Seen).iter().any(|change| {
                    change.occupant == ServerOccupant::Entity(key)
                        && change.new_domain == ChangeDomain::Boat
                }));

                lp.common
                    .lv
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::Seen);
                game.server_boat_after_client_move(lp, key, pos, 0.0, 0.0);
                assert!(
                    !lp.common
                        .lv
                        .store
                        .turn_changes()
                        .is_consumer_dirty(ConsumerId::Seen, ChangeDomain::Boat)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn boat_stamp_in_a_host_frame_publishes_only_on_commit() {
        use crate::game::native_entity_refs::tests::with_resident_game;
        use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
        use sunrise_sim::turn_changes::ConsumerId;

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let pos = Vec3::new(0.5, 64.0, 0.5);
                let boat = oak(pos);
                let id = commit_next_entity_id(&mut game.server.next_entity);
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    boat.kind(),
                    [0, 0, 0, id as i32],
                    pos,
                    DEFAULT_MAX_AIR,
                );
                let key = game.admit_new_boat(lp, base, ColdBase::new(), boat);
                lp.common
                    .lv
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::Seen);
                let feed = lp.common.lv.store.turn_changes();
                let boat_before = feed.revisions().stamp(ChangeDomain::Boat);
                let events_before = feed.changes().events().len();
                let speculative_before = lp.common.lv.store.speculative_revision();

                game.storage_scope(lp, |game, lp, _| {
                    game.server_set_boat_paddles(lp, key, [true, false]);
                    assert!(lp.common.lv.store.journal().is_open());
                    let b = lp.common.lv.bodies.boats.get(key).expect("boat present");
                    assert_eq!(b.paddling, [true, false]);
                    assert!(b.paddle_controller);
                    ((), false)
                });
                let b = lp.common.lv.bodies.boats.get(key).expect("boat present");
                assert_eq!(b.paddling, [false, false]);
                assert!(!b.paddle_controller);
                let feed = lp.common.lv.store.turn_changes();
                assert_eq!(feed.revisions().stamp(ChangeDomain::Boat), boat_before);
                assert_eq!(feed.changes().events().len(), events_before);
                assert!(!feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::Boat));
                assert_ne!(
                    lp.common.lv.store.speculative_revision(),
                    speculative_before
                );

                game.storage_scope(lp, |game, lp, _| {
                    game.server_set_boat_paddles(lp, key, [true, false]);
                    ((), true)
                });
                let b = lp.common.lv.bodies.boats.get(key).expect("boat present");
                assert_eq!(b.paddling, [true, false]);
                assert!(b.paddle_controller);
                let feed = lp.common.lv.store.turn_changes();
                assert_ne!(feed.revisions().stamp(ChangeDomain::Boat), boat_before);
                assert!(feed.changes().events().len() > events_before);
                assert!(feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::Boat));
                assert!(feed.pending_for(ConsumerId::Seen).iter().any(|change| {
                    change.occupant == ServerOccupant::Entity(key)
                        && change.new_domain == ChangeDomain::Boat
                }));
            });
        });
    }
}
