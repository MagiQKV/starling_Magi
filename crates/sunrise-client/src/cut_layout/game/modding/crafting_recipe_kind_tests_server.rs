use crate::game::crafting_recipe_kind_tests::Probe;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[test]
#[ignore = "daily"]
fn unregistered_serializer_failed_reload_preserves_previous_recipes() {
    let bad_recipe = Arc::new(AtomicBool::new(false));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "recipe_probe",
        Box::new(Probe {
            tosses: Arc::new(AtomicUsize::new(0)),
            bad_recipe: bad_recipe.clone(),
        }),
    )]
    .into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let scratch = tempfile::tempdir().unwrap();
                game.server.session.install_fixture_root(scratch.path());
                let recipes = sunrise_sim::crafting::Recipes::from_sources(
                    &game.options.resources,
                    game.items(),
                    &sunrise_world::loot::PackOverlay::NONE,
                    vec![(
                        "recipe_probe:literal".into(),
                        serde_json::json!({"type":"recipe_probe:literal"}),
                    )],
                    game.res.core.item_data.context(),
                )
                .unwrap();
                game.reload_datapacks(lp, false, &[]).unwrap();
                game.server.world_tables.0.as_mut().unwrap().recipes = recipes;
                assert!(game.recipes().recipe("recipe_probe:literal").is_some());
                bad_recipe.store(true, Ordering::Relaxed);
                let error = game
                    .reload_datapacks(lp, true, &game.level.enabled_features.clone())
                    .err()
                    .expect("unknown serializer must fail reload");
                let text = format!("{error:?}");
                assert!(
                    text.contains("bad.json") && text.contains("missing:serializer"),
                    "{text}"
                );
                assert!(game.recipes().recipe("recipe_probe:literal").is_some());
                assert!(game.recipes().recipe("recipe_probe:bad").is_none());
            });
        });
    });
}

use sunrise_gameplay_common::game::tables::GameItems as _;

struct Flagged;
impl mod_api::CraftingRecipeKind for Flagged {
    type Value = bool;
    fn decode(&self, json: &str) -> Result<bool, String> {
        Ok(json.contains("\"special\":true"))
    }
    fn write(&self, special: &bool) -> Result<String, String> {
        Ok(format!("{{\"special\":{special}}}"))
    }
    fn is_special(&self, special: &bool) -> bool {
        *special
    }
    fn matches(&self, _: &dyn mod_api::LoopContext, _: &bool, _: mod_api::CraftingGrid) -> bool {
        false
    }
    fn assemble(
        &self,
        _: &dyn mod_api::LoopContext,
        _: &bool,
        _: mod_api::CraftingGrid,
    ) -> Option<mod_api::ItemStack> {
        None
    }
}

struct SpecialProbe(Arc<Mutex<Vec<String>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for SpecialProbe {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_crafting_recipe_serializer("flagged", Flagged);
    }
    fn data_pack_files(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::DataPackFilesEvent<'_>,
    ) {
        for (name, special) in [("plain", false), ("hidden", true)] {
            event.files.push((
                format!("recipe/special_probe:{name}"),
                format!(r#"{{"type":"special_probe:flagged","special":{special}}}"#).into_bytes(),
            ));
        }
    }
    fn player_recipe_discovered(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PlayerRecipeDiscoveredEvent<'_>,
    ) -> mod_api::Flow {
        self.0.lock().unwrap().push(event.recipe.to_owned());
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn special_mod_crafting_recipe_is_unknown_to_recipe_command() {
    let discovered = Arc::new(Mutex::new(Vec::new()));
    let entry = mod_api::ModEntry::new("special_probe", Box::new(SpecialProbe(discovered.clone())));
    let mods: mod_api::Mods = vec![entry].into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let scratch = tempfile::tempdir().unwrap();
                game.server.session.install_fixture_root(scratch.path());
                game.reload_datapacks(lp, false, &[]).unwrap();
                sunrise_gameplay::game::native_guest_turn_tests::open_fixture_hub(game, lp);
                sunrise_gameplay::game::native_guest_turn_tests::add_fixture_guest(game, 12);
                // Console commands only reach players whose entity is admitted.
                sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                    game,
                    lp,
                    sunrise_core::position::ChunkPos::new(0, 0),
                );
                sunrise_gameplay::game::native_guest_turn_tests::admit_fixture_guests(game, lp, &[12]);
                let knows = |game: &mut sunrise_gameplay::game::ServerGame<'_>, id: &str| {
                    let host = game.server.lan.as_ref().unwrap();
                    let record = game.server.players.by_conn_mut(host, 12).unwrap();
                    record.server.data.recipe_book.knows(id)
                };
                let (plain, hidden) = ("special_probe:plain", "special_probe:hidden");
                assert!(game.recipes().recipe(hidden).is_some_and(|r| r.is_special()));
                assert!(game.recipes().recipe(plain).is_some_and(|r| !r.is_special()));
                for verb in ["give", "take"] {
                    let line = format!("recipe {verb} @a {hidden}");
                    let result = game.native_run_command_with_output(lp, &line);
                    assert!(!result.success, "{result:?}");
                    assert_eq!(result.feedback, [format!("Unknown recipe: {hidden}")]);
                }
                // A mod recipe has no book display, so the command counts nothing; the book is what changes.
                game.native_run_command_with_output(lp, "recipe give @a *");
                assert!(knows(game, plain));
                assert!(!knows(game, hidden));
                let found = discovered.lock().unwrap().clone();
                assert!(found.iter().any(|id| id == plain));
                assert!(!found.iter().any(|id| id == hidden));
                // A special recipe already known (an older save) survives `take *` and goes on a direct reset.
                {
                    let host = game.server.lan.as_ref().unwrap();
                    let record = game.server.players.by_conn_mut(host, 12).unwrap();
                    record.server.data.recipe_book.recipes.insert(hidden.to_owned());
                }
                lp.pl.data.recipe_book.recipes.insert(hidden.to_owned());
                game.native_run_command_with_output(lp, "recipe take @a *");
                assert!(!knows(game, plain));
                assert!(knows(game, hidden));
                game.change_recipes(lp, false, &[hidden.to_owned()]);
                assert!(!lp.pl.data.recipe_book.knows(hidden));
                // The host's own award path learns the plain one and still skips the special one.
                let ids = [plain.to_owned(), hidden.to_owned()];
                game.change_recipes(lp, true, &ids);
                assert!(lp.pl.data.recipe_book.knows(plain));
                assert!(!lp.pl.data.recipe_book.knows(hidden));
            });
        });
    });
}

struct MachineProbe(Arc<Mutex<Vec<String>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for MachineProbe {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_recipe_type("cutting");
        r.register_raw_recipe_serializer("board", "machine_probe:cutting");
        r.register_special_raw_recipe_serializer("special_board", "machine_probe:cutting");
    }
    fn data_pack_files(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::DataPackFilesEvent<'_>,
    ) {
        for (name, serializer) in [("plain", "board"), ("hidden", "special_board")] {
            event.files.push((
                format!("recipe/machine_probe:{name}"),
                format!(r#"{{"type":"machine_probe:{serializer}"}}"#).into_bytes(),
            ));
        }
        event.files.push((
            "advancement/machine_probe:pickup".into(),
            br#"{"criteria":{"d":{"trigger":"minecraft:inventory_changed","conditions":{"items":[{"items":"minecraft:diamond"}]}}},
                "rewards":{"recipes":["machine_probe:plain","machine_probe:hidden"]}}"#
                .to_vec(),
        ));
    }
    fn player_recipe_discovered(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PlayerRecipeDiscoveredEvent<'_>,
    ) -> mod_api::Flow {
        self.0.lock().unwrap().push(event.recipe.to_owned());
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn special_mod_machine_recipe_is_skipped_by_recipe_command_and_pickup_awards() {
    let discovered = Arc::new(Mutex::new(Vec::new()));
    let entry = mod_api::ModEntry::new("machine_probe", Box::new(MachineProbe(discovered.clone())));
    let mods: mod_api::Mods = vec![entry].into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let scratch = tempfile::tempdir().unwrap();
                game.server.session.install_fixture_root(scratch.path());
                game.reload_datapacks(lp, false, &[]).unwrap();
                sunrise_gameplay::game::native_guest_turn_tests::open_fixture_hub(game, lp);
                sunrise_gameplay::game::native_guest_turn_tests::add_fixture_guest(game, 12);
                sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                    game,
                    lp,
                    sunrise_core::position::ChunkPos::new(0, 0),
                );
                sunrise_gameplay::game::native_guest_turn_tests::admit_fixture_guests(game, lp, &[12]);
                let knows = |game: &mut sunrise_gameplay::game::ServerGame<'_>, id: &str| {
                    let host = game.server.lan.as_ref().unwrap();
                    let record = game.server.players.by_conn_mut(host, 12).unwrap();
                    record.server.data.recipe_book.knows(id)
                };
                let (plain, hidden) = ("machine_probe:plain", "machine_probe:hidden");
                // Picking up the item completes the advancement that rewards both recipes.
                game.as_player(lp, 12, |game, lp| {
                    lp.common.pl.inventory[0] =
                        Some(sunrise_items::items::ItemStack::new("minecraft:diamond", 1));
                    game.tick_advancements(lp);
                })
                .unwrap();
                assert!(knows(game, plain));
                assert!(!knows(game, hidden));
                let found = discovered.lock().unwrap().clone();
                assert!(found.iter().any(|id| id == plain));
                assert!(!found.iter().any(|id| id == hidden));
                for verb in ["give", "take"] {
                    let line = format!("recipe {verb} @a {hidden}");
                    let result = game.native_run_command_with_output(lp, &line);
                    assert!(!result.success, "{result:?}");
                    assert_eq!(result.feedback, [format!("Unknown recipe: {hidden}")]);
                }
                let take = format!("recipe take @a {plain}");
                assert!(game.native_run_command_with_output(lp, &take).success);
                assert!(!knows(game, plain));
                game.native_run_command_with_output(lp, "recipe give @a *");
                assert!(knows(game, plain));
                assert!(!knows(game, hidden));
                assert!(!discovered.lock().unwrap().iter().any(|id| id == hidden));
            });
        });
    });
}
