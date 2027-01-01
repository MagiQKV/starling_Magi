use super::combat_common::PlayerCredit;
use sunrise_gameplay_common::game::native_knockback_credit::CreditEntity;
use sunrise_gameplay_common::game::native_knockback_credit::CreditPlan;
use sunrise_gameplay_common::game::native_knockback_credit::HurtBy;
use sunrise_sim::{
    health::Attack,
    mobs::{Species, Who},
};

impl crate::game::ServerGame<'_> {
    /// The attacking entity's canonical UUID, already assigned on creation or admission.
    pub fn known_attacker_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<[i32; 4]> {
        let store = &lp.common.lv.store;
        mod_api::EntityId::new(id)
            .and_then(|eid| store.by_id(eid))
            .and_then(|at| at.entity_key())
            .and_then(|key| store.base(key))
            .map(|base| base.uuid)
    }
    /// The credited entity and its main hand: in the level in place, or a mob
    /// a kill credit found in another loaded level.
    pub(in crate::game::server_side) fn knockback_credit_entity(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: i32,
    ) -> CreditEntity {
        if id == 0 {
            return CreditEntity::default();
        }
        if self.entity(lp, id as u32).is_some() {
            let [main, _] = self.attack_of(lp, id).held;
            return CreditEntity { id, main };
        }
        match self.mob_in_other_level(lp, id as u32) {
            Some((_, mob)) => CreditEntity {
                id,
                main: mob.extra.main_hand_stack().cloned(),
            },
            None => CreditEntity::default(),
        }
    }
    pub(in crate::game::server_side) fn knockback_player_credit(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        credit: PlayerCredit,
    ) -> (PlayerCredit, CreditEntity) {
        let id = self
            .resolve_player_credit(lp, credit)
            .and_then(|connection| self.player_entity_id_by_connection(lp, connection))
            .unwrap_or(0);
        (credit, self.knockback_credit_entity(lp, id))
    }
    /// Capture only this victim's possible credit holders, not a table of every entity.
    /// UUID responsibility is committed by the loan at the accepted-hit memory point.
    pub fn prepare_knockback_credit(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        victim: i32,
        attacker: Option<Who>,
        attack: &Attack,
    ) -> CreditPlan {
        let observed = mod_api::__private::listened(mod_api::HookId::LivingKnockback);
        let mob_id = |key| {
            lp.common
                .lv
                .store
                .base(key)
                .map(|base| base.id.get() as i32)
        };
        let mob = observed
            .then(|| {
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .find(|(key, _)| mob_id(*key) == Some(victim))
                    .map(|(_, mob)| mob)
            })
            .flatten();
        let existing_player = self.living_credit(lp, victim as u32);
        let existing_player_live =
            existing_player.is_some_and(|credit| self.resolve_player_credit(lp, credit).is_some());
        let player = mob.and(existing_player);
        let responsibility = match attacker {
            Some(Who::Player) => attack
                .player_uuid
                .map(|uuid| Some(PlayerCredit(sunrise_sim::lan::playerdata::ints_uuid(uuid)))),
            Some(Who::Mob(id)) => lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .find(|(key, mob)| {
                    mob_id(*key) == Some(id as i32)
                        && mob.species() == Species::Wolf
                        && mob.extra.tame
                })
                .map(|(_, wolf)| {
                    wolf.extra
                        .owner
                        .map(|uuid| PlayerCredit(sunrise_sim::lan::playerdata::ints_uuid(uuid)))
                }),
            None => None,
        };
        let responsibility_live = responsibility
            .flatten()
            .is_some_and(|credit| self.resolve_player_credit(lp, credit).is_some());
        let entity = |id| {
            if observed {
                self.knockback_credit_entity(lp, id)
            } else {
                CreditEntity::default()
            }
        };
        let credited_player = |credit| {
            if observed {
                self.knockback_player_credit(lp, credit)
            } else {
                (credit, CreditEntity::default())
            }
        };
        let previous_mob = mob
            .and_then(|mob| mob.ai.last_hurt_by)
            .and_then(|who| match who {
                Who::Mob(id) => Some(id),
                Who::Player => None,
            })
            .map(|id| {
                let credited = self
                    .credited_entity(lp, id)
                    .map_or(0, |e| e.id().get() as i32);
                (id, entity(credited))
            });
        let hurt_by = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .any(|(key, m)| mob_id(key) == Some(victim) && m.species() == Species::Villager)
            .then(|| HurtBy {
                // The hit's own player (a guest's cloud's owner), not whoever acts now.
                player: attack.player_uuid,
                attacker: match attacker {
                    Some(Who::Mob(id)) => self.known_attacker_uuid(lp, id).map(|uuid| (id, uuid)),
                    _ => None,
                },
                trade_feedback: attacker == Some(Who::Player)
                    && attack.player_uuid.is_some_and(|uuid| {
                        self.villager_trade_will_notify(lp, victim as u32, uuid)
                    }),
            });
        let fixed = if observed && mob.is_none() {
            self.entity(lp, victim as u32)
                .and_then(|entity| self.living(lp, entity))
                .and_then(|living| self.living_kill_credit(lp, living))
                .map(|credit| entity(credit.id().get() as i32))
                .unwrap_or_default()
        } else {
            CreditEntity::default()
        };
        let ridden = mob
            .and_then(|_| {
                lp.common
                    .lv
                    .store
                    .by_id(mod_api::EntityId::new(victim as u32)?)
            })
            .is_some_and(|at| lp.common.lv.store.riding().first_passenger(at).is_some());
        CreditPlan {
            victim,
            ridden,
            player: player.map(credited_player),
            existing_player_live,
            previous_mob: previous_mob.unwrap_or_default(),
            attacking_mob: match attacker {
                Some(Who::Mob(id)) => entity(id as i32),
                _ => CreditEntity::default(),
            },
            responsibility: responsibility.map(|credit| credit.map(credited_player)),
            responsibility_live,
            fixed,
            hurt_by,
        }
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
