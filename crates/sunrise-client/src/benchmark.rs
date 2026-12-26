use std::sync::mpsc::Sender;

use crate::control::Request;

pub use sunrise_sim::benchmark::{
    SCENES, SEED, SWITCHES, Scenario, Setup, Switch, WORLD, parse_set,
};
// Starling: Calibrate... drives the game as the benchmark does (game/starling/perf_lab.rs).
pub use sunrise_sim::benchmark::{
    Control, MARKER, frames_of, hold, hold_weather, near, open_world, poll, replace_world,
    wait_loaded,
};

/// Starts the driver; the game quits when it is done, and the report's path is printed.
pub fn start(requests: Sender<Request>, setup: Setup) {
    sunrise_sim::benchmark::start(requests, setup, crate::telemetry::keep_benchmark);
}
