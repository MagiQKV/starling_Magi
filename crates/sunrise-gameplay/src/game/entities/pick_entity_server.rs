use crate::game::ServerGame;
use mod_api::EntityId;
use sunrise_gameplay_common::game::pick_entity_common::{CrosshairDecision, CrosshairEntityHit};

impl ServerGame<'_> {
    /// Authoritative server entity hit from `server_pick_ray_decision`.
    pub fn server_crosshair_entity_hit(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<CrosshairEntityHit> {
        let CrosshairDecision::Entity(hit) = self.server_pick_ray_decision(lp) else {
            return None;
        };
        let id = hit.id as i32;
        let pickable = sunrise_gameplay_common::game::pick_entity_common::has_pick_result(
            self.level_entity(lp, id),
        );
        let suggest_uuid = !EntityId::new(hit.id).is_some_and(|id| {
            lp.common
                .lv
                .store
                .dragon_parts()
                .iter()
                .any(|part| part.part_id == id)
        });
        Some(CrosshairEntityHit {
            id,
            distance: hit.distance_sq.sqrt(),
            point: hit.point,
            pickable,
            suggest_uuid,
        })
    }

    /// The fence of a natural knot or an explicitly summoned/loaded leash knot.
    pub(in crate::game) fn server_pick_knot_fence(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<[i32; 3]> {
        self.natural_knot(lp, id).or_else(|| {
            let lv = &lp.common.lv;
            let key = lv.store.by_id(EntityId::new(id)?)?.entity_key()?;
            lv.bodies
                .others
                .get(key)
                .filter(|other| other.knot_check.is_some())?;
            if self.level_entity(lp, id as i32) != Some(super::commands::Target::Other(id)) {
                return None;
            }
            let block =
                sunrise_core::position::BlockPos::containing(lv.store.base(key)?.position());
            Some([block.x, block.y, block.z])
        })
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
