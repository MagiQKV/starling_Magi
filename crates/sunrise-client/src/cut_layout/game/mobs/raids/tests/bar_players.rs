//! The raid bar's viewers are `ServerBossEvent.players`, which
//! `Raid.updatePlayers` refreshes on the 20-tick beats: walking out of the
//! raid keeps the red bar until the next beat.
use mod_api::EntityId;
use std::sync::Arc;
use sunrise_core::{geometry::Vec3, position::ChunkPos};
use sunrise_level::chunk::Chunk;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

fn raid_bars(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> usize {
    game.raid_bars_at(lp, sunrise_sim::lan::playerdata::ints_uuid([0, 0, 0, 1]))
        .len()
}

#[test]
#[ignore = "daily"]
fn the_raid_bar_keeps_a_viewer_until_the_next_twenty_tick_beat() {
    let mut resources = None;
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.server.session.install_fixture_root(
            std::path::PathBuf::from(std::env::var_os("SUNRISE_HOME").unwrap())
                .join("raid-bar-world"),
        );
        for x in -5..5 {
            for z in -5..5 {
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
        }
        let registry = game.pack.assets.registry;
        // A village: a claimed bed, which `raid_center` turns into the raid's.
        let foot = registry.default_state("minecraft:white_bed").unwrap();
        let mut head_state = registry.state(foot).unwrap().clone();
        head_state.properties.insert("part".into(), "head".into());
        let head = registry.id(&head_state).unwrap();
        lp.common.lv.world.set(2, 200, 2, foot).unwrap();
        lp.common.lv.world.set(2, 200, 1, head).unwrap();
        let kind = game
            .res
            .mob_types()
            .get("minecraft:villager")
            .unwrap()
            .clone();
        let mut villager = sunrise_sim::mobs::Mob::new(kind, 0.0);
        villager.extra.bed = Some([2, 200, 1]);
        let mut synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&villager, None);
        synced.set_no_ai(true);
        let base = EntityBase::new(
            EntityId::new(162).unwrap(),
            villager.kind.type_key,
            [0, 0, 0, 162],
            Vec3::new(3.5, 200.0, 2.5),
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob_with_synced(lp, base, ColdBase::new(), villager, &synced);
        // The local player, at the raid's centre.
        let ints = [0, 0, 0, 1];
        game.level.player_uuid = Some(ints);
        lp.common
            .pl
            .player
            .set_live(sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                Vec3::new(8.5, 200.0, 8.5),
            ));
        assert!(game.raid_command_create(lp, [8, 200, 8], 1));
        // The first tick is a beat (the countdown is 300 ticks): the player joins.
        game.tick_raids(lp);
        game.publish_boss_bars(lp);
        assert_eq!(raid_bars(&*game, lp), 1, "the player stands in the raid");
        // Walking out of `getRaidAt` (96 blocks) must not drop the bar before the
        // next beat: ticks 2 to 19 are not beats.
        lp.common.pl.player.as_mut().unwrap().position = Vec3::new(200.5, 200.0, 8.5);
        for tick in 2..20 {
            game.tick_raids(lp);
            game.publish_boss_bars(lp);
            assert_eq!(
                raid_bars(&*game, lp),
                1,
                "the bar is still shown at tick {tick}"
            );
        }
        // Tick 20 is (`ticksActive % 20 == 0`): the bar goes.
        game.tick_raids(lp);
        game.publish_boss_bars(lp);
        assert_eq!(raid_bars(&*game, lp), 0);
        // Walking back in waits for a beat too: tick 21 is the countdown's
        // (cooldown 280), ticks 22 to 39 are not.
        game.tick_raids(lp);
        game.publish_boss_bars(lp);
        lp.common.pl.player.as_mut().unwrap().position = Vec3::new(8.5, 200.0, 8.5);
        for tick in 22..40 {
            game.tick_raids(lp);
            game.publish_boss_bars(lp);
            assert_eq!(raid_bars(&*game, lp), 0, "the bar waits at tick {tick}");
        }
        // Tick 40 is (`ticksActive % 20 == 0`): the player is back in the raid.
        game.tick_raids(lp);
        game.publish_boss_bars(lp);
        assert_eq!(
            raid_bars(&*game, lp),
            1,
            "the player stands in the raid again"
        );
        // Dying leaves the set on a beat as well (`validPlayer`'s `isAlive`): tick
        // 41 is the countdown's (cooldown 260), ticks 42 to 59 are not.
        game.tick_raids(lp);
        game.publish_boss_bars(lp);
        lp.common
            .pl
            .player
            .as_mut()
            .unwrap()
            .set_health(0.0, false)
            .unwrap();
        for tick in 42..60 {
            game.tick_raids(lp);
            game.publish_boss_bars(lp);
            assert_eq!(
                raid_bars(&*game, lp),
                1,
                "the bar outlives death at tick {tick}"
            );
        }
        // Tick 60 is (`ticksActive % 20 == 0`): the dead player leaves the bar.
        game.tick_raids(lp);
        game.publish_boss_bars(lp);
        assert_eq!(raid_bars(&*game, lp), 0);
    });
}
