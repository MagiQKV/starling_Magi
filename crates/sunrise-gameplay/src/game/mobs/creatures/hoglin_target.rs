//! Apply a hoglin broadcast after its vanilla target selection and mod approval.
use super::{Vec3, Who};
use crate::game::native_mob_refs;

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn hoglin_attack_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: u32,
        target: Who,
        player: Option<u32>,
    ) {
        let current_player = self
            .mob_key_by_id(lp, mob)
            .and_then(|key| lp.common.lv.bodies.living(key)?.selected)
            .and_then(|incarnation| {
                self.server
                    .lan
                    .as_ref()?
                    .hub
                    .guests
                    .by_incarnation(incarnation)
            })
            .map(|guest| guest.conn);
        let position = |who: Who, current: bool| match who {
            Who::Mob(id) => {
                let key = native_mob_refs::mob_key(lp, id)?;
                let r = sunrise_sim::mobs::mob_read(
                    &lp.common.lv.bodies.mobs,
                    &lp.common.lv.store,
                    key,
                )?;
                r.synced.alive().then(|| r.base.position())
            }
            Who::Player => {
                let connection = if current { current_player } else { player };
                let id = mod_api::EntityId::new(
                    u32::try_from(self.player_entity_id_by_connection(lp, connection)?).ok()?,
                )?;
                let epoch = self.common.native_lifecycle.epoch()?;
                let p = self.entity_position(
                    lp,
                    mod_api::EntityRef::new(epoch, id, mod_api::Incarnation::ENTITY),
                )?;
                Some(Vec3::new(p[0], p[1], p[2]))
            }
        };
        let proposal = self.mob_and_base(lp, mob).and_then(|(_, m, base)| {
            sunrise_sim::mobs::piglin::receive_attack_target(m, base, target, position)
        });
        if let Some(target) = proposal {
            self.set_event_ai_target(lp, mob, Some(target), player);
        }
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
