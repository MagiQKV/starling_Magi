//! After `entity_mount` lets a mob board a boat it touches, the game finds the boat and the mob
//! again by id, counts the boat's passengers again and boards the mob only if it is still free.
use crate::game::server_side::hook_meddler_tests::with_meddler;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt2 as _;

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

fn mob_id(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
) -> u32 {
    let (key, _) = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .find(|(_, m)| &*m.kind.id == kind)
        .unwrap();
    lp.common.lv.store.base(key).unwrap().id.get()
}

/// An empty boat and a pig touching it, both held still, and the boat's id.
fn set_up(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> u32 {
    assert!(game.run_command(lp, "summon oak_boat 8.5 100 8.5"));
    assert!(game.run_command(lp, "summon pig 8.5 100 8.5 {NoAI:1b,Silent:1b}"));
    let (key, _) = lp.common.lv.bodies.boats.iter().next().unwrap();
    lp.common.lv.store.base(key).unwrap().id.get()
}

#[test]
#[ignore = "daily"]
fn a_boat_the_listener_removed_ends_the_contact_pass() {
    with_meddler(
        |host| {
            assert!(
                host.commands()
                    .run_command("kill @e[type=minecraft:oak_boat]")
            );
        },
        |game, gate| {
            game.with_turn(|game, lp| {
                let boat = set_up(game, lp);
                let key = entity_key(lp, boat).unwrap();
                gate.arm();
                game.boat_contacts(lp, key);
                assert!(gate.fired());
                assert_eq!(lp.common.lv.bodies.boats.iter().len(), 0);
                let pig = mob_id(game, lp, "minecraft:pig");
                assert_eq!(
                    game.native_vehicle_id(lp, Target::Mob(pig)),
                    None,
                    "the pig boarded nothing"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_boat_the_listener_filled_skips_the_mob() {
    with_meddler(
        |host| {
            let seat = |kind: &str| {
                format!(
                    "ride @e[type=minecraft:{kind},limit=1] mount @e[type=minecraft:oak_boat,limit=1]"
                )
            };
            assert!(host.commands().run_command(&seat("cow")));
            assert!(host.commands().run_command(&seat("sheep")));
        },
        |game, gate| {
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                let boat = set_up(game, lp);
                let key = entity_key(lp, boat).unwrap();
                assert!(game.run_command(lp, "summon cow 40.5 100 40.5 {NoAI:1b,Silent:1b}"));
                assert!(game.run_command(lp, "summon sheep 40.5 100 40.5 {NoAI:1b,Silent:1b}"));
                gate.arm();
                game.boat_contacts(lp, key);
                assert!(gate.fired());
                assert_eq!(game.seated_passenger_count(lp, boat), 2, "a boat seats two");
                let pig = mob_id(game, lp, "minecraft:pig");
                assert_eq!(game.native_vehicle_id(lp, Target::Mob(pig)), None);
            });
        },
    );
}
