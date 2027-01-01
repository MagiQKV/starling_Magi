//! `MinecartTNT`'s click and fuse: vanilla has no `interact` override, so
//! flint and steel leaves the cart alone (`Entity.interact` passes), and
//! `primeFuse` plays `entity.tnt.primed` on the blocks source only when the
//! cart is not silent.
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay_common::game::minecarts::Minecart;
use sunrise_sim::store::key::EntityKey;

/// A server's game on the prepared resources, or None when they are absent
/// (CI has none: the tests then skip quietly).
pub(crate) fn server(
    resources: &mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> Option<sunrise_gameplay::game::game_tests::tests::TestServerGame<'_>> {
    std::env::var_os("SUNRISE_TEST_RESOURCES")?;
    Some(server_game(resources))
}

pub(crate) fn entity_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

pub(crate) fn cart(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &Minecart {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.carts.get(key).unwrap()
}

#[allow(unused_imports)]
pub(crate) use sunrise_gameplay::game::server_side::minecarts_server::minecart_tnt_tests::tnt_cart;

#[test]
fn a_silent_tnt_cart_primes_without_its_sound() {
    let mut resources = None;
    let Some(mut fixture) = server(&mut resources) else {
        return;
    };
    let game = fixture.game_mut();
    // Silent: the fuse is lit, the entity event goes out, no sound is played.
    game.with_turn(|game, lp| {
        tnt_cart(game, lp, 42, true);
        game.start_audio_capture();
        let key = entity_key(lp, 42).unwrap();
        let mut silent = cart(lp, 42).clone();
        game.activate_cart(lp, key, &mut silent, true);
        assert_eq!(silent.fuse, 80, "a silent cart still primes");
        assert!(
            lp.lv
                .lan_queues
                .entity_events
                .iter()
                .any(|(id, event)| *id == 42 && *event == 70),
            "a silent cart still broadcasts EntityEvent.TNT_PRIME: {:?}",
            lp.lv.lan_queues.entity_events
        );
        let sounds = std::mem::take(&mut game.server.pending_sounds);
        game.stop_audio_capture();
        assert!(sounds.is_empty(), "a silent cart hissed: {sounds:?}");

        // Not silent: exactly one `entity.tnt.primed` at the cart, on the blocks
        // source (`SoundSource.BLOCKS` ordinal 4), volume and pitch 1.
        tnt_cart(game, lp, 43, false);
        game.start_audio_capture();
        let key = entity_key(lp, 43).unwrap();
        let mut normal = cart(lp, 43).clone();
        game.activate_cart(lp, key, &mut normal, true);
        assert_eq!(normal.fuse, 80);
        let sounds = std::mem::take(&mut game.server.pending_sounds);
        game.stop_audio_capture();
        assert_eq!(sounds.len(), 1, "{sounds:?}");
        let sound = &sounds[0];
        assert_eq!(sound.event, "minecraft:entity.tnt.primed");
        assert_eq!(sound.position, [0.5, 64.0, 0.5]);
        assert_eq!(sound.volume, 1.0);
        assert_eq!(sound.pitch, 1.0);
        assert_eq!(sound.source, 4, "SoundSource.BLOCKS");
    });
}
