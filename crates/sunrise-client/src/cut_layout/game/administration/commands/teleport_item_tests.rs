use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
#[cfg(test)]
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay::game::native_entity_refs::tests::{
    prepare_entity_ticking_neighborhood, with_resident_game,
};

#[test]
#[ignore = "daily"]
fn relative_item_teleports_keep_only_relative_horizontal_motion() {
    with_game(|game| {
        game.ui.registries.permission = 4;
        game.spawn_item_own(
            sunrise_items::items::ItemStack::new("minecraft:stone", 1),
            [0.0, 64.0, 0.0],
            10,
        );
        game.entities.dropped[0].core.velocity = Vec3::new(1.0, -2.0, 3.0);
        assert!(game.run_command("tp @e[type=minecraft:item] ~ 70 12"));
        assert_eq!(
            game.entities.dropped[0].core.velocity,
            Vec3::new(1.0, 0.0, 0.0)
        );
        game.entities.dropped[0].core.velocity = Vec3::new(1.0, -2.0, 3.0);
        assert!(game.run_command("tp @e[type=minecraft:item] 12 ~ ~"));
        assert_eq!(
            game.entities.dropped[0].core.velocity,
            Vec3::new(0.0, 0.0, 3.0)
        );
        assert!(game.run_command("tp @e[type=minecraft:item] 10 70 10"));
        assert_eq!(game.entities.dropped[0].core.velocity, Vec3::ZERO);
    });
}

/// `/tp` into another level takes an item too (`TeleportCommand` ->
/// `Entity.teleportTo(ServerLevel, ..)` -> `teleportCrossDimension`), and its
/// transition has no delta and no `Relative.DELTA`: the item arrives still.
#[test]
#[ignore = "daily"]
fn an_item_teleported_into_another_level_arrives_there_still() {
    with_resident_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        game.spawn_item_own(
            sunrise_items::items::ItemStack::new("minecraft:stick", 3),
            [0.0, 64.0, 0.0],
            10,
        );
        game.entities.dropped[0].core.velocity = Vec3::new(1.0, -2.0, 3.0);
        assert!(game.run_command(
            "execute in minecraft:the_nether run tp @e[type=minecraft:item] 1.5 70 1.5"
        ));
        assert!(game.entities.dropped.is_empty());
        game.enter_level(sunrise_gameplay_common::game::Dim::Nether)
            .unwrap();
        assert_eq!(game.entities.dropped.len(), 1);
        let item = &game.entities.dropped[0];
        assert_eq!(
            (&*item.stack.item, item.stack.count),
            ("minecraft:stick", 3)
        );
        assert_eq!(item.core.position, Vec3::new(1.5, 70.0, 1.5));
        assert_eq!(item.core.velocity, Vec3::ZERO);
    });
}

#[test]
#[ignore = "daily"]
fn portal_arrival_effects_command_items_merge_immediately() {
    run_portal_arrival_effects_command_items_merge_immediately();
}

pub(crate) fn run_portal_arrival_effects_command_items_merge_immediately() {
    with_resident_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        game.spawn_item_own(
            sunrise_items::items::ItemStack::new("minecraft:stick", 5),
            [0.5, 70.0, 0.5],
            10,
        );
        game.entities.dropped[0].age = 7;
        game.entities.dropped[0].pickup_delay = 30;
        let incoming_uuid = game.uuid_for(game.entities.dropped[0].core.id);
        game.enter_level(sunrise_gameplay_common::game::Dim::Nether)
            .unwrap();
        prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 0));
        game.spawn_item_own(
            sunrise_items::items::ItemStack::new("minecraft:stick", 3),
            [1.5, 70.0, 1.5],
            10,
        );
        game.entities.dropped[0].age = 41;
        game.enter_level(sunrise_gameplay_common::game::Dim::Overworld)
            .unwrap();
        assert!(game.run_command(
            "execute in minecraft:the_nether run tp @e[type=minecraft:item] 1.5 70 1.5"
        ));
        assert!(game.entities.dropped.is_empty());
        game.enter_level(sunrise_gameplay_common::game::Dim::Nether)
            .unwrap();
        assert_eq!(game.entities.dropped.len(), 1);
        let item = &game.entities.dropped[0];
        assert_eq!((item.stack.count, item.age, item.pickup_delay), (8, 7, 30));
        assert_eq!(item.core.velocity, Vec3::ZERO);
        assert_eq!(item.ticks, 0);
        assert_eq!(game.persist.uuids.get(&item.core.id), Some(&incoming_uuid));
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
