use crate::game::server_side::{PlayerRecord, lan::LanSettings};
use std::sync::{
    Arc,
    atomic::{AtomicI32, AtomicUsize},
};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::{
    execution_role::ExecutionRole, native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
};
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::lan::{
    ActorIdentity, Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig,
};

pub fn with_guests(test: impl FnOnce(&mut crate::game::ServerGame<'_>)) {
    with_guests_at(super::native_entity_refs::tests::fixture_root(), test);
}

/// Runs the guest fixture with the origin and its neighboring columns loaded and ticking.
pub fn with_resident_guests(test: impl FnOnce(&mut crate::game::ServerGame<'_>)) {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                lp,
                sunrise_core::position::ChunkPos::new(0, 0),
            );
        });
        test(game);
    });
}

pub fn with_guests_at(
    root: std::path::PathBuf,
    test: impl FnOnce(&mut crate::game::ServerGame<'_>),
) {
    with_guests_for_role(root, ExecutionRole::IntegratedServer, test);
}

pub fn with_guests_for_role(
    root: std::path::PathBuf,
    role: ExecutionRole,
    test: impl FnOnce(&mut crate::game::ServerGame<'_>),
) {
    super::native_entity_refs::tests::with_game_role(root, role, |game| {
        game.with_turn(|game, lp| {
            open_fixture_hub(game, lp);
            add_fixture_guests(game);
        });
        test(game);
    });
}

pub fn open_fixture_hub(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
) {
    let role = game.options.execution_role;
    let settings = LanSettings {
        port: 0,
        guest_commands: false,
        force_game_mode: false,
    };
    let net = NetConfig {
        listen: false,
        announce: false,
        lod_distance: 0,
        ..NetConfig::lan(0, String::new(), 2)
    };
    let config = HubConfig {
        default_game_mode: 0,
        guest_commands: false,
        force_game_mode: false,
        hardcore: false,
        view_distance: 2,
        simulation_distance: 2,
        allow_flight: true,
        seed: 0,
        max_players: 2,
        integrated: role == ExecutionRole::IntegratedServer,
        levels: game.server.level_shapes.clone(),
        level_seeds: game.server.levels.0.runtime.seeds(),
    };
    game.lan_host(lp, settings, net, config).unwrap();
}

pub fn add_fixture_guests(game: &mut crate::game::ServerGame<'_>) {
    for id in [12, 13] {
        add_fixture_guest(game, id);
    }
}

/// One fixture guest, `id` as its connection, entity id and UUID.
pub fn add_fixture_guest(game: &mut crate::game::ServerGame<'_>, id: u32) {
    add_fixture_guest_listening(game, id);
}

/// [`add_fixture_guest`], returning what is sent to the guest.
pub fn add_fixture_guest_listening(
    game: &mut crate::game::ServerGame<'_>,
    id: u32,
) -> std::sync::mpsc::Receiver<sunrise_sim::lan::Out> {
    add_fixture_guest_as(game, id, u128::from(id), id as i32, &format!("guest{id}"))
}

/// A fixture guest with its own connection, UUID, entity id and name: the same UUID and name again after a leave is a rejoin.
pub fn add_fixture_guest_as(
    game: &mut crate::game::ServerGame<'_>,
    conn: u32,
    uuid: u128,
    entity_id: i32,
    name: &str,
) -> std::sync::mpsc::Receiver<sunrise_sim::lan::Out> {
    // These guests bypass login's entity ID allocation; reserve their IDs before spawning.
    game.server.next_entity = game.server.next_entity.max(entity_id as u32);
    let (tx, rx) = std::sync::mpsc::channel();
    let key = game
        .server
        .players
        .allocate_with(
            ActorIdentity {
                conn,
                uuid,
                entity_id,
                fake: false,
                name: name.into(),
            },
            PlayerRecord::for_guest(),
        )
        .unwrap();
    let mut guest = Guest::new(
        key,
        Joined {
            conn,
            uuid,
            name: name.to_owned(),
            properties: Vec::new(),
            info: ClientInformation::new(8),
            brand: String::new(),
            sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:1".parse().unwrap(),
            expected: false,
        },
        entity_id,
        [3.0, 64.0, 5.0],
        10,
    );
    guest.placed = true;
    game.server
        .players
        .get_mut(key)
        .unwrap()
        .body_parts()
        .seed([3.0, 64.0, 5.0]);
    game.server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .push(guest, &mut game.server.players);
    rx
}

/// Runs `edit` on the body parts of the resting guest `conn`.
pub fn with_guest_body<R>(
    game: &mut crate::game::ServerGame<'_>,
    conn: u32,
    edit: impl FnOnce(&mut sunrise_sim::lan::BodyParts<'_>) -> R,
) -> R {
    let host = game.server.lan.as_ref().unwrap();
    let record = game.server.players.by_conn_mut(host, conn).unwrap();
    edit(&mut record.body_parts())
}

/// Gives the resting guest `conn` the body `motion`, settled where `motion` stands.
pub fn give_guest_body(
    game: &mut crate::game::ServerGame<'_>,
    conn: u32,
    motion: sunrise_sim::motion::PlayerMotion,
    on_ground: bool,
) {
    with_guest_body(game, conn, |parts| {
        let at = motion.position.components();
        parts.body.install(|_| Box::new(motion));
        parts.body.set_position(at);
        parts.body.set_on_ground(on_ground);
        parts.body.settle(sunrise_sim::lan::HealthApply::IfChanged);
    });
}

/// [`give_guest_body`], then admits the settled body into the level store, directory and player homes.
pub fn give_admitted_guest_body(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    conn: u32,
    motion: sunrise_sim::motion::PlayerMotion,
    on_ground: bool,
) {
    give_guest_body(game, conn, motion, on_ground);
    let host = game.server.lan.as_ref().unwrap();
    let key = game.server.players.locate(host, conn).unwrap();
    game.admit_settled_guest_body_at_rest(lp, key);
}

/// Gives each fixture guest in `conns` a settled, admitted body where the fixture seeded it.
pub fn admit_fixture_guests(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    conns: &[u32],
) {
    for &conn in conns {
        let motion = sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0));
        give_admitted_guest_body(game, lp, conn, motion, false);
    }
}

/// Lists `guest` under a fresh player record, replacing the key it carried.
pub fn list_guest(game: &mut crate::game::ServerGame<'_>, mut guest: Guest) {
    guest.player = game
        .server
        .players
        .allocate_with(
            ActorIdentity {
                conn: guest.conn,
                uuid: guest.uuid,
                entity_id: guest.entity_id,
                fake: false,
                name: guest.name.as_str().into(),
            },
            PlayerRecord::for_guest(),
        )
        .unwrap();
    game.server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .push(guest, &mut game.server.players);
}

/// Add a fixture menu to both the hub's protocol registry and the mod API's menu keys.
pub fn register_test_menu(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: &str,
) -> mod_api::MenuKey {
    use sunrise_protocol::registry::Ids;
    use sunrise_sim::lan::data::SyncData;

    let current = game.server.lan.as_ref().unwrap().hub.sync_data();
    let mut sync = SyncData::empty();
    sync.builtin = current.builtin.clone();
    sync.dynamic = current.dynamic.clone();
    sync.recipes = current.recipes.clone();
    sync.tags = current.tags.clone();
    let mut names = sync.builtin.get("minecraft:menu").unwrap().names.clone();
    names.push(id.to_owned());
    mod_api::__private::resolve_menus(names.iter().map(String::as_str)).unwrap();
    sync.builtin
        .registries
        .insert("minecraft:menu".into(), Ids::from_names(names));
    game.with_advancement_hub(lp, |hub, owners| {
        hub.reload_resources(Arc::new(sync), owners)
    })
    .unwrap();
    mod_api::__private::menu_keys()
        .into_iter()
        .find(|key| mod_api::__private::menu_key_id(*key).as_deref() == Some(id))
        .unwrap()
}

/// The UUIDs of the players in the level, checked against the full reader.
pub fn level_uuids(
    game: &crate::game::ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
) -> Vec<u128> {
    let uuids: Vec<u128> = game
        .level_player_uuids(lp, lp.common.lv.dim().id())
        .collect();
    let players: Vec<u128> = game.level_players_iter(lp).map(|p| p.uuid).collect();
    assert_eq!(uuids, players, "both enumerations select the same players");
    uuids
}

/// The host in place, with a body and UUID 99.
pub fn place_host(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
) {
    let mut body = sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::new(0.0, 64.0, 0.0));
    body.entity_id = 99;
    game.level.player_uuid = Some([0, 0, 0, 99]);
    game.hold_console_body(lp, Box::new(body));
}

/// Put the follow-up blow outside the victim's damage cooldown.
pub fn expire_guest_damage_cooldown(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    conn: u32,
) {
    game.as_player(lp, conn, |_, lp| {
        let health = &mut lp.common.pl.player.as_mut().unwrap().health;
        while health.hurt.cooldown > 0 {
            health.advance_damage_cooldown();
        }
    })
    .unwrap();
}

/// An armor stand summoned at (1.5, 70, 1.5) in the level in place, which `with_guests` puts
/// its two players beside, at (3, 64, 5).
pub fn summon_stand(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
) -> mod_api::EntityRef {
    game.options.dedicated = Some(Vec::new());
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
    let (sunrise_core::nbt::Tag::Compound(tag), _) =
        sunrise_core::nbt::parse_snbt("{NoGravity:1b}").unwrap()
    else {
        unreachable!()
    };
    let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
    game.level_summon(lp, level, "minecraft:armor_stand", [1.5, 70.0, 1.5], tag)
        .unwrap()
        .unwrap()
}

/// `push_entities_up` whose write refuses, as a farmland trample does when a listener changed the cell.
pub fn push_entities_up_refused(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    pos: [i32; 3],
    old: sunrise_world::registry::BlockStateId,
    new: sunrise_world::registry::BlockStateId,
) -> bool {
    let pos = sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
    game.push_entities_up(lp, pos, old, new, |_, _| false)
}

/// Whether anything the server sent the acting player since `before` is a chat line.
pub fn told_since(lp: &crate::game::server_side::ServerTurn, before: usize) -> bool {
    use sunrise_protocol::packets::play::Clientbound as C;
    lp.pl.out.packets[before..]
        .iter()
        .any(|p| matches!(p, C::SystemChat(_)))
}

pub fn with_command_guests(name: &str, body: impl FnOnce(&mut crate::game::ServerGame<'_>)) {
    sunrise_gameplay_common::game::in_own_process(
        &format!("cut_layout::game::server_side::native_guest_turn_tests::{name}"),
        || {
            with_guests(body);
        },
    );
}

/// What every player's boxes hold at a guest's first turn after joining, and what a respawned
/// body resets: the values the guest's own fields had when they were a struct of their own.
#[test]
#[ignore = "daily"]
fn a_guests_first_and_respawned_turns_start_from_fresh_values() {
    fn assert_fresh_twins(lp: &crate::game::server_side::ServerTurn) {
        let (c, s) = (&lp.common.pl, &lp.pl);
        assert!(c.mining.is_none() && c.using.is_none() && c.death_cause.is_none());
        assert!(s.adv_levitation.is_none() && s.attack_item.is_none() && s.digging.is_none());
        assert!(s.suggestion.is_none() && s.destroy_pos.is_none() && s.delayed.is_none());
        assert!(s.mount_window.is_none() && s.lectern.is_none() && s.inventory_heard.is_none());
        assert_eq!([c.use_duration, s.attack_ticks, s.last_progress], [0, 0, 0]);
        assert_eq!(
            [c.use_delay, s.destroy_delay, s.shield_cooldown, s.xp_delay],
            [0, 0, 0, 0]
        );
        assert_eq!(
            [
                s.creative_drops,
                s.chat_spam,
                s.command_spam,
                s.recipe_checks,
                s.swings
            ],
            [0, 0, 0, 0, 0]
        );
        assert_eq!((s.dig_start, c.adv_last_inventory), (0, 0));
        assert!(!s.suggestion_budget && !s.left_game);
        assert_eq!(c.craft_grid.len(), 9);
    }
    fn assert_fresh_body(s: &crate::game::server_side::ServerPlayer) {
        assert!(s.last_equipment.is_none());
        assert!(s.potion_enchant_modifiers.is_empty());
        assert!(
            s.sculk_steps.is_none() && s.sculk_last_health.is_none() && s.sculk_mount.is_none()
        );
        assert_eq!(s.score_recorded.health_and_absorption, None);
    }
    fn assert_fresh_sculk(s: &crate::game::server_side::ServerPlayer) {
        assert!(
            s.sculk_steps.is_none() && s.sculk_last_health.is_none() && s.sculk_mount.is_none()
        );
        assert_eq!(s.score_recorded.health_and_absorption, None);
    }
    with_guests(|game| {
        game.with_turn(|game, lp| {
            game.as_player(lp, 12, |_, lp| {
                assert_fresh_twins(lp);
                assert_fresh_sculk(&lp.pl);
                let (c, s) = (&mut lp.common.pl, &mut lp.pl);
                c.use_delay = 4;
                c.adv_last_inventory = 77;
                c.death_cause = Some("kill".into());
                s.potion_enchant_modifiers.push(Default::default());
                s.destroy_delay = 9;
                s.chat_spam = 2;
                s.suggestion_budget = true;
                s.left_game = true;
                s.last_equipment = Some(Default::default());
                s.sculk_last_health = Some(1.0);
                s.sculk_mount = Some((5, [0.0; 3]));
            })
            .unwrap();
            // Nothing resets between turns of the same body.
            game.as_player(lp, 12, |_, lp| {
                let (c, s) = (&lp.common.pl, &lp.pl);
                assert_eq!((c.use_delay, c.adv_last_inventory), (4, 77));
                assert_eq!(c.death_cause.as_deref(), Some("kill"));
                assert_eq!((s.destroy_delay, s.chat_spam), (9, 2));
                assert!(s.suggestion_budget && s.left_game);
                assert!(s.last_equipment.is_some());
            })
            .unwrap();
            // A new body clears what the body was given, and only that.
            game.install_guest_body(12, |_, _, body| {
                body.body.take();
            })
            .unwrap();
            let host = game.server.lan.as_ref().unwrap();
            let play = game.server.players.by_conn(host, 12).unwrap();
            assert_fresh_body(&play.server);
            game.as_player(lp, 12, |_, lp| {
                assert_fresh_sculk(&lp.pl);
                let (c, s) = (&lp.common.pl, &lp.pl);
                assert_eq!((c.use_delay, c.adv_last_inventory), (4, 77));
                assert_eq!(c.death_cause.as_deref(), Some("kill"));
                assert_eq!((s.destroy_delay, s.chat_spam), (9, 2));
                assert!(s.suggestion_budget && s.left_game);
            })
            .unwrap();
            // Another guest's first turn is untouched by all of it.
            game.as_player(lp, 13, |_, lp| {
                assert_fresh_twins(lp);
                assert_fresh_sculk(&lp.pl);
            })
            .unwrap();
        });
    });
}

/// A guest's combat record is in its boxes: absent before its first turn, kept between turns,
/// kept in the slot of the outer guest of a nested turn, cleared by a new body.
#[test]
#[ignore = "daily"]
fn a_guests_combat_record_lives_in_its_boxes() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            admit_fixture_guests(game, lp, &[12, 13]);
            let at = game.level_data.game_time;
            assert!(game.guest_combat_record(lp, 12).is_none());
            game.as_player(lp, 12, |game, lp| {
                assert!(game.guest_combat_record(lp, 12).is_some());
                lp.pl.combat.0.note_hurt_by_player(
                    sunrise_gameplay_common::game::combat_common::PlayerCredit(7),
                    at,
                );
            })
            .unwrap();
            let credit = |game: &crate::game::ServerGame<'_>,
                          lp: &crate::game::server_side::ServerTurn| {
                game.guest_combat_record(lp, 12)
                    .and_then(|c| c.player_credit(at).map(|c| c.0))
            };
            assert_eq!(credit(game, lp), Some(7));
            game.as_player(lp, 12, |game, lp| {
                assert!(
                    game.guest_combat_record(lp, 13).is_none(),
                    "13 has not acted"
                );
                game.as_player(lp, 13, |game, lp| {
                    assert!(game.guest_combat_record(lp, 13).is_some());
                    assert_eq!(credit(game, lp), Some(7), "12 keeps its record in its slot");
                    assert!(lp.pl.combat.0.player_credit(at).is_none());
                })
                .unwrap();
                assert_eq!(lp.pl.combat.0.player_credit(at).map(|c| c.0), Some(7));
            })
            .unwrap();
            assert_eq!(credit(game, lp), Some(7));
            game.install_guest_body(12, |_, _, body| {
                body.body.take();
            })
            .unwrap();
            assert!(game.guest_combat_record(lp, 12).is_none());
            game.as_player(lp, 12, |_, lp| {
                assert!(lp.pl.combat.0.player_credit(at).is_none())
            })
            .unwrap();
        });
    });
}

/// A player a nested turn puts aside keeps its own items in its own boxes, and its body in its own row.
#[test]
#[ignore = "daily"]
fn a_nested_turn_puts_the_outer_player_in_its_own_place() {
    use sunrise_items::items::ItemStack;
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let stack = |name: &str| Some(ItemStack::new(name, 1));
            for (conn, name) in [(12, "minecraft:dirt"), (13, "minecraft:stone")] {
                let host = game.server.lan.as_ref().unwrap();
                game.server
                    .players
                    .by_conn_mut(host, conn)
                    .unwrap()
                    .common
                    .inventory[0] = stack(name);
                game.as_player(lp, conn, |_, _| {}).unwrap();
            }
            lp.common.pl.inventory[0] = stack("minecraft:emerald");
            let rested = |game: &crate::game::ServerGame<'_>, conn: u32| {
                let host = game.server.lan.as_ref().unwrap();
                game.server
                    .players
                    .by_conn(host, conn)
                    .unwrap()
                    .common
                    .inventory[0]
                    .clone()
            };
            let host_items = |game: &crate::game::ServerGame<'_>| {
                game.server.players.console().unwrap().common.inventory[0].clone()
            };
            game.as_player(lp, 12, |game, lp| {
                assert_eq!(lp.common.pl.inventory[0], stack("minecraft:dirt"));
                assert_eq!(host_items(game), stack("minecraft:emerald"));
                let before = lp.common.pl.player.as_ref().unwrap().position.x;
                lp.common.pl.player.as_mut().unwrap().position.x += 5.0;
                game.as_player(lp, 13, |game, lp| {
                    let guest = game.server.lan.as_ref().unwrap().hub.guest(12).unwrap();
                    assert!(guest.awaiting_teleport.is_none());
                    assert_eq!(lp.common.pl.inventory[0], stack("minecraft:stone"));
                    // The suspended guest's own boxes hold its own items and its body, as it moved.
                    assert_eq!(rested(game, 12), stack("minecraft:dirt"));
                    let host = game.server.lan.as_ref().unwrap();
                    let aside = game.server.players.by_conn(host, 12).unwrap().body_view();
                    assert!(aside.body.motion().is_some());
                    assert_eq!(aside.body.position()[0], before + 5.0);
                    assert!(game.server.players.contains_conn(host, 12));
                    assert_eq!(host_items(game), stack("minecraft:emerald"));
                })
                .unwrap();
                assert_eq!(lp.common.pl.inventory[0], stack("minecraft:dirt"));
                assert_eq!(host_items(game), stack("minecraft:emerald"));
                // The acting guest's body is back in the turn's boxes, out of every record.
                assert!(lp.common.pl.player.is_some());
                let host = game.server.lan.as_ref().unwrap();
                assert!(game.server.players.by_conn(host, 12).is_none());
            })
            .unwrap();
            assert_eq!(lp.common.pl.inventory[0], stack("minecraft:emerald"));
            assert_eq!(rested(game, 12), stack("minecraft:dirt"));
            assert_eq!(rested(game, 13), stack("minecraft:stone"));
            // The turn's own exit saw the move: the guest is told.
            assert!(
                game.server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .awaiting_teleport
                    .is_some()
            );
        });
    });
}

/// A player who leaves and joins again under the same name and UUID is homed each time: the leave frees the record's home, body and directory row, so the next join's wire id and UUID bind.
#[test]
#[ignore = "daily"]
fn a_player_who_leaves_and_joins_again_is_homed_every_time() {
    use sunrise_sim::lan::hub::HostEvent;
    const UUID: u128 = 0x5eed;
    with_guests(|game| {
        game.with_turn(|game, lp| {
            for round in 0..4u32 {
                let (conn, entity_id) = (40 + round, 40 + round as i32);
                add_fixture_guest_as(game, conn, UUID, entity_id, "rejoiner");
                let motion =
                    sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0));
                give_admitted_guest_body(game, lp, conn, motion, false);
                let host = game.server.lan.as_ref().unwrap();
                let key = game.server.players.locate(host, conn).unwrap();
                let home = game.server.levels.0.player_homes().home(key);
                assert!(home.is_some(), "round {round}: the join is homed");
                assert!(
                    lp.common.lv.store.by_uuid(UUID).is_some(),
                    "round {round}: the UUID is bound"
                );
                let mut host = game.server.lan.take().unwrap();
                let at = host.hub.guests.connection_index(conn).unwrap();
                let mut gone = host.hub.guests.remove(at, &mut game.server.players);
                gone.tracker.clear();
                game.server.lan = game.lan_process_events(
                    lp,
                    host,
                    [HostEvent::Left(Box::new(gone))],
                    [8.5, 64.0, 8.5],
                );
                assert!(
                    game.server.levels.0.player_homes().home(key).is_none(),
                    "round {round}: the leave forgets the home"
                );
                assert!(
                    lp.common.lv.store.by_uuid(UUID).is_none(),
                    "round {round}: the leave frees the UUID"
                );
                assert!(
                    game.server.players.player_body_of(key).is_none(),
                    "round {round}: the record is retired"
                );
            }
        });
    });
}
