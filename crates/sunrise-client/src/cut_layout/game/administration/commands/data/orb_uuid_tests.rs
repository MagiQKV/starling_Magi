// Same logical test module, kept in its own file.
use crate::game::load_resources;
use crate::settings::Settings;
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::commands_common::Target;
use {sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress};

#[test]
#[ignore = "daily"]
fn saved_orb_uuid_comes_from_registered_identity_without_or_despite_raw() {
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
        let uuid = [0, 0, 0, 2];
        let tag = Tag::compound([
            ("UUID", Tag::IntArray(uuid.to_vec())),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(4.5_f64.to_bits()),
                    Tag::Double(200.0_f64.to_bits()),
                    Tag::Double(4.5_f64.to_bits()),
                ]),
            ),
            ("Value", Tag::Short(1)),
            ("Age", Tag::Short(0)),
            ("Health", Tag::Short(5)),
            ("NoGravity", Tag::Byte(1)),
        ]);
        game.load_orb(lp, tag, Some(uuid));
        assert_eq!(lp.common.lv.bodies.orbs.iter().len(), 1);
        let (key, _) = lp.common.lv.bodies.orbs.iter().next().unwrap();
        let id = lp.common.lv.store.base(key).unwrap().id.get();
        assert_eq!(
            sunrise_gameplay_common::game::commands_common::entity_uuid_of(&lp.common.lv.store, id),
            Some(uuid)
        );
        let time = game.level_data.game_time;
        for raw in [
            None,
            Some(Tag::compound([("UUID", Tag::IntArray(vec![9, 9, 9, 9]))])),
        ] {
            game.replace_persist_raw(lp, id, raw.clone());
            for _ in 0..3 {
                let saved = game.entity_nbt_in_level(lp, Target::Orb(id)).unwrap();
                assert_eq!(saved.get("UUID"), Some(&Tag::IntArray(uuid.to_vec())));
                assert_eq!(
                    sunrise_gameplay_common::game::commands_common::entity_uuid_of(
                        &lp.common.lv.store,
                        id
                    ),
                    Some(uuid)
                );
                assert_eq!(game.common.persist_raw(&lp.common, id), raw.as_ref());
                assert_eq!(game.level_data.game_time, time);
            }
        }
    })
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
