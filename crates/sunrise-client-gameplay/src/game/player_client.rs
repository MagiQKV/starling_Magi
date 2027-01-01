use mod_api::{
    CrosshairTarget, EntityId, EntityRef, Incarnation, LevelRef, PlayerAbilities, PlayerBodyRef,
    PlayerRef, ReplicaSerial, WorldEpoch,
};
use sunrise_command::args::GameMode;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_items::items::ItemStack;
use sunrise_sim::store::{
    base::EntityBase, column::SlotColumn, family::Family, key::EntityKey, occupant::ClientOccupant,
};
use sunrise_world::stepped_interpolation::PosRot;
use {
    crate::game::client_side::interactions,
    crate::game::client_side::replicas::ReplicaColumn,
    crate::game::native_hooks::client_pick::PickPose,
    crate::game::pick_entity::CrosshairDecision,
    crate::game::pick_entity::aabb_extents,
    crate::game::text_displays::Shows,
    crate::game::tutorial,
    sunrise_gameplay_common::game::Hit,
    sunrise_gameplay_common::game::commands_common::Target,
    sunrise_gameplay_common::game::commands_common::entity_key_of,
    sunrise_gameplay_common::game::dragon_common::SPECIAL,
    sunrise_gameplay_common::game::dragon_common::dragon_part_index,
    sunrise_gameplay_common::game::entity::{DragonPartRef, EntityProjection, ProjectedBody},
    sunrise_gameplay_common::game::game_mode_common::mode_from_id,
    sunrise_gameplay_common::game::pick_ray::PickAccumulator,
    sunrise_gameplay_common::game::pick_ray::pick_ray_segment,
    sunrise_gameplay_common::game::remote::movement::MovePacket,
    sunrise_gameplay_common::game::view_vector,
};

impl crate::game::ClientGame<'_> {
    // Hands, inventory & equipment.
    pub(in crate::game) fn client_wear_glider(&mut self, _points: u32) {}

    pub(in crate::game) fn client_on_inventory_item_added(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        stack: &ItemStack,
    ) {
        if matches!(
            self.client.tutorial.step,
            tutorial::Step::FindTree | tutorial::Step::PunchTree | tutorial::Step::CraftPlanks
        ) {
            self.tutorial_get_item(lp, Some(stack));
        }
    }

    pub(in crate::game) fn client_reset_attack_strength(&mut self) {
        self.client.hand_strength.reset();
    }

    pub(in crate::game) fn client_main_hand_attack_speed(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> f64 {
        if let Some(player) = lp.common.pl.player.as_ref()
            && let Ok(speed) = player
                .attributes
                .computed_value_of("minecraft:attack_speed")
            && (self.client.remote.is_some()
                || !self.client.predicted_equipment_modifiers.is_empty()
                || lp.common.pl.potion_effects.get("haste").is_some()
                || lp.common.pl.potion_effects.get("mining_fatigue").is_some())
        {
            return speed;
        }
        let base = lp
            .common
            .pl
            .player
            .as_ref()
            .and_then(|p| {
                p.attributes
                    .computed_value_of("minecraft:attack_speed")
                    .ok()
            })
            .unwrap_or(sunrise_sim::attack_strength::BASE_ATTACK_SPEED);
        let held_speed = self
            .common
            .held(&lp.common)
            .and_then(|s| self.items().get(&s.item))
            .map_or(0.0, |i| f64::from(i.attack_speed));
        let value = lp
            .common
            .pl
            .potion_effects
            .modifiers()
            .into_iter()
            .filter(|m| m.0 == "minecraft:attack_speed")
            .fold(base + held_speed, |v, m| v * (1.0 + m.2));
        self.common.sanitize_attack_speed(value)
    }

    pub(in crate::game) fn client_known_player_movement(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Vec3 {
        if let Some(speed) = self
            .local_vehicle_key()
            .and_then(|key| self.mob_speed(lp, key, |k| self.client.replicas.old_living(k)))
        {
            return speed.scale(1.0 / 20.0);
        }
        lp.common.pl.player.as_ref().map_or(Vec3::ZERO, |p| {
            p.position.subtract(self.common.previous_position)
        })
    }

    pub(in crate::game) fn client_apply_equipment(&mut self, lp: &mut crate::game::ClientTurn) {
        // A connected client's attributes come from UpdateAttributes, never from its items.
        if self.client.remote.is_some() {
            return;
        }
        let mut applied = std::mem::take(&mut self.client.predicted_equipment_modifiers);
        let ran = self.apply_equipment_modifiers_with(lp, &mut applied);
        self.client.predicted_equipment_modifiers = applied;
        if ran && let Some(player) = lp.common.pl.player.as_mut() {
            let _ = player.clamp_health_to_max();
        }
    }

    // Game mode & abilities.
    pub(in crate::game) fn client_may_build(&self, lp: &crate::game::ClientTurn) -> bool {
        self.remote_abilities(lp).is_some_and(|a| a.may_build)
    }

    pub(in crate::game) fn client_instabuild(&self, lp: &crate::game::ClientTurn) -> bool {
        self.remote_abilities(lp).is_some_and(|a| a.instabuild)
    }

    pub(in crate::game) fn client_player_info_game_mode(&self) -> Option<GameMode> {
        self.client
            .remote
            .as_ref()
            .and_then(|r| r.own_player_info_game_mode().map(mode_from_id))
    }

    pub(in crate::game) fn client_player_abilities(
        &self,
        lp: &crate::game::ClientTurn,
        player: PlayerRef,
    ) -> Option<PlayerAbilities> {
        if self.common.native_lifecycle.epoch() != Some(player.epoch()) {
            return None;
        }
        let remote = self.client.remote.as_ref().filter(|r| r.logged_in)?;
        let body = self.client_player_body(player)?;
        if remote.profile() != player.uuid()
            || u32::try_from(remote.entity_id).ok()? != body.id().get()
        {
            return None;
        }
        let mut a = *self.remote_abilities(lp)?;
        if let Some(body) = lp.common.pl.player.as_ref() {
            a.flying = body.flying;
            a.flying_speed = body.flying_speed;
        }
        Some(PlayerAbilities::from(
            mod_api::__private::built::PlayerAbilities {
                invulnerable: a.invulnerable,
                flying: a.flying,
                may_fly: a.may_fly,
                instabuild: a.instabuild,
                may_build: a.may_build,
                fly_speed: a.flying_speed,
                walk_speed: a.walking_speed,
            },
        ))
    }

    // Player identity & residency.
    pub(in crate::game) fn client_own_entity_id(&self, lp: &crate::game::ClientTurn) -> i32 {
        self.client.remote.as_ref().map_or_else(
            || lp.common.pl.player.as_ref().map_or(0, |p| p.entity_id),
            |r| r.entity_id,
        )
    }

    pub(in crate::game) fn client_own_profile_uuid(&self) -> Option<u128> {
        self.client.remote.as_ref().map(|r| r.profile())
    }

    pub(in crate::game) fn client_own_profile_name(&self) -> String {
        self.client
            .remote
            .as_ref()
            .filter(|r| !r.profile_name.is_empty())
            .map_or_else(
                || self.common.options.player_name(),
                |r| r.profile_name.clone(),
            )
    }

    /// The logged-in local player's record handle.
    pub(in crate::game) fn client_local_player(&self) -> Option<PlayerRef> {
        let remote = self.client.remote.as_ref().filter(|r| r.logged_in)?;
        self.client_player_ref(remote.profile())
    }

    /// `ClientPayloadContext.player`: network and main payload handlers read this off the connection.
    pub(in crate::game) fn client_publish_local_player(&self) {
        if let Some(remote) = &self.client.remote
            && let Some(player) = self.client_local_player()
        {
            remote.session.payload_transport().bind_player(player);
        }
    }

    /// The session record handle of the player with profile `uuid`; `None` before it was sighted.
    pub(in crate::game) fn client_player_ref(&self, uuid: u128) -> Option<PlayerRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        let record = self.client.replicas.player_record_of(uuid)?;
        Some(mod_api::__private::game::player_ref(epoch, record, uuid))
    }

    /// `EntitiesBackend::player_body`: the record's current exact replica, `None` when stale or untracked.
    pub(in crate::game) fn client_player_body(&self, player: PlayerRef) -> Option<PlayerBodyRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        if player.epoch() != epoch {
            return None;
        }
        let uuid = self
            .client
            .replicas
            .uuid_of_player_record(player.record())?;
        let remote = self.client.remote.as_ref().filter(|r| r.logged_in)?;
        let wire = if remote.profile() == uuid {
            EntityId::from_wire(remote.entity_id)?
        } else {
            EntityId::new(remote.player_entity(uuid)?)?
        };
        let replica = self.client.replicas.mint_by_wire(wire)?;
        let inc = Incarnation::new(replica.serial.get())?;
        Some(mod_api::__private::game::player_body_ref(
            player,
            replica.wire,
            inc,
        ))
    }

    /// Mints the exact handle of the replica at `key`.
    pub(in crate::game) fn client_entity_ref(&self, key: EntityKey) -> Option<EntityRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        let wire = self.client.replicas.wire_of_key(key)?;
        self.client_entity_ref_by_wire_id(epoch, wire)
    }

    /// Mints the exact handle of the replica currently holding wire id `wire`.
    pub(in crate::game) fn client_entity_ref_by_wire(&self, wire: u32) -> Option<EntityRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        self.client_entity_ref_by_wire_id(epoch, EntityId::new(wire)?)
    }

    fn client_entity_ref_by_wire_id(&self, epoch: WorldEpoch, wire: EntityId) -> Option<EntityRef> {
        let replica = self
            .client
            .replicas
            .mint_by_wire(wire)
            .or_else(|| self.client_part_dragon_replica(wire))?;
        let inc = Incarnation::new(replica.serial.get())?;
        Some(EntityRef::new(epoch, wire, inc))
    }

    /// The dragon replica whose part holds `wire` (`ClientLevel.getEntityOrPart`), as server part aliases.
    fn client_part_dragon_replica(
        &self,
        wire: EntityId,
    ) -> Option<crate::game::client_side::replicas::ReplicaId> {
        (1..=8u32).find_map(|offset| {
            let dragon = EntityId::new(wire.get().wrapping_sub(offset))?;
            let key = self.client.replicas.key_by_wire(dragon)?;
            if self.client.replica_store.base(key)?.kind
                != mod_api::__private::entity_types::ENDER_DRAGON
            {
                return None;
            }
            self.client.replicas.mint_by_wire(dragon)
        })
    }

    /// Exact resolve of `entity`: `None` for another epoch or a replaced replica.
    pub(in crate::game) fn client_entity_key(&self, entity: EntityRef) -> Option<EntityKey> {
        if Some(entity.epoch()) != self.common.native_lifecycle.epoch() {
            return None;
        }
        let serial = ReplicaSerial::new(entity.incarnation().get())?;
        self.client
            .replicas
            .resolve_exact(crate::game::client_side::replicas::ReplicaId {
                wire: entity.id(),
                serial,
            })
    }

    pub(in crate::game) fn client_remove_local_player_body(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        self.reset_client_item_use(lp);
        self.discard_own_hook(lp);
        let id = lp
            .common
            .pl
            .player
            .as_ref()
            .map(|player| player.entity_id as u32);
        lp.pl.attachments.retire();
        lp.common.pl.player.clear();
        if self.client.remote.is_some()
            && let Some(id) = id
        {
            self.pick_section_remove(lp, id);
        }
    }

    pub(in crate::game) fn client_bind_local_player_residency(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let Some(player) = lp.common.pl.player.as_ref() else {
            return;
        };
        let id = player.entity_id as u32;
        let old = self
            .client
            .replicas
            .local_id()
            .map(|local| local.wire.get());
        if self.client.remote.is_some() {
            if let Some(old) = old.filter(|old| *old != id) {
                self.pick_section_remove(lp, old);
            }
            self.pick_section_sync_id(lp, id);
        }
        self.client_publish_local_player();
    }

    // Aim, raycast & targeting.
    /// Verbatim body of live `game_client.rs::aim`.
    pub(in crate::game) fn client_aim(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<([f64; 3], [f64; 3])> {
        if let Some(ray) = self.client.client_pick.ray {
            return Some(ray);
        }
        if let Some(e) = self.spectated_camera_snapshot(lp) {
            let eye = [
                e.position[0],
                e.position[1] + f64::from(e.eye_height),
                e.position[2],
            ];
            return Some((eye, view_vector(e.y_rot, e.x_rot)));
        }
        let eye = self.common.eye_position(&lp.common)?;

        // Starling: tap to interact aims along the finger.
        let dir = self
            .touch_aim_dir(lp)
            .unwrap_or_else(|| view_vector(lp.common.pl.yaw, lp.common.pl.pitch));
        Some((eye, dir))
    }

    /// Starling: the look a use acts with (BlockPlaceContext's rotation) and the server
    /// is told: the view's, or the finger's with tap to interact.
    pub(in crate::game) fn interaction_rotation(&self, lp: &crate::game::ClientTurn) -> (f32, f32) {
        self.touch_aim_rotation(lp)
            .unwrap_or((lp.common.pl.yaw, lp.common.pl.pitch))
    }

    pub(in crate::game) fn client_pick_unfiltered(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<Hit> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hit) = self.client.client_pick.test_forced_hit {
            return Some(hit);
        }
        let (origin, dir) = self.client_aim(lp)?;
        self.clip_ray(
            lp,
            origin,
            dir,
            lp.common.pl.block_reach.max(lp.common.pl.entity_reach),
        )
    }

    pub(in crate::game) fn client_pick(&self, lp: &mut crate::game::ClientTurn) -> Option<Hit> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hit) = self.client.client_pick.test_forced_hit {
            return Some(hit);
        }
        if self.uses_stored_pick() {
            return match self.crosshair_target(lp) {
                Some(CrosshairTarget::Block { pos, hit, .. }) => Some(Hit {
                    pos: [pos.x, pos.y, pos.z],
                    face: hit.face,
                    point: hit.point,
                    inside: hit.inside,
                }),
                _ => None,
            };
        }
        if let Some(hit) = self.client.tick_hit.get() {
            return hit;
        }
        match self.compute_crosshair_decision(lp) {
            CrosshairDecision::Block(hit) => Some(hit),
            _ => None,
        }
    }

    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game) fn client_mob_hit(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<(EntityKey, f64, [f64; 3])> {
        if let Some(hit) = self.cached_entity_pick(lp) {
            let (entity, distance, point) = hit?;
            let key = self.client_entity_key(entity)?;
            if !lp.common.lv.bodies.mobs.contains(key) {
                return None;
            }
            let feet = self.client.replica_store.base(key)?.position();
            return Some((
                key,
                distance,
                [point[0] - feet.x, point[1] - feet.y, point[2] - feet.z],
            ));
        }
        if let Some(hit) = self.client.tick_mob {
            return hit;
        }
        let CrosshairDecision::Entity(hit) = self.compute_crosshair_decision(lp) else {
            return None;
        };
        let key = self.client.replicas.key_by_wire(EntityId::new(hit.id)?)?;
        if !lp.common.lv.bodies.mobs.contains(key) {
            return None;
        }
        let feet = self.client.replica_store.base(key)?.position();
        Some((
            key,
            hit.distance_sq.sqrt(),
            [
                hit.point[0] - feet.x,
                hit.point[1] - feet.y,
                hit.point[2] - feet.z,
            ],
        ))
    }

    pub(in crate::game) fn client_block_distance(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<f64> {
        if self.uses_stored_pick() {
            return match self.crosshair_target(lp) {
                Some(CrosshairTarget::Block { hit, .. }) => Some(self.pick_distance(hit.point)),
                _ => None,
            };
        }
        self.client_pick_unfiltered(lp).map(|h| {
            let eye = self.client_aim(lp).map(|(eye, _)| eye).unwrap_or_default();
            (0..3)
                .map(|a| (h.point[a] - eye[a]).powi(2))
                .sum::<f64>()
                .sqrt()
        })
    }

    pub(in crate::game) fn client_frame_hit(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<(EntityKey, f64)> {
        if let Some(hit) = self.cached_entity_pick(lp) {
            let (entity, distance, _) = hit?;
            let key = self.client_entity_key(entity)?;
            return lp
                .common
                .lv
                .bodies
                .item_frames
                .contains(key)
                .then_some((key, distance));
        }
        let (eye, dir) = self.client_aim(lp)?;
        let reach = lp.common.pl.entity_reach;
        let (from, to) = pick_ray_segment(eye, dir, reach);
        let mut pick = PickAccumulator::new(reach * reach);
        let mut best = None;
        for (key, f) in lp.common.lv.bodies.item_frames.iter() {
            let Some(wire) = self.client.replicas.wire_of_key(key) else {
                continue;
            };
            if pick.consider_box(lp, self, wire.get(), from, to, aabb_extents(f.bounds())) {
                best = Some((key, pick.hovered.unwrap().distance_sq.sqrt()));
            }
        }
        best
    }

    pub(in crate::game) fn client_boat_hit(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<(EntityKey, f64)> {
        if let Some(hit) = self.cached_entity_pick(lp) {
            let (entity, distance, _) = hit?;
            let key = self.client_entity_key(entity)?;
            return lp
                .common
                .lv
                .bodies
                .boats
                .contains(key)
                .then_some((key, distance));
        }
        let (eye, dir) = self.client_aim(lp)?;
        let reach = lp.common.pl.entity_reach;
        let (from, to) = pick_ray_segment(eye, dir, reach);
        let mut pick = PickAccumulator::new(reach * reach);
        let mut best = None;
        for (key, _) in lp.common.lv.bodies.boats.iter() {
            let (Some(wire), Some(base), Some(bounds)) = (
                self.client.replicas.wire_of_key(key),
                self.client.replica_store.base(key),
                self.client.replica_store.bounds(key),
            ) else {
                continue;
            };
            if pick.consider_box(
                lp,
                self,
                wire.get(),
                from,
                to,
                self.client_copy_box_inner(lp, wire.get(), base.position(), bounds),
            ) {
                best = Some((key, pick.hovered.unwrap().distance_sq.sqrt()));
            }
        }
        best
    }

    pub(in crate::game) fn client_cart_hit(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<(EntityKey, f64)> {
        if let Some(hit) = self.cached_entity_pick(lp) {
            let (entity, distance, _) = hit?;
            let key = self.client_entity_key(entity)?;
            return lp
                .common
                .lv
                .bodies
                .carts
                .contains(key)
                .then_some((key, distance));
        }
        let (eye, dir) = self.client_aim(lp)?;
        let reach = lp.common.pl.entity_reach;
        let (from, to) = pick_ray_segment(eye, dir, reach);
        let mut pick = PickAccumulator::new(reach * reach);
        let mut best = None;
        for (key, _) in lp.common.lv.bodies.carts.iter() {
            let (Some(wire), Some(base), Some(bounds)) = (
                self.client.replicas.wire_of_key(key),
                self.client.replica_store.base(key),
                self.client.replica_store.bounds(key),
            ) else {
                continue;
            };
            if pick.consider_box(
                lp,
                self,
                wire.get(),
                from,
                to,
                self.client_copy_box_inner(lp, wire.get(), base.position(), bounds),
            ) {
                best = Some((key, pick.hovered.unwrap().distance_sq.sqrt()));
            }
        }
        best
    }

    pub(in crate::game) fn client_armor_stand_hit(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<(EntityKey, f64, [f64; 3])> {
        if let Some(hit) = self.cached_entity_pick(lp) {
            let (entity, distance, point) = hit?;
            let key = self.client_entity_key(entity)?;
            return lp
                .common
                .lv
                .bodies
                .armor_stands
                .contains(key)
                .then_some((key, distance, point));
        }
        let (eye, dir) = self.client_aim(lp)?;
        let reach = lp.common.pl.entity_reach;
        let (from, to) = pick_ray_segment(eye, dir, reach);
        let mut pick = PickAccumulator::new(reach * reach);
        let mut best = None;
        for (key, a) in lp.common.lv.bodies.armor_stands.iter() {
            if a.marker {
                continue;
            }
            let (Some(wire), Some(base), Some(bounds)) = (
                self.client.replicas.wire_of_key(key),
                self.client.replica_store.base(key),
                self.client.replica_store.bounds(key),
            ) else {
                continue;
            };
            if pick.consider_box(
                lp,
                self,
                wire.get(),
                from,
                to,
                self.client_copy_box_inner(lp, wire.get(), base.position(), bounds),
            ) {
                let hit = pick.hovered.unwrap();
                best = Some((key, hit.distance_sq.sqrt(), hit.point));
            }
        }
        best
    }

    pub(in crate::game) fn client_painting_hit(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<(EntityKey, f64)> {
        if let Some(hit) = self.cached_entity_pick(lp) {
            let (entity, distance, _) = hit?;
            let key = self.client_entity_key(entity)?;
            return lp
                .common
                .lv
                .bodies
                .paintings
                .contains(key)
                .then_some((key, distance));
        }
        let (eye, dir) = self.client_aim(lp)?;
        let reach = lp.common.pl.entity_reach;
        let (from, to) = pick_ray_segment(eye, dir, reach);
        let mut pick = PickAccumulator::new(reach * reach);
        let mut best = None;
        for (key, p) in lp.common.lv.bodies.paintings.iter() {
            let Some(wire) = self.client.replicas.wire_of_key(key) else {
                continue;
            };
            if pick.consider_box(lp, self, wire.get(), from, to, aabb_extents(p.bounds())) {
                best = Some((key, pick.hovered.unwrap().distance_sq.sqrt()));
            }
        }
        best
    }

    fn client_special_targets(&self, lp: &crate::game::ClientTurn) -> Vec<(u32, Aabb)> {
        let view = self.client.replica_store.view();
        let mut out = Vec::new();
        for (key, _) in lp.common.lv.bodies.crystals.iter() {
            let Some(wire) = self.client.replicas.wire_of_key(key) else {
                continue;
            };
            let Some(base) = view.base(key) else {
                continue;
            };
            let p = base.position();
            let vanilla = Aabb::new(
                Vec3::new(p.x - 1.0, p.y, p.z - 1.0),
                Vec3::new(p.x + 1.0, p.y + 2.0, p.z + 1.0),
            );
            let bounds = sunrise_sim::pose::SizeAnswer::sized_box(
                self.client
                    .replicas
                    .live_pose(key)
                    .and_then(|p| p.size_answer),
                sunrise_gameplay_common::game::dragon_common::Crystal::DIMENSIONS,
                p,
                vanilla,
            );
            out.push((wire.get(), bounds));
        }
        if let Some(boxes) = self
            .common
            .dragon_part_boxes_in(&lp.common, &self.client.replica_store)
        {
            for (i, part) in boxes.into_iter().enumerate() {
                out.push((SPECIAL + i as u32, part));
            }
        }
        out
    }

    pub(in crate::game) fn client_dragon_hit(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<(u32, f64)> {
        if let Some(hit) = self.cached_entity_pick(lp) {
            let (entity, distance, _) = hit?;
            let id = entity.id().get();
            if let Some((dragon_key, _)) = lp.common.lv.bodies.dragons.iter().next()
                && !self
                    .client
                    .replica_store
                    .view()
                    .body(dragon_key)
                    .is_some_and(sunrise_sim::store::entity_store::FamilyBody::is_dead_or_dying)
                && let Some(dragon_id) = self
                    .client
                    .replicas
                    .wire_of_key(dragon_key)
                    .map(EntityId::get)
                && let Some(part) = dragon_part_index(dragon_id, id)
            {
                return Some((SPECIAL + part as u32, distance));
            }
            return self
                .client_special_targets(lp)
                .into_iter()
                .any(|(special, _)| special == id)
                .then_some((id, distance));
        }
        let (eye, dir) = self.client_aim(lp)?;
        let reach = lp.common.pl.entity_reach;
        let (from, to) = pick_ray_segment(eye, dir, reach);
        let mut pick = PickAccumulator::new(reach * reach);
        let mut best = None;
        for (id, b) in self.client_special_targets(lp) {
            if pick.consider_box(lp, self, id, from, to, b) {
                best = Some((id, pick.hovered.unwrap().distance_sq.sqrt()));
            }
        }
        best
    }

    pub(in crate::game) fn client_uses_stored_pick(&self) -> bool {
        self.uses_stored_pick()
    }

    pub(in crate::game) fn client_pick_shares_vehicle(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> bool {
        self.pick_shares_vehicle(lp, id)
    }

    pub(in crate::game) fn client_refresh_client_pick(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        partial: f32,
    ) {
        self.refresh_client_pick(lp, partial);
    }

    #[allow(dead_code)]
    pub(in crate::game) fn client_release_tick_targets(&mut self) {
        self.release_tick_targets();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::game) fn client_set_test_forced_hit(&mut self, hit: Option<Hit>) {
        self.client.client_pick.test_forced_hit = hit;
    }

    // Client item-use hooks.
    pub(in crate::game) fn client_reset_client_item_use(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        self.reset_client_item_use(lp);
    }
    pub(in crate::game) fn client_tick_client_item_use(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        self.tick_client_item_use(lp);
    }

    // Dual-role entity & level lookups.
    /// Replaces `native_client_display`/`live_client_display` borrow bridge with owned `[f64; 3]`.
    pub(in crate::game) fn client_client_display_position(
        &self,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        let (remote, id) = self.native_client_entity_context(entity).ok()?;
        if !remote.has_level() {
            return None;
        }
        Shows::from_kind(self.client.tracked(id)?.0)?;
        self.display(id).map(|d| d.position().to_array())
    }

    pub(in crate::game) fn client_entity_position(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<[f64; 3]> {
        let Some(target) = self.native_client_entity_target(lp, entity) else {
            return self.native_client_tracked(entity).map(|(_, pos)| pos);
        };
        fn pos3(e: &dyn EntityProjection) -> [f64; 3] {
            let p = e.projected_position();
            [p.x, p.y, p.z]
        }
        match target {
            Target::Other(_) => self.native_client_tracked(entity).map(|(_, pos)| pos),
            Target::Hook(id) => self.client_entity_projection(lp, target, pos3).or_else(|| {
                let key = self.client.replicas.key_by_wire(EntityId::new(id)?)?;
                if !lp.common.lv.bodies.hooks.contains(key) {
                    return None;
                }
                let p = self.client.replica_store.view().base(key)?.position();
                Some([p.x, p.y, p.z])
            }),
            Target::Knot(id) => self
                .client
                .knot_fence_by_wire(id)
                .map(|fence| {
                    let p = sunrise_sim::mobs::leash::knot_state(fence).position;
                    [p.x, p.y, p.z]
                })
                .or_else(|| self.client_entity_projection(lp, target, pos3)),
            Target::General(id) => {
                let p = self.client_replica_base_by_id(id)?.position();
                Some([p.x, p.y, p.z])
            }
            other => self.client_entity_projection(lp, other, pos3),
        }
    }

    /// The replica base the server's wire id `id` names in this client's store.
    fn client_replica_base_by_id(&self, id: u32) -> Option<&sunrise_sim::store::base::EntityBase> {
        let key = self.client.replicas.key_by_wire(EntityId::new(id)?)?;
        self.client.replica_store.base(key)
    }

    /// `with_common_entity_projection` for a client: bodies keyed by this client's replicas.
    pub(in crate::game) fn client_entity_projection<R>(
        &self,
        lp: &crate::game::ClientTurn,
        target: Target,
        visit: impl FnOnce(&dyn EntityProjection) -> R,
    ) -> Option<R> {
        let key = |id: u32| self.client.replicas.key_by_wire(EntityId::new(id)?);
        let bodies = &lp.common.lv.bodies;
        macro_rules! based {
            ($column:expr, $id:expr) => {{
                let key = key($id)?;
                let base = self.client.replica_store.base(key)?;
                $column
                    .get(key)
                    .map(|body| visit(&ProjectedBody::new(body, base)))
            }};
        }
        match target {
            Target::Player => lp.common.pl.player.as_ref().map(|p| visit(p)),
            Target::Mob(id) => {
                let key = key(id)?;
                sunrise_sim::mobs::mob_read(&bodies.mobs, &self.client.replica_store, key)
                    .map(|read| visit(&read))
            }
            Target::Item(id) => based!(bodies.items, id),
            Target::Orb(id) => based!(bodies.orbs, id),
            Target::Projectile(id) => based!(bodies.projectiles, id),
            Target::Stand(id) => based!(bodies.armor_stands, id),
            Target::Frame(id) => bodies.item_frames.get(key(id)?).map(|e| visit(e)),
            Target::Painting(id) => bodies.paintings.get(key(id)?).map(|e| visit(e)),
            Target::Boat(id) => based!(bodies.boats, id),
            Target::Cart(id) => based!(bodies.carts, id),
            Target::Crystal(id) => {
                let key = key(id)?;
                let base = self.client.replica_store.view().base(key)?;
                let size_answer = self
                    .client
                    .replicas
                    .live_pose(key)
                    .and_then(|p| p.size_answer);
                bodies
                    .crystals
                    .contains(key)
                    .then(|| visit(&ClientCrystalProjection(base, size_answer)))
            }
            Target::Dragon(id) => {
                let key = key(id)?;
                let base = self.client.replica_store.view().base(key)?;
                bodies
                    .dragons
                    .contains(key)
                    .then(|| visit(&ClientDragonProjection(base)))
            }
            Target::Cushion(id) => based!(bodies.cushions, id),
            Target::Tnt(id) => based!(bodies.tnts, id),
            Target::Falling(id) => based!(bodies.falling, id),
            Target::Rocket(id) => based!(bodies.rockets, id),
            Target::Cloud(id) => bodies.clouds.get(key(id)?).map(|e| visit(e)),
            Target::Bolt(id) => based!(bodies.bolts, id),
            Target::Hook(id) => based!(bodies.hooks, id),
            Target::Trident(id) => based!(bodies.tridents, id),
            Target::Fangs(id) => based!(bodies.fangs, id),
            Target::Spawner(id) => based!(bodies.ominous_spawners, id),
            Target::Eye(id) => based!(bodies.eyes, id),
            Target::Knot(id) => bodies.knots.get(key(id)?).map(|e| visit(e)),
            Target::General(id) => {
                let row = self
                    .client
                    .remote
                    .as_ref()?
                    .general
                    .rows
                    .get(&(id as i32))?;
                Some(visit(&RemoteGeneralProjection(row)))
            }
            Target::DragonPart(id) => self.client_dragon_part_projection(lp, id, visit),
            Target::Guest(_) | Target::Other(_) => None,
        }
    }

    /// Part `id` of the first live dragon replica, by its exact part wire id.
    fn client_dragon_part_projection<R>(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
        visit: impl FnOnce(&dyn EntityProjection) -> R,
    ) -> Option<R> {
        let (key, dragon) = lp.common.lv.bodies.dragons.iter().next()?;
        if self
            .client
            .replica_store
            .view()
            .body(key)
            .is_some_and(sunrise_sim::store::entity_store::FamilyBody::is_dead_or_dying)
        {
            return None;
        }
        let dragon_id = self.client.replicas.wire_of_key(key)?.get();
        let part = dragon_part_index(dragon_id, id)?;
        Some(visit(&DragonPartRef::new(id, dragon, part)))
    }

    /// The pick pose of a typed replica `target` at the last tick; untyped targets (players, guests, knots, others, general rows) are `None`.
    pub(in crate::game) fn client_typed_pick_pose(
        &self,
        lp: &crate::game::ClientTurn,
        target: Target,
    ) -> Option<PickPose> {
        let bodies = &lp.common.lv.bodies;
        Some(match target {
            Target::Mob(id) => self.client_pick_row(lp, &bodies.mobs, Family::Mob, id),
            Target::Item(id) => self.client_pick_row(lp, &bodies.items, Family::Item, id),
            Target::Orb(id) => self.client_pick_row(lp, &bodies.orbs, Family::Orb, id),
            Target::Projectile(id) => {
                self.client_pick_row(lp, &bodies.projectiles, Family::Projectile, id)
            }
            Target::Stand(id) => {
                self.client_pick_row(lp, &bodies.armor_stands, Family::ArmorStand, id)
            }
            Target::Frame(id) => {
                self.client_pick_row(lp, &bodies.item_frames, Family::ItemFrame, id)
            }
            Target::Painting(id) => {
                self.client_pick_row(lp, &bodies.paintings, Family::Painting, id)
            }
            Target::Boat(id) => self.client_pick_row(lp, &bodies.boats, Family::Boat, id),
            Target::Cart(id) => self.client_pick_row(lp, &bodies.carts, Family::Cart, id),
            Target::Crystal(id) => self.client_pick_row(lp, &bodies.crystals, Family::Crystal, id),
            Target::Dragon(id) => self.client_pick_row(lp, &bodies.dragons, Family::Dragon, id),
            Target::Cushion(id) => self.client_pick_row(lp, &bodies.cushions, Family::Cushion, id),
            Target::Tnt(id) => self.client_pick_row(lp, &bodies.tnts, Family::Tnt, id),
            Target::Falling(id) => self.client_pick_row(lp, &bodies.falling, Family::Falling, id),
            Target::Rocket(id) => self.client_pick_row(lp, &bodies.rockets, Family::Rocket, id),
            Target::Cloud(id) => self.client_pick_row(lp, &bodies.clouds, Family::Cloud, id),
            Target::Bolt(id) => self.client_pick_row(lp, &bodies.bolts, Family::Bolt, id),
            Target::Hook(id) => self.client_pick_row(lp, &bodies.hooks, Family::Hook, id),
            Target::Trident(id) => self.client_pick_row(lp, &bodies.tridents, Family::Trident, id),
            Target::Fangs(id) => self.client_pick_row(lp, &bodies.fangs, Family::Fangs, id),
            Target::Spawner(id) => {
                self.client_pick_row(lp, &bodies.ominous_spawners, Family::OminousSpawner, id)
            }
            Target::Eye(id) => self.client_pick_row(lp, &bodies.eyes, Family::EyeOfEnder, id),
            Target::DragonPart(id) => PickPose {
                position: self.client_dragon_part_projection(lp, id, |e| {
                    let p = e.projected_position();
                    [p.x, p.y, p.z]
                }),
                rotation: [0.0; 2],
            },
            Target::Player
            | Target::Guest(_)
            | Target::Knot(_)
            | Target::Other(_)
            | Target::General(_) => return None,
        })
    }

    /// `id`'s pose read from its replica tagged `family` (a client cloud has no body row), that tag's body row, its ticked base and its saved level rotation, each as its rule needs.
    fn client_pick_row<T: ClientPickRule>(
        &self,
        lp: &crate::game::ClientTurn,
        column: &SlotColumn<T>,
        family: Family,
        id: u32,
    ) -> PickPose {
        let key = EntityId::new(id)
            .and_then(|wire| self.client.replicas.key_by_wire(wire))
            .filter(|&key| {
                self.client.replicas.column_of(key) == Some(ReplicaColumn::Body(family))
            });
        let body = key.and_then(|key| column.get(key));
        let base = key.and_then(|key| self.client.replica_store.base(key));
        let position = if T::CENTRED {
            key.and_then(|key| self.client.replica_store.bounds(key))
                .map(|bounds| {
                    let (lo, hi) = (bounds.min_position(), bounds.max_position());
                    [
                        (lo.x + hi.x) / 2.0,
                        (lo.y + hi.y) / 2.0,
                        (lo.z + hi.z) / 2.0,
                    ]
                })
        } else {
            base.map(|base| {
                let p = base.position();
                [p.x, p.y, p.z]
            })
        };
        let saved = || {
            let store = &lp.common.lv.store;
            entity_key_of(store, id)
                .and_then(|key| store.raw(key))
                .map_or([0.0; 2], sunrise_sim::entity_nbt::loaded_rotation)
        };
        PickPose {
            position,
            rotation: T::pick_rotation(body, base, saved).unwrap_or([0.0; 2]),
        }
    }

    pub(in crate::game) fn client_client_copy_box(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
        position: Vec3,
        vanilla: Aabb,
    ) -> Aabb {
        self.client_copy_box_inner(lp, id, position, vanilla)
    }

    pub(in crate::game) fn client_native_entity_read_target(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<Target> {
        self.native_client_entity_target(lp, entity)
    }

    pub(in crate::game) fn client_level(&self, dimension: &str) -> Option<LevelRef> {
        self.client_level_by_name(dimension)
    }

    pub(in crate::game) fn client_native_current_level(&self) -> Option<LevelRef> {
        self.native_client_level()
    }

    // Remote motion client helpers.
    pub(in crate::game) fn client_move_remote_interaction(
        &mut self,
        id: i32,
        position: [f64; 3],
        has_path: bool,
        rotation: Option<(f32, f32)>,
        packet: MovePacket,
        snap_old: Option<PosRot>,
    ) -> bool {
        let Some(i) = self.client.interactions.get_mut(&id) else {
            return false;
        };
        let target_pos = Vec3::new(position[0], position[1], position[2]);
        let d = target_pos.subtract(i.position);
        let snap = matches!(packet, MovePacket::PositionSyncSnap)
            || (matches!(packet, MovePacket::Teleport | MovePacket::PositionSync)
                && d.x * d.x + d.y * d.y + d.z * d.z > 4096.0);
        if snap {
            let (yaw, pitch) = rotation.unwrap_or((i.yaw, i.pitch));
            interactions::snap_to(i, target_pos, yaw, pitch);
            if let Some(old) = snap_old {
                i.previous = Vec3::new(old.position[0], old.position[1], old.position[2]);
                i.previous_yaw = if old.yaw.is_finite() { old.yaw } else { i.yaw };
                i.previous_pitch = if old.pitch.is_finite() {
                    (old.pitch % 360.0).clamp(-90.0, 90.0)
                } else {
                    i.pitch
                };
            }
        } else {
            if has_path {
                i.position = target_pos;
            }
            if let Some((yaw, pitch)) = rotation {
                interactions::set_rot(i, yaw, pitch);
            }
        }
        let final_pos = i.position;
        let final_rot = (i.yaw, i.pitch);
        let old_pose = (i.previous, i.previous_yaw, i.previous_pitch);
        if snap || has_path {
            self.pick_section_move(id as u32, final_pos.components());
        }
        if let Some(key) = self.client.replicas.key_by_wire_i32(id) {
            if snap || has_path || rotation.is_some() {
                let mut edit = self.client.replica_store.edit();
                if snap || has_path {
                    edit.set_position(ClientOccupant(key), final_pos);
                }
                if (snap || rotation.is_some())
                    && let Some((mut live, _)) = edit.turn_view(key)
                {
                    live.set_rotation(final_rot.0, final_rot.1);
                }
                edit.commit();
            }
            if snap && let Some(pose) = self.client.replicas.live_pose_mut(key) {
                pose.old_pos = old_pose.0;
                pose.old_yaw = old_pose.1;
                pose.old_pitch = old_pose.2;
            }
        }
        true
    }

    pub(in crate::game) fn client_move_remote_hook(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
        position: [f64; 3],
        on_ground: bool,
    ) -> bool {
        let Some(key) = EntityId::new(id).and_then(|wire| self.client.replicas.key_by_wire(wire))
        else {
            return false;
        };
        if !self.client.replicas.has_remote_hook(key) {
            return false;
        }
        let Some(at) = self
            .client
            .replica_store
            .view()
            .base(key)
            .map(|b| b.position())
        else {
            return false;
        };
        let Some(h) = lp.common.lv.bodies.hooks.get_mut(key) else {
            return false;
        };
        h.move_to(at, position, on_ground);
        true
    }

    pub(in crate::game) fn client_has_remote_text_display(&self, id: i32) -> bool {
        self.has_display(id)
    }
}

/// A client crystal replica projected from its canonical store base.
struct ClientCrystalProjection<'a>(
    &'a sunrise_sim::store::base::EntityBase,
    Option<sunrise_sim::pose::SizeAnswer>,
);

impl EntityProjection for ClientCrystalProjection<'_> {
    fn projected_position(&self) -> Vec3 {
        self.0.position()
    }
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some([self.0.yaw, self.0.pitch])
    }
    fn projected_bounds(&self) -> Option<Aabb> {
        let p = self.0.position();
        let vanilla = Aabb::new(
            Vec3::new(p.x - 1.0, p.y, p.z - 1.0),
            Vec3::new(p.x + 1.0, p.y + 2.0, p.z + 1.0),
        );
        Some(sunrise_sim::pose::SizeAnswer::sized_box(
            self.1,
            sunrise_gameplay_common::game::dragon_common::Crystal::DIMENSIONS,
            p,
            vanilla,
        ))
    }
}

/// A client dragon replica projected from its canonical store base.
struct ClientDragonProjection<'a>(&'a sunrise_sim::store::base::EntityBase);

impl EntityProjection for ClientDragonProjection<'_> {
    fn projected_position(&self) -> Vec3 {
        self.0.position()
    }
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some([self.0.yaw, self.0.pitch])
    }
    fn projected_bounds(&self) -> Option<Aabb> {
        let p = self.0.position();
        Some(Aabb::new(
            Vec3::new(p.x - 8.0, p.y, p.z - 8.0),
            Vec3::new(p.x + 8.0, p.y + 8.0, p.z + 8.0),
        ))
    }
}

/// How a pick reads one body's rotation from its placed row, ticked replica base and saved level rotation; each rule needs only its own inputs.
trait ClientPickRule {
    /// The position is the centre of the replica's current bounds rather than its base.
    const CENTRED: bool = false;
    fn pick_rotation(
        body: Option<&Self>,
        base: Option<&EntityBase>,
        saved: impl FnOnce() -> [f32; 2],
    ) -> Option<[f32; 2]>;
}

macro_rules! base_turned_pick {
    ($($ty:ty),+ $(,)?) => {$(
        impl ClientPickRule for $ty {
            fn pick_rotation(
                body: Option<&Self>,
                base: Option<&EntityBase>,
                _saved: impl FnOnce() -> [f32; 2],
            ) -> Option<[f32; 2]> {
                body.and(base).map(|base| [base.yaw, base.pitch])
            }
        }
    )+};
}

base_turned_pick!(
    sunrise_sim::mobs::Mob,
    sunrise_sim::entities::ItemEntity,
    sunrise_sim::entities::ExperienceOrb,
    sunrise_sim::projectiles::Projectile,
    sunrise_sim::entities::ArmorStand,
    sunrise_gameplay_common::game::boats_common::Boat,
    sunrise_gameplay_common::game::minecarts::Minecart,
    sunrise_gameplay_common::game::dragon_common::Crystal,
    sunrise_gameplay_common::game::dragon_common::Dragon,
    sunrise_gameplay_common::game::lightning_common::Bolt,
    sunrise_sim::thrown_trident::ThrownTrident,
    sunrise_gameplay_common::game::end_state::EyeOfEnder,
);

macro_rules! own_turned_pick {
    ($($ty:ty),+ $(,)?) => {$(
        impl ClientPickRule for $ty {
            fn pick_rotation(
                body: Option<&Self>,
                _base: Option<&EntityBase>,
                _saved: impl FnOnce() -> [f32; 2],
            ) -> Option<[f32; 2]> {
                body.map(|body| body.rotation)
            }
        }
    )+};
}

own_turned_pick!(
    sunrise_gameplay_common::game::tnt_common::PrimedTnt,
    sunrise_gameplay_common::game::FallingBlock,
    sunrise_gameplay_common::game::fireworks::Rocket,
);

impl ClientPickRule for sunrise_sim::entities::ItemFrame {
    const CENTRED: bool = true;
    fn pick_rotation(
        body: Option<&Self>,
        _base: Option<&EntityBase>,
        _saved: impl FnOnce() -> [f32; 2],
    ) -> Option<[f32; 2]> {
        body.map(Self::entity_rotation)
    }
}

impl ClientPickRule for sunrise_sim::entities::Painting {
    const CENTRED: bool = true;
    fn pick_rotation(
        body: Option<&Self>,
        _base: Option<&EntityBase>,
        saved: impl FnOnce() -> [f32; 2],
    ) -> Option<[f32; 2]> {
        body.map(|body| [f32::from(body.facing) * 90.0, saved()[1]])
    }
}

macro_rules! base_yaw_saved_pitch_pick {
    ($($ty:ty),+ $(,)?) => {$(
        impl ClientPickRule for $ty {
            fn pick_rotation(
                body: Option<&Self>,
                base: Option<&EntityBase>,
                saved: impl FnOnce() -> [f32; 2],
            ) -> Option<[f32; 2]> {
                body.and(base).map(|base| [base.yaw, saved()[1]])
            }
        }
    )+};
}

base_yaw_saved_pitch_pick!(
    sunrise_gameplay_common::game::fangs_common::Fangs,
    sunrise_sim::entities::Cushion,
);

impl ClientPickRule for sunrise_gameplay_common::game::dragon_common::Breath {
    fn pick_rotation(
        _body: Option<&Self>,
        _base: Option<&EntityBase>,
        saved: impl FnOnce() -> [f32; 2],
    ) -> Option<[f32; 2]> {
        Some(saved())
    }
}

impl ClientPickRule
    for sunrise_gameplay_common::game::ominous_item_spawner_common::OminousItemSpawner
{
    fn pick_rotation(
        body: Option<&Self>,
        _base: Option<&EntityBase>,
        _saved: impl FnOnce() -> [f32; 2],
    ) -> Option<[f32; 2]> {
        body?.raw.as_deref().map(sunrise_sim::entity_nbt::rotation)
    }
}

impl ClientPickRule for sunrise_gameplay_common::game::fishing_common::Hook {
    fn pick_rotation(
        _body: Option<&Self>,
        _base: Option<&EntityBase>,
        _saved: impl FnOnce() -> [f32; 2],
    ) -> Option<[f32; 2]> {
        None
    }
}

/// A remote general row as an entity projection: its interpolated pose and catalog bounds.
struct RemoteGeneralProjection<'a>(
    &'a crate::game::client_side::remote_client::general::RemoteGeneral,
);

impl EntityProjection for RemoteGeneralProjection<'_> {
    fn projected_position(&self) -> Vec3 {
        let [x, y, z] = self.0.position;
        Vec3::new(x, y, z)
    }
    fn projected_rotation(&self) -> Option<[f32; 2]> {
        Some(self.0.rotation)
    }
    fn projected_bounds(&self) -> Option<Aabb> {
        Some(self.0.bounds())
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
