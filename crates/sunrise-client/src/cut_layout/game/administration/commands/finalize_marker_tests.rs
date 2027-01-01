//! The `sunrise:finalize` marker is worldgen's request for a deferred
//! `Mob.finalizeSpawn(STRUCTURE)` on a structure mob it could not finish, not a
//! player's to set: `/summon` with an NBT argument and `/data`'s loader
//! (`SummonCommand.createEntity` passes `finalize = false`; `Entity.load` reads
//! only the fields it knows) never honour it, while a mob the level loads from
//! its chunk still does.
use std::{collections::HashSet, sync::Arc};
use sunrise_core::nbt::Tag;
use sunrise_level::chunk::Chunk;
use sunrise_sim::store::occupant::ServerOccupant;
use sunrise_sim::{
    entity_nbt,
    mobs::{
        Mob, Species,
        finalize::{self, Attr},
    },
};
use {
    crate::game::load_resources, crate::settings::Settings, sunrise_gameplay_common::game::Options,
    sunrise_gameplay_common::game::Progress, sunrise_gameplay_common::game::execution_role,
};

fn with_game(f: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        assert!(game.run_command(lp, "forceload add 0 0"));
        // Normal: a hostile mob cannot be summoned in peaceful.
        assert!(game.run_command(lp, "difficulty normal"));
    });
    f(&mut game);
}

/// The zombie standing at `x` in the loaded chunk.
fn zombie(lp: &sunrise_gameplay::game::server_side::ServerTurn, x: f64) -> &Mob {
    lp.common
        .lv
        .bodies
        .mobs
        .iter()
        .find(|(key, m)| {
            m.species() == Species::Zombie
                && lp
                    .common
                    .lv
                    .store
                    .base(*key)
                    .is_some_and(|b| b.position().x == x)
        })
        .map(|(_, m)| m)
        .unwrap_or_else(|| panic!("no zombie at x={x}"))
}

/// `Mob.finalizeSpawn` ran: only `Mob.finalizeSpawn` -> `MobSpawn` adds this
/// modifier, and a compound built by `Entity.load` never carries it.
fn finalized(m: &Mob) -> bool {
    finalize::modifier_amount(m, Attr::FollowRange, "minecraft:random_spawn_bonus").is_some()
}

/// The compound `game` would save for the entity with `uuid`.
fn saved_tag(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    uuid: [i32; 4],
) -> Tag {
    game.entity_chunks(lp, &HashSet::from([(0, 0)]), false)
        .iter()
        .flat_map(|(_, tags)| tags)
        .find(|t| entity_nbt::uuid(t) == Some(uuid))
        .unwrap_or_else(|| panic!("no saved entity with UUID {uuid:?}"))
        .clone()
}

#[test]
#[ignore = "daily"]
fn a_summoned_mob_ignores_a_typed_finalize_marker() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            assert!(
                game.run_command(
                    lp,
                    "summon minecraft:zombie 4.5 200 4.5 \
                 {UUID:[I;77,0,0,1],\"sunrise:finalize\":1b,Health:1f,NoAI:1b,NoGravity:1b,\
                 PersistenceRequired:1b,\
                 Passengers:[{id:\"minecraft:zombie\",\"sunrise:finalize\":1b,\
                 Pos:[4.5d,200d,4.5d]}]}"
                ),
                "the summon was refused"
            );
            assert!(
                !finalized(zombie(lp, 4.5)),
                "a typed sunrise:finalize ran Mob.finalizeSpawn on a summoned mob"
            );
            let passenger = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .find(|(key, _)| {
                    lp.common
                        .lv
                        .store
                        .riding()
                        .vehicle_of(ServerOccupant::Entity(*key))
                        .is_some()
                })
                .map(|(_, m)| m)
                .expect("the passenger did not ride");
            assert!(
                !finalized(passenger),
                "a typed sunrise:finalize ran Mob.finalizeSpawn on a passenger"
            );
            // Kept nowhere: a marker saved with the mob would be honoured by the
            // next load of its chunk.
            assert!(
                saved_tag(game, lp, [77, 0, 0, 1])
                    .get("sunrise:finalize")
                    .is_none(),
                "a typed sunrise:finalize reached the save"
            );

            // A chunk's own mob still honours the marker: worldgen leaves it there
            // when it could not finalize the structure's mob itself.
            let queued = Tag::compound([
                ("id", Tag::String("minecraft:zombie".into())),
                (
                    "Pos",
                    Tag::List(
                        [8.5f64, 200.0, 4.5]
                            .map(|v| Tag::Double(v.to_bits()))
                            .to_vec(),
                    ),
                ),
                ("UUID", Tag::IntArray(vec![78, 0, 0, 1])),
                ("sunrise:finalize", Tag::Byte(1)),
                ("PersistenceRequired", Tag::Byte(1)),
            ]);
            lp.common.lv.world.queue_entity_nbt((0, 0), vec![queued]);
            game.spawn_loaded_entities(lp);
            assert!(
                finalized(zombie(lp, 8.5)),
                "a loaded structure mob lost its deferred Mob.finalizeSpawn"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_data_merged_finalize_marker_is_not_honoured() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            assert!(
                game.run_command(
                    lp,
                    "summon minecraft:zombie 4.5 200 4.5 {UUID:[I;79,0,0,1],NoAI:1b,NoGravity:1b,\
                 PersistenceRequired:1b}"
                ),
                "the summon was refused"
            );
            // `/data merge entity` loads the compound back into the mob
            // (`EntityDataAccessor.setData`), and `Entity.load` keeps only the
            // fields it reads: vanilla drops the key there, and Sunrise must not
            // keep it for the next chunk load to honour.
            assert!(
                game.run_command(
                    lp,
                    "data merge entity 0000004f-0000-0000-0000-000000000001 \
                 {\"sunrise:finalize\":1b}"
                ),
                "the merge was refused"
            );
            // What the chunk writes must not arm the next load.
            let written: Vec<Tag> = game
                .entity_chunks(lp, &HashSet::from([(0, 0)]), true)
                .into_iter()
                .flat_map(|(_, tags)| tags)
                .collect();
            let saved = written
                .iter()
                .find(|t| entity_nbt::uuid(t) == Some([79, 0, 0, 1]))
                .expect("the chunk wrote no zombie");
            assert!(
                saved.get("sunrise:finalize").is_none(),
                "a data-merged sunrise:finalize reached the save"
            );
            // Loaded again, it is the mob vanilla would build.
            lp.common.lv.world.queue_entity_nbt((0, 0), written);
            game.spawn_loaded_entities(lp);
            assert!(
                !finalized(zombie(lp, 4.5)),
                "a data-merged sunrise:finalize ran Mob.finalizeSpawn on the next load"
            );
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
