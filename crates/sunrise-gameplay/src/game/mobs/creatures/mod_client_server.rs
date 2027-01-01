use crate::game::ServerGame;
use crate::game::loot_facts::{EntityReadScope, StoreEntityReads};
use sunrise_gameplay_common::game::container_loot_level::OwnedEntityFacts;
use sunrise_gameplay_common::game::item_abilities::{ItemAbilitiesGameExt1 as _, ability};
use sunrise_sim::mobs::{Species, Who};
use sunrise_sim::store::key::EntityKey;
use sunrise_world::loot::access::LootEntityReads as _;

impl ServerGame<'_> {
    /// `Armadillo.mobInteract`: a brush brushes a scute off an adult
    /// (`brushOffScute`) and loses 16 durability.
    pub(in crate::game) fn interact_armadillo(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let Some(r) =
            sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
        else {
            return false;
        };
        let (m, base) = (r.mob, r.base);
        if !self.common.held(&lp.common).is_some_and(|s| {
            self.stack_can_perform(lp, s, ability::BRUSH_BRUSH, item == "minecraft:brush")
        }) || m.species() != Species::Armadillo
            || !r.synced.alive()
            || m.is_baby()
        {
            return false;
        }
        let (id, at) = (base.id.get(), base.position());
        let feet = at.components();
        let kind = crate::game::native_hooks::mob_kind(m);
        let tool = self.common.held(&lp.common).cloned();
        let table = "minecraft:brush/armadillo";
        let Some(target) = self.mob_loot_facts(lp, key) else {
            return false;
        };
        let actor = self.acting_loot_facts(lp);
        let mut stacks = self.entity_interact_loot_at(lp, table, target, actor, tool.as_ref());
        let player = Some(self.native_acting_id(lp));
        self.native_use_drops(
            lp,
            table,
            feet,
            None,
            Some((id, &kind)),
            player,
            tool.as_ref(),
            &mut stacks,
        );
        for d in stacks {
            self.spawn_at_location(lp, at, 0.0, d);
        }
        self.server_play_sound("minecraft:entity.armadillo.brush", feet, 1.0, 1.0);
        let ctx = self.who_context(lp, Some(Who::Mob(id)), None);
        self.post_game_event(lp, "minecraft:entity_interact", feet, ctx);
        // ItemStack.hurtAndBreak(16).
        if !lp.common.pl.creative
            && let Some(stack) = tool
        {
            let max = self
                .common
                .res
                .items()
                .get(&stack.item)
                .map_or(0, |i| i.max_damage);
            if max > 0 {
                self.damage_held(lp, 16);
            }
        }
        true
    }
    /// The mob `key` as `THIS_ENTITY`, copied out so the roll's operands can borrow the game mutably.
    pub(in crate::game) fn mob_loot_facts(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<OwnedEntityFacts> {
        let lv = &lp.common.lv;
        let baby = lv.bodies.mobs.get(key)?.is_baby();
        let tags = self.server.world_tables.0.as_ref()?.tag_generation();
        let scope = EntityReadScope {
            level: lv,
            tags,
            scores: &self.common.score,
            variants: self.world_variants(),
            capture: None,
        };
        let reads = StoreEntityReads::new(scope, key, baby)?;
        let facts = reads.facts();
        Some(OwnedEntityFacts {
            row: facts.row,
            uuid: facts.uuid,
            pos: facts.pos,
            flags: facts.flags,
            team: reads.team().map(str::to_owned),
        })
    }
}

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;
