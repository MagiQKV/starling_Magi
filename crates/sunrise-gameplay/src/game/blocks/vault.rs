//! Vaults in the game: `VaultBlockEntity.Server.tick` for every vault
//! (`vault`), the block's state as it changes, the rewards it ejects, the
//! keys players insert (`VaultBlock.useItemOn`) and the display item spinning
//! inside (`VaultRenderer`).
use crate::game::ServerGame;
use crate::game::loot_facts::loot_operands_with;
use crate::game::server_side::level_loan::LevelLoanScope;
use crate::game::server_side::levels::LevelId;
use sunrise_core::geometry::Vec3;
use sunrise_core::identifier::Identifier;
use sunrise_core::random::LevelRandom;
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::container_loot_level::OwnedEntityFacts;
use sunrise_items::items::ItemStack;
use sunrise_items::random_sequences::RandomSequences;
use sunrise_level::{
    block_entities::BlockEntityLease,
    containers::BlockEntity,
    vault::{Vault, VaultEvent, VaultLevel, VaultPlayer, VaultState},
    world::loan::RandomLoan,
};
use sunrise_world::loot::access::{LootFacts, LootOps, LootParam, LootStreams, ParamSet};
use sunrise_world::loot::{LootToolAccess, eval};

pub(in crate::game) type Pos = (i32, i32, i32);

pub(in crate::game) struct TakenVault {
    pub(in crate::game) lease: BlockEntityLease,
    pub(in crate::game) vault: Box<Vault>,
    pub(in crate::game) current: VaultState,
    pub(in crate::game) ominous: bool,
}

/// What a key insertion supplies to the reward roll
/// (`VaultBlockEntity.resolveItemsToEject`): the player, the inserted stack and
/// the player's luck.
pub(in crate::game) struct VaultEject {
    pub(in crate::game) player: Option<OwnedEntityFacts>,
    pub(in crate::game) tool: ItemStack,
    pub(in crate::game) luck: f32,
}

/// One table roll of a vault: `reward` is the key's player, and only a `sequence` roll uses the table's random sequence.
struct VaultRoll<'a> {
    table: &'a str,
    origin: Vec3,
    reward: Option<&'a VaultEject>,
    sequence: bool,
}

/// What a vault reads: the game time and the players. The players are listed
/// at the first ask: a vault looks for them only when its state may change
/// (`stateUpdatingResumesAt`, once a second), not at every tick.
pub(in crate::game) struct Players<'g, 'a> {
    pub(in crate::game) time: i64,
    pub(in crate::game) game: &'g crate::game::ServerGame<'a>,
    pub(in crate::game) lp: &'g crate::game::server_side::ServerTurn,
    pub(in crate::game) players: std::cell::OnceCell<Vec<VaultPlayer>>,
}
impl VaultLevel for Players<'_, '_> {
    fn game_time(&self) -> i64 {
        self.time
    }
    fn players(&self) -> Vec<VaultPlayer> {
        self.players
            .get_or_init(|| self.game.vault_players(self.lp))
            .clone()
    }
}

impl ServerGame<'_> {
    pub(in crate::game::server_side) fn vault_players(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<VaultPlayer> {
        let host = lp.common.pl.player.as_ref().map(|p| VaultPlayer {
            uuid: self.acting_uuid(lp),
            block: [p.position.x, p.position.y, p.position.z].map(|v| v.floor() as i32),
            spectator: self.common.spectator(&lp.common),
        });
        let guests = self.lan_present(lp).into_iter().map(|g| VaultPlayer {
            uuid: g.uuid,
            block: g.position.map(|v| v.floor() as i32),
            spectator: g.spectator,
        });
        host.into_iter().chain(guests).collect()
    }
    /// The vault at `key` with its block's state and ominous flag.
    pub(in crate::game) fn take_vault(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
    ) -> Option<TakenVault> {
        let state = lp.common.lv.world.block(key.0, key.1, key.2);
        let block = self.common.pack.assets.registry.state(state)?;
        if sunrise_game_data::block_entity_types::factory_block(&block.name) != "minecraft:vault" {
            return None;
        }
        let current = block
            .properties
            .get("vault_state")
            .and_then(|s| VaultState::from_name(s))
            .unwrap_or_default();
        let ominous = block.properties.get("ominous").is_some_and(|v| v == "true");
        let Some((lease, BlockEntity::Vault(vault))) = lp.common.lv.world.block_entities.take(&key)
        else {
            return None;
        };
        Some(TakenVault {
            lease,
            vault,
            current,
            ominous,
        })
    }
    /// Runs `f` on the vault at `key` with the level random and a loot roll,
    /// then applies its events.
    pub(in crate::game::server_side) fn with_vault<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        eject: Option<&VaultEject>,
        f: impl FnOnce(
            &mut Vault,
            &Players<'_, '_>,
            &mut LevelRandom,
            VaultState,
            bool,
            &mut sunrise_level::vault::Roll<LevelRandom>,
            &mut Vec<VaultEvent>,
        ) -> T,
    ) -> Option<Result<T>> {
        let TakenVault {
            lease,
            mut vault,
            current,
            ominous,
        } = self.take_vault(lp, key)?;
        let level = lp.common.lv.dim();
        let outcome = {
            let lent = match LevelId::loaded(lp, self, level) {
                Some(id) => LevelLoanScope::<RandomLoan>::open(self, lp, id)
                    .map_err(|error| format!("the level random cannot be lent: {error:?}")),
                None => Err(format!(
                    "{} is not loaded: its random cannot be lent",
                    level.id()
                )),
            };
            match lent {
                Ok(mut scope) => {
                    let ran = scope.run(|game, lp, loan| {
                        let lp = &*lp;
                        let mut sequences = std::mem::take(&mut game.server.rand_sequences);
                        let time = game.level_data.game_time;
                        let mut events = Vec::new();
                        let out = {
                            let players = Players {
                                time,
                                game: &*game,
                                lp,
                                players: std::cell::OnceCell::new(),
                            };
                            let mut roll =
                                |table: &str, random: &mut LevelRandom, sequence: bool| {
                                    let request = VaultRoll {
                                        table,
                                        origin: Vec3::new(
                                            f64::from(key.0) + 0.5,
                                            f64::from(key.1) + 0.5,
                                            f64::from(key.2) + 0.5,
                                        ),
                                        reward: eject.filter(|_| sequence),
                                        sequence,
                                    };
                                    players.game.roll_vault_table(
                                        lp,
                                        &mut sequences,
                                        random,
                                        &request,
                                    )
                                };
                            f(
                                &mut vault,
                                &players,
                                &mut loan.random,
                                current,
                                ominous,
                                &mut roll,
                                &mut events,
                            )
                        };
                        game.server.rand_sequences = sequences;
                        (out, events)
                    });
                    let settled = scope.finish();
                    Ok((ran, settled))
                }
                Err(error) => Err(error),
            }
        };
        lp.common
            .lv
            .world
            .block_entities
            .put(lease, BlockEntity::Vault(vault));
        let (out, events) = match outcome {
            Err(error) => return Some(Err(error.into())),
            Ok((Ok(ran), Ok(()))) => ran,
            Ok((Err(fault), _) | (_, Err(fault))) => {
                return Some(Err(format!(
                    "the level random was not lent cleanly: {fault:?}"
                )
                .into()));
            }
        };
        Some(self.vault_events(lp, key, events).map(|()| out))
    }
    /// The server tick of the vault at `key`, then its client tick when there
    /// is a window.
    pub fn tick_vault(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
    ) -> Result<()> {
        let pos = [key.0, key.1, key.2];
        let ticked = self.with_vault(
            lp,
            key,
            None,
            |v, l, random, state, ominous, roll, events| {
                v.server_tick(l, random, pos, state, ominous, roll, events);
            },
        );
        if let Some(result) = ticked {
            result?;
        }
        Ok(())
    }
    /// `VaultBlock.useItemOn` with `held` in the hand that acts: true when the
    /// vault took the click (an active vault, with anything in the hand).
    pub(in crate::game::server_side) fn use_vault(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        held: Option<&ItemStack>,
    ) -> Result<bool> {
        let Some(stack) = held.cloned() else {
            return Ok(false);
        };
        let player = self.acting_uuid(lp);
        let eject = VaultEject {
            player: self.acting_loot_facts(lp),
            tool: stack.clone(),
            luck: self.acting_luck(lp),
        };
        let used = self.with_vault(
            lp,
            (pos[0], pos[1], pos[2]),
            Some(&eject),
            |v, l, random, state, ominous, roll, events| {
                v.use_item_on(
                    l,
                    random,
                    pos,
                    state,
                    ominous,
                    player,
                    Some(&stack),
                    roll,
                    events,
                )
            },
        );
        let Some(taken) = used.transpose()?.flatten() else {
            return Ok(false);
        };
        if taken > 0 {
            // awardStat(ITEM_USED), then stackToInsert.consume(count, player).
            self.award_stat(lp, "used", &stack.item, 1);
            for _ in 0..taken {
                self.consume_held(lp);
            }
        }
        // ServerPlayerGameMode.useItemOn: the action was consumed.
        self.trigger_block(lp, "minecraft:item_used_on_block", pos, &stack);
        Ok(true)
    }
    /// `setBlockAndUpdate` with the new `vault_state`.
    pub(in crate::game::server_side) fn set_vault_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        state: VaultState,
    ) -> Result<()> {
        let current = lp.common.lv.world.block(key.0, key.1, key.2);
        let Some(mut block) = self.common.pack.assets.registry.state(current).cloned() else {
            return Ok(());
        };
        block
            .properties
            .insert("vault_state".into(), state.name().into());
        let id = self.common.pack.assets.registry.resolve(&block)?;
        self.level_set(lp, [key.0, key.1, key.2], id)?;
        self.native_vault_change_state(
            lp,
            lp.common.lv.dim().id(),
            [key.0, key.1, key.2],
            state.name(),
        );
        Ok(())
    }
}

impl ServerGame<'_> {
    /// `LootTable.getRandomItems` for a vault, the vault's centre as `ORIGIN` and the key's player as `THIS_ENTITY`.
    fn roll_vault_table(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        sequences: &mut RandomSequences,
        random: &mut LevelRandom,
        roll: &VaultRoll<'_>,
    ) -> Vec<ItemStack> {
        let Some(tables) = self.server.world_tables.0.as_ref() else {
            return Vec::new();
        };
        let items = world_items!(self);
        let generation = items.loot_generation();
        let Some(table_id) = Identifier::parse(roll.table)
            .ok()
            .and_then(|id| generation.table_id(&id))
        else {
            log::error!("vault loot table {} does not exist", roll.table);
            return Vec::new();
        };
        let this = roll
            .reward
            .and_then(|reward| reward.player.as_ref())
            .map(OwnedEntityFacts::as_facts);
        let tool = roll
            .reward
            .map(|reward| &reward.tool as &dyn LootToolAccess);
        let mut set = ParamSet::default().with(LootParam::Origin);
        if this.is_some() {
            set = set.with(LootParam::ThisEntity);
        }
        if tool.is_some() {
            set = set.with(LootParam::Tool);
        }
        let facts = LootFacts {
            set,
            origin: Some(roll.origin),
            this,
            interacting: None,
            attacker: None,
            direct_attacker: None,
            last_damage_player: None,
            damage: None,
            tool,
            explosion_radius: None,
            block: None,
            enchantment_level: None,
            luck: roll.reward.map_or(0.0, |reward| reward.luck),
            target: None,
            tool_extra: None,
            enchantment_active: None,
            container: None,
        };
        let mut operands = loot_operands_with(&self.common, tables, items, sequences, lp);
        let (reads, mut pool, mut effects, caps) = operands.split();
        let streams = if roll.sequence {
            LootStreams::Level {
                level: random,
                sequences: &mut pool,
            }
        } else {
            LootStreams::Given(random)
        };
        let rolled = eval::roll_root(
            generation,
            table_id,
            streams,
            LootOps {
                facts: &facts,
                reads: &reads,
                items: &caps,
                dynamic: None,
                effects: &mut effects,
            },
        );
        match rolled {
            Ok(rolled) => rolled.stacks,
            Err(error) => {
                log::error!("vault loot table {}: {error}", roll.table);
                Vec::new()
            }
        }
    }
    pub(in crate::game::server_side) fn vault_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        events: Vec<VaultEvent>,
    ) -> Result<()> {
        let pos = [key.0, key.1, key.2];
        let center = pos.map(|v| f64::from(v) + 0.5);
        for event in events {
            match event {
                VaultEvent::State(state) => self.set_vault_state(lp, key, state)?,
                VaultEvent::BlockUpdated => self.mark_block_entity_updated(lp, key),
                VaultEvent::LevelEvent(id, data) => self.server_level_event_at(lp, id, pos, data),
                VaultEvent::Sound(name, volume, pitch) => {
                    self.server_play_sound(&format!("minecraft:{name}"), center, volume, pitch)
                }
                // Vec3.atBottomCenterOf(pos).relative(UP, 1.2), lowered by spawnItem.
                VaultEvent::Eject(stack, v) => {
                    self.native_vault_loot(lp, pos, &stack.item);
                    self.spawn_item_thrown(
                        lp,
                        stack,
                        [center[0], center[1] + 0.7 - 0.125, center[2]],
                        v,
                    )
                }
            }
        }
        Ok(())
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
