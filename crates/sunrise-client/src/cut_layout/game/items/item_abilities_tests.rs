#![cfg(test)]
use mod_api::{
    CanPerformActionEvent, EntityId, Hooks, Identifier, ItemAbilityContext, ItemPart, Registrar,
    RegistrationContext,
};
use std::sync::Arc;
use sunrise_core::geometry::{Direction, Vec3};
use sunrise_core::use_animation::UseAnimation;
use sunrise_gameplay_common::game::item_abilities::ability;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;

/// A part of `item` that grants the abilities in `grants` and denies the ones in `denies`.
#[derive(Clone)]
struct Abilities {
    item: &'static str,
    grants: &'static [&'static str],
    denies: &'static [&'static str],
}

#[mod_api::sunrise_part]
impl ItemPart for Abilities {
    fn can_perform_action(
        &self,
        context: &ItemAbilityContext<'_>,
        event: &mut CanPerformActionEvent<'_>,
    ) {
        let expected_key = event.stack.item();
        assert_eq!(
            mod_api::__private::item_key_id(expected_key),
            Some(self.item)
        );
        let swords = context
            .tags()
            .key(&Identifier::parse("minecraft:swords").unwrap())
            .expect("swords tag resolves");
        assert_eq!(
            context.tags().is_in_tag(expected_key, swords.typed()),
            Some(self.item == "minecraft:diamond_sword")
        );
        if self.item == "minecraft:shears" && SHEARING.contains(&event.ability) {
            assert!(event.can_perform);
        }
        if self.item == "minecraft:shield" && event.ability == ability::SHIELD_BLOCK {
            assert!(event.can_perform);
        }
        if self.grants.contains(&event.ability) {
            assert!(!event.can_perform);
            event.can_perform = true;
        } else if self.denies.contains(&event.ability) {
            event.can_perform = false;
        }
    }
}

struct Mod(Vec<Abilities>);

#[mod_api::__subscriptions]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        for part in &self.0 {
            let key = r.item_key(part.item);
            r.item_part(key, part.clone());
        }
    }
}

/// A serving level with one chunk of air and a pumpkin at (4, 64, 4), its world locked as an open
/// world's is, so its merged tags are readable. The folder holds the lock; keep it for the test.
fn field(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> tempfile::TempDir {
    game.options.dedicated = Some(Vec::new());
    let folder = tempfile::tempdir().unwrap();
    game.server
        .session
        .0
        .set_lock(sunrise_sim::save::SessionLock::acquire(folder.path()).unwrap());
    game.native_lifecycle
        .begin_open(Some(mod_api::Authority::IntegratedServer));
    game.replace_world_for_test(
        lp,
        sunrise_level::world::World::new(game.res.facts().air, 1),
    );
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
    let pumpkin = game
        .pack
        .assets
        .registry
        .default_state("minecraft:pumpkin")
        .unwrap();
    lp.common.lv.world.set(4, 64, 4, pumpkin).unwrap();
    folder
}

fn block_name(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: [i32; 3],
) -> String {
    let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
    game.res.facts().get(state).name.to_string()
}

fn add_sheep(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    x: f64,
) -> EntityKey {
    let kind = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
    game.server.next_entity += 1;
    let id = game.server.next_entity;
    let mob = Mob::new(kind, 0.0);
    let base = EntityBase::new(
        EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        Vec3::new(x, 64.0, 0.5),
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

/// Right click on the sheep at `key` holding `stack`.
fn click_sheep(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    key: EntityKey,
    stack: &ItemStack,
) -> bool {
    lp.common.pl.inventory[lp.common.pl.selected] = Some(stack.clone());
    let id = lp.common.lv.store.base(key).unwrap().id.get() as i32;
    game.interact_mob(
        lp,
        Some(sunrise_gameplay_common::game::InteractTarget {
            id,
            location: [0.0; 3],
        }),
    )
    .unwrap()
}

const SHEARING: &[&str] = &[ability::SHEARS_HARVEST, ability::SHEARS_CARVE];

/// Parts that grant a sword `shield_block`, a stick the shears' two abilities, and take
/// both away from the shears and `shield_block` from the shield.
#[test]
#[ignore = "daily"]
fn parts_grant_and_deny_the_abilities_vanilla_asks_of_an_item() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_abilities_tests::parts_grant_and_deny_the_abilities_vanilla_asks_of_an_item",
        parts_grant_and_deny_the_abilities_vanilla_asks_of_an_item_isolated,
    );
}

fn parts_grant_and_deny_the_abilities_vanilla_asks_of_an_item_isolated() {
    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "abilities",
        Box::new(Mod(vec![
            Abilities {
                item: "minecraft:diamond_sword",
                grants: &[ability::SHIELD_BLOCK],
                denies: &[],
            },
            Abilities {
                item: "minecraft:stick",
                grants: &[ability::SHEARS_CARVE],
                denies: &[],
            },
            Abilities {
                item: "minecraft:arrow",
                grants: &[ability::SHEARS_HARVEST],
                denies: &[ability::SHEARS_CARVE],
            },
            Abilities {
                item: "minecraft:shears",
                grants: &[],
                denies: SHEARING,
            },
            Abilities {
                item: "minecraft:shield",
                grants: &[],
                denies: &[ability::SHIELD_BLOCK],
            },
        ])),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        with_game(|game| {
            game.with_turn(|game, lp| {
                let _world = field(game, lp);
                let sword = ItemStack::new("minecraft:diamond_sword", 1);
                let axe = ItemStack::new("minecraft:diamond_axe", 1);
                let shield = ItemStack::new("minecraft:shield", 1);

                // A sword the part lets block blocks as a bare `blocks_attacks` component does (no
                // block delay, one reduction of everything within 90 degrees), is held up for as
                // long as a shield, and shows the blocking pose.
                let granted = game
                    .blocks_attacks(lp, &sword)
                    .expect("the part grants blocking");
                let again = game.blocks_attacks(lp, &sword).unwrap();
                assert!(std::ptr::eq(granted.as_ref(), again.as_ref()));
                assert_eq!(granted.delay_seconds, 0.0);
                assert_eq!(granted.reductions.len(), 1);
                assert_eq!(granted.reductions[0].horizontal_angle, 90.0);
                drop(granted);
                assert_eq!(game.use_duration(lp, &sword), 72_000);
                assert_eq!(game.item_use_animation(lp, &sword), UseAnimation::Block);
                // An axe no part is attached to blocks nothing.
                assert!(game.blocks_attacks(lp, &axe).is_none());
                assert_eq!(game.use_duration(lp, &axe), 0);
                assert_eq!(game.item_use_animation(lp, &axe), UseAnimation::None);
                // A shield whose part denies the ability no longer blocks nor is raised.
                assert!(game.blocks_attacks(lp, &shield).is_none());
                assert_eq!(game.use_duration(lp, &shield), 0);
                lp.common.pl.inventory[lp.common.pl.selected] = Some(shield.clone());
                assert!(!game.raise_shield(lp, lp.common.pl.selected));
                lp.common.pl.inventory[lp.common.pl.selected] = Some(sword.clone());
                assert!(game.raise_shield(lp, lp.common.pl.selected));

                // Shears carve a pumpkin only when the ability is not denied: a stick the part lets
                // carve does, and an item no part is attached to never does.
                let carve = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                             lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                             item: &str| {
                    let held = ItemStack::new(item, 1);
                    let carved = game
                        .use_pumpkin(lp, [4, 64, 4], [0, 1, 0], Some(&held))
                        .unwrap();
                    (carved, block_name(game, lp, [4, 64, 4]))
                };
                let pumpkin = "minecraft:pumpkin".to_string();
                assert_eq!(carve(game, lp, "minecraft:arrow"), (false, pumpkin.clone()));
                assert_eq!(
                    carve(game, lp, "minecraft:shears"),
                    (false, pumpkin.clone())
                );
                assert_eq!(carve(game, lp, "minecraft:blaze_rod"), (false, pumpkin));
                assert_eq!(
                    carve(game, lp, "minecraft:stick"),
                    (true, "minecraft:carved_pumpkin".to_string())
                );

                // A sheep, through a right click: the same.
                let stick = ItemStack::new("minecraft:arrow", 1);
                let shears = ItemStack::new("minecraft:shears", 1);
                let rod = ItemStack::new("minecraft:blaze_rod", 1);
                let sheep = add_sheep(game, lp, 8.5);
                assert!(!click_sheep(game, lp, sheep, &shears));
                assert!(
                    !sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, sheep)
                        .and_then(|s| s.species())
                        .and_then(|s| s.sheared())
                        .unwrap()
                );
                assert!(!click_sheep(game, lp, sheep, &rod));
                assert!(
                    !sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, sheep)
                        .and_then(|s| s.species())
                        .and_then(|s| s.sheared())
                        .unwrap()
                );
                assert!(click_sheep(game, lp, sheep, &stick));
                assert!(
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, sheep)
                        .and_then(|s| s.species())
                        .and_then(|s| s.sheared())
                        .unwrap()
                );

                // A dispenser at (7, 64, 0) facing a sheep at (8, 64, 0): the denied shears and the
                // rod are dropped instead of shearing it, the stick shears it.
                let sheep = add_sheep(game, lp, 8.5);
                for held in [&shears, &rod] {
                    let _ = game
                        .dispense_item(lp, (7, 64, 0), Direction::East, held.clone())
                        .unwrap();
                    assert!(
                        !sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, sheep)
                            .and_then(|s| s.species())
                            .and_then(|s| s.sheared())
                            .unwrap()
                    );
                }
                let _ = game
                    .dispense_item(lp, (7, 64, 0), Direction::East, stick.clone())
                    .unwrap();
                assert!(
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, sheep)
                        .and_then(|s| s.species())
                        .and_then(|s| s.sheared())
                        .unwrap()
                );
            });
        });
    });
}

/// With no part attached to any item, vanilla's answers stand: a shield blocks after its
/// quarter second, shears carve, shear and are dispensed as shears, nothing else does.
#[test]
#[ignore = "daily"]
fn without_parts_the_vanilla_item_checks_stand() {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            let _world = field(game, lp);
            let shield = ItemStack::new("minecraft:shield", 1);
            let granted = game.blocks_attacks(lp, &shield).expect("a shield blocks");
            assert_eq!(granted.delay_seconds, 0.25);
            drop(granted);
            assert_eq!(game.use_duration(lp, &shield), 72_000);
            let sword = ItemStack::new("minecraft:diamond_sword", 1);
            assert!(game.blocks_attacks(lp, &sword).is_none());
            assert_eq!(game.use_duration(lp, &sword), 0);

            let stick = ItemStack::new("minecraft:stick", 1);
            let shears = ItemStack::new("minecraft:shears", 1);
            assert!(
                game.use_pumpkin(lp, [4, 64, 4], [0, 1, 0], Some(&stick))
                    .is_ok_and(|carved| !carved)
            );
            assert_eq!(block_name(game, lp, [4, 64, 4]), "minecraft:pumpkin");
            assert!(
                game.use_pumpkin(lp, [4, 64, 4], [0, 1, 0], Some(&shears))
                    .unwrap()
            );
            assert_eq!(block_name(game, lp, [4, 64, 4]), "minecraft:carved_pumpkin");

            let sheep = add_sheep(game, lp, 8.5);
            assert!(!click_sheep(game, lp, sheep, &stick));
            assert!(
                !sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, sheep)
                    .and_then(|s| s.species())
                    .and_then(|s| s.sheared())
                    .unwrap()
            );
            assert!(click_sheep(game, lp, sheep, &shears));
            assert!(
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, sheep)
                    .and_then(|s| s.species())
                    .and_then(|s| s.sheared())
                    .unwrap()
            );
            let sheep = add_sheep(game, lp, 8.5);
            let _ = game
                .dispense_item(lp, (7, 64, 0), Direction::East, stick)
                .unwrap();
            assert!(
                !sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, sheep)
                    .and_then(|s| s.species())
                    .and_then(|s| s.sheared())
                    .unwrap()
            );
            let _ = game
                .dispense_item(lp, (7, 64, 0), Direction::East, shears)
                .unwrap();
            assert!(
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, sheep)
                    .and_then(|s| s.species())
                    .and_then(|s| s.sheared())
                    .unwrap()
            );
        });
    });
}

/// The abilities [`Lights`] heard `block_tool_modification` ask, and whether a player acted.
#[cfg(feature = "client")]
static HEARD: std::sync::Mutex<Vec<(mod_api::ToolAbility, bool)>> =
    std::sync::Mutex::new(Vec::new());
/// What `host.item_abilities()` answered [`Lights`].
#[cfg(feature = "client")]
static LISTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
/// Where [`Lights`] takes every tool's answer away.
#[cfg(feature = "client")]
const REFUSED: [i32; 3] = [6, 64, 8];

/// Parts as [`Mod`] attaches them, and a `block_tool_modification` listener that records
/// the ability and keeps the block at [`REFUSED`] as it is.
#[cfg(feature = "client")]
struct Lights(Vec<Abilities>);

#[cfg(feature = "client")]
#[mod_api::__subscriptions]
impl Hooks for Lights {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        for part in &self.0 {
            let key = r.item_key(part.item);
            r.item_part(key, part.clone());
        }
    }
    fn block_tool_modification(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::BlockToolModificationEvent<'_>,
    ) -> mod_api::Flow {
        HEARD
            .lock()
            .unwrap()
            .push((event.tool.ability, event.tool.player.is_some()));
        *LISTED.lock().unwrap() = host.item_abilities();
        if event.tool.pos == REFUSED {
            *event.final_state = None;
        }
        mod_api::Flow::Continue
    }
}

/// A grounded player with a full charge at (0.5, 64, 0.5), its speed the base
/// `movement_speed` its first tick would set, so standing still passes the sweep's speed bound.
#[cfg(feature = "client")]
#[cfg(feature = "client")]
fn sweeps<'g, G>(
    game: &mut G,
    lp: &mut sunrise_gameplay_common::game::Turn<
        <G as sunrise_gameplay_common::game::SideGame<'g>>::TurnSide,
    >,
) -> [bool; 3]
where
    G: sunrise_gameplay_common::game::GameGameExt1<'g>,
{
    let start = Vec3::new(0.5, 64.0, 0.5);
    let mut player = sunrise_sim::motion::PlayerMotion::new(game.common().motion, start);
    player.ground.on_ground = true;
    player.speed = 0.1;
    lp.common.pl.player.set_live(player);
    [
        "minecraft:blaze_rod",
        "minecraft:diamond_sword",
        "minecraft:iron_sword",
    ]
    .map(|item| {
        let selected = lp.common.pl.selected;
        lp.common.pl.inventory[selected] = Some(ItemStack::new(item, 1));
        game.sweep_decision(lp, 1.0, false, "minecraft:zombie")
    })
}

/// A part granting a blaze rod `sword_sweep` and `shears_trim` sweeps and trims with it, one
/// denying a diamond sword `sword_sweep` stops its sweep on the server and the client, a fire
/// starter lighting a campfire by hand or from a dispenser asks `block_tool_modification` with
/// `FirestarterLight`, a fire charge denied `firestarter_light` lights nothing, and the host
/// lists the fourteen abilities.
#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn parts_answer_the_abilities_at_every_site() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_abilities_tests::parts_answer_the_abilities_at_every_site",
        parts_answer_the_abilities_at_every_site_isolated,
    );
}

#[cfg(feature = "client")]
fn parts_answer_the_abilities_at_every_site_isolated() {
    use sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game;
    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    use sunrise_protocol::packets::configuration::{RegistryTags, TagEntry, UpdateTags};
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "abilities",
        Box::new(Lights(vec![
            Abilities {
                item: "minecraft:blaze_rod",
                grants: &[ability::SWORD_SWEEP, ability::SHEARS_TRIM],
                denies: &[],
            },
            Abilities {
                item: "minecraft:diamond_sword",
                grants: &[],
                denies: &[ability::SWORD_SWEEP],
            },
            Abilities {
                item: "minecraft:fire_charge",
                grants: &[],
                denies: &[ability::FIRESTARTER_LIGHT],
            },
        ])),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        with_client_game(|client| {
            client.with_here(|client, lp| {
                let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                client.connect_local(lp, pipe, "Abilities").unwrap();
                let items = client
                    .client
                    .remote
                    .as_ref()
                    .unwrap()
                    .builtin
                    .get("minecraft:item")
                    .unwrap();
                let swords = client.res.items().item_tag_order["minecraft:swords"]
                    .iter()
                    .map(|item| items.id(item).unwrap())
                    .collect();
                client.remote_update_tags(
                    lp,
                    &UpdateTags {
                        registries: vec![RegistryTags {
                            registry: "minecraft:item".into(),
                            tags: vec![TagEntry {
                                name: "minecraft:swords".into(),
                                ids: swords,
                            }],
                        }],
                    },
                );
                assert_eq!(
                    sweeps(client, lp),
                    [true, false, true],
                    "the client predicts the sweep"
                );
            });
        });
        with_game(|game| {
            game.with_turn(|game, lp| {
                let _world = field(game, lp);
                assert_eq!(sweeps(game, lp), [true, false, true], "the server sweeps");

                // A blaze rod crops a cave vine's tip to its top age; a stick does nothing.
                let registry = game.pack.assets.registry;
                let vine = registry.default_state("minecraft:cave_vines").unwrap();
                lp.common.lv.world.set(2, 64, 2, vine).unwrap();
                let stick = ItemStack::new("minecraft:stick", 1);
                assert!(!game.shears_crop(lp, [2, 64, 2], &stick).unwrap());
                let rod = ItemStack::new("minecraft:blaze_rod", 1);
                assert!(game.shears_crop(lp, [2, 64, 2], &rod).unwrap());
                let cropped = registry.state(lp.common.lv.world.block(2, 64, 2)).unwrap();
                assert_eq!(cropped.properties["age"], "25");

                // Flint and steel lights an unlit campfire through `block_tool_modification`; the
                // listener takes the answer away for the campfire at `REFUSED`.
                let mut campfire = registry
                    .state(registry.default_state("minecraft:campfire").unwrap())
                    .unwrap()
                    .clone();
                campfire.properties.insert("lit".into(), "false".into());
                let unlit = registry.resolve(&campfire).unwrap();
                let hit = |pos: [i32; 3]| sunrise_gameplay_common::game::Hit {
                    pos,
                    face: [0, 1, 0],
                    point: [6.5, 65.0, 6.5],
                    inside: false,
                };
                for pos in [[6, 64, 6], REFUSED] {
                    lp.common
                        .lv
                        .world
                        .set(pos[0], pos[1], pos[2], unlit)
                        .unwrap();
                }
                HEARD.lock().unwrap().clear();
                let flint = ItemStack::new("minecraft:flint_and_steel", 1);
                let lit = game
                    .fire_starter_lit(lp, &hit([6, 64, 6]), &flint, true)
                    .unwrap()
                    .unwrap();
                assert_eq!(registry.state(lit).unwrap().properties["lit"], "true");
                assert_eq!(
                    game.fire_starter_lit(lp, &hit(REFUSED), &flint, true)
                        .unwrap(),
                    None
                );
                // Denied `firestarter_light`, a fire charge lights nothing; the listener still hears.
                let charge = ItemStack::new("minecraft:fire_charge", 1);
                assert_eq!(
                    game.fire_starter_lit(lp, &hit([6, 64, 6]), &charge, true)
                        .unwrap(),
                    None
                );
                // A dispenser's flint and steel lights through the same hook, with no player.
                lp.common.lv.world.set(10, 64, 6, unlit).unwrap();
                let _ = game
                    .dispense_item(lp, (9, 64, 6), Direction::East, flint)
                    .unwrap();
                let dispensed = registry.state(lp.common.lv.world.block(10, 64, 6)).unwrap();
                assert_eq!(dispensed.properties["lit"], "true");
                let light = mod_api::ToolAbility::FirestarterLight;
                assert_eq!(
                    *HEARD.lock().unwrap(),
                    [(light, true), (light, true), (light, true), (light, false)]
                );

                assert_eq!(
                    *LISTED.lock().unwrap(),
                    [
                        "brush_brush",
                        "firestarter_light",
                        "fishing_rod_cast",
                        "shears_carve",
                        "shears_dig",
                        "shears_disarm",
                        "shears_harvest",
                        "shears_remove_armor",
                        "shears_trim",
                        "shield_block",
                        "shovel_douse",
                        "spyglass_scope",
                        "sword_sweep",
                        "trident_throw",
                    ]
                );
            });
        });
    });
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

#[cfg(feature = "client")]
use sunrise_gameplay_common::game::tool_modification::ToolModificationGameExt1 as _;
