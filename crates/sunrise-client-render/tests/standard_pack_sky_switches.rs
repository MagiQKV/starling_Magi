#[path = "../fixtures/standard_pack_sky_switches.rs"]
mod fixture;

#[test]
#[ignore = "daily"]
fn standard_pack_sky_switches() {
    fixture::run_daily("standard_pack_sky_switches", fixture::sky_switches);
}

#[test]
#[ignore = "daily"]
fn a_pack_core_sky_draws_below_the_horizon() {
    fixture::run_daily(
        "a_pack_core_sky_draws_below_the_horizon",
        fixture::core_sky_dark_disc,
    );
}
