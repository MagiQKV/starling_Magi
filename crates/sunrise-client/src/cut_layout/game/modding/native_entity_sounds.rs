#![cfg(test)]

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_resident_game;
    use mod_api::{EntityId, EntityRef, Incarnation, SoundSource, WorldEpoch};
    use sunrise_command::args::GameMode;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::server_side::dispense_fixture;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::motion::PlayerMotion;
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
    use sunrise_sim::store::cold::ColdBase;
    use sunrise_sim::store::key::EntityKey;

    /// The live entity `id` names in this level.
    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
    }

    fn spawn(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
    ) -> EntityRef {
        let kind = game.res.mob_types().get(kind).unwrap().clone();
        let mob = Mob::new(kind, 0.0);
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::new(1.5, 64.0, 2.5),
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
        game.entity(lp, id).unwrap()
    }

    fn acting_player(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) {
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
        sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(game, lp, 7, 7);
    }

    #[test]
    #[ignore = "daily"]
    fn sound_sources_follow_the_entity_class() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let cow = spawn(game, lp, 10, "minecraft:cow");
                let zombie = spawn(game, lp, 11, "minecraft:zombie");
                let ghast = spawn(game, lp, 12, "minecraft:ghast");
                let slime = spawn(game, lp, 13, "minecraft:slime");
                let sulfur = spawn(game, lp, 14, "minecraft:sulfur_cube");
                let bunny = spawn(game, lp, 15, "minecraft:rabbit");
                let source = |game: &sunrise_gameplay::game::ServerGame<'_>,
                              lp: &sunrise_gameplay::game::server_side::ServerTurn,
                              e| { game.entity_sound_source(lp, e) };
                assert_eq!(source(game, lp, cow), Some(SoundSource::Neutral));
                assert_eq!(source(game, lp, zombie), Some(SoundSource::Hostile));
                assert_eq!(source(game, lp, ghast), Some(SoundSource::Hostile));
                assert_eq!(source(game, lp, slime), Some(SoundSource::Hostile));
                assert_eq!(source(game, lp, sulfur), Some(SoundSource::Neutral));
                assert_eq!(source(game, lp, bunny), Some(SoundSource::Neutral));
                let bunny_key = entity_key(lp, 15).unwrap();
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(bunny_key)
                    .unwrap()
                    .extra
                    .variant = sunrise_sim::mobs::rabbit::EVIL;
                assert_eq!(source(game, lp, bunny), Some(SoundSource::Hostile));
                acting_player(game, lp);
                let player = game.entity(lp, 7).unwrap();
                assert_eq!(source(game, lp, player), Some(SoundSource::Players));
                let stale = EntityRef::new(
                    WorldEpoch::new(cow.epoch().get() + 1),
                    EntityId::new(10).unwrap(),
                    Incarnation::ENTITY,
                );
                assert_eq!(source(game, lp, stale), None);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn play_sound_queues_at_the_entity_in_its_source() {
        super::super::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let cow = spawn(game, lp, 10, "minecraft:cow");
                assert!(game.entity_play_sound(lp, cow, "minecraft:entity.cow.ambient", 0.5, 1.5));
                let sound = &game.server.pending_native_sounds[0];
                assert_eq!(sound.sound, "minecraft:entity.cow.ambient");
                assert_eq!(sound.at, [1.5, 64.0, 2.5]);
                assert_eq!(sound.source as usize, SoundSource::Neutral.index());
                assert_eq!((sound.volume, sound.pitch, sound.except), (0.5, 1.5, None));
                // A silent mob plays nothing; a malformed event key is refused.
                let cow_key = entity_key(lp, 10).unwrap();
                game.with_mob_synced(lp, cow_key, |w| w.set_silent(true));
                assert!(!game.entity_play_sound(lp, cow, "minecraft:entity.cow.ambient", 1.0, 1.0));
                game.with_mob_synced(lp, cow_key, |w| w.set_silent(false));
                assert!(!game.entity_play_sound(lp, cow, "invalid key", 1.0, 1.0));
                assert_eq!(game.server.pending_native_sounds.len(), 1);
                // A player doesn't hear their own sound, silent or not.
                game.as_player(lp, 12, |game, lp| {
                    let player = game.entity(lp, 12).unwrap();
                    assert!(game.entity_play_sound(
                        lp,
                        player,
                        "minecraft:entity.player.burp",
                        1.0,
                        1.0
                    ));
                    let sound = &game.server.pending_native_sounds[1];
                    assert_eq!(sound.source as usize, SoundSource::Players.index());
                    assert_eq!(sound.except, Some(12));
                })
                .expect("the sound's real guest turn runs");
                let stale = EntityRef::new(
                    WorldEpoch::new(cow.epoch().get() + 1),
                    EntityId::new(10).unwrap(),
                    Incarnation::ENTITY,
                );
                assert!(!game.entity_play_sound(
                    lp,
                    stale,
                    "minecraft:entity.cow.ambient",
                    1.0,
                    1.0
                ));
                assert_eq!(game.server.pending_native_sounds.len(), 2);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn game_and_entity_events_come_from_the_entity() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let cow = spawn(game, lp, 10, "minecraft:cow");
                dispense_fixture::start_recording();
                assert!(game.entity_game_event(lp, cow, "minecraft:step"));
                assert!(!game.entity_game_event(lp, cow, "minecraft:no_such_event"));
                assert_eq!(
                    dispense_fixture::stop_recording(),
                    ["G 1,64,2 minecraft:step"]
                );
                game.start_audio_capture();
                assert!(game.entity_broadcast_event(lp, cow, 3));
                assert_eq!(lp.lv.lan_queues.entity_events, [(10, 3)]);
                let stale = EntityRef::new(
                    WorldEpoch::new(cow.epoch().get() + 1),
                    EntityId::new(10).unwrap(),
                    Incarnation::ENTITY,
                );
                assert!(!game.entity_broadcast_event(lp, stale, 3));
                assert!(!game.entity_game_event(lp, stale, "minecraft:step"));
                assert_eq!(lp.lv.lan_queues.entity_events.len(), 1);
                game.stop_audio_capture();
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn only_a_spectator_player_is_a_spectator() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let cow = spawn(game, lp, 10, "minecraft:cow");
                assert_eq!(game.entity_spectator(lp, cow), Some(false));
                acting_player(game, lp);
                let player = game.entity(lp, 7).unwrap();
                assert_eq!(game.entity_spectator(lp, player), Some(false));
                lp.common.pl.mode = GameMode::Spectator;
                assert_eq!(game.entity_spectator(lp, player), Some(true));
                assert_eq!(game.entity_spectator(lp, cow), Some(false));
            });
        });
    }
}
