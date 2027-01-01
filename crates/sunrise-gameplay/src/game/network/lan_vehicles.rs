//! Boats and minecarts for a server's players, read off the riding graph: the rider's `MoveVehicle`, paddles, seats and getting out.
use super::lan_crafting::NO_RECORD;
use super::{Dim, Keys, lan::LanHost};
use crate::game::server_side::ServerAtRef;
use crate::game::server_side::actors::{ActorRef, Actors as _};
use crate::game::server_side::creatures_server::borrowed_tick::{lend_mob_synced, mob_synced_ref};
use crate::game::server_side::players::{ServerPlayers, ServerPlayersRef};
use sunrise_core::geometry::{Axis, Vec3};
use sunrise_level::collisions::SceneCollisions;
use sunrise_protocol::{
    packets::play::{self, Clientbound as C},
    text::translatable,
};
use sunrise_sim::lan::hub::no_blocks_in;
use sunrise_sim::lan::{PlayerBodies as _, PlayerKey};
use sunrise_sim::store::{
    base::BaseFlags,
    classes_generated::{ClassId, kind_spec},
    family::Family,
    key::EntityKey,
    occupant::ServerOccupant,
    riding_authority::{is_boat_kind, is_client_authoritative},
};
use sunrise_world::entity_move::MoverType;

/// `PlayerInput` flags, as the server player's client last sent them.
pub fn input_keys(flags: u8) -> Keys {
    Keys {
        forward: flags & 1 != 0,
        backward: flags & 2 != 0,
        left: flags & 4 != 0,
        right: flags & 8 != 0,
        jump: flags & 16 != 0,
        shift: flags & 32 != 0,
        sprint: flags & 64 != 0,
        ..Keys::default()
    }
}

/// A boat or minecart a server player rode, followed for `native_vehicle_moved`.
pub(in crate::game) struct WatchedVehicle {
    pub(in crate::game) id: u32,
    pub(in crate::game) dim: Dim,
    /// The server player it carries now.
    pub(in crate::game) rider: Option<u128>,
    /// Where the hook last heard of it.
    pub(in crate::game) at: [f64; 3],
    /// Ticks it has stood still.
    pub(in crate::game) still: u32,
}

impl crate::game::ServerGame<'_> {
    /// The exact body of guest `key` as the riding graph names it.
    fn guest_sender(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: PlayerKey,
    ) -> Option<ServerOccupant> {
        ServerAtRef { g: self, lp }
            .mint_player_body(key)
            .map(ServerOccupant::Player)
    }

    /// The wire id of the vehicle guest `key` sits on directly, in this level.
    fn guest_vehicle_wire(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: PlayerKey,
    ) -> Option<u32> {
        let vehicle = lp
            .common
            .lv
            .store
            .riding()
            .vehicle_of(self.guest_sender(lp, key)?)?;
        self.occupant_wire(lp, vehicle)
    }

    /// Where the boat or minecart `id` of this level is.
    pub(in crate::game::server_side) fn watched_vehicle_position(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<[f64; 3]> {
        let key = self.level_occupant(lp, id)?.entity_key()?;
        let base = lp
            .common
            .lv
            .store
            .view()
            .base(key)
            .filter(|b| !b.is_removed())?;
        let cart = kind_spec(base.kind).is_some_and(|s| s.has_class(ClassId::AbstractMinecart));
        if !is_boat_kind(base.kind) && !cart {
            return None;
        }
        let at = base.position();
        Some([at.x, at.y, at.z])
    }

    /// `VehicleMoveEvent` for the boats and minecarts server players ride (and left less than ten seconds ago): once a tick, after they moved.
    pub(in crate::game::server_side) fn tick_vehicle_watch(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let riders: Vec<(u32, u32, u128)> = self.server.lan.as_ref().map_or_else(Vec::new, |h| {
            h.hub
                .guests
                .iter()
                .filter_map(|g| Some((self.guest_vehicle_wire(lp, g.player)?, g.conn, g.uuid)))
                .collect()
        });
        if riders.is_empty() && self.server.watched_vehicles.is_empty() {
            return;
        }
        let dim = lp.common.lv.dim();
        for &(id, _, uuid) in &riders {
            let Some(at) = self.watched_vehicle_position(lp, id) else {
                continue;
            };
            match self.server.watched_vehicles.iter_mut().find(|w| w.id == id) {
                Some(w) => (w.dim, w.rider) = (dim, Some(uuid)),
                None => self.server.watched_vehicles.push(WatchedVehicle {
                    id,
                    dim,
                    rider: Some(uuid),
                    at,
                    still: 0,
                }),
            }
        }
        let mut kept = Vec::new();
        // (rider's connection and UUID, vehicle type, from, to)
        let mut moved = Vec::new();
        for mut w in std::mem::take(&mut self.server.watched_vehicles) {
            // Another level's vehicle is told of on that level's tick.
            if w.dim != dim {
                kept.push(w);
                continue;
            }
            // Broken, or gone from this level.
            let Some(now) = self.watched_vehicle_position(lp, w.id) else {
                continue;
            };
            let rider = riders.iter().find(|r| r.0 == w.id);
            w.rider = rider.map(|r| r.2);
            if now != w.at {
                let from = std::mem::replace(&mut w.at, now);
                w.still = 0;
                let kind = self.target_type(
                    lp,
                    self.level_entity(lp, w.id as i32)
                        .unwrap_or(super::commands::Target::Boat(w.id)),
                );
                moved.push((rider.map(|r| (r.1, r.2)), kind, from, now));
            } else {
                w.still += 1;
                if w.rider.is_none() && w.still > 200 {
                    continue;
                }
            }
            kept.push(w);
        }
        self.server.watched_vehicles = kept;
        // The rider's state is swapped in for the call; a vehicle nobody rides is told of with nobody swapped in.
        for (rider, kind, from, to) in moved {
            let Some((conn, uuid)) = rider else {
                self.native_vehicle_moved(lp, None, &kind, from, to);
                continue;
            };
            let hook = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
                game.native_vehicle_moved(lp, Some(uuid), &kind, from, to)
            };
            if self.server.players.actor_conn() == Some(conn) {
                hook(self, lp);
            } else {
                self.as_player(lp, conn, hook);
            }
        }
    }

    /// The vehicles the server's players sit on: they move with their riders, not in `tick_boats` and `tick_carts`.
    pub(in crate::game) fn guest_vehicles(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<u32> {
        self.server.lan.as_ref().map_or_else(Vec::new, |h| {
            h.hub
                .guests
                .iter()
                .filter_map(|g| self.guest_vehicle_wire(lp, g.player))
                .collect()
        })
    }

    /// Seats guest `gi`'s body at `at`, keeping the place it left as its previous position.
    fn seat_guest_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        at: [f64; 3],
        off_ground: bool,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let key = host.hub.guests[gi].player;
        let mut players =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let mut body = players.body_parts(key).expect(NO_RECORD);
        body.presence.previous_position = body.body.view().position();
        body.body.set_position(at);
        if off_ground {
            body.body.set_on_ground(false);
        }
    }

    /// Whether a server player other than the one acting sits on `vehicle`.
    pub(in crate::game) fn ridden_by_guest(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) -> bool {
        self.server.lan.as_ref().is_some_and(|h| {
            h.hub.guests.iter().any(|g| {
                Some(g.conn) != self.server.players.actor_conn()
                    && self.guest_vehicle_wire(lp, g.player) == Some(vehicle)
            })
        })
    }

    /// Records the root a guest last controlled (`ServerGamePacketListenerImpl.lastVehicle`), touching the row only on a change.
    fn set_guest_last_vehicle(&mut self, gi: usize, last: Option<ServerOccupant>) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        if host.hub.guests[gi].last_vehicle != last {
            host.hub.guests.update(gi, |g| g.last_vehicle = last);
        }
    }

    /// `Player.rideTick` for a server player, before its moves this tick: it stays in its seat, steers its minecart, or gets out.
    pub fn guest_vehicle_tick(&mut self, lp: &mut crate::game::server_side::ServerTurn, conn: u32) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(gi) = host.hub.guests.connection_index(conn) else {
            return;
        };
        let g = &host.hub.guests[gi];
        if !host.hub.here(lp.lv.hub_level(), g) {
            return;
        }
        let (player, keys) = (g.player, input_keys(g.input));
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let state = players.body_view(player).expect(NO_RECORD);
        let dead = state.death.dead || state.body.health() <= 0.0;
        let Some(sender) = self.guest_sender(lp, player) else {
            return;
        };
        let controlled =
            self.with_ride_facts(lp, |facts, graph| graph.controlled_root(sender, facts));
        self.set_guest_last_vehicle(gi, controlled);
        let Some(vehicle) = lp.common.lv.store.riding().vehicle_of(sender) else {
            return;
        };
        let removed = vehicle
            .entity_key()
            .is_some_and(|key| lp.common.lv.store.base(key).is_none_or(|b| b.is_removed()));
        if removed {
            if let Some(body) = sender.player() {
                let _ = self.stop_riding_actor(lp, ActorRef::Player(body), false);
            }
            return;
        }
        if dead {
            // The rider died: its client drops the vehicle with the death screen.
            if let Some(body) = sender.player() {
                let _ = self.stop_riding_actor(lp, ActorRef::Player(body), true);
            }
            if let Some(host) = self.server.lan.as_mut() {
                host.hub.guests.update(gi, |g| {
                    g.vehicle_good = None;
                    g.last_vehicle = None;
                });
            }
            return;
        }
        let family = vehicle
            .entity_key()
            .and_then(|key| lp.common.lv.store.view().base(key))
            .and_then(|base| kind_spec(base.kind))
            .map(|spec| spec.family);
        // Getting out goes through the put-back at the end of `guest_turn`, which tells the client and teleports it (ServerPlayer.dismountTo).
        self.as_player(lp, conn, |game, lp| {
            game.ride_tick(lp, keys, vehicle, family)
        });
    }

    /// The acting player's ride tick on its `vehicle` of `family`: its input, and getting out; its seat is `position_passenger`'s.
    fn ride_tick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: Keys,
        vehicle: ServerOccupant,
        family: Option<Family>,
    ) {
        let Some(vehicle_wire) = self.occupant_wire(lp, vehicle) else {
            return;
        };
        match family {
            Some(Family::Cushion) => {
                self.tick_cushion_riding(lp, keys);
            }
            Some(Family::Cart) => {
                self.tick_cart_riding(lp, keys);
            }
            Some(Family::Boat) => {
                let ejected = vehicle
                    .entity_key()
                    .and_then(|key| lp.common.lv.bodies.boats.get(key))
                    .is_some_and(|b| b.eject_riders);
                if keys.shift || ejected {
                    self.dismount_boat(lp, vehicle_wire);
                    return;
                }
                self.position_boat_player(lp, vehicle_wire);
                let Some(yaw) = vehicle
                    .entity_key()
                    .and_then(|key| lp.common.lv.store.base(key))
                    .map(|base| base.yaw)
                else {
                    return;
                };
                // AbstractBoat.positionRider's clampRotation sets the raw body yaw.
                if let Some(player) = lp.common.pl.player.as_mut() {
                    player.body_yaw = yaw;
                }
            }
            Some(Family::Mob) => {
                self.tick_mount_riding(lp, keys);
            }
            _ if self.seat(lp, vehicle_wire).is_some() => {
                self.tick_seat_riding(lp, keys);
            }
            _ => {}
        }
    }

    /// ServerGamePacketListenerImpl.tickPlayer records the vehicle's last good position after doTick, so movement by the server is not held against the rider's next packet.
    pub(in crate::game::server_side) fn guest_vehicle_movement_baseline(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(gi) = host.hub.guests.connection_index(conn) else {
            return;
        };
        let guest = &host.hub.guests[gi];
        if !host.hub.here(lp.lv.hub_level(), guest) {
            return;
        }
        let Some(sender) = self.guest_sender(lp, guest.player) else {
            return;
        };
        let root = self.with_ride_facts(lp, |facts, graph| {
            let root = graph.root_of(sender);
            (root != sender && is_client_authoritative(graph, root, facts)).then_some(root)
        });
        let Some(base) = root
            .and_then(ServerOccupant::entity_key)
            .and_then(|key| lp.common.lv.store.view().base(key))
        else {
            return;
        };
        let p = base.position();
        if let Some(host) = self.server.lan.as_mut() {
            host.hub
                .guests
                .update(gi, |g| g.vehicle_good = Some([p.x, p.y, p.z]));
        }
    }

    /// After an interaction: a player that got into a vehicle sits in it, and its last good vehicle position is where the vehicle is.
    pub fn guest_boarded(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        before: Option<u32>,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(gi) = host.hub.guests.connection_index(conn) else {
            return;
        };
        let guest = &host.hub.guests[gi];
        let (player, rider) = (guest.player, guest.entity_id as u32);
        let Some(sender) = self.guest_sender(lp, player) else {
            return;
        };
        let Some(vehicle) = lp.common.lv.store.riding().vehicle_of(sender) else {
            return;
        };
        let Some(vehicle_wire) = self.occupant_wire(lp, vehicle) else {
            return;
        };
        if before == Some(vehicle_wire) {
            return;
        }
        let controlled =
            self.with_ride_facts(lp, |facts, graph| graph.controlled_root(sender, facts));
        let root = lp.common.lv.store.riding().root_of(sender);
        let good = root
            .entity_key()
            .and_then(|key| lp.common.lv.store.view().base(key))
            .map(|base| base.position());
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.guests.update(gi, |g| {
                g.last_vehicle = controlled;
                g.vehicle_good = good.map(|p| [p.x, p.y, p.z]);
            });
        }
        let boat = vehicle
            .entity_key()
            .and_then(|key| lp.common.lv.store.view().base(key))
            .is_some_and(|base| is_boat_kind(base.kind));
        let seat = if boat {
            Some(self.server_boat_seat_of(lp, vehicle_wire, rider))
        } else {
            self.server_passenger_riding_position(lp, vehicle, sender)
                .map(|at| Vec3::new(at.x, at.y, at.z))
        };
        if let Some(seat) = seat {
            self.seat_guest_body(lp, gi, [seat.x, seat.y, seat.z], true);
        }
    }

    /// Writes `fall` as the fall distance of vehicle `key` through one pinned store edit.
    fn set_vehicle_fall(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        fall: f64,
    ) {
        self.ensure_host_store_scope(lp);
        let Some(pin) = self.pin_level(lp.common.lv.store.instance()) else {
            return;
        };
        let mut edit = lp
            .common
            .lv
            .store
            .edit_server_direct(self.server.levels.0.directory_mut(), pin);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_fall_distance(fall);
        }
    }

    /// `ServerGamePacketListenerImpl.handleMoveVehicle`: the boat or the saddled mount its rider drives goes where the client says, unless it moved too quickly or wrongly; then it stays, and the client is told where it is.
    pub fn guest_move_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        p: &play::MoveVehicleRequest,
    ) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let Some(gi) = host.hub.guests.connection_index(conn) else {
            return;
        };
        let [x, y, z] = p.position;
        if !x.is_finite()
            || !y.is_finite()
            || !z.is_finite()
            || !p.yaw.is_finite()
            || !p.pitch.is_finite()
        {
            host.hub.kick(
                conn,
                translatable("multiplayer.disconnect.invalid_vehicle_movement", &[]),
            );
            return;
        }
        // Unlike MovePlayer, this checks for a resend even before the client has loaded, and does not apply the packet's rotation while awaiting the teleport.
        let mut players =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        if host.hub.update_awaiting_teleport(gi, &mut players) {
            return;
        }
        let state = players
            .body_view(host.hub.guests[gi].player)
            .expect(NO_RECORD);
        if !host.hub.guests[gi].client_loaded(state) {
            return;
        }
        let g = &host.hub.guests[gi];
        let owner = host.hub.singleplayer_owner == Some(g.uuid);
        let allow_flight = host.hub.config.allow_flight;
        let (player, rider, last_vehicle, good) =
            (g.player, g.entity_id as u32, g.last_vehicle, g.vehicle_good);
        let Some(sender) = self.guest_sender(lp, player) else {
            return;
        };
        // Only the root the sender controls and last rode is moved: the move of a second-seat player or a stale vehicle is ignored (#11541), and a minecart is never driven.
        let Some(root) = self.with_ride_facts(lp, |facts, graph| {
            facts.accepts_move_vehicle(graph, sender, last_vehicle)
        }) else {
            return;
        };
        let Some(root_key) = root.entity_key() else {
            return;
        };
        let view = lp.common.lv.store.view();
        let Some(base) = view.base(root_key).filter(|b| !b.is_removed()).copied() else {
            return;
        };
        let Some(bounds) = view.bounds(root_key) else {
            return;
        };
        let Some(spec) = kind_spec(base.kind) else {
            return;
        };
        let boat = is_boat_kind(base.kind);
        if !boat && !spec.traits.is_mob {
            return;
        }
        let (id, old, yaw, velocity) = (base.id.get(), base.position(), base.yaw, base.velocity);
        let on_ground = base.flags.contains(BaseFlags::ON_GROUND);
        let back = |host: &mut LanHost, position: Vec3, yaw: f32| {
            let packet = play::MoveVehicle {
                position: [position.x, position.y, position.z],
                yaw,
                pitch: 0.0,
            };
            host.hub.send_to(conn, &C::MoveVehicle(packet));
        };
        // The mount's step height and gravity come from its mob object; a boat steps no height and falls at 0.04.
        let (step, gravity, no_gravity) = if boat {
            (0.0, 0.04, false)
        } else {
            let Some((step, no_gravity)) = lp
                .common
                .lv
                .bodies
                .mobs
                .get(root_key)
                .zip(mob_synced_ref(&lp.common.lv.store, root_key))
                .map(|(m, synced)| (m.kind.step_height as f32, synced.no_gravity()))
            else {
                return;
            };
            (step, 0.08, no_gravity)
        };
        let good = good.map_or(old, |g| Vec3::new(g[0], g[1], g[2]));
        let target = Vec3::new(
            x.clamp(-3.0E7, 3.0E7),
            y.clamp(-2.0E7, 2.0E7),
            z.clamp(-3.0E7, 3.0E7),
        );
        // Moved too quickly: more than 10 blocks past its own motion.
        let moved = target.distance_squared(old) - velocity.length_squared();
        if moved > 100.0 && !owner {
            log::warn!("vehicle {id} moved too quickly! {moved}");
            back(self.server.lan.as_mut().unwrap(), old, yaw);
            return;
        }
        // A living mount on a climbable has no fall, before its move: a move put back below keeps that.
        if !boat {
            let climbing = lp
                .common
                .lv
                .bodies
                .mobs
                .get(root_key)
                .zip(mob_synced_ref(&lp.common.lv.store, root_key))
                .is_some_and(|(m, synced)| {
                    m.on_climbable(
                        &base,
                        synced,
                        &ServerAtRef {
                            g: &*self,
                            lp: &*lp,
                        }
                        .mob_world_base(&[]),
                    )
                });
            if climbing {
                self.set_vehicle_fall(lp, root_key, 0.0);
            }
        }
        // vehicle.move(PLAYER, target - lastGood) with the vehicle's collisions: where it can't follow the client (a quarter block off, the height aside), it moved wrongly.
        let mut scene = SceneCollisions {
            world: &lp.common.lv.world,
            binding: self.common.collision,
            subject: None,
        };
        let wanted = target.subtract(good);
        // The vehicle's type name only if a listener asks for it (#2414: no string on a move nobody listens to).
        let kind = || std::borrow::Cow::Borrowed(spec.id);
        let mut gate = sunrise_sim::move_gate::armed_with_controlled(
            &self.common.loop_context,
            id,
            kind,
            MoverType::Player,
            wanted,
            true,
        );
        let wanted = gate.delta();
        // A listener's decision that is not the request (#2414, ruling 5): the driver is put back whatever the distance.
        let overridden = gate.overridden();
        // A cancelled move skips `vehicle.move`, so it records nothing and rolls nothing back.
        let skipped = gate.skipped();
        let resolved = sunrise_sim::move_gate::scene_resolve(
            &mut gate, &mut scene, bounds, wanted, step, on_ground,
        )
        .unwrap_or(wanted);
        let reached = old.add_vector(resolved);
        let wrongly =
            overridden || (target.x - reached.x).powi(2) + (target.z - reached.z).powi(2) > 0.0625;
        let free_before = scene.unobstructed(bounds).unwrap_or(true);
        // isEntityCollidingWithAnythingNew: a box that was free is not there.
        let moved_box = bounds.move_by(target.subtract(old));
        let free_after = scene
            .unobstructed(moved_box.deflate(Vec3::new(1.0E-5, 1.0E-5, 1.0E-5)))
            .unwrap_or(true);
        // Entity.move before the checks: a long move through water or a reset block resets the fall, which a move put back keeps.
        if boat {
            let fall =
                self.common
                    .vehicle_fall_reset(&lp.common, base.fall_distance, old, resolved);
            if let Some(b) = lp.common.lv.bodies.boats.get_mut(root_key) {
                b.fall_distance = fall;
            }
            self.set_vehicle_fall(lp, root_key, fall);
        } else {
            let fall =
                self.common
                    .vehicle_fall_reset(&lp.common, base.fall_distance, old, resolved);
            self.set_vehicle_fall(lp, root_key, fall);
        }
        // An overridden decision is put back from wherever the vehicle starts: the free-old-box exemption is the distance test's.
        if overridden || (free_before && (wrongly || !free_after)) {
            log::warn!("vehicle {id} moved wrongly");
            if boat
                && !skipped
                && let Some(b) = lp.common.lv.bodies.boats.get_mut(root_key)
            {
                // Recorded by `vehicle.move` unless blocked, then `removeLatestMovementRecording`.
                b.record_move(old, wanted, resolved);
                b.remove_latest_move();
            }
            back(self.server.lan.as_mut().unwrap(), old, yaw);
            return;
        }
        // clientVehicleIsFloating: the move didn't go down a step, the vehicle hadn't come down onto something on its last move, and nothing but air is around its box grown by 0.0625 and stretched 0.55 down.
        let around = moved_box
            .inflate(Vec3::new(0.0625, 0.0625, 0.0625))
            .expand_towards(Vec3::new(0.0, -0.55, 0.0));
        let corner = |max: bool| {
            [Axis::X, Axis::Y, Axis::Z].map(|a| if max { around.max(a) } else { around.min(a) })
        };
        let no_blocks = no_blocks_in(
            &lp.common.lv.world,
            corner(false),
            corner(true),
            &self.server.lan.as_ref().unwrap().hub.encoder,
        );
        let vehicle_chunk = (
            (target.x.floor() as i32) >> 4,
            (target.z.floor() as i32) >> 4,
        );
        let records = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let hub = &mut self.server.lan.as_mut().unwrap().hub;
        // `ServerChunkCache.move` after `absSnapTo` of the accepted move.
        hub.release_guest_tickets(gi, Some(vehicle_chunk), &records);
        hub.guests.update(gi, |g| {
            g.vehicle_good = Some([target.x, target.y, target.z]);
            let rested = std::mem::replace(
                &mut g.vehicle_rests,
                wanted.y < 0.0 && resolved.y != wanted.y,
            );
            g.vehicle_floating =
                wanted.y >= -0.03125 && !rested && !allow_flight && !no_gravity && no_blocks;
            g.vehicle_gravity = gravity;
        });
        self.snap_vehicle(lp, root, target, p, boat.then(|| target.subtract(old)));
        // `handlePlayerKnownMovement` of the client's delta: a mount's rider's known movement, which this client tick's end keeps.
        if let Some(slot) = self.server.players.get_mut(player) {
            *slot.body_parts().known_movement = target.subtract(old);
        }
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.guests.update(gi, |g| g.movement_this_tick = true);
        }
        if !boat {
            // `vehicle.move` records the accepted move for the mount's next block walk, unless a listener cancelled it.
            if !skipped
                && let Some(key) = self.mob_key_by_id(lp, id)
                && let Some(mount) = lp.common.lv.bodies.mobs.get_mut(key)
            {
                mount.record_move(old, wanted, resolved);
            }
            self.client_moved_mount(lp, id, old, target, p);
            return;
        }
        if let Some(b) = lp.common.lv.bodies.boats.get_mut(root_key) {
            // `vehicle.move` records the accepted move for the boat's next pass.
            b.record_move(old, wanted, resolved);
        }
        self.server_boat_after_client_move(lp, root_key, old, yaw, resolved.y);
        self.server_position_riders(lp, root);
        let seat = self.server_boat_seat_of(lp, id, rider);
        self.seat_guest_body(lp, gi, [seat.x, seat.y, seat.z], false);
    }

    /// `absSnapTo` of the accepted move: the vehicle's position, look and ground in one pinned store edit, with the boat's own motion when given.
    fn snap_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: ServerOccupant,
        target: Vec3,
        p: &play::MoveVehicleRequest,
        motion: Option<Vec3>,
    ) {
        self.ensure_host_store_scope(lp);
        let Some(pin) = self.pin_level(lp.common.lv.store.instance()) else {
            return;
        };
        let mut edit = lp
            .common
            .lv
            .store
            .edit_server_direct(self.server.levels.0.directory_mut(), pin);
        let _ = edit.set_position(vehicle, target);
        let Some((mut actor, _)) = vehicle.entity_key().and_then(|key| edit.turn_view(key)) else {
            return;
        };
        actor.set_rotation(p.yaw, p.pitch);
        actor.set_on_ground(p.on_ground);
        if let Some(motion) = motion {
            actor.set_velocity(motion);
        }
    }

    /// The saddled mount `id` takes the client's move: `setOnGroundWithMovement` and `doCheckFallDamage` with the client's ground and move, resumed through every pause.
    fn client_moved_mount(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        old: Vec3,
        target: Vec3,
        p: &play::MoveVehicleRequest,
    ) {
        use sunrise_sim::mobs::living::MovementAction;

        let Some(key) = self.mob_key_by_id(lp, id) else {
            return;
        };
        let mut events = Vec::new();
        let mut resume = None;
        while let Some(live) = lp.common.lv.bodies.mobs.get_mut(key) {
            let Some(mut b) = lp.common.lv.store.base(key).copied() else {
                break;
            };
            if b.is_removed() {
                break;
            }
            let mut m = live.clone_without_moves();
            let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
                break;
            };
            let mut lent = match sunrise_sim::health::LentLevel::take(&mut lp.common.lv.world) {
                Ok(lent) => lent,
                Err(refusal) => {
                    log::warn!(
                        "Sunrise: mob {id} client-moved fall skipped, level random is lent: {refusal:?}"
                    );
                    break;
                }
            };
            let mut paused_hurt = None;
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mob_at = ServerAtRef {
                    g: &*self,
                    lp: &*lp,
                };
                let w = mob_at.mob_world_base(&[]);
                let rides = self.mob_rides(lp);
                let mut level = sunrise_sim::health::DamageLevel::lent(
                    &lp.common.lv.world,
                    self.common.level_data.game_time,
                    self.common.pack.assets.registry,
                    &mut lent,
                    Some(self.items()),
                    Some(&self.common.pack.block_registries),
                    &self.common.damage_hooks,
                    server_damage_tags!(self),
                    &rides,
                )
                .with_clocks(self.common.ui.clocks.loot_values())
                .with_variants(self.world_variants())
                .with_reads(crate::game::entity_server::hit_reads_of!(lp; self))
                .with_mob_hurt_handoff(&mut paused_hurt);
                if let Some(pause) = resume.take() {
                    m.resume_client_moved_fall(
                        &mut b,
                        &mut synced,
                        &w,
                        &mut level,
                        &mut events,
                        pause,
                    )
                } else {
                    // The store already holds absSnapTo's position; the fall runs with the client's ground and move, and the rider's tick seats it.
                    b.yaw = p.yaw;
                    b.pitch = p.pitch;
                    m.client_moved_fall(
                        &mut b,
                        &mut synced,
                        &w,
                        &mut level,
                        target.subtract(old),
                        p.on_ground,
                        &mut events,
                    )
                }
            }));
            if let Err(refusal) = lent.give_back(&mut lp.common.lv.world) {
                log::error!(
                    "Sunrise: mob {id} client-moved fall could not settle the level random: {refusal:?}"
                );
            }
            let pause = outcome.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            let Some(slot) = lp.common.lv.bodies.mobs.get_mut(key) else {
                break;
            };
            m.moves = std::mem::take(&mut slot.moves);
            *slot = m;
            self.settle_mob_row(lp, key, Some(&b), Some(&synced));
            self.server.paused_mob_hurt.0 = paused_hurt;
            // LivingEntity.checkFallDamage sends dust before Block.fallOn, to every nearby player including the driver.
            for event in events.extract_if(.., |e| {
                matches!(e, sunrise_sim::mobs::MobEvent::LandingDust { .. })
            }) {
                if let sunrise_sim::mobs::MobEvent::LandingDust {
                    state,
                    at,
                    count,
                    speed,
                } = event
                {
                    self.server_landing_dust(
                        state,
                        Vec3::new(at[0], at[1], at[2]),
                        count,
                        speed,
                        lp,
                    );
                }
            }
            let Some(pause) = pause else {
                break;
            };
            match pause.action() {
                MovementAction::Trample(trample) => self.trample_farmland(lp, id, false, trample),
                MovementAction::SettleHit => {
                    self.finish_mob_damage(lp, id);
                    self.settle_creaking_hurt(lp, id);
                }
                MovementAction::Passengers(fall) => {
                    self.fall_to_passengers(lp, id, fall.distance, fall.modifier);
                }
            }
            resume = Some(pause);
        }
        let _ = self.handle_mob_events(lp, events);
    }

    /// `Entity.getControllingPassenger` of a vehicle a server player rides: whether the guest on connection `conn` is the one driving `vehicle` (a boat has two seats, and only the front one drives).
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn guest_controls_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
        vehicle: u32,
    ) -> bool {
        let Some(sender) = self
            .server
            .lan
            .as_ref()
            .and_then(|h| h.hub.guests.iter().find(|g| g.conn == conn))
            .and_then(|g| self.guest_sender(lp, g.player))
        else {
            return false;
        };
        let Some(vehicle) = self.level_occupant(lp, vehicle) else {
            return false;
        };
        self.with_ride_facts(lp, |facts, graph| {
            facts.controlling_occupant(graph, vehicle) == Some(sender)
        })
    }

    /// `handlePaddleBoat`: the paddles of the boat the player controls (`player.getControlledVehicle()`); a passenger in the second seat moves no paddle.
    pub(in crate::game::server_side) fn guest_paddle_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        paddles: [bool; 2],
    ) {
        let Some(sender) = self
            .server
            .lan
            .as_ref()
            .and_then(|h| h.hub.guests.iter().find(|g| g.conn == conn))
            .and_then(|g| self.guest_sender(lp, g.player))
        else {
            return;
        };
        let controlled = self.with_ride_facts(lp, |facts, graph| {
            graph.direct_controlled_vehicle(sender, facts)
        });
        let Some(key) = controlled.and_then(ServerOccupant::entity_key) else {
            return;
        };
        let is_boat = lp
            .common
            .lv
            .store
            .view()
            .base(key)
            .is_some_and(|base| is_boat_kind(base.kind));
        if is_boat {
            self.server_set_boat_paddles(lp, key, paddles);
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
