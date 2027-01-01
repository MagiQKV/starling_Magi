use sunrise_client_gameplay::game::client_side::remote_client::sync::entity_sound_state;

#[test]
fn a_dragon_sound_uses_live_movement_without_losing_mob_metadata() {
    use sunrise_game_data::sound_source::SoundEntityState;
    let stale = SoundEntityState {
        position: [0.0, 64.0, 0.0],
        silent: true,
        removed: false,
    };
    for position in [[24.0, 80.0, -16.0], [25.5, 81.0, -18.0]] {
        let state = entity_sound_state(7, None, Some(stale), Some((7, position))).unwrap();
        assert_eq!(state.position, position);
        assert!(state.silent);
        assert!(!state.removed);
    }
    let unrelated = entity_sound_state(7, None, Some(stale), Some((8, [99.0; 3]))).unwrap();
    assert_eq!(unrelated.position, stale.position);
    assert!(entity_sound_state(7, None, None, Some((7, [99.0; 3]))).is_none());
}
