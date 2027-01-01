//! Ender dragon handles for native server mods: the `Mob` state the dragon
//! keeps, its phase and the fight it belongs to, and the End's fight
//! itself, read and driven through the level.
use super::{
    Dim,
    commands::{Target, body_by_id, body_by_id_mut, entity_key_of},
    dragon::Fight,
    dragon_common::Dragon,
};
use mod_api::{DragonFightState, DragonPhase, DragonRef, EntityRef, LevelRef, LivingRef, MobRef};
use sunrise_gameplay_common::game::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;
use sunrise_sim::store::base::BaseFlags;

impl crate::game::ServerGame<'_> {
    /// The dragon an entity handle names now.
    pub(in crate::game::server_side) fn native_dragon<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<&'a Dragon> {
        let Target::Dragon(id) = self.native_entity_target(lp, entity)? else {
            return None;
        };
        let lv = &lp.common.lv;
        body_by_id(&lv.store, &lv.bodies.dragons, id)
    }
    pub(in crate::game::server_side) fn native_dragon_mut<'a>(
        &mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<&'a mut Dragon> {
        let Target::Dragon(id) = self.native_entity_target(lp, entity)? else {
            return None;
        };
        let lv = &mut lp.common.lv;
        body_by_id_mut(&lv.store, &mut lv.bodies.dragons, id)
    }

    /// The entity as the ender dragon, or None for another kind, a stale
    /// handle or a client.
    pub fn dragon(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<DragonRef> {
        self.native_dragon(lp, entity)?;
        Some(DragonRef::new(entity))
    }

    /// `EnderDragonPhaseManager.getCurrentPhase`.
    pub(in crate::game) fn dragon_phase(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        dragon: DragonRef,
    ) -> Option<DragonPhase> {
        Some(self.native_dragon(lp, dragon.entity())?.native_phase())
    }

    /// `EnderDragonPhaseManager.setPhase`: the dragon ends its phase and
    /// begins the new one fresh (targets and counters cleared), and the
    /// clients get the synced `DATA_PHASE`. Setting the phase it holds does
    /// nothing, as in vanilla (a strafing dragon keeps its player). No
    /// random draw. False for a stale handle or a client. The new phase
    /// runs from the dragon's next tick.
    pub(in crate::game) fn dragon_set_phase(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dragon: DragonRef,
        phase: DragonPhase,
    ) -> bool {
        let Some(d) = self.native_dragon_mut(lp, dragon.entity()) else {
            return false;
        };
        d.set_native_phase(phase);
        self.end_dragon_flame(lp);
        self.sync_dragon_synced(lp);
        true
    }

    /// The dragon's fight: Sunrise keeps the End's fight only, so it is the
    /// fight of a dragon in the level in place when that is the End.
    fn native_dragon_fight<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        dragon: DragonRef,
    ) -> Option<&'a Fight> {
        self.native_dragon(lp, dragon.entity())?;
        (lp.common.lv.dim() == Dim::End && lp.lv.fight.loaded).then_some(&lp.lv.fight)
    }

    /// `EnderDragonFight.aliveCrystals`: the crystals the last scan found
    /// (every 100 ticks). None for a stale handle, a client, or a dragon
    /// outside the End or whose fight is not loaded.
    pub(in crate::game) fn dragon_alive_crystals(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        dragon: DragonRef,
    ) -> Option<i32> {
        Some(self.native_dragon_fight(lp, dragon)?.alive_crystals)
    }

    /// `EnderDragonFight.hasPreviouslyKilledDragon`. None as
    /// `alive_crystals` is.
    pub(in crate::game) fn dragon_previously_killed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        dragon: DragonRef,
    ) -> Option<bool> {
        Some(self.native_dragon_fight(lp, dragon)?.previously_killed)
    }

    /// `EnderDragonFight`'s state, read in place or parked: Sunrise keeps the
    /// End's fight only. None as the host call says.
    pub(in crate::game) fn level_dragon_fight(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Option<DragonFightState> {
        self.native_level_world(lp, level)?;
        if level.dimension_id() != Dim::End.id() {
            return None;
        }
        self.server
            .levels
            .0
            .fight(lp, Dim::End)
            .filter(|fight| fight.loaded)
            .map(Fight::api)
    }

    /// Whether a fight write may run on `level`: the End in place, on the
    /// server, named by a current handle.
    fn native_fight_write_allowed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> bool {
        self.common.is_logical_server()
            && self.level_handle_current(lp, level)
            && lp.common.lv.dim() == Dim::End
            && lp.common.lv.dim().key() == level.dimension()
    }

    /// `EnderDragonFight.tryRespawn`. True when a respawn started; false while an open
    /// transaction holds state it could touch, since the respawn runs at once.
    pub(in crate::game) fn level_dragon_fight_try_respawn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> bool {
        self.in_handle_level(lp, level, (), (), |game, lp| {
            if game.common.transactions.overlaps(lp.common.lv.dim()) {
                return Err(());
            }
            Ok(game.while_suspended(lp, |game, lp| {
                game.native_fight_write_allowed(lp, level) && game.try_respawn(lp)
            }))
        })
        .unwrap_or(false)
    }

    /// `EnderDragonFight.resetSpikeCrystals`.
    pub(in crate::game) fn level_dragon_fight_reset_spike_crystals(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> bool {
        if !self.native_fight_write_allowed(lp, level) {
            return false;
        }
        self.load_fight(lp);
        self.reset_spike_crystals(lp);
        true
    }

    /// `EnderDragon.canAttack` (`canBeSeenAsEnemy`) and `Mob.asValidTarget`
    /// for the targets Sunrise models: mobs and players. Armor stands, end
    /// crystals and the like are not supported.
    fn native_dragon_valid_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: Target,
    ) -> bool {
        match target {
            Target::Mob(id) => {
                let lv = &lp.common.lv;
                entity_key_of(&lv.store, id).is_some_and(|key| {
                    lv.store.base(key).is_some_and(|base| {
                        !base.is_removed() && !base.flags.contains(BaseFlags::INVULNERABLE)
                    }) && lv.bodies.mobs.get(key).is_some()
                        && sunrise_sim::mobs::mob_synced_ref(&lv.store, key)
                            .is_some_and(|s| s.alive())
                })
            }
            Target::Player | Target::Guest(_) => self
                .native_player_facts(lp, target)
                .is_some_and(|p| p.alive && !p.invulnerable && !matches!(p.mode, 1 | 3)),
            _ => false,
        }
    }

    /// `Mob.getTarget` for the dragon: the mob or player a mod set, None once
    /// it is no longer a valid target. The dragon's flight never sets or
    /// reads it.
    pub(in crate::game::server_side) fn native_dragon_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<LivingRef> {
        let target = self.entity(lp, self.native_dragon(lp, entity)?.target?)?;
        self.native_dragon_valid_target(lp, self.native_entity_target(lp, target)?)
            .then(|| self.living(lp, target))?
    }

    /// `Mob.setTarget` for the dragon; None clears it. An invalid target is
    /// refused (false, unchanged) where vanilla stores None. False too for a
    /// stale handle or a target that is not a mob or a player.
    pub(in crate::game::server_side) fn native_dragon_set_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        target: Option<LivingRef>,
    ) -> bool {
        if self.native_dragon(lp, entity).is_none() {
            return false;
        }
        if let Some(target) = target
            && !self
                .native_entity_target(lp, target.entity())
                .is_some_and(|t| self.native_dragon_valid_target(lp, t))
        {
            return false;
        }
        let Some(target) = self.native_mob_target_event(lp, MobRef::new(entity), target, false)
        else {
            return false;
        };
        let id = match target {
            None => None,
            Some(target) => {
                let valid = self
                    .native_entity_target(lp, target.entity())
                    .is_some_and(|t| self.native_dragon_valid_target(lp, t));
                if !valid {
                    return false;
                }
                Some(target.entity().id().get())
            }
        };
        let Some(dragon) = self.native_dragon_mut(lp, entity) else {
            return false;
        };
        dragon.target = id;
        true
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
