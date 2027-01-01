use super::*;
use crate::game::server_side::players::ServerPlayersRef;
use sunrise_gameplay_common::game::GameGameExt3 as _;
use sunrise_sim::store::key::EntityKey;

impl crate::game::ServerGame<'_> {
    /// `Player.aiStep` touching arrows in the guest's box grown by (1, 0.5, 1): `AbstractArrow.playerTouch`.
    pub fn guest_arrows(&mut self, lp: &mut crate::game::server_side::ServerTurn, gi: usize) {
        use sunrise_sim::entities::arrows::Touch;
        let Some(conn) = self
            .server
            .lan
            .as_ref()
            .map(|host| host.hub.guests[gi].conn)
        else {
            return;
        };
        let Some((id, at, creative, unable, dims, player, name)) =
            self.command_guest_read(lp, conn).map(|g| {
                (
                    g.entity_id,
                    g.position(),
                    g.creative(),
                    g.spectator() || g.body.death.dead || g.body.body.health() <= 0.0,
                    g.dimensions(),
                    g.uuid,
                    g.name.clone(),
                )
            })
        else {
            return;
        };
        if unable || lp.common.lv.bodies.projectiles.is_empty() {
            return;
        }
        let w = f64::from(dims.width) / 2.0;
        let reach = Aabb::new(
            Vec3::new(at[0] - w, at[1], at[2] - w),
            Vec3::new(at[0] + w, at[1] + f64::from(dims.height), at[2] + w),
        )
        .inflate(Vec3::new(1.0, 0.5, 1.0));
        let lv = &lp.common.lv;
        let touching: Vec<(EntityKey, u32)> = lv
            .bodies
            .projectiles
            .iter()
            .filter(|(_, shot)| shot.arrow.as_ref().is_some_and(|a| !a.removed))
            .filter_map(|(key, _)| {
                let base = lv.store.base(key)?;
                let p = base.position();
                let bounds = Aabb::new(
                    Vec3::new(p.x - 0.25, p.y, p.z - 0.25),
                    Vec3::new(p.x + 0.25, p.y + 0.5, p.z + 0.25),
                );
                bounds.intersects(reach).then_some((key, base.id.get()))
            })
            .collect();
        let mut picked = Vec::new();
        for (key, shot_id) in touching {
            let Some((touch, item)) = lp
                .common
                .lv
                .bodies
                .projectiles
                .get(key)
                .and_then(|shot| shot.arrow.as_ref())
                .filter(|a| !a.removed)
                .map(|a| (a.player_touch(creative), a.pickup_item.item.clone()))
            else {
                continue;
            };
            let taken = match touch {
                Touch::Ignore => false,
                Touch::Take => true,
                // Inventory.add: a creative player takes what does not fit.
                Touch::Give(stack) => {
                    self.as_player(lp, conn, |g, lp| g.add_stack_to_inventory(lp, stack))
                        .flatten()
                        .is_none()
                        || creative
                }
            };
            if taken {
                self.remove_projectile(lp, shot_id);
                picked.push((shot_id, item));
            }
        }
        for (shot_id, item) in picked {
            self.native_player_pickup_arrow(lp, player, &name, shot_id, &item);
            if let Some(host) = self.server.lan.as_ref() {
                let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
                host.hub
                    .take_item(lp.lv.hub_level(), shot_id as i32, id, 1, at, &players);
            }
        }
    }
    /// `Player.tick`'s takeXpDelay and `Player.aiStep`'s touch of experience orbs.
    pub fn guest_orbs(&mut self, lp: &mut crate::game::server_side::ServerTurn, gi: usize) {
        let Some(conn) = self
            .server
            .lan
            .as_ref()
            .map(|host| host.hub.guests[gi].conn)
        else {
            return;
        };
        let Some(g) = self.command_guest_read(lp, conn) else {
            return;
        };
        let own = g.bounds();
        let vehicle = self.server_player_vehicle_id(lp, g.row.player);
        let (key, id, at, player, name) = (
            g.row.player,
            g.entity_id,
            g.position(),
            g.uuid,
            g.name.clone(),
        );
        let unable = g.spectator() || g.body.death.dead || g.body.body.health() <= 0.0;
        let Some(play) = self.server.players.get_mut(key) else {
            return;
        };
        let cooldown = if play.server.xp_delay > 0 {
            play.server.xp_delay -= 1;
            Some(play.server.xp_delay)
        } else {
            None
        };
        if let Some(cooldown) = cooldown {
            self.native_player_exp_cooldown_change(lp, player, &name, cooldown);
        }
        let delayed = self
            .server
            .players
            .get(key)
            .is_some_and(|play| play.server.xp_delay > 0);
        if unable || delayed {
            return;
        }
        let area = match vehicle.and_then(|v| self.guest_target_box(lp, gi, v as i32)) {
            Some(vehicle) => own.union_bounds(vehicle).inflate(Vec3::new(1.0, 0.0, 1.0)),
            None => own.inflate(Vec3::new(1.0, 0.5, 1.0)),
        };
        let (min, max) = (
            [
                area.min_position().x,
                area.min_position().y,
                area.min_position().z,
            ],
            [
                area.max_position().x,
                area.max_position().y,
                area.max_position().z,
            ],
        );
        let lv = &lp.common.lv;
        let touching: Vec<EntityKey> = lv
            .bodies
            .orbs
            .iter()
            .filter_map(|(key, _)| {
                let p = lv.store.base(key)?.position();
                (p.x + 0.25 > min[0]
                    && p.x - 0.25 < max[0]
                    && p.y + 0.5 > min[1]
                    && p.y < max[1]
                    && p.z + 0.25 > min[2]
                    && p.z - 0.25 < max[2])
                    .then_some(key)
            })
            .collect();
        if touching.is_empty() {
            return;
        }
        let pick = lp
            .common
            .lv
            .world
            .random
            .get_mut()
            .next_int_bound(touching.len() as i32)
            .unwrap_or(0) as usize;
        self.guest_take_orb(lp, conn, id, at, player, &name, touching[pick]);
    }

    /// `ExperienceOrb.playerTouch` for guest `conn` and `orb`; false when a mod vetoed or removed the orb.
    pub(in crate::game) fn guest_take_orb(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        id: i32,
        at: [f64; 3],
        player: u128,
        name: &str,
        orb: EntityKey,
    ) -> bool {
        // A merged orb gives its value once per count and goes at zero.
        let Some(orb_id) = lp.common.lv.store.base(orb).map(|base| base.id.get()) else {
            return false;
        };
        // Swapping the guest in costs: only when a mod hears the pickup.
        let listened = (self.server.serving.is_some() || self.common.options.dedicated.is_some())
            && mod_api::__private::listened(mod_api::HookId::PickupXp);
        if listened && let Some(epoch) = self.common.native_lifecycle.epoch() {
            let orb = mod_api::ExperienceOrbRef::new(mod_api::EntityRef::new(
                epoch,
                mod_api::EntityId::new(orb_id).expect("a live orb has a wire id"),
                mod_api::Incarnation::ENTITY,
            ));
            let mut canceled = false;
            let dimension = lp.common.lv.dim().id();
            let called = self.as_player_here(lp, conn, |game, lp| {
                let player = game.native_acting_id(lp);
                game.native_pickup_xp(lp, player, dimension, orb, &mut canceled);
            });
            if called.is_none() || canceled {
                return false;
            }
        }
        // Callbacks can discard (mark) or kill (remove row), so check both slot and marks.
        let live = |game: &Self, lp: &crate::game::server_side::ServerTurn| {
            !game.server.held_out.contains(&orb_id)
                && lp.common.lv.bodies.orbs.get(orb).is_some()
                && game.resident_source_target_visible(
                    lp,
                    lp.common.lv.dim().key(),
                    crate::game::commands::Target::Orb(orb_id),
                )
        };
        if !live(self, lp) {
            return false;
        }
        let lv = &lp.common.lv;
        let (Some(orb_value), Some(orb_pos)) = (
            lv.bodies.orbs.get(orb).map(|o| o.value),
            lv.store.base(orb).map(|base| base.position()),
        ) else {
            return false;
        };
        // ExperienceOrb.playerTouch: delay, take, repair/award positive value,
        // then decrement count and discard at zero.
        if self.server.players.actor_conn() == Some(conn) {
            // In the guest's own turn its `takeXpDelay` is in place; the turn's end saves it.
            lp.pl.xp_delay = 2;
        } else if let Some(host) = self.server.lan.as_ref()
            && let Some(play) = self.server.players.by_conn_mut(host, conn)
        {
            play.server.xp_delay = 2;
        }
        self.native_player_exp_cooldown_change(lp, player, name, 2);
        if !live(self, lp) {
            return false;
        }
        if let Some(host) = self.server.lan.as_ref() {
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            host.hub
                .take_item(lp.lv.hub_level(), orb_id as i32, id, 1, at, &players);
        }
        let mut random = sunrise_level::random_source::create();
        let pitch = (random.next_float() - random.next_float()) * 0.35 + 0.9;
        self.server_play_sound(
            "minecraft:entity.experience_orb.pickup",
            [orb_pos.x, orb_pos.y, orb_pos.z],
            0.1,
            pitch,
        );
        self.as_player_here(lp, conn, |game, lp| {
            let rest = game.mending(lp, orb_value);
            if rest > 0 {
                game.give_experience_points(lp, rest);
            }
        });
        if !live(self, lp) {
            return false;
        }
        match lp.common.lv.bodies.orbs.get(orb).map(|o| o.count) {
            Some(count) if count > 1 => {
                if let Some(o) = lp.common.lv.bodies.orbs.get_mut(orb) {
                    o.count -= 1;
                }
            }
            Some(_) => {
                self.remove_orb(lp, orb);
            }
            None => {}
        }
        true
    }
    /// Dropped items touching a guest go into their inventory
    /// (`ItemEntity.playerTouch`, then `ServerPlayer.onItemPickup`).
    pub fn guest_pickups(&mut self, lp: &mut crate::game::server_side::ServerTurn, gi: usize) {
        let Some(conn) = self
            .server
            .lan
            .as_ref()
            .map(|host| host.hub.guests[gi].conn)
        else {
            return;
        };
        let Some((mode, position, id, uuid)) = self.command_guest_read(lp, conn).map(|g| {
            (
                g.game_mode(),
                g.position(),
                g.entity_id,
                sunrise_sim::lan::playerdata::uuid_ints(g.uuid),
            )
        }) else {
            return;
        };
        if mode == SPECTATOR || lp.common.lv.bodies.items.is_empty() {
            return;
        }
        let listens = mod_api::__private::listened(mod_api::HookId::ItemPickedUp);
        let lv = &lp.common.lv;
        let near: Vec<u32> = lv
            .bodies
            .items
            .iter()
            .filter_map(|(key, d)| {
                let base = lv.store.base(key)?;
                let p = base.position();
                ((p.x - position[0]).abs() < 1.5
                    && (p.z - position[2]).abs() < 1.5
                    && p.y > position[1] - 0.6
                    && p.y < position[1] + 2.4
                    && (listens
                        || Self::pickup_decision(
                            d.pickup_delay,
                            d.target,
                            uuid,
                            mod_api::TriState::Default,
                        )))
                .then_some(base.id.get())
            })
            .collect();
        if near.is_empty() {
            return;
        }
        let mut taken = Vec::new();
        for item_id in near.into_iter().rev() {
            self.native_guest_pickup(lp, conn, item_id, uuid, &mut taken);
        }
        // Entity.take: the clients play the pickup sound themselves
        // (handleTakeItemEntity).
        if let Some(host) = self.server.lan.as_ref() {
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            let level = lp.lv.hub_level();
            for (item, count) in taken {
                host.hub
                    .take_item(level, item as i32, id, count as i32, position, &players);
            }
        }
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
