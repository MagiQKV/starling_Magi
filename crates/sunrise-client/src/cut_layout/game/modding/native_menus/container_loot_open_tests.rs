//! A guest opening a mod container that still waits with a loot table
//! (`RandomizableContainerBlockEntity.canOpen` and `createMenu`, then
//! `RandomizableContainer.unpackLootTable(player)`). The menu fixture registers a menu type in
//! the process's table, so each test runs in a fresh process.
use super::tests::with_mod_menu_game;
use std::sync::Arc;
use sunrise_core::identifier::Identifier;
use sunrise_core::nbt::Tag;
use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
use sunrise_game_data::text::{RED, Text};
use sunrise_gameplay::game::{ServerGame, server_side::native_menus::tests::mod_menu_guest};
use sunrise_gameplay_common::game::{
    lan_actions::MenuOpen,
    server_side::native_menus::tests::{MOD_MENU, sent},
    test_fixtures::run_fresh_cases,
};
use sunrise_level::{
    chunk::{Chunk, PendingContainerLoot},
    containers::{BlockEntity, ModContainer},
};
use sunrise_protocol::packets::play::Clientbound as C;
use sunrise_sim::lan::{Out, data::component_nbt};
use sunrise_world::{
    loot::{
        bind::{GenerationSources, LootRegistry},
        kinds::RegistryKind,
    },
    rows::{RegistryRows, RowRegistry},
};

struct EmeraldRows(TagGeneration);

impl GenerationSources for EmeraldRows {
    fn rows(&self) -> &dyn RegistryRows {
        &self.0
    }
    fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }
    fn has_row_tag(&self, _: RowRegistry, _: &Identifier) -> bool {
        false
    }
    fn has_param_set(&self, _: &Identifier) -> bool {
        false
    }
    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

const KEY: (i32, i32, i32) = (0, 64, 0);
/// Guest 1 of `mod_menu_guest`.
const CONN: u32 = 1;
/// One emerald, and one more per point of the roller's luck (`LootPool.bonusRolls`).
const LUCKY: &[u8] = br#"{"pools":[{"rolls":1,"bonus_rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]}]}"#;

/// A nine-slot mod container at `KEY` whose table `test:lucky` has not rolled, opened by a
/// Sunrise guest with a luck of 3, on a server with no player of its own.
fn with_pending_container(test: impl FnOnce(&mut ServerGame<'_>, &std::sync::mpsc::Receiver<Out>)) {
    with_mod_menu_game(|game| {
        let rx = game.with_turn(|game, lp| {
            let (rx, _) = mod_menu_guest(game, lp);
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            lp.common.lv.world.set(KEY.0, KEY.1, KEY.2, stone).unwrap();
            lp.common.lv.world.block_entities.set_mod_containers(
                [(
                    stone.0,
                    Arc::new(ModContainer {
                        slots: 9,
                        menu: Some(MOD_MENU.into()),
                        ..Default::default()
                    }),
                )]
                .into_iter()
                .collect(),
            );
            lp.common
                .lv
                .world
                .block_entities
                .insert(KEY, BlockEntity::Chest(vec![None; 9]));
            let files = [("loot_table/test:lucky".into(), vec![LUCKY.to_vec()])];
            let item_tags = TagSources {
                item: RegistrySource {
                    ids: vec![Identifier::parse("minecraft:emerald").unwrap()],
                    tags: Vec::new(),
                },
                ..Default::default()
            };
            let rows = EmeraldRows(TagGeneration::bind_with_rows(
                [(RowRegistry::ITEM, "minecraft:emerald", 0)],
                &item_tags,
            ));
            let loot = sunrise_world::loot::LootData::load(
                &game.options.resources,
                &sunrise_world::loot::PackOverlay {
                    files: &files,
                    ..sunrise_world::loot::PackOverlay::default()
                },
                game.res.item_defaults(),
                |_| {},
                &rows,
            )
            .unwrap();
            game.server.server_loot.0.set(Some(Arc::new(loot)));
            lp.common.lv.world.with_chunk_extras(KEY, |extras| {
                extras.pending_loot.insert(
                    KEY,
                    PendingContainerLoot {
                        table: Tag::String("test:lucky".into()),
                        seed: Some(Tag::Long(5)),
                    },
                );
            });
            game.as_player(lp, CONN, |_guest, lp| {
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .set_modifier("minecraft:luck", "test:luck", 3.0, "add_value", true)
                    .unwrap();
            })
            .unwrap();
            assert!(lp.common.pl.player.is_none(), "no host player stands in");
            sent(&rx);
            rx
        });
        test(game, &rx);
    });
}

fn emeralds(_game: &ServerGame<'_>, lp: &sunrise_gameplay::game::server_side::ServerTurn) -> u32 {
    lp.common.lv.world.block_entities[&KEY]
        .slots()
        .iter()
        .flatten()
        .filter(|stack| &*stack.item == "minecraft:emerald")
        .map(|stack| stack.count)
        .sum()
}

#[test]
#[ignore = "daily"]
fn a_refused_open_leaves_a_mod_containers_table_waiting() {
    if run_fresh_cases(
        concat!(
            module_path!(),
            "::a_refused_open_leaves_a_mod_containers_table_waiting"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_CONTAINER_LOOT_REFUSED_CHILD",
        &["refused"],
    ) {
        return;
    }
    with_pending_container(|game, rx| {
        game.with_turn(|game, lp| {
            // BaseContainerBlockEntity.canOpen: an empty hand does not open a diamond lock.
            let lock = Tag::compound([(
                "lock",
                Tag::compound([("items", Tag::String("minecraft:diamond".into()))]),
            )]);
            lp.common.lv.world.set_block_lock(KEY, &lock);
            assert_eq!(game.open_block_menu(lp, CONN, KEY), MenuOpen::Refused);
            assert!(
                game.block_loot_pending(lp, KEY),
                "a locked open rolls nothing"
            );
            assert_eq!(emeralds(game, lp), 0);
            lp.common
                .lv
                .world
                .set_block_lock(KEY, &Tag::Compound(Default::default()));
            sent(rx);

            // RandomizableContainerBlockEntity.canOpen: no spectator while the table waits.
            let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
            game.server
                .players
                .get_mut(key)
                .unwrap()
                .mode_parts()
                .set_mode(sunrise_core::game_mode::GameMode::Spectator);
            assert_eq!(game.open_block_menu(lp, CONN, KEY), MenuOpen::Refused);
            assert!(
                game.block_loot_pending(lp, KEY),
                "a spectator rolls nothing"
            );
            assert_eq!(emeralds(game, lp), 0);
            let told = component_nbt(
                &Text::translate("container.spectatorCantOpen", &[])
                    .with_color(RED)
                    .component(),
            );
            assert!(
                sent(rx).iter().any(|packet| matches!(
                    packet,
                    C::SystemChat(chat) if chat.overlay && chat.content == told
                )),
                "the spectator is told on the action bar"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_guests_open_rolls_a_mod_containers_table_with_the_guests_luck() {
    if run_fresh_cases(
        concat!(
            module_path!(),
            "::a_guests_open_rolls_a_mod_containers_table_with_the_guests_luck"
        )
        .split_once("::")
        .unwrap()
        .1,
        "SUNRISE_CONTAINER_LOOT_GUEST_CHILD",
        &["guest"],
    ) {
        return;
    }
    with_pending_container(|game, _| {
        game.with_turn(|game, lp| {
            assert_eq!(game.open_block_menu(lp, CONN, KEY), MenuOpen::Opened);
            assert!(!game.block_loot_pending(lp, KEY));
            // One roll and one per point of the guest's luck of 3; the state outside the guest's
            // turn has no luck and would give one.
            assert_eq!(emeralds(game, lp), 4);
        });
    });
}
