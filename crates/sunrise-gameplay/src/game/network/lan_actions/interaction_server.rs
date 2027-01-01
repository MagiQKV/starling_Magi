use super::*;
use crate::game::server_side::acting_state::entity_key_of;
use crate::game::server_side::lan_crafting::NO_RECORD;
use crate::game::server_side::levels::LevelId;
use crate::game::server_side::players::{ServerPlayers, ServerPlayersRef};
use crate::game::state_seam::{ActorInLevel, LevelView, PlayerId, active_views};
use sunrise_core::jmath;
use sunrise_gameplay_common::game::entity::Entity as _;
use sunrise_level::world::World;
use sunrise_sim::lan::{GuestRead, PlayerBodies as _, PlayerRecords};

/// Whether the clicked block's column is resident (and lit while streaming is live), so using it never loads a column on the tick.
fn click_column_ready(world: &World, streaming_active: bool, hit: &Hit) -> bool {
    let column = (hit.pos[0] >> 4, hit.pos[2] >> 4);
    world
        .chunks
        .get(&column)
        .is_some_and(|chunk| !streaming_active || chunk.lit)
}

fn snap_use_item_rotation(yaw: &mut f32, pitch: &mut f32, target_yaw: f32, target_pitch: f32) {
    let target_yaw = sunrise_gameplay_common::game::remote::wrap_degrees(target_yaw);
    let target_pitch = sunrise_gameplay_common::game::remote::wrap_degrees(target_pitch);
    if target_pitch != *pitch || target_yaw != *yaw {
        let next_yaw = target_yaw % 360.0;
        if next_yaw.is_finite() {
            *yaw = next_yaw;
        }
        if target_pitch.is_finite() {
            let next_pitch = target_pitch.clamp(-90.0, 90.0) % 360.0;
            if next_pitch.is_finite() {
                *pitch = (next_pitch % 360.0).clamp(-90.0, 90.0);
            }
        }
    }
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn guest_drop_carried(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
    ) {
        let carried = self.with_lan_records(lp, |host, players, _, _| {
            let conn = host.hub.guests[gi].conn;
            let mut stacks = host.hub.take_closed_menu_cursors(conn).collect::<Vec<_>>();
            let (to_return, to_drop) = host.hub.take_closed_processing_inputs(conn);
            stacks.extend(to_return);
            stacks.extend(to_drop);
            let key = host.hub.guests[gi].player;
            let mut player = players
                .parts(key)
                .expect("a listed guest row has a reachable player record");
            stacks.extend(player.take_menu_cursors());
            Some((conn, stacks))
        });
        if let Some((conn, carried)) = carried
            && !carried.is_empty()
        {
            self.drop_guest_items_retained(lp, conn, carried);
        }
    }

    pub(in crate::game) fn drop_guest_items(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        stacks: Vec<ItemStack>,
    ) {
        if stacks.is_empty() {
            return;
        }
        let Some(conn) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.get(gi))
            .map(|g| g.conn)
        else {
            return;
        };
        let Some(g) = self.command_guest_read(lp, conn) else {
            return;
        };
        let uuid = g.uuid;
        let at = g.position();
        let eye = [at[0], at[1] + g.eye_height() - f64::from(0.3f32), at[2]];
        let (yaw, pitch) = (g.body.yaw, g.body.pitch);
        let mut r = sunrise_level::random_source::entity(); // the guest's Entity.random
        // Emit toss/join directly without opening a guest turn so listeners may remove guests.
        for stack in stacks {
            let v = sunrise_sim::entities::drop_motion(&mut r, yaw, pitch, false);
            self.push_item_entity(lp, stack, eye, Some(v), 40, None);
            let id = self.server.next_entity;
            if mod_api::__private::listened(mod_api::HookId::ItemToss)
                && let Some(item) = self.native_item_handle(id)
            {
                let mut canceled = false;
                self.common.native_lifecycle.held_joins.push(id);
                self.native_item_toss(lp, uuid, item, &mut canceled);
                self.common.native_lifecycle.held_joins.pop();
                if canceled {
                    if let Some(key) =
                        entity_key_of(lp, id).filter(|&key| lp.common.lv.bodies.items.contains(key))
                    {
                        self.remove_dropped(lp, key);
                    }
                    self.forget_entity(lp, id);
                    self.native_joins_flush(lp, false, 0);
                    continue;
                }
            }
            let _ = self.join_item_entity(lp, id, eye);
        }
    }

    /// Server-side box and interaction origin of a non-mob object or general row.
    pub(in crate::game) fn server_object_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: i32,
    ) -> Option<([f64; 3], [f64; 3], [f64; 3])> {
        use sunrise_gameplay_common::game::lan_common::corners;
        let at = |v: Vec3| [v.x, v.y, v.z];
        let centre = |p: [i32; 3]| p.map(|v| f64::from(v) + 0.5);
        let key = entity_key_of(lp, u32::try_from(id).ok()?)?;
        let lv = &lp.common.lv;
        let bodies = &lv.bodies;
        let base = lv.store.base(key)?;
        let feet = base.position();
        if let Some(b) = bodies.boats.get(key) {
            let (lo, hi) = corners(b.bounds(base));
            return Some((lo, hi, at(feet)));
        }
        if let Some(c) = bodies.carts.get(key) {
            let (lo, hi) = corners(c.bounds(base));
            return Some((lo, hi, at(feet)));
        }
        if let Some(a) = bodies.armor_stands.get(key) {
            let (lo, hi) = corners(a.bounds(base));
            return Some((lo, hi, at(feet)));
        }
        if bodies.cushions.contains(key) {
            let (lo, hi) = corners(Aabb::new(
                Vec3::new(feet.x - 0.5, feet.y, feet.z - 0.5),
                Vec3::new(feet.x + 0.5, feet.y + 0.25, feet.z + 0.5),
            ));
            return Some((lo, hi, at(feet)));
        }
        if let Some(f) = bodies.item_frames.get(key) {
            let (lo, hi) = f.bounds();
            return Some((lo, hi, centre(f.pos)));
        }
        if let Some(p) = bodies.paintings.get(key) {
            let (lo, hi) = p.bounds();
            return Some((lo, hi, centre(p.pos)));
        }
        if let Some(t) = bodies.tnts.get(key) {
            let (lo, hi) = corners(t.bounds(base));
            return Some((lo, hi, at(feet)));
        }
        if let Some(f) = bodies.falling.get(key) {
            let (lo, hi) = corners(f.bounds(base));
            return Some((lo, hi, at(feet)));
        }
        let row = bodies.general.get(key)?;
        let (lo, hi) = corners(sunrise_gameplay_common::game::entity::Entity::bounds(
            row, base,
        ));
        Some((lo, hi, at(feet)))
    }

    /// Whether a block outline occludes the straight line from `eye` to `point`.
    pub(in crate::game::server_side) fn block_between(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        eye: [f64; 3],
        point: [f64; 3],
    ) -> bool {
        let d = [point[0] - eye[0], point[1] - eye[1], point[2] - eye[2]];
        let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if dist < 1e-9 {
            return false;
        }
        let dir = [d[0] / dist, d[1] / dist, d[2] / dist];
        self.clip_ray(lp, eye, dir, dist).is_some_and(|h| {
            let hd = [
                h.point[0] - eye[0],
                h.point[1] - eye[1],
                h.point[2] - eye[2],
            ];
            let hit_dist = (hd[0] * hd[0] + hd[1] * hd[1] + hd[2] * hd[2]).sqrt();
            hit_dist < dist - 1e-6
        })
    }
    /// `ServerGamePacketListenerImpl.handleAttack` for guest `conn` (at `gi`) hitting
    /// entity `id`: the border and the attack range, the native mods' `attack_entity`, then
    /// `Player.attack` for a player, a mob or another entity, and the deflection of a fireball,
    /// a wind charge or a shulker bullet. True when the blow landed. A fake player's
    /// `PlayerRef::perform_action` runs it as the packet does.
    pub fn guest_attack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        gi: usize,
        id: i32,
    ) -> Result<bool, ActionRefused> {
        let Some(host) = self.server.lan.as_ref() else {
            return Err(ActionRefused::Stale);
        };
        let spectator = {
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            sunrise_sim::lan::PlayerRecords::mode_view(&players, host.hub.guests[gi].player)
                .expect(NO_RECORD)
                .spectator()
        };
        if spectator {
            return Ok(false);
        }
        // handleAttack: a target inside the world border, then
        // `isWithinAttackRange(mainHandItem, box, 3.0)` before anything else, players,
        // mobs, objects and fireballs alike.
        if let Some(target) = self.guest_target_box(lp, gi, id) {
            if !self.inside_border(lp, &target) {
                return Err(ActionRefused::Protected);
            }
            if self.as_player_at(lp, gi, conn, |g, lp| {
                g.within_attack_range(&mut lp.common, &target)
            }) != Ok(true)
            {
                return Err(ActionRefused::OutOfReach);
            }
        }
        if self.guest_attack_stops(lp, gi, id) {
            return Ok(false);
        }
        Ok(self.guest_player_attack(lp, conn, gi, id, true)? == Struck::Landed)
    }

    pub(in crate::game) fn guest_player_attack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        gi: usize,
        id: i32,
        packet: bool,
    ) -> Result<Struck, ActionRefused> {
        // Native mods, where Player.attack starts: the global `attack_entity`,
        // then the held item's `on_left_click_entity` Part. A canceled blow
        // does nothing (game/native_hooks.rs).
        let Some(host) = self.server.lan.as_ref() else {
            return Err(ActionRefused::Stale);
        };
        let level = lp.lv.hub_level();
        let aimed = if let Some(other) = host
            .hub
            .guests
            .iter()
            .find(|g| g.entity_id == id && g.conn != conn && host.hub.here(level, g))
            .map(|g| g.conn)
        {
            self.command_guest_read(lp, other)
                .map(|g| ("minecraft:player".to_owned(), g.position()))
        } else {
            // The mod hooks hear no natural fence knot (#13036).
            self.level_entity(lp, id)
                .filter(|t| !matches!(t, crate::game::commands::Target::Knot(_)))
                .map(|t| {
                    (
                        self.target_type(lp, t),
                        self.target_position(lp, t).unwrap_or_default(),
                    )
                })
        };
        if let Some((kind, at)) = aimed
            && self.as_player_at(lp, gi, conn, |g, lp| {
                let mut canceled = false;
                g.native_attack_entity(lp, id, &kind, at, &mut canceled);
                canceled || g.native_left_click_entity_event(lp, id, &kind)
            }) == Ok(true)
        {
            return Ok(Struck::Stopped);
        }
        if self.cannot_attack(lp, id) {
            return Ok(Struck::Stopped);
        }
        if let Some(victim) = self.pvp_victim(lp, conn, id) {
            let Ok(Some(strike)) =
                self.as_player_at(lp, gi, conn, |g, lp| g.pvp_strike(lp, id as u32))
            else {
                return Ok(Struck::Stopped);
            };
            let Some(stops_sprint) = self.pvp_land(lp, victim, &strike) else {
                return Ok(Struck::Spent);
            };
            let on_ground = self.pvp_victim_on_ground(victim);
            let sent = self
                .as_player_at(lp, gi, conn, |g, lp| {
                    g.remember_player_target(lp, Some(id as u32));
                    g.pvp_hit_after(lp, id as u32, on_ground, stops_sprint, &strike)
                })
                .ok()
                .flatten();
            self.send_guest_motion(conn, sent);
            return Ok(Struck::Landed);
        }
        // A projectile in `#redirectable_projectile`: turned along the guest's
        // own view (ServerGamePacketListenerImpl.handleInteract, then
        // Player.attack's `deflectProjectile`, tried before any damage). A
        // shulker bullet outside the tag is hurt instead.
        let wire = u32::try_from(id).ok();
        let target = wire.and_then(|id| entity_key_of(lp, id));
        if let Some(shot) = target.filter(|&key| {
            lp.common
                .lv
                .bodies
                .projectiles
                .get(key)
                .is_some_and(|p| self.projectile_is_pickable(p))
        }) {
            let deflected = self.as_player_at(lp, gi, conn, |g, lp| {
                if packet && !g.within_interaction_range(lp, shot) {
                    return false;
                }
                let Some(p) = lp.common.lv.bodies.projectiles.get(shot) else {
                    return false;
                };
                if !g.projectile_redirectable(p)
                    && matches!(
                        p.kind,
                        sunrise_sim::projectiles::ProjectileKind::ShulkerBullet { .. }
                    )
                {
                    g.hit_shulker_bullet(lp, shot);
                } else {
                    g.deflect(lp, shot);
                }
                true
            }) == Ok(true);
            return Ok(if deflected {
                Struck::Landed
            } else {
                Struck::Stopped
            });
        }
        if let Some(mob) = target.filter(|&key| {
            let bodies = &lp.common.lv.bodies;
            sunrise_sim::mobs::mob_read(&bodies.mobs, &lp.common.lv.store, key)
                .is_some_and(|m| m.synced.alive())
                && !bodies.dragons.contains(key)
        }) {
            let Some(riding) = self
                .command_guest_read(lp, conn)
                .map(|g| self.server_player_vehicle_id(lp, g.row.player))
            else {
                return Err(ActionRefused::Stale);
            };
            if riding.is_some() && riding == wire {
                return Ok(Struck::Stopped);
            }
            // A mace's smash sets the attacker's velocity and sends it at once, before the
            // Wind Burst's push (MaceItem.hurtEnemy, then the post-attack effects).
            let sent = self
                .as_player_at(lp, gi, conn, |g, lp| {
                    let marked = lp
                        .common
                        .pl
                        .player
                        .as_mut()
                        .is_some_and(|p| p.health.take_sync_velocity());
                    g.attack_mob(lp, mob);
                    g.swing_arm(lp);
                    let p = lp.common.pl.player.as_mut()?;
                    let sent = p.health.take_sync_velocity();
                    if marked {
                        p.health
                            .request_sync(sunrise_sim::store::entity_store::SyncBits::VELOCITY);
                    }
                    sent.then_some(p.velocity)
                })
                .ok()
                .flatten();
            self.send_guest_motion(conn, sent);
            // The mob now answers to this guest (game/network/lan_mobs.rs).
            if let Ok(id) = u32::try_from(id)
                && let Some(selected) = self
                    .server
                    .lan
                    .as_ref()
                    .filter(|host| host.hub.guests[gi].participates_in_player_simulation())
                    .and_then(|host| host.hub.conn_incarnation(conn))
                && let Some(key) =
                    sunrise_gameplay_common::game::resident_memory::resolve_entity_key(
                        &lp.common.lv.store,
                        id,
                    )
            {
                self.edit_living(lp, key, |c| c.selected = Some(selected));
            }
            return Ok(Struck::Landed);
        }
        let Some((old_yaw, old_pitch)) = self
            .command_guest_read(lp, conn)
            .map(|g| (g.body.yaw, g.body.pitch))
        else {
            return Err(ActionRefused::Stale);
        };
        let bodies = &lp.common.lv.bodies;
        let boat = target.filter(|&key| bodies.boats.contains(key));
        let tnt = target.filter(|&key| bodies.tnts.contains(key)).and(wire);
        let general = match target.and_then(|key| bodies.general.get(key)) {
            Some(row) => {
                let catalog = sunrise_gameplay_common::game::general::general_type_catalog();
                if !catalog.pickable(row.type_slot) {
                    return Ok(Struck::Stopped);
                }
                wire.map(|id| (id, catalog.key(row.type_slot)))
            }
            None => None,
        };
        // A packet names its target already. Boats, primed TNT and general rows use that target
        // with the attacker's actual aim instead of casting a new ray at its center.
        if boat.is_none()
            && tnt.is_none()
            && general.is_none()
            && self.look_at_entity(lp, gi, id, None).is_none()
        {
            return Err(ActionRefused::InvalidTarget);
        }
        // A mace's smash sets the attacker's velocity and sends it at once, before the
        // Wind Burst's push (MaceItem.hurtEnemy, then the post-attack effects).
        let sent = self
            .as_player_at(lp, gi, conn, |g, lp| {
                let marked = lp
                    .common
                    .pl
                    .player
                    .as_mut()
                    .is_some_and(|p| p.health.take_sync_velocity());
                if let Some(boat) = boat {
                    g.strike_boat(lp, boat);
                    g.swing_arm(lp);
                } else if let Some(tnt_id) = tnt {
                    g.strike_general_row(lp, tnt_id, "minecraft:tnt");
                } else if let Some((id, kind)) = general {
                    g.strike_general_row(lp, id, kind);
                } else {
                    g.attack(lp);
                }
                let p = lp.common.pl.player.as_mut()?;
                let sent = p.health.take_sync_velocity();
                if marked {
                    p.health
                        .request_sync(sunrise_sim::store::entity_store::SyncBits::VELOCITY);
                }
                sent.then_some(p.velocity)
            })
            .ok()
            .flatten();
        self.send_guest_motion(conn, sent);
        if tnt.is_some() || general.is_some() {
            // Primed TNT and plain rows refuse damage, even though the attack spent its charge.
            return Ok(Struck::Spent);
        }
        // The mob now answers to this guest (game/network/lan_mobs.rs).
        let Some((key, selected)) = self.server.lan.as_ref().map(|host| {
            let selected = host.hub.guests[gi]
                .participates_in_player_simulation()
                .then(|| host.hub.conn_incarnation(conn))
                .flatten();
            (host.hub.guests[gi].player, selected)
        }) else {
            return Err(ActionRefused::Stale);
        };
        if let Some(selected) = selected
            && let Ok(id) = u32::try_from(id)
            && let Some(mob_key) =
                sunrise_gameplay_common::game::resident_memory::resolve_entity_key(
                    &lp.common.lv.store,
                    id,
                )
        {
            self.edit_living(lp, mob_key, |c| c.selected = Some(selected));
        }
        let mut players =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        if let Some(body) = players.body_parts(key) {
            *body.yaw = old_yaw;
            *body.pitch = old_pitch;
        }
        Ok(Struck::Landed)
    }
    /// `ServerGamePacketListenerImpl.handleInteract`'s entity use for a guest or the persistent fake: the border and
    /// interaction range, then that entity and hand only, never an air-use fallback.
    pub fn guest_interact(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        gi: usize,
        id: i32,
        hand: Hand,
        location: [f64; 3],
    ) -> Result<bool, ActionRefused> {
        if let Some(target) = self.guest_target_box(lp, gi, id) {
            if !self.inside_border(lp, &target) {
                return Err(ActionRefused::Protected);
            }
            if self.as_player_at(lp, gi, conn, |g, lp| {
                g.within_entity_interaction_range(&mut lp.common, &target, 3.0)
            }) != Ok(true)
            {
                return Err(ActionRefused::OutOfReach);
            }
        } else {
            return Err(ActionRefused::InvalidTarget);
        }
        // LeashFenceKnotEntity.interact: a knot has no entity here, only its fence.
        if let Some(knot) = self.knot_at_id(lp, id) {
            let used = self
                .as_player_at(lp, gi, conn, |g, lp| {
                    let swings = lp.common.pl.swings_started;
                    let consumed = g.with_hand(lp, hand, |g, lp| g.use_knot(lp, knot, true));
                    reset_use_attack_strength(
                        &mut lp.pl.attack_ticks,
                        swings,
                        lp.common.pl.swings_started,
                    );
                    (lp.common.pl.swings_started != swings, consumed)
                })
                .ok();
            self.lan_swing_back(conn, used.map(|u| u.0));
            return Ok(used.is_some_and(|u| u.1));
        }
        let guest = self
            .command_guest_read(lp, conn)
            .ok_or(ActionRefused::Stale)?;
        let before = self.server_player_vehicle_id(lp, guest.row.player);
        let host = self.server.lan.as_ref().ok_or(ActionRefused::Stale)?;
        // Packet interactions aim the server's ray at the clicked entity. A fake already
        // supplies its own viewpoint; its explicit target must not change that rotation.
        if !host.hub.guests[gi].is_fake()
            && self.look_at_entity(lp, gi, id, Some(location)).is_none()
        {
            return Ok(false);
        }
        let target = InteractTarget { id, location };
        let used = self
            .as_player_at(lp, gi, conn, |g, lp| {
                let saved = g.server.guest_use;
                let failed = std::mem::replace(&mut g.server.use_failed, false);
                g.server.guest_use = Some(GuestUse::Entity(hand, target));
                let swings = lp.common.pl.swings_started;
                let predicted = g.server.predicted_swings;
                let consumed = matches!(g.use_item(lp), Ok(Some(_))) && !g.server.use_failed;
                g.server.guest_use = saved;
                g.server.use_failed = failed;
                reset_use_attack_strength(
                    &mut lp.pl.attack_ticks,
                    swings,
                    lp.common.pl.swings_started,
                );
                let server_swung =
                    lp.common.pl.swings_started != swings && g.server.predicted_swings == predicted;
                (server_swung, consumed)
            })
            .ok();
        self.lan_swing_back(conn, used.map(|u| u.0));
        self.guest_boarded(lp, conn, before);
        Ok(used.is_some_and(|u| u.1))
    }
    /// `ServerGamePacketListenerImpl.handlePlayerAction` for STAB: the spear in
    /// the guest's main hand jabs once its charge allows it (with five ticks
    /// of tolerance). The guest's client is sent the dash Lunge gave them.
    pub(in crate::game::server_side) fn guest_jab(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(g) = self.command_guest_read(lp, conn) else {
            return;
        };
        let at = g.position();
        let players = self.stab_players_for(lp, conn);
        let sound = self
            .guest_hit_by(lp, conn, |g, lp| {
                if g.cannot_attack_with_item(lp, lp.pl.attack_ticks, 5) {
                    None
                } else {
                    let outer = std::mem::replace(&mut g.server.stab_players, players);
                    let sound = g.jab(lp);
                    g.server.stab_players = outer;
                    sound
                }
            })
            .flatten();
        self.land_player_stabs(lp);
        // PiercingWeapon.makeSound: `playSound(causer, ...)`, so the guest's
        // own client plays it.
        if let Some(name) = sound {
            self.send_level_sound(lp, LevelSound::new(name, at, 1.0, 1.0), Some(conn));
        }
    }
    pub(in crate::game) fn guest_target_box(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        gi: usize,
        id: i32,
    ) -> Option<Aabb> {
        let host = self.server.lan.as_ref()?;
        let conn = host.hub.guests[gi].conn;
        let level = lp.lv.hub_level();
        if let Some(g) = host
            .hub
            .guests
            .simulation_iter()
            .find(|g| g.entity_id == id && g.conn != conn && host.hub.here(level, g))
        {
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            return Some(GuestRead::of(g, &players).expect(NO_RECORD).bounds());
        }
        let lv = &lp.common.lv;
        let key = u32::try_from(id)
            .ok()
            .filter(|&id| id != 0)
            .and_then(|id| entity_key_of(lp, id));
        if let Some(bounds) = key
            .filter(|&key| lv.bodies.mobs.contains(key))
            .and_then(|key| lv.store.bounds(key))
        {
            return Some(bounds);
        }
        if let Some((lo, hi, _)) = self.server_object_target(lp, id) {
            return Some(Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            ));
        }
        if let Some(b) = self.tracked_special_box(lp, id) {
            return Some(b);
        }
        if let Some(knot) = self.knot_at_id(lp, id) {
            let knot = sunrise_sim::mobs::leash::knot_state(knot);
            let p = knot.position;
            let half = knot.width / 2.0;
            return Some(Aabb::new(
                Vec3::new(p.x - half, p.y, p.z - half),
                Vec3::new(p.x + half, p.y + knot.height, p.z + half),
            ));
        }
        // Projectiles, tridents and firework rockets live in their own columns.
        key.filter(|&key| {
            let bodies = &lv.bodies;
            bodies.projectiles.contains(key)
                || bodies.tridents.contains(key)
                || bodies.rockets.contains(key)
        })
        .and_then(|key| lv.store.bounds(key))
    }
    pub(in crate::game::server_side) fn guest_tick_death(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
    ) {
        let mut players =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let removed = self.server.lan.as_mut().and_then(|host| {
            host.hub.guests.update(gi, |guest| {
                let mut body = players.body_parts(guest.player).expect(NO_RECORD);
                if !guest.tick_death(&mut body) || body.death.death_time != 20 {
                    return None;
                }
                Some((
                    guest.entity_id,
                    body.body.view().position(),
                    body.death.death_canceled,
                    guest.player,
                ))
            })
        });
        if let Some((entity, position, death_canceled, key)) = removed {
            let _ = self.stop_player_riding(lp, key, true);
            self.lan_entity_event(lp, entity, 60, position);
            if !death_canceled {
                self.guest_drop_carried(lp, gi);
            }
        }
    }
    /// `ServerGamePacketListenerImpl.handleUseItem` for guest `conn` (at `gi`) using the item in
    /// `hand`, after the packet's sequence is acknowledged: a non-empty, enabled stack permits
    /// the packet rotation (`absSnapRotationTo`), then `ServerPlayerGameMode.useItem`.
    /// True when the use consumed (`InteractionResult` a success or a consume). A fake player's
    /// `PlayerRef::perform_action` runs it as the packet does, with no rotation.
    pub(in crate::game::server_side) fn guest_use_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        gi: usize,
        hand: Hand,
        rotation: Option<(f32, f32)>,
    ) -> Result<bool, ActionRefused> {
        let Some(host) = self.server.lan.as_ref() else {
            return Err(ActionRefused::Stale);
        };
        let g = &host.hub.guests[gi];
        let key = g.player;
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let player = players
            .view(key)
            .expect("a listed guest row has a reachable player record");
        let held = if hand == Hand::Off {
            player.items.offhand.as_ref()
        } else {
            player
                .items
                .inventory
                .get(player.selected)
                .and_then(Option::as_ref)
        };
        let Some(held) = held
            .filter(|s| s.count != 0 && s.item.as_ref() != "minecraft:air")
            .cloned()
        else {
            return Ok(false);
        };
        let spectator = sunrise_sim::lan::PlayerRecords::mode_view(&players, key)
            .expect(NO_RECORD)
            .spectator();
        let held = &held;
        if !self
            .common
            .item_features
            .item_enabled(held, self.enabled_feature_ids())
        {
            return Ok(false);
        }
        let spawn_egg = self.is_spawn_egg(held);
        if let Some((yaw, pitch)) = rotation {
            let mut players =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            let body = players.body_parts(key).expect(NO_RECORD);
            snap_use_item_rotation(&mut *body.yaw, &mut *body.pitch, yaw, pitch);
        }
        // ServerPlayerGameMode.useItem returns PASS for spectators, after the turn.
        if spectator {
            return Ok(false);
        }
        // SpawnEggItem.use calls ServerLevel.mayInteract at its own fluid ray's position.
        if spawn_egg {
            let hit = self
                .as_player_at(lp, gi, conn, |g, lp| {
                    g.with_hand(lp, hand, |g, lp| g.spawn_egg_fluid_hit(lp))
                })
                .ok()
                .flatten();
            if hit.is_some_and(|h| self.under_spawn_protection(gi, h.pos)) {
                return Err(ActionRefused::Protected);
            }
        }
        let heard = self.server.pending_sounds.len();
        let used = self
            .as_player_at(lp, gi, conn, |g, lp| {
                // A horn's sound, inline instruments included.
                let horn = g.with_hand(lp, hand, |g, lp| {
                    let held = g.held(&lp.common)?;
                    g.items().instrument(held).map(|i| i.sound)
                });
                let saved = g.server.guest_use;
                g.server.guest_use = Some(GuestUse::Item(hand));
                let swings = lp.common.pl.swings_started;
                let predicted = g.server.predicted_swings;
                let consumed = matches!(g.use_item(lp), Ok(Some(_)));
                g.server.guest_use = saved;
                reset_use_attack_strength(
                    &mut lp.pl.attack_ticks,
                    swings,
                    lp.common.pl.swings_started,
                );
                let server_swung =
                    lp.common.pl.swings_started != swings && g.server.predicted_swings == predicted;
                (server_swung, horn, consumed)
            })
            .ok();
        let (swung, horn, consumed) = match used {
            Some((swung, horn, consumed)) => (Some(swung), horn, consumed),
            None => (None, None, false),
        };
        self.lan_swing_back(conn, swung);
        self.guest_instrument_sound(lp, conn, heard, horn);
        Ok(consumed)
    }
    /// `ServerGamePacketListenerImpl.handleUseItemOn` for guest `conn` (at `gi`) clicking
    /// `hit` with `hand`, after the packet's sequence is acknowledged: reach, the hit's place in
    /// its block, the build height, spawn protection and the border, then
    /// `ServerPlayerGameMode.useItemOn`, and the blocks the client predicted sent back. True
    /// when the use ends the click. An optional receipt reports block and item phases before
    /// their block updates. The packet handler answers refusals. A fake player's
    /// `PlayerRef::perform_action` runs it as the packet does.
    pub fn guest_use_item_on(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        gi: usize,
        hit: Hit,
        hand: Hand,
        receipt: Option<i64>,
    ) -> Result<bool, ActionRefused> {
        use super::super::cauldron_prediction::{UseOnOutcome, use_result};

        let reply = |game: &Self, outcome| {
            if let (Some(receipt), Some(host)) = (receipt, &game.server.lan) {
                host.hub.send_to(conn, &use_result(receipt, outcome));
            }
        };
        let (mut consumed, mut block_fell_through) = (false, false);
        let level = LevelId::loaded(lp, self, lp.common.lv.dim());
        let Some(host) = self.server.lan.as_mut() else {
            return Err(ActionRefused::Stale);
        };
        let actor = host
            .hub
            .guests
            .get(gi)
            .filter(|g| g.conn == conn)
            .map(PlayerId::guest);
        // handleUseItemOn: within reach, then the hit point within
        // a block of the block's centre (logged when it isn't).
        let context = &host.hub.loop_context;
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let guest = &host.hub.guests[gi];
        let body = players.body_view(guest.player).expect(NO_RECORD);
        let mode =
            sunrise_sim::lan::PlayerRecords::mode_view(&players, guest.player).expect(NO_RECORD);
        if !guest.within_interaction_range(context, body, mode, hit.pos, 1.0) {
            return Err(ActionRefused::OutOfReach);
        }
        let inside = (0..3).all(|k| (hit.point[k] - f64::from(hit.pos[k]) - 0.5).abs() < 1.0000001);
        if !inside {
            let d = sunrise_core::java_number::double_to_string;
            let at = |k: usize| d(hit.point[k]);
            let line = format!(
                "Rejecting UseItemOnPacket from {}: Location ({}, {}, {}) too far away from hit block BlockPos{{x={}, y={}, z={}}}.",
                host.hub.guests[gi].name,
                at(0),
                at(1),
                at(2),
                hit.pos[0],
                hit.pos[1],
                hit.pos[2]
            );
            self.lan_log_event(sunrise_sim::lan::hub::HostEvent::Warn(line));
            return Err(ActionRefused::OutOfReach);
        }
        let actor = actor
            .zip(level)
            .map(|(player, level)| ActorInLevel { player, level });
        let (spectator, min_y, max_y) =
            if let Some((level, player)) = active_views(lp, self, level, gi) {
                let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
                let spectator =
                    sunrise_sim::lan::PlayerRecords::mode_view(&players, player.guest.player)
                        .expect(NO_RECORD)
                        .spectator();
                let (min, max) = level.build_limits();
                (spectator, min, max)
            } else {
                let (min, max) = LevelView::resume(lp, self, level).build_limits();
                (false, min, max)
            };
        let face = hit.face;
        // handleUseItemOn: above or below the world nothing is used and
        // the player is told the limit (the blocks are not resent);
        // under spawn protection nothing is used or placed; the player
        // is told and the blocks below go back. mayInteract: nothing is
        // used on a block outside the world border either.
        if hit.pos[1] > max_y {
            self.build_limit_message(conn, true, max_y);
            return Err(ActionRefused::Protected);
        }
        if hit.pos[1] < min_y {
            self.build_limit_message(conn, false, min_y);
            return Err(ActionRefused::Protected);
        }
        let mut refused = None;
        let awaiting_position = self.server.lan.as_ref().is_some_and(|host| {
            let guest = &host.hub.guests[gi];
            !guest.is_fake()
                && (guest.awaiting_teleport.is_some() || guest.landing || self.on_server_trip(conn))
        });
        let column_ready = {
            let view = actor.map_or_else(
                || LevelView::resume(lp, self, level),
                |actor| actor.resume_level(lp, self),
            );
            click_column_ready(view.world(), view.streaming_active(), &hit)
        };
        let in_border = LevelView::resume(lp, self, level)
            .contains(f64::from(hit.pos[0]), f64::from(hit.pos[2]));
        if self.under_spawn_protection(gi, hit.pos) {
            self.spawn_protection_message(conn, hit.pos);
            refused = Some(ActionRefused::Protected);
        } else if awaiting_position {
            // awaitingPositionFromClient != null takes vanilla's mayInteract refusal.
            self.build_limit_message(conn, true, max_y);
            refused = Some(ActionRefused::Protected);
        } else if in_border && !column_ready {
            // A column still loading or unlit refuses here, not a generation on the tick.
            refused = Some(ActionRefused::Protected);
        } else if in_border {
            if spectator && self.spectator_use_portal(lp, conn, gi, hit.pos) {
                reply(self, UseOnOutcome::default());
                return Ok(true);
            }
            let logged = lp.common.lv.world.block_log.as_ref().map_or(0, Vec::len);
            let heard = self.server.pending_sounds.len();
            let action = |g: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
                let attempt = g.was_block_placement_attempt(lp, hand);
                let saved = (g.server.forced_hit, g.server.guest_use);
                g.server.forced_hit = Some(hit);
                g.server.guest_use = Some(GuestUse::on_block(hand));
                let swings = lp.common.pl.swings_started;
                let predicted = g.server.predicted_swings;
                let result = g.with_block_use_original(lp, hand, |g, lp| {
                    let result = g.use_item(lp);
                    if matches!(result, Ok(Some(_))) && !g.server.use_failed {
                        g.finish_block_use(lp, hit.pos, hand);
                    }
                    result
                });
                let fell_through = matches!(
                    g.server.guest_use,
                    Some(GuestUse::OnBlock {
                        block_fell_through: true,
                        ..
                    })
                );
                (g.server.forced_hit, g.server.guest_use) = saved;
                reset_use_attack_strength(
                    &mut lp.pl.attack_ticks,
                    swings,
                    lp.common.pl.swings_started,
                );
                (
                    lp.common.pl.swings_started != swings && g.server.predicted_swings == predicted,
                    result.map(|used| used.is_some()),
                    attempt,
                    fell_through,
                )
            };
            let used = match actor {
                Some(actor) => actor.with_guest(lp, self, gi, conn, action),
                None => self.as_player_at(lp, gi, conn, action),
            };
            let (swung, result, attempt, fell_through) = used.map_err(|_| ActionRefused::Stale)?;
            block_fell_through = fell_through;
            self.lan_swing_back(conn, Some(swung));
            #[cfg(test)]
            crate::game::state_seam::tests::record_pending_placement_sounds(self, conn, heard);
            self.guest_use_sounds(lp, conn, logged, heard);
            // A placement that did nothing at the top or bottom of the
            // world says why. Vanilla asks twice for the top (once
            // before the swing, once in the check that also has the
            // bottom), so a player there is told twice.
            consumed = match result {
                Ok(consumed) => consumed,
                Err(error) => {
                    log::warn!("block interaction for guest {conn} refused: {error:#}");
                    refused = Some(ActionRefused::InvalidTarget);
                    false
                }
            };
            if !consumed && attempt && refused.is_none() {
                if face == [0, 1, 0] && hit.pos[1] >= max_y {
                    self.build_limit_message(conn, true, max_y);
                    self.build_limit_message(conn, true, max_y);
                } else if face == [0, -1, 0] && hit.pos[1] <= min_y {
                    self.build_limit_message(conn, false, min_y);
                }
            }
        } else {
            self.build_limit_message(conn, true, max_y);
            refused = Some(ActionRefused::Protected);
        }
        // Let a waiting client run the item prediction while it still sees the
        // pre-use blocks, under the same sequence that will settle the changes.
        if refused.is_none() {
            reply(
                self,
                UseOnOutcome {
                    block_fell_through,
                    passed: !spectator && !consumed,
                },
            );
        }
        // The client predicted a result: correct it with what really is.
        let level = actor.map_or_else(
            || LevelView::resume(lp, self, level),
            |actor| actor.resume_level(lp, self),
        );
        let Some(host) = self.server.lan.as_ref() else {
            return refused.map_or(Ok(consumed), Err);
        };
        for pos in [hit.pos, hit.beside()] {
            host.hub.send_authoritative_block(conn, level.world(), pos);
        }
        refused.map_or(Ok(consumed), Err)
    }
    /// `Level.getEntityOrPart(id).getBoundingBox()` for a guest's attack or
    /// interaction: the host, another player, a mob, a vehicle or object, a
    /// dragon part or crystal, a projectile. None for an id the level doesn't
    /// have (the handlers then find nothing either).
    /// `WorldBorder.isWithinBounds(target.blockPosition())` for an entity of this box:
    /// the block its feet are in (the box's bottom centre).
    pub(in crate::game::server_side) fn inside_border(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: &Aabb,
    ) -> bool {
        let feet = target.bottom_center();
        lp.common.lv.border.contains(feet.x.floor(), feet.z.floor())
    }
    /// The fence of the knot whose entity id is `id` (`lan_assign_ids`).
    pub(in crate::game::server_side) fn knot_at_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: i32,
    ) -> Option<[i32; 3]> {
        let key = entity_key_of(lp, u32::try_from(id).ok()?)?;
        lp.common.lv.bodies.knots.get(key).map(|knot| knot.fence)
    }
    /// Aim the swapped-in player at an entity; returns where it aims and the
    /// eye. A boat, minecart, armor stand, item frame or painting is aimed at
    /// the point the client hit (the interact packet's location) when that
    /// is on it, else at its centre.
    pub(in crate::game::server_side) fn look_at_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        id: i32,
        location: Option<[f64; 3]>,
    ) -> Option<([f64; 3], [f64; 3])> {
        let eye = {
            let conn = self.server.lan.as_ref()?.hub.guests[gi].conn;
            let g = self.command_guest_read(lp, conn)?;
            let [x, y, z] = g.position();
            [x, y + g.eye_height(), z]
        };
        let object = || {
            let (lo, hi, origin) = self.server_object_target(lp, id)?;
            let middle = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
            let Some(l) = location else {
                // A boat's mobs sit over its middle: aim low at its near
                // side, so the ray meets the boat before them (the server
                // attacks the entity it is sent).
                let carries = u32::try_from(id).is_ok_and(|v| {
                    entity_key_of(lp, v).is_some_and(|key| lp.common.lv.bodies.boats.contains(key))
                        && !self.boat_mobs(lp, v).is_empty()
                });
                if carries {
                    let near = |k: usize| eye[k].clamp(lo[k] + 0.01, hi[k] - 0.01);
                    return Some([near(0), lo[1] + 0.05, near(2)]);
                }
                return Some(middle);
            };
            let point = [0, 1, 2].map(|k| origin[k] + l[k]);
            // A little inside the box, so the ray from the eye meets it.
            let inside = [0, 1, 2].map(|k| {
                let margin = ((hi[k] - lo[k]) / 2.0).min(0.01);
                point[k].clamp(lo[k] + margin, hi[k] - margin)
            });
            let on = (0..3).all(|k| (point[k] - inside[k]).abs() < 0.1);
            Some(if on { inside } else { middle })
        };
        let mob_box = u32::try_from(id)
            .ok()
            .and_then(|id| entity_key_of(lp, id))
            .filter(|&key| lp.common.lv.bodies.mobs.contains(key))
            .and_then(|key| lp.common.lv.store.bounds(key))
            .map(|b| {
                let (mn, mx) = (b.min_position(), b.max_position());
                ([mn.x, mn.y, mn.z], [mx.x, mx.y, mx.z])
            });
        let centre = match mob_box {
            Some((lo, hi)) => visible_aim_point(eye, lo, hi, |p| self.block_between(lp, eye, p)),
            None if self.server_object_target(lp, id).is_some() => object()?,
            // A dragon part or an end crystal (game/mobs/dragon.rs).
            None => {
                let b = self.tracked_special_box(lp, id)?;
                let (lo, hi) = (b.min_position(), b.max_position());
                [
                    (lo.x + hi.x) / 2.0,
                    (lo.y + hi.y) / 2.0,
                    (lo.z + hi.z) / 2.0,
                ]
            }
        };
        let d = [centre[0] - eye[0], centre[1] - eye[1], centre[2] - eye[2]];
        let horizontal = (d[0] * d[0] + d[2] * d[2]).sqrt();
        let key = self.server.lan.as_ref()?.hub.guests[gi].player;
        let mut players =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let body = players.body_parts(key)?;
        *body.yaw = jmath::to_degrees(-jmath::atan2(d[0], d[2])) as f32;
        *body.pitch = jmath::to_degrees(-jmath::atan2(d[1], horizontal)) as f32;
        Some((centre, eye))
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::dragon_common::DragonCommonGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::spear::SpearGameExt1 as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum Struck {
    /// It ended before `onAttack`: a mod canceled it, or `cannotAttack`.
    Stopped,
    /// It spent the attack, but nothing took the blow.
    Spent,
    /// The blow landed.
    Landed,
}

use sunrise_gameplay_common::game::tables::GameItems as _;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_item_rotation_matches_vanilla_wrap_and_abs_snap() {
        let (mut yaw, mut pitch) = (15.0_f32, 25.0_f32);
        snap_use_item_rotation(&mut yaw, &mut pitch, 405.0, 120.0);
        assert_eq!((yaw, pitch), (45.0, 90.0));

        // Non-finite yaw preserves previous yaw while still snapping finite pitch.
        snap_use_item_rotation(&mut yaw, &mut pitch, f32::NAN, -120.0);
        assert_eq!((yaw, pitch), (45.0, -90.0));

        // Non-finite pitch preserves previous pitch while still wrapping finite yaw.
        snap_use_item_rotation(&mut yaw, &mut pitch, -540.0, f32::INFINITY);
        assert_eq!((yaw, pitch), (-180.0, -90.0));

        // Both non-finite preserve both previous axes.
        snap_use_item_rotation(&mut yaw, &mut pitch, f32::NEG_INFINITY, f32::NAN);
        assert_eq!((yaw, pitch), (-180.0, -90.0));
    }

    #[test]
    #[ignore = "daily"]
    fn use_item_non_finite_angles_preserve_previous_axis_and_wrap_finite_ones() {
        use crate::game::lan::world_spawn_sync_tests::host_for;
        use mod_api::PlayPacketRequest;
        use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases;
        use sunrise_protocol::{ids::play::serverbound as sb, packets::play::Serverbound};
        use sunrise_sim::mod_packet_builders::encode_play_packet;

        if run_fresh_cases(
            "game::server_side::lan_actions_server::interaction::tests::use_item_non_finite_angles_preserve_previous_axis_and_wrap_finite_ones",
            "SUNRISE_USE_ITEM_ROTATION_CHILD",
            &["rotation"],
        ) {
            return;
        }
        let mut resources = None;
        let mut fixture = crate::game::game_tests::tests::server_game(&mut resources);
        fixture.game_mut().with_turn(|game, lp| {
            let _rx = host_for(game, lp);
            game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.dimension = "minecraft:overworld".into();
            });
            let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
            let body = game.server.players.get_mut(key).unwrap().body_parts();
            (*body.yaw, *body.pitch) = (15.0, 25.0);
            game.server.players.get_mut(key).unwrap().common.inventory[0] =
                Some(ItemStack::new("minecraft:snowball", 4));

            let cases = [
                (1, f32::NAN, 120.0_f32, 15.0_f32, 90.0_f32, 3_u32),
                (2, 405.0_f32, f32::INFINITY, 45.0_f32, 90.0_f32, 2_u32),
                (3, f32::NEG_INFINITY, f32::NAN, 45.0_f32, 90.0_f32, 1_u32),
            ];
            for (sequence, yaw, pitch, want_yaw, want_pitch, want_count) in cases {
                let built = encode_play_packet(&PlayPacketRequest::UseItem {
                    hand: 0,
                    sequence,
                    yaw,
                    pitch,
                })
                .expect("UseItem preserves non-finite float bits on the wire");
                let decoded = Serverbound::decode(sb::USE_ITEM, &built.body).unwrap();
                let before_proj = lp.common.lv.bodies.projectiles.len();
                game.lan_guest_packet(lp, 1, decoded);

                let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
                let record = game.server.players.get(guest.player).unwrap();
                let body = record.body_view();
                assert_eq!(body.yaw, want_yaw, "sequence {sequence}");
                assert_eq!(body.pitch, want_pitch, "sequence {sequence}");
                let held = record.view();
                assert_eq!(
                    held.items.inventory[0].as_ref().map(|s| s.count),
                    Some(want_count),
                    "sequence {sequence} still uses the held snowball"
                );
                assert_eq!(
                    lp.common.lv.bodies.projectiles.len(),
                    before_proj + 1,
                    "sequence {sequence} spawns a snowball"
                );
                let (proj, _) = lp.common.lv.bodies.projectiles.iter().last().unwrap();
                let velocity = lp.common.lv.store.base(proj).unwrap().velocity;
                assert!(
                    velocity.x.is_finite() && velocity.y.is_finite() && velocity.z.is_finite(),
                    "sequence {sequence} projectile velocity stays finite: {velocity:?}"
                );
            }
        });
    }
}
