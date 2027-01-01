use std::{collections::HashSet, ops::ControlFlow, sync::Arc};
use sunrise_core::{
    geometry::{Direction, Vec3},
    nbt::Tag,
    position::ChunkPos,
    random::RandomSource,
};
use sunrise_gameplay::game::{ServerGame, server_side::ServerTurn};
use sunrise_gameplay_common::game::{
    Options, Progress, chat_common::ChatCommonGameExt1, commands_common::Target,
    execution_role::ExecutionRole,
};
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::projectiles::{Projectile, ProjectileKind};
use sunrise_sim::store::key::EntityKey;

fn with_arrow_game(test: impl FnOnce(&mut ServerGame<'_>)) {
    mod_platform::__private::test_platform::install();
    let home = std::env::var_os("SUNRISE_HOME").expect("SUNRISE_HOME");
    std::fs::create_dir_all(&home).unwrap();
    let mod_home = tempfile::tempdir_in(&home).unwrap();
    let mod_root = mod_home.path().join("ruby");
    std::fs::create_dir_all(mod_root.join("data/ruby/sunrise/item")).unwrap();
    std::fs::create_dir_all(mod_root.join("data/ruby/sunrise/entity_type")).unwrap();
    std::fs::write(
        mod_root.join("sunrise-mod.toml"),
        "id = \"ruby\"\nname = \"Ruby\"\nversion = \"1.0.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n",
    )
    .unwrap();
    std::fs::write(
        mod_root.join("data/ruby/sunrise/item/shaft.json"),
        r#"{"template":"minecraft:stick"}"#,
    )
    .unwrap();
    std::fs::write(
        mod_root.join("data/ruby/sunrise/entity_type/dart.json"),
        r#"{"template":"minecraft:arrow","item":"ruby:shaft","base_damage":3.5}"#,
    )
    .unwrap();
    let mut sources = sunrise_gameplay_common::game::mods::ModsState {
        dev: vec![mod_root],
        ..Default::default()
    };
    sources.select(mod_home.path(), &Default::default());
    let base = crate::prepared_test_root::prepared_root(&[]);
    let content_root = sunrise_gameplay_common::game::mods::content_root(&base, &sources).unwrap();
    assert!(sunrise_sim::lan::track::templates().contains(&("ruby:dart", "minecraft:arrow")));
    assert!(sunrise_sim::projectiles::is_declared_arrow_id("ruby:dart"));
    let root = content_root.prepared().to_owned();
    let settings = crate::settings::Settings::default();
    let loaded = crate::game::load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let game_dir = tempfile::tempdir_in(&home).unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.game_dir = Some(game_dir.path().to_owned());
    options.execution_role = ExecutionRole::IntegratedServer;
    let mut game = ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        let world = game.server.session.fixture_root_path();
        sunrise_gameplay::game::game_tests::tests::stage_fixture_world_tables(
            game,
            lp,
            ExecutionRole::IntegratedServer,
            &root,
            &world,
        );
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command(lp, "difficulty normal"));
        assert!(game.run_command(lp, "forceload add 0 0"));
        for (x, z) in [(0, 1), (1, 0), (1, 1)] {
            lp.common
                .lv
                .world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(x, z))
                .unwrap();
        }
        game.hold_console_body(
            lp,
            Box::new(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5))),
        );
        lp.common.pl.creative = true;
        assert!(game.run_command(lp, "fill 0 199 0 31 199 31 stone"));
        assert!(game.run_command(
            lp,
            "summon pig 13.5 200 2.5 {UUID:[I;114,0,0,99],NoAI:1b,NoGravity:1b}"
        ));
        lp.common.lv.world.random.get_mut().set_seed(114);
    });
    test(&mut game);
    drop((content_root, mod_home));
}

fn with_darts(test: &str, body: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn)) {
    sunrise_gameplay_common::game::in_own_process(
        &format!("cut_layout::game::creatures::mod_arrow_tests::{test}"),
        || {
            with_arrow_game(|game| {
                game.with_turn(body);
            });
        },
    );
}

fn entity(lp: &ServerTurn, uuid: [i32; 4]) -> EntityKey {
    lp.common
        .lv
        .store
        .by_uuid(sunrise_sim::lan::playerdata::ints_uuid(uuid))
        .and_then(|occupant| occupant.entity_key())
        .unwrap()
}

fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(
        values
            .into_iter()
            .map(|v| Tag::Double(v.to_bits()))
            .collect(),
    )
}

fn dart(position: [f64; 3], velocity: [f64; 3], uuid: [i32; 4], extra: [(&str, Tag); 1]) -> Tag {
    Tag::compound(
        [
            ("id", Tag::String("ruby:dart".into())),
            ("Pos", doubles(position)),
            ("Motion", doubles(velocity)),
            ("UUID", Tag::IntArray(uuid.to_vec())),
            ("NoGravity", Tag::Byte(1)),
        ]
        .into_iter()
        .chain(extra),
    )
}

#[test]
#[ignore = "daily"]
fn each_loaded_mod_arrow_keeps_its_own_compound_by_its_entity_id() {
    with_darts(
        "each_loaded_mod_arrow_keeps_its_own_compound_by_its_entity_id",
        |game, lp| {
            let data = |n| Tag::compound([("which", Tag::Byte(n))]);
            let keys = HashSet::from([(0, 0)]);
            let record = |n, velocity| {
                dart(
                    [6.5, 201.5, 2.5],
                    [velocity, 0.0, 0.0],
                    [114, 0, 0, n],
                    [("data", data(n as i8))],
                )
            };
            lp.common
                .lv
                .world
                .queue_entity_nbt((0, 0), vec![record(1, 0.5), record(2, 0.0)]);
            game.spawn_loaded_entities(lp);
            let darts = [1, 2].map(|n| (entity(lp, [114, 0, 0, n]), data(n as i8)));
            let check = |game: &mut ServerGame<'_>, lp: &mut ServerTurn| {
                for (key, expected) in &darts {
                    let id = lp.common.lv.store.base(*key).unwrap().id.get();
                    let (_, saved) = game.save_projectile(lp, *key, &keys).unwrap();
                    assert_eq!(saved.get("id"), Some(&Tag::String("ruby:dart".into())));
                    assert_eq!(saved.get("data"), Some(expected));
                    let command = game
                        .entity_nbt_in_level(lp, Target::Projectile(id))
                        .unwrap();
                    assert_eq!(command.get("data"), Some(expected));
                }
            };
            check(game, lp);
            game.tick_projectiles(lp).unwrap();
            assert!(lp.common.lv.store.base(darts[0].0).unwrap().position().x > 6.5);
            check(game, lp);
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_mod_arrow_ticks_through_ordered_tick_and_saves_in_chunk_snapshot() {
    with_darts(
        "a_mod_arrow_ticks_through_ordered_tick_and_saves_in_chunk_snapshot",
        |game, lp| {
            let uuid = [114, 0, 0, 30];
            let data = Tag::compound([("which", Tag::Byte(7))]);
            let record = dart(
                [6.5, 201.5, 2.5],
                [0.5, 0.0, 0.0],
                uuid,
                [("data", data.clone())],
            );
            lp.common.lv.world.queue_entity_nbt((0, 0), vec![record]);
            game.spawn_loaded_entities(lp);
            let key = entity(lp, uuid);
            let start_x = lp.common.lv.store.base(key).unwrap().position().x;
            game.tick_entities_walk(lp, true).unwrap();
            assert!(lp.common.lv.store.base(key).unwrap().position().x > start_x);
            let keys = HashSet::from([(0, 0)]);
            let (chunks, _) = game.snapshot_entity_chunks(
                lp,
                &keys,
                sunrise_gameplay::game::persist::EntitySnapshot::Save,
            );
            let saved = chunks
                .iter()
                .find(|(chunk, _)| *chunk == (0, 0))
                .and_then(|(_, tags)| {
                    tags.iter()
                        .find(|tag| tag.get("id") == Some(&Tag::String("ruby:dart".into())))
                })
                .expect("saved chunk (0, 0) contains ruby:dart");
            assert_eq!(saved.get("data"), Some(&data));
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_mod_arrow_carrying_a_spectral_arrow_item_hits_without_glowing() {
    with_darts(
        "a_mod_arrow_carrying_a_spectral_arrow_item_hits_without_glowing",
        |game, lp| {
            let uuid = [114, 0, 0, 10];
            let item = Tag::compound([
                ("id", Tag::String("minecraft:spectral_arrow".into())),
                ("count", Tag::Int(1)),
            ]);
            let tag = dart([11.5, 200.5, 2.5], [2.0, 0.0, 0.0], uuid, [("item", item)]);
            lp.common.lv.world.queue_entity_nbt((0, 0), vec![tag]);
            game.spawn_loaded_entities(lp);
            let arrow = lp
                .common
                .lv
                .bodies
                .projectiles
                .get(entity(lp, uuid))
                .unwrap();
            assert_eq!(
                &*arrow.arrow.as_ref().unwrap().pickup_item.item,
                "minecraft:spectral_arrow"
            );
            game.tick_projectiles(lp).unwrap();
            let pig_key = entity(lp, [114, 0, 0, 99]);
            let pig = lp.common.lv.bodies.mobs.get(pig_key).unwrap();
            assert_eq!(
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, pig_key)
                    .unwrap()
                    .health(),
                3.0
            );
            assert!(!pig.is_currently_glowing());
        },
    );
}

fn dart_key() -> mod_api::EntityTypeKey {
    mod_api::__private::resolved_entity_type_key("ruby:dart").unwrap()
}

/// Every projectile in the level with the entity type its base carries.
fn projectiles(lp: &ServerTurn) -> Vec<(mod_api::EntityTypeKey, &Projectile)> {
    lp.common
        .lv
        .bodies
        .projectiles
        .iter()
        .map(|(key, p)| (lp.common.lv.store.base(key).unwrap().kind, p))
        .collect()
}

/// `count` projectiles, each a `ruby:dart` by its base, its own type and its content damage.
fn assert_darts(lp: &ServerTurn, count: usize) {
    let shots = projectiles(lp);
    assert_eq!(shots.len(), count);
    for (base_kind, p) in shots {
        assert_eq!(base_kind, dart_key());
        assert_eq!((p.entity_type(), p.type_key()), ("ruby:dart", dart_key()));
        assert!(matches!(
            p.kind,
            ProjectileKind::Arrow {
                base_damage: 3.5,
                ..
            }
        ));
    }
}

/// A data pack that lists the mod's ammo in `#minecraft:arrows`, as a bow only draws what the tag lists.
fn list_the_shaft_as_an_arrow(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> tempfile::TempDir {
    let dir = tempfile::tempdir_in(game.options.game_dir.as_deref().expect("game_dir")).unwrap();
    let tags = dir.path().join("datapacks/arrows/data/minecraft/tags/item");
    std::fs::create_dir_all(&tags).unwrap();
    std::fs::write(
        dir.path().join("datapacks/arrows/pack.mcmeta"),
        r#"{"pack":{"description":"fixture"}}"#,
    )
    .unwrap();
    std::fs::write(tags.join("arrows.json"), r#"{"values":["ruby:shaft"]}"#).unwrap();
    std::fs::write(
        dir.path().join("datapacks.json"),
        r#"{"enabled":["file/arrows"],"disabled":[]}"#,
    )
    .unwrap();
    game.server.session.install_fixture_root(dir.path());
    let stack = game.reload_datapacks(lp, false, &[]).unwrap();
    let root = game.options.resources.clone();
    game.server.world_tables.0 = game
        .stage_world_tables(lp, &stack, false, &root)
        .unwrap()
        .tables;
    dir
}

#[test]
#[ignore = "daily"]
fn a_player_bow_volley_shoots_content_arrows_with_the_content_damage() {
    with_darts(
        "a_player_bow_volley_shoots_content_arrows_with_the_content_damage",
        |game, lp| {
            let _pack = list_the_shaft_as_an_arrow(game, lp);
            lp.common.pl.creative = false;
            game.previous_position = lp.common.pl.player.as_ref().expect("a player").position;
            let mut bow = ItemStack::new("minecraft:bow", 1);
            bow.enchant("minecraft:multishot", 1);
            *game.held_mut(&mut lp.common) = Some(bow.clone());
            lp.common.pl.inventory[9] = Some(ItemStack::new("ruby:shaft", 4));
            game.release_bow(lp, &bow, 20);
            assert_darts(lp, 3);
            assert_eq!(lp.common.pl.inventory[9].as_ref().map(|s| s.count), Some(3));
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_player_crossbow_shoots_content_arrows_with_the_content_damage() {
    with_darts(
        "a_player_crossbow_shoots_content_arrows_with_the_content_damage",
        |game, lp| {
            game.previous_position = lp.common.pl.player.as_ref().expect("a player").position;
            let mut crossbow = ItemStack::new("minecraft:crossbow", 1);
            crossbow.data_mut().charged = vec![ItemStack::new("ruby:shaft", 1); 2];
            *game.held_mut(&mut lp.common) = Some(crossbow);
            game.shoot_crossbow(lp);
            assert_darts(lp, 2);
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_dispenser_shoots_a_content_arrow_as_the_content_arrow() {
    with_darts(
        "a_dispenser_shoots_a_content_arrow_as_the_content_arrow",
        |game, lp| {
            assert!(matches!(
                game.dispense_item(
                    lp,
                    (5, 201, 5),
                    Direction::East,
                    ItemStack::new("ruby:shaft", 1),
                )
                .unwrap(),
                ControlFlow::Continue(None)
            ));
            assert_darts(lp, 1);
        },
    );
}

#[test]
#[ignore = "daily"]
fn data_and_the_type_selector_see_a_content_arrow_as_its_own_type() {
    with_darts(
        "data_and_the_type_selector_see_a_content_arrow_as_its_own_type",
        |game, lp| {
            let uuid = [114, 0, 0, 20];
            let tag = dart(
                [6.5, 201.5, 2.5],
                [0.0; 3],
                uuid,
                [("damage", Tag::Double(1.5f64.to_bits()))],
            );
            lp.common.lv.world.queue_entity_nbt((0, 0), vec![tag]);
            game.spawn_loaded_entities(lp);
            let key = entity(lp, uuid);
            assert!(game.run_command(
                lp,
                "data merge entity 00000072-0000-0000-0000-000000000014 {damage:9.0d}"
            ));
            let arrow = lp.common.lv.bodies.projectiles.get(key).unwrap();
            assert_eq!(
                (arrow.entity_type(), arrow.type_key()),
                ("ruby:dart", dart_key())
            );
            assert!(matches!(
                arrow.kind,
                ProjectileKind::Arrow {
                    base_damage: 9.0,
                    ..
                }
            ));
            assert_eq!(lp.common.lv.store.base(key).unwrap().kind, dart_key());
            assert!(game.run_command(lp, "execute if entity @e[type=ruby:dart]"));
            assert!(!game.run_command(lp, "execute if entity @e[type=minecraft:arrow]"));
        },
    );
}
