use super::*;
use mod_api::{
    EntityRef, EntityServerAccess, EntityServerScope, EntitySubjectView, ResidentGeneralEntity,
    ServerHost,
};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::{
    commands_common::{Target, entity_key_of, entity_pitch},
    general::GeneralRow,
    transactions::OpenTransactions,
};
use sunrise_sim::lan::playerdata::ints_uuid;
use sunrise_sim::store::base::EntityBase;

pub(in crate::game) struct ResidentGeneralRow<'a> {
    pub(in crate::game) row: &'a mut GeneralRow,
    pub(in crate::game) base: &'a EntityBase,
    pub(in crate::game) staged_velocity: &'a mut Option<Vec3>,
    pub(in crate::game) staged_rotation: &'a mut Option<[f32; 2]>,
    pub(in crate::game) staged_reset_fall_distance: &'a mut bool,
    pub(in crate::game) journal: &'a mut OpenTransactions,
    pub(in crate::game) level: sunrise_gameplay_common::game::transactions::LevelKey,
    pub(in crate::game) kind: &'a str,
}

pub struct GeneralTickAccess<'g, 'w, 'k> {
    pub at: crate::game::server_side::ServerAt<'g, 'w>,
    pub subject: EntityRef,
    pub kind: &'k str,
    pub kind_key: Option<mod_api::EntityTypeKey>,
}

impl<'g, 'w, 'k> GeneralTickAccess<'g, 'w, 'k> {
    pub fn new(
        lp: &'g mut crate::game::server_side::ServerTurn,
        game: &'g mut crate::game::ServerGame<'w>,
        subject: EntityRef,
        kind: &'k str,
        kind_key: Option<mod_api::EntityTypeKey>,
    ) -> Self {
        Self {
            at: crate::game::server_side::ServerAt { g: game, lp },
            subject,
            kind,
            kind_key,
        }
    }
}

/// The authoritative tick of one general entity row of type `kind`
/// (`mymod:robot`) (#792 stage 4): `ServerLevel.tickNonPassenger`'s
/// `entity.tick()` for a row the type registry owns, its rider subtree
/// ticked after it. The scope lends the live row sequentially with `ServerHost`.
/// Vanilla families never reach this call. Server-side.
pub(in crate::game) fn native_general_entity_tick(
    call: mod_api::__private::GeneralEntityTickCall<'_>,
) {
    crate::game::native_hooks::fire::fire_general_entity_tick(call);
}

impl EntityServerAccess for GeneralTickAccess<'_, '_, '_> {
    fn route_kind(&self) -> Option<mod_api::EntityTypeKey> {
        self.kind_key
    }

    fn with_view(&mut self, call: &mut dyn FnMut(EntitySubjectView<'_>)) {
        if !self.at.g.is_logical_server()
            || self.at.g.native_lifecycle.epoch() != Some(self.subject.epoch())
            || self
                .at
                .lp
                .common
                .lv
                .persist
                .contains_removal(&Target::General(self.subject.id().get()))
        {
            return;
        }
        let level =
            sunrise_gameplay_common::game::transactions::LevelKey::of(&self.at.lp.common.lv);
        let Some(key) = entity_key_of(&self.at.lp.common.lv.store, self.subject.id().get()) else {
            return;
        };
        let common = &mut self.at.g.common;
        let lv = &mut self.at.lp.common.lv;
        let (Some(row), Some(base)) = (lv.bodies.general.get_mut(key), lv.store.base(key)) else {
            return;
        };
        let mut staged_velocity = None;
        let mut staged_rotation = None;
        let mut staged_reset_fall_distance = false;
        let mut data = ResidentGeneralRow {
            row,
            base,
            staged_velocity: &mut staged_velocity,
            staged_rotation: &mut staged_rotation,
            staged_reset_fall_distance: &mut staged_reset_fall_distance,
            journal: &mut common.transactions,
            level,
            kind: self.kind,
        };
        call(EntitySubjectView::new(self.subject, &mut data));
        if staged_velocity.is_some() || staged_rotation.is_some() || staged_reset_fall_distance {
            let mut edit = self.at.g.edit_server(self.at.lp);
            if let Some((mut actor, _)) = edit.turn_view(key) {
                if let Some(velocity) = staged_velocity {
                    actor.set_velocity(velocity);
                }
                if let Some([yaw, pitch]) = staged_rotation {
                    actor.set_rotation(yaw, pitch);
                }
                if staged_reset_fall_distance {
                    actor.set_fall_distance(0.0);
                }
            }
        }
    }

    fn host(&mut self) -> &mut dyn ServerHost {
        &mut self.at
    }

    fn with_current_transaction_scope(
        &mut self,
        callback: &mut dyn for<'loan> FnMut(
            &'loan mut dyn mod_api::EntityServerAccess,
            &'loan mod_api::TransactionContext,
        ),
    ) -> Result<(), mod_api::TransactionUnavailable> {
        let frame = self
            .at
            .g
            .current_storage_frame()
            .ok_or(mod_api::TransactionUnavailable)?;
        frame.lend(|tx| callback(self, tx));
        Ok(())
    }

    fn with_transaction_scope(
        &mut self,
        callback: &mut dyn for<'loan> FnMut(
            &'loan mut dyn mod_api::EntityServerAccess,
            &'loan mod_api::TransactionContext,
        ) -> bool,
    ) -> Result<bool, mod_api::TransactionScopeError> {
        let (subject, kind, kind_key) = (self.subject, self.kind, self.kind_key);
        self.at
            .g
            .scoped_storage(&mut *self.at.lp, |game, lp, tx| {
                let mut child = GeneralTickAccess::new(lp, game, subject, kind, kind_key);
                callback(&mut child, tx).then_some(())
            })
            .map(|settled| settled.is_some())
    }
}

impl ResidentGeneralRow<'_> {
    fn velocity(&self) -> Vec3 {
        (*self.staged_velocity).unwrap_or(self.base.velocity)
    }
}

impl ResidentGeneralEntity for ResidentGeneralRow<'_> {
    fn kind(&self) -> &str {
        self.kind
    }
    fn position(&self) -> [f64; 3] {
        let p = self.base.position();
        [p.x, p.y, p.z]
    }
    fn delta_movement(&self) -> [f64; 3] {
        let v = self.velocity();
        [v.x, v.y, v.z]
    }
    fn rotation(&self) -> [f32; 2] {
        self.row.rotation
    }
    fn uuid(&self) -> u128 {
        ints_uuid(self.row.uuid)
    }
    fn set_delta_movement(&mut self, velocity: [f64; 3]) -> bool {
        if !velocity.iter().all(|v| v.is_finite()) {
            return false;
        }
        let current = self.velocity();
        if let Some(kept) = self
            .journal
            .journal_general_entity(self.level, self.base.key())
        {
            kept.velocity.get_or_insert(current);
        }
        *self.staged_velocity = Some(Vec3::new(velocity[0], velocity[1], velocity[2]));
        true
    }
    fn set_rotation(&mut self, yaw: f32, pitch: f32) -> bool {
        if !yaw.is_finite() || !pitch.is_finite() {
            return false;
        }
        if let Some(kept) = self
            .journal
            .journal_general_entity(self.level, self.base.key())
        {
            kept.rotation.get_or_insert(self.row.rotation);
        }
        let rotation = [yaw, entity_pitch(pitch)];
        self.row.rotation = rotation;
        *self.staged_rotation = Some(rotation);
        true
    }
    fn reset_fall_distance(&mut self) {
        if let Some(kept) = self
            .journal
            .journal_general_entity(self.level, self.base.key())
        {
            kept.fall_distance.get_or_insert(self.row.fall_distance);
        }
        self.row.fall_distance = 0.0;
        *self.staged_reset_fall_distance = true;
    }
}

impl crate::game::ServerGame<'_> {
    /// Dispatch the authoritative tick of one resident general entity row of type `kind`,
    /// lending its live row sequentially with `ServerHost`.
    pub(crate) fn tick_general_row_scoped(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        kind_key: Option<mod_api::EntityTypeKey>,
        subject: mod_api::EntityRef,
    ) {
        let mut access = GeneralTickAccess::new(lp, self, subject, kind, kind_key);
        native_general_entity_tick(mod_api::__private::GeneralEntityTickCall {
            kind,
            subject: EntityServerScope::new(&mut access),
        });
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
