#[cfg(any(test, feature = "test-support"))]
pub mod tests {

    use sunrise_gameplay_common::game::native_player_death::tests::new_guest;
    use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;

    use mod_api::PlayerRef;

    /// Opens the game to a LAN host with one placed guest (UUID 123, conn 1).
    pub fn add_guest(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> PlayerRef {
        use sunrise_sim::lan::{NetConfig, hub::HubConfig};

        let settings = super::super::lan::LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        };
        let net = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "DeathTest".into(), 2)
        };
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            allow_flight: false,
            seed: 0,
            max_players: 2,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        game.lan_host(lp, settings, net, config).unwrap();
        let mut guest = new_guest(1, 123);
        guest.player = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: guest.conn,
                uuid: guest.uuid,
                entity_id: guest.entity_id,
                fake: guest.is_fake(),
                name: guest.name.as_str().into(),
            },
        )
        .unwrap();
        let lan = game.server.lan.as_mut().unwrap();
        lan.hub.guests.push(guest, &mut game.server.players);
        game.as_player(lp, 1, |_, _| {});
        game.player(lp, 123).unwrap()
    }
}
