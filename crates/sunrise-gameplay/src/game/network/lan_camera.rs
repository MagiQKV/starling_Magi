//! A spectating guest's camera (`ServerPlayer.camera`): chosen by a click
//! (`handleSpectatorAction`) or `/spectate`, followed every tick, dropped
//! when the entity dies, the player sneaks, is teleported or leaves
//! spectator mode.
use super::commands::Target;
use super::lan_crafting::NO_RECORD;
use crate::game::server_side::players::{ServerPlayers, ServerPlayersRef};
use sunrise_core::geometry::{Aabb, Vec3};
pub(in crate::game) use sunrise_gameplay::lan::guest_rules::{
    CameraExtra, GuestCamera, camera_ends,
};
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::lan::{PlayerBodies as _, PlayerRecords as _};
use sunrise_sim::store::key::EntityKey;

fn live_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

impl crate::game::ServerGame<'_> {
    /// `ServerPlayer.isAlive` of the camera, with where it is and how it
    /// looks (`absSnapTo`'s arguments): a player, the host or any other
    /// entity of the level, by network id.
    fn camera_state(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: i32,
    ) -> Option<([f64; 3], [f32; 2])> {
        let host = self.server.lan.as_ref()?;
        if let Some(g) = host
            .hub
            .guests
            .iter()
            .find(|g| g.entity_id == id && host.hub.here(lp.lv.hub_level(), g))
        {
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            let state = players.body_view(g.player).expect(NO_RECORD);
            return (!state.death.dead)
                .then_some((state.body.position(), [state.yaw, state.pitch]));
        }
        if let Some(special) = self.camera_extra(lp, id) {
            return Some((special.position, special.rotation));
        }
        let t = self.level_entity(lp, id)?;
        if let Target::Mob(m) = t
            && !live_key(lp, m)
                .and_then(|key| {
                    sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                })
                .is_some_and(|r| r.synced.alive())
        {
            return None;
        }
        Some((self.target_position(lp, t)?, self.target_rotation(lp, t)))
    }

    /// The camera targets `Target` does not name: primed TNT and falling
    /// blocks (`isPickable` is `!isRemoved`) and `EnderDragonPart`s
    /// (`ServerLevel.getEntityOrPart`; `isPickable` is `true`, and a part
    /// never turns).
    pub(in crate::game::server_side) fn camera_extra(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: i32,
    ) -> Option<CameraExtra> {
        let id = u32::try_from(id).ok().filter(|&id| id != 0)?;
        let at = |v: Vec3| [v.x, v.y, v.z];
        let key = live_key(lp, id);
        let position = key
            .and_then(|key| lp.common.lv.store.base(key))
            .map(|b| b.position());
        if let (Some(key), Some(p)) = (key, position) {
            if let Some(t) = lp.common.lv.bodies.tnts.get(key) {
                return Some(CameraExtra {
                    position: at(p),
                    rotation: [0.0; 2],
                    bounds: t.bounds_at(p),
                });
            }
            if lp.common.lv.bodies.falling.contains(key) {
                // EntityType.FALLING_BLOCK: 0.98 x 0.98.
                let h = 0.49;
                return Some(CameraExtra {
                    position: at(p),
                    rotation: [0.0; 2],
                    bounds: Aabb::new(
                        Vec3::new(p.x - h, p.y, p.z - h),
                        Vec3::new(p.x + h, p.y + 0.98, p.z + h),
                    ),
                });
            }
        }
        let (position, bounds) = self.dragon_part(lp, id)?;
        Some(CameraExtra {
            position: at(position),
            rotation: [0.0; 2],
            bounds,
        })
    }

    /// `Entity.isPickable` of the entity with that id.
    fn camera_pickable(&self, lp: &crate::game::server_side::ServerTurn, id: i32) -> bool {
        let Some(host) = self.server.lan.as_ref() else {
            return false;
        };
        // Player.isPickable: not a spectator.
        if let Some(g) = host.hub.guests.iter().find(|g| g.entity_id == id) {
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            let dead = players.body_view(g.player).expect(NO_RECORD).death.dead;
            return !players.mode_view(g.player).expect(NO_RECORD).spectator() && !dead;
        }
        if self.camera_extra(lp, id).is_some() {
            return true;
        }
        match self.level_entity(lp, id) {
            // Projectile.isPickable: the bound `#redirectable_projectile`
            // (ShulkerBullet's is `true`, AbstractArrow's adds not in the ground).
            Some(Target::Projectile(id)) => live_key(lp, id)
                .and_then(|key| lp.common.lv.bodies.projectiles.get(key))
                .is_some_and(|p| self.projectile_is_pickable(p)),
            Some(Target::Trident(id)) => live_key(lp, id)
                .and_then(|key| lp.common.lv.bodies.tridents.get(key))
                .is_some_and(|t| self.trident_is_pickable(t)),
            Some(Target::Rocket(_)) => self.rocket_is_pickable(),
            // LivingEntity: not removed. ArmorStand: not a marker.
            Some(Target::Mob(_)) => self.camera_state(lp, id).is_some(),
            Some(Target::Stand(s)) => live_key(lp, s)
                .and_then(|key| lp.common.lv.bodies.armor_stands.get(key))
                .is_some_and(|a| !a.marker),
            // BlockAttachedEntity, minecarts, boats, end crystals.
            Some(Target::Frame(_) | Target::Painting(_) | Target::Boat(_) | Target::Cart(_))
            | Some(Target::Crystal(_)) => true,
            // Interaction.
            Some(t @ Target::Other(_)) => self.target_type(lp, t) == "minecraft:interaction",
            _ => false,
        }
    }

    /// `ServerGamePacketListenerImpl.handleSpectatorAction`.
    pub(in crate::game::server_side) fn guest_spectator_action(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        target: Option<i32>,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let g = &host.hub.guests[gi];
        let spectator = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
            .mode_view(g.player)
            .expect(NO_RECORD)
            .spectator();
        if !g.loaded || !spectator {
            return;
        }
        let conn = g.conn;
        let Some(id) = target else {
            return;
        };
        let Some(bounds) = self
            .guest_target_box(lp, gi, id)
            .or_else(|| self.camera_extra(lp, id).map(|e| e.bounds))
        else {
            return;
        };
        let Some((at, _)) = self.camera_state(lp, id) else {
            return;
        };
        let block = at.map(|v| v.floor() as i32);
        if !lp
            .common
            .lv
            .border
            .contains(f64::from(block[0]), f64::from(block[2]))
        {
            return;
        }
        let in_range = self.as_player(lp, conn, |g, lp| {
            g.within_entity_interaction_range(&mut lp.common, &bounds, 3.0)
        });
        if in_range != Some(true) {
            return;
        }
        if self.camera_pickable(lp, id) {
            self.guest_set_camera(lp, gi, Some(id));
        }
    }

    /// `ServerPlayer.setCamera`: the view moves to the new camera, which
    /// the client is told, or back to the player (`None`).
    pub fn guest_set_camera(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        camera: Option<i32>,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let guest = &host.hub.guests[gi];
        let (conn, own, uuid, name) = (guest.conn, guest.entity_id, guest.uuid, guest.name.clone());
        let Some(level) = super::Dim::try_from_id(&guest.dimension)
            .and_then(|dim| crate::game::server_side::levels::LevelId::loaded(lp, self, dim))
        else {
            log::warn!("camera of connection {conn} not changed: its level is not loaded");
            return;
        };
        let previous = self.server.cmds.0.guest_cameras.get(&conn).map(|c| c.id);
        let camera = camera.filter(|id| *id != own);
        if self.server.cmds.0.guest_cameras.get(&conn).map(|c| c.id) == camera {
            return;
        }
        // A target with no state (gone, dead, in another level) is no camera: nothing changes
        // and nobody is told.
        let at = match camera {
            Some(id) => match self.camera_state(lp, id) {
                Some((position, _)) => position,
                None => return,
            },
            None => ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
                .body_view(guest.player)
                .expect(NO_RECORD)
                .body
                .position(),
        };
        let body = |g: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
            match camera {
                Some(id) => {
                    g.server
                        .cmds
                        .0
                        .guest_cameras
                        .insert(conn, GuestCamera { id, teleports: 0 });
                }
                None => {
                    g.server.cmds.0.guest_cameras.remove(&conn);
                }
            }
            // ServerPlayer.broadcastToPlayer: a spectator with a camera is shown to nobody.
            let Some(host) = g.server.lan.as_ref() else {
                return;
            };
            let key = host.hub.guests[gi].player;
            ServerPlayers::new(&mut g.server.players, &mut lp.common.pl, &mut lp.pl)
                .body_parts(key)
                .expect(NO_RECORD)
                .presence
                .watching = camera.is_some();
            // setCamera calls teleportTo before sending the camera packet: the player
            // dismounts, keeps its look, and zeroes its velocity in the same live body.
            g.as_player(lp, conn, |game, lp| {
                game.place_player_teleport_in_level(
                    lp,
                    Vec3::new(at[0], at[1], at[2]),
                    None,
                    [false; 3],
                )
            });
            if let Some(host) = g.server.lan.as_mut() {
                let records = crate::game::server_side::players::ServerPlayersRef::new(
                    &g.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                // setCamera moves the tickets at once: to the camera, or back to the player.
                host.hub.release_guest_tickets(gi, None, &records);
                host.hub.send_to(
                    conn,
                    &C::SetCamera(play::SetCamera {
                        camera_id: camera.unwrap_or(own),
                    }),
                );
                let teleports = host.hub.guests[gi].teleport_counter;
                if let Some(c) = g.server.cmds.0.guest_cameras.get_mut(&conn) {
                    c.teleports = teleports;
                }
                if let Some(entity_id) = camera {
                    g.native_player_start_spectating_entity(lp, uuid, &name, entity_id);
                } else if let Some(entity_id) = previous {
                    g.native_player_stop_spectating_entity(lp, uuid, &name, entity_id);
                }
            }
        };
        if let Err(error) = self.run_in_level(lp, level, body) {
            log::error!(
                "could not enter {} for a camera: {error:?}",
                level.key.dim.id()
            );
        }
    }

    /// Apply `/spectate` camera requests queued by commands and prune disconnected guests.
    pub(in crate::game::server_side) fn apply_guest_camera_requests(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        for (conn, id) in std::mem::take(&mut self.server.cmds.0.camera_requests) {
            if let Some(gi) = self
                .server
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().position(|g| g.conn == conn))
            {
                self.guest_set_camera(lp, gi, id);
            }
        }
        if let Some(host) = self.server.lan.as_ref() {
            self.server
                .cmds
                .0
                .guest_cameras
                .retain(|conn, _| host.hub.guests.connection_index(*conn).is_some());
        }
    }

    /// The camera part of `ServerPlayer.tick` for one guest `conn`.
    pub(in crate::game::server_side) fn tick_guest_camera_one(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(camera) = self.server.cmds.0.guest_cameras.get(&conn).copied() else {
            return;
        };
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let Some(gi) = host.hub.guests.connection_index(conn) else {
            self.server.cmds.0.guest_cameras.remove(&conn);
            return;
        };
        let g = &host.hub.guests[gi];
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let sneaking = players
            .body_view(g.player)
            .expect(NO_RECORD)
            .presence
            .sneaking;
        let spectator = players.mode_view(g.player).expect(NO_RECORD).spectator();
        let state = self.camera_state(lp, camera.id);
        if camera_ends(
            state.is_some(),
            sneaking,
            spectator,
            g.teleport_counter != camera.teleports,
        ) {
            self.guest_set_camera(lp, gi, None);
        } else if let Some((at, [yaw, pitch])) = state {
            // absSnapTo; the level's chunk source follows the player.
            let Some(host) = self.server.lan.as_ref() else {
                return;
            };
            let key = host.hub.guests[gi].player;
            let mut players =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            let mut body = players.body_parts(key).expect(NO_RECORD);
            body.body.set_position(at);
            (*body.yaw, *body.pitch) = (yaw, pitch);
            if let Some(host) = self.server.lan.as_mut() {
                let records = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
                host.hub.release_guest_tickets(gi, None, &records);
            }
        }
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
