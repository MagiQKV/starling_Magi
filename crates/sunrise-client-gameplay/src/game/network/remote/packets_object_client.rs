use super::*;

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `C::AddEntity`: discard the id's previous occupant, then insert this replica.
    pub(in crate::game::client_side) fn apply_add_entity_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::AddEntity,
    ) {
        let kind = self
            .client
            .remote
            .as_ref()
            .and_then(|r| {
                r.builtin
                    .get("minecraft:entity_type")?
                    .name(p.kind)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        self.add_entity_of_kind(lp, p, &kind);
    }

    /// `addEntity` (see `entities/lightning.rs`) of `p` as the entity type `kind` names: one replica, admitted once and placed by its family.
    pub(in crate::game::client_side) fn add_entity_of_kind(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::AddEntity,
        kind: &str,
    ) {
        // `createEntityFromPacket`: an unlisted PlayerInfo still supplies its profile.
        if kind == "minecraft:player"
            && !self
                .client
                .remote
                .as_ref()
                .is_some_and(|r| r.tab_players.contains_key(&p.uuid))
        {
            log::warn!(
                "Server attempted to add a player before PlayerInfo ({:032x})",
                p.uuid
            );
            return;
        }
        let rotation = [p.yaw, p.pitch, p.head_yaw].map(sunrise_protocol::buf::unpack_degrees);
        // ClientLevel.addEntity: discard any existing occupant before inserting the new replica (#6871).
        let occupied = self.client.replicas.key_by_wire_i32(p.id).is_some()
            || self.client.remote.as_ref().is_some_and(|r| {
                r.level_entity_uuids.contains_key(&p.id) || r.general.rows.contains_key(&p.id)
            });
        if occupied {
            self.apply_remove_entities_packet(lp, play::RemoveEntities { ids: vec![p.id] });
        } else {
            self.detach_camera_if_matching(lp, |cam_id| cam_id == p.id);
            self.client.audio.0.remove_sound_entity(p.id as u32);
        }
        // EntityLookup.add: an entity whose UUID another live entity holds is dropped.
        if self.client.remote.as_ref().is_some_and(|r| {
            r.level_uuids
                .get(&p.uuid)
                .is_some_and(|holder| *holder != p.id)
        }) {
            log::warn!("Duplicate entity UUID {:032x}: {}", p.uuid, p.id);
            return;
        }
        if let Some(r) = self.client.remote.as_mut() {
            r.ticked_before_player.remove(&(p.id as u32));
            r.level_player_textures.remove(&p.id);
            r.level_player_infos.remove(&p.id);
            if let Some(old_uuid) = r.level_entity_uuids.insert(p.id, p.uuid)
                && old_uuid != p.uuid
                && r.level_uuids.get(&old_uuid) == Some(&p.id)
            {
                r.level_uuids.remove(&old_uuid);
            }
            r.level_uuids.insert(p.uuid, p.id);
            if kind == "minecraft:player" {
                r.level_players.insert(p.id, p.uuid);
                r.level_player_infos
                    .insert(p.id, std::cell::OnceCell::new());
                // createEntityFromPacket: the player takes the profile of its list entry.
                match r.players.get(&p.uuid) {
                    Some(name) => r.level_player_names.insert(p.id, name.clone()),
                    None => r.level_player_names.remove(&p.id),
                };
            } else {
                r.level_players.remove(&p.id);
                r.level_player_names.remove(&p.id);
            }
        }
        let uuid = sunrise_sim::lan::playerdata::uuid_ints(p.uuid);
        let holder = if kind == "minecraft:player" {
            Holder::Player(p.uuid)
        } else {
            Holder::Entity(p.id as u32)
        };
        if let Some(key) = self.spawn_entity_with_uuid(lp, p.id, uuid, kind, p.position, rotation) {
            let Some(replica) = EntityId::from_wire(p.id)
                .and_then(|wire| self.client.replicas.mint_by_wire(wire))
                .filter(|&replica| self.client.replicas.resolve_exact(replica) == Some(key))
            else {
                return;
            };
            self.client.replicas.remove_cart_lerp(key);
            if let Some(pose) = self.client.replicas.live_pose_mut(key) {
                pose.linear = None;
            }
            // The object or projectile family places its body on this replica, never a second admission.
            let slot = Slot::Added(replica, key);
            let placed = match self
                .place_remote_object(lp, slot, p.id, uuid, kind, p.position, rotation, p.data)
            {
                Placement::NotFamily => {
                    self.place_remote_projectile(lp, slot, kind, &p, (rotation[0], rotation[1]))
                }
                placed => placed,
            };
            match placed {
                Placement::Refused => {
                    // The family discarded the entity in `recreateFromPacket`: no generic replica stays behind.
                    self.retire_replica(lp, p.id);
                    if let Some(r) = self.client.remote.as_mut()
                        && r.level_entity_uuids.remove(&p.id) == Some(p.uuid)
                        && r.level_uuids.get(&p.uuid) == Some(&p.id)
                    {
                        r.level_uuids.remove(&p.uuid);
                    }
                    return;
                }
                Placement::NotFamily if self.client.replicas.column_of(key).is_none() => {
                    if let Err(err) = self.client.replicas.finish_placement_for(
                        replica,
                        key,
                        ReplicaColumn::BaseOnly,
                    ) {
                        log::warn!(
                            "Sunrise: failed to finish BaseOnly placement for entity {} ({kind}): {err}",
                            p.id
                        );
                    }
                }
                Placement::Placed | Placement::NotFamily => {}
            }
        }
        // The constructor's `EntityEvent.Size` comes after replica attach and before `EntityConstructing`.
        let constructed = self.native_constructing_size(lp, p.id as u32, kind);
        self.initialize_entity(lp, holder, kind);
        // Entity.recreateFromPacket: objects must exist before applying motion.
        self.remote_motion(lp, p.id, p.velocity);
        if self.minecart_improvements()
            && self.client.remote.is_some()
            && let Some(key) = self.client.replicas.key_by_wire_i32(p.id)
            && lp.common.lv.bodies.carts.contains(key)
        {
            self.client.replicas.set_cart_lerp(key, CartLerp::new());
        }
        self.move_display(p.id, Some(p.position), Some((rotation[0], rotation[1])));
        self.move_remote_interaction(p.id, p.position);
        self.pick_section_sync_id(lp, p.id as u32);
        self.entity_section_joined(lp, p.id as u32, p.position);
        self.native_constructed_size(lp, p.id as u32, constructed);
    }
    /// `C::EntityPositionSync`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game) fn apply_entity_position_sync_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::EntityPositionSync,
    ) {
        let path = match p.path {
            play::PositionPath::Linear(at) => Path::Linear(at),
            play::PositionPath::Stepped(steps) => Path::Stepped(steps),
        };
        let key = self.client.replicas.key_by_wire_i32(p.id);
        // handleEntityPositionSync: the position codec's base is set.
        if let Some(key) = key
            && let Some(pose) = self.client.replicas.live_pose_mut(key)
        {
            let [x, y, z] = path.end();
            pose.codec_base = Vec3::new(x, y, z);
        }
        let authoritative = key.is_some_and(|key| {
            let source = self.live_fact_source(false);
            let facts = ReplicaFacts::new(&self.client.replicas, &source);
            is_local_instance_authoritative(
                self.client.replica_store.view().riding(),
                ClientOccupant(key),
                Side::Client,
                &facts,
            )
        });
        if !authoritative {
            self.remote_position_sync_and_file(lp, p.id, path, p.yaw, p.pitch, p.on_ground);
        }
    }
    /// `C::HurtAnimation`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game) fn apply_hurt_animation_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::HurtAnimation,
    ) {
        let mob = self
            .client
            .replicas
            .key_by_wire_i32(p.id)
            .and_then(|key| lp.common.lv.bodies.mobs.get_mut(key));
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == p.id)
        {
            // Player.animateHurt: the tilt turns around the yaw.
            if let Some(pl) = lp.common.pl.player.as_mut() {
                pl.health.animate_hurt_dir(p.yaw);
            }
        } else if let Some(m) = mob {
            m.hurt_time = 10;
            if &*m.kind.id == "minecraft:player" {
                m.extra.hurt_dir = p.yaw;
            }
        } else {
            self.remote_dragon_hurt(lp, p.id);
        }
    }
    /// `C::MoveVehicle`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game) fn apply_move_vehicle_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::MoveVehicle,
    ) {
        // handleMoveVehicle: the vehicle this client moves goes where the server says unless within 1e-5, and is reported back at once.
        if let Some(at) = self.driven_client_position(lp) {
            let to = Vec3::new(p.position[0], p.position[1], p.position[2]);
            if to.subtract(at).length() > f64::from(1.0e-5_f32) {
                self.remote_move_vehicle_and_file(lp, p.position, (p.yaw, p.pitch));
            }
            if let Some(report) = self.driven_move_vehicle(lp) {
                self.send(lp, report);
            }
        }
    }
    /// `C::ProjectilePower`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game) fn apply_projectile_power_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::ProjectilePower,
    ) {
        // handleProjectilePowerPacket: the power a hurting projectile accelerates by.
        if let Some(key) = self.client.replicas.key_by_wire_i32(p.id) {
            super::super::remote_projectiles::remote_projectile_power(
                &mut lp.common.lv.bodies.projectiles,
                key,
                p.power,
            );
        }
    }
    /// `C::RemoveEntities`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game) fn apply_remove_entities_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::RemoveEntities,
    ) {
        for &id in &p.ids {
            self.forget_remote_entity_construction(lp, id);
            self.forget_client_collider(id);
            if let Some(r) = self.client.remote.as_mut() {
                if let Some(uuid) = r.level_players.remove(&id) {
                    r.attachments.remove(&Holder::Player(uuid));
                }
                r.level_player_names.remove(&id);
                r.level_player_textures.remove(&id);
                r.level_player_infos.remove(&id);
                r.attachments.remove(&Holder::Entity(id as u32));
            }
            self.pick_section_remove(lp, id as u32);
        }
        self.remove_entities(lp, &p.ids);
    }
    /// `C::RotateHead`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game) fn apply_rotate_head_packet(&mut self, p: play::RotateHead) {
        // ClientPacketListener.handleRotateMob: lerpHeadTo(yHeadRot, 3).
        let yaw = sunrise_protocol::buf::unpack_degrees(p.head_yaw);
        if let Some(key) = self.client.replicas.key_by_wire_i32(p.id)
            && let Some(pose) = self.client.replicas.live_pose_mut(key)
        {
            pose.head_step
                .get_or_insert_with(HeadRotationStep::default)
                .set_target(yaw, 3);
        }
    }
    /// `C::SetEntityLink`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game::client_side) fn apply_set_entity_link_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::SetEntityLink,
    ) {
        // handleEntityLinkPacket: who holds a mob's lead (this player, another player, a mob or a fence knot).
        let me = self.client.remote.as_ref().map(|r| r.entity_id);
        use sunrise_sim::mobs::leash::Holder;
        let holder = match p.dest {
            0 => None,
            d if Some(d) == me => Some(Holder::Player),
            d => match self.client.knot_fence_by_wire(d as u32) {
                Some(block) => Some(Holder::Knot(block)),
                // Not a known knot yet: kept by id until the knot arrives.
                None if self
                    .client
                    .replicas
                    .key_by_wire_i32(d)
                    .is_some_and(|key| lp.common.lv.bodies.boats.contains(key)) =>
                {
                    Some(Holder::Boat(d as u32))
                }
                None => Some(Holder::Mob(d as u32)),
            },
        };
        let Some(source) = self.client.replicas.key_by_wire_i32(p.source) else {
            return;
        };
        if let Some(m) = lp.common.lv.bodies.mobs.get_mut(source) {
            m.extra.leash = holder;
        } else if let Some(b) = lp.common.lv.bodies.boats.get_mut(source) {
            // A leashed boat or raft (AbstractBoat is Leashable).
            b.leash = holder;
        }
    }
    /// `C::SetEntityMotion`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game) fn apply_set_entity_motion_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::SetEntityMotion,
    ) -> Result<()> {
        // ClientPacketListener.handleSetEntityMotion: knockback on this player.
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == p.id)
        {
            if let Some(pl) = lp.common.pl.player.as_mut() {
                pl.velocity = Vec3::new(p.velocity[0], p.velocity[1], p.velocity[2]);
            }
            return Ok(());
        }
        // The same packet for another entity: Entity.lerpMotion.
        self.remote_motion(lp, p.id, p.velocity);
        Ok(())
    }
    /// `C::SwingAnimation`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game) fn apply_swing_animation_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::SwingAnimation,
    ) {
        // handleSwingAnimation: the entity swings (LivingEntity.swing ignores a swing in its first half).
        let hand = if p.hand == 1 { Hand::Off } else { Hand::Main };
        let Ok(kind) = u8::try_from(p.kind) else {
            log::warn!("Swing animation kind {} is out of range", p.kind);
            return;
        };
        let animation = sunrise_sim::first_person_sim::SwingAnimation {
            kind,
            duration: p.duration,
        };
        let key = self.client.replicas.key_by_wire_i32(p.id);
        let mob = key.and_then(|key| lp.common.lv.bodies.mobs.get_mut(key));
        let synced =
            key.and_then(|key| sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key));
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == p.id)
        {
            self.swing_hand(lp, hand, animation);
        } else if let (Some(m), Some(synced)) = (mob, synced) {
            m.swing_hand_modified(synced, hand == Hand::Off, animation);
        }
    }
    /// `C::TakeItemEntity`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game::client_side) fn apply_take_item_entity_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::TakeItemEntity,
    ) {
        // A client mod hears the pickup while what was taken is still whole (#5595), only of an entity this client tracks.
        if mod_api::__private::listened(mod_api::HookId::ClientTakeItemEntity)
            && let Some(collected) = self.entity(lp, p.item as u32)
        {
            let collector = self.entity(lp, p.player as u32);
            self.native_client_take_item_entity(lp, collected, collector, p.amount);
        }
        // handleTakeItemEntity: the pickup sound at the taken entity, whoever collects it; an untracked one sounds at this player.
        let key = self.client.replicas.key_by_wire_i32(p.item);
        let bodies = &lp.common.lv.bodies;
        let orb = key.is_some_and(|k| bodies.orbs.contains(k));
        let held = key.is_some_and(|k| {
            bodies.items.contains(k)
                || bodies.projectiles.contains(k)
                || bodies.tridents.contains(k)
        });
        let position = key.and_then(|k| {
            self.client
                .replica_store
                .view()
                .base(k)
                .map(EntityBase::position)
        });
        let orb_at = position.filter(|_| orb);
        let collector_is_local = self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.entity_id == p.player);
        let at = match position.filter(|_| held) {
            Some(held_at) => Some([held_at.x, held_at.y, held_at.z]),
            None if collector_is_local => self.common.eye_position(&lp.common),
            None => None,
        };
        use sunrise_core::random::RandomSource as _;
        // `ClientPacketListener.random`, the listener's own stream: never a draw of the level's.
        if let Some(o) = orb_at {
            let mut r = sunrise_level::random_source::fresh_client_random();
            let pitch = (r.next_float() - r.next_float()) * 0.35 + 0.9;
            self.play_audio(
                lp,
                "minecraft:entity.experience_orb.pickup",
                Some([o.x, o.y, o.z]),
                0.1,
                pitch,
            );
        } else if let Some(at) = at {
            let mut r = sunrise_level::random_source::fresh_client_random();
            let pitch = ((r.next_float() - r.next_float()) * 0.7 + 1.0) * 2.0;
            self.play_audio(lp, "minecraft:entity.item.pickup", Some(at), 0.2, pitch);
        }
        // ItemPickupParticle toward the collector (this player, another one or a mob).
        let collector = if collector_is_local {
            super::super::pickups::Collector::Player
        } else {
            super::super::pickups::Collector::Mob(p.player as u32)
        };
        if let Some(key) = key {
            let pose = self.replica_snapshot_pose(lp, key);
            let bodies = &mut lp.common.lv.bodies;
            let taken = if let Some(item) = bodies.items.get(key).cloned() {
                Some(super::super::pickups::Taken::Item(Box::new(item)))
            } else if let Some(experience) = bodies.orbs.get(key).cloned() {
                Some(super::super::pickups::Taken::Orb(Box::new(experience)))
            } else if let Some(shot) = bodies.projectiles.get(key).cloned() {
                Some(super::super::pickups::Taken::Arrow(Box::new(shot)))
            } else {
                bodies
                    .tridents
                    .remove(key)
                    .map(|trident| super::super::pickups::Taken::Trident(Box::new(trident)))
            };
            if let (Some(taken), Some(pose)) = (taken, pose) {
                self.add_pickup(lp, taken, collector, p.item as u32, pose);
            }
        }
        // An orb stays: the server may hold merged ones. An item shrinks by the amount taken and goes when empty.
        if !orb {
            let remaining = key
                .and_then(|k| lp.common.lv.bodies.items.get_mut(k))
                .map(|item| {
                    if item.stack.count > 0 {
                        item.stack.count = item.stack.count.saturating_sub(p.amount.max(0) as u32);
                    }
                    item.stack.count
                });
            if remaining.is_none_or(|count| count == 0) {
                self.apply_remove_entities_packet(lp, play::RemoveEntities { ids: vec![p.item] });
            }
        }
    }
    /// `C::TeleportEntity`: its arms of `apply_packet`, guard and order kept.
    pub(in crate::game::client_side) fn apply_teleport_entity_packet(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: play::TeleportEntity,
    ) -> Result<()> {
        let key = self.client.replicas.key_by_wire_i32(p.id);
        // handleTeleportEntity: a relative part counts from where the entity is on this client (PositionMoveRotation.of).
        if let Some(key) = key
            && let Some((at, yaw, pitch, velocity)) = self.driven_vehicle(lp, key)
        {
            use play::relative as rel;
            let pick = |bit: i32, current: f64, change: f64| {
                if p.relatives & bit != 0 {
                    current + change
                } else {
                    change
                }
            };
            let position = [
                pick(rel::X, at.x, p.position[0]),
                pick(rel::Y, at.y, p.position[1]),
                pick(rel::Z, at.z, p.position[2]),
            ];
            let turn = |bit: i32, current: f32, change: f32| {
                if p.relatives & bit != 0 {
                    current + change
                } else {
                    change
                }
            };
            let rotation = (
                turn(rel::Y_ROT, yaw, p.yaw),
                turn(rel::X_ROT, pitch, p.pitch),
            );
            let delta = Vec3::new(
                pick(rel::DELTA_X, velocity.x, p.delta[0]),
                pick(rel::DELTA_Y, velocity.y, p.delta[1]),
                pick(rel::DELTA_Z, velocity.z, p.delta[2]),
            );
            self.teleport_driven_vehicle(lp, key, position, rotation, delta, p.on_ground);
            return Ok(());
        }
        if self.has_display(p.id) {
            self.teleport_display(lp, p.id, p.position, p.yaw, p.pitch, p.relatives);
            self.entity_section_moved_id(lp, p.id as u32);
            return Ok(());
        }
        let arr = |v: Vec3| [v.x, v.y, v.z];
        let (base, now_yaw, now_pitch, old_pos, old_yaw, old_pitch, now_vel) =
            if let Some(i) = self.client.interactions.get(&p.id) {
                (
                    [i.position.x, i.position.y, i.position.z],
                    i.yaw,
                    i.pitch,
                    [i.previous.x, i.previous.y, i.previous.z],
                    i.previous_yaw,
                    i.previous_pitch,
                    [0.0; 3],
                )
            } else if let Some(key) = key
                && let Some(b) = self.client.replica_store.view().base(key)
            {
                let current = PosRot {
                    position: arr(b.position()),
                    yaw: b.yaw,
                    pitch: b.pitch,
                };
                let pose = self.client.replicas.live_pose(key);
                let at = pose
                    .and_then(|pose| pose.stepped.as_ref())
                    .map_or(current, |h| h.heading(current));
                let (old_at, old_yaw, old_pitch) = pose
                    .map_or((b.position(), b.yaw, b.pitch), |pose| {
                        (pose.old_pos, pose.old_yaw, pose.old_pitch)
                    });
                (
                    at.position,
                    at.yaw,
                    at.pitch,
                    arr(old_at),
                    old_yaw,
                    old_pitch,
                    arr(b.velocity),
                )
            } else {
                ([0.0; 3], 0.0, 0.0, [0.0; 3], 0.0, 0.0, [0.0; 3])
            };
        let resolve = |origin: [f64; 3], origin_yaw: f32, origin_pitch: f32| {
            let coord = |bit: i32, i: usize| {
                if p.relatives & bit != 0 {
                    origin[i] + p.position[i]
                } else {
                    p.position[i]
                }
            };
            let pos = [
                coord(play::relative::X, 0),
                coord(play::relative::Y, 1),
                coord(play::relative::Z, 2),
            ];
            let yaw = if p.relatives & play::relative::Y_ROT != 0 {
                origin_yaw + p.yaw
            } else {
                p.yaw
            };
            let pitch = (if p.relatives & play::relative::X_ROT != 0 {
                origin_pitch + p.pitch
            } else {
                p.pitch
            })
            .clamp(-90.0, 90.0); // fallback: Entity.setXRot clamps a pitch, it is not a wire id
            PosRot {
                position: pos,
                yaw,
                pitch,
            }
        };
        let target = resolve(base, now_yaw, now_pitch);
        let snap_old = resolve(old_pos, old_yaw, old_pitch);
        let vel = |bit: i32, i: usize| {
            if p.relatives & bit != 0 {
                now_vel[i] + p.delta[i]
            } else {
                p.delta[i]
            }
        };
        let delta = [
            vel(play::relative::DELTA_X, 0),
            vel(play::relative::DELTA_Y, 1),
            vel(play::relative::DELTA_Z, 2),
        ];
        // setValuesFromPositionPacket: interpolated unless too far; old pose resolved separately on snap.
        self.move_entity_with_old(
            lp,
            p.id,
            Some(Path::Linear(target.position)),
            Some((target.yaw, target.pitch)),
            p.on_ground,
            MovePacket::Teleport,
            Some(snap_old),
        );
        self.remote_motion(lp, p.id, delta);
        self.entity_section_moved_id(lp, p.id as u32);
        Ok(())
    }
}

use crate::game::client_side::replica_facts::ReplicaFacts;

use sunrise_sim::store::base::EntityBase;
use sunrise_sim::store::occupant::ClientOccupant;

use sunrise_sim::store::riding_authority::{Side, is_local_instance_authoritative};

use crate::game::client_side::replicas::{HeadRotationStep, ReplicaColumn};

#[cfg(feature = "client")]
use crate::game::client_side::remote_objects::{Placement, Slot};
#[cfg(feature = "client")]
use mod_api::EntityId;

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::entity_initialization_common::EntityInitializationCommonGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use crate::game::client_side::remote_client::minecarts::CartLerpClientExt as _;

use sunrise_gameplay_common::game::minecarts::MinecartRailGameExt as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
