//! Block entities removed by the block behaviour (`LevelChunk.setBlockState`
//! running `BlockEntity.preRemoveSideEffects`) and the resources a destroyed
//! block drops (`Block.dropResources`), drawn from the level random at the
//! moment vanilla draws them. The item entities they make are added to the
//! world as soon as the behaviour returns, within the same tick.
use super::GameLevel;
use crate::game::loot_facts::{
    EntityReadScope, PlayerLootReads, StoreEntityReads, level_id_for_loan, loot_operands,
};
use crate::game::server_side::acting_state::entity_key_of;
use crate::game::server_side::level_loan::LevelLoanScope;
use mod_api::{EntityId, EntityRef, Incarnation};
use sunrise_core::geometry::Vec3;
use sunrise_core::identifier::Identifier;
use sunrise_core::nbt::{Compound, Tag};
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::container_loot_level::{
    OwnedEntityFacts, OwnedNbt, SliceDynamicDrops, state_block_facts,
};
use sunrise_gameplay_common::game::spill_common::{
    BlockDrops, BlockItemDrop, EntityTeleport, Pending, Spawn, UsedDrops, live_full_metadata,
    saved_entity, world_source,
};
use sunrise_gameplay_common::game::transactions::{After, TransactionsGameExt as _};
use sunrise_items::items::{BlockLootRoll, ItemStack};
use sunrise_level::containers::BlockEntity;
use sunrise_level::world::loan::RandomLoan;
use sunrise_world::loot::access::{
    LootEntityFacts, LootEntityReads as _, LootError, LootFacts, LootNbtRead, LootOps, LootParam,
    LootStreams, ParamSet,
};
use sunrise_world::loot::{LootAbilityTool, LootToolAccess, eval};
use sunrise_world::registry::BlockStateId;

/// The table a server roll draws and what its context holds beyond the block.
struct ServerTableRoll<'r> {
    table: Option<&'r str>,
    pos: [i32; 3],
    state: BlockStateId,
    tool: Option<&'r ItemStack>,
    roll: BlockLootRoll<'r>,
    entity: Option<Compound>,
    this: Option<OwnedEntityFacts>,
    interacting: Option<&'r OwnedEntityFacts>,
}

fn entity_compound(source: Option<&sunrise_world::loot::copy::BlockSource>) -> Option<Compound> {
    source.and_then(|source| match &source.nbt {
        Tag::Compound(compound) => {
            let mut compound = compound.clone();
            if !source.components.is_empty() {
                compound.insert(
                    "components".into(),
                    Tag::Compound(source.components.clone()),
                );
            }
            Some(compound)
        }
        _ => None,
    })
}

fn owned_facts(facts: LootEntityFacts<'_>, team: Option<&str>) -> OwnedEntityFacts {
    OwnedEntityFacts {
        row: facts.row,
        uuid: facts.uuid,
        pos: facts.pos,
        flags: facts.flags,
        team: team.map(str::to_owned),
    }
}

/// Lets `say` change each use's run of `spawns`, newest first so the earlier
/// ranges hold. A run's stacks keep their spots, and a stack `say` adds takes
/// the run's last spot, else the block's top.
fn retell_runs(
    spawns: &mut Vec<Spawn>,
    used: &[UsedDrops],
    mut say: impl FnMut(&UsedDrops, [f64; 3], &mut Vec<ItemStack>),
) {
    for used in used.iter().rev() {
        let run: Vec<Spawn> = spawns.drain(used.start..used.end).collect();
        let mut drops: Vec<ItemStack> = run.iter().map(|s| s.stack.clone()).collect();
        let origin = used.pos.map(|c| f64::from(c) + 0.5);
        say(used, origin, &mut drops);
        let top = [origin[0], origin[1] + 0.5, origin[2]];
        let kept: Vec<Spawn> = drops
            .into_iter()
            .enumerate()
            .map(|(i, stack)| Spawn {
                random: run.get(i).and_then(|s| s.random),
                stack,
                pos: run.get(i).or(run.last()).map_or(top, |s| s.pos),
                motion: run.get(i).and_then(|s| s.motion),
                delay: run.get(i).map_or(10, |s| s.delay),
            })
            .collect();
        spawns.splice(used.start..used.start, kept);
    }
}

/// `Block.getDrops(state, level, pos, blockEntity, entity, tool)` for the block still
/// standing: `drop_resources_now`'s roll, with what the block entity copies into the drops,
/// drawn from the same random, but nothing popped, no `block_drops` event and no
/// experience. A scratch record keeps a break in progress at `pos` as it was.
pub(in crate::game::server_side) fn block_drops_of(
    level: &mut GameLevel<'_>,
    pos: BlockPos,
    state: BlockStateId,
    tool: Option<&ItemStack>,
    entity: Option<EntityRef>,
) -> Vec<ItemStack> {
    let key = (pos.x, pos.y, pos.z);
    let at = [pos.x, pos.y, pos.z];
    let mut copied = Pending::default();
    if let Some(block_entity) = level.world.block_entities.get(&key) {
        let name = &level.facts.get(state).name;
        let current = level.encode_live_block_entity(key, block_entity, name);
        let saved = live_full_metadata(level.world, key, block_entity, name, level.items, current);
        copied.record_from(level.world, at, saved, state);
    } else if let Some(tag) = saved_entity(level.world, at) {
        copied.record_saved(at, &tag, state);
    }
    let dynamic = copied.dynamic(at);
    let roll = sunrise_items::items::BlockLootRoll {
        held: tool,
        dynamic: &dynamic,
        breaker: entity.is_some(),
        ..Default::default()
    };
    let source = copied.source(at);
    let mut drops = level.roll_block_loot(pos, state, entity, roll, source.as_deref());
    drops.retain(|stack| &*stack.item != "minecraft:air" && stack.count > 0);
    drops
}

impl crate::game::ServerGame<'_> {
    /// [`GameLevel::roll_block_loot`] for a roll outside a level write:
    /// `entity` is `THIS_ENTITY`'s id. With no listener it builds no level.
    pub(in crate::game) fn roll_block_loot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
        entity: Option<u32>,
        roll: BlockLootRoll<'_>,
    ) -> Vec<ItemStack> {
        let source = self.common.pending.source(pos).or_else(|| {
            self.common
                .pack
                .assets
                .registry
                .state(state)
                .and_then(|block| {
                    world_source(
                        &lp.common.lv.world,
                        pos,
                        &block.name,
                        world_items!(self),
                        |key, entity, block| {
                            self.encode_live_block_entity(
                                lp,
                                key,
                                entity,
                                block,
                                world_items!(self),
                            )
                        },
                        state,
                    )
                })
        });
        if mod_api::__private::listened(mod_api::HookId::EnchantedBlockLoot) {
            let at = BlockPos::new(pos[0], pos[1], pos[2]);
            let entity = self.loot_entity_ref(entity);
            return self.with_level(lp, |_, level, _| {
                level.roll_block_loot(at, state, entity, roll, source.as_deref())
            });
        }
        let empty = ItemStack::new("minecraft:air", 0);
        let this = entity.and_then(|id| self.block_loot_this(lp, id));
        let request = ServerTableRoll {
            table: None,
            pos,
            state,
            tool: Some(roll.held.unwrap_or(&empty)),
            roll,
            entity: entity_compound(source.as_deref()),
            this,
            interacting: None,
        };
        self.roll_server_table(lp, request)
    }
    /// One block table roll on the level random lent for it and the table's sequence, over the server's loot operands.
    fn roll_server_table(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        request: ServerTableRoll<'_>,
    ) -> Vec<ItemStack> {
        let ServerTableRoll {
            table,
            pos,
            state,
            tool,
            roll,
            entity,
            this,
            interacting,
        } = request;
        let registry = self.common.pack.assets.registry;
        self.on_lent_random(
            lp,
            format_args!("block loot at {pos:?}"),
            |game, lp, loan| {
                let mut operands = loot_operands(game, lp)?;
                let (items, tags) = (operands.items, operands.tags);
                let generation = items.loot_generation();
                let Some(name) = table
                    .map(str::to_owned)
                    .or_else(|| items.block_loot_table(registry, state))
                else {
                    return Some(Ok(Vec::new()));
                };
                let Some(id) = Identifier::parse(&name)
                    .ok()
                    .and_then(|id| generation.table_id(&id))
                else {
                    return Some(Ok(Vec::new()));
                };
                let (reads, mut pool, mut effects, caps) = operands.split();
                let nbt = entity.map(OwnedNbt);
                let block = state_block_facts(
                    registry,
                    tags,
                    state,
                    nbt.as_ref().map(|nbt| nbt as &dyn LootNbtRead),
                );
                let set = [
                    (true, LootParam::Origin),
                    (block.is_some(), LootParam::BlockState),
                    (nbt.is_some(), LootParam::BlockEntity),
                    (this.is_some(), LootParam::ThisEntity),
                    (tool.is_some(), LootParam::Tool),
                    (roll.explosion.is_some(), LootParam::ExplosionRadius),
                    (interacting.is_some(), LootParam::InteractingEntity),
                ]
                .into_iter()
                .filter(|(present, _)| *present)
                .fold(ParamSet::default(), |set, (_, param)| set.with(param));
                let facts = LootFacts {
                    set,
                    origin: Some(Vec3::new(
                        f64::from(pos[0]) + 0.5,
                        f64::from(pos[1]) + 0.5,
                        f64::from(pos[2]) + 0.5,
                    )),
                    this: this.as_ref().map(OwnedEntityFacts::as_facts),
                    interacting: interacting.map(OwnedEntityFacts::as_facts),
                    target: None,
                    attacker: None,
                    direct_attacker: None,
                    last_damage_player: None,
                    damage: None,
                    tool: tool.map(|tool| tool as &dyn LootToolAccess),
                    tool_extra: tool.map(|tool| tool as &dyn LootAbilityTool),
                    explosion_radius: roll.explosion,
                    block,
                    enchantment_level: None,
                    enchantment_active: None,
                    container: None,
                    luck: 0.0,
                };
                let mut dynamic = SliceDynamicDrops {
                    items: roll.dynamic,
                    caps: &caps,
                };
                let rolled = eval::roll_root(
                    generation,
                    id,
                    LootStreams::Level {
                        level: &mut loan.random,
                        sequences: &mut pool,
                    },
                    LootOps {
                        facts: &facts,
                        reads: &reads,
                        items: &caps,
                        dynamic: Some(&mut dynamic),
                        effects: &mut effects,
                    },
                );
                Some(rolled.map(|rolled| {
                    let mut stacks = rolled.stacks;
                    if !roll.keep_empty {
                        stacks.retain(|stack| stack.count > 0 && &*stack.item != "minecraft:air");
                    }
                    stacks
                }))
            },
        )
    }
    /// Runs `roll` with the level random lent out of the turn's level and restored before it returns; a failure is logged as `what` and rolls nothing.
    fn on_lent_random(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        what: impl std::fmt::Display,
        roll: impl FnOnce(
            &mut Self,
            &crate::game::server_side::ServerTurn,
            &mut RandomLoan,
        ) -> Option<Result<Vec<ItemStack>, LootError>>,
    ) -> Vec<ItemStack> {
        let Some(level) = level_id_for_loan(self, lp) else {
            log::error!("{what}: the level is not loaded");
            return Vec::new();
        };
        let mut scope = match LevelLoanScope::<RandomLoan>::open(&mut *self, lp, level) {
            Ok(scope) => scope,
            Err(error) => {
                log::error!("{what}: the level random cannot be lent: {error:?}");
                return Vec::new();
            }
        };
        let rolled = scope.run(|game, lp, loan| roll(game, &*lp, loan));
        if let Err(fault) = scope.finish() {
            log::error!("{what}: the level random was not restored: {fault:?}");
        }
        match rolled {
            Ok(Some(Ok(stacks))) => stacks,
            Ok(Some(Err(error))) => {
                log::error!("{what}: {error}");
                Vec::new()
            }
            Ok(None) => {
                log::error!("{what}: the world's loot tables are not loaded");
                Vec::new()
            }
            Err(fault) => {
                log::error!("{what}: the level random is not lent: {fault:?}");
                Vec::new()
            }
        }
    }
    /// `Block.dropFromBlockInteractLootTable` with `BLOCK_STATE`, `ORIGIN` (block centre), the optional `BLOCK_ENTITY`, `INTERACTING_ENTITY` and `TOOL`.
    pub(in crate::game) fn interact_loot_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        table: &str,
        pos: [i32; 3],
        state: BlockStateId,
        interacting: Option<OwnedEntityFacts>,
        held: Option<&ItemStack>,
    ) -> Vec<ItemStack> {
        let source = self
            .common
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|block| {
                world_source(
                    &lp.common.lv.world,
                    pos,
                    &block.name,
                    world_items!(self),
                    |key, entity, block| {
                        self.encode_live_block_entity(lp, key, entity, block, world_items!(self))
                    },
                    state,
                )
            });
        let request = ServerTableRoll {
            table: Some(table),
            pos,
            state,
            tool: held,
            roll: BlockLootRoll::default(),
            entity: entity_compound(source.as_deref()),
            this: None,
            interacting: interacting.as_ref(),
        };
        self.roll_server_table(lp, request)
    }
    /// `Mob.dropFromEntityInteractLootTable`: `ENTITY_INTERACT` with `target` as the entity, its position as `ORIGIN`, and the optional interacting entity and tool.
    pub(in crate::game) fn entity_interact_loot_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        table: &str,
        target: OwnedEntityFacts,
        interacting: Option<OwnedEntityFacts>,
        held: Option<&ItemStack>,
    ) -> Vec<ItemStack> {
        self.on_lent_random(
            lp,
            format_args!("entity interact loot {table}"),
            |game, lp, loan| {
                let mut operands = loot_operands(game, lp)?;
                let generation = operands.items.loot_generation();
                let Some(id) = Identifier::parse(table)
                    .ok()
                    .and_then(|id| generation.table_id(&id))
                else {
                    return Some(Ok(Vec::new()));
                };
                let (reads, mut pool, mut effects, caps) = operands.split();
                let set = [
                    (true, LootParam::Origin),
                    (true, LootParam::ThisEntity),
                    (interacting.is_some(), LootParam::InteractingEntity),
                    (held.is_some(), LootParam::Tool),
                ]
                .into_iter()
                .filter(|(present, _)| *present)
                .fold(ParamSet::default(), |set, (_, param)| set.with(param));
                let facts = LootFacts {
                    set,
                    origin: Some(target.pos),
                    this: Some(target.as_facts()),
                    interacting: interacting.as_ref().map(OwnedEntityFacts::as_facts),
                    target: None,
                    attacker: None,
                    direct_attacker: None,
                    last_damage_player: None,
                    damage: None,
                    tool: held.map(|tool| tool as &dyn LootToolAccess),
                    tool_extra: held.map(|tool| tool as &dyn LootAbilityTool),
                    explosion_radius: None,
                    block: None,
                    enchantment_level: None,
                    enchantment_active: None,
                    container: None,
                    luck: 0.0,
                };
                let rolled = eval::roll_root(
                    generation,
                    id,
                    LootStreams::Level {
                        level: &mut loan.random,
                        sequences: &mut pool,
                    },
                    LootOps {
                        facts: &facts,
                        reads: &reads,
                        items: &caps,
                        dynamic: None,
                        effects: &mut effects,
                    },
                );
                Some(rolled.map(|rolled| {
                    let mut stacks = rolled.stacks;
                    stacks.retain(|stack| stack.count > 0 && &*stack.item != "minecraft:air");
                    stacks
                }))
            },
        )
    }
    /// `THIS_ENTITY` of a block roll by its wire id, copied out: the host's player, a guest, or a live store entity.
    fn block_loot_this(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<OwnedEntityFacts> {
        if self.player_identity(lp).is_some_and(|(_, host)| host == id) {
            return self.acting_loot_facts(lp);
        }
        let tags = self.server.world_tables.0.as_ref()?.tag_generation();
        let level = &lp.common.lv;
        let scope = EntityReadScope {
            level,
            tags,
            scores: &self.common.score,
            variants: self.world_variants(),
            capture: None,
        };
        let guest = self
            .server
            .lan
            .iter()
            .flat_map(|lan| &lan.hub.guests)
            .find(|guest| u32::try_from(guest.entity_id).ok() == Some(id));
        if let Some(guest) = guest {
            let view = self.view_player(lp, guest.player).ok()?;
            let reads = PlayerLootReads::new(view, scope, &guest.name, None)?;
            return Some(owned_facts(reads.facts()?, reads.team()));
        }
        let key = entity_key_of(lp, id)?;
        let baby = level.bodies.mobs.get(key).is_some_and(|mob| mob.is_baby());
        let reads = StoreEntityReads::new(scope, key, baby)?;
        Some(owned_facts(reads.facts(), reads.team()))
    }
    /// The handle of `LootContextParams.THIS_ENTITY`, by its id.
    pub(in crate::game) fn loot_entity_ref(&self, id: Option<u32>) -> Option<EntityRef> {
        let epoch = self.common.native_lifecycle.epoch()?;
        Some(EntityRef::new(
            epoch,
            EntityId::new(id?)?,
            Incarnation::ENTITY,
        ))
    }
    /// Apply the shared block-drop event's item entities and experience unchanged.
    pub(in crate::game::server_side) fn spawn_block_drops(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        dropped: BlockDrops,
    ) {
        for item in dropped.items {
            self.add_item_drop(lp, item);
        }
        if dropped.experience > 0 {
            self.spawn_orbs(lp, pos.map(|v| f64::from(v) + 0.5), dropped.experience);
        }
    }
    /// Adds a drop's item entity, with the state a drop hook set.
    pub(in crate::game) fn add_item_drop(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        drop: BlockItemDrop,
    ) {
        let random = drop.random_with_state();
        let velocity = Some(drop.velocity);
        self.add_item_entity_prepared(
            lp,
            drop.stack,
            drop.position,
            velocity,
            drop.pickup_delay,
            random,
        );
    }
    pub(in crate::game) fn publish_removal_spawns(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        spawns: Vec<Spawn>,
        orbs: Vec<([f64; 3], u32, i32)>,
    ) {
        let _save_lease = sunrise_gameplay_common::game::transactions::SaveGateLease::enter();
        for spawn in spawns {
            self.push_item_entity(
                lp,
                spawn.stack,
                spawn.pos,
                spawn.motion,
                spawn.delay,
                spawn.random,
            );
            self.join_removal_item(lp, self.server.next_entity, spawn.pos);
        }
        for (at, value, merge_id) in orbs {
            self.award_orb(lp, at, value, merge_id);
        }
    }

    /// Publish item entities and orbs already prepared by a block operation.
    pub(in crate::game) fn publish_block_spawns(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        spawns: Vec<Spawn>,
        orbs: Vec<([f64; 3], u32, i32)>,
    ) {
        let _save_lease = sunrise_gameplay_common::game::transactions::SaveGateLease::enter();
        for s in spawns {
            self.add_item_entity_prepared(lp, s.stack, s.pos, s.motion, s.delay, s.random);
        }
        for (at, value, merge_id) in orbs {
            self.award_orb(lp, at, value, merge_id);
        }
    }

    /// Add the item entities the block behaviour spawned, follow up on the
    /// block entities it removed and run the teleports its hooks asked for.
    pub fn flush_spill(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if self.server.spill.0.is_empty() {
            return;
        }
        let _save_lease = sunrise_gameplay_common::game::transactions::SaveGateLease::enter();
        let mut spill = std::mem::take(&mut self.server.spill.0);
        self.finish_piston_position_changes(lp, std::mem::take(&mut spill.piston_positions));
        let used = std::mem::take(&mut spill.used);
        let tool = self.common.held(&lp.common).cloned();
        let player = Some(self.native_acting_id(lp));
        retell_runs(&mut spill.spawns, &used, |used, origin, drops| {
            let block = Some((used.pos, used.state));
            self.native_use_drops(
                lp,
                used.table,
                origin,
                block,
                None,
                player,
                tool.as_ref(),
                drops,
            );
        });
        self.publish_block_spawns(lp, spill.spawns, spill.orbs);
        for (pos, entity) in spill.removed {
            let key = (pos[0], pos[1], pos[2]);
            if matches!(entity, BlockEntity::Jukebox(_)) {
                self.jukebox_removed(lp, pos);
            }
            if lp.common.pl.container == Some(key) {
                self.container_opener_event(lp, key, false);
                lp.common.pl.container = None;
            }
        }
        self.queue_hook_teleports(lp, spill.teleports);
    }

    /// Runs each teleport now, or at the open transaction's commit; an abort drops it.
    pub(in crate::game) fn queue_hook_teleports(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        teleports: Vec<EntityTeleport>,
    ) {
        for teleport in teleports {
            self.after_commit(lp, After::EntityTeleport(Box::new(teleport)));
        }
    }

    pub(in crate::game) fn run_hook_teleport(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        teleport: EntityTeleport,
    ) {
        let EntityTeleport {
            entity,
            dimension,
            pos,
            rotation,
        } = teleport;
        let moved = match &dimension {
            None => self.entity_teleport_to(lp, entity, pos, rotation),
            Some(dimension) => self.entity_teleport_to_level(lp, entity, dimension, pos, rotation),
        };
        if !moved {
            log::debug!("a block hook's teleport of {entity:?} was refused");
        }
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::block_entity_save_additional::BlockEntitySaveAdditionalGameExt1 as _;

#[cfg(test)]
#[path = "loot_context_tests.rs"]
mod loot_context_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::random::RandomSource;
    use sunrise_gameplay_common::game::spill_common::BlockDropEntity;

    #[test]
    #[ignore = "daily"]
    fn disabled_block_drops_draw_offsets_without_constructing_items() {
        use crate::game::native_entity_refs::tests::with_game;
        use std::sync::{Arc, Mutex};
        use sunrise_level::random_source::record_seeds;

        struct Observe(Arc<Mutex<Vec<usize>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Observe {
            fn block_drops(
                &self,
                _: &dyn mod_api::LevelHost,
                event: &mut mod_api::BlockDropsEvent<'_>,
            ) -> mod_api::Flow {
                self.0.lock().unwrap().push(event.drops.len());
                mod_api::Flow::Continue
            }
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![mod_api::ModEntry::new(
            "observe",
            Box::new(Observe(seen.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    assert!(game.ui.rules.set(
                        "block_drops",
                        sunrise_game_data::gamerules::Value::Bool(false),
                    ));
                    let dirt = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:dirt")
                        .unwrap();
                    lp.common.lv.world.random.get_mut().set_seed(7);
                    let (dropped, seeds) = record_seeds(|| {
                        game.with_level(lp, |_, level, _| {
                            level.block_dropped(
                                BlockPos::new(2, 64, 1),
                                dirt,
                                None,
                                None,
                                BlockDropEntity::None,
                                vec![ItemStack::new("minecraft:dirt", 1)],
                                Some(5),
                            )
                        })
                    });
                    assert!(dropped.items.is_empty());
                    assert_eq!(dropped.experience, 0);
                    assert!(seeds.complete(), "no entity RNG seed is drawn");
                    // Java Random(7) after three nextDouble calls for the offsets.
                    assert_eq!(lp.common.lv.world.random.get_mut().next_int(), -441_191_359);
                })
            });
        });
        assert_eq!(*seen.lock().unwrap(), [0]);
    }

    use sunrise_core::nbt::Tag;
    use sunrise_items::item_data;

    #[test]
    fn a_used_run_is_retold_in_place() {
        let spawn = |item: &str, x: f64| Spawn {
            random: None,
            stack: ItemStack::new(item, 1),
            pos: [x, 0.0, 0.0],
            motion: None,
            delay: 10,
        };
        let mut spawns = vec![
            spawn("minecraft:stone", 0.0),
            spawn("minecraft:sweet_berries", 1.0),
            spawn("minecraft:sweet_berries", 2.0),
            spawn("minecraft:dirt", 3.0),
        ];
        let used = [UsedDrops {
            start: 1,
            end: 3,
            pos: [4, 64, 4],
            state: BlockStateId(0),
            table: "minecraft:harvest/sweet_berry_bush",
        }];
        retell_runs(&mut spawns, &used, |used, origin, drops| {
            assert_eq!(used.table, "minecraft:harvest/sweet_berry_bush");
            assert_eq!(origin, [4.5, 64.5, 4.5]);
            assert_eq!(drops.len(), 2);
            drops.remove(0);
            drops.push(ItemStack::new("minecraft:diamond", 1));
        });
        let items: Vec<(&str, f64)> = spawns.iter().map(|s| (&*s.stack.item, s.pos[0])).collect();
        assert_eq!(
            items,
            [
                ("minecraft:stone", 0.0),
                ("minecraft:sweet_berries", 1.0),
                ("minecraft:diamond", 2.0),
                ("minecraft:dirt", 3.0),
            ]
        );
    }

    #[test]
    fn tool_source_keeps_the_full_patch_and_distinguishes_stored_enchantments() {
        let potion = Tag::compound([("potion", Tag::String("minecraft:healing".into()))]);
        let stored = Tag::compound([("minecraft:sharpness", Tag::Int(13))]);
        let patch = Tag::compound([
            ("minecraft:potion_contents", potion.clone()),
            ("minecraft:stored_enchantments", stored.clone()),
            ("!minecraft:unbreakable", Tag::Compound(Default::default())),
        ]);
        let (damage, extra) = item_data::decode_components(Some(&patch));
        let tool = ItemStack {
            item: std::sync::Arc::from("minecraft:enchanted_book"),
            count: 1,
            damage,
            extra,
        };
        let snapshot = item_data::component_snapshot(&tool);
        assert!(tool.enchantments().is_empty());
        let prototype = [
            (
                "minecraft:unbreakable".into(),
                Tag::Compound(Default::default()),
            ),
            (
                "minecraft:enchantments".into(),
                Tag::Compound(Default::default()),
            ),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            sunrise_world::loot::copy::components_with_patch(Some(&prototype), snapshot.as_ref()),
            [
                ("minecraft:potion_contents".into(), potion),
                ("minecraft:stored_enchantments".into(), stored),
                (
                    "minecraft:enchantments".into(),
                    Tag::Compound(Default::default())
                )
            ]
            .into_iter()
            .collect()
        );
    }
}
