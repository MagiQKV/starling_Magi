//! `LivingEntity.lastHurtByMob` is an `EntityReference`: a UUID that stands for
//! the entity once it is in the level. What a mob saves of it, how a value read
//! back resolves, and the same for the player in `lastHurtByPlayer`.
use crate::game::ServerGame;
use sunrise_core::nbt::{JavaString, Tag};
use sunrise_sim::{
    mobs::{Mob, Who},
    store::{
        base::{EntityBase, uuid_to_u128},
        key::EntityKey,
    },
};

impl ServerGame<'_> {
    /// `LivingEntity.addAdditionalSaveData`'s `last_hurt_by_mob` and
    /// `ticks_since_last_hurt_by_mob`, a PARTIAL projection at save time: both
    /// from `ai.last_hurt_by` while the attacker is a living mob with a
    /// registered UUID, in the level or in another loaded one it travelled to
    /// since, and at most 100 ticks have passed (`baseTick`
    /// drops the record after that, or once the attacker is dead). Otherwise
    /// both keys go, a copy read from loaded data included. A player attacker
    /// is not written. A reference read back that names nothing in the level
    /// yet (`ai.last_hurt_by_ref`) is written as it is. This is not
    /// `baseTick`'s cleanup itself, the AI's record, or `#no_anger`.
    pub fn put_last_hurt_by_mob(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        m: &Mob,
        base: &EntityBase,
        tag: &mut Tag,
    ) {
        let Tag::Compound(c) = tag else { return };
        // A reference read back and not resolved yet (its attacker is not in
        // the level) is kept as it is, for ever: `baseTick` cannot resolve it,
        // so it does not end it.
        if let Some(uuid) = m.ai.last_hurt_by_ref {
            c.insert("last_hurt_by_mob".into(), Tag::IntArray(uuid.to_vec()));
            c.insert(
                "ticks_since_last_hurt_by_mob".into(),
                Tag::Int((base.tick_count as i32).wrapping_sub(m.ai.last_hurt_by_time)),
            );
            return;
        }
        let since = (base.tick_count as i32).wrapping_sub(m.ai.last_hurt_by_time);
        let reference = match m.ai.last_hurt_by {
            Some(Who::Mob(attacker)) if since <= 100 => self.credited_mob_uuid(lp, attacker),
            _ => None,
        };
        match reference {
            Some(uuid) => {
                c.insert("last_hurt_by_mob".into(), Tag::IntArray(uuid.to_vec()));
                c.insert("ticks_since_last_hurt_by_mob".into(), Tag::Int(since));
            }
            None => {
                c.remove(&JavaString::from("last_hurt_by_mob"));
                c.remove(&JavaString::from("ticks_since_last_hurt_by_mob"));
            }
        }
    }
    /// The UUID of the living mob a kill credit recorded as `attacker` names
    /// now: that mob in the level, or in another loaded level, where the
    /// dimension changes since took it (`Levels::travelled`).
    fn credited_mob_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        attacker: u32,
    ) -> Option<[i32; 4]> {
        let mut id = attacker;
        loop {
            let entity = mod_api::EntityId::new(id)?;
            let store = &lp.common.lv.store;
            if let Some(key) = store.by_id(entity).and_then(|o| o.entity_key())
                && sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, store, key)
                    .is_some_and(|m| m.synced.alive())
            {
                return store.base(key).map(|base| base.uuid);
            }
            if self.mob_in_other_level(lp, id).is_some() {
                return self.server.levels.0.parked_stores().find_map(|store| {
                    let key = store.by_id(entity)?.entity_key()?;
                    let synced = sunrise_sim::mobs::mob_synced_ref(store, key)?;
                    synced.alive().then_some(store.base(key)?.uuid)
                });
            }
            id = self.server.levels.0.travelled(id)?;
        }
    }
    /// `EntityReference.getEntity` for `last_hurt_by_mob` read back from a save:
    /// a mob whose reference names an entity now in the level (a mob, or the
    /// player), or a mob in another loaded level (`getEntityInAnyDimension`),
    /// takes it as `last_hurt_by`, and `baseTick` ends it as it does any other.
    /// One naming nothing loaded stays a bare UUID, still saved. A reference to
    /// the mob itself resolves like any other (`getEntity` looks up the UUID
    /// and does not exclude the holder).
    pub fn resolve_last_hurt_by_refs(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let resolved: Vec<(EntityKey, Who)> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, m)| {
                let uuid = m.ai.last_hurt_by_ref?;
                let who = self
                    .resolve_who_by_uuid(lp, uuid)
                    .or_else(|| self.mob_by_uuid_elsewhere(lp, uuid).map(Who::Mob))?;
                Some((key, who))
            })
            .collect();
        for (key, who) in resolved {
            if let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) {
                mob.ai.last_hurt_by = Some(who);
                mob.ai.last_hurt_by_ref = None;
            }
        }
    }
    /// The mob resident under `uuid` in a loaded level other than the one in
    /// place, through each level's UUID index.
    fn mob_by_uuid_elsewhere(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: [i32; 4],
    ) -> Option<u32> {
        self.server.levels.0.parked_stores().find_map(|store| {
            let key = store.by_uuid(uuid_to_u128(uuid))?.entity_key()?;
            let id = store.base(key)?.id.get();
            self.mob_in_other_level(lp, id).is_some().then_some(id)
        })
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
