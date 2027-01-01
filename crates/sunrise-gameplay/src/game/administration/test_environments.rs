//! `TestEnvironmentDefinition`: what a game test batch changes in the world
//! while it runs (game rules, weather, the day time, difficulty, functions,
//! all of them), set up when the batch starts and torn down after it. The
//! definitions are the data pack's `test_environment` entries, or inline.
use crate::game::ServerGame;
use sunrise_game_data::gamerules::Value;
use sunrise_gameplay_common::game::{
    Dim,
    native_rain_read::{weather_flags, weather_for_world},
};
pub(in crate::game) use sunrise_gameplay_common::test_environments::{
    Activation, Environment, Saved, WeatherType,
};

impl ServerGame<'_> {
    /// Looks up the batch environment in the world's frozen registry.
    pub fn test_environment(&self, id: &str) -> Option<Environment> {
        let table = match &self.server.world_tables.0 {
            Some(tables) => &tables.test_environments,
            None => self.common.res.test_environments(),
        };
        if id.contains(':') {
            table.get(id).cloned()
        } else {
            table.get(&format!("minecraft:{id}")).cloned()
        }
    }

    /// `TestEnvironmentDefinition.activate`.
    pub(in crate::game::server_side) fn activate_test_environment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        environment: Environment,
        dim: Dim,
    ) -> Activation {
        let saved = self.set_up_environment(lp, &environment, dim);
        Activation { environment, saved }
    }

    /// `Activation.teardown`.
    pub(in crate::game::server_side) fn tear_down_test_environment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        activation: Activation,
        dim: Dim,
    ) {
        self.tear_down_environment(lp, &activation.environment, activation.saved, dim);
    }

    fn set_up_environment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        environment: &Environment,
        dim: Dim,
    ) -> Saved {
        match environment {
            Environment::AllOf(all) => Saved::AllOf(
                all.iter()
                    .map(|e| (e.clone(), self.set_up_environment(lp, e, dim)))
                    .collect(),
            ),
            Environment::ClockTime { clock, time } => {
                let Some(id) = self.common.ui.clocks.resolve(clock) else {
                    log::warn!("cannot set up GameTest clock time: unknown clock {clock}");
                    return Saved::Unit;
                };
                let previous = self.common.ui.clocks.total(id);
                self.common.ui.clocks.set_total(id, *time);
                self.common.ui.clocks.state_mut(id).partial = 0.0;
                self.server_sync_hub_clocks(lp);
                Saved::Clock(previous)
            }
            Environment::Difficulty(d) => {
                let previous = self.common.ui.difficulty;
                self.set_difficulty_forced(lp, *d);
                Saved::Difficulty(previous)
            }
            Environment::Functions { setup, .. } => {
                if let Some(id) = setup {
                    self.run_environment_function(lp, id);
                }
                Saved::Unit
            }
            Environment::GameRules(rules) => {
                let original = rules
                    .iter()
                    .filter_map(|(name, _)| {
                        let rule = self.common.ui.rules.rule(name)?;
                        Some((
                            rule.name.to_owned(),
                            self.common.ui.rules.get(&rule.name).unwrap_or(rule.default),
                        ))
                    })
                    .collect();
                self.set_environment_rules(lp, rules);
                Saved::GameRules(original)
            }
            Environment::Timelines => Saved::Unit,
            Environment::Weather(kind) => {
                let world = if dim == lp.common.lv.dim() {
                    &lp.common.lv.world
                } else if let Some(world) = self.server.levels.0.home(dim).map(|l| &l.common.world)
                {
                    world
                } else {
                    log::warn!(
                        "cannot set up GameTest weather in {}: level is not resident",
                        dim.id()
                    );
                    return Saved::Unit;
                };
                let previous = match weather_flags(weather_for_world(world, dim == Dim::End)) {
                    (_, true) => WeatherType::Thunder,
                    (true, false) => WeatherType::Rain,
                    (false, false) => WeatherType::Clear,
                };
                if self.set_weather_type(lp, dim, *kind) {
                    Saved::Weather(previous)
                } else {
                    Saved::Unit
                }
            }
        }
    }

    fn tear_down_environment(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        environment: &Environment,
        saved: Saved,
        dim: Dim,
    ) {
        match (environment, saved) {
            (Environment::AllOf(_), Saved::AllOf(all)) => {
                for (e, s) in all.into_iter().rev() {
                    self.tear_down_environment(lp, &e, s, dim);
                }
            }
            (Environment::ClockTime { clock, .. }, Saved::Clock(previous)) => {
                if let Some(id) = self.common.ui.clocks.resolve(clock) {
                    self.common.ui.clocks.set_total(id, previous);
                    self.common.ui.clocks.state_mut(id).partial = 0.0;
                    self.server_sync_hub_clocks(lp);
                }
            }
            (_, Saved::Difficulty(d)) => self.set_difficulty_forced(lp, d),
            (
                Environment::Functions {
                    teardown: Some(id), ..
                },
                Saved::Unit,
            ) => self.run_environment_function(lp, id),
            (_, Saved::GameRules(original)) => self.set_environment_rules(lp, &original),
            (_, Saved::Weather(previous)) => {
                // resetWeatherCycle, then the saved type.
                let w = &mut self.common.level_data.weather;
                w.rain_time = 0;
                w.raining = false;
                w.thunder_time = 0;
                w.thundering = false;
                self.set_weather_type(lp, dim, previous);
            }
            _ => {}
        }
    }

    /// `GameRules.setAll`.
    fn set_environment_rules(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rules: &[(String, Value)],
    ) {
        for (name, value) in rules {
            if let Some(rule) = self.common.ui.rules.rule(name).cloned() {
                self.set_game_rule(lp, &rule, *value, None);
            }
        }
        self.common.sync_rules(&mut lp.common);
    }

    /// `Weather.Type.apply`: `ServerLevel.setWeatherParameters`.
    fn set_weather_type(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
        kind: WeatherType,
    ) -> bool {
        let (clear, rain, raining, thundering) = kind.parameters();
        self.set_weather_parameters(lp, dim.id(), clear, rain, raining, thundering)
    }

    /// `Functions.run`: the function with game master permission and
    /// suppressed output; a missing one is logged.
    fn run_environment_function(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
    ) {
        let id = if id.contains(':') {
            id.to_owned()
        } else {
            format!("minecraft:{id}")
        };
        let found = self
            .functions_named(&id)
            .ok()
            .and_then(|f| f.into_iter().next());
        match found {
            Some(function) => {
                let source = crate::game::commands::execute::Source {
                    silent: true,
                    ..self.server_source(lp)
                };
                self.server.exec.0.commands = 0;
                let _ = self.run_function(lp, &function, None, source);
            }
            None => log::error!("Test Batch failed for non-existent function {id}"),
        }
    }
}
