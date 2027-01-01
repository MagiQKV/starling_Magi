//! Boats and what touches them: pushes, pick-ups, seats and ejections (`AbstractBoat`, `LivingEntity.pushEntities`).
use super::boat_leads::boat_key_by_id;
use std::cell::Cell;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_game_data::scoreboard::pushable_by;
use sunrise_gameplay_common::game::{
    boats_common::{PLAYER_RIDING_OFFSET, boat_pushes, push_impulse},
    commands_common::Target,
};
use sunrise_sim::{
    lan::player_record::PlayerBody,
    mobs::{
        BoxReach, Mob, MobRides, MobSyncedRef, Species, Who, mob_synced_ref, seen_grid::SeenGrid,
    },
    store::{
        base::{EntityBase, RemovalReason},
        family::Family,
        key::EntityKey,
        occupant::ServerOccupant,
        query::{FamilyTest, QueryControl, QueryHit, QueryRoute},
    },
};

/// `Entity.boardingCooldown` once a mob leaves its boat.
pub const BOARDING_COOLDOWN: i32 = 60;

/// What a stretch of vehicle ticks knows about the mobs, so a cart reads only the mobs near it.
#[derive(Default)]
pub struct VehicleMobs {
    /// The mobs' [`BoxReach`] with the mob count it was worked out for; None outside a stretch.
    reach: Cell<Option<(usize, BoxReach)>>,
    /// The last query's candidates, kept for their allocation.
    near: Cell<Vec<EntityKey>>,
}

impl VehicleMobs {
    /// Start or end a vehicle-tick stretch; with native mods loaded no reach stands in for a walk.
    pub(in crate::game::server_side) fn set_ticking(&self, on: bool) {
        let reach = (on && mod_api::__private::mods().is_empty())
            .then(|| (usize::MAX, BoxReach::default()));
        self.reach.set(reach);
    }
}

/// Whether a cart in `cart_bounds` may touch the mob at `base` (`reach` bounds its box); a superset.
#[allow(dead_code)]
pub(in crate::game::server_side) fn mob_may_meet_cart_in(
    cart_bounds: &[Aabb],
    reach: BoxReach,
    base: &EntityBase,
    cells: &SeenGrid,
    near: &mut Vec<u32>,
) -> bool {
    if !cells.candidates(reach.around(base.position()), near) {
        near.clear();
        near.extend(0..cart_bounds.len() as u32);
    }
    near.iter()
        .any(|&k| reach.may_meet(base, cart_bounds[k as usize]))
}

/// `Entity.canRide`: `Warden` and `WitherBoss` return false, so no vehicle takes them aboard.
pub(in crate::game::server_side) fn species_can_ride(species: Species) -> bool {
    !matches!(species, Species::Warden | Species::Wither)
}

/// `Entity.isVehicle` for a mob: an equine rider or a seated passenger.
fn carries(lp: &crate::game::server_side::ServerTurn, key: EntityKey, m: &Mob) -> bool {
    m.rider.is_some()
        || lp
            .common
            .lv
            .store
            .riding()
            .has_passengers(ServerOccupant::Entity(key))
}
/// `isPushable` as `pushableBy` and `canVehicleCollide` ask it: shulkers take no push but count.
fn pushable(m: &Mob, base: &EntityBase, synced: MobSyncedRef<'_>, rides: &dyn MobRides) -> bool {
    !base.is_removed()
        && (m.pushable(synced, base.id.get(), rides)
            || m.species() == Species::Shulker && synced.alive())
}
/// Whether `Entity.push` moves the mob: it is pushable and carries no one.
fn moved_by_push(
    lp: &crate::game::server_side::ServerTurn,
    key: EntityKey,
    m: &Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    rides: &dyn MobRides,
) -> bool {
    !base.is_removed() && m.pushable(synced, base.id.get(), rides) && !carries(lp, key, m)
}
/// The entity id, position, box, seats and whether it is above water of the boat `key`.
fn boat_facts(
    lp: &crate::game::server_side::ServerTurn,
    key: EntityKey,
) -> Option<(u32, Vec3, Aabb, usize, bool)> {
    let base = lp.common.lv.store.base(key)?;
    let b = lp.common.lv.bodies.boats.get(key)?;
    let pos = base.position();
    Some((
        base.id.get(),
        pos,
        b.bounds_at(pos),
        b.max_passengers(),
        !b.under_water(),
    ))
}
/// The live mob body `key` with its base and synced slots.
fn live_mob(
    lp: &crate::game::server_side::ServerTurn,
    key: EntityKey,
) -> Option<(&Mob, &EntityBase, MobSyncedRef<'_>)> {
    let store = &lp.common.lv.store;
    Some((
        lp.common.lv.bodies.mobs.get(key)?,
        store.base(key).filter(|b| !b.is_removed())?,
        mob_synced_ref(store, key)?,
    ))
}
/// The key of the entity with wire id `id`, whatever family it is.
fn vehicle_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}
/// The keys of the `family` entities whose box may meet `area`, in section order.
fn keys_near(
    lp: &crate::game::server_side::ServerTurn,
    area: Aabb,
    family: Family,
) -> Vec<EntityKey> {
    let mut keys = Vec::new();
    lp.common.lv.store.visit(
        area,
        QueryRoute::Typed {
            test: &FamilyTest(family),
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
/// Empties each stack of `items`, returning what was in them.
fn take_items(
    items: &mut [Option<sunrise_items::items::ItemStack>],
) -> Vec<Option<sunrise_items::items::ItemStack>> {
    items.iter_mut().map(Option::take).collect()
}

impl crate::game::ServerGame<'_> {
    /// Starts or ends a stretch of vehicle ticks: while one runs, a cart's mob test reads the mobs' [`BoxReach`] first.
    pub fn vehicles_ticking(&self, _lp: &crate::game::server_side::ServerTurn, on: bool) {
        self.server.vehicle_mobs.set_ticking(on);
    }
    /// A vehicle picked a mob up (a shulker's lid turns up): the next query works the [`BoxReach`] out again.
    pub(in crate::game::server_side) fn vehicle_picked_up(&self) {
        if let Some((_, reach)) = self.server.vehicle_mobs.reach.get() {
            self.server
                .vehicle_mobs
                .reach
                .set(Some((usize::MAX, reach)));
        }
    }
    /// The mobs' [`BoxReach`] while vehicles tick, none otherwise.
    #[allow(dead_code)]
    pub(in crate::game) fn vehicle_mob_reach(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<BoxReach> {
        let (count, reach) = self.server.vehicle_mobs.reach.get()?;
        let mobs = &lp.common.lv.bodies.mobs;
        let now = mobs.iter().len();
        if count == now {
            return Some(reach);
        }
        let store = &lp.common.lv.store;
        let reach = BoxReach::of(
            mobs.iter()
                .filter_map(|(key, m)| Some((m, store.base(key)?))),
        );
        self.server.vehicle_mobs.reach.set(Some((now, reach)));
        Some(reach)
    }
    /// A vehicle's box query: `each` gets every mob whose box meets `area`, in section order, with key, base and box.
    pub(in crate::game) fn mobs_meeting(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        area: Aabb,
        mut each: impl FnMut(EntityKey, &Mob, &EntityBase, MobSyncedRef<'_>, Aabb),
    ) {
        let mut near = self.server.vehicle_mobs.near.take();
        near.clear();
        lp.common.lv.store.visit(
            area,
            QueryRoute::Typed {
                test: &FamilyTest(Family::Mob),
                max: 0,
            },
            |hit| {
                if let QueryHit::Occupant(ServerOccupant::Entity(key)) = hit {
                    near.push(key);
                }
                QueryControl::Continue
            },
        );
        for &key in &near {
            let (Some(m), Some(base), Some(synced)) = (
                lp.common.lv.bodies.mobs.get(key),
                lp.common.lv.store.base(key),
                mob_synced_ref(&lp.common.lv.store, key),
            ) else {
                continue;
            };
            let b = m.bounds(base);
            if b.intersects(area) {
                each(key, m, base, synced, b);
            }
        }
        self.server.vehicle_mobs.near.set(near);
    }
    /// The players in boat `id`, every one its seats list.
    pub(in crate::game) fn boat_players(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> usize {
        self.level_occupant(lp, id).map_or(0, |vehicle| {
            lp.common
                .lv
                .store
                .riding()
                .passengers_of(vehicle)
                .iter()
                .filter(|rider| rider.player().is_some())
                .count()
        })
    }
    /// The mobs in boat `id`, in seat order after the players (`Entity.addPassenger` puts a player first).
    pub fn boat_mobs(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> Vec<EntityKey> {
        let Some(vehicle) = self.level_occupant(lp, id) else {
            return Vec::new();
        };
        lp.common
            .lv
            .store
            .riding()
            .passengers_of(vehicle)
            .iter()
            .filter_map(|rider| rider.entity_key())
            .filter(|&key| live_mob(lp, key).is_some_and(|(_, _, synced)| synced.alive()))
            .collect()
    }
    /// `AbstractBoat.canAddPassenger`: a seat is free and the boat is not under water.
    pub(in crate::game) fn server_boat_has_room(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some((id, _, _, max, above_water)) = boat_facts(lp, key) else {
            return false;
        };
        above_water && self.seated_passenger_count(lp, id) < max
    }
    /// Where the player in place sits in boat `key` (`AbstractBoat.positionRider`).
    pub(in crate::game) fn server_player_boat_seat(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Vec3 {
        let rider = self
            .acting_player_actor(lp)
            .and_then(|actor| self.actor_wire(actor))
            .unwrap_or(u32::MAX);
        let boat = lp
            .common
            .lv
            .store
            .base(key)
            .map_or(u32::MAX, |base| base.id.get());
        self.server_boat_seat_of(lp, boat, rider)
    }
    /// Where `rider_wire` sits in boat `boat_wire` (`getPassengerAttachmentPoint` at its index, or as `addPassenger` will place it).
    pub(in crate::game) fn server_boat_seat_of(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        boat_wire: u32,
        rider_wire: u32,
    ) -> Vec3 {
        let key = boat_key_by_id(lp, boat_wire).expect("a seat is asked of a live boat body");
        let pos = lp
            .common
            .lv
            .store
            .base(key)
            .expect("a boat body has its base")
            .position();
        let b = lp
            .common
            .lv
            .bodies
            .boats
            .get(key)
            .expect("a boat key has its body");
        let seated = self.seated_passengers(lp, boat_wire);
        let (index, count) = match seated.iter().position(|&(_, id, _)| id == rider_wire) {
            Some(index) => (index, seated.len()),
            None => match seated.first() {
                Some(&(_, _, true)) => (seated.len(), seated.len() + 1),
                _ => (0, seated.len() + 1),
            },
        };
        let scale = lp
            .common
            .pl
            .player
            .as_ref()
            .filter(|_| u32::try_from(self.own_entity_id(lp)).ok() == Some(rider_wire))
            .map_or(1.0, |p| f64::from(p.scale));
        b.seat(
            pos,
            index,
            count,
            false,
            PLAYER_RIDING_OFFSET * scale,
            false,
        )
    }
    /// `AbstractBoat.positionRider` for the acting player: its seat, with `clampRotation` within 105 degrees of the boat.
    pub(in crate::game) fn position_boat_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        boat_wire: u32,
    ) -> Vec3 {
        let key = boat_key_by_id(lp, boat_wire).expect("a seat is asked of a live boat body");
        let boat_yaw = lp
            .common
            .lv
            .bodies
            .boats
            .get(key)
            .expect("a boat key has its body")
            .yaw;
        lp.common.pl.yaw =
            sunrise_level::camera_math::clamp_boat_rotation(lp.common.pl.yaw, boat_yaw).0;
        self.player_boat_seat(lp, key)
    }
    /// `getRootVehicle` of mob `key`: what it rides at the bottom, None when it rides nothing.
    pub(in crate::game) fn mob_root_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<u32> {
        let me = ServerOccupant::Entity(key);
        let root = lp.common.lv.store.riding().root_of(me);
        (root != me).then(|| self.occupant_wire(lp, root))?
    }
    /// The players outside boat `id` that push and block it (living, not spectators), with target and entity id.
    pub(in crate::game) fn players_outside(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Vec<(Aabb, Target, u32)> {
        let mut out = Vec::new();
        if let Some(p) = lp.common.pl.player.as_ref()
            && self.server_acting_vehicle_id(lp) != Some(id)
            && !self.common.spectator(&lp.common)
            && !p.health.dead_or_dying()
        {
            out.push((p.bounds(), Target::Player, self.own_entity_id(lp) as u32));
        }
        if let Some(host) = self.server.lan.as_ref() {
            let records = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            let level = lp.lv.hub_level();
            for g in host
                .hub
                .guests
                .iter()
                .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
                .filter(|g| {
                    Some(g.conn) != self.server.players.actor_conn()
                        && host.hub.here(level, g)
                        && g.loaded
                        && !g.body.death.dead
                        && !g.spectator()
                        && g.body.body.current_guard().and_then(|guard| {
                            self.server_vehicle_id_of(
                                lp,
                                PlayerBody {
                                    key: g.row.player,
                                    guard,
                                },
                            )
                        }) != Some(id)
                })
            {
                out.push((g.bounds(), Target::Guest(g.conn), g.entity_id as u32));
            }
        }
        out
    }

    /// Adds to boat or cart `key`'s motion what `change` makes of it, through one store edit.
    fn change_velocity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        change: impl FnOnce(Vec3) -> Vec3,
    ) {
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            let velocity = actor.velocity_mut();
            *velocity = change(*velocity);
        }
    }

    /// The end of `AbstractBoat.tick` on the server: mobs board or are pushed, then the pushes of players, boats and carts.
    pub fn boat_contacts(&mut self, lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) {
        let Some((id, pos, bb, max, room)) = boat_facts(lp, key) else {
            return;
        };
        let area = bb.inflate(Vec3::new(
            f64::from(0.2_f32),
            f64::from(-0.01_f32),
            f64::from(0.2_f32),
        ));
        let mut count = self.seated_passenger_count(lp, id);
        // getControllingPassenger is a player: one rides it (players sit first).
        let pick_up = self.boat_players(lp, id) == 0;
        let mut near = Vec::new();
        self.mobs_meeting(lp, area.union_bounds(bb), |k, _, _, _, mb| {
            if mb.intersects(area) || mb.intersects(bb) {
                near.push(k);
            }
        });
        let outside = self.players_outside(lp, id);
        // (mob, touched by the boat's sweep, its own pushEntities reaches the boat)
        let (mobs, players) = {
            let at = crate::game::server_side::ServerAtRef { g: self, lp: &*lp };
            let teams = at.teams_view();
            let rides = self.mob_rides(lp);
            let mobs: Vec<(EntityKey, bool, bool)> = near
                .into_iter()
                .filter_map(|k| {
                    let (m, mbase, synced) = live_mob(lp, k)?;
                    if !pushable(m, mbase, synced, &rides)
                        || self.mob_root_vehicle(lp, k) == Some(id)
                    {
                        return None;
                    }
                    let mb = m.bounds(mbase);
                    let team = teams.of(Who::Mob(mbase.id.get()));
                    let touched = mb.intersects(area) && pushable_by(None, team, true);
                    // Bats push nothing (Bat.pushEntities).
                    let pushes = m.species() != Species::Bat
                        && mb.intersects(bb)
                        && pushable_by(team, None, true);
                    (touched || pushes).then_some((k, touched, pushes))
                })
                .collect();
            let player_team = teams.of(Who::Player);
            let players: Vec<(Aabb, bool, bool, bool)> = outside
                .into_iter()
                .map(|(pb, target, _)| {
                    let own = target == Target::Player;
                    let team = if own { player_team } else { None };
                    (
                        pb,
                        own,
                        pb.intersects(area) && pushable_by(None, team, true),
                        pb.intersects(bb) && pushable_by(team, None, true),
                    )
                })
                .collect();
            (mobs, players)
        };
        for (mob, touched, pushes) in mobs {
            if touched {
                let Some((m, mbase, _)) = live_mob(lp, mob) else {
                    continue;
                };
                let boards = pick_up
                    && count < max
                    && lp
                        .common
                        .lv
                        .store
                        .riding()
                        .vehicle_of(ServerOccupant::Entity(mob))
                        .is_none()
                    && m.width() < sunrise_gameplay_common::game::boats_common::WIDTH as f32
                    && !self.items().entity_type_tags.has_bit(
                        m.kind.flags.entity_tag_slot,
                        sunrise_items::items::EntityTypeTags::CANNOT_BE_PUSHED_ONTO_BOATS,
                    );
                if boards {
                    // A cooldown, a submerged boat or a mod's mount veto refuses quietly (no push).
                    let mob_wire = mbase.id.get();
                    let ready = m.extra.boarding_cooldown <= 0 && species_can_ride(m.species());
                    if room && ready {
                        let rider = self.mint_wire_actor(lp, mob_wire);
                        let vehicle = self.mint_wire_actor(lp, id);
                        if let (Some(rider), Some(vehicle)) = (rider, vehicle)
                            && self
                                .start_riding_actor(
                                    lp,
                                    rider,
                                    vehicle,
                                    false,
                                    crate::game::server_side::ride_transitions::RideCause::VehiclePickup,
                                )
                                .is_ok()
                        {
                            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(mob) {
                                sunrise_sim::mobs::shulker::on_start_riding(m);
                                m.ai.nav.stop();
                            }
                            count = self.seated_passenger_count(lp, id);
                            self.seat_mob(lp, mob_wire);
                            // Mob.startRiding drops its lead.
                            self.break_leash(lp, mob_wire, true, false);
                            self.vehicle_picked_up();
                        }
                    }
                    continue;
                }
                self.boat_push_mob(lp, key, mob, count);
            }
            if pushes {
                self.boat_push_mob(lp, key, mob, count);
            }
        }
        for (pb, own, touched, pushes) in players {
            let Some(v) = push_impulse(pos, pb.center()).filter(|_| boat_pushes(bb, pb, false))
            else {
                continue;
            };
            for _ in 0..usize::from(touched) + usize::from(pushes) {
                if count == 0 {
                    self.change_velocity(lp, key, |vel| vel.subtract(v));
                }
                if own && let Some(p) = lp.common.pl.player.as_mut() {
                    p.velocity = p.velocity.add_vector(v);
                }
            }
        }
        for other in keys_near(lp, area, Family::Boat) {
            let Some((other_id, other_pos, ob, _, _)) = boat_facts(lp, other) else {
                continue;
            };
            if other == key || !ob.intersects(area) || !boat_pushes(bb, ob, true) {
                continue;
            }
            let Some(v) = push_impulse(pos, other_pos) else {
                continue;
            };
            if count == 0 {
                self.change_velocity(lp, key, |vel| vel.subtract(v));
            }
            if !self.has_seated_passengers(lp, other_id) {
                self.change_velocity(lp, other, |vel| vel.add_vector(v));
            }
        }
        for cart in keys_near(lp, area, Family::Cart) {
            let (Some(base), Some(c)) = (
                lp.common.lv.store.base(cart),
                lp.common.lv.bodies.carts.get(cart),
            ) else {
                continue;
            };
            let (cart_id, cart_pos) = (base.id.get(), base.position());
            let cb = c.bounds_at(cart_pos);
            if !cb.intersects(area) || !boat_pushes(bb, cb, false) {
                continue;
            }
            let Some(v) = push_impulse(pos, cart_pos) else {
                continue;
            };
            if count == 0 {
                self.change_velocity(lp, key, |vel| vel.subtract(v));
            }
            if !self.has_seated_passengers(lp, cart_id) {
                self.change_velocity(lp, cart, |vel| vel.add_vector(v));
            }
        }
    }
    /// `AbstractBoat.push(mob)` from boat `key`, which has `count` passengers.
    fn boat_push_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        mob: EntityKey,
        count: usize,
    ) {
        let Some((_, pos, bb, _, _)) = boat_facts(lp, key) else {
            return;
        };
        let Some((m, mbase, synced)) = live_mob(lp, mob) else {
            return;
        };
        if !boat_pushes(bb, m.bounds(mbase), false) {
            return;
        }
        let Some(v) = push_impulse(pos, mbase.position()) else {
            return;
        };
        let moves = moved_by_push(lp, mob, m, mbase, synced, &self.mob_rides(lp));
        if count == 0 {
            self.change_velocity(lp, key, |vel| vel.subtract(v));
        }
        if moves {
            self.change_velocity(lp, mob, |vel| vel.add_vector(v));
            self.edit_server(lp)
                .request_sync(mob, sunrise_sim::store::entity_store::SyncBits::NEEDS);
        }
    }

    /// `Entity.setRemoved` for a killed boat or cart; false on a reentrant removal of the same object.
    pub fn kill_vehicle_object(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
    ) -> bool {
        let id = match target {
            Target::Boat(id) | Target::Cart(id) => id,
            _ => unreachable!("only boat and cart removals use this helper"),
        };
        self.with_vehicle_removal_effects(
            lp,
            target,
            |game, lp| game.prepare_vehicle_removal(lp, target, id),
            |game, lp| game.take_destroyed_vehicle_row(lp, target, id),
        )
        .is_some()
    }

    /// Whether cart `id`'s removed row stays listed: a block hurt in its tick broke it.
    fn keeps_broken_cart_row(&mut self, id: u32) -> bool {
        if let Some((hurt, kept)) = &mut self.server.hurt_cart
            && *hurt == id
        {
            *kept = true;
            return true;
        }
        self.server
            .broken_cart
            .as_ref()
            .is_some_and(|b| b.id == id && b.kept)
    }

    /// The physical sweep of an already logically removed boat or cart.
    pub(in crate::game::server_side) fn take_destroyed_vehicle_row(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        id: u32,
    ) {
        // A hurt-broken cart's removed row stays until `tick_cart` ends, through nested sweeps too.
        if let Target::Cart(_) = target
            && self.keeps_broken_cart_row(id)
        {
            let key = vehicle_key(lp, id);
            // Entity.setRemoved: the runtime removal bit outlives DESTROYING until the row retires.
            self.with_store_and_persist(lp, |edit, persist| {
                use sunrise_gameplay_common::game::resident_memory;
                resident_memory::mark_removal_pending(edit, persist, target, key);
                resident_memory::mark_vehicle_notified(edit, id);
            });
            return;
        }
        let Some(key) = vehicle_key(lp, id) else {
            return;
        };
        let bodies = &lp.common.lv.bodies;
        let name = match target {
            Target::Boat(_) => bodies.boats.get(key).map(|b| b.entity_type_name()),
            Target::Cart(_) => bodies.carts.get(key).map(|c| c.kind.id()),
            _ => unreachable!(),
        };
        #[cfg_attr(not(feature = "state-digest"), allow(unused_variables))]
        let Some(name) = name else {
            return;
        };
        crate::game::record_departure!(lp.common.lv.dim(), id, name, None);
        self.score_destroyed_vehicle_once(lp, id);
        self.remove_vehicle_rows(lp, &[id], RemovalReason::Killed);
    }

    /// Container `remove` spills, then `AbstractBoat.remove` releases the lead; the emptied owner stays for the dismount.
    pub(in crate::game::server_side) fn prepare_vehicle_removal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        id: u32,
    ) {
        use sunrise_gameplay_common::game::container_loot_level::LootTarget;
        self.common.release_vehicle_container(&mut lp.common, id);
        let loot = match target {
            Target::Boat(_) => LootTarget::Boat(id),
            Target::Cart(_) => LootTarget::Cart(id),
            _ => unreachable!("only boats and carts have vehicle containers"),
        };
        self.unpack_loot(lp, loot, None);
        let key = vehicle_key(lp, id);
        let slots = key.and_then(|key| {
            let at = lp.common.lv.store.base(key)?.position().components();
            let bodies = &mut lp.common.lv.bodies;
            let items = match target {
                Target::Boat(_) => take_items(&mut bodies.boats.get_mut(key)?.items),
                _ => take_items(&mut bodies.carts.get_mut(key)?.items),
            };
            Some((at, items))
        });
        if let Some((at, items)) = slots {
            self.drop_vehicle_contents(lp, at, &items);
        }
        if matches!(target, Target::Boat(_))
            && let Some(key) = boat_key_by_id(lp, id)
        {
            self.drop_removed_boat_lead(lp, key);
        }
    }

    /// `ejectPassengers` when a submerged boat is no longer rideable.
    pub(in crate::game::server_side) fn eject_boat_mobs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some((id, _, _, _, _)) = boat_facts(lp, key) else {
            return;
        };
        let riders: Vec<EntityKey> = self.boat_mobs_seated(lp, key);
        for rider in riders {
            let Some((m, rbase, _)) = live_mob(lp, rider) else {
                continue;
            };
            let (wire, width, yaw) = (rbase.id.get(), f64::from(m.width()), rbase.yaw);
            let at = self.boat_dismount_target(lp, key, width, yaw);
            let Some(actor) = self.mint_wire_actor(lp, wire) else {
                continue;
            };
            // The ride transition asks a mod's mount hook and keeps the mob seated on a veto.
            if !matches!(self.stop_riding_actor(lp, actor, false), Ok(true)) {
                continue;
            }
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(rider) {
                m.extra.boarding_cooldown = BOARDING_COOLDOWN;
            }
            self.place_riders(lp, &[(ServerOccupant::Entity(rider), at)]);
            self.snap_mob_passengers(lp, wire);
        }
        self.dismount_general_passengers(lp, id);
    }
    /// The mobs seated in boat `key`, seat order, removed or dying ones included.
    fn boat_mobs_seated(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Vec<EntityKey> {
        lp.common
            .lv
            .store
            .riding()
            .passengers_of(ServerOccupant::Entity(key))
            .iter()
            .filter_map(|rider| rider.entity_key())
            .filter(|&rider| lp.common.lv.bodies.mobs.contains(rider))
            .collect()
    }
}

use sunrise_gameplay_common::game::boats_common::BoatsCommonGameExt1 as _;
use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_is_capped_and_scaled() {
        // One block apart on x: the full 0.05 along x.
        let v = push_impulse(Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0)).unwrap();
        assert!((v.x - f64::from(0.05_f32)).abs() < 1e-12 && v.z == 0.0);
        // Almost on the same spot: no push.
        assert!(push_impulse(Vec3::ZERO, Vec3::new(0.005, 0.0, 0.0)).is_none());
    }

    #[test]
    fn warden_and_wither_never_board() {
        assert!(!species_can_ride(Species::Warden));
        assert!(!species_can_ride(Species::Wither));
        assert!(species_can_ride(Species::Cow));
    }

    #[test]
    fn boats_push_by_height() {
        let boat = Aabb::new(Vec3::new(0.0, 64.0, 0.0), Vec3::new(1.0, 64.5625, 1.0));
        let at = |y: f64| Aabb::new(Vec3::new(0.0, y, 0.0), Vec3::new(1.0, y + 1.0, 1.0));
        assert!(boat_pushes(boat, at(64.0), false));
        assert!(!boat_pushes(boat, at(64.1), false));
        assert!(boat_pushes(boat, at(64.5), true));
        assert!(!boat_pushes(boat, at(64.5625), true));
    }

    #[test]
    #[ignore = "daily"]
    fn a_retained_broken_cart_stays_removal_pending_after_destroying_clears() {
        use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart, cart_key};
        use sunrise_sim::store::{
            base::DEFAULT_MAX_AIR, cold::ColdBase, entity_store::RuntimeBits,
        };
        const ID: u32 = 900;
        crate::game::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let at = Vec3::new(0.5, 64.0, 0.5);
                let base = EntityBase::new(
                    mod_api::EntityId::new(ID).unwrap(),
                    cart_key(CartKind::Rideable),
                    [0, 0, 0, ID as i32],
                    at,
                    DEFAULT_MAX_AIR,
                );
                game.server.next_entity = game.server.next_entity.max(ID);
                let key = game.admit_new_cart(
                    lp,
                    base,
                    ColdBase::new(),
                    Minecart::new(CartKind::Rideable, at),
                );
                game.server.hurt_cart = Some((ID, false));
                assert!(game.kill_vehicle_object(lp, Target::Cart(ID)));
                let bits = lp.common.lv.store.life(key).expect("the row is retained");
                assert_eq!(bits & RuntimeBits::DESTROYING, 0);
                assert_ne!(bits & RuntimeBits::REMOVAL_PENDING, 0);
                assert!(crate::game::ordered_tick::entity_removed(lp, key));
            });
        });
    }
}
