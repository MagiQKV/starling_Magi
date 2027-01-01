use sunrise_gameplay_common::stats::Stats;
use {
    crate::game::server_side::game_server::reset_world_progress,
    sunrise_gameplay_common::game::advancements_common::AdvState,
};

#[test]
fn world_entry_invalidates_loaded_progress() {
    let mut adv = AdvState::default();
    let mut stats = Stats::default();
    adv.quiet = true;
    stats.loaded = true;
    adv.selected_tab = Some("minecraft:story/root".into());
    stats.add("mined", "minecraft:stone", 4);
    reset_world_progress(&mut adv, &mut stats);
    assert!(!adv.quiet && !stats.loaded);
    assert!(adv.selected_tab.is_none());
    assert!(stats.values.is_empty());
}
