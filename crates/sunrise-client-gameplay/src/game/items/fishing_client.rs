use super::billboard_axes;
use crate::game::client_side::remote_objects::{Placement, Slot};
use crate::game::client_side::replicas::ReplicaColumn;
use mod_api::__private::entity_types as vt;
use sunrise_client::{gizmos::Line, mesher::Vertex};
use sunrise_core::geometry::{Vec3, trig};
use sunrise_gameplay_common::game::fishing_common::{
    Hook, State, bite_impulse, bounds, synchronized_random,
};
use sunrise_protocol::entity_data::Value;
use sunrise_sim::pose::Pose;
use sunrise_sim::store::{
    classes_generated::FishingHookC, family::Family, key::EntityKey, occupant::ClientOccupant,
    owner::EntityOwner,
};
use sunrise_world::stepped_interpolation::PosRot;

impl crate::game::ClientGame<'_> {
    /// FishingHookRenderer: camera-facing half-block quads centred on each bobber.
    pub(in crate::game) fn fishing_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        let hooks: Vec<glam::DVec3> = self
            .own_hook_position(lp, alpha)
            .into_iter()
            .chain(self.remote_hook_ends(lp, alpha).into_iter().map(|(h, _)| h))
            .collect();
        if hooks.is_empty() {
            return;
        }
        let Some(r) = self
            .client
            .gui
            .atlas
            .sprites
            .get("entity/fishing/fishing_hook")
            .copied()
        else {
            return;
        };
        // FishingHookRenderer.submit: turned by the camera's orientation.
        let [right, up] = billboard_axes(self.camera_orientation(lp));
        let s = 0.25;
        let uv = [[r.u0, r.v1], [r.u1, r.v1], [r.u1, r.v0], [r.u0, r.v0]];
        for p in hooks {
            let light = lp.common.lv.world.light(
                p.x.floor() as i32,
                p.y.floor() as i32,
                p.z.floor() as i32,
            );
            let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
            let corners = [
                p - right * s - up * s,
                p + right * s - up * s,
                p + right * s + up * s,
                p - right * s + up * s,
            ];
            for (v, uv) in corners.iter().zip(uv) {
                out.push(Vertex {
                    normal: [0; 4],
                    pos: (*v - camera).as_vec3().to_array(),
                    uv,
                    layer: 0,
                    color: 0xFFFF_FFFF,
                    light: packed,

                    glint_uv: [0.0, 0.0],
                });
            }
        }
    }
    /// This player's own hook (its key and wire id), found by the owner's UUID.
    fn own_hook_entry(&self, lp: &crate::game::ClientTurn) -> Option<(EntityKey, u32)> {
        let owner = self.client_own_profile_uuid()?;
        let (key, _) = self.common.own_hook(&lp.common, owner)?;
        let id = self.client.replica_store.view().base(key)?.id.get();
        Some((key, id))
    }
    fn hook_key_for_wire(&self, lp: &crate::game::ClientTurn, id: u32) -> Option<EntityKey> {
        let key = self
            .client
            .replicas
            .key_by_wire(mod_api::EntityId::new(id)?)?;
        lp.common.lv.bodies.hooks.contains(key).then_some(key)
    }
    fn own_hook_position(&self, lp: &crate::game::ClientTurn, alpha: f64) -> Option<glam::DVec3> {
        let (key, _) = self.own_hook_entry(lp)?;
        let at = self.client.replica_store.view().base(key)?.position();
        let old = self
            .client
            .replicas
            .live_pose(key)
            .map_or(at, |p| p.old_pos);
        let lerp = |a: f64, b: f64| a + (b - a) * alpha;
        Some(glam::DVec3::new(
            lerp(old.x, at.x),
            lerp(old.y, at.y),
            lerp(old.z, at.z),
        ))
    }
    pub(in crate::game) fn discard_own_hook(&mut self, lp: &mut crate::game::ClientTurn) {
        if let Some((_, id)) = self.own_hook_entry(lp) {
            self.retire_replica(lp, id as i32);
        }
    }
    fn set_hook_velocity(&mut self, key: EntityKey, velocity: Vec3) {
        let mut edit = self.client.replica_store.edit();
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(velocity);
        }
    }
    fn set_hook_velocity_y(&mut self, key: EntityKey, y: f64) {
        let Some(mut velocity) = self
            .client
            .replica_store
            .view()
            .base(key)
            .map(|b| b.velocity)
        else {
            return;
        };
        velocity.y = y;
        self.set_hook_velocity(key, velocity);
    }
    pub(in crate::game::client_side) fn clear_remote_hooks(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        if self.client.remote.is_some() {
            let wires: Vec<i32> = lp
                .common
                .lv
                .bodies
                .hooks
                .iter()
                .filter_map(|(key, _)| {
                    self.client
                        .replicas
                        .wire_of_key(key)
                        .map(|wire| wire.get() as i32)
                })
                .collect();
            for wire in wires {
                self.retire_replica(lp, wire);
            }
        }
    }
    /// The hooks drawn here, with their owners' ids (0 for this player's own).
    pub(in crate::game::client_side) fn hooks_status(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Vec<serde_json::Value> {
        let at = |p: Vec3| [p.x, p.y, p.z];
        let view = self.client.replica_store.view();
        let own = self.own_hook_entry(lp).and_then(|(key, id)| {
            let position = view.base(key)?.position();
            Some((id, 0, position))
        });
        let others = self
            .client
            .replicas
            .iter_hook_owners()
            .filter_map(|(key, meta)| {
                let wire = self.client.replicas.wire_of_key(key)?.get();
                let base = view.base(key)?;
                Some((wire, meta.owner, base.position()))
            });
        own.into_iter()
            .chain(others)
            .map(|(id, owner, p)| {
                serde_json::json!({"id": id, "kind": "minecraft:fishing_bobber", "owner": owner, "position": at(p)})
            })
            .collect()
    }
    /// The local hook's position and whether a fish is biting (`nibble > 0`).
    #[cfg(feature = "client")]
    pub(in crate::game) fn local_fishing_hook(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<(Vec3, bool)> {
        let (key, _) = self.own_hook_entry(lp)?;
        let position = self.client.replica_store.view().base(key)?.position();
        let hook = lp.common.lv.bodies.hooks.get(key)?;
        Some((position, hook.nibble > 0))
    }
    /// `FishingHook.onSyncedDataUpdated`: updates biting nibble/impulse and hooked entity state.
    pub(in crate::game::client_side) fn remote_hook_data(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
        values: &[(u8, i32, Value)],
    ) {
        if self.client.remote.is_none() {
            return;
        }
        let Some(key) = self.hook_key_for_wire(lp, id) else {
            return;
        };
        let Some(uuid) = self.client.replica_store.view().base(key).map(|b| b.uuid) else {
            return;
        };
        let time = self.level_data.game_time;
        let hooked = |value: &Value| match value {
            Value::Int(v) if *v > 0 => Some(State::Hooked(*v as u32 - 1)),
            _ => None,
        };
        for (index, _, value) in values {
            match value {
                Value::Bool(biting) if *index == FishingHookC::DATA_BITING.index() => {
                    if let Some(hook) = lp.common.lv.bodies.hooks.get_mut(key) {
                        hook.nibble = i32::from(*biting);
                    }
                    if *biting {
                        let impulse = bite_impulse(&mut synchronized_random(uuid, time));
                        self.set_hook_velocity_y(key, impulse);
                    }
                }
                value if *index == FishingHookC::DATA_HOOKED_ENTITY.index() => {
                    if let Some(state) = hooked(value)
                        && let Some(hook) = lp.common.lv.bodies.hooks.get_mut(key)
                    {
                        hook.state = state;
                    }
                }
                _ => {}
            }
        }
    }
    /// Other players' hooks as (hook, hand) endpoints this frame.
    pub(in crate::game) fn remote_hook_ends(
        &self,
        lp: &crate::game::ClientTurn,
        alpha: f64,
    ) -> Vec<(glam::DVec3, glam::DVec3)> {
        let lerp = |a: Vec3, b: Vec3| {
            glam::DVec3::new(
                a.x + (b.x - a.x) * alpha,
                a.y + (b.y - a.y) * alpha,
                a.z + (b.z - a.z) * alpha,
            )
        };
        let view = self.client.replica_store.view();
        self.client
            .replicas
            .iter_hook_owners()
            .filter_map(|(key, meta)| {
                let wire = self.client.replicas.wire_of_key(key)?.get();
                if self.hides_as_camera(lp, wire) {
                    return None;
                }
                let _ = lp.common.lv.bodies.hooks.get(key)?;
                let hook_base = view.base(key)?;
                let owner_key = self.client.replicas.key_by_wire_i32(meta.owner as i32)?;
                let owner = lp.common.lv.bodies.mobs.get(owner_key)?;
                let base = view.base(owner_key)?;
                let pose = self.client.replicas.live_pose(owner_key)?;
                let feet = lerp(pose.old_pos, base.position());
                let body = mod_api::client::camera::lerp(
                    alpha as f32,
                    pose.old_living().body_yaw,
                    owner.body_yaw,
                );
                let angle = f64::from(body * (std::f64::consts::PI / 180.0) as f32);
                let (sin, cos) = (f64::from(trig::sin(angle)), f64::from(trig::cos(angle)));
                // The right arm; a crouching owner's eyes are lower.
                let eye = owner.eye_y(base) - base.position().y;
                let hand = feet
                    + glam::DVec3::new(
                        -cos * 0.35 - sin * 0.8,
                        eye - 0.45,
                        -sin * 0.35 + cos * 0.8,
                    );
                let hook_pos = hook_base.position();
                let hook_old = self
                    .client
                    .replicas
                    .live_pose(key)
                    .map_or(hook_pos, |pose| pose.old_pos);
                Some((lerp(hook_old, hook_pos), hand))
            })
            .collect()
    }
    /// `Entity.lerpMotion` for a server-tracked hook between tracker updates.
    pub(in crate::game::client_side) fn remote_hook_motion(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
        v: Vec3,
    ) -> bool {
        if self.client.remote.is_none() {
            return false;
        }
        let Some(key) = self.hook_key_for_wire(lp, id) else {
            return false;
        };
        self.set_hook_velocity(key, v);
        true
    }
    /// `FishingHook.handleEntityEvent` 31: `pullEntity(hookedIn)` drags what the hook holds towards the owner, if this client simulates it.
    pub(in crate::game::client_side) fn remote_hook_pull(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        if self.client.remote.is_none() {
            return;
        }
        let Some(key) = self.hook_key_for_wire(lp, id) else {
            return;
        };
        let view = self.client.replica_store.view();
        let hooked = lp.common.lv.bodies.hooks.get(key).map(|h| h.state);
        let at = view.base(key).map(|b| b.position());
        let owner = match self.client.replicas.hook_owner(key) {
            None => lp.common.pl.player.as_ref().map(|p| p.position),
            Some(meta) => self
                .client
                .replicas
                .key_by_wire_i32(meta.owner as i32)
                .and_then(|owner_key| view.base(owner_key))
                .map(|b| b.position()),
        };
        let (Some(State::Hooked(hooked)), Some(at), Some(owner)) = (hooked, at, owner) else {
            return;
        };
        if !self.client_can_simulate_movement(lp, hooked) {
            return;
        }
        let pull = Vec3::new(
            (owner.x - at.x) * 0.1,
            (owner.y - at.y) * 0.1,
            (owner.z - at.z) * 0.1,
        );
        let local = self.client.remote.as_ref().map(|r| r.entity_id);
        if local == Some(hooked as i32) {
            if let Some(p) = lp.common.pl.player.as_mut() {
                p.velocity = p.velocity.add_vector(pull);
            }
        } else if let Some(key) = self.client.replicas.key_by_wire_i32(hooked as i32) {
            self.add_replica_velocity(key, pull);
        }
    }
    fn add_replica_velocity(&mut self, key: EntityKey, delta: Vec3) {
        let Some(velocity) = self
            .client
            .replica_store
            .view()
            .base(key)
            .map(|b| b.velocity)
        else {
            return;
        };
        self.set_hook_velocity(key, velocity.add_vector(delta));
    }
    pub(in crate::game::client_side) fn remove_remote_hook(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        if self.client.remote.is_some() && self.hook_key_for_wire(lp, id).is_some() {
            self.retire_replica(lp, id as i32);
        }
    }
    /// `FishingHookRenderer.getPlayerHandPos`: on the near plane in first
    /// person, beside the body otherwise.
    pub(in crate::game) fn rod_hand_position(
        &self,
        lp: &crate::game::ClientTurn,
        alpha: f64,
    ) -> Option<glam::DVec3> {
        let p = lp.common.pl.player.as_ref()?;
        let right_arm = self.main_hand_rod(lp) != self.client.settings.main_hand_left;
        let invert: f32 = if right_arm { 1.0 } else { -1.0 };
        let swing = trig::sin(f64::from(
            lp.common.pl.swing.animation(alpha as f32).sqrt() * std::f32::consts::PI,
        ));
        let feet = self.common.previous_position.lerp(p.position, alpha);
        let eye = glam::DVec3::new(feet.x, feet.y + f64::from(p.dimensions.eye_height), feet.z);
        if self.client.camera_type.is_first_person() {
            let fov = self.client.settings.fov as i32 as f32;
            Some(eye + near_plane_hand(self.near_plane(), fov, invert, swing))
        } else {
            let model = self.client.player_model.as_ref()?;
            let (key, _) = self.client.replicas.local()?;
            let old = self.client.replicas.old_living(key)?;
            let body = mod_api::client::camera::lerp(alpha as f32, old.body_yaw, model.body_yaw);
            let angle = f64::from(body * (std::f64::consts::PI / 180.0) as f32);
            let (sin, cos) = (f64::from(trig::sin(angle)), f64::from(trig::cos(angle)));
            let right = f64::from(invert) * 0.35;
            let crouch = if p.pose == Pose::Crouching {
                -0.1875
            } else {
                0.0
            };
            Some(
                eye + glam::DVec3::new(
                    -cos * right - sin * 0.8,
                    crouch - 0.45,
                    -sin * right + cos * 0.8,
                ),
            )
        }
    }
    /// `FishingHook.recreateFromPacket` on `slot`'s replica, own and remote hooks alike; `Refused` when the owner is neither this player nor a loaded one.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game::client_side) fn place_remote_hook(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: Slot,
        id: u32,
        uuid: [i32; 4],
        at: Vec3,
        velocity: Vec3,
        owner: i32,
    ) -> Placement {
        let own = self.client.remote.as_ref().map(|r| r.entity_id) == Some(owner);
        if !own && !self.is_loaded_player(owner) {
            return Placement::Refused;
        }
        if let Slot::Added(replica, key) = slot
            && !self.is_constructing_replica(replica, key)
        {
            return Placement::Refused;
        }
        if own && let Some((_, old)) = self.own_hook_entry(lp) {
            self.retire_replica(lp, old as i32);
        }
        let Some((replica, key)) = self.slot_replica_with_uuid(
            lp,
            slot,
            id,
            uuid,
            vt::FISHING_BOBBER,
            at,
            [0.0, 0.0],
            bounds(at),
        ) else {
            return Placement::Refused;
        };
        let mut hook = Hook::remote(at);
        if own {
            hook.owner_ref = self.client_own_profile_uuid().map(EntityOwner::new);
        }
        lp.common.lv.bodies.hooks.insert(key, hook);
        if let Err(err) = self.client.replicas.finish_placement_for(
            replica,
            key,
            ReplicaColumn::Body(Family::Hook),
        ) {
            log::warn!("Sunrise: remote hook placement failed: {err}");
            lp.common.lv.bodies.hooks.remove(key);
            return Placement::Refused;
        }
        self.set_hook_velocity(key, velocity);
        if !own {
            self.client
                .replicas
                .register_remote_hook_owner(key, owner as u32);
        }
        Placement::Placed
    }
    /// `FishingHook.getPlayerOwner`: the owner `wire` is a loaded player.
    fn is_loaded_player(&self, wire: i32) -> bool {
        self.client
            .replicas
            .key_by_wire_i32(wire)
            .and_then(|key| self.client.replica_store.view().base(key))
            .is_some_and(|base| !base.is_removed() && base.kind == vt::PLAYER)
    }
    /// `FishingHook.tick` for a replica hook; its store random is copied out and back in order.
    fn tick_hook_replica(&mut self, lp: &mut crate::game::ClientTurn, key: EntityKey) {
        let Some(base) = self.client.replica_store.view().base(key) else {
            return;
        };
        let (id, uuid, position, velocity) =
            (base.id.get(), base.uuid, base.position(), base.velocity);
        let Some(mut hook) = lp.common.lv.bodies.hooks.remove(key) else {
            return;
        };
        hook.previous = position;
        let entity = PosRot {
            position: position.components(),
            yaw: hook.yaw,
            pitch: hook.pitch,
        };
        let stepped = hook.lerp.step(entity, |_| true).map_or(position, |p| {
            Vec3::new(p.position[0], p.position[1], p.position[2])
        });
        let hook_owner = self.client.replicas.hook_owner(key);
        let own = hook_owner.is_none();
        let owner = match hook_owner {
            None => lp.common.pl.player.as_ref().map(|p| p.position),
            Some(meta) => self
                .client
                .replicas
                .key_by_wire_i32(meta.owner as i32)
                .filter(|&owner_key| lp.common.lv.bodies.mobs.contains(owner_key))
                .and_then(|owner_key| self.client.replica_store.view().base(owner_key))
                .map(|base| base.position()),
        };
        let mut random = self
            .client
            .replica_store
            .random_mut(key)
            .expect("a live hook has its random")
            .clone();
        let mut sync =
            (hook.nibble > 0).then(|| synchronized_random(uuid, self.level_data.game_time));
        let (at, motion, state, ground) = self.client_hook_step(
            lp,
            id,
            owner,
            own,
            (
                stepped,
                velocity,
                hook.state,
                std::mem::take(&mut hook.ground),
            ),
            &mut random,
            sync.as_mut(),
        );
        *self
            .client
            .replica_store
            .random_mut(key)
            .expect("a live hook has its random") = random;
        self.client
            .replica_store
            .edit()
            .set_position(ClientOccupant(key), at);
        self.set_hook_velocity(key, motion);
        hook.state = state;
        hook.ground = ground;
        hook.lerp
            .apply_predicted_movement(at.subtract(stepped).components(), |_| true);
        lp.common.lv.bodies.hooks.insert(key, hook);
    }
    /// `FishingHook.tick` on a client: expires stale remote hooks and steps all hook replicas.
    pub(in crate::game::client_side) fn tick_remote_hooks(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        if self.client.remote.is_none() {
            return;
        }
        let expired: Vec<i32> = self
            .client
            .replicas
            .iter_hook_owners()
            .filter_map(|(key, meta)| {
                let hook = lp.common.lv.bodies.hooks.get_mut(key)?;
                hook.life = if hook.ground.on_ground {
                    hook.life + 1
                } else {
                    0
                };
                let gone =
                    !self.is_loaded_player(meta.owner as i32) || hook.life >= i32::from(HOOK_LIFE);
                gone.then(|| self.client.replicas.wire_of_key(key))
                    .flatten()
                    .map(|wire| wire.get() as i32)
            })
            .collect();
        for wire in expired {
            self.retire_replica(lp, wire);
        }
        let hook_keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .hooks
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in hook_keys {
            self.tick_hook_replica(lp, key);
        }
    }
    /// FishingHookRenderer: each line, 16 black `lines` segments sagging
    /// from a quarter block above the hook to the rod in its owner's hand,
    /// `width` pixels wide (`Window.getAppropriateLineWidth`).
    pub(in crate::game) fn fishing_line(
        &self,
        lp: &crate::game::ClientTurn,
        alpha: f64,
        size: [u32; 2],
    ) -> Vec<Line> {
        let own = self
            .own_hook_position(lp, alpha)
            .zip(self.rod_hand_position(lp, alpha));
        let width = sunrise_client::gfx::outline_width(size[0]);
        let mut lines = Vec::new();
        for (hook, hand) in own.into_iter().chain(self.remote_hook_ends(lp, alpha)) {
            let offset = (hand - (hook + glam::DVec3::new(0.0, 0.25, 0.0))).as_vec3();
            let point = |a: f32| {
                let y = offset.y * (a * a + a) * 0.5 + 0.25;
                hook + glam::Vec3::new(offset.x * a, y, offset.z * a).as_dvec3()
            };
            lines.extend((0..16).map(|i| Line {
                start: point(i as f32 / 16.0).to_array(),
                end: point((i + 1) as f32 / 16.0).to_array(),
                color: 0xFF00_0000,
                width,
            }));
        }
        lines
    }
    /// Client-side bobber collision response without server tables or sound/event writes.
    pub(in crate::game) fn client_move_bobber_response(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
        position: Vec3,
        ground: &mut sunrise_world::ground_support::GroundState,
        wanted: Vec3,
        moved: Vec3,
        velocity: &mut Vec3,
    ) {
        use sunrise_items::equipment::{BODY, SADDLE};
        let level = self.native_client_level();
        let side = sunrise_gameplay_common::game::native_surface::GameSide {
            dim: lp.common.lv.dim(),
            game_time: self.level_data.game_time,
            level,
            facts: self.common.res.facts(),
            biomes: self.common.res.biomes(),
            biome_zoom: self.client.streaming.biome_zoom,
            behaviours: self.common.res.behaviours(),
            tables: sunrise_gameplay_common::game::native_block_tables::BlockTables::new(
                &self.common.res,
                &self.common.pack,
            ),
            features: match &self.client.remote {
                Some(remote) => &remote.features,
                None => sunrise_gameplay_common::game::tables::default_client_features(),
            },
            items: self.common.res.items(),
            damage_types: &self.common.health_resources.damage,
            player_equipment: [
                lp.common.pl.inventory[lp.common.pl.selected].as_ref(),
                lp.common.pl.offhand.as_ref(),
                lp.common.pl.armor[3].as_ref(),
                lp.common.pl.armor[2].as_ref(),
                lp.common.pl.armor[1].as_ref(),
                lp.common.pl.armor[0].as_ref(),
                lp.common.pl.equipment.get(BODY),
                lp.common.pl.equipment.get(SADDLE),
            ],
            hit_borrows: sunrise_gameplay_common::game::native_surface::HitBorrows {
                living_types: self.common.res.living_type_keys(),
                attributes: self.common.motion.attributes(),
                player_effects: &lp.common.pl.potion_effects,
                player_uuid: None,
                player_incarnation: self.local_player_incarnation(),
                player_attachments: Some(&*lp.pl.attachments),
                entity_attachments: &self.common.entity_attachments,
            },
            tag_items: self
                .client
                .remote
                .as_ref()
                .and_then(|remote| remote.tags.as_ref()),
        };
        let motion = sunrise_sim::motion::BodyMotion {
            world: &lp.common.lv.world,
            collision: self.common.collision,
            facts: self.common.res.facts(),
            blocks: Some(&self.common.res.motion().blocks),
            context: &self.common.loop_context,
            side: Some(&side),
        };
        motion.record_move(
            sunrise_sim::motion::BodyCollision {
                footprint: (position, bounds(position)),
                movement: (wanted, moved),
                authoritative: false,
                context: sunrise_sim::motion::BodyMotion::entity_context(id, position),
                subject: None,
            },
            ground,
        );
        let effect = motion.legacy_contact(position, ground);
        let entity = (id, "minecraft:fishing_bobber");
        let response = motion.restitute(
            entity,
            sunrise_sim::motion::BodyMove {
                wanted,
                moved,
                effect,
            },
            f64::from(0.03_f32),
            0.98_f32,
            *velocity,
            0.0,
        );
        *velocity = response.velocity;
        motion.apply_block_speed(position, velocity);
        motion.step_on(entity, (position, bounds(position)), ground, velocity);
    }
}

/// `FishingHook.tick` discards a hook that has rested on the ground this many ticks.
const HOOK_LIFE: u16 = 1200;

/// `FishingHookRenderer.getPlayerHandPos` in first person, from the eye: the camera's
/// `getNearPlane(fov).getPointOnPlane(invert * 0.525, -0.1)` scaled by 960 / fov, then
/// `Vec3.yRot(swing * 0.5)` and `xRot(-swing * 0.7)`.
pub(in crate::game) fn near_plane_hand(
    plane: sunrise_client::camera::NearPlane,
    fov: f32,
    invert: f32,
    swing: f32,
) -> glam::DVec3 {
    let point = glam::DVec3::from_array(plane.point_on_plane(invert * 0.525, -0.1))
        * (960.0 / f64::from(fov));
    let (s, c) = (
        f64::from(trig::sin(f64::from(swing * 0.5))),
        f64::from(trig::cos(f64::from(swing * 0.5))),
    );
    let point = glam::DVec3::new(
        point.x * c + point.z * s,
        point.y,
        point.z * c - point.x * s,
    );
    let (s, c) = (
        f64::from(trig::sin(f64::from(-swing * 0.7))),
        f64::from(trig::cos(f64::from(-swing * 0.7))),
    );
    glam::DVec3::new(
        point.x,
        point.y * c + point.z * s,
        point.z * c - point.y * s,
    )
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
mod hooked_target_tests {
    use super::*;
    use crate::game::client_side::native_render_pair_tests::spawn_entity;
    use sunrise_core::random::LegacyRandom;

    #[test]
    #[ignore = "daily"]
    fn a_bobber_hooked_into_a_replica_rides_it_at_four_fifths_of_its_height() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                spawn_entity(game, lp, "minecraft:cow", 77, [4.0, 70.0, 6.0], 0);
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let start = (
                    Vec3::new(1.0, 80.0, 1.0),
                    Vec3::new(0.1, 0.2, 0.3),
                    State::Hooked(77),
                    Default::default(),
                );
                let mut random = LegacyRandom::new(7);
                let (at, velocity, state, _) =
                    game.client_hook_step(lp, 1, None, false, start, &mut random, None);
                assert_eq!((at.x, at.z), (4.0, 6.0));
                assert!(
                    (at.y - (70.0 + 1.4 * 0.8)).abs() < 1e-6,
                    "bobber at {}",
                    at.y
                );
                assert_eq!(velocity, Vec3::ZERO);
                assert_eq!(state, State::Hooked(77));
            });
        });
    }
}
