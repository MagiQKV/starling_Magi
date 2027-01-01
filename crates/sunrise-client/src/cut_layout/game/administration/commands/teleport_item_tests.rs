use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
#[cfg(test)]
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay::game::native_entity_refs::tests::{
    prepare_entity_ticking_neighborhood, with_resident_game,
};
use sunrise_gameplay::game::server_side::{ServerAt, ServerTurn};
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_sim::entities::ItemEntity;
use sunrise_sim::store::{base::EntityBase, key::EntityKey};

fn first_item(lp: &ServerTurn) -> (EntityKey, &ItemEntity, &EntityBase) {
    let (key, item) = lp.common.lv.bodies.items.iter().next().unwrap();
    (key, item, lp.common.lv.store.base(key).unwrap())
}

fn first_item_velocity(lp: &ServerTurn) -> Vec3 {
    first_item(lp).2.velocity
}

fn set_first_item_velocity(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    velocity: Vec3,
) {
    let id = first_item(lp).2.id.get();
    game.entity(lp, id)
        .unwrap()
        .set_delta_movement(
            &mut ServerAt { g: game, lp },
            [velocity.x, velocity.y, velocity.z],
        )
        .unwrap();
}

#[test]
#[ignore = "daily"]
fn relative_item_teleports_keep_only_relative_horizontal_motion() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.ui.registries.permission = 4;
            game.spawn_item_own(
                lp,
                sunrise_items::items::ItemStack::new("minecraft:stone", 1),
                [0.0, 64.0, 0.0],
                10,
            );
            set_first_item_velocity(game, lp, Vec3::new(1.0, -2.0, 3.0));
            assert!(game.run_command(lp, "tp @e[type=minecraft:item] ~ 70 12"));
            assert_eq!(first_item_velocity(lp), Vec3::new(1.0, 0.0, 0.0));
            set_first_item_velocity(game, lp, Vec3::new(1.0, -2.0, 3.0));
            assert!(game.run_command(lp, "tp @e[type=minecraft:item] 12 ~ ~"));
            assert_eq!(first_item_velocity(lp), Vec3::new(0.0, 0.0, 3.0));
            assert!(game.run_command(lp, "tp @e[type=minecraft:item] 10 70 10"));
            assert_eq!(first_item_velocity(lp), Vec3::ZERO);
        });
    });
}

/// `/tp` into another level takes an item too (`TeleportCommand` ->
/// `Entity.teleportTo(ServerLevel, ..)` -> `teleportCrossDimension`), and its
/// transition has no delta and no `Relative.DELTA`: the item arrives still.
#[test]
#[ignore = "daily"]
fn an_item_teleported_into_another_level_arrives_there_still() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            game.spawn_item_own(
                lp,
                sunrise_items::items::ItemStack::new("minecraft:stick", 3),
                [0.0, 64.0, 0.0],
                10,
            );
            set_first_item_velocity(game, lp, Vec3::new(1.0, -2.0, 3.0));
            assert!(game.run_command(
                lp,
                "execute in minecraft:the_nether run tp @e[type=minecraft:item] 1.5 70 1.5"
            ));
            game.drain_raised_transfers(lp);
            assert!(lp.common.lv.bodies.items.iter().len() == 0);
            game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                .unwrap();
            assert_eq!(lp.common.lv.bodies.items.iter().len(), 1);
            let (_, item, base) = first_item(lp);
            assert_eq!(
                (&*item.stack.item, item.stack.count),
                ("minecraft:stick", 3)
            );
            assert_eq!(base.position(), Vec3::new(1.5, 70.0, 1.5));
            assert_eq!(base.velocity, Vec3::ZERO);
        });
    });
}

#[test]
#[ignore = "daily"]
fn portal_arrival_effects_command_items_merge_immediately() {
    run_portal_arrival_effects_command_items_merge_immediately();
}

pub(crate) fn run_portal_arrival_effects_command_items_merge_immediately() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            game.spawn_item_own(
                lp,
                sunrise_items::items::ItemStack::new("minecraft:stick", 5),
                [0.5, 70.0, 0.5],
                10,
            );
            let (key, _, base) = first_item(lp);
            let incoming_id = base.id.get();
            let incoming = lp.common.lv.bodies.items.get_mut(key).unwrap();
            (incoming.age, incoming.pickup_delay) = (7, 30);
            let incoming_uuid = game.uuid_for(lp, incoming_id);
            game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                .unwrap();
            prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
            game.spawn_item_own(
                lp,
                sunrise_items::items::ItemStack::new("minecraft:stick", 3),
                [1.5, 70.0, 1.5],
                10,
            );
            let (key, _, _) = first_item(lp);
            lp.common.lv.bodies.items.get_mut(key).unwrap().age = 41;
            game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                .unwrap();
            assert!(game.run_command(
                lp,
                "execute in minecraft:the_nether run tp @e[type=minecraft:item] 1.5 70 1.5"
            ));
            game.drain_raised_transfers(lp);
            assert!(lp.common.lv.bodies.items.iter().len() == 0);
            game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                .unwrap();
            assert_eq!(lp.common.lv.bodies.items.iter().len(), 1);
            let (_, item, base) = first_item(lp);
            assert_eq!((item.stack.count, item.age, item.pickup_delay), (8, 7, 30));
            assert_eq!(base.velocity, Vec3::ZERO);
            assert_eq!(base.tick_count, 0);
            assert_eq!(base.uuid, incoming_uuid);
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
