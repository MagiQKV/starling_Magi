//! The removal in a player's break (`ServerPlayerGameMode.destroyBlock`): the block's parts
//! (`on_destroyed_by_player`, `IBlockExtension.onDestroyedByPlayer`) may take it over, and with
//! none answering `playerWillDestroy` and `Level.removeBlock` are vanilla's.
use super::{item_abilities::ability, storage_common};
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::native_hooks::player_destroyed_block::GameHooks as _;
use sunrise_items::{blocks::StateFacts, items::ItemStack};
use sunrise_world::level::classes::Class;
use sunrise_world::registry::BlockStateId;

/// What a player's removal of a block left for the break around it.
pub(in crate::game) struct PlayerRemoval {
    /// Whether the block was removed.
    pub removed: bool,
    /// The state the removal saw (vanilla's `adjustedState`: a cracked pot).
    pub state: BlockStateId,
    /// The one harvest answer, asked before the tool wore and the block went.
    pub harvest: bool,
    /// The main-hand stack as it was before the tool wore: what removal and loot see, whatever a
    /// listener does to the selected slot afterwards.
    pub tool: Option<ItemStack>,
    /// The stack the wear used up, if it broke.
    pub broken_tool: Option<ItemStack>,
    /// Whether the loot already dropped while the block still stood (a double plant's, whose tables
    /// read its other half), so the break neither rolls nor spawns it again.
    pub dropped_standing_loot: bool,
}

/// Where a break's drops go, and the experience a `break_block` listener set for them: what the
/// double plant's drop at `playerWillDestroy` needs from the break around it.
pub(in crate::game) struct StandingDrop<'a> {
    /// The stacks the break collects in place of spawning them.
    pub collect: Option<&'a mut Vec<ItemStack>>,
    /// The experience override of the `break_block` listeners.
    pub experience: Option<u32>,
}

impl crate::game::ServerGame<'_> {
    /// Remove the block `state` at `pos` for the player breaking it: `ServerPlayerGameMode.destroyBlock`
    /// from `playerWillDestroy` on (NeoForge's patch of it). `filled_hive` is a beehive with bees or
    /// honey.
    ///
    /// The order is NeoForge's: `playerWillDestroy` (pot cracking, piglin anger, a creaking heart's
    /// protector, tripwire disarming, a creative shulker box's or beehive's drop), then the main-hand
    /// stack is copied, the harvest answer is asked once (`hasCorrectToolForDrops`, with
    /// `can_harvest_block` and `player_harvest_check`) of the adjusted state, the tool wears
    /// (`ItemStack.mineBlock`), and the removal (`on_destroyed_by_player`, which may take it over, or
    /// `Level.removeBlock`) runs with that answer and that copy. Only a survival player's break asks
    /// and wears; a creative break harvests nothing. A survival break of a double plant rolls and
    /// drops its loot first, with both halves standing and whatever the tool or the removal does
    /// after (`DoublePlantBlock.playerWillDestroy`: before the tool wears, so the drops' random
    /// offsets come before `Unbreaking`'s draw, and whether or not the harvest check or the removal
    /// succeeds), and `playerDestroy` then drops nothing.
    pub(in crate::game) fn player_destroy_block_removal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
        facts: &StateFacts,
        filled_hive: bool,
        standing: StandingDrop<'_>,
    ) -> PlayerRemoval {
        let creative = lp.common.pl.creative;
        let block_entity = self.removed_block_entity_data(lp, pos, state);
        let state = self.player_will_destroy(lp, pos, state, facts, filled_hive);
        let tool = self.common.held(&lp.common).cloned();
        let double_plant = self
            .common
            .res
            .behaviours()
            .data(state)
            .is(Class::DoublePlant);
        let dropped_standing_loot = !creative && double_plant;
        if dropped_standing_loot {
            self.drop_standing_loot(lp, pos, state, tool.as_ref(), standing);
        }
        let (harvest, broken_tool) = if creative {
            (false, None)
        } else {
            let harvest = self.acting_can_harvest(lp, pos, state);
            (
                harvest,
                self.mine_block_with_held(lp, &facts.name, facts.hardness),
            )
        };
        let mut destroyed = None;
        if sunrise_gameplay_common::game::api_values::block_state::block_listens(
            mod_api::HookId::OnDestroyedByPlayer,
            state,
        ) {
            let player = self.native_acting_id(lp);
            self.native_on_destroyed_by_player(
                lp,
                player,
                pos,
                state,
                tool.as_ref(),
                harvest,
                &mut destroyed,
            );
        }
        let removed = match destroyed {
            Some(removed) => {
                if removed {
                    self.invalidate_active_player_breaks(lp, pos);
                    self.native_player_destroyed_block(lp, pos, state, block_entity);
                }
                removed
            }
            None => self.remove_block_as_player(lp, pos, creative, harvest),
        };
        PlayerRemoval {
            removed,
            state,
            harvest,
            tool,
            broken_tool,
            dropped_standing_loot,
        }
    }

    /// `DoublePlantBlock.playerWillDestroy`'s `Block.dropResources`: the loot rolled with both halves
    /// standing, and its item entities spawned (or collected) at once, before anything after draws
    /// from the level random. A double plant has no block entity to lend.
    fn drop_standing_loot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
        tool: Option<&ItemStack>,
        standing: StandingDrop<'_>,
    ) {
        let stacks = self.block_loot_at(lp, pos, state, tool);
        let breaker = Some(self.native_acting_id(lp));
        let dropped = self.player_block_dropped(
            lp,
            (pos, state),
            (breaker, tool, None),
            (stacks, standing.experience),
        );
        if let Some(kept) = standing.collect {
            kept.extend(dropped.items.into_iter().map(|item| item.stack));
            if dropped.experience > 0 {
                self.spawn_orbs(lp, pos.map(|v| f64::from(v) + 0.5), dropped.experience);
            }
        } else {
            self.spawn_block_drops(lp, pos, dropped);
        }
    }

    /// The block side effects of `Block.playerWillDestroy` that run before the vanilla
    /// behaviour library's removal (which adds the particles, the game event and the block
    /// entity's own effects); returns the adjusted state.
    fn player_will_destroy(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
        facts: &StateFacts,
        filled_hive: bool,
    ) -> BlockStateId {
        let creative = lp.common.pl.creative;
        let state = self.crack_mined_pot(lp, pos, state);
        // Block.playerWillDestroy: mining their gold angers all nearby piglins.
        if self.guarded_by_piglins(&facts.name) {
            self.anger_piglins(lp, false);
        }
        self.creaking_heart_broken(lp, pos, true);
        // TripWireBlock.playerWillDestroy: shears disarm the string first (flags
        // 260), so taking it down does not trip the hook.
        if &*facts.name == "minecraft:tripwire"
            && self.held_shears(lp, ability::SHEARS_DISARM)
            && let Some(disarmed) = self.common.with_props(state, &[("disarmed", "true")])
        {
            let at = BlockPos::new(pos[0], pos[1], pos[2]);
            self.with_level(lp, |b, level, ticks| {
                b.set_block(level, ticks, at, disarmed, 260)
            });
            self.post_block_game_event(lp, "minecraft:shear", pos, self.sculk_actor(), None);
        }
        if creative && storage_common::is_shulker_box(&facts.name) {
            self.drop_creative_shulker(lp, pos);
        }
        // BeehiveBlock.playerWillDestroy: a creative break still drops the hive
        // with its bees and honey level.
        if creative
            && filled_hive
            && self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::BLOCK_DROPS)
            && let Some(stack) = self.picked_stack(lp, pos, true)
        {
            self.spawn_item_own(lp, stack, pos.map(f64::from), 10);
        }
        state
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::block_items::BlockItemsGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;
