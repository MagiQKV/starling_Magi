use super::{
    pick_entity::pick_sections::{PickMember, SectionSearch},
    pick_entity_common::{PickKind, aabb_extents},
};
use core::ops::ControlFlow;
use mod_api::{EntityId, EntityRef, LevelReadError, LevelRef};
use sunrise_core::geometry::{Aabb, Vec3};

#[path = "native_entity_nbt_client.rs"]
mod nbt;

impl crate::game::ClientGame<'_> {
    /// `LevelRenderer.destroyBlockProgress` for this client's own view only.
    pub(in crate::game) fn level_set_client_break_progress(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        level: LevelRef,
        breaker: i32,
        pos: [i32; 3],
        progress: i32,
    ) -> bool {
        if self.native_client_level() != Some(level) {
            return false;
        }
        self.destroy_block_progress(lp, breaker, pos, progress);
        true
    }

    /// Client-side `LevelLightEngine.checkBlock` at `pos`: queues on this client's own
    /// `light_edits` so the next client world update asks a `dynamic_light` block's part again
    /// (`ask_edited_light_emission`) and relights locally; nothing goes to the server.
    /// False for a stale or foreign level, before login, or for a position that isn't loaded or
    /// is outside build height.
    pub fn level_check_light(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> bool {
        if self.native_client_level() != Some(level)
            || lp.common.lv.world.carrier_fences.locks_cell(&pos)
            || !lp.common.lv.world.loaded(pos[0], pos[2])
            || !lp.common.lv.world.shape.contains_y(pos[1])
        {
            return false;
        }
        self.common.queue_light_check(&mut lp.common, pos);
        true
    }

    /// Client-side `Entity.getType`: `minecraft:zombie`.
    pub(in crate::game) fn client_entity_kind(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<mod_api::EntityTypeKey> {
        if let Some((constructing, kind)) = self.client.constructing_size_kind
            && constructing == entity
        {
            return kind;
        }
        match self.native_entity_read_target(lp, entity) {
            Some(target) => self.native_entity_kind_key(lp, target),
            None => {
                mod_api::__private::resolved_entity_type_key(self.native_client_tracked(entity)?.0)
            }
        }
    }

    /// The level the entity is in on the client (`Entity.level`).
    pub(in crate::game) fn client_entity_level(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<LevelRef> {
        (self.native_client_entity_target(lp, entity).is_some()
            || self.native_client_tracked(entity).is_some())
        .then(|| LevelRef::new(entity.epoch(), self.native_level_key(lp)))
    }

    pub(in crate::game) fn client_item_entity(
        &self,
        _entity: EntityRef,
    ) -> Option<mod_api::ItemEntityRef> {
        None
    }

    /// Visit intersecting, readable entities in `ClientLevel.getEntities` query order.
    pub(in crate::game) fn client_level_visit_entities_in(
        &self,
        lp: &crate::game::ClientTurn,
        level: LevelRef,
        min: [f64; 3],
        max: [f64; 3],
        visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, LevelReadError> {
        if !self.client_level_handle_current(level) {
            return Err(LevelReadError::Stale);
        }
        if !min.iter().chain(&max).all(|v| v.is_finite())
            || self.native_client_level() != Some(level)
        {
            return Err(LevelReadError::Unavailable);
        }
        let bounds = Aabb::new(
            Vec3::new(min[0], min[1], min[2]),
            Vec3::new(max[0], max[1], max[2]),
        );
        let search = SectionSearch::new(bounds);
        for member in self.client_section_candidates(lp, search) {
            let Some(entity) = self.client_entity_ref_by_wire(member.id) else {
                continue;
            };
            if self
                .client_query_body(lp, entity, member)
                .is_some_and(|body| bounds.intersects(body))
                && visit(entity).is_break()
            {
                return Ok(ControlFlow::Break(()));
            }
        }
        if let Some((dragon_key, dragon)) = lp.common.lv.bodies.dragons.iter().next()
            && let Some(dragon_id) = self.client.replicas.wire_of_key(dragon_key)
        {
            for part in 0..dragon.parts.len() {
                if !bounds.intersects(dragon.part_geometry(part).1) {
                    continue;
                }
                let id = sunrise_gameplay_common::game::dragon_common::dragon_part_id(
                    dragon_id.get(),
                    part,
                );
                let Some(entity) = self.client_entity_ref_by_wire(id) else {
                    continue;
                };
                if self.native_client_entity_target(lp, entity).is_some()
                    && visit(entity).is_break()
                {
                    return Ok(ControlFlow::Break(()));
                }
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Resolve a client section member's box without consulting server residency.
    pub(in crate::game::client_side) fn client_query_body(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
        member: PickMember,
    ) -> Option<Aabb> {
        match member.kind {
            PickKind::RemoteDisplay => {
                let [x, y, z] = self.side_client_display_position(entity)?;
                let p = Vec3::new(x, y, z);
                Some(Aabb::new(p, p))
            }
            // Indexed only for picking; not readable box-query bodies.
            PickKind::Cushion
            | PickKind::Interaction
            | PickKind::RemoteGeneral
            | PickKind::RemoteKnot
            | PickKind::LocalKnot
            | PickKind::Crystal => None,
            PickKind::LocalPlayer if self.common.mode_id(&lp.common) != 3 => {
                lp.common.pl.player.as_ref().map(|p| p.bounds())
            }
            PickKind::LocalPlayer => None,
            _ => {
                self.client.remote.as_ref()?;
                self.client.tracked(member.id as i32)?;
                let key = self
                    .client
                    .replicas
                    .key_by_wire(EntityId::new(member.id)?)?;
                if let Some(dragon) = lp.common.lv.bodies.dragons.get(key) {
                    return Some(dragon.body_bounds());
                }
                if let Some(frame) = lp.common.lv.bodies.item_frames.get(key) {
                    return Some(aabb_extents(frame.bounds()));
                }
                if let Some(painting) = lp.common.lv.bodies.paintings.get(key) {
                    return Some(aabb_extents(painting.bounds()));
                }
                self.client.replica_store.bounds(key)
            }
        }
    }
}

use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt4 as _;
