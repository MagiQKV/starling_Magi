use super::general_entity_tick::GeneralTickAccess;
use crate::game::ServerGame;
use mod_api::{EntityRef, EntityServerScope};
use sunrise_sim::health::HurtSource;

/// What the hurt part of a general row answered, and what it asked the engine to do after it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::game) struct GeneralHurtAnswer {
    /// `Entity.hurtServer`'s result.
    pub accepted: bool,
    /// `Entity.markHurt`.
    pub mark_hurt: bool,
    /// `gameEvent(ENTITY_DAMAGE)`.
    pub damage_event: bool,
}

impl ServerGame<'_> {
    /// Ask the hurt part of the resident general row `subject`, of type `kind`, about one hit:
    /// the row and the server host are lent sequentially, as to its tick. A hit nothing answers
    /// is refused.
    pub(in crate::game) fn hurt_general_row_scoped(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        subject: EntityRef,
        source: &HurtSource<'_>,
        amount: f32,
    ) -> GeneralHurtAnswer {
        let mut answer = GeneralHurtAnswer::default();
        let mut access = GeneralTickAccess::new(
            lp,
            self,
            subject,
            kind,
            mod_api::__private::resolved_entity_type_key(kind),
        );
        native_general_entity_hurt(mod_api::__private::GeneralEntityHurtCall {
            kind,
            subject: EntityServerScope::new(&mut access),
            source,
            amount,
            accepted: &mut answer.accepted,
            mark_requested: &mut answer.mark_hurt,
            damage_event_requested: &mut answer.damage_event,
        });
        answer
    }
}

/// `Entity.hurtServer` of a general row, after the engine's guards let the hit through.
pub(in crate::game) fn native_general_entity_hurt(
    call: mod_api::__private::GeneralEntityHurtCall<'_>,
) {
    crate::game::native_hooks::fire::fire_general_entity_hurt(call);
}
