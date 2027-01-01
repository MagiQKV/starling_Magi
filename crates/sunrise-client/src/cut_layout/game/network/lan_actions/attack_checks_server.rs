#![cfg(test)]
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
use sunrise_items::items::ItemStack;
use sunrise_protocol::packets::play::Serverbound as S;
use sunrise_protocol::text::translatable;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, atomic::AtomicI32, mpsc};
    use sunrise_core::position::ChunkPos;
    use sunrise_gameplay_common::game::lan_actions::attack_checks::tests::disconnects;
    use sunrise_level::chunk::Chunk;
    use sunrise_protocol::packets::{configuration::ClientInformation, play};
    use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };

    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<sunrise_sim::store::key::EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    /// handleAttack disconnects a player who attacks a dropped item, an experience orb,
    /// themselves, an arrow or a thrown trident (`invalid_entity_attacked`); a pig is
    /// attacked as before, and an item out of reach, or attacked with a spear in hand,
    /// ends the attack without a kick.
    #[test]
    #[ignore = "daily"]
    fn attacking_an_item_an_orb_oneself_or_an_arrow_kicks_the_player() {
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir = Some(
            std::env::temp_dir().join(format!("sunrise-attack-checks-unit-{}", std::process::id())),
        );
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
                .0;
            let mut chunk = Chunk::empty(0, 0);
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set(x, 199, z, stone);
                }
            }
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command(lp, "forceload add 0 0"));
            game.lan_host(
                lp,
                sunrise_gameplay::game::lan::LanSettings {
                    port: 0,
                    guest_commands: true,
                    force_game_mode: false,
                },
                NetConfig {
                    announce: false,
                    ..NetConfig::loopback(0, "attack-checks-test".into(), 2)
                },
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: true,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    allow_flight: false,
                    seed: 0,
                    max_players: 2,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                },
            )
            .unwrap();
            let summoned = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                            lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                            command: &str| {
                let before = game.server.next_entity;
                assert!(game.run_command(lp, command), "{command}");
                assert!(game.server.next_entity > before, "{command}");
                game.server.next_entity as i32
            };
            let pig = summoned(
                game,
                lp,
                "summon pig 6.5 200 4.5 {NoAI:1b,NoGravity:1b,PersistenceRequired:1b}",
            );
            let item = summoned(
                game,
                lp,
                "summon item 4.5 200 6 {NoGravity:1b,Item:{id:\"minecraft:stone\",count:1}}",
            );
            let far_item = summoned(
                game,
                lp,
                "summon item 4.5 200 12.5 {NoGravity:1b,Item:{id:\"minecraft:stone\",count:1}}",
            );
            let orb = summoned(
                game,
                lp,
                "summon experience_orb 3 200 4.5 {NoGravity:1b,Value:1s}",
            );
            let arrow = summoned(game, lp, "summon arrow 4.5 200.5 3 {NoGravity:1b}");
            let trident = summoned(game, lp, "summon trident 5.5 200.5 3 {NoGravity:1b}");
            let (tx, rx) = mpsc::channel();
            let alloc = |game: &mut sunrise_gameplay::game::ServerGame<'_>, conn, entity_id| {
                let key = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut game.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn,
                        uuid: 332,
                        entity_id,
                        fake: false,
                        name: "AttackGuest".into(),
                    },
                )
                .unwrap();
                game.server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .body_parts()
                    .seed([4.5, 200.0, 4.5]);
                key
            };
            let fresh_guest = |key, conn, entity_id| {
                let mut guest = Guest::new(
                    key,
                    Joined {
                        conn,
                        uuid: 332,
                        name: "AttackGuest".into(),
                        properties: Vec::new(),
                        info: ClientInformation::new(2),
                        brand: "test".into(),
                        sender: PlayerSender::new(tx.clone(), Arc::default()),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:25565".parse().unwrap(),
                        expected: false,
                    },
                    entity_id,
                    [4.5, 200.0, 4.5],
                    2,
                );
                guest.dimension = "minecraft:overworld".into();
                guest.placed = true;
                guest.loaded = true;
                guest.load_timeout = 0;
                guest
            };
            game.server.next_entity += 1;
            let entity_id = game.server.next_entity as i32;
            let first = fresh_guest(alloc(game, 2, entity_id), 2, entity_id);
            let server = &mut game.server;
            server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .push(first, &mut server.players);
            let attack = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                          lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                          conn,
                          id: i32| {
                game.lan_guest_packet(lp, conn, S::Attack(play::Attack { id }));
            };
            let kicked = vec![translatable(
                "multiplayer.disconnect.invalid_entity_attacked",
                &[],
            )];

            let hp = |_g: &sunrise_gameplay::game::ServerGame<'_>,
                      lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                let key = entity_key(lp, pig as u32).unwrap();
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                    .unwrap()
                    .health()
            };
            let full = hp(game, lp);
            attack(game, lp, 2, pig);
            assert_eq!(disconnects(&rx), vec![], "a pig is a target");
            assert!(
                hp(game, lp) < full,
                "the pig is not hurt: {full} health left"
            );
            attack(game, lp, 2, far_item);
            assert_eq!(disconnects(&rx), vec![], "an item out of reach");
            let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
            let record = game.server.players.get_mut(key).unwrap();
            record.common.inventory[0] = Some(ItemStack::new("minecraft:iron_spear", 1));
            record.common.selected = 0;
            attack(game, lp, 2, item);
            assert_eq!(disconnects(&rx), vec![], "a spear in hand");
            game.server.players.get_mut(key).unwrap().common.inventory[0] = None;
            let server = &mut game.server;
            server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .remove(0, &mut server.players);
            for (case, (what, target)) in [
                ("an item", Some(item)),
                ("an experience orb", Some(orb)),
                ("themselves", None),
                ("an arrow", Some(arrow)),
                ("a thrown trident", Some(trident)),
            ]
            .into_iter()
            .enumerate()
            {
                // Each kick ends a connection. A later invalid target needs a new
                // guest, not another packet from the already disconnected player.
                game.server.next_entity += 1;
                let me = game.server.next_entity as i32;
                let conn = 3 + case as u32;
                let fresh = fresh_guest(alloc(game, conn, me), conn, me);
                let server = &mut game.server;
                server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(fresh, &mut server.players);
                attack(game, lp, conn, target.unwrap_or(me));
                assert_eq!(disconnects(&rx), kicked, "{what}");
                let server = &mut game.server;
                server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .remove(0, &mut server.players);
            }
        })
    }
}
