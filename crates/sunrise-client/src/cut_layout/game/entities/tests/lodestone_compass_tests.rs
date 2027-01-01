//! Lodestone compasses: `ItemFrameRenderer.extractRenderState` hands the frame
//! entity to the item model, so a framed compass's needle reads the frame's
//! position and yaw; and only `CompassItem.inventoryTick` ticks a
//! `LodestoneTracker`, so any other item carrying the component keeps it.
#[cfg(feature = "client")]
use crate::game::{Audio, Settings, load_resources};
use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_items::items::ItemStack;
#[cfg(feature = "client")]
use sunrise_sim::entities::ItemFrame;
#[cfg(feature = "client")]
use {
    sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    sunrise_gameplay_common::game::execution_role,
};

/// The lodestone at `pos` (the `target` of a `LodestoneTracker`).
fn tracker(pos: [i32; 3]) -> Tag {
    Tag::compound([(
        "target",
        Tag::compound([
            ("dimension", Tag::String("minecraft:overworld".into())),
            ("pos", Tag::IntArray(pos.to_vec())),
        ]),
    )])
}

/// A frame holding a lodestone compass aimed at `5 70 16`.
#[cfg(feature = "client")]
fn framed_compass(pos: [i32; 3], facing: u8, rotation: i8) -> ItemFrame {
    let mut compass = ItemStack::new("minecraft:compass", 1);
    compass
        .data_mut()
        .set_other("minecraft:lodestone_tracker", Some(tracker([5, 70, 16])));
    ItemFrame {
        pos,
        facing,
        glow: false,
        item: Some(compass),
        rotation,
        drop_chance: 1.0,
        fixed: false,
        invisible: false,
        check_interval: 0,
        ticks: 0,
        attachment_lifetime: Default::default(),
        custom_name: None,
    }
}

/// A game with the client's item definitions and atlas: resolving a stack to
/// its model needs both, and `server_game` loads neither.
#[cfg(feature = "client")]
fn client_game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_client_gameplay::game::ClientGame<'a> {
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
        sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::Client;
    let res = &*resources.insert(loaded.resources);
    sunrise_client_gameplay::game::ClientGame::new(
        res,
        loaded.client_res.unwrap(),
        loaded.pack,
        loaded.client_pack.unwrap(),
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&sunrise_assets::resource_source::ResourceSource::directory(
            root,
        )),
        None,
        sunrise_gameplay::game::server_side::integrated::serve,
        sunrise_gameplay::game::server_side::integrated::run_component_harness_on_server,
        crate::game::session_verifier(),
        crate::game::profile_resolver,
    )
    .unwrap()
}

/// The `item/compass_NN` sprite the renderer draws for the frame's item: the
/// item quad's four atlas corners fall inside exactly one of the 32 compass
/// sprites `compass.json` dispatches over.
#[cfg(feature = "client")]
fn drawn_needle(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    wire: u32,
    frame: ItemFrame,
) -> String {
    lp.common.lv.bodies.item_frames = Default::default();
    let at = sunrise_gameplay_common::game::frames_common::center(&frame);
    let (lo, hi) = frame.bounds();
    let bounds = sunrise_core::geometry::Aabb::new(
        sunrise_core::geometry::Vec3::new(lo[0], lo[1], lo[2]),
        sunrise_core::geometry::Vec3::new(hi[0], hi[1], hi[2]),
    );
    let key = game.admit_object_replica(
        lp,
        wire,
        mod_api::__private::entity_types::ITEM_FRAME,
        sunrise_core::geometry::Vec3::new(at[0], at[1], at[2]),
        [0.0, 0.0],
        bounds,
    );
    lp.common.lv.bodies.item_frames.insert(key, frame);
    // The camera sits at the frame, so the frame passes `shouldRender`.
    let camera = glam::DVec3::from(at);
    let mut out = Vec::new();
    game.frame_geometry(lp, camera, 0.0, &mut out);
    let near =
        |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1.0e-5 && (a[1] - b[1]).abs() < 1.0e-5;
    let drawn: Vec<&str> = game
        .client
        .gui
        .atlas
        .sprites
        .iter()
        .filter(|(name, rect)| {
            name.starts_with("item/compass_")
                && [
                    [rect.u0, rect.v0],
                    [rect.u0, rect.v1],
                    [rect.u1, rect.v0],
                    [rect.u1, rect.v1],
                ]
                .iter()
                .all(|corner| out.iter().any(|v| near(v.uv, *corner)))
        })
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(drawn.len(), 1, "the frame's item drew {drawn:?}");
    drawn[0].to_owned()
}

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn a_framed_lodestone_compass_needle_turns_with_its_frame() {
    let mut resources = None;
    let mut game = client_game(&mut resources);
    // `ItemFrame.position` is the block's centre, 0.46875 back along the
    // facing; `getVisualRotationYInDegrees` is 180 + the direction's 2D data
    // value * 90 + the item's rotation * 45. The lodestone at 5 70 16 is
    // south of the frames on the wall at z = 0.
    //
    // Facing south, `CompassAngleState` turns the yaw fraction (0.5) and the
    // angle to the lodestone's centre (0.25) into 0.5 - (0.5 - 0.25 - 0.25) =
    // 0.5, and the 32-step dispatch at 0.5 * 32 = 16 picks compass_00.
    let south = framed_compass([5, 64, 1], 3, 0);
    game.with_here(|game, lp| {
        assert_eq!(drawn_needle(game, lp, 1, south), "item/compass_00");
        // Facing north instead: the yaw fraction drops to 0, the rotation to 0.
        let north = framed_compass([5, 64, 1], 2, 0);
        assert_eq!(drawn_needle(game, lp, 2, north), "item/compass_16");
        // A frame east of the lodestone: the angle opens up to 0.5305, so
        // 0.5305 * 32 = 16.98 clears the 16.5 threshold and picks compass_01.
        let east = framed_compass([8, 64, 1], 3, 0);
        assert_eq!(drawn_needle(game, lp, 3, east), "item/compass_01");
        // The frame's own item rotation turns it too: one 45 degree step takes the
        // yaw to -135, its fraction to 0.625, the rotation to 0.375, and
        // 0.375 * 32 = 12 clears the 11.5 threshold to pick compass_28.
        let rotated = framed_compass([5, 64, 1], 3, 1);
        assert_eq!(drawn_needle(game, lp, 4, rotated), "item/compass_28");
    });
}

#[test]
#[ignore = "daily"]
fn only_a_compass_ticks_its_lodestone_tracker() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    // The resident chunk (0, 0) holds no lodestone at 5 70 5: the target is gone.
    game.with_turn(|game, lp| {
        for (slot, item) in [(0, "minecraft:stick"), (1, "minecraft:compass")] {
            let mut stack = ItemStack::new(item, 1);
            stack
                .data_mut()
                .set_other("minecraft:lodestone_tracker", Some(tracker([5, 70, 5])));
            *game.stack_in_mut(&mut lp.common, slot) = Some(stack);
        }
        game.tick_lodestone_compasses(lp);
        let target = |slot: usize| {
            game.stack_in(&lp.common, slot)
                .and_then(|stack| stack.data())
                .and_then(|data| data.other("minecraft:lodestone_tracker"))
                .and_then(|tracker| tracker.get("target"))
                .and_then(|target| target.get("pos").cloned())
        };
        // `Item.inventoryTick` is empty: a stick keeps what it carries.
        assert_eq!(target(0), Some(Tag::IntArray(vec![5, 70, 5])));
        // `CompassItem.inventoryTick` -> `LodestoneTracker.tick` clears it.
        assert_eq!(target(1), None);
    });
}
