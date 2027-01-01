//! The one stored pick, refreshed before tick inputs and frame extraction.
use super::*;
use mod_api::CrosshairTarget;
use sunrise_gameplay_common::game::view_vector;
use sunrise_gameplay_common::game::{Dim, commands_common::Target};
use sunrise_sim::store::{column::SlotColumn, key::EntityKey};

#[derive(Default)]
pub struct ClientPick {
    pub ray: Option<([f64; 3], [f64; 3])>,
    pub(in crate::game) epoch: Option<mod_api::WorldEpoch>,
    pub(in crate::game) dimension: Option<Dim>,
    pub(in crate::game) origin: [f64; 3],
    pub(in crate::game) entity_reach: f64,
    pub(in crate::game) result: Option<CrosshairTarget>,
    pub entity_metadata: (bool, bool),
    pub rider_candidates: Vec<sunrise_gameplay_common::game::pick_ray::PickCandidate>,
    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::game) test_forced_hit: Option<sunrise_gameplay_common::game::Hit>,
    pub(in crate::game) sections:
        std::cell::RefCell<crate::game::pick_entity::pick_sections::PickSectionStorage>,
    pub(in crate::game) dispatching: bool,
    /// How many picks have been taken.
    pub(in crate::game) taken: u64,
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// A window always has a decision, including before the first pick (a miss).
    /// None in the outer option means a server ray or the current pick computation.
    pub(in crate::game) fn cached_entity_pick(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<Option<(EntityRef, f64, [f64; 3])>> {
        self.side_uses_stored_pick()
            .then(|| match self.crosshair_target(lp) {
                Some(CrosshairTarget::Entity { entity, point }) => {
                    Some((entity, self.pick_distance(point), point))
                }
                _ => None,
            })
    }

    pub(in crate::game) fn pick_target_live(
        &self,
        lp: &crate::game::ClientTurn,
        result: CrosshairTarget,
    ) -> bool {
        use sunrise_gameplay_common::game::api_values::TryIntoApi;
        match result {
            CrosshairTarget::Block { pos, state, .. } => {
                lp.common
                    .lv
                    .world
                    .block(pos.x, pos.y, pos.z)
                    .try_into_api()
                    .ok()
                    == Some(state)
            }
            CrosshairTarget::Entity { entity, .. } => {
                self.native_client_entity_target(lp, entity).is_some()
            }
            _ => false,
        }
    }

    pub(in crate::game) fn ask_can_rider_interact(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        subject: mod_api::EntityRef,
        allowed: &mut bool,
    ) {
        let mut access = ClientPickEntityAccess {
            at: crate::game::client_side::ClientAt { g: self, lp },
            subject,
        };
        native_can_rider_interact(mod_api::__private::CanRiderInteractCall {
            subject: mod_api::EntityClientScope::new(&mut access),
            allowed,
        });
    }

    pub(in crate::game) fn native_client_pick(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        call: mod_api::__private::ClientPickCall<'_>,
    ) {
        self.fire_client_pick(lp, call);
    }
}

pub(in crate::game) fn native_can_rider_interact(
    call: mod_api::__private::CanRiderInteractCall<'_>,
) {
    crate::game::native_hooks::fire::fire_can_rider_interact(call);
}

/// A pick target's ticked feet position (`None` when unresolved) and yaw/pitch (zero when missing), resolved independently.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickPose {
    pub position: Option<[f64; 3]>,
    pub rotation: [f32; 2],
}

impl PickPose {
    pub(in crate::game) const UNRESOLVED: Self = Self {
        position: None,
        rotation: [0.0; 2],
    };
}

pub(in crate::game) struct ResidentClientPickEntity {
    pub(in crate::game) kind: Option<mod_api::EntityTypeKey>,
    pub(in crate::game) position: [f64; 3],
    pub(in crate::game) rotation: [f32; 2],
    pub(in crate::game) uuid: Option<u128>,
}

impl mod_api::ResidentClientEntity for ResidentClientPickEntity {
    fn kind(&self) -> Option<mod_api::EntityTypeKey> {
        self.kind
    }
    fn position(&self) -> [f64; 3] {
        self.position
    }
    fn rotation(&self) -> [f32; 2] {
        self.rotation
    }
    fn uuid(&self) -> Option<u128> {
        self.uuid
    }
}

pub(in crate::game) struct ClientPickEntityAccess<'g, 'w> {
    pub(in crate::game) at: crate::game::client_side::ClientAt<'g, 'w>,
    pub(in crate::game) subject: mod_api::EntityRef,
}

impl mod_api::EntityClientAccess for ClientPickEntityAccess<'_, '_> {
    fn route_kind(&self) -> Option<mod_api::EntityTypeKey> {
        self.at.g.client_pick_route_kind(&*self.at.lp, self.subject)
    }

    fn with_view(&mut self, call: &mut dyn FnMut(mod_api::EntityClientView<'_>)) {
        let Some(data) = self
            .at
            .g
            .client_pick_entity_view(&*self.at.lp, self.subject)
        else {
            return;
        };
        call(mod_api::EntityClientView::new(self.subject, &data));
    }

    fn host(&mut self) -> &mut dyn mod_api::ClientHost {
        &mut self.at
    }
}
impl crate::game::ClientGame<'_> {
    /// The body `id` in `column` (by wire id), with its replica key.
    fn client_pick_body<'a, T>(
        &self,
        column: &'a SlotColumn<T>,
        id: u32,
    ) -> Option<(EntityKey, &'a T)> {
        let key = self
            .client
            .replicas
            .key_by_wire(mod_api::EntityId::new(id)?)?;
        column.get(key).map(|body| (key, body))
    }

    /// The sole mod-output geometry boundary. Occlusion is intentionally not reapplied.
    pub(crate) fn accept_client_pick(
        &self,
        lp: &crate::game::ClientTurn,
        result: CrosshairTarget,
    ) -> bool {
        let (point, reach) = match result {
            CrosshairTarget::Block { hit, .. } => {
                if !matches!(
                    hit.face,
                    [1, 0, 0] | [-1, 0, 0] | [0, 1, 0] | [0, -1, 0] | [0, 0, 1] | [0, 0, -1]
                ) {
                    return false;
                }
                (hit.point, lp.common.pl.block_reach)
            }
            CrosshairTarget::Entity { point, .. } => (point, self.client.client_pick.entity_reach),
            _ => return false,
        };
        point.iter().all(|v| v.is_finite())
            && self.pick_distance(point) <= reach
            && self.pick_target_live(lp, result)
    }
    /// How many picks (a tick's or a frame's) have been taken: an agent command that turned
    /// waits for the count to move before it reads the target.
    pub(crate) fn client_picks(&self) -> u64 {
        self.client.client_pick.taken
    }
    pub fn pick_distance(&self, point: [f64; 3]) -> f64 {
        (0..3)
            .map(|i| (point[i] - self.client.client_pick.origin[i]).powi(2))
            .sum::<f64>()
            .sqrt()
    }
    pub(crate) fn publish_client_pick(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        result: Option<CrosshairTarget>,
    ) {
        self.client.client_pick.result = result;
        self.client.client_pick.entity_metadata = match result {
            Some(CrosshairTarget::Entity { entity, .. }) => (
                !self.client.interactions.contains_key(&entity.id().wire())
                    && sunrise_gameplay_common::game::pick_entity_common::has_pick_result(
                        self.native_client_entity_target(lp, entity),
                    ),
                lp.common
                    .lv
                    .bodies
                    .dragons
                    .iter()
                    .next()
                    .filter(|&(key, _)| {
                        !self.client.replica_store.view().body(key).is_some_and(
                            sunrise_sim::store::entity_store::FamilyBody::is_dead_or_dying,
                        )
                    })
                    .and_then(|(key, _)| self.client.replicas.wire_of_key(key))
                    .is_none_or(|wire| {
                        sunrise_gameplay_common::game::dragon_common::dragon_part_index(
                            wire.get(),
                            entity.id().get(),
                        )
                        .is_none()
                    }),
            ),
            _ => (false, false),
        };
    }

    fn client_target_kind_name<'a>(
        &'a self,
        lp: &'a crate::game::ClientTurn,
        target: Target,
    ) -> Option<&'a str> {
        let bodies = &lp.common.lv.bodies;
        Some(match target {
            Target::Player | Target::Guest(_) => {
                sunrise_gameplay_common::game::native_living_body::PLAYER
            }
            Target::Mob(id) => {
                let (key, mob) = self.client_pick_body(&bodies.mobs, id)?;
                let base = self.client.replica_store.base(key)?;
                let synced = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)?;
                sunrise_gameplay_common::game::native_living_body::body_kind_name(
                    sunrise_sim::health::LivingBody::Mob(mob, base, synced),
                )
            }
            Target::Item(_) => "minecraft:item",
            Target::Orb(_) => "minecraft:experience_orb",
            Target::Projectile(id) => self
                .client_pick_body(&bodies.projectiles, id)?
                .1
                .entity_type(),
            Target::Stand(_) => sunrise_gameplay_common::game::native_living_body::ARMOR_STAND,
            Target::General(id) => self
                .client
                .remote
                .as_ref()?
                .general
                .rows
                .get(&(id as i32))?
                .kind(),
            Target::Frame(id) => {
                if self
                    .client_pick_body(&bodies.item_frames, id)
                    .is_some_and(|(_, f)| f.glow)
                {
                    "minecraft:glow_item_frame"
                } else {
                    "minecraft:item_frame"
                }
            }
            Target::Painting(_) => "minecraft:painting",
            Target::Boat(id) => self
                .client_pick_body(&bodies.boats, id)?
                .1
                .entity_type_name(),
            Target::Cart(id) => self.client_pick_body(&bodies.carts, id)?.1.kind.id(),
            Target::Other(id) => {
                if self.client.interactions.contains_key(&(id as i32)) {
                    "minecraft:interaction"
                } else {
                    self.client
                        .remote
                        .is_some()
                        .then(|| self.client.tracked(id as i32))
                        .flatten()?
                        .0
                }
            }
            Target::Crystal(_) => "minecraft:end_crystal",
            Target::Dragon(_) | Target::DragonPart(_) => {
                sunrise_gameplay_common::game::native_living_body::ENDER_DRAGON
            }
            Target::Tnt(_) => "minecraft:tnt",
            Target::Cushion(_) => "minecraft:cushion",
            Target::Falling(_) => "minecraft:falling_block",
            Target::Rocket(_) => "minecraft:firework_rocket",
            Target::Trident(_) => "minecraft:trident",
            Target::Fangs(_) => "minecraft:evoker_fangs",
            Target::Spawner(_) => "minecraft:ominous_item_spawner",
            Target::Cloud(_) => "minecraft:area_effect_cloud",
            Target::Bolt(_) => "minecraft:lightning_bolt",
            Target::Hook(_) => "minecraft:fishing_bobber",
            Target::Knot(_) => "minecraft:leash_knot",
            Target::Eye(_) => "minecraft:eye_of_ender",
        })
    }

    fn client_target_kind_key(
        &self,
        lp: &crate::game::ClientTurn,
        target: Target,
    ) -> Option<mod_api::EntityTypeKey> {
        let keys = self.common.res.living_type_keys();
        match target {
            Target::Player | Target::Guest(_) => keys.player,
            Target::Mob(id) => self
                .client_pick_body(&lp.common.lv.bodies.mobs, id)
                .map(|(_, m)| m.kind.type_key),
            Target::Stand(_) => keys.armor_stand,
            Target::Dragon(_) | Target::DragonPart(_) => keys.ender_dragon,
            target => mod_api::__private::resolved_entity_type_key(
                self.client_target_kind_name(lp, target)?,
            ),
        }
    }

    /// Where `target` stood and faced at the last tick, read once for a pick; never the renderer's interpolation.
    pub fn client_pick_pose(&self, lp: &crate::game::ClientTurn, target: Target) -> PickPose {
        let tracked_position = |id: u32| {
            self.client
                .remote
                .is_some()
                .then(|| self.client.tracked(id as i32))
                .flatten()
                .map(|(_, p)| p)
        };
        let tracked_rotation = |id: u32| {
            self.client
                .remote
                .is_some()
                .then(|| self.client.replicas.key_by_wire_i32(id as i32))
                .flatten()
                .filter(|&k| !self.client.replicas.is_local_key(k))
                .and_then(|k| self.client.replica_store.view().base(k))
                .map_or([0.0; 2], |b| [b.yaw, b.pitch])
        };
        match target {
            Target::Player => PickPose {
                position: lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .map(|p| [p.position.x, p.position.y, p.position.z]),
                rotation: [lp.common.pl.yaw, lp.common.pl.pitch],
            },
            Target::Guest(_) => PickPose::UNRESOLVED,
            Target::Hook(id) => PickPose {
                position: self
                    .client_typed_pick_pose(lp, target)
                    .and_then(|pose| pose.position)
                    .or_else(|| tracked_position(id)),
                rotation: tracked_rotation(id),
            },
            Target::Knot(id) => PickPose {
                position: tracked_position(id),
                rotation: [0.0; 2],
            },
            Target::Other(id) => match self.client.interactions.get(&(id as i32)) {
                Some(e) => PickPose {
                    position: Some([e.position.x, e.position.y, e.position.z]),
                    rotation: [e.yaw, e.pitch],
                },
                None => PickPose {
                    position: tracked_position(id),
                    rotation: tracked_rotation(id),
                },
            },
            Target::General(id) => self
                .client
                .remote
                .as_ref()
                .and_then(|r| r.general.rows.get(&(id as i32)))
                .map_or(PickPose::UNRESOLVED, |row| PickPose {
                    position: Some(row.position),
                    rotation: row.rotation,
                }),
            typed => self
                .client_typed_pick_pose(lp, typed)
                .unwrap_or(PickPose::UNRESOLVED),
        }
    }

    pub(in crate::game) fn client_pick_route_kind(
        &self,
        lp: &crate::game::ClientTurn,
        subject: mod_api::EntityRef,
    ) -> Option<mod_api::EntityTypeKey> {
        if let Some(target) = self.native_client_entity_target(lp, subject) {
            return self.client_target_kind_key(lp, target);
        }
        if let Ok((remote, id)) = self.native_client_entity_context(subject)
            && let Some(row) = remote.general.rows.get(&id)
        {
            return mod_api::__private::resolved_entity_type_key(row.kind());
        }
        mod_api::__private::resolved_entity_type_key(self.native_client_tracked(subject)?.0)
    }

    pub(in crate::game) fn client_pick_entity_view(
        &self,
        lp: &crate::game::ClientTurn,
        subject: mod_api::EntityRef,
    ) -> Option<ResidentClientPickEntity> {
        let (kind, position, rotation) =
            if let Some(target) = self.native_client_entity_target(lp, subject) {
                let pose = self.client_pick_pose(lp, target);
                (
                    self.client_target_kind_key(lp, target),
                    pose.position?,
                    pose.rotation,
                )
            } else if let Ok((remote, id)) = self.native_client_entity_context(subject)
                && let Some(row) = remote.general.rows.get(&id)
            {
                (
                    mod_api::__private::resolved_entity_type_key(row.kind()),
                    row.position,
                    row.rotation,
                )
            } else {
                let (name, position) = self.native_client_tracked(subject)?;
                let rotation = self
                    .client
                    .remote
                    .is_some()
                    .then(|| self.client.replicas.key_by_wire_i32(subject.id().wire()))
                    .flatten()
                    .filter(|&k| !self.client.replicas.is_local_key(k))
                    .and_then(|k| self.client.replica_store.view().base(k))
                    .map(|b| [b.yaw, b.pitch])
                    .unwrap_or([0.0, 0.0]);
                (
                    mod_api::__private::resolved_entity_type_key(name),
                    position,
                    rotation,
                )
            };
        let uuid = self.client.remote.as_ref().and_then(|r| {
            let id = subject.id().wire();
            if r.logged_in && id == r.entity_id {
                return Some(r.profile());
            }
            r.level_entity_uuids
                .get(&id)
                .copied()
                .or_else(|| r.general.rows.get(&id).map(|row| row.uuid))
                .or_else(|| r.level_player(id).map(|(uuid, _)| uuid))
                .or_else(|| {
                    self.client
                        .replicas
                        .key_by_wire_i32(id)
                        .and_then(|key| self.client.replica_store.base(key))
                        .map(|base| base.uuid_u128())
                        .filter(|uuid| *uuid != 0)
                })
        });
        Some(ResidentClientPickEntity {
            kind,
            position,
            rotation,
            uuid,
        })
    }

    pub(crate) fn client_entity_interaction_kind(
        &self,
        lp: &crate::game::ClientTurn,
        id: i32,
    ) -> Option<String> {
        let entity = self.client_entity_ref_by_wire(u32::try_from(id).ok()?)?;
        let bodies = &lp.common.lv.bodies;
        if let Some(target) = self.native_client_entity_target(lp, entity) {
            return match target {
                Target::Mob(uid) => self
                    .client_pick_body(&bodies.mobs, uid)
                    .map(|(_, m)| sunrise_command::args::normalize(&m.kind.id)),
                Target::Boat(uid) => self
                    .client_pick_body(&bodies.boats, uid)
                    .map(|(_, b)| b.entity_type()),
                other => self.client_target_kind_name(lp, other).map(str::to_owned),
            };
        }
        if let Ok((remote, id)) = self.native_client_entity_context(entity)
            && let Some(row) = remote.general.rows.get(&id)
        {
            return Some(row.kind().to_owned());
        }
        self.native_client_tracked(entity)
            .map(|(kind, _)| kind.to_owned())
    }
    pub fn refresh_client_pick(&mut self, lp: &mut crate::game::ClientTurn, partial_tick: f32) {
        if !self.common.native_window()
            || self.client.title.0.is_some()
            || lp.common.pl.player.is_none()
            || self.common.native_lifecycle.epoch().is_none()
        {
            return;
        }
        let Some(camera) = self
            .spectated_camera_snapshot(lp)
            .or_else(|| self.player_camera_entity(lp))
        else {
            return;
        };
        let origin = std::array::from_fn(|i| {
            camera.previous[i]
                + f64::from(partial_tick) * (camera.position[i] - camera.previous[i])
                + if i == 1 {
                    f64::from(camera.eye_height)
                } else {
                    0.0
                }
        });
        // Starling: tap to interact picks along the finger, not through the crosshair (Preview 7
        // hit and placed at the screen's center: issue 1216).
        let finger = if self.spectated_camera_snapshot(lp).is_none() {
            self.touch_aim_dir(lp)
        } else {
            None
        };
        let direction = finger.unwrap_or_else(|| {
            view_vector(
                camera.view_y_rot(partial_tick),
                camera.view_x_rot(partial_tick),
            )
        });
        self.client.client_pick.ray = Some((origin, direction));
        self.client.client_pick.origin = origin;
        self.client.client_pick.epoch = self.common.native_lifecycle.epoch();
        self.client.client_pick.dimension = Some(lp.common.lv.dim());
        let from = sunrise_core::geometry::Vec3::new(origin[0], origin[1], origin[2]);
        let max_distance = lp.common.pl.block_reach.max(lp.common.pl.entity_reach);
        let block_hit = self.pick_unfiltered(lp);
        // LocalPlayer.pick: on a block hit, blockDistanceSq shortens both the ray and search bound;
        // on a block miss, search uses nominal maxDistance^2 while final comparison uses to.distanceToSqr(from).
        let (entity_max_distance, search_max_distance_sq, block_distance_sq) = match block_hit {
            Some(hit) => {
                let d2 = from.distance_squared(sunrise_core::geometry::Vec3::new(
                    hit.point[0],
                    hit.point[1],
                    hit.point[2],
                ));
                (d2.sqrt(), d2, d2)
            }
            None => {
                let to = sunrise_core::geometry::Vec3::new(
                    from.x + direction[0] * max_distance,
                    from.y + direction[1] * max_distance,
                    from.z + direction[2] * max_distance,
                );
                (
                    max_distance,
                    max_distance * max_distance,
                    to.distance_squared(from),
                )
            }
        };
        let block_candidate = block_hit
            .filter(|hit| {
                from.distance_squared(sunrise_core::geometry::Vec3::new(
                    hit.point[0],
                    hit.point[1],
                    hit.point[2],
                )) < lp.common.pl.block_reach * lp.common.pl.block_reach
            })
            .and_then(|hit| self.crosshair_block_target(lp, hit));
        let camera_id = self.pick_camera_id(lp);
        let attack_result = self
            .common
            .active_attack_range(&lp.common)
            .map(|range| self.attack_range_pick_result(lp, &range));
        let mut entity_in_range = None;
        let original = match attack_result {
            Some(
                sunrise_gameplay_common::game::pick_entity_common::AttackRangePickResult::Entity(
                    hit,
                ),
            ) => self
                .client_entity_ref_by_wire(hit.id)
                .map(|entity| CrosshairTarget::Entity {
                    entity,
                    point: hit.point,
                }),
            Some(
                sunrise_gameplay_common::game::pick_entity_common::AttackRangePickResult::Block(
                    hit,
                ),
            ) => self.crosshair_block_target(lp, hit),
            None
            | Some(
                sunrise_gameplay_common::game::pick_entity_common::AttackRangePickResult::Miss,
            ) => {
                let raw_entity_hit = self.pick_entity_candidate_within(
                    lp,
                    entity_max_distance,
                    search_max_distance_sq,
                );
                // Refuse the pick if a rider listener changed camera, epoch, or dimension.
                if camera_id != self.pick_camera_id(lp)
                    || self.client.client_pick.epoch != self.common.native_lifecycle.epoch()
                    || self.client.client_pick.dimension != Some(lp.common.lv.dim())
                {
                    self.client.client_pick.ray = None;
                    self.publish_client_pick(lp, None);
                    return;
                }
                entity_in_range = raw_entity_hit.filter(|target| match target {
                    CrosshairTarget::Entity { point, .. } => {
                        from.distance_squared(sunrise_core::geometry::Vec3::new(
                            point[0], point[1], point[2],
                        )) < lp.common.pl.entity_reach * lp.common.pl.entity_reach
                    }
                    _ => false,
                });
                match raw_entity_hit {
                    Some(CrosshairTarget::Entity { point, .. })
                        if from.distance_squared(sunrise_core::geometry::Vec3::new(
                            point[0], point[1], point[2],
                        )) < block_distance_sq =>
                    {
                        entity_in_range
                    }
                    _ => block_candidate,
                }
            }
        };
        self.publish_client_pick(lp, original);
        self.client.client_pick.taken += 1;
        if !mod_api::__private::listened(mod_api::HookId::ClientPick) {
            self.client.client_pick.ray = None;
            return;
        }
        // Supply block and entity candidates independently only when a ClientPick listener is active.
        let entity_candidate = if matches!(
            attack_result,
            Some(
                sunrise_gameplay_common::game::pick_entity_common::AttackRangePickResult::Entity(_)
            )
        ) {
            original
        } else if entity_in_range.is_some() {
            entity_in_range
        } else if block_hit.is_some()
            || matches!(
                attack_result,
                Some(
                    sunrise_gameplay_common::game::pick_entity_common::AttackRangePickResult::Block(
                        _
                    )
                )
            )
        {
            let independent = self.pick_entity_candidate_within(
                lp,
                lp.common.pl.entity_reach,
                lp.common.pl.entity_reach * lp.common.pl.entity_reach,
            );
            if camera_id != self.pick_camera_id(lp)
                || self.client.client_pick.epoch != self.common.native_lifecycle.epoch()
                || self.client.client_pick.dimension != Some(lp.common.lv.dim())
            {
                self.client.client_pick.ray = None;
                self.publish_client_pick(lp, None);
                return;
            }
            independent.filter(|target| match target {
                CrosshairTarget::Entity { point, .. } => {
                    from.distance_squared(sunrise_core::geometry::Vec3::new(
                        point[0], point[1], point[2],
                    )) < lp.common.pl.entity_reach * lp.common.pl.entity_reach
                }
                _ => false,
            })
        } else {
            None
        };
        self.client.client_pick.ray = None;
        // Capture the same forward-movement envelope as the vanilla item ray,
        // before listeners can change the player or held item.
        self.client.client_pick.entity_reach = self.client_pick_entity_reach(lp, direction);
        self.storage_scope(lp, |game, lp, _| {
            game.client.client_pick.dispatching = true;
            let mut result = original;
            game.native_client_pick(
                lp,
                mod_api::__private::ClientPickCall {
                    partial_tick,
                    origin,
                    original,
                    block_candidate,
                    entity_candidate,
                    result: &mut result,
                },
            );
            game.client.client_pick.dispatching = false;
            let valid_context = game.client.client_pick.epoch == game.native_lifecycle.epoch()
                && game.client.client_pick.dimension == Some(lp.common.lv.dim());
            let result = result.filter(|&result| {
                valid_context && (Some(result) == original || game.accept_client_pick(lp, result))
            });
            game.publish_client_pick(lp, result);
            ((), true)
        });
    }
    /// Consumers read the stored hit as-is until the next pick. In particular,
    /// a block broken earlier in a tick is still that tick's use target.
    pub fn stored_client_pick(&self, lp: &crate::game::ClientTurn) -> Option<CrosshairTarget> {
        if self.client.client_pick.dispatching {
            return self.client.client_pick.result;
        }
        (self.client.client_pick.epoch == self.common.native_lifecycle.epoch()
            && self.client.client_pick.dimension == Some(lp.common.lv.dim()))
        .then_some(())?;
        self.client.client_pick.result
    }
    pub(in crate::game) fn uses_stored_pick(&self) -> bool {
        self.common.native_window() && self.client.client_pick.ray.is_none()
    }
}

use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
