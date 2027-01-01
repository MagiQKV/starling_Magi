//! The writers `/tp` and `/rotate` share with a vehicle's riders: a vehicle
//! that is teleported takes its passengers along in the same operation, by the
//! vehicle's offset and the angles it was placed at (`Entity.teleport` ->
//! `teleportSameDimension` -> `calculatePassengerTransition`), and `/rotate`
//! turns an entity without teleporting it (`RotateCommand` ->
//! `Entity.forceSetRotation`).
use super::actors::ActorRef;
use super::commands::Target;
use super::server_travel::TravelCause;
use super::transfer::{RidingTree, TransferCause, TransferIntent};
use crate::game::ServerGame;
use mod_api::EntityId;
use smallvec::SmallVec;
use sunrise_core::geometry::Vec3;
pub use sunrise_gameplay::teleport_transition::TeleportMotion;
pub(in crate::game) use sunrise_gameplay::teleport_transition::{Pose, Transition};
use sunrise_gameplay::teleport_transition::{absolute_pitch, is_horse};
pub(in crate::game) use sunrise_gameplay::teleport_transition::{
    cart_known_movement_with, passenger_destination,
};
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::lan::{PlayerBodies as _, player_record::PlayerBody};
use sunrise_sim::store::{
    base::EntityBase, family::Family, key::EntityKey, occupant::ServerOccupant, owner::ServerTarget,
};

/// The store key of the live entity wire id `id` names in the installed level.
fn entity_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

/// The minecart of wire id `id` beside its base.
fn cart_row(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<(&super::minecarts::Minecart, &EntityBase)> {
    let key = entity_key(lp, id)?;
    Some((
        lp.common.lv.bodies.carts.get(key)?,
        lp.common.lv.store.base(key)?,
    ))
}

/// The entity id of a command target that is an entity of a level, not a player.
fn entity_target_id(t: Target) -> Option<u32> {
    match t.family()? {
        Family::Hook | Family::Knot | Family::EyeOfEnder => None,
        _ => t.entity_id(),
    }
}

impl ServerGame<'_> {
    /// `AbstractMinecart.getDismountLocationForPassenger` for a standing mob.
    pub(in crate::game::server_side) fn cart_dismount_point(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
        rider: u32,
    ) -> Option<Vec3> {
        self.cart_dismount_point_from(lp, cart_row(lp, vehicle)?, self.mob_object(lp, rider)?)
    }

    pub(in crate::game::server_side) fn cart_dismount_mob(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
        rider: &sunrise_sim::mobs::Mob,
    ) -> Option<Vec3> {
        self.cart_dismount_point_from(lp, cart_row(lp, vehicle)?, rider)
    }

    /// The live tick snapshot may have moved beyond the cart's owning slot.
    pub(in crate::game) fn cart_dismount_point_from(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        (cart, cart_base): (&super::minecarts::Minecart, &EntityBase),
        rider: &sunrise_sim::mobs::Mob,
    ) -> Option<Vec3> {
        use sunrise_core::geometry::Aabb;
        let direction =
            (f64::from(cart.yaw) / 90.0 + 0.5).floor() as i32 + if cart.flipped { 3 } else { 1 };
        let (fx, fz) = [(0, 1), (-1, 0), (0, -1), (1, 0)][(direction & 3) as usize];
        let (rx, rz) = (-fz, fx);
        let offsets = [
            (rx, rz),
            (-rx, -rz),
            (rx - fx, rz - fz),
            (-rx - fx, -rz - fz),
            (fx + rx, fz + rz),
            (fx - rx, fz - rz),
            (-fx, -fz),
            (fx, fz),
        ];
        let at = cart_base.position();
        let [bx, by, bz] = [at.x, at.y, at.z].map(|v| v.floor() as i32);
        let half = f64::from(rider.width().min(1.0) / 2.0);
        for dy in [0, 1, -1] {
            for (dx, dz) in offsets {
                let p = [bx + dx, by + dy, bz + dz];
                let shape = self.block_collision_shape(lp, p);
                let below = self.block_collision_shape(lp, [p[0], p[1] - 1, p[2]]);
                let floor = sunrise_core::geometry::block_floor_height(&shape, || &below);
                if !floor.is_infinite() && floor < 1.0 {
                    let at = Vec3::new(
                        f64::from(p[0]) + 0.5,
                        f64::from(p[1]) + floor,
                        f64::from(p[2]) + 0.5,
                    );
                    let bounds = Aabb::new(
                        Vec3::new(at.x - half, at.y, at.z - half),
                        Vec3::new(at.x + half, at.y + f64::from(rider.height()), at.z + half),
                    );
                    if self.can_dismount_to(lp, bounds) {
                        return Some(at);
                    }
                }
            }
        }
        Some(Vec3::new(at.x, at.y + super::minecarts::HEIGHT, at.z))
    }

    /// `AbstractHorse.getDismountLocationForPassenger`: try either side
    /// through the mount's height, then fall back to its feet.
    pub(in crate::game::server_side) fn horse_dismount_point(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
        rider: u32,
    ) -> Option<Vec3> {
        let (_, mount, base) = self.mob_and_base(lp, vehicle)?;
        let rider = sunrise_sim::mobs::mob_read(
            &lp.common.lv.bodies.mobs,
            &lp.common.lv.store,
            self.mob_key_by_id(lp, rider)?,
        )?;
        self.horse_dismount_mobs(lp, (mount, base), (rider.mob, rider.synced))
    }

    /// The horse search for a mount and rider currently lent out of the mob list.
    pub(in crate::game::server_side) fn horse_dismount_mobs(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        (mount, mount_base): (&sunrise_sim::mobs::Mob, &EntityBase),
        (rider, rider_synced): (&sunrise_sim::mobs::Mob, sunrise_sim::mobs::MobSyncedRef<'_>),
    ) -> Option<Vec3> {
        use sunrise_core::geometry::{Aabb, trig};
        if !is_horse(mount.species()) {
            return None;
        }
        let turn = if rider_synced.main_arm_left() {
            -90.0
        } else {
            90.0
        };
        let reach =
            (f64::from(mount.width()) + f64::from(rider.width()) + f64::from(1e-5_f32)) / 2.0;
        let at = mount_base.position();
        let limit = mount.bounds(mount_base).max_position().y + 0.75;
        for turn in [turn, -turn] {
            let radians = f64::from((mount_base.yaw + turn) * 0.017_453_292);
            let (dx, dz) = (-trig::sin(radians), trig::cos(radians));
            let scale = f64::from(dx.abs().max(dz.abs()));
            let x = at.x + f64::from(dx) * reach / scale;
            let z = at.z + f64::from(dz) * reach / scale;
            let mut y = at.y.floor() as i32;
            loop {
                let p = [x.floor() as i32, y, z.floor() as i32];
                let shape = self.block_collision_shape(lp, p);
                let below = self.block_collision_shape(lp, [p[0], p[1] - 1, p[2]]);
                let floor = sunrise_core::geometry::block_floor_height(&shape, || &below);
                if f64::from(y) + floor > limit {
                    break;
                }
                if !floor.is_infinite() && floor < 1.0 {
                    let at = Vec3::new(x, f64::from(y) + floor, z);
                    let half = f64::from(rider.width()) / 2.0;
                    let bounds = Aabb::new(
                        Vec3::new(x - half, at.y, z - half),
                        Vec3::new(x + half, at.y + f64::from(rider.height()), z + half),
                    );
                    if self.can_dismount_to(lp, bounds) {
                        return Some(at);
                    }
                }
                y += 1;
                if f64::from(y) >= limit {
                    break;
                }
            }
        }
        Some(at)
    }

    /// `Entity.teleportPassengers` on a mob dismounted during a transition.
    pub(in crate::game) fn snap_mob_passengers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        root: u32,
    ) {
        use sunrise_sim::mobs::riders;
        let Some((_, vehicle, vehicle_base)) = self.mob_and_base(lp, root) else {
            return;
        };
        let (position, yaw, width, vehicle_box) = (
            vehicle_base.position(),
            vehicle_base.yaw,
            vehicle.width(),
            vehicle.bounds(vehicle_base),
        );
        let vehicle_base = *vehicle_base;
        let children = self.seated_passengers(lp, root);
        for (seat, &(_, id, player)) in children.iter().enumerate() {
            if player {
                continue;
            }
            let Some((key, m, base)) = self.mob_and_base(lp, id) else {
                continue;
            };
            let attachment = sunrise_gameplay_common::game::CommonGame::mob_passenger_attachment(
                self.mob_object(lp, root).unwrap(),
                &vehicle_base,
                sunrise_sim::mobs::drops::is_animal(m.species()),
                seat,
                children.len(),
            );
            let offset = riders::vehicle_attachment(m, width);
            let mut base = *base;
            let m = self.mob_object_mut(lp, id).unwrap();
            m.seated(root, offset, vehicle_box);
            let at = riders::seat(attachment, offset, position, yaw);
            sunrise_sim::mobs::living::teleports::snap_to(m, &mut base, at);
            self.commit_base(lp, key, &base);
        }
        for (_, child, player) in children {
            if !player {
                self.snap_mob_passengers(lp, child);
            }
        }
    }

    /// `PositionMoveRotation.of(entity).deltaMovement()`: the motion a
    /// transition that keeps it (`TeleportMotion::Keep`) carries over, a
    /// minecart's by its behaviour (`cart_known_movement_with`). None for a player, whose
    /// client holds its motion, and an entity no level holds.
    pub(in crate::game::server_side) fn transition_motion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<Vec3> {
        let id = EntityId::new(sunrise_gameplay_common::game::commands_common::target_id(
            t,
        )?)?;
        let motion = self
            .in_target_level(lp, t, |_, lp| {
                let store = &lp.common.lv.store;
                match store.by_id(id)? {
                    ServerOccupant::Entity(key) => store.base(key).map(|base| base.velocity),
                    ServerOccupant::Player(_) => None,
                }
            })
            .flatten()?;
        Some(if matches!(t, Target::Cart(_)) {
            cart_known_movement_with(motion, self.minecart_improvements())
        } else {
            motion
        })
    }
    /// After a teleport placed `t` in its level: `motion` is its motion again
    /// (`Entity.teleportSetPosition` with `Relative.DELTA`).
    pub(in crate::game::server_side) fn restore_transition_motion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        motion: Vec3,
    ) {
        let Some(id) =
            sunrise_gameplay_common::game::commands_common::target_id(t).and_then(EntityId::new)
        else {
            return;
        };
        let _ = self.in_target_level(lp, t, |g, lp| {
            if let Some(ServerOccupant::Entity(key)) = lp.common.lv.store.by_id(id)
                && let Some((mut actor, _)) = g.edit_server(lp).turn_view(key)
            {
                actor.set_velocity(motion);
            }
        });
    }

    /// The cross-level teleport of a command's or a mod's entity target: its whole tree is raised as one transfer into exactly `destination`, its riding players following by their own level teleports and boarding it again on arrival. `None` leaves a player target to the caller's player path; `Some(false)` is a target no level holds or one already in `destination`; `Some(true)` is raised, or refused by a mod (`entity_travel_to_dimension`) and left where it is.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn teleport_target_across(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        destination: crate::game::server_side::levels::LevelId,
        at: [f64; 3],
        rotation: Option<[f32; 2]>,
        _turn_riders: bool,
        motion: TeleportMotion,
        cause: TransferCause,
    ) -> sunrise_game_data::Result<Option<bool>> {
        let Some(id) = entity_target_id(target) else {
            return Ok(None);
        };
        let Some(entity) = EntityId::new(id) else {
            return Ok(Some(false));
        };
        let levels = &self.server.levels.0;
        let Some(to) = levels.lifetime_of_key(destination.key) else {
            return Err("the destination level has no open storage".into());
        };
        match (crate::game::server_side::ServerAtRef { g: self, lp }).target(entity) {
            Some(ServerTarget::Entity(entry)) if entry.level != to.instance => {}
            _ => return Ok(Some(false)),
        }
        // The destination was admitted at the ingress: check it before anything is raised.
        self.destination_enterable(lp, destination)?;
        let root = ActorRef::Entity(entity);
        if self.server.portals.is_pending(root) {
            return Ok(Some(true));
        }
        let dest_dim = destination.key.dim;
        let asked = self.in_target_level(lp, target, |game, lp| {
            // Entity.teleport's stopRiding(): a targeted rider leaves its vehicle first.
            if let Some(handle) = game.entity(lp, id)
                && game.entity_vehicle(lp, handle).is_some()
            {
                game.entity_stop_riding(lp, handle);
            }
            if !game.travel_veto(lp, id, dest_dim, TravelCause::of_transfer(cause)) {
                return None;
            }
            Some(game.riding_player_landings(lp, id, Vec3::new(at[0], at[1], at[2])))
        });
        let Some(asked) = asked else {
            return Ok(Some(false));
        };
        let Some(players) = asked else {
            return Ok(Some(true));
        };
        let conns: Vec<u32> = players.iter().map(|&(conn, ..)| conn).collect();
        self.server
            .portals
            .note_asked(root, TravelCause::of_transfer(cause), None, &conns);
        for (conn, to, rider_rotation) in players {
            match self.level_teleport(
                lp,
                conn,
                destination,
                to,
                Some(rider_rotation),
                motion,
                None,
            ) {
                Some(teleport) => self.server.level_teleports.push(teleport),
                None => log::warn!("rider {conn} has no level to teleport from"),
            }
        }
        self.request_transfer(
            lp,
            TransferIntent {
                root,
                to,
                at: Transition::to_level(Vec3::new(at[0], at[1], at[2]), motion, rotation),
                cause,
            },
        );
        Ok(Some(true))
    }

    /// The connection of server player `body`: the acting one's, else its hub guest's.
    fn player_conn(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        body: PlayerBody,
    ) -> Option<u32> {
        if self.server_acting_body(lp) == Some(body) {
            return self.server.players.actor_conn();
        }
        let host = self.server.lan.as_ref()?;
        host.hub
            .guests
            .iter()
            .find(|g| g.player == body.key)
            .map(|g| g.conn)
    }

    /// Each server player riding the tree under `root`, with where it lands when the root goes to `at` and the angles it keeps.
    fn riding_player_landings(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        root: u32,
        at: Vec3,
    ) -> Vec<(u32, [f64; 3], [f32; 2])> {
        let Some(tree) = entity_key(lp, root).and_then(|key| {
            RidingTree::walk(
                &lp.common.lv.store,
                ServerOccupant::Entity(key),
                Transition::to_level(at, TeleportMotion::Stop, None),
            )
        }) else {
            return Vec::new();
        };
        let from = tree.nodes()[0].pose.position;
        tree.nodes()
            .iter()
            .filter_map(|node| {
                let ServerOccupant::Player(body) = node.occupant else {
                    return None;
                };
                let (pos, rot) = self
                    .live_player_pose(lp, body)
                    .map(|(p, r, _)| (p, r))
                    .unwrap_or((node.pose.position, node.pose.rotation));
                let to = passenger_destination(from, at, pos);
                Some((self.player_conn(lp, body)?, [to.x, to.y, to.z], rot))
            })
            .collect()
    }

    /// The exact destination admitted at the ingress is still enterable.
    fn destination_enterable(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        destination: crate::game::server_side::levels::LevelId,
    ) -> sunrise_game_data::Result<()> {
        crate::game::server_side::levels::level_entry::LevelLocator::check(
            &self.server.levels.0,
            lp,
            destination,
        )
        .map(drop)
        .map_err(|e| format!("the destination level cannot be entered: {e:?}").into())
    }

    /// `BlockAttachedEntity.setPos`: a frame or painting moves to the block
    /// holding the position; its bounds follow from it.
    pub(in crate::game) fn teleport_hanging(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        v: Vec3,
    ) {
        let pos = [v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32];
        match t {
            Target::Frame(id) => {
                if let Some(key) = entity_key(lp, id)
                    && let Some(f) = lp.common.lv.bodies.item_frames.get_mut(key)
                {
                    f.pos = pos;
                }
            }
            Target::Painting(id) => {
                if let Some(key) = entity_key(lp, id)
                    && let Some(p) = lp.common.lv.bodies.paintings.get_mut(key)
                {
                    p.pos = pos;
                }
            }
            _ => {}
        }
    }

    /// Syncs any players seated in the riding tree under `root` into `EntityStore::players`.
    fn sync_riding_players_in_store(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        root: ServerOccupant,
    ) {
        let mut stack: SmallVec<[ServerOccupant; 4]> = SmallVec::new();
        let mut players: SmallVec<[PlayerBody; 4]> = SmallVec::new();
        stack.push(root);
        while let Some(cur) = stack.pop() {
            if let ServerOccupant::Player(body) = cur {
                players.push(body);
            }
            for &child in lp.common.lv.store.riding().passengers_of(cur) {
                stack.push(child);
            }
        }
        for body in players {
            self.sync_player_store_body(lp, body);
        }
    }

    /// `Entity.teleportSameDimension` for the riders of `root`, deepest first, the root left to the caller's placement; returns the riding players' connections.
    pub(in crate::game) fn teleport_tree_in_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        root: Target,
        to: Vec3,
        relative: [bool; 3],
        rotation: Option<[f32; 2]>,
    ) -> SmallVec<[u32; 2]> {
        let mut riding = SmallVec::new();
        let (Some(id), Some(at)) = (entity_target_id(root), self.target_position(lp, root)) else {
            return riding;
        };
        let from = Pose {
            position: Vec3::new(at[0], at[1], at[2]),
            rotation: self.target_rotation(lp, root),
        };
        let Some(key) = entity_key(lp, id) else {
            return riding;
        };
        self.sync_riding_players_in_store(lp, ServerOccupant::Entity(key));
        let Some(tree) = RidingTree::walk(
            &lp.common.lv.store,
            ServerOccupant::Entity(key),
            Transition::of_command(from, to, relative, rotation),
        ) else {
            return riding;
        };
        for node in tree.post_order().filter(|node| node.parent.is_some()) {
            match node.occupant {
                ServerOccupant::Entity(key) => self.carry_entity_rider(lp, key, node.transition),
                ServerOccupant::Player(body) if self.server_acting_body(lp) == Some(body) => {
                    self.carry_acting_rider(lp, node.transition, &mut riding);
                }
                ServerOccupant::Player(body) => {
                    self.carry_guest_rider(lp, body, node.transition, &mut riding);
                }
            }
        }
        riding
    }

    /// `Entity.teleportSetPosition` of one non-player rider, then its section step.
    fn carry_entity_rider(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        transition: Transition,
    ) {
        let Some(base) = lp.common.lv.store.base(key).copied() else {
            return;
        };
        let (id, from) = (base.id.get(), base.position());
        let moved_mob = self.with_mob_turn(lp, key, |t| {
            sunrise_sim::mobs::living::teleports::teleport_set_position(
                t.mob,
                t.base,
                transition.position_for(from),
            );
            t.base.velocity = transition.velocity_for(t.base.velocity);
            if let Some([yaw, pitch]) = transition.rotation_for([t.base.yaw, t.base.pitch]) {
                t.mob.body_yaw = yaw;
                t.mob.head_yaw = yaw;
                let mut old = t.mob.server_old();
                old.yaw = yaw;
                old.pitch = pitch;
                t.mob.set_server_old(old);
                t.base.yaw = yaw;
                t.base.pitch = pitch;
            }
            t.base.position()
        });
        let to = if let Some(to) = moved_mob {
            to
        } else {
            let to = transition.position_for(from);
            let angles = transition.rotation_for([base.yaw, base.pitch]);
            let velocity = transition.velocity_for(base.velocity);
            let bodies = &mut lp.common.lv.bodies;
            match store_family(base.kind) {
                Some(Family::General) => {
                    if let Some(row) = bodies.general.get_mut(key) {
                        row.previous = to;
                        if let Some(rotation) = angles {
                            row.rotation = rotation;
                        }
                        row.previous_rotation = row.rotation;
                    }
                }
                Some(Family::ArmorStand) => {
                    if let Some(a) = bodies.armor_stands.get_mut(key) {
                        a.previous = to;
                        if let Some([yaw, pitch]) = angles {
                            a.head_yaw = yaw;
                            a.previous_head_yaw = yaw;
                            a.body_yaw = yaw;
                            a.previous_body_yaw = yaw;
                            a.previous_yaw = yaw;
                            a.previous_pitch = pitch;
                        }
                    }
                }
                Some(Family::Boat) => {
                    if let Some(b) = bodies.boats.get_mut(key) {
                        b.previous = to;
                        b.recorded_moves.clear();
                        if let Some([yaw, pitch]) = angles {
                            (b.yaw, b.pitch, b.previous_yaw) = (yaw, pitch, yaw);
                        }
                    }
                }
                Some(Family::Cart) => {
                    if let Some(c) = bodies.carts.get_mut(key) {
                        c.previous = to;
                        c.recorded_moves.clear();
                        if let Some([yaw, pitch]) = angles {
                            (c.yaw, c.pitch, c.previous_yaw, c.previous_pitch) =
                                (yaw, pitch, yaw, pitch);
                        }
                    }
                }
                Some(Family::Other) | None => {
                    if let Some(o) = bodies.others.get_mut(key) {
                        o.position = to;
                        if let Some([yaw, pitch]) = angles {
                            (o.yaw, o.pitch) = (yaw, pitch);
                        }
                    }
                }
                Some(Family::Item) => {
                    if let Some(i) = bodies.items.get_mut(key) {
                        i.previous = to;
                    }
                }
                Some(Family::Orb) => {
                    if let Some(o) = bodies.orbs.get_mut(key) {
                        o.previous = to;
                    }
                }
                Some(Family::Tnt) => {
                    if let Some(tnt) = bodies.tnts.get_mut(key) {
                        tnt.previous = to;
                        if let Some(rot) = angles {
                            tnt.rotation = rot;
                        }
                    }
                }
                Some(Family::Falling) => {
                    if let Some(f) = bodies.falling.get_mut(key) {
                        f.previous = to;
                        if let Some(rot) = angles {
                            f.rotation = rot;
                        }
                    }
                }
                Some(Family::Projectile) => {
                    if let Some(p) = bodies.projectiles.get_mut(key) {
                        p.previous = to;
                        if let Some([yaw, pitch]) = angles {
                            (p.yaw, p.pitch, p.previous_yaw, p.previous_pitch) =
                                (yaw, pitch, yaw, pitch);
                        }
                    }
                }
                Some(Family::Trident) => {
                    if let Some(t) = bodies.tridents.get_mut(key) {
                        t.previous = to;
                        if let Some([yaw, pitch]) = angles {
                            (t.yaw, t.pitch, t.previous_yaw, t.previous_pitch) =
                                (yaw, pitch, yaw, pitch);
                        }
                    }
                }
                Some(Family::Rocket) => {
                    if let Some(r) = bodies.rockets.get_mut(key) {
                        r.previous = to;
                        if let Some(rot) = angles {
                            r.rotation = rot;
                            r.previous_rotation = rot;
                        }
                    }
                }
                Some(Family::Hook) => {
                    if let Some(h) = bodies.hooks.get_mut(key) {
                        h.previous = to;
                        if let Some([yaw, pitch]) = angles {
                            (h.yaw, h.pitch, h.previous_yaw, h.previous_pitch) =
                                (yaw, pitch, yaw, pitch);
                        }
                    }
                }
                Some(Family::Crystal) => {
                    if let Some(c) = bodies.crystals.get_mut(key) {
                        c.position = to;
                        c.previous = to;
                    }
                }
                Some(Family::Cloud) => {
                    if let Some(c) = bodies.clouds.get_mut(key) {
                        c.at = [to.x, to.y, to.z];
                    }
                }
                Some(Family::Dragon) => {
                    if let Some(d) = bodies.dragons.get_mut(key) {
                        d.position = to;
                        d.previous = to;
                        d.velocity = velocity;
                    }
                }
                Some(Family::Cushion) => {
                    if let Some(c) = bodies.cushions.get_mut(key) {
                        c.pos = [
                            to.x.floor() as i32,
                            to.y.floor() as i32,
                            to.z.floor() as i32,
                        ];
                        if let Some([yaw, _]) = angles {
                            c.yaw = yaw;
                        }
                    }
                }
                Some(
                    Family::Mob
                    | Family::ItemFrame
                    | Family::Painting
                    | Family::Knot
                    | Family::EyeOfEnder
                    | Family::Bolt
                    | Family::Fangs
                    | Family::OminousSpawner,
                ) => {}
            }
            let mut edit = self.edit_server(lp);
            let _ = edit.set_position(ServerOccupant::Entity(key), to);
            if let Some((mut actor, _)) = edit.turn_view(key) {
                if let Some([yaw, pitch]) = angles {
                    actor.set_rotation(yaw, pitch);
                }
                actor.set_velocity(velocity);
            }
            to
        };
        self.entity_section_step(lp, id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
    }

    /// The acting player seated in the tree takes `transition`; the put-back at the end of `guest_turn` publishes it.
    fn carry_acting_rider(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        transition: Transition,
        riding: &mut SmallVec<[u32; 2]>,
    ) {
        let Some(p) = lp.common.pl.player.as_mut() else {
            return;
        };
        let before = p.position;
        p.position = transition.position_for(before);
        p.velocity = transition.velocity_for(p.velocity);
        p.queue_teleport(transition.delta);
        self.common.previous_position = p.position;
        let (to, own) = (p.position, self.own_entity_id(lp));
        if let Ok(own) = u32::try_from(own) {
            self.entity_section_step(lp, own, [before.x, before.y, before.z], [to.x, to.y, to.z]);
        }
        if let Some([yaw, pitch]) = transition.rotation_for([lp.common.pl.yaw, lp.common.pl.pitch])
        {
            lp.common.pl.yaw = yaw;
            lp.common.pl.pitch = pitch;
        }
        self.sync_acting_player_store_body(lp);
        riding.extend(self.server.players.actor_conn());
    }

    /// A hub guest seated in the tree takes `transition` through the hub.
    fn carry_guest_rider(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        body: PlayerBody,
        transition: Transition,
        riding: &mut SmallVec<[u32; 2]>,
    ) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let Some(i) = host.hub.guests.iter().position(|g| g.player == body.key) else {
            return;
        };
        let (conn, id) = (host.hub.guests[i].conn, host.hub.guests[i].entity_id as u32);
        riding.push(conn);
        let mut players = crate::game::server_side::players::ServerPlayers::new(
            &mut self.server.players,
            &mut lp.common.pl,
            &mut lp.pl,
        );
        let Some(view) = players.body_view(body.key) else {
            return;
        };
        let [x, y, z] = view.body.position();
        let before = Vec3::new(x, y, z);
        if transition.rotation.is_some()
            && let Some(parts) = players.body_parts(body.key)
            && let Some([yaw, pitch]) = transition.rotation_for([*parts.yaw, *parts.pitch])
        {
            *parts.yaw = yaw;
            parts.presence.head_yaw = yaw;
            *parts.pitch = pitch;
        }
        let at = transition.position_for(before);
        host.hub.teleport_rider(
            i,
            [at.x, at.y, at.z],
            transition.delta,
            transition.rotation.is_none(),
            &mut players,
        );
        if let Some(mut parts) = players.body_parts(body.key)
            && let Some(m) = parts.body.motion_mut()
        {
            m.velocity = transition.velocity_for(m.velocity);
        }
        self.sync_player_store_body(lp, body);
        self.entity_section_step(lp, id, [x, y, z], [at.x, at.y, at.z]);
    }

    /// `Entity.sendTeleportTransitionToPlayers`: every player riding the tree hears the vehicle's written pose and motion.
    pub(in crate::game) fn announce_vehicle_teleport(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        riding: &[u32],
    ) {
        let Some(id) = entity_target_id(t) else {
            return;
        };
        let (Some(at), [yaw, pitch]) = (self.target_position(lp, t), self.target_rotation(lp, t))
        else {
            return;
        };
        let delta = self.transition_motion(lp, t).unwrap_or(Vec3::ZERO);
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        for &conn in riding {
            if let Some(guest) = host.hub.guest(conn) {
                guest.send(&C::TeleportEntity(play::TeleportEntity {
                    id: id as i32,
                    position: at,
                    delta: [delta.x, delta.y, delta.z],
                    yaw,
                    pitch,
                    relatives: 0,
                    on_ground: false,
                }));
            }
        }
    }

    /// `Entity.forceSetRotation`: yaw, head yaw, pitch and their old values
    /// only. Position, motion, the vehicle and the riders stay.
    pub(in crate::game::server_side) fn set_rotation(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        rotation: [f32; 2],
    ) {
        let _ = self.in_target_level(lp, t, |g, lp| g.set_rotation_in_level(lp, t, rotation));
    }
    fn set_rotation_in_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        [yaw, pitch]: [f32; 2],
    ) {
        let pitch = absolute_pitch(pitch);
        match t {
            Target::Guest(_) => {
                self.for_player(lp, t, |g, lp| {
                    g.set_rotation_in_level(lp, Target::Player, [yaw, pitch.unwrap_or(f32::NAN)])
                });
            }
            Target::Player => {
                if yaw.is_finite() {
                    lp.common.pl.yaw = yaw;
                }
                if let Some(pitch) = pitch {
                    lp.common.pl.pitch = pitch;
                }
                self.sync_acting_player_store_body(lp);
                // A server's player hears the turn alone when its turn ends.
                lp.pl.out.rotation_forced = self.server.players.actor_conn().is_some();
            }
            Target::Mob(id) => {
                if let Some(key) = entity_key(lp, id)
                    && let Some((base_yaw, base_pitch)) =
                        lp.common.lv.store.base(key).map(|b| (b.yaw, b.pitch))
                    && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
                {
                    let new_yaw = if yaw.is_finite() {
                        m.body_yaw = yaw;
                        m.head_yaw = yaw;
                        yaw
                    } else {
                        base_yaw
                    };
                    let new_pitch = pitch.unwrap_or(base_pitch);
                    let mut old = m.server_old();
                    old.yaw = new_yaw;
                    old.pitch = new_pitch;
                    m.set_server_old(old);
                    self.write_base_rotation(lp, key, new_yaw, new_pitch);
                }
            }
            Target::Other(id) => {
                if let Some(key) = entity_key(lp, id)
                    && let Some(o) = lp.common.lv.bodies.others.get_mut(key)
                {
                    if yaw.is_finite() {
                        o.yaw = yaw;
                    }
                    if let Some(pitch) = pitch {
                        o.pitch = pitch;
                    }
                    let (yaw, pitch) = (o.yaw, o.pitch);
                    self.write_base_rotation(lp, key, yaw, pitch);
                }
            }
            Target::Stand(id) => {
                if let Some(key) = entity_key(lp, id)
                    && let Some(base) = lp.common.lv.store.base(key).copied()
                    && let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key)
                {
                    let yaw = if yaw.is_finite() { yaw } else { base.yaw };
                    let pitch = pitch.unwrap_or(base.pitch).clamp(-90.0, 90.0);
                    // Entity.forceSetRotation calls ArmorStand.setYHeadRot.
                    a.head_yaw = yaw;
                    a.previous_head_yaw = yaw;
                    a.previous_body_yaw = yaw;
                    a.previous_yaw = yaw;
                    a.previous_pitch = pitch;
                    self.write_base_rotation(lp, key, yaw, pitch);
                }
            }
            Target::Boat(id) if yaw.is_finite() => {
                if let Some(key) = entity_key(lp, id)
                    && let Some(b) = lp.common.lv.bodies.boats.get_mut(key)
                {
                    b.yaw = yaw;
                    if let Some(pitch) = pitch {
                        b.pitch = pitch;
                    }
                    // forceSetRotation ends with setOldRot.
                    b.previous_yaw = b.yaw;
                    let (yaw, pitch) = (b.yaw, b.pitch);
                    self.write_base_rotation(lp, key, yaw, pitch);
                }
            }
            Target::Cart(id) if yaw.is_finite() => {
                if let Some(key) = entity_key(lp, id)
                    && let Some(c) = lp.common.lv.bodies.carts.get_mut(key)
                {
                    c.yaw = yaw;
                    if let Some(pitch) = pitch {
                        c.pitch = pitch;
                    }
                    // forceSetRotation ends with setOldRot.
                    c.previous_yaw = c.yaw;
                    c.previous_pitch = c.pitch;
                    let (yaw, pitch) = (c.yaw, c.pitch);
                    self.write_base_rotation(lp, key, yaw, pitch);
                }
            }
            Target::Fangs(id) if yaw.is_finite() => {
                if let Some(key) = entity_key(lp, id)
                    && lp.common.lv.bodies.fangs.contains(key)
                    && let Some(base) = lp.common.lv.store.base(key)
                {
                    let pitch = base.pitch;
                    self.write_base_rotation(lp, key, yaw, pitch);
                }
            }
            Target::Bolt(id) => {
                if let Some(key) = entity_key(lp, id)
                    && lp.common.lv.bodies.bolts.contains(key)
                    && let Some(base) = lp.common.lv.store.base(key)
                {
                    let yaw = if yaw.is_finite() { yaw } else { base.yaw };
                    let pitch = pitch.unwrap_or(base.pitch);
                    self.write_base_rotation(lp, key, yaw, pitch);
                }
            }
            _ => {}
        }
    }

    /// Writes `key`'s yaw and pitch through the level's journal.
    fn write_base_rotation(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        yaw: f32,
        pitch: f32,
    ) {
        if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
            actor.set_rotation(yaw, pitch);
        }
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::minecarts::MinecartRailGameExt as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::{
        prepare_entity_ticking_neighborhood, with_game_at,
    };
    use mod_api::{EntitySpawn, Hooks, SpawnBody};
    use std::sync::Arc;
    use sunrise_core::position::ChunkPos;
    use sunrise_gameplay_common::game::{
        Dim, chat_common::ChatCommonGameExt1 as _, commands_common::target_id,
        test_fixtures::run_with_game_stack,
    };

    const ROW: &str = "vehicle_teleport_fixture:row";

    struct Listen;

    #[mod_api::__subscriptions]
    impl Hooks for Listen {
        fn register(
            &self,
            registrar: &mut dyn mod_api::Registrar,
            _: &mod_api::RegistrationContext,
        ) {
            registrar
                .declare_general_entity(
                    "row",
                    mod_api::GeneralEntityCategory::Misc,
                    0.8,
                    1.0,
                    None,
                    mod_api::GeneralSavePolicy::Save,
                    true,
                    false,
                    false,
                    None,
                    8,
                    3,
                    1,
                    &[],
                )
                .unwrap();
        }
    }

    fn pose_of(lp: &crate::game::server_side::ServerTurn, target: Target) -> ([f32; 2], [f32; 2]) {
        let key = entity_key(lp, target_id(target).expect("numbered entity")).expect("live entity");
        let base = lp.common.lv.store.base(key).expect("a live base");
        let row = lp.common.lv.bodies.general.get(key);
        (
            [base.yaw, base.pitch],
            row.map_or([f32::NAN; 2], |row| row.rotation),
        )
    }

    #[test]
    #[ignore = "daily"]
    fn carried_general_rider_keeps_base_and_row_angles_across_two_rotated_teleports() {
        run_with_game_stack(|| {
            mod_platform::__private::initialize().expect("mod API runtime");
            let _registration = mod_platform::__private::RegistrationGuard::open();
            let entry = mod_api::ModEntry::new("vehicle_teleport_fixture", Box::new(Listen));
            mod_platform::testing::with_mods(Arc::from([entry]), || {
                let root = crate::prepared_test_root::prepared_root(&[
                    sunrise_core::prepared_test_support::SERVER_INPUTS,
                    sunrise_core::prepared_test_support::WORLDGEN_INPUTS,
                ]);
                with_game_at(root, |game| {
                    game.with_turn(|game, lp| {
                        game.options.dedicated = Some(Vec::new());
                        game.native_level_opened(lp, Dim::Overworld);
                        game.build_registries();
                        prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                        game.sync_tick_chunks(lp);
                        let boat = game
                            .summon_with_nbt(lp, "minecraft:oak_boat", [5.5, 100.0, 10.5], "{}")
                            .unwrap()
                            .expect("summon the boat");
                        let level = game
                            .level(&*lp, lp.common.lv.dim().id())
                            .expect("open level");
                        let row = game
                            .level_spawn_entity(
                                lp,
                                level,
                                ROW,
                                [5.5, 100.0, 10.5],
                                &EntitySpawn::new(SpawnBody::General),
                            )
                            .expect("spawn the general rider");
                        let rider = Target::General(row.id().get());
                        assert!(game.start_riding_target(lp, rider, boat, true));
                        assert_eq!(pose_of(lp, boat).0, [0.0, 0.0]);
                        assert_eq!(pose_of(lp, rider), ([0.0, 0.0], [0.0, 0.0]));

                        for yaw in [20.0, 40.0] {
                            game.teleport_to_relative(
                                lp,
                                boat,
                                [8.5, 100.0, 12.5],
                                Some([yaw, 0.0]),
                                [false; 3],
                                true,
                            );
                            assert_eq!(pose_of(lp, boat).0, [yaw, 0.0]);
                            assert_eq!(pose_of(lp, rider), ([yaw, 0.0], [yaw, 0.0]));
                        }
                    });
                });
            });
        });
    }
}
