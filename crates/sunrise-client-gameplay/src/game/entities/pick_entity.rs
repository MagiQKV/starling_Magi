//! Unified crosshair entity picking (`LocalPlayer.pick` and `ProjectileUtil.getEntityHitResult`).
#[path = "pick_sections.rs"]
pub(in crate::game) mod pick_sections;

use super::pick_ray::{PickAccumulator, PickCandidate, pick_ray_segment};
use crate::game::{ClientGame, pick_accumulator::PickDispatchExt as _};
use mod_api::{BlockPos, CrosshairTarget};
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_sim::save::uuid_text;

pub(in crate::game) use sunrise_gameplay_common::game::pick_entity_common::{
    AttackRangePickResult, CrosshairDecision, CrosshairEntityHit, aabb_extents, knot_bounds,
};

#[cfg(feature = "client")]
impl ClientGame<'_> {
    pub(in crate::game::client_side) fn client_has_pick_result(
        &self,
        lp: &crate::game::ClientTurn,
        id: i32,
    ) -> bool {
        let uid = id as u32;
        let b = &lp.common.lv.bodies;
        if let Some(key) = self.client.replicas.key_by_wire_i32(id)
            && (b.projectiles.contains(key)
                || b.tridents.contains(key)
                || b.rockets.contains(key)
                || b.tnts.contains(key)
                || b.falling.contains(key)
                || b.general.contains(key))
        {
            return false;
        }
        if self.resident_dragon_part(lp, uid).is_some()
            || self
                .client
                .remote
                .as_ref()
                .is_some_and(|r| r.general.rows.contains_key(&id))
        {
            return false;
        }
        true
    }

    pub(in crate::game) fn client_pick_knot_fence(&self, id: u32) -> Option<[i32; 3]> {
        self.client.knot_fence_by_wire(id)
    }

    pub(in crate::game) fn crosshair_entity_hit(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<CrosshairEntityHit> {
        if let Some(hit) = self.cached_entity_pick(lp) {
            let (entity, distance, point) = hit?;
            return Some(CrosshairEntityHit {
                id: entity.wire_id(),
                distance,
                point,
                pickable: self.client.client_pick.entity_metadata.0,
                suggest_uuid: self.client.client_pick.entity_metadata.1,
            });
        }
        let hit = self.pick_entity_hit_unified(lp)?;
        let is_synthetic_dragon_part = (sunrise_gameplay_common::game::dragon_common::SPECIAL
            ..sunrise_gameplay_common::game::dragon_common::SPECIAL + 8)
            .contains(&hit.id);
        let id = hit.id as i32;
        let pickable = !self.client.interactions.contains_key(&id)
            && !is_synthetic_dragon_part
            && self.client_has_pick_result(lp, id);
        let suggest_uuid =
            !is_synthetic_dragon_part && self.resident_dragon_part(lp, hit.id).is_none();
        Some(CrosshairEntityHit {
            id,
            distance: hit.distance_sq.sqrt(),
            point: hit.point,
            pickable,
            suggest_uuid,
        })
    }

    pub fn crosshair_block_target(
        &self,
        lp: &crate::game::ClientTurn,
        hit: super::Hit,
    ) -> Option<CrosshairTarget> {
        use sunrise_gameplay_common::game::api_values::TryIntoApi;
        Some(CrosshairTarget::Block {
            pos: BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
            state: lp
                .common
                .lv
                .world
                .block(hit.pos[0], hit.pos[1], hit.pos[2])
                .try_into_api()
                .ok()?,
            hit: hit.native(),
        })
    }

    /// The stored frame decision on a window; original during dispatch.
    pub fn crosshair_target(&self, lp: &crate::game::ClientTurn) -> Option<CrosshairTarget> {
        if !self.common.native_window() || self.client.title.0.is_some() {
            return None;
        }
        lp.common.pl.player.as_ref()?;
        if self.uses_stored_pick() {
            return self.stored_client_pick(lp);
        }
        match self.compute_crosshair_decision(lp) {
            CrosshairDecision::Entity(hit) => Some(CrosshairTarget::Entity {
                entity: self.client_entity_ref_by_wire(hit.id)?,
                point: hit.point,
            }),
            CrosshairDecision::Block(hit) => self.crosshair_block_target(lp, hit),
            CrosshairDecision::Miss => None,
        }
    }

    pub fn pick_entity_candidate_within(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        max_distance: f64,
        max_distance_sq: f64,
    ) -> Option<CrosshairTarget> {
        let subscribed = mod_api::__private::has_scoped_hook(mod_api::HookId::CanRiderInteract);
        let mut pick = if subscribed {
            PickAccumulator::recording(
                max_distance_sq,
                std::mem::take(&mut self.client.client_pick.rider_candidates),
            )
        } else {
            PickAccumulator::new(max_distance_sq)
        };
        self.collect_pick_candidates_within(lp, max_distance, &mut pick);
        if subscribed {
            self.storage_scope(lp, |game, lp, _| {
                game.client.client_pick.rider_candidates = pick.dispatch(lp, game);
                ((), true)
            });
        }
        let hit = pick.hovered?;
        Some(CrosshairTarget::Entity {
            entity: self.client_entity_ref_by_wire(hit.id)?,
            point: hit.point,
        })
    }

    /// Runs the unified `LocalPlayer.raycastHitResult` entity result for unstored consumers.
    pub(in crate::game::client_side) fn pick_entity_hit_unified(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<PickCandidate> {
        match self.compute_crosshair_decision(lp) {
            CrosshairDecision::Entity(hit) => Some(hit),
            _ => None,
        }
    }

    /// Full unstored `LocalPlayer.raycastHitResult`: active `AttackRange` (keeping both entity and
    /// in-range block results), then `LocalPlayer.pick` with nominal miss search bound and strict
    /// `<` reach filters so an out-of-reach entity occluding a block resolves to `Miss`.
    pub(in crate::game) fn compute_crosshair_decision(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> CrosshairDecision {
        if let Some(range) = self.common.active_attack_range(&lp.common) {
            match self.attack_range_pick_result(lp, &range) {
                AttackRangePickResult::Entity(hit) => return CrosshairDecision::Entity(hit),
                AttackRangePickResult::Block(hit) => return CrosshairDecision::Block(hit),
                AttackRangePickResult::Miss => {}
            }
        }
        let Some((eye, dir)) = self.aim(lp) else {
            return CrosshairDecision::Miss;
        };
        let from = Vec3::new(eye[0], eye[1], eye[2]);
        let max_distance = lp.common.pl.block_reach.max(lp.common.pl.entity_reach);
        let block_hit = if self.client.client_pick.ray.is_some() {
            None
        } else {
            self.pick_unfiltered(lp)
        };
        let (entity_max_distance, search_max_distance_sq, block_distance_sq) = match block_hit {
            Some(block) => {
                let d2 = from.distance_squared(Vec3::new(
                    block.point[0],
                    block.point[1],
                    block.point[2],
                ));
                (d2.sqrt(), d2, d2)
            }
            None => (
                max_distance,
                max_distance * max_distance,
                pick_ray_segment(eye, dir, max_distance)
                    .1
                    .distance_squared(from),
            ),
        };
        let mut pick = PickAccumulator::new(search_max_distance_sq);
        self.collect_pick_candidates_within(lp, entity_max_distance, &mut pick);
        if let Some(hit) = pick.hovered
            && hit.distance_sq < block_distance_sq
        {
            return if hit.distance_sq < lp.common.pl.entity_reach * lp.common.pl.entity_reach {
                CrosshairDecision::Entity(hit)
            } else {
                CrosshairDecision::Miss
            };
        }
        if let Some(block) = block_hit
            && from.distance_squared(Vec3::new(block.point[0], block.point[1], block.point[2]))
                < lp.common.pl.block_reach * lp.common.pl.block_reach
        {
            CrosshairDecision::Block(block)
        } else {
            CrosshairDecision::Miss
        }
    }

    /// Single pickable-entity query matching `LocalPlayer.pick` and `Level.getEntities`:
    /// sweeps the camera entity's current bounding box, visits accessible sections in
    /// `EntitySectionStorage` order (filtering by raw box), then appends dragon parts.
    pub(in crate::game::client_side) fn collect_pick_candidates_within(
        &self,
        lp: &crate::game::ClientTurn,
        max_distance: f64,
        pick: &mut PickAccumulator,
    ) {
        let Some((eye, dir)) = self.aim(lp) else {
            return;
        };
        let (from, to) = pick_ray_segment(eye, dir, max_distance);
        let search_box = self
            .pick_camera_bounds(lp)
            .unwrap_or_else(|| Aabb::new(from, from))
            .expand_towards(Vec3::new(
                dir[0] * max_distance,
                dir[1] * max_distance,
                dir[2] * max_distance,
            ))
            .inflate(Vec3::new(1.0, 1.0, 1.0));
        self.for_each_pickable_in_bounds(lp, search_box, |id, raw_bb, radius| {
            let bb = if radius == 0.0 {
                raw_bb
            } else {
                raw_bb.inflate(Vec3::new(radius, radius, radius))
            };
            pick.consider_box(lp, self, id, from, to, bb);
        });
    }

    /// Entity under the crosshair before any block (`Some(None)` when `getPickResult` is empty).
    pub(in crate::game::client_side) fn pick_entity_hit_at(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<(f64, Option<i32>)> {
        self.crosshair_entity_hit(lp)
            .map(|hit| (hit.distance, hit.pickable.then_some(hit.id)))
    }
    pub fn pick_entity_hit(&self, lp: &mut crate::game::ClientTurn) -> Option<Option<i32>> {
        self.pick_entity_hit_at(lp).map(|hit| hit.1)
    }
    /// Returns the wire entity id under the crosshair before any block.
    #[cfg(any(test, feature = "test-support"))]
    pub fn crosshair_entity_id(&self, lp: &mut crate::game::ClientTurn) -> Option<i32> {
        self.crosshair_entity_hit(lp).map(|hit| hit.id)
    }

    /// `ClientSuggestionProvider.getSelectedEntities`: UUID of the crosshair entity hit.
    pub(in crate::game::client_side) fn crosshair_entity_uuid(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<String> {
        self.crosshair_entity_hit(lp)
            .filter(|hit| hit.suggest_uuid)
            .and_then(|hit| self.client_entity_uuid(hit.id as u32))
            .map(uuid_text)
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::dragon_common::DragonCommonGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod tests {
    use sunrise_gameplay_common::game::commands_common::Target;

    #[test]
    fn tnt_and_falling_blocks_have_no_entity_pick_result() {
        use sunrise_gameplay_common::game::pick_entity_common::has_pick_result;
        assert!(!has_pick_result(Some(Target::Tnt(10))));
        assert!(!has_pick_result(Some(Target::Falling(20))));
        assert!(!has_pick_result(Some(Target::Projectile(30))));
        assert!(!has_pick_result(Some(Target::DragonPart(40))));
        assert!(has_pick_result(Some(Target::Boat(50))));
        assert!(has_pick_result(Some(Target::Mob(60))));
    }
}
