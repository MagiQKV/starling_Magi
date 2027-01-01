#![cfg(test)]
use mod_api::EntityRef;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_items::items::ItemStack;

use sunrise_gameplay_common::game::native_item_entity_refs::NativeItemEntityRefsGameExt1 as _;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use mod_api::EntityServerScope;
    use sunrise_gameplay::game::native_hooks::general_entity_tick::GeneralTickAccess;
    use sunrise_gameplay::game::server_side::entity_io::admit_loaded_body;
    use sunrise_gameplay_common::game::general::GeneralRow;
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
    use sunrise_sim::store::cold::ColdBase;
    use sunrise_sim::store::entity_store::FamilyBody;
    use {
        sunrise_gameplay::game::native_entity_refs::tests::with_game,
        sunrise_gameplay_common::game::api_values::test_snapshot,
    };

    #[test]
    #[ignore = "daily"]
    fn general_subject_and_host_writes_commit_or_abort_together() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::native_hooks_server::general_entity_tick::tests::general_subject_and_host_writes_commit_or_abort_together",
            || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        game.options.dedicated = Some(Vec::new());
                        sunrise_gameplay_common::game::test_fixtures::fixture_resident_column(
                            &mut lp.common.lv.world,
                            (0, 0),
                        );
                        game.spawn_item(
                            lp,
                            ItemStack::new("minecraft:stick", 1),
                            [0.0; 3],
                            [0.0; 3],
                            0,
                        );
                        let peer = game
                            .item_entity(lp, game.entity(lp, game.server.next_entity).unwrap())
                            .unwrap();
                        game.server.next_entity += 1;
                        let id = game.server.next_entity;
                        let epoch = game.native_lifecycle.epoch().unwrap();
                        let position = Vec3::ZERO;
                        let mut base = EntityBase::new(
                            mod_api::EntityId::new(id).unwrap(),
                            mod_api::__private::entity_types::MARKER,
                            [1, 2, 3, 4],
                            position,
                            DEFAULT_MAX_AIR,
                        );
                        base.velocity = Vec3::new(1.0, 2.0, 3.0);
                        let row = GeneralRow {
                            uuid: [1, 2, 3, 4],
                            type_slot: 0,
                            previous: position,
                            rotation: [4.0, 5.0],
                            previous_rotation: [4.0, 5.0],
                            owner: None,
                            fall_distance: 6.0,
                            custom_name: None,
                            custom_name_visible: false,
                            base: Default::default(),
                            on_ground: false,
                            tick_count: 0,
                            no_physics: false,
                            horizontal_collision: false,
                            vertical_collision: false,
                            vertical_collision_below: false,
                            fluids: Default::default(),
                            under_water: false,
                            payload_version: 1,
                            payload_bytes: Vec::new(),
                            boarding_cooldown: 0,
                            attachment_lifetime: Default::default(),
                        };
                        let bounds = row.bounds_at(position);
                        let general_key = admit_loaded_body(
                            game,
                            lp,
                            base,
                            ColdBase::new(),
                            bounds,
                            FamilyBody::for_kind(mod_api::__private::entity_types::MARKER),
                            &[],
                            true,
                            move |bodies, key| {
                                bodies.general.insert(key, row);
                            },
                        )
                        .unwrap();
                        let stack = test_snapshot(&ItemStack::new("minecraft:stick", 2));
                        for commit in [false, true] {
                            let mut access = GeneralTickAccess::new(
                                lp,
                                game,
                                EntityRef::new(
                                    epoch,
                                    mod_api::EntityId::new(id).unwrap(),
                                    mod_api::Incarnation::ENTITY,
                                ),
                                "test:robot",
                                None,
                            );
                            let mut scope = EntityServerScope::new(&mut access);
                            let result = scope.transaction(|scope, _| {
                                assert_eq!(
                                    scope.with_view(|mut view| view.set_delta_movement([7.0; 3])),
                                    Some(true)
                                );
                                scope
                                    .transaction(|scope, _| {
                                        scope
                                            .with_view(|mut view| {
                                                assert!(view.set_delta_movement([8.0; 3]));
                                                assert!(view.set_rotation(9.0, 10.0));
                                                view.reset_fall_distance();
                                            })
                                            .unwrap();
                                        assert_eq!(
                                            peer.set_stack(scope.host(), Some(stack.clone())),
                                            Ok(true)
                                        );
                                        Ok::<_, ()>(())
                                    })
                                    .unwrap();
                                commit.then_some(()).ok_or(())
                            });
                            assert_eq!(
                                result,
                                commit
                                    .then_some(())
                                    .ok_or(mod_api::TransactionError::Aborted(()))
                            );
                            let row = lp.common.lv.bodies.general.get(general_key).unwrap();
                            let velocity = lp.common.lv.store.base(general_key).unwrap().velocity;
                            let item_count = lp
                                .common
                                .lv
                                .bodies
                                .items
                                .iter()
                                .next()
                                .unwrap()
                                .1
                                .stack
                                .count;
                            assert_eq!(
                                (
                                    velocity.components(),
                                    row.rotation,
                                    row.fall_distance,
                                    item_count
                                ),
                                if commit {
                                    ([8.0; 3], [9.0, 10.0], 0.0, 2)
                                } else {
                                    ([1.0, 2.0, 3.0], [4.0, 5.0], 6.0, 1)
                                }
                            );
                        }
                    })
                })
            },
        );
    }
}
