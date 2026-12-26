use super::Dim;
use sunrise_level::world::{Weather, World};

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn tick_level_weather(&mut self, dim: Dim) {
        let _rng = crate::rng_count::guard_consumer(crate::rng_count::Consumer::WeatherCycle);
        let parameters = self.common.world.weather;
        let advance = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::ADVANCE_WEATHER);
        let world = if dim == self.common.dim {
            &mut self.common.world
        } else if let Some(parked) = self.server.levels.0.parked_mut(dim) {
            &mut parked.world
        } else {
            return;
        };
        if !world.shape.can_have_weather(dim == Dim::End) {
            return;
        }
        advance_level_weather(
            world,
            (dim != self.common.dim).then_some(parameters),
            advance,
        );
        if dim != self.common.dim {
            let parameters = world.weather;
            self.common.world.weather.copy_parameters_from(parameters);
        }
    }

    pub(in crate::game) fn set_weather_parameters(
        &mut self,
        origin_dimension: &str,
        clear_ticks: i32,
        weather_ticks: i32,
        raining: bool,
        thundering: bool,
    ) -> bool {
        let mut cancel = false;
        self.native_weather_change(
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

        let weather = &mut self.common.world.weather;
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
fn advance_level_weather(world: &mut World, shared_parameters: Option<Weather>, advance: bool) {
    if let Some(parameters) = shared_parameters {
        world.weather.copy_parameters_from(parameters);
    }
    if advance {
        world.weather.tick_timers(&mut world.random);
    }
    world.weather.tick_levels();
}

#[cfg(test)]
mod tests {
    use super::{Dim, Weather};
    use crate::game::native_entity_refs::tests::with_game;
    use std::sync::Arc;
    use sunrise_core::random::{LegacyRandom, LevelRandom};
    use sunrise_level::chunk::{Chunk, LevelShape};
    use sunrise_level::chunk_streamer::FullColumn;

    #[test]
    #[ignore = "daily"]
    fn weather_uses_the_selected_levels_rng_and_preserves_its_chunk_memo() {
        with_game(|game| {
            game.enter_level(Dim::Nether).unwrap();
            assert!(game.common.ui.rules.set_string("advance_weather", "true"));
            game.common.world.shape = LevelShape::OVERWORLD;
            game.common.world.weather = Weather {
                thunder_time: 1,
                rain_level: (0.125, 0.25),
                thunder_level: (0.25, 0.5),
                ..Weather::default()
            };
            game.common.world.random = LevelRandom::for_level(LegacyRandom::from_state(0x12345));

            let active_column = (100, 100);
            let parked_column = (101, 100);
            let parked = game.server.levels.0.parked_mut(Dim::Overworld).unwrap();
            parked.world.weather = Weather {
                clear_time: 50,
                rain_time: 123,
                thunder_time: 456,
                rain_level: (0.25, 0.0),
                thunder_level: (0.5, 1.0),
                ..Weather::default()
            };
            parked.world.random = LevelRandom::for_level(LegacyRandom::from_state(0x98765));
            for (world, streamer, cached) in [
                (
                    &mut game.common.world,
                    &game.server.streaming,
                    active_column,
                ),
                (&mut parked.world, &parked.streaming, parked_column),
            ] {
                for (x, z) in [active_column, parked_column] {
                    let mut chunk = Chunk::empty(x, z);
                    chunk.lit = true;
                    world.chunks.insert((x, z), Arc::new(chunk));
                }
                streamer.note_full_read(world, cached);
                assert!(!streamer.has_unknown_tickets());
            }

            game.tick_level_weather(Dim::Overworld);
            assert_eq!(game.common.dim, Dim::Nether);
            let active = game.common.world.weather;
            let parked = game
                .server
                .levels
                .0
                .parked_world_of(Dim::Overworld.id())
                .unwrap();
            for weather in [active, parked.weather] {
                assert_eq!(
                    (weather.clear_time, weather.thunder_time, weather.rain_time),
                    (0, 0, 133_756)
                );
                assert!(weather.thundering);
                assert!(!weather.raining);
            }
            assert_eq!(active.rain_level, (0.125, 0.25));
            assert_eq!(active.thunder_level, (0.25, 0.5));
            assert_eq!(parked.weather.rain_level, (0.0, 0.0));
            assert_eq!(parked.weather.thunder_level, (1.0, 1.0));
            assert_eq!(parked.random.state(), 0xf133_facf_640c);
            assert_eq!(game.common.world.random.state(), 0x12345);

            game.tick_level_weather(Dim::Nether);
            let active = game.common.world.weather;
            assert_eq!((active.thunder_time, active.rain_time), (12_966, 133_755));
            assert_eq!(game.common.world.random.state(), 0xadfc_5fc8_026c);
            assert_eq!(active.rain_level, (0.25, 0.24));
            assert_eq!(active.thunder_level, (0.5, 0.51));
            let parked = game.server.levels.0.parked_mut(Dim::Overworld).unwrap();
            assert_eq!(parked.world.weather.rain_time, 133_756);
            assert_eq!(parked.world.random.state(), 0xf133_facf_640c);

            for (world, streamer, cached, uncached) in [
                (
                    &game.common.world,
                    &mut game.server.streaming,
                    active_column,
                    parked_column,
                ),
                (
                    &parked.world,
                    &mut parked.streaming,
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
        });
    }

    #[test]
    #[ignore = "daily"]
    fn parked_weather_respects_its_shape_and_fades_with_the_cycle_disabled() {
        with_game(|game| {
            game.enter_level(Dim::Nether).unwrap();
            assert!(game.common.ui.rules.set_string("advance_weather", "true"));
            game.common.world.shape = LevelShape::OVERWORLD;
            game.common.world.weather = Weather {
                rain_time: 4,
                thundering: true,
                ..Weather::default()
            };
            game.common.world.random = LevelRandom::for_level(LegacyRandom::from_state(0x12345));
            let parked = game.server.levels.0.parked_mut(Dim::Overworld).unwrap();
            parked.world.shape = LevelShape::NETHER;
            parked.world.weather = Weather {
                clear_time: 50,
                rain_time: 123,
                thunder_time: 456,
                rain_level: (0.125, 0.25),
                thunder_level: (0.25, 0.5),
                ..Weather::default()
            };
            parked.world.random = LevelRandom::for_level(LegacyRandom::from_state(0x98765));
            assert!(
                game.server
                    .levels
                    .0
                    .parked_world_of(Dim::End.id())
                    .is_none()
            );

            for target in [Dim::Overworld, Dim::End] {
                game.tick_level_weather(target);
                let active = game.common.world.weather;
                assert_eq!(
                    (active.clear_time, active.rain_time, active.thunder_time),
                    (0, 4, 0)
                );
                assert!(active.thundering);
                assert_eq!(game.common.world.random.state(), 0x12345);
            }
            let parked = game.server.levels.0.parked_mut(Dim::Overworld).unwrap();
            let weather = parked.world.weather;
            assert_eq!(
                (weather.clear_time, weather.rain_time, weather.thunder_time),
                (50, 123, 456)
            );
            assert!(!weather.thundering);
            assert_eq!(weather.rain_level, (0.125, 0.25));
            assert_eq!(weather.thunder_level, (0.25, 0.5));
            assert_eq!(parked.world.random.state(), 0x98765);

            parked.world.shape = LevelShape::OVERWORLD;
            game.common.world.shape = LevelShape::NETHER;
            assert!(game.common.ui.rules.set_string("advance_weather", "false"));
            game.tick_level_weather(Dim::Overworld);

            let parked = game
                .server
                .levels
                .0
                .parked_world_of(Dim::Overworld.id())
                .unwrap();
            for weather in [game.common.world.weather, parked.weather] {
                assert_eq!(
                    (weather.clear_time, weather.rain_time, weather.thunder_time),
                    (0, 4, 0)
                );
                assert!(weather.thundering);
            }
            assert_eq!(game.common.world.weather.rain_level, (0.0, 0.0));
            assert_eq!(game.common.world.weather.thunder_level, (0.0, 0.0));
            assert_eq!(parked.weather.rain_level, (0.25, 0.24));
            assert_eq!(parked.weather.thunder_level, (0.5, 0.51));
            assert_eq!(game.common.world.random.state(), 0x12345);
            assert_eq!(parked.random.state(), 0x98765);
        });
    }
}
