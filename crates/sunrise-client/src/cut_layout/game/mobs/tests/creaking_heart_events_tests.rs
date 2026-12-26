//! `CreakingHeartBlockEntity`: the creaking a heart spawns posts
//! `ENTITY_PLACE` and entity event 60 (the poof cloud) at its position
//! (`spawnProtector`), each resin clump the hurt heart spreads posts
//! `BLOCK_PLACE` from the heart's own state (`creakingHurt`), and shearing a
//! copper golem posts `SHEAR` at the golem from the player
//! (`CopperGolem.mobInteract`).
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::{Species, Who};
use sunrise_sim::motion::PlayerMotion;

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    let game = fixture.game_mut();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 200.0, 4.5)));
    game.build_registries();
    game.set_allow_commands(true);
    for x in -1..=1 {
        for z in -1..=1 {
            game.world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(x, z))
                .unwrap();
        }
    }
    for command in [
        "difficulty easy",
        "forceload add -16 -16 16 16",
        // A floor under the whole spawn search of a heart at y 202, and night
        // for `CREAKING_ACTIVE`.
        "fill -16 199 -16 16 199 16 stone",
        "time set 13000",
        "tick freeze",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    fixture
}

/// The game events posted while `f` runs, as `(event, position, source)`.
fn posted(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    f: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) -> Vec<(&'static str, [f64; 3], Option<Who>)> {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|e| *e.borrow_mut() = Some(Vec::new()));
    f(game);
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|e| e.borrow_mut().take().unwrap_or_default())
}

/// A heart between pale oak logs, its ticker run until it spawns its creaking.
fn heart_with_a_creaking(game: &mut sunrise_gameplay::game::ServerGame<'_>) -> (u32, [f64; 3]) {
    for command in [
        "setblock 0 201 0 minecraft:pale_oak_log[axis=y]",
        // The state a neighbour update leaves it in at night (awake), not the
        // default the block is placed as (uprooted, which never ticks).
        "setblock 0 202 0 minecraft:creaking_heart[axis=y,creaking_heart_state=awake]",
        "setblock 0 203 0 minecraft:pale_oak_log[axis=y]",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    for _ in 0..300 {
        game.tick_creaking_heart((0, 202, 0)).unwrap();
        if let Some(m) = game
            .entities
            .mobs
            .iter()
            .find(|m| m.species() == Species::Creaking)
        {
            return (
                m.core.id,
                [m.core.position.x, m.core.position.y, m.core.position.z],
            );
        }
    }
    panic!(
        "the heart spawned no creaking: {:?}",
        game.entities.mobs.len()
    );
}

#[test]
#[ignore = "daily"]
fn a_heart_spawn_posts_entity_place_and_the_poof() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.start_audio_capture();
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|e| *e.borrow_mut() = Some(Vec::new()));
    let (id, at) = heart_with_a_creaking(game);
    let events = sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|e| e.borrow_mut().take().unwrap_or_default());
    let places: Vec<_> = events
        .iter()
        .filter(|(event, ..)| *event == "minecraft:entity_place")
        .collect();
    assert_eq!(
        places,
        vec![&("minecraft:entity_place", at, Some(Who::Mob(id)))],
        "the creaking's ENTITY_PLACE: {events:?}"
    );
    let poofs: Vec<_> = game
        .server
        .lan_queues
        .entity_events
        .iter()
        .filter(|(mob, event)| *mob == id as i32 && *event == 60)
        // The packet carries only the entity id and event; clients resolve
        // the poof's position from that entity, not a packet coordinate.
        .map(|&(mob, event)| {
            let entity = game
                .entities
                .mobs
                .iter()
                .find(|m| m.core.id == mob as u32)
                .unwrap();
            (
                mob,
                event,
                [
                    entity.core.position.x,
                    entity.core.position.y,
                    entity.core.position.z,
                ],
            )
        })
        .collect();
    assert_eq!(
        poofs,
        vec![(id as i32, 60, at)],
        "{:?}",
        game.server.lan_queues.entity_events
    );
}

#[test]
#[ignore = "daily"]
fn each_resin_clump_posts_block_place() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    let (id, _) = heart_with_a_creaking(game);
    let heart = game.world.block(0, 202, 0);
    assert_eq!(
        game.pack
            .assets
            .registry
            .state(heart)
            .and_then(|s| s.properties.get("creaking_heart_state").cloned()),
        Some("awake".into()),
        "night left the heart awake"
    );
    let events = posted(game, |g| g.creaking_hurt([0, 202, 0], id, true));
    let clumps: Vec<_> = events
        .iter()
        .filter(|(event, ..)| *event == "minecraft:block_place")
        .collect();
    assert!(
        (2..=3).contains(&clumps.len()),
        "one BLOCK_PLACE per clump: {events:?}"
    );
    for (_, pos, source) in &clumps {
        assert_eq!(*source, None, "Context.of(state) has no source");
        let p = [
            pos[0].floor() as i32,
            pos[1].floor() as i32,
            pos[2].floor() as i32,
        ];
        let name = &*game
            .res
            .facts()
            .get(game.world.block(p[0], p[1], p[2]))
            .name;
        assert_eq!(name, "minecraft:resin_clump", "{p:?} holds {name}");
    }
}

#[test]
#[ignore = "daily"]
fn shearing_a_copper_golem_posts_shear_at_the_golem() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    assert!(game.run_command(
        "summon minecraft:copper_golem 4.5 200 4.5 \
         {NoAI:1b,PersistenceRequired:1b,next_weather_age:-2L}"
    ));
    let index = game
        .entities
        .mobs
        .iter()
        .position(|m| m.species() == Species::CopperGolem)
        .expect("the golem");
    // OfferFlowerGoal.stop: the poppy on the antenna.
    game.receive_gift(game.entities.mobs[index].core.id, "minecraft:poppy");
    assert!(game.golem_shearable(index), "the antenna holds the poppy");
    let at = {
        let p = game.entities.mobs[index].core.position;
        [p.x, p.y, p.z]
    };
    game.common.inventory[game.common.selected] =
        Some(sunrise_client::items::ItemStack::new("minecraft:shears", 1));
    let events = posted(game, |g| {
        assert!(g.interact_copper_golem(index, "minecraft:shears"));
    });
    let shears: Vec<_> = events
        .iter()
        .filter(|(event, ..)| *event == "minecraft:shear")
        .collect();
    assert_eq!(
        shears,
        vec![&("minecraft:shear", at, Some(Who::Player))],
        "the golem's SHEAR from the player: {events:?}"
    );
    assert!(
        game.entities.mobs[index].saddle_item().is_none(),
        "the antenna is empty"
    );
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
