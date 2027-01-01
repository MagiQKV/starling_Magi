//! Enchanting what mobs spawn with (`Mob.populateDefaultEquipmentEnchantments`
//! through the `mob_spawn_equipment` provider) and the raid buffs
//! (`Raider.applyRaidBuffs`).
use crate::game::ServerGame;
use crate::game::loot_facts::loot_operands_with;
use sunrise_core::identifier::Identifier;
use sunrise_core::nbt::Tag;
use sunrise_core::random::RandomSource;
use sunrise_gameplay_common::game::container_loot_level::OwnedEntityFacts;
use sunrise_items::random_sequences::RandomSequences;
use sunrise_sim::{
    mobs::{
        drops::SLOTS,
        finalize::equip_stack,
        gear::{self, MAIN},
        spawner::equipment_table,
    },
    raid::{self, RaiderType},
    store::base::{EntityBase, EntityPose, SHARED_FLAG_SPRINTING, SHARED_FLAG_SWIMMING},
};
use sunrise_world::loot::access::{
    EntityFlagFacts, LootFacts, LootOps, LootParam, LootStreams, ParamSet,
};
use sunrise_world::loot::eval;

/// The mobs that call `populateDefaultEquipmentEnchantments` when they spawn.
impl ServerGame<'_> {
    /// `Mob.equip(EquipmentTable)` for a spawner's `equipment`: the loot table
    /// (the mob as `this`, its random sequence or the level's random) is rolled
    /// and each stack goes in the slot `EquipmentUser.resolveSlot` picks, with
    /// the table's drop chance for that slot.
    pub(in crate::game::server_side) fn equip_mob_from_table(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        base: &EntityBase,
        mob: &mut sunrise_sim::mobs::Mob,
        table: &Tag,
        random: &mut impl RandomSource,
        sequences: &mut RandomSequences,
    ) {
        let Some((name, chances)) = equipment_table(table) else {
            return;
        };
        let Some(tables) = self.server.world_tables.0.as_ref() else {
            return;
        };
        let tags = tables.tag_generation();
        let items = server_world_items!(self);
        let generation = items.loot_generation();
        let Some(table_id) = Identifier::parse(&name)
            .ok()
            .and_then(|id| generation.table_id(&id))
        else {
            return;
        };
        let Some(row) = tags.entity_row(base.kind) else {
            return;
        };
        let this = OwnedEntityFacts {
            row,
            uuid: base.uuid,
            pos: base.position(),
            flags: EntityFlagFacts {
                on_fire: base.fire_ticks > 0,
                crouching: base.synced().pose == EntityPose::Crouching,
                sprinting: base.synced().shared_flag(SHARED_FLAG_SPRINTING),
                swimming: base.synced().shared_flag(SHARED_FLAG_SWIMMING),
                baby: mob.is_baby(),
            },
            team: None,
        };
        let facts = LootFacts {
            set: ParamSet::default()
                .with(LootParam::Origin)
                .with(LootParam::ThisEntity),
            origin: Some(base.position()),
            this: Some(this.as_facts()),
            interacting: None,
            attacker: None,
            direct_attacker: None,
            last_damage_player: None,
            damage: None,
            tool: None,
            explosion_radius: None,
            block: None,
            enchantment_level: None,
            luck: 0.0,
            target: None,
            tool_extra: None,
            enchantment_active: None,
            container: None,
        };
        let mut operands = loot_operands_with(&self.common, tables, items, sequences, lp);
        let (reads, mut pool, mut effects, caps) = operands.split();
        let rolled = eval::roll_root(
            generation,
            table_id,
            LootStreams::Level {
                level: random,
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
        let stacks = match rolled {
            Ok(rolled) => rolled.stacks,
            Err(error) => {
                log::error!("equipment table {name}: {error}");
                return;
            }
        };
        let mut inserted: Vec<usize> = Vec::new();
        for stack in stacks.iter().filter(|s| !s.is_empty()) {
            // `resolveSlot`: an `equippable` item goes in its own slot, any
            // other in the main hand, each slot once.
            let slot = match self
                .common
                .res
                .items()
                .get(&stack.item)
                .and_then(|i| i.equip_slot.as_deref())
            {
                Some(name) => SLOTS.iter().position(|s| *s == name),
                None => Some(0),
            };
            let Some(slot) = slot.filter(|s| !inserted.contains(s)) else {
                continue;
            };
            equip_stack(mob, slot, stack, chances[slot]);
            inserted.push(slot);
        }
    }
    /// `SkeletonTrapGoal.enchant` (`EnchantmentHelper.enchantItemFromProvider`
    /// with `mob_spawn_equipment` and `skeleton.getRandom()`): nothing is drawn
    /// when the slot is empty.
    pub fn enchant_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        slot: usize,
        special: f32,
    ) {
        let items = server_world_items!(self);
        let enchantments = &server_world_stations!(self).enchantments;
        let Some(key) = self.mob_key_by_id(lp, id) else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let Some(stack) = sunrise_sim::mobs::finalize::item_stack(m, slot) else {
            return;
        };
        let picked = enchantments.enchant_from_provider(
            "minecraft:mob_spawn_equipment",
            items,
            &mut m.random,
            &stack,
            special,
        );
        let slot = sunrise_sim::mobs::finalize::gear_slot(slot);
        for (enchantment, level) in picked {
            gear::upgrade(m, slot, &enchantment, level);
        }
    }
    /// `Pillager` / `Vindicator.applyRaidBuffs`: enchants a fresh crossbow or
    /// iron axe through the world's raid enchantment providers.
    pub(in crate::game::server_side) fn apply_raid_buffs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: RaiderType,
        wave: i32,
        odds: f32,
    ) {
        let Some(key) = self.mob_key_by_id(lp, id) else {
            return;
        };
        let Some(pos) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| base.position().components())
        else {
            return;
        };
        let special = self.local_difficulty(&lp.common, pos).special();
        let items = server_world_items!(self);
        let enchantments = &server_world_stations!(self).enchantments;
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let random = &mut m.random;
        let enchant = random.next_float() <= odds;
        match kind {
            RaiderType::Pillager if enchant => {
                let provider = if wave > raid::num_groups(2) {
                    Some("minecraft:raid/pillager_post_wave_5")
                } else if wave > raid::num_groups(1) {
                    Some("minecraft:raid/pillager_post_wave_3")
                } else {
                    None
                };
                if let Some(provider) = provider {
                    let crossbow = sunrise_items::items::ItemStack::new("minecraft:crossbow", 1);
                    let picked = enchantments
                        .enchant_from_provider(provider, items, random, &crossbow, special);
                    sunrise_sim::mobs::finalize::set_item(
                        m,
                        sunrise_sim::mobs::finalize::MAINHAND,
                        "minecraft:crossbow",
                    );
                    for (enchantment, level) in picked {
                        gear::upgrade(m, MAIN, &enchantment, level);
                    }
                }
            }
            RaiderType::Vindicator => {
                let axe = sunrise_items::items::ItemStack::new("minecraft:iron_axe", 1);
                let picked = if enchant {
                    let provider = if wave > raid::num_groups(2) {
                        "minecraft:raid/vindicator_post_wave_5"
                    } else {
                        "minecraft:raid/vindicator"
                    };
                    enchantments.enchant_from_provider(provider, items, random, &axe, special)
                } else {
                    Vec::new()
                };
                sunrise_sim::mobs::finalize::set_item(
                    m,
                    sunrise_sim::mobs::finalize::MAINHAND,
                    "minecraft:iron_axe",
                );
                for (enchantment, level) in picked {
                    gear::upgrade(m, MAIN, &enchantment, level);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn raid_pillager_crossbow_uses_pack_enchantment_provider() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let root = game.common.options.resources.clone();
            let dir = tempfile::tempdir().unwrap();
            let providers = dir
                .path()
                .join("datapacks/raid_override/data/minecraft/enchantment_provider/raid");
            std::fs::create_dir_all(&providers).unwrap();
            std::fs::write(
                dir.path().join("datapacks/raid_override/pack.mcmeta"),
                r#"{"pack":{"description":"raid provider override"}}"#,
            )
            .unwrap();
            std::fs::write(
                providers.join("pillager_post_wave_3.json"),
                r#"{"type":"minecraft:single","enchantment":"minecraft:multishot","level":1}"#,
            )
            .unwrap();
            std::fs::write(
                dir.path().join("datapacks.json"),
                r#"{"enabled":["file/raid_override"],"disabled":[]}"#,
            )
            .unwrap();
            game.server.session.0.install_fixture_root(dir.path());
            let stack = crate::game::server_side::functions::pack_stack(
                dir.path(),
                &root,
                &sunrise_assets::resource_source::ResourceSource::directory(root.clone()),
                &Default::default(),
                false,
                &[],
                &[],
            );
            game.with_turn(|game, lp| {
                game.server.world_tables.0 = game
                    .stage_world_tables(lp, &stack, false, &root)
                    .unwrap()
                    .tables;
                let id = game
                    .spawn_mob_raw(lp, "minecraft:pillager", [8.5, 64.0, 8.5], false)
                    .unwrap();
                // Wave 4 > num_groups(1) = 3; odds 1.0 guarantees enchanting.
                game.apply_raid_buffs(lp, id, RaiderType::Pillager, 4, 1.0);
                let key = game.mob_key_by_id(lp, id).unwrap();
                let m = lp.common.lv.bodies.mobs.get(key).unwrap();
                assert_eq!(gear::level(m, MAIN, "minecraft:multishot"), 1);
                assert_eq!(gear::level(m, MAIN, "minecraft:quick_charge"), 0);
            });
        });
    }
}
