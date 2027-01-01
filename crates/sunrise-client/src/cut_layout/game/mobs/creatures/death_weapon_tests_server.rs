pub(crate) use crate::game::creatures::death_weapon::tests::WeaponProbe;
pub(crate) use crate::game::creatures::death_weapon::tests::isolated;
use mod_api::EntityId;
use std::sync::{Arc, Mutex};
use sunrise_core::fast_hash::{FxHashMap, FxHashSet};
use sunrise_core::geometry::Vec3;
use sunrise_core::identifier::Identifier;
use sunrise_core::random::{EntityRandom, LegacyRandom};
use sunrise_gameplay_common::game::TryIntoApi;
use sunrise_items::items::{ItemStack, Items};
use sunrise_sim::mobs::Damage;
use sunrise_sim::mobs::DamageKind;
use sunrise_sim::mobs::Mob;
use sunrise_sim::mobs::MobSyncedWork;
use sunrise_sim::mobs::Who;
use sunrise_sim::projectiles::Projectile;
use sunrise_sim::projectiles::ProjectileKind;
use sunrise_sim::store::base::DEFAULT_MAX_AIR;
use sunrise_sim::store::base::EntityBase;
use sunrise_sim::store::cold::ColdBase;
use sunrise_world::loot::bind::{GenerationSources, LootRegistry};
use sunrise_world::loot::kinds::RegistryKind;
use sunrise_world::rows::{RegistryRows, RowRegistry};

#[test]
#[ignore = "daily"]
fn a_player_credited_death_drops_experience_without_a_loot_snapshot() {
    if isolated() {
        return;
    }
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            game.server.next_entity = 1000;
            game.server.server_loot.0.set(None);
            lp.common.lv.bodies.orbs = Default::default();
            let pos = [2.0, 64.0, 0.0];
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut mob = Mob::new(kind, 0.0);
            let mut mob_synced = MobSyncedWork::for_mob(&mob, None);
            mob_synced.set_health(0.0);
            let base = EntityBase::new(
                EntityId::new(70).unwrap(),
                mob.kind.type_key,
                [0, 0, 0, 70],
                Vec3::new(pos[0], pos[1], pos[2]),
                DEFAULT_MAX_AIR,
            );
            let key =
                game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob.clone(), &mob_synced);
            game.drop_death_loot(lp, key, &mut mob, None, true, None, false, pos, None);
            let total: i64 = lp
                .common
                .lv
                .bodies
                .orbs
                .iter()
                .map(|(_, orb)| i64::from(orb.value) * i64::from(orb.count))
                .sum();
            assert_eq!(total, 5, "an adult unequipped zombie's experience");
        });
    });
}

#[test]
#[ignore = "daily"]
fn death_weapon_e_fall_has_no_weapon() {
    if isolated() {
        return;
    }
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = tempfile::tempdir().unwrap();
            game.server.session.install_fixture_root(scratch.path());
            lp.lv.save.0 = Arc::new(sunrise_sim::save::SaveDir::new(
                scratch.path().join("save"),
                sunrise_sim::save::LevelShape::OVERWORLD,
                Some(Default::default()),
            ));
            game.build_registries();
            let sources = LootSources::of(game.res.items());
            let loot = sunrise_world::loot::LootData::load(
                &game.options.resources,
                &Default::default(),
                game.res.item_defaults(),
                |_| {},
                &sources,
            )
            .unwrap();
            game.server.server_loot.0.set(Some(Arc::new(loot)));
            let seen = Arc::new(Mutex::new(0));
            let mods = vec![mod_api::ModEntry::new(
                "fall_weapon_probe",
                Box::new(WeaponProbe {
                    expected: None,
                    expected_source: None,
                    swap: None,
                    seen: seen.clone(),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                let ty = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mut victim = Mob::new(ty, 0.0);
                victim.last_damage = Some((Damage::fall(), 0));
                let mut victim_synced = MobSyncedWork::for_mob(&victim, None);
                victim_synced.set_health(0.0);
                let base = EntityBase::new(
                    EntityId::new(70).unwrap(),
                    victim.kind.type_key,
                    [0, 0, 0, 70],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.mob_die(lp, &victim, &base, victim_synced.read());
            });
            assert_eq!(*seen.lock().unwrap(), 1);
        });
    });
}

pub(crate) fn weapon_case(item: &str, enchantment: &str, level: u32, projectile: bool, swap: bool) {
    if isolated() {
        return;
    }
    sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = tempfile::tempdir().unwrap();
            game.server.session.install_fixture_root(scratch.path());
            lp.lv.save.0 = Arc::new(sunrise_sim::save::SaveDir::new(
                scratch.path().join("save"),
                sunrise_sim::save::LevelShape::OVERWORLD,
                Some(Default::default()),
            ));
            game.build_registries();
            game.server.next_entity = 1000;
            let sources = LootSources::of(game.res.items());
            let loot = sunrise_world::loot::LootData::load(
                &game.options.resources,
                &Default::default(),
                game.res.item_defaults(),
                |_| {},
                &sources,
            )
            .unwrap();
            game.server.server_loot.0.set(Some(Arc::new(loot)));
            let ty = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let mut weapon = ItemStack::new(item, 1);
            weapon.enchant(enchantment, level);
            if item == "minecraft:bow" {
                weapon
                    .data_mut()
                    .set_loot_name("minecraft:custom_name", &serde_json::json!("Longbow"));
            }
            let expected = weapon.try_into_api().unwrap();
            let patch = expected.components().unwrap().as_nbt();
            assert_eq!(
                patch.get(&sunrise_core::nbt::JavaString::from(
                    "minecraft:enchantments"
                )),
                Some(&mod_api::Tag::Compound(
                    [(enchantment.into(), mod_api::Tag::Int(level as i32))].into()
                ))
            );
            if item == "minecraft:bow" {
                assert_eq!(
                    patch.get(&sunrise_core::nbt::JavaString::from(
                        "minecraft:custom_name"
                    )),
                    Some(&mod_api::Tag::String("Longbow".into()))
                );
            }

            let axe = ItemStack::new("minecraft:diamond_axe", 1)
                .try_into_api()
                .unwrap();
            let seen = Arc::new(Mutex::new(0));
            let mods = vec![mod_api::ModEntry::new(
                "weapon_probe",
                Box::new(WeaponProbe {
                    expected: Some(expected),
                    expected_source: None,
                    swap: swap.then_some(axe),
                    seen: seen.clone(),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                let attacker_kind = match item {
                    "minecraft:bow" => "minecraft:skeleton",
                    "minecraft:crossbow" => "minecraft:pillager",
                    "minecraft:trident" => "minecraft:drowned",
                    _ => "minecraft:zombie",
                };
                let attacker_type = game.res.mob_types().get(attacker_kind).unwrap().clone();
                let mut attacker = Mob::new(attacker_type, 0.0);
                attacker.extra.set_main_hand_stack(Some(weapon.clone()));
                let attacker_base = EntityBase::new(
                    EntityId::new(41).unwrap(),
                    attacker.kind.type_key,
                    [0, 0, 0, 41],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                let attacker_key = game.admit_new_mob(lp, attacker_base, ColdBase::new(), attacker);
                let mut victim = Mob::new(ty, 0.0);
                let victim_base = EntityBase::new(
                    EntityId::new(70).unwrap(),
                    victim.kind.type_key,
                    [0, 0, 0, 70],
                    Vec3::new(2.0, 64.0, 0.0),
                    DEFAULT_MAX_AIR,
                );
                let mut damage = Damage::of(if projectile {
                    DamageKind::Arrow
                } else {
                    DamageKind::MobAttack
                });
                damage.attacker = Some(Who::Mob(41));
                victim.last_damage = Some((damage, 0));
                let mut victim_synced = MobSyncedWork::for_mob(&victim, None);
                victim_synced.set_health(0.0);
                if projectile {
                    let trident = item == "minecraft:trident";
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(attacker_key)
                        .unwrap()
                        .extra
                        .set_main_hand_stack(Some(ItemStack::new("minecraft:stick", 1)));
                    // Commit through the same accepted-damage path as real projectile impacts.
                    victim_synced.set_health(if trident { 1.0 } else { 20.0 });
                    victim_synced.set_no_ai(trident);
                    victim.persistent = trident;
                    victim.last_damage = None;
                    game.admit_new_mob_with_synced(
                        lp,
                        victim_base,
                        ColdBase::new(),
                        victim.clone(),
                        &victim_synced,
                    );
                    if trident {
                        let at = Vec3::new(0.5, 64.5, 0.0);
                        let mut own = sunrise_sim::save::Constructed::from_random(
                            EntityRandom::own(LegacyRandom::new(0)),
                        );
                        let (mut base, mut thrown) = game.new_trident(lp, at, weapon, &mut own);
                        thrown.set_owner_uuid(Some([0, 0, 0, 41]));
                        thrown.previous = at;
                        base.velocity = Vec3::new(4.0, 0.0, 0.0);
                        let key = game.spawn_trident(lp, base, thrown, own.random).unwrap();
                        game.tick_trident_body(lp, key).unwrap();
                        game.tick_creature_entities(lp).unwrap();
                    } else {
                        let mut shot = Projectile::new(
                            ProjectileKind::Arrow {
                                base_damage: 2.0,
                                critical: false,
                                effect: None,
                            },
                            Vec3::ZERO,
                            Some(Who::Mob(41)),
                        );
                        shot.arrow.as_mut().unwrap().fired_from_weapon = Some(weapon);
                        let (_, shot_id) = game
                            .add_projectile(
                                lp,
                                shot.clone(),
                                Vec3::ZERO,
                                sunrise_sim::save::Constructed::from_random(EntityRandom::own(
                                    LegacyRandom::new(0),
                                )),
                            )
                            .unwrap();
                        damage.kind = game.projectile_damage_kind(&shot);
                        assert!(game.damage_projectile_with_weapon(
                            lp, shot_id, &shot, 70, 100.0, damage, None
                        ));
                    }
                } else {
                    game.mob_die(lp, &victim, &victim_base, victim_synced.read());
                }
            });
            assert_eq!(*seen.lock().unwrap(), 1);
        });
    });
}

/// The catalog's rows and permissive entries, as `CatalogSources` in sunrise-items binds vanilla tables.
struct LootSources {
    rows: [FxHashMap<String, u32>; 4], // LOOKUP
    block_tags: FxHashSet<String>,     // LOOKUP
}

impl LootSources {
    fn of(items: &Items) -> Self {
        let ordered = |ids: Vec<&str>| {
            ids.into_iter()
                .enumerate()
                .map(|(row, id)| (id.to_owned(), row as u32))
                .collect::<FxHashMap<_, _>>()
        };
        let mut blocks: Vec<&str> = items.block_items.keys().map(String::as_str).collect();
        blocks.sort_unstable();
        let mut damage: Vec<&str> = items
            .damage_type_tag_order
            .values()
            .flatten()
            .map(String::as_str)
            .collect();
        damage.sort_unstable();
        damage.dedup();
        let entities = items.entity_type_tags.registry_source();
        Self {
            rows: [
                ordered(entities.ids.iter().map(Identifier::as_str).collect()),
                ordered(damage),
                ordered(blocks),
                ordered(items.registry_order.iter().map(|id| &**id).collect()),
            ],
            block_tags: items.block_tags.keys().cloned().collect(), // ORDER-FREE: collected into a lookup set
        }
    }
}

impl RegistryRows for LootSources {
    fn row(&self, registry: RowRegistry, id: &Identifier) -> Option<u32> {
        self.rows
            .get(usize::from(registry.0))?
            .get(id.as_str())
            .copied()
    }

    fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
        false
    }
}

impl GenerationSources for LootSources {
    fn rows(&self) -> &dyn RegistryRows {
        self
    }

    fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
        true
    }

    fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
        true
    }

    fn has_row_tag(&self, registry: RowRegistry, tag: &Identifier) -> bool {
        registry == RowRegistry::BLOCK && self.block_tags.contains(tag.as_str())
    }

    fn has_param_set(&self, _: &Identifier) -> bool {
        false
    }

    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
