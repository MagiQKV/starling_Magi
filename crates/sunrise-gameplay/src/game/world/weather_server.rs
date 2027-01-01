use super::Dim;
use sunrise_level::world::{WeatherParams, World};

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn tick_level_weather(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
    ) {
        let _rng = crate::rng_count::guard_consumer(crate::rng_count::Consumer::WeatherCycle);
        let here = lp.common.lv.dim();
        let advance = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::ADVANCE_WEATHER);
        let world = if dim == here {
            &mut lp.common.lv.world
        } else if let Some(home) = self.server.levels.0.home_mut(dim) {
            &mut home.common.world
        } else {
            return;
        };
        if !world.shape.can_have_weather(dim == Dim::End) {
            return;
        }
        advance_level_weather(world, &mut self.common.level_data.weather, advance);
    }

    pub(in crate::game) fn set_weather_parameters(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        origin_dimension: &str,
        clear_ticks: i32,
        weather_ticks: i32,
        raining: bool,
        thundering: bool,
    ) -> bool {
        let mut cancel = false;
        self.native_weather_change(
            lp,
            origin_dimension,
            clear_ticks,
            weather_ticks,
            raining,
            thundering,
            &mut cancel,
        );
        if cancel {
            return false;
        }

        let weather = &mut self.common.level_data.weather;
        weather.clear_time = clear_ticks;
        weather.rain_time = weather_ticks;
        weather.thunder_time = weather_ticks;
        weather.raining = raining;
        weather.thundering = thundering;
        true
    }

    pub(in crate::game) fn tick_weather_effects(&mut self) {
        if self.common.flash > 0 {
            self.common.flash -= 1;
        }
        // The rain sounds come with the rain splashes (`tick_particles`).
    }
}

#[inline(always)]
fn advance_level_weather(world: &mut World, parameters: &mut WeatherParams, advance: bool) {
    if advance {
        parameters.tick_timers(world.random.get_mut());
    }
    world.weather.tick_levels(parameters);
}

#[cfg(test)]
mod tests {
    use super::Dim;
    use crate::game::native_entity_refs::tests::with_game;
    use std::sync::Arc;
    use sunrise_core::random::{LegacyRandom, LevelRandom};
    use sunrise_level::chunk::{Chunk, LevelShape};
    use sunrise_level::chunk_streamer::FullColumn;
    use sunrise_level::world::{Weather, WeatherParams};

    #[test]
    #[ignore = "daily"]
    fn weather_uses_the_selected_levels_rng_and_preserves_its_chunk_memo() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let nether = game.test_admit(
                    lp,
                    crate::game::server_side::admission::LevelChoice::fixture(Dim::Nether),
                );
                game.run_in_level(lp, nether, |game, lp| {
                    assert!(game.common.ui.rules.set_string("advance_weather", "true"));
                    lp.common.lv.world.shape = LevelShape::OVERWORLD;
                    game.common.level_data.weather = WeatherParams {
                        thunder_time: 1,
                        ..WeatherParams::default()
                    };
                    lp.common.lv.world.weather = Weather {
                        rain_level: (0.125, 0.25),
                        thunder_level: (0.25, 0.5),
                    };
                    *lp.common.lv.world.random.get_mut() =
                        LevelRandom::for_level(LegacyRandom::from_state(0x12345));

                    let active_column = (100, 100);
                    let parked_column = (101, 100);
                    let parked = game
                        .server
                        .levels
                        .0
                        .home_mut_of(Dim::Overworld.id())
                        .unwrap();
                    parked.common.world.weather = Weather {
                        rain_level: (0.25, 0.0),
                        thunder_level: (0.5, 1.0),
                    };
                    *parked.common.world.random.get_mut() =
                        LevelRandom::for_level(LegacyRandom::from_state(0x98765));
                    for (world, streamer, cached) in [
                        (&mut lp.common.lv.world, &lp.lv.streaming, active_column),
                        (
                            &mut parked.common.world,
                            &parked.server.streaming,
                            parked_column,
                        ),
                    ] {
                        for (x, z) in [active_column, parked_column] {
                            let mut chunk = Chunk::empty(x, z);
                            chunk.lit = true;
                            world.chunks.insert((x, z), Arc::new(chunk));
                        }
                        streamer.note_full_read(world, cached);
                        assert!(!streamer.has_unknown_tickets());
                    }

                    game.tick_level_weather(lp, Dim::Overworld);
                    assert_eq!(lp.common.lv.dim(), Dim::Nether);
                    let shared = game.common.level_data.weather;
                    assert_eq!(
                        (shared.clear_time, shared.thunder_time, shared.rain_time),
                        (0, 0, 133_756)
                    );
                    assert!(shared.thundering);
                    assert!(!shared.raining);
                    let active = lp.common.lv.world.weather;
                    let parked = game.server.levels.0.home_of(Dim::Overworld.id()).unwrap();
                    let parked_weather = parked.common.world.weather;
                    assert_eq!(active.rain_level, (0.125, 0.25));
                    assert_eq!(active.thunder_level, (0.25, 0.5));
                    assert_eq!(parked_weather.rain_level, (0.0, 0.0));
                    assert_eq!(parked_weather.thunder_level, (1.0, 1.0));
                    assert_eq!(parked.common.world.random.get().state(), 0xf133_facf_640c);
                    assert_eq!(lp.common.lv.world.random.get().state(), 0x12345);

                    game.tick_level_weather(lp, Dim::Nether);
                    let shared = game.common.level_data.weather;
                    assert_eq!((shared.thunder_time, shared.rain_time), (12_966, 133_755));
                    let active = lp.common.lv.world.weather;
                    assert_eq!(lp.common.lv.world.random.get().state(), 0xadfc_5fc8_026c);
                    assert_eq!(active.rain_level, (0.25, 0.24));
                    assert_eq!(active.thunder_level, (0.5, 0.51));
                    let parked = game
                        .server
                        .levels
                        .0
                        .home_mut_of(Dim::Overworld.id())
                        .unwrap();
                    assert_eq!(parked.common.world.random.get().state(), 0xf133_facf_640c);

                    for (world, streamer, cached, uncached) in [
                        (
                            &lp.common.lv.world,
                            &mut lp.lv.streaming,
                            active_column,
                            parked_column,
                        ),
                        (
                            &parked.common.world,
                            &mut parked.server.streaming,
                            parked_column,
                            active_column,
                        ),
                    ] {
                        assert_eq!(streamer.begin_full_column(world, cached), FullColumn::Ready);
                        assert!(!streamer.has_unknown_tickets());
                        assert_eq!(
                            streamer.begin_full_column(world, uncached),
                            FullColumn::Ready
                        );
                        assert!(streamer.has_unknown_tickets());
                    }
                })
                .unwrap();
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn parked_weather_respects_its_shape_and_fades_with_the_cycle_disabled() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let nether = game.test_admit(
                    lp,
                    crate::game::server_side::admission::LevelChoice::fixture(Dim::Nether),
                );
                game.run_in_level(lp, nether, |game, lp| {
                    assert!(game.common.ui.rules.set_string("advance_weather", "true"));
                    lp.common.lv.world.shape = LevelShape::OVERWORLD;
                    game.common.level_data.weather = WeatherParams {
                        rain_time: 4,
                        thundering: true,
                        ..WeatherParams::default()
                    };
                    *lp.common.lv.world.random.get_mut() =
                        LevelRandom::for_level(LegacyRandom::from_state(0x12345));
                    let parked = game
                        .server
                        .levels
                        .0
                        .home_mut_of(Dim::Overworld.id())
                        .unwrap();
                    parked.common.world.shape = LevelShape::NETHER;
                    parked.common.world.weather = Weather {
                        rain_level: (0.125, 0.25),
                        thunder_level: (0.25, 0.5),
                    };
                    *parked.common.world.random.get_mut() =
                        LevelRandom::for_level(LegacyRandom::from_state(0x98765));
                    assert!(game.server.levels.0.home_of(Dim::End.id()).is_none());

                    for target in [Dim::Overworld, Dim::End] {
                        game.tick_level_weather(lp, target);
                        let shared = game.common.level_data.weather;
                        assert_eq!(
                            (shared.clear_time, shared.rain_time, shared.thunder_time),
                            (0, 4, 0)
                        );
                        assert!(shared.thundering);
                        assert_eq!(lp.common.lv.world.random.get().state(), 0x12345);
                    }
                    let parked = game
                        .server
                        .levels
                        .0
                        .home_mut_of(Dim::Overworld.id())
                        .unwrap();
                    let weather = parked.common.world.weather;
                    assert_eq!(weather.rain_level, (0.125, 0.25));
                    assert_eq!(weather.thunder_level, (0.25, 0.5));
                    assert_eq!(parked.common.world.random.get().state(), 0x98765);

                    parked.common.world.shape = LevelShape::OVERWORLD;
                    lp.common.lv.world.shape = LevelShape::NETHER;
                    assert!(game.common.ui.rules.set_string("advance_weather", "false"));
                    game.tick_level_weather(lp, Dim::Overworld);

                    let shared = game.common.level_data.weather;
                    assert_eq!(
                        (shared.clear_time, shared.rain_time, shared.thunder_time),
                        (0, 4, 0)
                    );
                    assert!(shared.thundering);
                    let parked = game.server.levels.0.home_of(Dim::Overworld.id()).unwrap();
                    assert_eq!(lp.common.lv.world.weather.rain_level, (0.0, 0.0));
                    assert_eq!(lp.common.lv.world.weather.thunder_level, (0.0, 0.0));
                    assert_eq!(parked.common.world.weather.rain_level, (0.25, 0.24));
                    assert_eq!(parked.common.world.weather.thunder_level, (0.5, 0.51));
                    assert_eq!(lp.common.lv.world.random.get().state(), 0x12345);
                    assert_eq!(parked.common.world.random.get().state(), 0x98765);
                })
                .unwrap();
            })
        });
    }
}
