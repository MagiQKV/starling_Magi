use mod_api::EntityId;
use sunrise_core::nbt::Tag;
use sunrise_core::position::BlockPos;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::creatures::{ProjectileKind, Vec3, Who};
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::{entity_nbt, save};

fn parse(text: &str) -> Tag {
    let (tag, used) = sunrise_core::nbt::parse_snbt(text).unwrap();
    assert_eq!(used, text.len());
    tag
}

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

#[test]
#[ignore = "daily"]
fn loaded_mob_arrow_predicate_survives_model_and_controls_actual_block_hit() {
    with_game(|game| {
        game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        lp.common.lv
            .block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        // Supply the synthetic chunk before forceload's synchronous load barrier.
        lp.common.lv.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
        );
        assert!(game.run_command(lp, "forceload add 0 0"));
        assert!(game.run_command(lp, "fill 0 199 0 15 199 15 stone"));
        assert!(lp.common.lv.world.loaded(3, 1));
        assert!(
            game.ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::PROJECTILES_CAN_BREAK_BLOCKS)
        );
        assert!(
            game.ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::BLOCK_DROPS)
        );
        assert!(game.run_command(
            lp, "summon pig 14.5 200 14.5 {UUID:[I;197,0,0,1],NoAI:1b,NoGravity:1b,Health:10f}"
        ));
        let owner = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
            .find(|&id| sunrise_gameplay_common::game::commands_common::entity_uuid_of(&lp.common.lv.store, id) == Some([197, 0, 0, 1]))
            .unwrap();
        assert_eq!(
            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, owner).unwrap())
                .unwrap()
                .health(),
            10.0
        );
        let clock = game.level_data.game_time;
        let expected = parse("{blocks:\"minecraft:chorus_flower\"}");
        let stale = parse("{can_break:{blocks:\"minecraft:stone\"},marker:37}");
        let mut missing = Vec::new();
        for (n, predicate, griefing, breaks) in [
            (1, Some("chorus_flower"), true, true),
            (2, Some("stone"), true, false),
            (3, None, true, false),
            (4, Some("chorus_flower"), false, false),
            (5, Some("stone"), false, false),
            (6, None, false, false),
        ] {
            let x = if n <= 3 { 3 } else { 11 };
            let z = 1 + 4 * ((n - 1) % 3);
            if game
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
                != griefing
            {
                assert!(game.run_command(lp, &format!("gamerule mob_griefing {griefing}")));
            }
            assert_eq!(
                game.ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING),
                griefing
            );
            assert!(game.run_command(lp, &format!("setblock {x} 199 {z} end_stone")));
            assert!(game.run_command(lp, &format!("setblock {x} 200 {z} chorus_flower[age=0]")));
            let field = predicate.map_or(String::new(), |p| {
                format!(",can_break:{{blocks:\"minecraft:{p}\"}}")
            });
            assert!(game.run_command(lp, &format!("summon arrow {} 200.5 {} {{UUID:[I;197,0,{n},2],NoGravity:1b,HasBeenShot:1b,Motion:[2d,0d,0d],Owner:[I;197,0,0,1],item:{{id:\"minecraft:arrow\",count:1}}{field}}}", f64::from(x)-1.5, f64::from(z)+0.5)));
            let p_key = lp
                .common
                .lv
                .bodies
                .projectiles
                .iter()
                .map(|(key, _)| key)
                .find(|&key| {
                    let id = lp.common.lv.store.base(key).unwrap().id.get();
                    sunrise_gameplay_common::game::commands_common::entity_uuid_of(&lp.common.lv.store, id) == Some([197, 0, n, 2])
                })
                .unwrap();
            let p_id = lp.common.lv.store.base(p_key).unwrap().id.get();
            let p = lp.common.lv.bodies.projectiles.get(p_key).unwrap().clone();
            let base = *lp.common.lv.store.base(p_key).unwrap();
            assert_eq!(p.owner_ref.as_ref().map(|o| sunrise_sim::store::base::u128_to_uuid(o.uuid())), Some([197, 0, 0, 1]));
            assert_eq!(
                p.owner,
                Some(Who::Mob(owner)),
                "actual resolved loaded Mob, not raw Owner alone"
            );
            assert!(matches!(p.kind, ProjectileKind::Arrow { .. }));
            assert!(p.no_gravity);
            assert_eq!(
                lp.common.lv.store.base(p_key).unwrap().velocity,
                Vec3::new(2.0, 0.0, 0.0)
            );
            assert!(!p.arrow.as_ref().unwrap().in_ground);
            game.replace_persist_raw(lp, p_id, None);
            for (route, raw) in [("no-raw", None), ("stale-raw", Some(&stale))] {
                let saved = entity_nbt::arrow_to_nbt(
                    &p,
                    &base,
                    p.owner_ref.as_ref().map(|o| sunrise_sim::store::base::u128_to_uuid(o.uuid())),
                    None,
                    raw,
                    &Default::default(),
                )
                .unwrap();
                let want = predicate.map(|id| parse(&format!("{{blocks:\"minecraft:{id}\"}}")));
                if saved.get("can_break") != want.as_ref() {
                    missing.push(format!(
                        "{n} cloned loaded model {route}: {:?} != {want:?}",
                        saved.get("can_break")
                    ));
                }
                if raw.is_some() {
                    assert_eq!(save::number(saved.get("marker")), Some(37));
                }
            }
            if n == 1 {
                assert_eq!(sunrise_gameplay_common::game::commands_common::entity_uuid_of(&lp.common.lv.store, p_id), Some([197, 0, n, 2]));
                // The expected value is the actual admitted input, never an injected model field.
                assert_eq!(expected, parse("{blocks:\"minecraft:chorus_flower\"}"));
            }
            let drops_before = lp.common.lv.bodies.items.iter().len();
            game.tick_projectiles(lp).unwrap();
            let after = lp.common.lv.bodies.projectiles.get(p_key).unwrap();
            assert!(
                after.arrow.as_ref().unwrap().in_ground,
                "actual air-to-ground block collision"
            );
            let block = &*game.res.facts().get(lp.common.lv.world.block(x, 200, z)).name;
            let want = if breaks {
                "minecraft:air"
            } else {
                "minecraft:chorus_flower"
            };
            if block != want {
                missing.push(format!("{n} actual hit block {block} != {want}"));
            }
            let dropped: Vec<_> = lp
                .common
                .lv
                .bodies
                .items
                .iter()
                .skip(drops_before)
                .map(|(key, e)| {
                    let body = lp.common.lv.store.base(key).unwrap();
                    (&*e.stack.item, e.stack.count, body.position(), body.velocity)
                })
                .collect();
            println!("actual collision {n}: block={block}, unfiltered new drops={dropped:?}");
            if !breaks {
                assert!(dropped.is_empty(), "denied hits cannot create drops");
            }
        }
        assert!(game.run_command(lp, "setblock 13 200 12 dirt"));
        let before = lp.common.lv.bodies.items.iter().len();
        game.destroy_block_dropping(lp, [13, 200, 12]).unwrap();
        assert_eq!(
            &*game.res.facts().get(lp.common.lv.world.block(13, 200, 12)).name,
            "minecraft:air"
        );
        let direct: Vec<_> = lp
            .common
            .lv
            .bodies
            .items
            .iter()
            .skip(before)
            .map(|(_, e)| e)
            .collect();
        assert_eq!(
            direct.len(),
            1,
            "independent actual destruction/drop callback"
        );
        assert_eq!(&*direct[0].stack.item, "minecraft:dirt");
        assert_eq!(direct[0].stack.count, 1);
        assert_eq!(
            game.level_data.game_time, clock,
            "one projectile step per scene; no fabricated world ticks"
        );
        assert!(
            missing.is_empty(),
            "actual loaded Mob arrow model/permission mismatches: {missing:?}"
        );
    });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
