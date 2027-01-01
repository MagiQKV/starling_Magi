//! Cushions: `CushionItem.useOn` placement on the top face of a block,
//! `Cushion.canBePlacedAt`/`survives`, `Cushion.interact` (sit),
//! `BlockAttachedEntity.hurtServer` (break, dropping the matching colour),
//! `BlockAttachedEntity.tick` and `CushionRenderer`.
//!
//! A cushion is a `BlockAttachedEntity`, not a block: it has no block state,
//! only an entity whose `Pos` is the click point's height. Placement uses
//! outline bounds, collision shapes and suffocation predicates.
use super::paintings::hanging_box;
use super::{Hit, InteractTarget, Keys};
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_gameplay_common::game::commands_common::entity_key_of;
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;
use sunrise_items::items::ItemStack;
use sunrise_sim::cushion::blocks_in;
use sunrise_sim::entities::{Cushion, dye_index};
use sunrise_sim::store::{
    base::RemovalReason,
    classes_generated::{CushionC, EntityC},
    key::EntityKey,
    occupant::ServerOccupant,
    riding::RideRefusal,
    synced::types::{SlotComponent, SlotDyeColor},
};

pub(in crate::game::server_side) fn overlaps(a: Aabb, b: Aabb) -> bool {
    a.intersects(b)
}
use sunrise_gameplay_common::game::{cushions_common::snap_yaw, entity_common::PlacementWorld};

impl crate::game::ServerGame<'_> {
    /// The live cushion wire id `id` names, if any.
    fn cushion_key(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
        let lv = &lp.common.lv;
        entity_key_of(&lv.store, id).filter(|&key| lv.bodies.cushions.contains(key))
    }

    /// Writes the cushion `key`'s colour and custom name into its synced slots.
    pub(in crate::game) fn sync_cushion_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(c) = lp.common.lv.bodies.cushions.get(key) else {
            return;
        };
        let color = SlotDyeColor(i32::from(c.color));
        let name = c.custom_name.clone().map(SlotComponent);
        self.edit_server_with_bodies(lp, |edit, _| {
            let Some(mut synced) = edit.synced(ServerOccupant::Entity(key)) else {
                return;
            };
            if let Some(mut view) = synced.view::<EntityC>() {
                let _ = view.set(EntityC::DATA_CUSTOM_NAME, name);
            }
            if let Some(mut view) = synced.view::<CushionC>() {
                let _ = view.set(CushionC::DATA_COLOR, color);
            }
        });
    }

    /// The cushion under the crosshair, its distance and the hit point.
    pub(in crate::game::server_side) fn cushion_hit(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<(EntityKey, f64, [f64; 3])> {
        let (eye, dir) = self.aim(lp)?;
        let reach: f64 = lp.common.pl.entity_reach;
        let (from, to) = super::pick_ray::pick_ray_segment(eye, dir, reach);
        let mut pick = super::pick_ray::PickAccumulator::new(reach * reach);
        let mut best: Option<(EntityKey, f64, [f64; 3])> = None;
        let lv = &lp.common.lv;
        for (key, _) in lv.bodies.cushions.iter() {
            let Some(base) = lv.store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            let Some(area) = lv.store.bounds(key) else {
                continue;
            };
            if pick.consider_box(lp, self, base.id.get(), from, to, area) {
                let hit = pick.hovered.unwrap();
                best = Some((key, hit.distance_sq.sqrt(), hit.point));
            }
        }
        best
    }

    pub(in crate::game::server_side) fn cushion_survives(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        lp.common.lv.store.bounds(key).is_some_and(|area| {
            sunrise_sim::cushion::survives(
                &PlacementWorld(self, std::marker::PhantomData, lp),
                area,
            )
        })
    }

    /// `Cushion.destroyIfInFire`: a fire-tagged block inside the deflated box.
    pub(in crate::game::server_side) fn cushion_in_fire(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some(area) = lp.common.lv.store.bounds(key) else {
            return false;
        };
        blocks_in(area.next_deflated()).any(|p| {
            let facts = self
                .common
                .res
                .facts()
                .get(lp.common.lv.world.block(p[0], p[1], p[2]));
            self.items().block_in_tag("minecraft:fire", &facts.name)
        })
    }

    /// `CushionItem.useOn` up to `Cushion.canBePlacedAt`, which the client
    /// checks too: on the top face only, at the click's height above the
    /// clicked block (or the replaceable block itself). The position and
    /// spawn box of a cushion that may go there.
    /// `CushionItem.useOn`: spawn the cushion where `cushion_spawn` allows,
    /// unless another cushion is in the way.
    pub fn place_cushion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hit: &Hit,
        stack: &ItemStack,
    ) -> bool {
        let Some(info) = self.items().get(&stack.item).cloned() else {
            return false;
        };
        let Some(default_color) = info.cushion_color.as_deref() else {
            return false;
        };
        let color_override = stack
            .data()
            .and_then(|d| d.other("minecraft:cushion/color"))
            .and_then(|tag| match tag {
                sunrise_core::nbt::Tag::String(s) => Some(s.to_string_lossy()),
                _ => None,
            });
        let color = dye_index(color_override.as_deref().unwrap_or(default_color));
        let Some((position, bounds)) = self.cushion_spawn(lp, hit) else {
            return false;
        };
        // `getEntitiesOfClass(Cushion.class, spawnAABB).isEmpty()`.
        let lv = &lp.common.lv;
        if lv.bodies.cushions.iter().any(|(key, _)| {
            lv.store
                .bounds(key)
                .is_some_and(|other| overlaps(other, bounds))
        }) {
            return false;
        }
        let id = self.take_entity_id();
        // `BlockAttachedEntity.setPos`: `BlockPos.containing(position)`.
        let attached = [
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        ];
        let cushion = Cushion {
            attachment_lifetime: Default::default(),
            pos: attached,
            yaw: snap_yaw(lp.common.pl.yaw),
            color,
            check_interval: 0,
            // `EntityType.createDefaultStackConfig`: `Entity.applyImplicitComponents`
            // copies the stack's `CUSTOM_NAME` onto the placed cushion.
            custom_name: stack.data().and_then(|d| d.custom_name.clone()),
        };
        let uuid = sunrise_sim::save::insecure_uuid(&mut sunrise_level::random_source::entity());
        let area = hanging_box(cushion.bounds_at(position));
        let Some(key) = self.spawn_hanging(
            lp,
            mod_api::__private::entity_types::CUSHION,
            (id, uuid),
            (position, [cushion.yaw, 0.0], area),
        ) else {
            return true;
        };
        lp.common.lv.bodies.cushions.insert(key, cushion);
        self.sync_cushion_slots(lp, key);
        self.native_joins_flush(lp, false, 0);
        self.lan_add_joined(lp, key);
        lp.common
            .lv
            .world
            .modified
            .insert((attached[0] >> 4, attached[2] >> 4));
        // `destroyIfInFire`: placed into fire, it breaks at once.
        if self.cushion_in_fire(lp, key) {
            self.break_cushion(lp, key, false);
        }
        self.server_play_sound(
            "minecraft:entity.cushion.place",
            [position.x, position.y, position.z],
            0.75,
            0.8,
        );
        let ctx = self.who_context(lp, Some(sunrise_sim::mobs::Who::Player), None);
        self.post_game_event(
            lp,
            "minecraft:entity_place",
            [position.x, position.y, position.z],
            ctx,
        );
        if !lp.common.pl.creative {
            self.consume_held(lp);
        }
        // `CushionItem.useOn` returns SUCCESS: the hand swings.
        self.swing_arm(lp);
        true
    }

    /// `Cushion.hurtServer` from a player: killed, then the item dropped.
    pub(in crate::game::server_side) fn attack_cushion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        let Some((key, d, _)) = self.cushion_hit(lp) else {
            return false;
        };
        if !self.before_block(lp, d) || self.mob_hit(lp).is_some_and(|m| m.1 < d) {
            return false;
        }
        // `Cushion.hurtServer` refuses a player who may not build, so
        // skipAttackInteraction is false and Player.attack goes on to onAttack.
        if !self.may_build(lp) {
            lp.pl.attack_ticks = 0;
            return true;
        }
        self.break_cushion(lp, key, true);
        true
    }

    /// `BlockAttachedEntity.hurtServer`: `kill` (the `entity_die` event), then
    /// `Cushion.dropItem`.
    pub fn break_cushion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        by_player: bool,
    ) {
        self.break_cushion_by(
            lp,
            key,
            by_player.then_some(super::commands::Target::Player),
        );
    }
    pub fn break_cushion_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        source: Option<super::commands::Target>,
    ) -> bool {
        self.remove_cushion(lp, key, source, true)
    }
    /// `BlockAttachedEntity.tick` on lost support: `discard()` and then
    /// `dropItem(level, null)`, which posts no game event.
    pub(in crate::game::server_side) fn discard_cushion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        self.remove_cushion(lp, key, None, false);
    }
    /// `Player.hasInfiniteMaterials` of a hurt's cause: the mode of the body in
    /// place, or of the guest the blast names.
    pub(in crate::game::server_side) fn infinite_materials(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        source: Option<&super::commands::Target>,
    ) -> bool {
        use super::commands::Target;
        match source {
            Some(Target::Player) => lp.common.pl.creative,
            // The guest whose turn it is is in place already (the hub is out of
            // `self.lan` while it acts), as `sculk::entity_event_by` reads it.
            Some(Target::Guest(conn)) if self.server.players.actor_conn() == Some(*conn) => {
                lp.common.pl.creative
            }
            Some(Target::Guest(conn)) => self
                .command_guest_read(lp, *conn)
                .is_some_and(|g| g.creative()),
            _ => false,
        }
    }

    /// `Entity.kill` of a cushion (`/kill`): gone with no drop, its rider let go.
    pub(in crate::game::server_side) fn take_removed_cushion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<Cushion> {
        self.take_cushion(lp, id, RemovalReason::Killed)
    }

    /// The cushion wire id `id` names, out of the store and its column, its rider let go.
    fn take_cushion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        reason: RemovalReason,
    ) -> Option<Cushion> {
        self.with_destroying_vehicle(lp, super::commands::Target::Cushion(id), |game, lp| {
            let key = game.cushion_key(lp, id)?;
            game.remove_hanging_key(lp, key, reason)?;
            let c = lp.common.lv.bodies.cushions.remove(key)?;
            crate::game::record_departure!(lp.common.lv.dim(), id, "minecraft:cushion", None);
            lp.common
                .lv
                .world
                .modified
                .insert((c.pos[0] >> 4, c.pos[2] >> 4));
            Some(c)
        })?
    }

    #[inline(always)]
    pub(in crate::game::server_side) fn cushion_break_particles_server(
        &mut self,
        state: sunrise_world::registry::BlockStateId,
        particle_at: [f64; 3],
    ) {
        self.server.lan_cushion_breaks.push((state, particle_at));
    }

    /// `Cushion.showBreakingParticles`: ten of the matching wool block.
    pub(in crate::game::server_side) fn cushion_break_particles(&mut self, c: &Cushion, p: Vec3) {
        let name = format!("minecraft:{}_wool", c.color_name());
        let Some(state) = self.common.pack.assets.registry.default_state(&name) else {
            return;
        };
        // Entity.getY(2/3) is relative to the cushion's quarter-block height.
        let particle_at = [p.x, p.y + 0.25 * (2.0 / 3.0), p.z];
        // Guest actions temporarily take self.lan; flush once the hub is back.
        // Queue before resolving a sprite: a dedicated server has no renderer.
        if self.server.audio_capture_active {
            self.cushion_break_particles_server(state, particle_at);
        }
    }

    /// `LivingEntity.stopRiding` off a cushion: `dismountVehicle` beside it,
    /// and `Cushion.removePassenger`'s get-up sound for a rider that left
    /// rather than one whose cushion was killed.
    pub(in crate::game::server_side) fn get_up_from_cushion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let lv = &lp.common.lv;
        let (Some(base), Some(c)) = (lv.store.base(key), lv.bodies.cushions.get(key)) else {
            return;
        };
        let (id, p) = (base.id.get(), base.position());
        let at = c.dismount_at(p);
        if self.server_acting_vehicle_id(lp) == Some(id)
            && self.stop_acting_riding(lp, false) == Err(RideRefusal::Vetoed)
        {
            return;
        }
        if let Some(player) = lp.common.pl.player.as_mut() {
            self.common.previous_position = player.position;
            player.position = at;
            player.velocity = Vec3::ZERO;
            player.fall_distance = 0.0;
        }
        self.server_play_sound("minecraft:entity.cushion.get_up", [p.x, p.y, p.z], 1.0, 1.0);
    }

    /// `Cushion.interact`: sit down unless sneaking or already occupied. The
    /// cushion under the crosshair, or the one a guest's interact packet named.
    pub fn interact_cushion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Option<InteractTarget>,
    ) -> bool {
        let Some((key, d, _)) = (match target {
            Some(t) => u32::try_from(t.id)
                .ok()
                .and_then(|id| self.cushion_key(lp, id))
                .map(|key| (key, 0.0, [0.0; 3])),
            None => self.cushion_hit(lp),
        }) else {
            return false;
        };
        // Only a client's own pick is stopped by a block: the range check passed.
        if target.is_none() && !self.before_block(lp, d) {
            return false;
        }
        // isSecondaryUseActive.
        if self.server_acting_sneak(lp) {
            return false;
        }
        let Some(id) = lp.common.lv.store.base(key).map(|b| b.id.get()) else {
            return false;
        };
        let records = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let occupied = self.server_acting_vehicle_id(lp) == Some(id)
            || self.server.lan.as_ref().is_some_and(|h| {
                h.hub
                    .guests
                    .iter()
                    .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
                    .any(|g| self.server_player_vehicle_id(lp, g.row.player) == Some(id))
            });
        // `Cushion.interact`: an occupied cushion (`isVehicle`) passes.
        if occupied {
            return false;
        }
        // `Entity.startRiding`: a passenger first gets off what it rides
        // (`stopRiding`), so a seated player moves to this cushion.
        if !self.native_may_board(lp, id) {
            return true;
        }
        // After each hook the cushion is found again by its id: a listener
        // may have removed it, and the click is then spent.
        if self.cushion_key(lp, id).is_none() {
            return true;
        }
        self.stop_riding(lp);
        // startRiding stops when stopRiding left the passenger seated (a mod
        // canceled the dismount).
        if self.server_acting_vehicle_id(lp).is_some() {
            return true;
        }
        let Some(key) = self.cushion_key(lp, id) else {
            return true;
        };
        self.start_riding(lp, id);
        let Some(p) = lp.common.lv.store.base(key).map(|b| b.position()) else {
            return true;
        };
        self.server_play_sound("minecraft:entity.cushion.sit", [p.x, p.y, p.z], 1.0, 1.0);
        self.swing_arm(lp);
        true
    }

    /// The removal both paths share; `killed` posts `BlockAttachedEntity.kill`'s
    /// `entity_die` event before `dropItem`'s sound and drop.
    pub(in crate::game::server_side) fn remove_cushion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        source: Option<super::commands::Target>,
        killed: bool,
    ) -> bool {
        let Some((id, p)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|b| (b.id.get(), b.position()))
        else {
            return false;
        };
        if self.target_removed(lp, &super::commands::Target::Cushion(id)) {
            return false;
        }
        let reason = if killed {
            RemovalReason::Killed
        } else {
            RemovalReason::Discarded
        };
        let Some(c) = self.take_cushion(lp, id, reason) else {
            return false;
        };
        if killed {
            // BlockAttachedEntity.kill, before dropItem.
            self.entity_killed_event_by(lp, [p.x, p.y, p.z], source);
        }
        self.server_play_sound("minecraft:entity.cushion.break", [p.x, p.y, p.z], 1.0, 1.0);
        self.cushion_break_particles(&c, p);
        // `Cushion.dropItem`: the item unless drops are off or the cause is a
        // player with infinite materials (the TNT's owner for a blast).
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS)
            || self.infinite_materials(lp, source.as_ref())
        {
            return true;
        }
        let stack = c.item_stack_with_data();
        self.spawn_item(lp, stack, [p.x, p.y, p.z], [0.0; 3], 10);
        true
    }

    /// `BlockAttachedEntity.tick` for the cushion `key`: survive and burn checks after the post-increment reaches 100.
    pub fn tick_cushion_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        let Some(c) = lp.common.lv.bodies.cushions.get_mut(key) else {
            return Ok(());
        };
        let previous = c.check_interval;
        c.check_interval += 1;
        if previous >= 100 {
            c.check_interval = 0;
            self.check_cushion(lp, key);
        }
        Ok(())
    }

    /// `Cushion.tickAtCheckInterval` plus the survive check; true when the cushion broke.
    pub(in crate::game::server_side) fn check_cushion(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some(p) = lp.common.lv.store.base(key).map(|b| b.position()) else {
            return false;
        };
        let (x, y, z) = (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
        // collidedWithFluid: the fluid box of the cushion's own block against its box.
        if let Some((height, _)) = self.common.fluid_height_of(
            &lp.common,
            x,
            y,
            z,
            Some(sunrise_items::blocks::Fluid::Lava),
        ) {
            let fluid = Aabb::new(
                Vec3::new(f64::from(x), f64::from(y), f64::from(z)),
                Vec3::new(
                    f64::from(x) + 1.0,
                    f64::from(y) + f64::from(height),
                    f64::from(z) + 1.0,
                ),
            );
            if lp.common.lv.store.bounds(key).is_some_and(|area| {
                area.deflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7))
                    .intersects(fluid)
            }) {
                // LAVA_IGNITE's lavaHurt deals 4 damage, which breaks the cushion.
                self.break_cushion(lp, key, false);
                self.lava_hurt_sound(lp, [p.x, p.y, p.z]);
                return true;
            }
        }
        // `destroyIfInFire` hurts the cushion (`kill`), so it is removed before
        // the survive check below.
        if self.cushion_in_fire(lp, key) {
            self.break_cushion(lp, key, false);
            return true;
        }
        // BlockAttachedEntity.tick: `discard()` then `dropItem(level, null)`.
        if !self.cushion_survives(lp, key) {
            self.discard_cushion(lp, key);
            return true;
        }
        false
    }

    /// `LivingEntity.dismountVehicle` from a live vehicle at `vehicle` whose
    /// block (`blockPosition`) is in `#minecraft:portals`: the rider leaves by
    /// the same free-position branch as from a removed vehicle, not beside it.
    /// True when it did.
    pub(in crate::game) fn dismount_in_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: Vec3,
    ) -> bool {
        let pos = [
            vehicle.x.floor() as i32,
            vehicle.y.floor() as i32,
            vehicle.z.floor() as i32,
        ];
        if !self.named_block_in_tag("minecraft:portals", &self.block_name(lp, pos)) {
            return false;
        }
        self.common
            .dismount_removed_vehicle(&mut lp.common, vehicle.y);
        true
    }

    /// `Player.rideTick` on a cushion: hold the seat, and get up on sneak.
    pub(in crate::game::server_side) fn tick_cushion_riding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: Keys,
    ) -> bool {
        let Some(key) = self
            .server_acting_vehicle_id(lp)
            .and_then(|id| self.cushion_key(lp, id))
        else {
            return false;
        };
        if keys.shift {
            self.get_up_from_cushion(lp, key);
            return true;
        }
        let lv = &lp.common.lv;
        let (Some(base), true) = (lv.store.base(key), lv.bodies.cushions.contains(key)) else {
            return false;
        };
        let at = base.position();
        let scale = lp.common.pl.player.as_ref().map_or(1.0, |p| p.scale);
        // `Avatar.DEFAULT_VEHICLE_ATTACHMENT` is taken off at the rider's scale.
        let seat = Vec3::new(at.x, (at.y + 0.25) - 0.6 * f64::from(scale), at.z);
        if let Some(p) = lp.common.pl.player.as_mut() {
            self.common.previous_position = p.position;
            p.position = seat;
            p.velocity = Vec3::ZERO;
            p.fall_distance = 0.0;
        }
        true
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::entity_common::EntityCommonGameExt1 as _;

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;
    use sunrise_core::nbt::Tag;

    /// `Entity.saveWithoutId` writes `OnGround` and `fall_distance`; a
    /// cushion never moves, so a save keeps what it was loaded with.
    #[test]
    fn a_cushion_save_keeps_its_loaded_ground_state() {
        use sunrise_sim::entity_nbt::{cushion_from_nbt, cushion_to_nbt};
        use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
        let d = |v: f64| Tag::Double(v.to_bits());
        let pos = Tag::List(vec![d(0.5), d(64.0), d(0.5)]);
        let raw = Tag::compound([
            ("Pos", pos),
            ("block_pos", Tag::IntArray(vec![0, 64, 0])),
            ("OnGround", Tag::Byte(1)),
            ("fall_distance", d(20.0)),
        ]);
        let c = cushion_from_nbt(&raw).unwrap();
        let base = EntityBase::new(
            mod_api::EntityId::new(1).unwrap(),
            mod_api::__private::entity_types::CUSHION,
            [0, 0, 0, 1],
            Vec3::new(0.5, 64.0, 0.5),
            DEFAULT_MAX_AIR,
        );
        let saved = cushion_to_nbt(&c, &base, Some(&raw));
        assert_eq!(saved.get("OnGround"), Some(&Tag::Byte(1)));
        assert_eq!(saved.get("fall_distance"), Some(&d(20.0)));
        let fresh = cushion_to_nbt(&c, &base, None);
        assert_eq!(fresh.get("OnGround"), Some(&Tag::Byte(0)));
        assert_eq!(fresh.get("fall_distance"), Some(&d(0.0)));
    }

    /// `Cushion.getCushionItemStackWithData`: a named cushion drops named.
    #[test]
    fn a_named_cushion_drops_with_its_name() {
        let c = Cushion {
            attachment_lifetime: Default::default(),
            pos: [0, 64, 0],
            yaw: 0.0,
            color: 1,
            check_interval: 0,
            custom_name: Some(Tag::String("Seat".into())),
        };
        let stack = c.item_stack_with_data();
        assert_eq!(&*stack.item, "minecraft:orange_cushion");
        assert!(stack.data().is_some_and(|d| d.custom_name.is_some()));
        // An unnamed one gains no component.
        let c = Cushion {
            custom_name: None,
            ..c
        };
        assert!(c.item_stack_with_data().data().is_none());
    }
}
