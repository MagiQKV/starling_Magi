//! A mannequin's saved fields: `Mannequin.addAdditionalSaveData` always
//! writes `profile`, `hidden_layers`, `main_hand` and `pose`, and, as an
//! `Avatar` and not a `Mob`, none of `Mob.addAdditionalSaveData`'s fields
//! (tools/test_mannequin_save_parity.py measures the same on vanilla 26.3).
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::nbt::{Tag, parse_snbt};
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_sim::mobs::{Mob, MobSyncedRef, mob_synced_ref};
use {
    crate::game::*,
    sunrise_gameplay_common::game::{Options, Progress, Resources, execution_role},
};

fn game(
    resources: &mut Option<std::sync::Arc<Resources>>,
) -> sunrise_gameplay::game::ServerGame<'_> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = sunrise_gameplay::game::ServerGame::new(
        res,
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
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
            .unwrap();
    });
    game
}

const MOB_ONLY: [&str; 4] = ["NoAI", "PersistenceRequired", "CanPickUpLoot", "LeftHanded"];

fn snbt(text: &str) -> Tag {
    parse_snbt(text).unwrap().0
}

fn mob_key(lp: &ServerTurn, id: u32) -> sunrise_sim::store::key::EntityKey {
    sunrise_gameplay_common::game::commands_common::entity_key_of(&lp.common.lv.store, id).unwrap()
}

fn mob(lp: &ServerTurn, id: u32) -> &Mob {
    lp.common.lv.bodies.mobs.get(mob_key(lp, id)).unwrap()
}

fn mob_synced(lp: &ServerTurn, id: u32) -> MobSyncedRef<'_> {
    mob_synced_ref(&lp.common.lv.store, mob_key(lp, id)).unwrap()
}

fn mob_mut(lp: &mut ServerTurn, id: u32) -> &mut Mob {
    let key = mob_key(lp, id);
    lp.common.lv.bodies.mobs.get_mut(key).unwrap()
}

fn mob_id_with_uuid(lp: &ServerTurn, n: i32) -> u32 {
    lp.common
        .lv
        .bodies
        .mobs
        .iter()
        .filter_map(|(key, _)| lp.common.lv.store.base(key).map(|base| base.id.get()))
        .find(|id| {
            sunrise_gameplay_common::game::commands_common::entity_uuid_of(&lp.common.lv.store, *id)
                == Some([321, 0, 0, n])
        })
        .unwrap()
}

#[test]
#[ignore = "daily"]
fn a_mannequin_saves_its_own_fields_and_no_mob_fields() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        assert!(game.run_command(
            lp,
            "summon mannequin 4.5 100 4.5 {UUID:[I;321,0,0,1],NoGravity:1b}"
        ));
        assert!(game.run_command(
            lp,
            "summon mannequin 8.5 100 4.5 {UUID:[I;321,0,0,6],NoGravity:1b,NoAI:1b,PersistenceRequired:1b,CanPickUpLoot:1b,LeftHanded:1b}"
        ));
        let (plain, mob_input) = (mob_id_with_uuid(lp, 1), mob_id_with_uuid(lp, 6));
        for mob in [plain, mob_input] {
            let tag = game
                .command_target_nbt(
                    lp,
                    sunrise_gameplay_common::game::commands_common::Target::Mob(mob),
                )
                .unwrap();
            assert_eq!(tag.get("profile"), Some(&snbt("{}")), "{mob}");
            assert_eq!(tag.get("hidden_layers"), Some(&Tag::List(Vec::new())));
            assert_eq!(tag.get("main_hand"), Some(&Tag::String("right".into())));
            assert_eq!(tag.get("pose"), Some(&Tag::String("standing".into())));
            for key in MOB_ONLY {
                assert!(tag.get(key).is_none(), "{key} on mannequin {mob}");
            }
        }
        // A live edit of its own fields.
        assert!(game.run_command(
            lp,
            "data merge entity 00000141-0000-0000-0000-000000000001 {pose:\"swimming\",main_hand:\"left\",hidden_layers:[\"jacket\"]}"
        ));
        let tag = game
            .command_target_nbt(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Mob(plain),
            )
            .unwrap();
        assert_eq!(tag.get("pose"), Some(&Tag::String("swimming".into())));
        assert_eq!(tag.get("main_hand"), Some(&Tag::String("left".into())));
        assert_eq!(tag.get("hidden_layers"), Some(&snbt("[\"jacket\"]")));
    });
}

/// Added controls (after the baseline): a mannequin ignores the Mob flags it
/// is given, its `main_hand` alone picks its arm, a layer list with an entry
/// that is not a part hides nothing, and its save comes from its live state
/// with no loaded compound and over a stale one; a pig keeps its Mob flags.
#[test]
#[ignore = "daily"]
fn a_mannequin_reads_and_saves_from_its_own_state() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        let summon = |g: &mut sunrise_gameplay::game::ServerGame<'_>,
                      lp: &mut ServerTurn,
                      kind: &str,
                      n: i32,
                      fields: &str| {
            assert!(g.run_command(
                lp,
                &format!(
                    "summon {kind} {}.5 100 4.5 {{UUID:[I;321,0,0,{n}],NoGravity:1b,{fields}}}",
                    n * 2
                )
            ));
            mob_id_with_uuid(lp, n)
        };
        let flags = "NoAI:1b,PersistenceRequired:1b,CanPickUpLoot:1b,LeftHanded:1b";
        let mannequin = summon(
            game,
            lp,
            "mannequin",
            1,
            &format!("{flags},main_hand:\"right\""),
        );
        let m = mob(lp, mannequin);
        let s = mob_synced(lp, mannequin);
        assert_eq!(
            (s.no_ai(), m.persistent, m.extra.pick_up_loot, s.left_handed()),
            (false, false, false, false),
            "the Mob flags are not a mannequin's"
        );
        assert!(
            !s.main_hand_left() && !s.main_arm_left(),
            "main_hand, not LeftHanded"
        );
        let left = summon(game, lp, "mannequin", 2, "LeftHanded:0b,main_hand:\"left\"");
        assert!(mob_synced(lp, left).main_hand_left());
        let bogus = summon(game, lp, "mannequin", 3, "hidden_layers:[\"hat\",\"bogus\"]");
        assert_eq!(
            mob_synced(lp, bogus).hidden_model_parts(),
            0,
            "the whole list fails"
        );
        let pig = summon(game, lp, "pig", 4, flags);
        let p = mob(lp, pig);
        let ps = mob_synced(lp, pig);
        assert_eq!(
            (ps.no_ai(), p.persistent, ps.left_handed()),
            (true, true, true)
        );
        // The live state is what it saves: no loaded compound, then a stale one.
        let id = mannequin;
        mob_mut(lp, id).extra.avatar_pose = sunrise_sim::pose::Pose::Crouching;
        let key = mob_key(lp, id);
        game.with_mob_synced(lp, key, |w| {
            w.set_main_hand_left(true);
            w.set_hidden_model_parts(1 | 1 << 6);
        });
        let stale = snbt(
            "{pose:\"sleeping\",main_hand:\"right\",hidden_layers:[\"jacket\"],NoAI:1b,PersistenceRequired:1b,LeftHanded:1b,drop_chances:{},keep:1b}",
        );
        for raw in [None, Some(stale)] {
            game.replace_persist_raw(lp, id, raw.clone());
            let tag = game
                .command_target_nbt(
                    lp,
                    sunrise_gameplay_common::game::commands_common::Target::Mob(id),
                )
                .unwrap();
            assert_eq!(tag.get("pose"), Some(&Tag::String("crouching".into())));
            assert_eq!(tag.get("main_hand"), Some(&Tag::String("left".into())));
            assert_eq!(tag.get("hidden_layers"), Some(&snbt("[\"cape\",\"hat\"]")));
            assert_eq!(tag.get("profile"), Some(&snbt("{}")));
            for key in MOB_ONLY.iter().chain(&["drop_chances"]) {
                assert!(tag.get(key).is_none(), "{key}");
            }
            assert_eq!(tag.get("keep").is_some(), raw.is_some(), "other keys stay");
            assert!(tag.get("Health").is_some() && tag.get("UUID").is_some());
        }
        // A copy carries the state; a merge reaches it.
        let copy = mob_synced(lp, mannequin);
        assert_eq!(
            (copy.main_hand_left(), copy.hidden_model_parts()),
            (true, 1 | 1 << 6)
        );
        assert!(game.run_command(
            lp,
            "data merge entity 00000141-0000-0000-0000-000000000001 {hidden_layers:[\"right_sleeve\"],main_hand:\"right\"}"
        ));
        let m = mob_synced(lp, id);
        assert_eq!(
            (m.hidden_model_parts(), m.main_hand_left()),
            (1 << 3, false)
        );
        // The pig's save keeps its Mob fields.
        let pig_id = pig;
        let tag = game
            .command_target_nbt(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Mob(pig_id),
            )
            .unwrap();
        for key in MOB_ONLY {
            assert_eq!(tag.get(key), Some(&Tag::Byte(1)), "{key}");
        }
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
