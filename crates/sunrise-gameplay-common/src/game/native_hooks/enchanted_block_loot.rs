use super::*;
use crate::game::container_loot_level::{BlockRollKind, BlockTableRoll};
use sunrise_items::items::BlockLootRoll;

impl GameLevel<'_> {
    /// NeoForge's `EnchantedBlockLootEvent`: a mod changes the enchantment level a block's loot table reads (authoritative levels only).
    #[inline(always)]
    pub(in crate::game) fn native_enchanted_block_loot(
        &self,
        call: super::fire::EnchantedBlockLootCall<'_>,
    ) {
        self.fire_enchanted_block_loot(call);
    }
    /// `Block.getDrops` of `state` at `pos`: its table rolled from its random sequence, else the level random.
    pub fn roll_block_loot(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        entity: Option<EntityRef>,
        roll: BlockLootRoll<'_>,
        source: Option<&sunrise_world::loot::copy::BlockSource>,
    ) -> Vec<ItemStack> {
        let at = [pos.x, pos.y, pos.z];
        let captured = source
            .is_none()
            .then(|| {
                self.pending.source(at).or_else(|| {
                    crate::game::spill_common::world_source(
                        self.world,
                        at,
                        &self.facts.get(state).name,
                        self.items,
                        |key, entity, block| self.encode_live_block_entity(key, entity, block),
                        state,
                    )
                })
            })
            .flatten();
        let Some(table) = self.items.block_loot_table(self.registry, state) else {
            return Vec::new();
        };
        self.roll_block_table(BlockTableRoll {
            table: &table,
            pos,
            state,
            kind: BlockRollKind::Break,
            roll,
            source: source.or(captured.as_deref()),
            entity,
        })
        .unwrap_or_else(|error| {
            log::error!("block loot {table} at {pos:?}: {error}");
            Vec::new()
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    use super::*;
    use mod_api::{EnchantedBlockLootEvent, Hooks, LevelHost};
    use std::sync::{Arc, Mutex};

    #[derive(Debug, PartialEq)]
    pub struct Read {
        pub pos: [i32; 3],
        pub state: mod_api::BlockState,
        pub tool: Option<String>,
        pub enchantment: String,
        pub level: u32,
        pub entity: Option<u32>,
    }

    /// Records every read and answers with `answer`, or leaves it.
    pub struct Fortune {
        pub answer: Option<u32>,
        pub reads: Arc<Mutex<Vec<Read>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Fortune {
        fn enchanted_block_loot(&self, _: &dyn LevelHost, event: &mut EnchantedBlockLootEvent<'_>) {
            self.reads.lock().unwrap().push(Read {
                pos: [event.pos.x, event.pos.y, event.pos.z],
                state: event.state,
                tool: event.tool.map(|tool| {
                    mod_api::__private::item_key_id(tool.item())
                        .unwrap()
                        .to_string()
                }),
                enchantment: event.enchantment.to_string(),
                level: event.level,
                entity: event.entity.map(|entity| entity.id().get()),
            });
            if let Some(answer) = self.answer {
                event.level = answer;
            }
        }
    }

    pub const POS: [i32; 3] = [1, 64, 1];
    pub const ROLLS: usize = 64;
}
