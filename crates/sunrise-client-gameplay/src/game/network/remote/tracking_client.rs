use super::*;
use crate::game::client_side::{
    replica_facts::EndpointFact,
    replicas::{LivePose, ReplicaColumn, ReplicaId},
};
use mod_api::{__private::entity_types as vt, EntityId, EntityTypeKey};
use sunrise_client::particles::TrackingBody;
use sunrise_core::geometry::Aabb;
use sunrise_sim::{
    lan::track::settings::kind_by_name,
    mobs::MobSyncedWork,
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        classes_generated::kind_spec,
        cold::ColdBase,
        entity_store::FamilyBody,
        family::Family,
        key::EntityKey,
    },
};

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `recreateFromPacket`: yRot and xRot from the packet, the body and head
    /// both at its head yaw (LivingEntity).
    #[allow(dead_code)]
    pub(in crate::game) fn client_attachment_entity_exists(&self, holder: Holder) -> bool {
        self.client
            .remote
            .as_ref()
            .is_some_and(|remote| match holder {
                Holder::Entity(id) => self.client.has_remote_replica(id as i32),
                Holder::Player(uuid) => {
                    remote.profile == uuid || remote.level_players.values().any(|p| *p == uuid)
                }
                _ => false,
            })
    }

    pub(in crate::game::client_side) fn detach_remote_tracking_entity(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
    ) {
        let target = TrackingTarget::Entity(id);
        if self.client.particles.0.has_tracking_target(target) {
            let last_body = self.remote_entity_tracking_body(lp, id);
            self.client
                .particles
                .0
                .detach_tracking_target(target, || last_body);
        }
    }
    /// The current entity position and dimensions used by `TrackingEmitter.tick`.
    /// Read body copies rather than the network position of an interpolated entity.
    pub(in crate::game::client_side) fn remote_entity_tracking_body(
        &self,
        lp: &crate::game::ClientTurn,
        id: i32,
    ) -> Option<TrackingBody> {
        let remote = self.client.remote.as_ref()?;
        if let Some(row) = remote.general.rows.get(&id) {
            let (width, height) = sunrise_gameplay_common::game::general::general_type_catalog()
                .dimensions(row.type_slot);
            return Some(TrackingBody {
                feet: row.position,
                width,
                height,
            });
        }
        let (kind, last_position) = self.client.tracked(id)?;
        let eid = id as u32;
        let key = self.client.replicas.key_by_wire_i32(id);
        let view = self.client.replica_store.view();
        // The dragon's render and motion body is separate from its mob row.
        if kind != "minecraft:ender_dragon"
            && (kind == "minecraft:player" || self.common.res.mob_types().contains_key(kind))
            && let Some(key) = key
            && let Some(mob) = lp.common.lv.bodies.mobs.get(key)
            && let Some(base) = view.base(key)
        {
            return Some(mob_tracking_body(mob, base));
        }
        if let Some(entity) = self.client.interactions.get(&id) {
            let Vec3 { x, y, z } = entity.position;
            return Some(TrackingBody {
                feet: [x, y, z],
                width: f64::from(entity.width),
                height: f64::from(entity.height),
            });
        }
        let (mut width, mut height) = self
            .common
            .res
            .rest()
            .spawner_types
            .get(kind)?
            .entity_dimensions();
        let feet = match kind {
            "minecraft:ender_dragon" => {
                let key = key.filter(|&key| lp.common.lv.bodies.dragons.contains(key))?;
                self.replica_position(key)?
            }
            "minecraft:armor_stand" => {
                let key = key?;
                let stand = lp.common.lv.bodies.armor_stands.get(key)?;
                (width, height) = sunrise_gameplay_common::game::entity::armor_stand_size(stand);
                self.replica_position(key)?
            }
            "minecraft:area_effect_cloud" => {
                let cloud = self
                    .client
                    .remote_clouds
                    .iter()
                    .find(|cloud| cloud.id == eid)?;
                width = f64::from(cloud.radius * 2.0);
                cloud.at
            }
            "minecraft:splash_potion"
            | "minecraft:lingering_potion"
            | "minecraft:experience_bottle"
            | "minecraft:fishing_bobber" => self.replica_position(key?)?,
            _ => self
                .display(id)
                .map(|display| display.position().to_array())
                .or_else(|| self.remote_simulated_entity_position(lp, id))
                .unwrap_or(last_position),
        };
        Some(TrackingBody {
            feet,
            width,
            height,
        })
    }

    /// Current simulated position of a client-mirrored entity (excluding server-only `others`).
    pub(in crate::game::client_side) fn remote_simulated_entity_position(
        &self,
        lp: &crate::game::ClientTurn,
        id: i32,
    ) -> Option<[f64; 3]> {
        if let Some(row) = self
            .client
            .remote
            .as_ref()
            .and_then(|r| r.general.rows.get(&id))
        {
            return Some(row.position);
        }
        if let Some(entity) = self.client.interactions.get(&id) {
            return Some([entity.position.x, entity.position.y, entity.position.z]);
        }
        if let Some(display) = self.display(id) {
            return Some(display.position().to_array());
        }
        let eid = u32::try_from(id).ok()?;
        if let Some(key) = self.client.replicas.key_by_wire_i32(id) {
            let view = self.client.replica_store.view();
            if let Some(base) = view.base(key) {
                let bodies = &lp.common.lv.bodies;
                let has_body = bodies.mobs.contains(key) || bodies.projectiles.contains(key);
                match kind_spec(base.kind).map(|spec| spec.family) {
                    Some(Family::Other) if !has_body => {}
                    Some(Family::ItemFrame | Family::Painting) => {
                        let Vec3 { x, y, z } = view.bounds(key)?.center();
                        return Some([x, y, z]);
                    }
                    _ => {
                        let Vec3 { x, y, z } = base.position();
                        return Some([x, y, z]);
                    }
                }
            }
        }
        for (dragon_key, dragon) in lp.common.lv.bodies.dragons.iter() {
            if let Some(dragon_id) = self.client.replicas.wire_of_key(dragon_key)
                && let Some(part) = sunrise_gameplay_common::game::dragon_common::dragon_part_index(
                    dragon_id.get(),
                    eid,
                )
            {
                let p = dragon.parts[part].0;
                return Some([p.x, p.y, p.z]);
            }
        }
        if let Some(c) = self.client.remote_clouds.iter().find(|c| c.id == eid) {
            return Some(c.at);
        }
        None
    }
    #[sunrise_mod_api_macros::replaceable]
    pub fn spawn_entity(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        kind: &str,
        position: [f64; 3],
        rotation: [f32; 3],
    ) {
        let uuid = self
            .client
            .remote
            .as_ref()
            .and_then(|r| r.level_entity_uuids.get(&id))
            .copied()
            .map(sunrise_sim::lan::playerdata::uuid_ints)
            .unwrap_or_default();
        self.spawn_entity_with_uuid(lp, id, uuid, kind, position, rotation);
    }

    /// `spawn_entity` with the UUID given, so the store carries it from the first tick; the admitted replica's key.
    pub fn spawn_entity_with_uuid(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        uuid: [i32; 4],
        kind: &str,
        position: [f64; 3],
        rotation: [f32; 3],
    ) -> Option<EntityKey> {
        self.detach_remote_tracking_entity(lp, id);
        let [yaw, pitch, head] = rotation;
        let at = Vec3::new(position[0], position[1], position[2]);
        let tracked_yaw = if yaw.is_finite() { yaw } else { 0.0 };
        let tracked_pitch = if pitch.is_finite() {
            // fallback: Entity.setXRot clamps to -90..90 and discards a non-finite value
            (pitch % 360.0).clamp(-90.0, 90.0)
        } else {
            0.0
        };
        let mob_type = if kind == "minecraft:ender_dragon" {
            None
        } else if kind == "minecraft:player" {
            self.client
                .remote
                .as_ref()
                .and_then(|r| r.player_type.clone())
        } else {
            self.common.res.mob_types().get(kind).cloned()
        };
        let mob_kind_key = mob_type.as_ref().map(|t| t.type_key);
        let is_mob_body = mob_type.is_some() && kind != "minecraft:player";
        self.retire_replica(lp, id);
        let mob = mob_type.map(|t| {
            // The window's copy of the server's mob: no mod part goals —
            // their `register_goals` ran on the authoritative side (#1077).
            let mut mob =
                Mob::remote_with_random(t, head, sunrise_sim::mobs::entity_random(id as u32, at));
            super::super::remote_mob_data::client_defaults(&mut mob);
            if kind == "minecraft:player"
                && let Some(r) = self.client.remote.as_ref()
            {
                mob.extra.spectator = r.remote_player_info_game_mode(id) == Some(SPECTATOR);
            }
            mob
        });
        let bounds = mob
            .as_ref()
            .map_or_else(|| self.spawn_bounds(kind, at), |mob| mob.bounds_at(at));
        let admitted = self.admit_replica(
            id,
            kind,
            mob_kind_key,
            is_mob_body,
            uuid,
            mob.as_ref(),
            bounds,
            at,
            [tracked_yaw, tracked_pitch, head],
        );
        if let Some((replica, key)) = admitted {
            if kind == "minecraft:ender_dragon" {
                if self.spawn_remote_dragon_for(lp, replica, key, position, yaw)
                    && let Some(d) = lp.common.lv.bodies.dragons.get_mut(key)
                {
                    d.head_yaw = head;
                }
            } else if kind == "minecraft:experience_orb" {
                // Its value (ExperienceOrb.DATA_VALUE) follows in SetEntityData.
                lp.common
                    .lv
                    .bodies
                    .orbs
                    .insert(key, ExperienceOrb::new(at, 1));
                if let Err(err) = self.client.replicas.finish_placement_for(
                    replica,
                    key,
                    ReplicaColumn::Body(Family::Orb),
                ) {
                    log::warn!(
                        "Sunrise: failed to finish placement for entity {id} ({kind}): {err}"
                    );
                    lp.common.lv.bodies.orbs.remove(key);
                }
            } else if kind == "minecraft:item" {
                self.spawn_item_body(lp, replica, key, id, at);
            } else if kind == "minecraft:marker" {
                if let Err(err) =
                    self.client
                        .replicas
                        .finish_placement_for(replica, key, ReplicaColumn::BaseOnly)
                {
                    log::warn!(
                        "Sunrise: failed to finish placement for entity {id} ({kind}): {err}"
                    );
                }
            } else if let Some(mut mob) = mob {
                if mob.species() == sunrise_sim::mobs::Species::Shulker
                    && let Some(mut base) = self.client.replica_store.base(key).copied()
                {
                    sunrise_sim::mobs::shulker::snap_spawn(&mut mob, &mut base);
                    let snapped = base.position();
                    let mut edit = self.client.replica_store.edit();
                    edit.set_position(ClientOccupant(key), snapped);
                    edit.commit();
                    if let Some(pose) = self.client.replicas.live_pose_mut(key) {
                        pose.old_pos = snapped;
                        pose.old_body_yaw = 0.0;
                    }
                }
                lp.common.lv.bodies.mobs.insert(key, mob);
                if let Err(err) = self.client.replicas.finish_placement_for(
                    replica,
                    key,
                    ReplicaColumn::Body(Family::Mob),
                ) {
                    log::warn!(
                        "Sunrise: failed to finish placement for entity {id} ({kind}): {err}"
                    );
                    lp.common.lv.bodies.mobs.remove(key);
                }
            }
        }
        if let Some(r) = self.client.remote.as_mut() {
            r.synced_attributes.remove(&id);
        }
        admitted.map(|(_, key)| key)
    }

    /// `ItemEntity(EntityType, Level)` on `recreateFromPacket`: the body exists from AddEntity with an empty stack, and its data sets the stack.
    fn spawn_item_body(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        replica: ReplicaId,
        key: EntityKey,
        id: i32,
        at: Vec3,
    ) {
        // ItemEntity's constructor draws bobOffs from the item's own random.
        let mut random = EntityRandom::own(sunrise_sim::motion::entity_random(id as u32, at));
        let bob = crate::game::client_side::item_entities_client::bob_offset(
            at,
            random.next_float(),
            self.common.clock.still(),
        );
        if let Some(slot) = self.client.replica_store.random_mut(key) {
            *slot = random;
        }
        let empty = ItemStack::new("minecraft:air", 0);
        lp.common
            .lv
            .bodies
            .items
            .insert(key, ItemEntity::new(empty, at, bob));
        if let Err(err) = self.client.replicas.finish_placement_for(
            replica,
            key,
            ReplicaColumn::Body(Family::Item),
        ) {
            log::warn!(
                "Sunrise: failed to finish placement for entity {id} (minecraft:item): {err}"
            );
            lp.common.lv.bodies.items.remove(key);
        }
    }

    /// The feet position of the replica under storage key `key`, as the store holds it.
    fn replica_position(&self, key: EntityKey) -> Option<[f64; 3]> {
        let Vec3 { x, y, z } = self.client.replica_store.view().base(key)?.position();
        Some([x, y, z])
    }

    /// The box a replica has before its family sizes it: the kind's spawner dimensions around `at`.
    fn spawn_bounds(&self, kind: &str, at: Vec3) -> Aabb {
        let (width, height) = self
            .common
            .res
            .rest()
            .spawner_types
            .get(kind)
            .map_or((0.0, 0.0), |t| t.entity_dimensions());
        let half = width / 2.0;
        Aabb::new(
            Vec3::new(at.x - half, at.y, at.z - half),
            Vec3::new(at.x + half, at.y + height, at.z + half),
        )
    }

    /// `ClientLevel.addEntity`: the replica takes its storage key, pose and endpoint facts under `wire`.
    fn admit_replica(
        &mut self,
        wire: i32,
        kind: &str,
        mob_kind_key: Option<EntityTypeKey>,
        is_mob_body: bool,
        uuid: [i32; 4],
        mob: Option<&Mob>,
        bounds: Aabb,
        at: Vec3,
        [yaw, pitch, head]: [f32; 3],
    ) -> Option<(ReplicaId, EntityKey)> {
        let id = EntityId::from_wire(wire)?;
        let Some(kind_key) = vt::vanilla_key(kind)
            .or(mob_kind_key)
            .or_else(|| mod_api::__private::resolved_entity_type_key(kind))
            .or_else(|| kind_by_name(kind))
        else {
            log::warn!("Sunrise: entity {wire} of unknown type {kind} has no replica");
            return None;
        };
        let mut base = EntityBase::new(id, kind_key, uuid, at, DEFAULT_MAX_AIR);
        base.yaw = yaw;
        base.pitch = pitch;
        let mut cold = ColdBase::new();
        let mut body = FamilyBody::for_entity(
            base.kind,
            mob.is_some(),
            sunrise_sim::projectiles::thrown_type(kind).is_some(),
        );
        if let Some(mob) = mob {
            // The constructor's air, health and gravity hold until the first SetEntityData.
            MobSyncedWork::for_mob(mob, None).install(mob, &mut base, &mut cold, &mut body);
        }
        let key = match self
            .client
            .replica_store
            .edit()
            .spawn_with_body(base, cold, bounds, body, true)
        {
            Ok(key) => key,
            Err(clash) => {
                log::warn!("Sunrise: entity {wire} has no replica: {clash:?}");
                return None;
            }
        };
        let (replica, _) = self
            .client
            .replicas
            .attach(&mut self.client.replica_serials, id, key);
        let mut pose = LivePose::new(at, yaw, pitch);
        pose.head_yaw = head;
        pose.old_head_yaw = head;
        pose.old_body_yaw = head;
        self.client.replicas.set_live_pose(key, pose);
        let traits = kind_spec(kind_key).map(|spec| spec.traits);
        self.client.endpoint_facts.insert(
            replica,
            key,
            EndpointFact {
                is_player: kind_key == vt::PLAYER,
                is_mob: traits.map_or(is_mob_body, |t| t.is_mob),
                ..EndpointFact::new(kind_key)
            },
        );
        Some((replica, key))
    }
}
