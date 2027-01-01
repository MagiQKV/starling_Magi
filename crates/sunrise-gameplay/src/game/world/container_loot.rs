//! First-access loot shared by blocks and chest vehicles.
use crate::game::ServerGame;
use crate::game::loot_facts::{
    EntityReadScope, LootOperands, PlayerLootReads, level_id_for_loan, loot_operands,
};
use crate::game::server_side::level_loan::{LevelLoanScope, LoanFault};
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::container_loot_level::{
    FillRoll, LootTarget, OwnedEntityFacts, mixed_state_dropped, place_fill, roll_fill,
    take_block_pending,
};
use sunrise_level::containers::BlockEntity;
use sunrise_level::loot_caps::LevelLootEffects;
use sunrise_level::world::loan::RandomLoan;
use sunrise_sim::save::PendingContainerLoot;
use sunrise_sim::store::key::EntityKey;
use sunrise_world::loot::access::{
    LevelFacts, LootEntityReads, LootError, LootFacts, LootOps, LootParam, ParamSet,
};

impl ServerGame<'_> {
    pub fn block_loot_pending(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
    ) -> bool {
        lp.common
            .lv
            .world
            .chunks
            .get(&(key.0 >> 4, key.2 >> 4))
            .and_then(|chunk| chunk.saved.as_ref())
            .is_some_and(|saved| saved.pending_loot.contains_key(&key))
    }

    pub fn loot_inventory_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        index: usize,
    ) -> Option<sunrise_items::items::ItemStack> {
        self.unpack_loot(lp, LootTarget::Block(key), None);
        lp.common
            .lv
            .world
            .block_entities
            .get(&key)?
            .slots()
            .get(index)?
            .clone()
    }
    /// A hopper cart's tick owns its metadata while its resident row is lent out.
    /// Publish only a pending inventory for this access, then recover the result.
    pub(in crate::game::server_side) fn unpack_ticked_cart_loot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityKey,
        cart: &mut super::minecarts::Minecart,
    ) -> bool {
        if cart.loot.is_none() {
            return true;
        }
        let Some(id) = lp.common.lv.store.base(entity).map(|base| base.id.get()) else {
            return false;
        };
        let Some(owner) = lp.common.lv.bodies.carts.get_mut(entity) else {
            return false;
        };
        owner.loot = cart.loot.take();
        owner.items.clone_from(&cart.items);
        self.unpack_loot(lp, LootTarget::Cart(id), None);
        let Some(owner) = lp.common.lv.bodies.carts.get_mut(entity) else {
            return false;
        };
        cart.loot = owner.loot.take();
        cart.items.clone_from(&owner.items);
        true
    }
    /// The acting player as `THIS_ENTITY`, copied out so the roll's operands can borrow the game mutably.
    pub(in crate::game) fn acting_loot_facts(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<OwnedEntityFacts> {
        let (key, _) = self.acting_record(lp)?;
        let view = self.view_player(lp, key).ok()?;
        let tags = self.server.world_tables.0.as_ref()?.tag_generation();
        let name = self.acting_player_name(lp);
        let scope = EntityReadScope {
            level: &lp.common.lv,
            tags,
            scores: &self.common.score,
            variants: self.world_variants(),
            capture: None,
        };
        let reads = PlayerLootReads::new(view, scope, name, self.common.level.player_uuid)?;
        let facts = reads.facts()?;
        Some(OwnedEntityFacts {
            row: facts.row,
            uuid: facts.uuid,
            pos: facts.pos,
            flags: facts.flags,
            team: reads.team().map(str::to_owned),
        })
    }
    /// Consumes metadata before callbacks, so reentrant access cannot roll twice.
    /// A player context is captured from the admitted actor, also during as_player.
    pub fn unpack_loot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: LootTarget,
        player: Option<mod_api::PlayerRef>,
    ) {
        let (pending, pos) = match target {
            LootTarget::Block(key) => {
                let Some(pending) = take_block_pending(&mut lp.common.lv.world, key) else {
                    return;
                };
                if mixed_state_dropped(&lp.common.lv.world.block_entities[&key]) {
                    return;
                }
                (pending, key)
            }
            LootTarget::Cart(id) => {
                let Some(key) =
                    vehicle_key(lp, id).filter(|&k| lp.common.lv.bodies.carts.contains(k))
                else {
                    return;
                };
                let Some(pending) = lp
                    .common
                    .lv
                    .bodies
                    .carts
                    .get_mut(key)
                    .and_then(|c| c.loot.take())
                else {
                    return;
                };
                self.common.store_cart_items(
                    &mut lp.common,
                    (i32::MAX - 15, super::minecarts::CART_KEY_Y, id as i32),
                );
                let Some(p) = lp.common.lv.store.base(key).map(|base| base.position()) else {
                    return;
                };
                (
                    pending,
                    (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32),
                )
            }
            LootTarget::Boat(id) => {
                let Some(key) =
                    vehicle_key(lp, id).filter(|&k| lp.common.lv.bodies.boats.contains(k))
                else {
                    return;
                };
                let Some(pending) = lp
                    .common
                    .lv
                    .store
                    .raw(key)
                    .and_then(PendingContainerLoot::from_tag)
                else {
                    return;
                };
                self.edit_server(lp).mutate_raw(key, |raw| {
                    if let Some(Tag::Compound(map)) = raw {
                        map.remove(&"LootTable".into());
                        map.remove(&"LootTableSeed".into());
                    }
                });
                self.common.store_cart_items(
                    &mut lp.common,
                    (i32::MAX - 15, super::minecarts::CART_KEY_Y, id as i32),
                );
                let Some(p) = lp.common.lv.store.base(key).map(|base| base.position()) else {
                    return;
                };
                (
                    pending,
                    (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32),
                )
            }
        };
        self.journal_block_loot_random(lp);
        // ContainerEntity unpacks the table even when some vehicle slots are taken; fill chooses only the free ones.
        let table = pending.table_id();
        if player.is_some() {
            self.trigger_loot_table(lp, &table);
        }
        let this = player.and_then(|_| self.acting_loot_facts(lp));
        let luck = if player.is_some() {
            self.acting_luck(lp)
        } else {
            0.0
        };
        let Some(mut slots) = (match target {
            LootTarget::Block(key) => {
                let world = &lp.common.lv.world;
                world.block_entities.get(&key).map(|entity| {
                    let slots = entity.slots();
                    if !matches!(entity, BlockEntity::Mod(_)) {
                        return slots.to_vec();
                    }
                    // `RandomizableContainer` fills the container's declared
                    // inventory, not a longer backing list: a slot-change
                    // listener may have grown the saved rows past it.
                    let state = world.block(key.0, key.1, key.2);
                    let block = &self.common.res.facts().get(state).name;
                    let count = sunrise_sim::save::block_mod_item_slots(block);
                    let mut items = slots[..slots.len().min(count)].to_vec();
                    items.resize(count, None);
                    items
                })
            }
            LootTarget::Cart(id) => vehicle_key(lp, id)
                .and_then(|key| lp.common.lv.bodies.carts.get(key))
                .map(|c| c.items.clone()),
            LootTarget::Boat(id) => vehicle_key(lp, id)
                .and_then(|key| lp.common.lv.bodies.boats.get(key))
                .map(|b| b.items.clone()),
        }) else {
            return;
        };
        let origin = match target {
            LootTarget::Block(_) => [pos.0 as f64 + 0.5, pos.1 as f64 + 0.5, pos.2 as f64 + 0.5],
            LootTarget::Cart(id) | LootTarget::Boat(id) => {
                let p = vehicle_key(lp, id)
                    .and_then(|key| lp.common.lv.store.base(key))
                    .unwrap()
                    .position();
                [p.x, p.y, p.z]
            }
        };
        let Some(level) = level_id_for_loan(self, lp) else {
            log::error!("container loot {table}: the level is not loaded");
            return;
        };
        let mut scope = match LevelLoanScope::<RandomLoan>::open(&mut *self, lp, level) {
            Ok(scope) => scope,
            Err(error) => {
                log::error!("container loot {table}: the level random cannot be lent: {error:?}");
                return;
            }
        };
        let rolled = scope.run(|game, lp, loan| {
            let mut operands = loot_operands(game, &*lp)?;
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
            let caps = sunrise_gameplay_common::game::global_loot_modifiers::root_caps_with(
                items,
                &*registries,
                generation,
                &*modifiers,
            );
            let set = [
                (true, LootParam::Origin),
                (this.is_some(), LootParam::ThisEntity),
            ]
            .into_iter()
            .filter(|(present, _)| *present)
            .fold(ParamSet::default(), |set, (_, param)| set.with(param));
            let facts = LootFacts {
                set,
                origin: Some(Vec3::new(origin[0], origin[1], origin[2])),
                this: this.as_ref().map(OwnedEntityFacts::as_facts),
                interacting: None,
                attacker: None,
                direct_attacker: None,
                last_damage_player: None,
                damage: None,
                tool: None,
                explosion_radius: None,
                block: None,
                enchantment_level: None,
                target: None,
                tool_extra: None,
                enchantment_active: None,
                container: None,
                luck,
            };
            Some(roll_fill(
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
            ))
        });
        let roll = match rolled {
            Ok(Some(Ok(roll))) => roll,
            Ok(Some(Err(error))) => {
                log::error!("container loot {table}: {error}");
                None
            }
            Ok(None) => {
                log::error!("container loot {table}: the world's loot tables are not loaded");
                None
            }
            Err(fault) => {
                log::error!("container loot {table}: the level random is not lent: {fault:?}");
                None
            }
        };
        if let Some(FillRoll { mut stacks, random }) = roll {
            let placed = (|| -> Result<Result<(), LootError>, LoanFault> {
                scope.park()?;
                scope.run_parked(|game, lp| {
                    game.container_fill_hook(lp, &table, target, origin, player, &mut stacks);
                })?;
                scope.resume()?;
                scope.run(|game, _, loan| {
                    let seed = game.common.level.seed;
                    random.with_stream(
                        &mut loan.random,
                        &mut game.server.rand_sequences,
                        seed,
                        |stream| place_fill(stacks, &mut slots, stream),
                    )
                })
            })();
            match placed {
                Ok(Ok(())) => {}
                Ok(Err(error)) => log::error!("container loot {table}: placement: {error}"),
                Err(fault) => {
                    log::error!("container loot {table}: the level random is not lent: {fault:?}");
                }
            }
        }
        if let Err(fault) = scope.finish() {
            log::error!("container loot {table}: the level random was not restored: {fault:?}");
        }
        match target {
            LootTarget::Block(key) => {
                if let Some(e) = lp.common.lv.world.block_entities.get_mut(&key) {
                    // `replace_slots` writes the declared slots only; rows past
                    // a mod container's inventory stay where they were.
                    e.replace_slots(&slots);
                }
            }
            LootTarget::Cart(id) => {
                if let Some(c) =
                    vehicle_key(lp, id).and_then(|key| lp.common.lv.bodies.carts.get_mut(key))
                {
                    c.items = slots;
                }
            }
            LootTarget::Boat(id) => {
                if let Some(b) =
                    vehicle_key(lp, id).and_then(|key| lp.common.lv.bodies.boats.get_mut(key))
                {
                    b.items = slots;
                }
            }
        }
        let id = match target {
            LootTarget::Cart(id) | LootTarget::Boat(id) => Some(id),
            _ => None,
        };
        if let Some(id) = id {
            let items = match target {
                LootTarget::Cart(_) => vehicle_key(lp, id)
                    .and_then(|key| lp.common.lv.bodies.carts.get(key))
                    .map(|c| c.items.clone()),
                _ => vehicle_key(lp, id)
                    .and_then(|key| lp.common.lv.bodies.boats.get(key))
                    .map(|b| b.items.clone()),
            };
            if let (Some(items), Some(BlockEntity::Chest(open))) = (
                items,
                lp.common.lv.world.block_entities.get_mut(&(
                    i32::MAX - 15,
                    super::minecarts::CART_KEY_Y,
                    id as i32,
                )),
            ) {
                *open = items;
            }
        }
    }
}

fn vehicle_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    entity_key_of(&lp.common.lv.store, id)
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
use sunrise_gameplay_common::game::commands_common::entity_key_of;

use sunrise_gameplay_common::game::native_hooks::container_loot_filled::ContainerLootFilledGameExt1 as _;
