//! `LivingEntity.aiStep` -> `EntityEquipment.tick` -> `CompassItem.inventoryTick` for mobs, and
//! the compass-only rule a player's `Inventory.tick` shares with them (#3221).
use sunrise_core::{geometry::Vec3, nbt::Tag, position::BlockPos};
use sunrise_items::items::ItemStack;
use sunrise_sim::motion::PlayerMotion;

const UUID_HIGH: i32 = 3221;

/// A server with chunk (0, 0) loaded and entity-ticking, a stone floor at y 63 and lodestones
/// at (5, 64, 5) and (7, 64, 7).
fn lodestone_world(
    resources: &mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'_> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        game.level.health = 20.0;
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(14.5, 64.0, 14.5)));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command(lp, "forceload add 0 0"));
        assert!(game.run_command(lp, "fill 0 63 0 15 63 15 stone"));
        assert!(game.run_command(lp, "setblock 5 64 5 lodestone"));
        assert!(game.run_command(lp, "setblock 7 64 7 lodestone"));
    });
    fixture
}

fn tracker(dimension: &str, pos: [i32; 3]) -> String {
    let [x, y, z] = pos;
    format!(
        "minecraft:lodestone_tracker={{target:{{dimension:\"{dimension}\",pos:[I;{x},{y},{z}]}},tracked:true}}"
    )
}

/// The stack's `minecraft:lodestone_tracker`.
fn lodestone_tracker(stack: &ItemStack) -> &Tag {
    stack
        .data()
        .and_then(|d| d.other("minecraft:lodestone_tracker"))
        .expect("the stack keeps its lodestone_tracker")
}

/// `{target: {dimension, pos}}` of a tracker, as vanilla's codec writes it.
fn target(stack: &ItemStack) -> Option<(String, Vec<i32>)> {
    let target = lodestone_tracker(stack).get("target")?;
    let dimension =
        sunrise_sim::save::text(target.get("dimension")).expect("a target with a dimension");
    let Some(Tag::IntArray(pos)) = target.get("pos") else {
        panic!("a target without a pos");
    };
    Some((dimension.to_string(), pos.clone()))
}

/// `tracked` reads true when it is left out (`Codec.BOOL.optionalFieldOf("tracked", true)`).
fn tracked(stack: &ItemStack) -> bool {
    sunrise_sim::save::number(lodestone_tracker(stack).get("tracked")).is_none_or(|v| v != 0)
}

#[test]
#[ignore = "daily"]
fn a_mobs_compass_loses_a_broken_lodestone_and_keeps_the_others() {
    let mut resources = None;
    let mut fixture = lodestone_world(&mut resources);
    let game = fixture.game_mut();
    // A monster can't be summoned on peaceful.
    game.with_turn(|game, lp| {assert!(game.run_command(lp, "difficulty easy"));
    let overworld = "minecraft:overworld";
    let nether = "minecraft:the_nether";
    // n, held compass's target, worn (head) compass's target.
    let zombies = [
        (1, (overworld, [5, 64, 5]), Some((overworld, [5, 64, 5]))),
        (2, (overworld, [7, 64, 7]), None),
        (3, (nether, [5, 64, 5]), None),
    ];
    let mut ids = Vec::new();
    for (n, (dim, pos), head) in zombies {
        let x = f64::from(n * 2) + 0.5;
        assert!(game.run_command(lp, &format!(
            "summon zombie {x} 64.0 2.5 {{UUID:[I;{UUID_HIGH},0,0,{n}],NoAI:1b,PersistenceRequired:1b,Silent:1b}}"
        )));
        let who = format!("00000c95-0000-0000-0000-{n:012x}");
        assert!(game.run_command(lp, &format!(
            "item replace entity {who} weapon.mainhand with compass[{}] 1",
            tracker(dim, pos)
        )));
        if let Some((dim, pos)) = head {
            assert!(game.run_command(lp, &format!(
                "item replace entity {who} armor.head with compass[{}] 1",
                tracker(dim, pos)
            )));
        }
        let id = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, _)| lp.common.lv.store.base(key))
            .map(|base| base.id.get())
            .find(|&id| sunrise_gameplay_common::game::commands_common::entity_uuid_of(&lp.common.lv.store, id) == Some([UUID_HIGH, 0, 0, n]))
            .expect("the summoned zombie");
        ids.push((n, id));
    }
    assert!(game.run_command(lp, "setblock 5 64 5 stone"));
    assert!(game.entity_ticking_area(lp)(2, 2));
    game.tick_creature_entities(lp).unwrap();
    let slot = |id: u32, slot: usize| -> ItemStack {
        let key = lp
            .common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id).unwrap())
            .and_then(|occupant| occupant.entity_key())
            .unwrap();
        let m = lp.common.lv.bodies.mobs.get(key).unwrap();
        m.extra.equipment[slot]
            .clone()
            .expect("the zombie keeps its compass")
    };
    for &(_, id) in &ids {
        let key = lp
            .common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id).unwrap())
            .and_then(|occupant| occupant.entity_key())
            .unwrap();
        assert!(
            lp.lv.was_ticked(&lp.common.lv.bodies, key),
            "the zombie ticked"
        );
    }
    let mainhand = sunrise_items::equipment::MAINHAND;
    let head = sunrise_items::equipment::HEAD;
    // `new LodestoneTracker(Optional.empty(), true)`: the target goes, tracking stays.
    for s in [slot(ids[0].1, mainhand), slot(ids[0].1, head)] {
        assert_eq!(&*s.item, "minecraft:compass");
        assert_eq!(target(&s), None);
        assert!(tracked(&s));
    }
    // The lodestone at (7, 64, 7) is still there.
    assert_eq!(
        target(&slot(ids[1].1, mainhand)),
        Some((overworld.to_owned(), vec![7, 64, 7]))
    );
    // `LodestoneTracker.tick` leaves a target in another dimension alone.
    assert_eq!(
        target(&slot(ids[2].1, mainhand)),
        Some((nether.to_owned(), vec![5, 64, 5]))
    );});
}

#[test]
#[ignore = "daily"]
fn a_players_non_compass_keeps_its_lodestone_tracker() {
    let mut resources = None;
    let mut fixture = lodestone_world(&mut resources);
    let game = fixture.game_mut();
    let target_5 = tracker("minecraft:overworld", [5, 64, 5]);
    game.with_turn(|game, lp| {
        assert!(game.run_command(
            lp,
            &format!("item replace entity @s weapon.mainhand with stick[{target_5}] 1")
        ));
        assert!(game.run_command(
            lp,
            &format!("item replace entity @s weapon.offhand with compass[{target_5}] 1")
        ));
        assert!(game.run_command(lp, "setblock 5 64 5 stone"));
        game.tick_lodestone_compasses(lp);
        let held = game.stack_in(&lp.common, 0).unwrap();
        assert_eq!(&*held.item, "minecraft:stick");
        // Only `CompassItem` overrides `inventoryTick` with `LodestoneTracker.tick`.
        assert_eq!(
            target(held),
            Some(("minecraft:overworld".to_owned(), vec![5, 64, 5]))
        );
        let offhand = game
            .stack_in(&lp.common, sunrise_gameplay::game::shield::OFFHAND_SLOT)
            .unwrap();
        assert_eq!(target(offhand), None);
        assert!(tracked(offhand));
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
