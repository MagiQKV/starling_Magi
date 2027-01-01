use mod_api::{EntityRef, LivingRef};
use sunrise_core::identifier::Identifier;
use sunrise_sim::health::HurtSource;

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// An entity's loot table reads an enchantment's level (NeoForge's
    /// `EnchantedEntityLootEvent`), in the middle of the roll. `level` comes
    /// in as the living attacker's level, 0 without one, and what is left in
    /// it is what the table uses.
    pub(in crate::game) fn native_enchanted_entity_loot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: LivingRef,
        source: &HurtSource<'_>,
        attacker: Option<EntityRef>,
        enchantment: &Identifier,
        level: &mut u32,
    ) {
        self.fire_enchanted_entity_loot(lp, entity, source, attacker, enchantment, level);
    }
}
