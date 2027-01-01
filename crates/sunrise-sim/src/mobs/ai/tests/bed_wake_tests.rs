use super::*;
use crate::mobs::world::with_prepared_test_world;

#[test]
#[ignore = "daily"]
fn loaded_sleeping_position_refreshes_in_actual_mob_tick() {
    use sunrise_core::nbt::Tag;
    let build = |world: &mut crate::world::World,
                 registry: &sunrise_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in 0..12 {
            for z in 0..12 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        let mut bed = registry
            .state(registry.default_state("minecraft:red_bed").unwrap())
            .unwrap()
            .clone();
        bed.properties.insert("facing".into(), "north".into());
        bed.properties.insert("occupied".into(), "false".into());
        for (part, z) in [("head", 0), ("foot", 1)] {
            bed.properties.insert("part".into(), part.into());
            world.set(0, 64, z, registry.id(&bed).unwrap()).unwrap();
        }
    };
    crate::mobs::world::with_prepared_built_test_world(&[], build, |w, types| {
        assert_eq!(w.block_name(0, 64, 0), "minecraft:red_bed");
        assert_eq!(w.prop(0, 64, 0, "part"), Some("head"));
        assert_eq!(w.prop(0, 64, 0, "facing"), Some("north"));
        let types = [(
            "minecraft:villager".to_owned(),
            std::sync::Arc::new(types.types["minecraft:villager"].clone()),
        )]
        .into_iter()
        .collect();
        let input = sunrise_core::nbt::parse_snbt(r#"{id:"minecraft:villager",Pos:[0.5d,64.5625d,0.5d],Health:20f,NoAI:1b,NoGravity:1b,PersistenceRequired:1b,sleeping_pos:[I;0,64,0],Motion:[0d,0d,0d]}"#).unwrap().0;
        let (mut loaded_base, mut loaded, mut loaded_synced) =
            crate::entity_nbt::mob_from_nbt(&input, &types, 233, Some(w.registry)).unwrap();
        assert_eq!(
            loaded_base.position(),
            Vec3::new(0.5, 64.5625, 0.5),
            "loading alone must not perform the first-tick correction"
        );
        assert!(loaded.first_tick && loaded_synced.no_ai() && loaded_synced.no_gravity());
        assert!(super::super::villager::sleeping(&loaded));
        assert_eq!(
            super::super::villager::sleeping_pos(&loaded),
            Some([0, 64, 0])
        );
        let mut awake_input = input.clone();
        let Tag::Compound(ref mut fields) = awake_input else {
            unreachable!()
        };
        fields.remove(&"sleeping_pos".into());
        fields.insert(
            "Pos".into(),
            Tag::List(
                [5.5_f64, 64.0, 5.5]
                    .map(|v| Tag::Double(v.to_bits()))
                    .to_vec(),
            ),
        );
        let (mut awake_base, mut awake, mut awake_synced) =
            crate::entity_nbt::mob_from_nbt(&awake_input, &types, 234, Some(w.registry)).unwrap();
        let mut normal = awake.clone();
        let mut normal_base = crate::mobs::living::test_base(&normal, 235, awake_base.position());
        let mut normal_synced = awake_synced.clone();
        let mut normal_events = Vec::new();
        assert!(super::super::villager::start_sleeping(
            &mut normal,
            &mut normal_base,
            [0, 64, 0],
            w,
            &mut normal_events
        ));
        assert_eq!(normal_base.position(), Vec3::new(0.5, 64.6875, 0.5));
        assert!(normal_events.iter().any(|e| matches!(
            e,
            MobEvent::BedOccupied {
                pos: [0, 64, 0],
                occupied: true
            }
        )));
        let mut fixture = crate::health::TestLevel::new(0);
        let mut loaded_events = Vec::new();
        for n in 1..=2 {
            assert!(loaded.tick(
                &mut loaded_base,
                &mut loaded_synced,
                w,
                &mut fixture.level(),
                &mut loaded_events
            ));
            assert_eq!(loaded_base.tick_count, n);
            assert!(!loaded.first_tick);
            assert_eq!(
                loaded_base.position(),
                Vec3::new(0.5, 64.6875, 0.5),
                "actual loaded sleeper at tick {n}"
            );
            assert_eq!(loaded_base.velocity, Vec3::ZERO);
            assert_eq!(loaded_synced.health(), 20.0);
            assert_eq!(
                super::super::villager::sleeping_pos(&loaded),
                Some([0, 64, 0])
            );
            assert!(awake.tick(
                &mut awake_base,
                &mut awake_synced,
                w,
                &mut fixture.level(),
                &mut Vec::new()
            ));
            assert_eq!(awake_base.position(), Vec3::new(5.5, 64.0, 5.5));
            assert!(!super::super::villager::sleeping(&awake));
            assert!(normal.tick(
                &mut normal_base,
                &mut normal_synced,
                w,
                &mut fixture.level(),
                &mut normal_events
            ));
            assert_eq!(normal_base.position(), Vec3::new(0.5, 64.6875, 0.5));
            assert_eq!(normal_base.velocity, Vec3::ZERO);
        }
        assert!(
            !loaded_events
                .iter()
                .any(|e| matches!(e, MobEvent::BedOccupied { .. })),
            "refresh must not re-run startSleeping side effects"
        );
    });
}

/// `LivingEntity.tick` wakes a sleeper whose bed is gone before `aiStep` — `Mob.no_ai` skips the step, not the check (#7875).
fn no_ai_sleeper() -> Mob {
    let mut out = None;
    with_prepared_test_world(&[], |w, types| {
        let kind = std::sync::Arc::new(types.types["minecraft:villager"].clone());
        let mut m = Mob::new(kind, 0.0);
        let mut base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.5, 64.0, 0.5));
        let mut synced = MobSyncedWork::for_mob(&m, None);
        synced.set_no_ai(true);
        let mut events = Vec::new();
        // The empty world is all air: the "bed" it lies in is gone.
        assert!(super::super::villager::start_sleeping(
            &mut m,
            &mut base,
            [0, 64, 0],
            w,
            &mut events
        ));
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let old_pos = m.server_old().pos;
        tick(
            &mut MobTurn {
                mob: &mut m,
                base: &mut base,
                synced: &mut synced,
            },
            old_pos,
            w,
            level,
            &mut events,
        );
        out = Some(m);
    });
    out.unwrap()
}

#[test]
#[ignore = "daily"]
fn a_sleeper_without_ai_still_stands_when_its_bed_is_gone() {
    let m = no_ai_sleeper();
    assert!(
        !super::super::villager::sleeping(&m),
        "a missing bed wakes a no-AI sleeper"
    );
}
