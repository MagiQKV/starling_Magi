use crate::game::ServerGame;
use crate::game::loot_facts::{LootOperands, level_id_for_loan, loot_operands};
use crate::game::server_side::level_loan::LevelLoanScope;
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::container_loot_level::{
    FillRoll, OwnedEntityFacts, place_fill, roll_fill,
};
use sunrise_gameplay_common::game::decorated_pot::WOBBLE_NEGATIVE;
use sunrise_gameplay_common::game::decorated_pot::WOBBLE_POSITIVE;
use sunrise_gameplay_common::game::global_loot_modifiers::root_caps_with;
use sunrise_gameplay_common::game::spill_common as spill;
use sunrise_level::loot_caps::LevelLootEffects;
use sunrise_level::world::loan::RandomLoan;
use sunrise_sim::save::PendingContainerLoot;
use sunrise_world::loot::LootToolAccess;
use sunrise_world::loot::access::{LevelFacts, LootFacts, LootOps, LootParam, ParamSet};
use sunrise_world::loot::query::LootAbilityTool;
use {
    sunrise_items::items::ItemStack, sunrise_level::particle_options::ParticleType,
    sunrise_sim::mobs::Who, sunrise_sim::save,
};

impl ServerGame<'_> {
    /// `DecoratedPotBlockEntity.loadAdditional`: command edits and BlockInput
    /// loading write back to the same saved tag that live pot interactions use.
    pub(in crate::game) fn set_pot_data(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        input: &Tag,
    ) -> Option<bool> {
        let before = self.common.pot_data(&lp.common, pos)?;
        let mut input = input.clone();
        if let Tag::Compound(map) = &mut input {
            for key in ["id", "x", "y", "z"] {
                map.insert(key.into(), before.get(key)?.clone());
            }
        }
        let mut tag = sunrise_game_data::block_entity_nbt::canonical(&input)?;
        if let Tag::Compound(map) = &mut tag {
            map.remove(&"keepPacked".into());
        }
        let changed = tag != before;
        spill::put_saved_entity(&mut lp.common.lv.world, pos, tag);
        self.mark_block_entity_updated(lp, (pos[0], pos[1], pos[2]));
        Some(changed)
    }
    /// The pot's saved tag at `pos` with its loot unpacked (a new one for a
    /// pot without), or None when no pot is there.
    pub(in crate::game) fn pot_tag(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Option<Tag> {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        if &*self.common.res.facts().get(state).name != "minecraft:decorated_pot" {
            return None;
        }
        let mut tag = spill::saved_entity(&lp.common.lv.world, pos).unwrap_or_else(|| {
            Tag::compound([
                ("id", Tag::String("minecraft:decorated_pot".into())),
                ("x", Tag::Int(pos[0])),
                ("y", Tag::Int(pos[1])),
                ("z", Tag::Int(pos[2])),
            ])
        });
        self.unpack_single_item_loot(
            lp,
            &mut tag,
            pos.map(|v| f64::from(v) + 0.5),
            None,
            None,
            0.0,
        );
        Some(tag)
    }
    /// `RandomizableContainer.unpackLootTable` of a one-slot container's saved tag: the table is removed and its roll fills `item`.
    pub(in crate::game) fn unpack_single_item_loot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: &mut Tag,
        origin: [f64; 3],
        this: Option<OwnedEntityFacts>,
        tool: Option<ItemStack>,
        luck: f32,
    ) {
        let Some(pending) = PendingContainerLoot::from_tag(tag) else {
            return;
        };
        if let Tag::Compound(map) = tag {
            map.remove(&"LootTable".into());
            map.remove(&"LootTableSeed".into());
            map.remove(&"item".into());
        }
        let table = pending.table_id();
        let Some(level) = level_id_for_loan(self, lp) else {
            log::error!("pot loot {table}: the level is not loaded");
            return;
        };
        let mut scope = match LevelLoanScope::<RandomLoan>::open(&mut *self, lp, level) {
            Ok(scope) => scope,
            Err(error) => {
                log::error!("pot loot {table}: the level random cannot be lent: {error:?}");
                return;
            }
        };
        let mut slots: [Option<ItemStack>; 1] = [None];
        let rolled = scope.run(|game, lp, loan| -> Result<(), String> {
            let roll = {
                let mut operands = loot_operands(game, &*lp)
                    .ok_or_else(|| "the world's loot tables are not loaded".to_owned())?;
                let LootOperands {
                    clocks,
                    level_id,
                    game_time,
                    day_time,
                    weather,
                    sources,
                    effects,
                    sequences,
                    seed,
                    registries,
                    items,
                    generation,
                    modifiers,
                    ..
                } = &mut operands;
                let level = LevelFacts {
                    id: &*level_id,
                    game_time: *game_time,
                    day_time: *day_time,
                };
                let reads = sources.reads(level, &*clocks, *weather);
                let mut effects = LevelLootEffects {
                    structures: &mut effects.structures,
                    maps: &mut effects.maps,
                };
                let caps = root_caps_with(items, &*registries, &*generation, &*modifiers);
                let set = [
                    (true, LootParam::Origin),
                    (this.is_some(), LootParam::ThisEntity),
                    (tool.is_some(), LootParam::Tool),
                ]
                .into_iter()
                .filter(|(present, _)| *present)
                .fold(ParamSet::default(), |set, (_, param)| set.with(param));
                let facts = LootFacts {
                    set,
                    origin: Some(Vec3::new(origin[0], origin[1], origin[2])),
                    this: this.as_ref().map(OwnedEntityFacts::as_facts),
                    interacting: None,
                    target: None,
                    attacker: None,
                    direct_attacker: None,
                    last_damage_player: None,
                    damage: None,
                    tool: tool.as_ref().map(|tool| tool as &dyn LootToolAccess),
                    tool_extra: tool.as_ref().map(|tool| tool as &dyn LootAbilityTool),
                    explosion_radius: None,
                    block: None,
                    enchantment_level: None,
                    enchantment_active: None,
                    container: None,
                    luck,
                };
                roll_fill(
                    generation,
                    &pending,
                    LootOps {
                        facts: &facts,
                        reads: &reads,
                        items: &caps,
                        dynamic: None,
                        effects: &mut effects,
                    },
                    &mut loan.random,
                    sequences,
                    *seed,
                )
                .map_err(|error| error.to_string())?
            };
            let Some(FillRoll { stacks, random }) = roll else {
                return Ok(());
            };
            let seed = game.common.level.seed;
            random
                .with_stream(
                    &mut loan.random,
                    &mut game.server.rand_sequences,
                    seed,
                    |stream| place_fill(stacks, &mut slots, stream),
                )
                .map_err(|error| error.to_string())
        });
        match rolled {
            Ok(Ok(())) => {}
            Ok(Err(error)) => log::error!("pot loot {table}: {error}"),
            Err(fault) => log::error!("pot loot {table}: the level random is not lent: {fault:?}"),
        }
        if let Err(fault) = scope.finish() {
            log::error!("pot loot {table}: the level random was not restored: {fault:?}");
        }
        let [stack] = slots;
        if let (Some(stack), Tag::Compound(map)) = (stack, tag) {
            map.insert(
                "item".into(),
                save::item_to_nbt(&stack, self.common.res.items()),
            );
        }
    }
    /// The pot's item or empty-hand method, on the captured block state.
    pub(in crate::game::server_side) fn use_decorated_pot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: sunrise_world::registry::BlockStateId,
        held: Option<&ItemStack>,
        branch: sunrise_world::level::UseBranch,
    ) -> Option<mod_api::InteractionResult> {
        use mod_api::InteractionResult as Answer;
        if &*self.common.res.facts().get(state).name != "minecraft:decorated_pot" {
            return None;
        }
        if matches!(branch, sunrise_world::level::UseBranch::WithoutItem) {
            let current = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
            if &*self.common.res.facts().get(current).name != "minecraft:decorated_pot" {
                return Some(Answer::Pass);
            }
            self.server_play_sound(
                "minecraft:block.decorated_pot.insert_fail",
                pos.map(|v| f64::from(v) + 0.5),
                1.0,
                1.0,
            );
            self.block_entity_event(lp, pos, 1, WOBBLE_NEGATIVE);
            self.lan_block_event(lp, pos, 1, WOBBLE_NEGATIVE);
            self.post_block_game_event(lp, "minecraft:block_change", pos, Some(Who::Player), None);
            return Some(Answer::Success);
        }
        let Some(mut tag) = self.pot_tag(lp, pos) else {
            return Some(Answer::Pass);
        };
        let mut pot_item = tag.get("item").and_then(save::item_from_nbt);
        let insertable = held.filter(|stack| match &pot_item {
            None => true,
            Some(p) => p.same_item_same_components(stack) && p.count < self.common.max_stack(p),
        });
        let center = pos.map(|v| f64::from(v) + 0.5);
        let Some(stack) = insertable else {
            spill::put_saved_entity(&mut lp.common.lv.world, pos, tag);
            return Some(Answer::TryWithEmptyHand);
        };
        let stack = stack.clone();
        self.block_entity_event(lp, pos, 1, WOBBLE_POSITIVE);
        self.lan_block_event(lp, pos, 1, WOBBLE_POSITIVE);
        self.award_stat(lp, "used", &stack.item, 1);
        // consumeAndReturn(1): one item goes in (a creative player keeps theirs).
        let inserted = match &mut pot_item {
            Some(p) => {
                p.count += 1;
                p
            }
            None => pot_item.insert(ItemStack {
                count: 1,
                ..stack.clone()
            }),
        };
        let pitch_bend = inserted.count as f32 / self.common.max_stack(inserted) as f32;
        if let (Tag::Compound(map), Some(item)) = (&mut tag, &pot_item) {
            map.insert(
                "item".into(),
                save::item_to_nbt(item, self.common.res.items()),
            );
        }
        spill::put_saved_entity(&mut lp.common.lv.world, pos, tag);
        // The sherds and item go to the guests (BlockEntityData).
        self.mark_block_entity_updated(lp, (pos[0], pos[1], pos[2]));
        self.consume_held(lp);
        self.server_play_sound(
            "minecraft:block.decorated_pot.insert",
            center,
            1.0,
            0.7 + 0.5 * pitch_bend,
        );
        // ServerLevel.sendParticles(DUST_PLUME, x + 0.5, y + 1.2, z + 0.5, 7, 0, 0, 0, 0).
        let plume_at = [center[0], f64::from(pos[1]) + 1.2, center[2]];
        self.server_send_particles(
            sunrise_sim::lan::server_effects::ServerQueuedParticle {
                dimension: lp.common.lv.dim().id(),
                particle: sunrise_sim::lan::server_effects::ServerParticle::simple(
                    ParticleType::DustPlume,
                ),
                at: plume_at,
                spread: [0.0; 3],
                speed: [0.0; 3],
                count: 7,
                randomization: 0,
                except: None,
            },
            lp,
        );
        self.post_block_game_event(lp, "minecraft:block_change", pos, Some(Who::Player), None);
        Some(Answer::Success)
    }
}

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
