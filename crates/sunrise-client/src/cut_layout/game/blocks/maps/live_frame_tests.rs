use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::maps::{Framed, Key, map_id};
use sunrise_items::items::ItemStack;
use {
    crate::game::load_resources, crate::settings::Settings, sunrise_gameplay_common::game::Options,
    sunrise_gameplay_common::game::Progress,
    sunrise_gameplay_common::game::commands_common::Target,
};

#[test]
#[ignore = "daily"]
fn live_frame_item_adoption_detaches_only_a_changed_old_stack() {
    frame_adoption(false);
}

#[test]
#[ignore = "daily"]
fn live_glow_frame_adoption_keeps_type_without_saved_id() {
    frame_adoption(true);
}

fn frame_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn frame_adoption(glow_first: bool) {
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
    game.with_turn(|game, lp| {
        game.build_registries();
        lp.common
            .pl
            .player
            .set_live(sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                sunrise_core::geometry::Vec3::new(4.5, 100.0, 4.5),
            ));
        lp.common.pl.creative = false;
        let empty = ItemStack::new("minecraft:map", 1);
        *game.held_mut(&mut lp.common) = Some(empty.clone());
        assert!(game.use_empty_map(lp, &empty));
        let stack = game.held(&lp.common).unwrap().clone();
        assert_eq!(map_id(&stack), Some(0));
        for (n, kind) in [
            (1, "minecraft:item_frame"),
            (2, "minecraft:glow_item_frame"),
        ] {
            let tag = Tag::compound([
                ("id", Tag::String(kind.into())),
                ("UUID", Tag::IntArray(vec![317, 1, 0, n])),
                ("block_pos", Tag::IntArray(vec![10 + n, 101, 5])),
                ("Facing", Tag::Byte(5)),
                ("ItemRotation", Tag::Byte(3)),
                (
                    "Item",
                    sunrise_sim::save::item_to_nbt(
                        &ItemStack {
                            count: 2,
                            ..stack.clone()
                        },
                        &Default::default(),
                    ),
                ),
            ]);
            game.load_item_frame(lp, tag, Some([317, 1, 0, n]));
        }
        let mut ids: Vec<u32> = lp
            .common
            .lv
            .bodies
            .item_frames
            .iter()
            .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
            .collect();
        if glow_first {
            ids.reverse();
        }
        for &id in &ids {
            let frame = lp
                .common
                .lv
                .bodies
                .item_frames
                .get(frame_key(lp, id).unwrap())
                .unwrap()
                .clone();
            assert_eq!(frame.item.as_ref().unwrap().count, 1);
            game.map(0).unwrap().tick_framed(
                1,
                0,
                false,
                false,
                Framed {
                    pos: frame.pos,
                    facing: frame.facing,
                    id: id as i32,
                },
            );
        }
        assert_eq!(game.map(0).unwrap().frames.len(), 2);
        for &id in &ids {
            for change in ["rotation", "unchanged", "components", "count", "empty"] {
                let frame = lp
                    .common
                    .lv
                    .bodies
                    .item_frames
                    .get(frame_key(lp, id).unwrap())
                    .unwrap()
                    .clone();
                let mut tag = sunrise_sim::entity_nbt::item_frame_to_nbt(
                    &frame,
                    sunrise_gameplay_common::game::commands_common::entity_uuid_of(
                        &lp.common.lv.store,
                        id,
                    )
                    .unwrap(),
                    None,
                    &Default::default(),
                );
                let Tag::Compound(fields) = &mut tag else {
                    unreachable!()
                };
                // Live command data omits the entity id before adoption.
                fields.remove(&"id".into());
                match change {
                    "rotation" => {
                        fields.insert("ItemRotation".into(), Tag::Byte(4));
                    }
                    "components" | "count" => {
                        let mut next = stack.clone();
                        if change == "count" {
                            next.count = 2;
                        } else {
                            next.damage = 1;
                        }
                        fields.insert(
                            "Item".into(),
                            sunrise_sim::save::item_to_nbt(&next, &Default::default()),
                        );
                    }
                    "empty" => {
                        fields.remove(&"Item".into());
                    }
                    _ => {}
                }
                game.apply_entity_nbt(lp, Target::Frame(id), tag).unwrap();
                let adopted = lp
                    .common
                    .lv
                    .bodies
                    .item_frames
                    .get(frame_key(lp, id).unwrap())
                    .unwrap();
                assert_eq!(
                    adopted.kind(),
                    frame.kind(),
                    "{change}: immutable frame type"
                );
                assert_eq!(
                    adopted.item.as_ref().map(|s| s.count),
                    (change != "empty").then_some(1),
                    "{change}: an adopted frame stack holds one item"
                );
                let retained = matches!(change, "unchanged" | "rotation");
                let map = game.map(0).unwrap();
                assert_eq!(
                    map.frames.iter().any(|f| f.entity_id == id as i32),
                    retained,
                    "{change}: old saved frame association"
                );
                assert_eq!(
                    map.decorations
                        .iter()
                        .any(|d| d.key == Key::Frame(id as i32)),
                    retained,
                    "{change}: old frame decoration"
                );
                let other = ids.iter().copied().find(|&other| other != id).unwrap();
                assert!(map.frames.iter().any(|f| f.entity_id == other as i32));
                // Re-establish the actual production map association for the next independent write.
                let key = frame_key(lp, id).unwrap();
                let frame = lp.common.lv.bodies.item_frames.get_mut(key).unwrap();
                frame.item = Some(stack.clone());
                let f = Framed {
                    pos: frame.pos,
                    facing: frame.facing,
                    id: id as i32,
                };
                game.map(0).unwrap().tick_framed(1, 0, false, false, f);
            }
        }
    })
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
