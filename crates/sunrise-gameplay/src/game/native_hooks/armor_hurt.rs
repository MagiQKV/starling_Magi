use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use sunrise_sim::health::HurtSource;

/// Marks an `armor_hurt` dispatch as running until dropped, also when a listener unwinds.
struct Dispatching {
    flag: Arc<AtomicBool>,
    outer: bool,
}

impl Dispatching {
    fn enter(flag: &Arc<AtomicBool>) -> Self {
        Self {
            outer: flag.swap(true, Ordering::AcqRel),
            flag: flag.clone(),
        }
    }
}

impl Drop for Dispatching {
    fn drop(&mut self) {
        self.flag.store(self.outer, Ordering::Release);
    }
}

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// Armor is about to take durability damage from a hit (NeoForge's
    /// `ArmorHurtEvent`, vanilla's `LivingEntity.doHurtEquipment`): once per
    /// hit, for the pieces that would wear, and first for the helmet alone when a
    /// falling block hits a player (`hurtHelmet`). `entity` is the wearer's entity id,
    /// `player` its UUID (None for a mob), `kind` its type and `source` the hit's
    /// damage type (`causing` and `direct` are 0: the hit does not carry them here). Each entry has
    /// its `slot`, the `stack`, the `damage` vanilla worked out and a
    /// `new_damage` a mod may change (0 for none; Unbreaking is applied
    /// after). Canceling means no armor damage. A server player's `feet`,
    /// `legs`, `chest` and `head`; a mob's `body` (a horse's armor).
    /// Server-side.
    pub(in crate::game) fn native_armor_hurt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: Option<u128>,
        entity: u32,
        kind: &str,
        source: &HurtSource<'_>,
        entries: &mut Vec<mod_api::ArmorHurt>,
        cancel: &mut bool,
    ) {
        let _dispatching = Dispatching::enter(&self.server.armor_hurt_dispatching);
        self.fire_armor_hurt(lp, player, entity, kind, source, entries, cancel);
    }
}
