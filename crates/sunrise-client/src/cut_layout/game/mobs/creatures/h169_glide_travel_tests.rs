use mod_api::EntityId;
use sunrise_game_data::tags::DamageTypeTag;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::creatures::{Vec3, source_damage_type};
use sunrise_gameplay_common::game::tables::GameItems;
use sunrise_sim::mobs::mob_synced_ref;
use sunrise_sim::store::base::BaseFlags;
use sunrise_sim::store::key::EntityKey;
pub(crate) fn with_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    with_role_game(
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        test,
    );
}
#[allow(unused_imports)]
pub(crate) use crate::game::server_side::creatures_server::h169_glide_travel_tests::with_role_game;

/// The live entity `id` names in this level.
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

#[test]
#[ignore = "daily"]
fn h169_registered_eligible_husk_actually_travels_as_a_glider() {
    with_game(|game| {
        game.with_turn(|game, lp| {
        game.level_data.game_time = 0;
        for (n, no_ai, glide, x) in [(1, 0, 1, 4.5), (2, 1, 1, 8.5), (3, 0, 0, 12.5)] {
            assert!(game.run_command(lp, &format!(
                "summon husk {x} 300 8.5 {{UUID:[I;169,0,0,{n}],NoAI:{no_ai}b,PersistenceRequired:1b,FallFlying:{glide}b,Rotation:[0f,0f],Motion:[0d,0d,0d],equipment:{{chest:{{id:\"minecraft:elytra\",count:1}}}}}}"
            )));
        }
        let indexes: Vec<EntityKey> = (1..=3)
            .map(|n| {
                let id = lp.common.lv
                    .store.iter_live_bases().find_map(|(_, b)| (b.uuid == [169, 0, 0, n]).then(|| b.id.get()))
                    .unwrap();
                entity_key(lp, id).unwrap()
            })
            .collect();
        let main = indexes[0];
        let id = lp.common.lv.store.base(main).unwrap().id.get();
        assert!(mob_synced_ref(&lp.common.lv.store, main).unwrap().fall_flying());
        assert!(
            !mob_synced_ref(&lp.common.lv.store, main).unwrap().no_ai()
                && !lp.common.lv.store.base(main).unwrap().flags.contains(BaseFlags::ON_GROUND)
        );
        let stack = sunrise_sim::mobs::finalize::equipment_stack(
            lp.common.lv.bodies.mobs.get(main).unwrap(),
            sunrise_core::equipment_slot::EquipmentSlot::Chest,
        )
        .unwrap();
        assert!(sunrise_sim::item_sync::can_glide_using(
            &stack,
            "chest",
            game.items()
        ));
        game.level_data.game_time += 1;
        game.update_chunk_tickets(lp);
        assert!(game.entity_ticking_area(lp)(4, 8));
        game.tick_creature_entities(lp).unwrap();
        assert_eq!(lp.common.lv.store.base(main).unwrap().id.get(), id);
        assert_eq!(game.uuid_for(lp, id), [169, 0, 0, 1]);
        assert!(
            mob_synced_ref(&lp.common.lv.store, main).unwrap().fall_flying(),
            "real modeled flag remains eligible after the tick"
        );
        assert_eq!(
            lp.common.lv.store.base(indexes[1]).unwrap().position(),
            Vec3::new(8.5, 300.0, 8.5),
            "NoAI is a stationary control"
        );
        assert!(!mob_synced_ref(&lp.common.lv.store, indexes[2]).unwrap().fall_flying());
        assert_eq!(game.level_data.game_time, 1);
        // Independent fresh Java first-tick values, not native helper output.
        assert_eq!(
            lp.common.lv.store.base(main).unwrap().position(),
            Vec3::new(4.5, 299.9823599996567, 8.501782000017165)
        );
        assert_eq!(
            lp.common.lv.store.base(main).unwrap().velocity,
            Vec3::new(0.0, -0.017640000343322755, 0.0017820000171661376)
        );
    });
    });
}

// Added source/unit control, not part of the frozen dry-air Java runtime pair.
#[test]
#[ignore = "daily"]
fn h169_added_actual_wall_collision_uses_mob_damage_source() {
    with_game(|game| {
        game.with_turn(|game, lp| {
        assert!(game.run_command(lp, "fill 6 298 7 6 303 10 stone"));
        assert!(game.run_command(lp, r#"summon husk 4.5 300 8.5 {UUID:[I;169,0,0,4],PersistenceRequired:1b,FallFlying:1b,Rotation:[-90f,0f],Motion:[2d,0d,0d],equipment:{chest:{id:"minecraft:elytra",count:1}}}"#));
        let id = lp.common.lv
            .store.iter_live_bases().find_map(|(_, b)| (b.uuid == [169, 0, 0, 4]).then(|| b.id.get()))
            .unwrap();
        let index = entity_key(lp, id).unwrap();
        assert!(
            lp.common.lv.bodies.mobs.get(index).unwrap().kind.armor > 0.0,
            "real Husk armor is the bypass control"
        );
        assert_eq!(mob_synced_ref(&lp.common.lv.store, index).unwrap().health(), 20.0);
        game.level_data.game_time += 1;
        game.update_chunk_tickets(lp);
        game.tick_creature_entities(lp).unwrap();
        let m = lp.common.lv.bodies.mobs.get(index).unwrap();
        let base = lp.common.lv.store.base(index).unwrap();
        assert!(base.flags.contains(BaseFlags::HORIZONTAL_COLLISION), "actual wall collision");
        assert!(base.position().x > 4.5 && base.position().x < 6.0);
        assert_eq!(
            base.velocity.x, 0.0,
            "resolved collision, no damage knockback"
        );
        assert_eq!(
            mob_synced_ref(&lp.common.lv.store, index).unwrap().health(),
            3.0,
            "(2 - 0) * 10 - 3, bypassing the real armor"
        );
        let damage = m.last_damage.unwrap().0;
        assert_eq!(damage.kind, sunrise_sim::mobs::DamageKind::FlyIntoWall);
        let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
        assert!(
            damage.has(DamageTypeTag::BypassesArmor, &damage_tags)
                && damage.has(DamageTypeTag::NoKnockback, &damage_tags)
        );
        assert!(
            !damage.has(DamageTypeTag::IsFire, &damage_tags)
                && !damage.has(DamageTypeTag::IsProjectile, &damage_tags)
        );
        assert_eq!(source_damage_type(damage), "minecraft:fly_into_wall");
        assert_eq!(game.uuid_for(lp, id), [169, 0, 0, 4]);
    });
    });
}
