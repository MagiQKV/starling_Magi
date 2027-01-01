//! `/data merge entity <orb> {Age:42s}`: `EntityDataAccessor.setData` keeps
//! the UUID around `Entity.load`, and `ExperienceOrb.readAdditionalSaveData`
//! reads the new `Age` into the same live orb
//! (tools/test_orb_data_parity.py measures the same on vanilla 26.3).
use std::sync::Arc;
use sunrise_core::nbt::{Tag, parse_snbt};

const ORB: &str = "00000009-0000-0000-0000-000000000001";

fn game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
        });
        test(game);
    });
}

/// Runs `command`: whether it succeeded and what it said first.
fn run(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    command: &str,
) -> (bool, Option<String>) {
    game.server.chat_capture = Some(Vec::new());
    let ok = game.run_command(lp, command);
    let said = game.server.chat_capture.take().unwrap_or_default();
    (ok, said.first().map(sunrise_game_data::text::Text::plain))
}

#[test]
#[ignore = "daily"]
fn a_merged_age_reaches_the_same_live_orb() {
    game(|game| {
        game.with_turn(|game, lp| {
            let saved = parse_snbt(
                "{Pos:[4.5d,100d,4.5d],Motion:[0d,0d,0d],NoGravity:1b,Value:3s,Age:0s,Health:5s,\
         Count:1,UUID:[I;9,0,0,1],Tags:[\"h009\"]}",
            )
            .unwrap()
            .0;
            game.load_orb(lp, saved, Some([9, 0, 0, 1]));
            assert_eq!(lp.common.lv.bodies.orbs.iter().len(), 1);
            // The live state a reload would lose: its id, key and tick count.
            let id = game.server.next_entity;
            let key = entity_key(lp, id).unwrap();
            set_ticks(game, lp, id, 17);
            let modified = Some("Modified entity data of Experience Orb".to_owned());
            assert_eq!(
                run(game, lp, &format!("data merge entity {ORB} {{Age:42s}}")),
                (true, modified.clone())
            );
            assert_eq!(
                lp.common.lv.bodies.orbs.iter().len(),
                1,
                "the same orb, no second one"
            );
            let o = orb(lp, id);
            let b = base(lp, id);
            assert_eq!(
                (b.id.get(), b.key(), b.tick_count),
                (id, key, 17),
                "the same live orb"
            );
            assert_eq!((o.age, o.value, o.count, o.health), (42, 3, 1, 5));
            assert_eq!(
                sunrise_gameplay_common::game::commands_common::entity_uuid_of(
                    &lp.common.lv.store,
                    id
                ),
                Some([9, 0, 0, 1])
            );
            assert!(
                run(
                    game,
                    lp,
                    &format!("execute if data entity {ORB} {{Age:42s,Tags:[\"h009\"]}}")
                )
                .0
            );
            // Nothing to change: the same failure as before.
            assert_eq!(
                run(game, lp, &format!("data merge entity {ORB} {{Age:42s}}")),
                (
                    false,
                    Some(
                        "Nothing changed. The specified properties already have these values"
                            .to_owned()
                    )
                )
            );
            // The UUID stays the orb's own.
            assert_eq!(
                run(
                    game,
                    lp,
                    &format!("data merge entity {ORB} {{UUID:[I;1,2,3,4]}}")
                ),
                (true, modified)
            );
            assert_eq!(
                sunrise_gameplay_common::game::commands_common::entity_uuid_of(
                    &lp.common.lv.store,
                    id
                ),
                Some([9, 0, 0, 1])
            );
            let tag = game
                .command_target_nbt(
                    lp,
                    sunrise_gameplay_common::game::commands_common::Target::Orb(id),
                )
                .unwrap();
            assert_eq!(tag.get("UUID"), Some(&Tag::IntArray(vec![9, 0, 0, 1])));
            assert_eq!(entity_key(lp, id), Some(key));
        });
    });
}

/// Loads an orb from `snbt` with the UUID `[9, 0, 0, n]`; returns its id.
fn load(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    snbt: &str,
    n: i32,
) -> u32 {
    game.load_orb(lp, parse_snbt(snbt).unwrap().0, Some([9, 0, 0, n]));
    game.server.next_entity
}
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
fn base(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> &sunrise_sim::store::base::EntityBase {
    lp.common
        .lv
        .store
        .base(entity_key(lp, id).unwrap())
        .unwrap()
}
fn set_ticks(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    ticks: u32,
) {
    let key = entity_key(lp, id).unwrap();
    let mut b = *lp.common.lv.store.base(key).unwrap();
    b.tick_count = ticks;
    game.commit_base(lp, key, &b);
}
fn orb(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> &sunrise_sim::entities::ExperienceOrb {
    lp.common
        .lv
        .bodies
        .orbs
        .get(entity_key(lp, id).unwrap())
        .unwrap()
}

/// Added controls (after the baseline): the merge changes only what the
/// saved compound says, on the same orb; the edited compound replaces a
/// stale one; and the portal cooldown is read while a live portal process
/// stays.
#[test]
#[ignore = "daily"]
fn the_merge_keeps_the_live_orb_and_its_portal_process() {
    use sunrise_sim::nether_portal::{PortalState, Process};
    game(|game| {
        game.with_turn(|game, lp| {
            // No Tags, so no raw compound; a moving orb with a rotation.
            let id = load(
                game,
                lp,
                "{Pos:[4.5d,100d,4.5d],Motion:[0.1d,0d,0d],Rotation:[30f,10f],Value:3s,Age:0s,\
         Health:5s,Count:2}",
                1,
            );
            assert!(
                game.common.persist_raw(&lp.common, id).is_none(),
                "no raw compound yet"
            );
            set_ticks(game, lp, id, 17);
            let key = entity_key(lp, id).unwrap();
            assert!(run(game, lp, &format!("data merge entity {ORB} {{Age:42s}}")).0);
            let (o, b) = (orb(lp, id), base(lp, id));
            assert_eq!(
                (b.id.get(), b.key(), b.tick_count, o.count, o.age),
                (id, key, 17, 2, 42)
            );
            assert_eq!(
                (b.velocity.x, [b.yaw, b.pitch], o.no_gravity),
                (0.1, [30.0, 10.0], false)
            );
            assert_eq!(lp.common.lv.bodies.orbs.iter().len(), 1);
            // A merge that moves it changes the same orb.
            assert!(
                run(
                    game,
                    lp,
                    &format!("data merge entity {ORB} {{Motion:[0d,0.2d,0d],NoGravity:1b}}")
                )
                .0
            );
            let (o, b) = (orb(lp, id), base(lp, id));
            assert_eq!(
                (b.id.get(), b.velocity.y, b.velocity.x, o.no_gravity, o.age),
                (id, 0.2, 0.0, true, 42)
            );
            // A stale raw compound gives way to the edited one.
            game.replace_persist_raw(
                lp,
                id,
                Some(parse_snbt("{Age:7s,Tags:[\"old\"]}").unwrap().0),
            );
            assert!(
                run(
                    game,
                    lp,
                    &format!("data merge entity {ORB} {{Age:44s,Tags:[\"new\"]}}")
                )
                .0
            );
            assert_eq!(orb(lp, id).age, 44);
            assert!(
                run(
                    game,
                    lp,
                    &format!("execute if data entity {ORB} {{Age:44s,Tags:[\"new\"]}}")
                )
                .0
            );
            assert!(
                !run(
                    game,
                    lp,
                    &format!("execute if data entity {ORB} {{Tags:[\"old\"]}}")
                )
                .0
            );
            // A live portal process stays; the cooldown is read, 0 when it is 0.
            let process = Process {
                entry: sunrise_core::position::BlockPos::new(1, 2, 3),
                time: 5,
                inside: true,
            };
            lp.lv.portal_states.entities.insert(
                id,
                PortalState {
                    cooldown: 300,
                    process: Some(process),
                },
            );
            assert!(
                run(
                    game,
                    lp,
                    &format!("data merge entity {ORB} {{Age:45s,PortalCooldown:0}}")
                )
                .0
            );
            let state = lp.lv.portal_states.entities.get(&id).unwrap();
            let kept = state.process.map(|p| (p.entry, p.time, p.inside));
            assert_eq!(
                (state.cooldown, kept),
                (0, Some((process.entry, process.time, process.inside)))
            );
            // An orb with no portal state gets the saved positive cooldown.
            let other = load(
                game,
                lp,
                "{Pos:[8.5d,100d,8.5d],Value:1s,Age:0s,Health:5s,Count:1}",
                2,
            );
            assert!(!lp.lv.portal_states.entities.contains_key(&other));
            assert!(
                run(
                    game,
                    lp,
                    "data merge entity 00000009-0000-0000-0000-000000000002 {PortalCooldown:120}"
                )
                .0
            );
            let state = lp.lv.portal_states.entities.get(&other).unwrap();
            assert_eq!((state.cooldown, state.process.is_none()), (120, true));
            assert_eq!(lp.common.lv.bodies.orbs.iter().len(), 2);
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
