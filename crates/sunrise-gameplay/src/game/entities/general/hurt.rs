//! PURPOSE: damage to a general entity row (#5084): `Entity.hurtServer` for a type a mod declares.
//! WHY: every damage route ends in one answer per kind, the one a Java class gives in its own
//! `hurtServer` override. The engine runs vanilla's guards, then the type's hurt part, and the part's
//! `accepted` is the hit's result.
//! REFS: vanilla `Entity.isInvulnerableToBase` (removed; `Invulnerable` unless the source
//! `#bypasses_invulnerability` or is a creative player's; `#is_fire` against fire immunity; `#is_fall`
//! against `#fall_damage_immune`), `Entity.isInvulnerableTo` (the guard, then NeoForge's
//! `EntityInvulnerabilityCheckEvent`), `Entity.hurtServer`, `Entity.markHurt`, `Entity.gameEvent`.
//! LOGS: none. READS-BY: `hurt_target` (`EntityRef::hurt`, `/damage`), a player's attack, projectile
//! hits, explosions, and a burning row's fire tick. ENDS-WHEN: never.

use crate::game::ServerGame;
use mod_api::{EntityId, EntityRef, Incarnation};
use sunrise_gameplay_common::game::{
    general::{general_key, general_type_catalog},
    transactions::TransactionsGameExt as _,
};
use sunrise_items::items::EntityTypeTags;
use sunrise_sim::health::{BodyImmunity, HurtSource};

impl ServerGame<'_> {
    /// `Entity.hurtServer` for a general row: the engine's guards, then its type's part.
    pub(in crate::game) fn hurt_general_row_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        amount: f32,
        source: HurtSource<'_>,
        creative: bool,
    ) -> bool {
        if !amount.is_finite() || amount < 0.0 {
            return false;
        }
        let Some(damage) = self.common.health_resources.damage.id(source.damage_type) else {
            return false;
        };
        let Some(row) = self.common.general_row(&lp.common, id) else {
            return false;
        };
        let catalog = general_type_catalog();
        let kind = catalog.key(row.type_slot);
        let vanilla = BodyImmunity {
            removed: false, // general_row already excludes removed rows.
            invulnerable: row.base.invulnerable,
            creative_source: creative,
            fire_immune: catalog.fire_immune(row.type_slot),
            fall_immune: world_items!(self)
                .entity_type_tags
                .has_flag(kind, EntityTypeTags::FALL_DAMAGE_IMMUNE),
            source_has_tag: |tag| {
                self.common
                    .health_resources
                    .damage
                    .immunity_tag(damage, tag)
            },
        }
        .vanilla();
        if self.native_nonliving_invulnerable(lp, id, kind, source, vanilla) {
            return false;
        }
        if !mod_api::__private::entity_part_hooked(
            mod_api::HookId::GeneralEntityHurt,
            "general_entity_hurt",
            kind,
        ) {
            return false;
        }
        let Some(epoch) = self.common.native_lifecycle.epoch() else {
            return false;
        };
        let Some(entity) = EntityId::new(id) else {
            return false;
        };
        let failures = mod_api::runtime::isolated_failures();
        let Ok(answer) = self.storage_transaction_settled(lp, |game, lp, _| {
            let answer = game.hurt_general_row_scoped(
                lp,
                kind,
                EntityRef::new(epoch, entity, Incarnation::ENTITY),
                &source,
                amount,
            );
            if mod_api::runtime::isolated_failures() == failures {
                Ok(answer)
            } else {
                Err(())
            }
        }) else {
            return false;
        };
        if let Some((key, at)) = general_key(&lp.common.lv, id).and_then(|key| {
            let at = lp.common.lv.store.base(key)?.position();
            Some((key, [at.x, at.y, at.z]))
        }) {
            if answer.mark_hurt {
                self.edit_server(lp)
                    .request_sync(key, sunrise_sim::store::entity_store::SyncBits::VELOCITY);
            }
            if answer.damage_event {
                self.sculk_prepare(lp);
                let context = self.entity_event_context(lp, id, None);
                self.post_game_event(lp, "minecraft:entity_damage", at, context);
            }
        }
        answer.accepted
    }
}
