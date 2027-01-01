use sunrise_core::geometry::Vec3;
// Test module extracted without changing its logical path.
use sunrise_core::nbt::parse_snbt;
use sunrise_gameplay_common::game::BlockEntity;
use sunrise_gameplay_common::game::commands_common::Target;
use {
    crate::game::load_resources, crate::settings::Settings, sunrise_gameplay_common::game::Options,
    sunrise_gameplay_common::game::Progress,
};

#[test]
#[ignore = "daily"]
fn kill_spills_explicit_vehicle_contents_after_menu_writeback() {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {game.build_registries();
    game.set_allow_commands(true);
    let clock = game.level_data.game_time;
    let mut differences = Vec::new();
    for (index, kind) in [
        "oak_chest_boat",
        "bamboo_chest_raft",
        "chest_minecart",
        "hopper_minecart",
        "oak_boat",
    ]
    .iter()
    .enumerate()
    {
        let uuid = [51, 0, 0, index as i32 + 1];
        let source = r#"{Pos:[5.25d,200d,4.75d],NoGravity:1b,Items:[{Slot:0b,id:"minecraft:diamond",count:3,components:{"minecraft:custom_data":{h051:1}}},{Slot:1b,id:"minecraft:dirt",count:5},{Slot:2b,id:"minecraft:stick",count:7}]}"#.to_string();
        let (tag, _) = parse_snbt(&source).unwrap();
        let boat = kind.contains("boat") || kind.contains("raft");
        if boat {
            game.load_boat(lp, tag, Some(uuid), &format!("minecraft:{kind}"));
        } else {
            game.load_cart(lp, tag, Some(uuid), &format!("minecraft:{kind}"));
        }
        let body_key = lp
            .common
            .lv
            .store
            .by_uuid(sunrise_sim::lan::playerdata::ints_uuid(uuid))
            .and_then(|occupant| occupant.entity_key())
            .unwrap();
        let id = lp.common.lv.store.base(body_key).unwrap().id.get();
        let mut slots = if boat {
            assert_eq!(
                lp.common.lv.store.base(body_key).unwrap().position(),
                Vec3::new(5.25, 200.0, 4.75)
            );
            lp.common.lv.bodies.boats.get(body_key).unwrap().items.clone()
        } else {
            lp.common.lv.bodies.carts.get(body_key).unwrap().items.clone()
        };
        let container = index < 4;
        assert_eq!(
            slots.iter().flatten().map(|s| s.count).sum::<u32>(),
            if container { 15 } else { 0 }
        );
        let target = if boat {
            Target::Boat(id)
        } else {
            Target::Cart(id)
        };
        assert_eq!(
            game.command_target_nbt(lp, target).unwrap().get("UUID"),
            Some(&sunrise_core::nbt::Tag::IntArray(uuid.to_vec()))
        );
        // The active menu's actual edited slot must win over the older model.
        let key = (
            i32::MAX - 15,
            sunrise_gameplay_common::game::minecarts::CART_KEY_Y,
            id as i32,
        );
        if container {
            slots[0].as_mut().unwrap().count = 4;
            lp.common.lv
                .world
                .block_entities
                .insert(key, BlockEntity::Chest(slots.clone()));
            lp.common.pl.container = Some(key);
        }
        let old_items: Vec<_> = lp.common.lv.bodies.items.iter().map(|(key, _)| key).collect();
        let actor = format!("00000033-0000-0000-0000-{:012x}", index + 1);
        assert!(
            game.run_command(lp, &format!("kill {actor}")),
            "{kind}: actual command admitted"
        );
        assert!(!lp.common.lv.bodies.boats.contains(body_key));
        assert!(!lp.common.lv.bodies.carts.contains(body_key));
        assert!(!lp.common.lv.world.block_entities.contains_key(&key));
        assert_ne!(lp.common.pl.container, Some(key));
        let dropped: Vec<_> = lp
            .common
            .lv
            .bodies
            .items
            .iter()
            .filter(|(key, _)| !old_items.contains(key))
            .map(|(_, item)| item)
            .collect();
        let expected: Vec<_> = slots.into_iter().flatten().collect();
        if dropped.len() != expected.len()
            || expected
                .iter()
                .any(|s| !dropped.iter().any(|d| &d.stack == s))
        {
            differences.push(format!(
                "{kind}: expected {expected:?}, actual {:?}",
                dropped.iter().map(|d| &d.stack).collect::<Vec<_>>()
            ));
        }
    }
    assert_eq!(game.level_data.game_time, clock);
    assert!(
        differences.is_empty(),
        "kill must spill authoritative explicit contents: {differences:#?}"
    );});
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
