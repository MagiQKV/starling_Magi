use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_sim::store::key::EntityKey;
use {
    crate::game::load_resources, crate::settings::Settings, sunrise_gameplay_common::game::Options,
    sunrise_gameplay_common::game::Progress,
    sunrise_gameplay_common::game::commands_common::Target,
};

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

#[test]
#[ignore = "daily"]
fn converted_mobs_keep_command_tags_at_the_new_id_and_on_save() {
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
        for (number, (from, to)) in [
            ("husk", "zombie"),
            ("zombie", "drowned"),
            ("skeleton", "stray"),
        ]
        .into_iter()
        .enumerate()
        {
            let uuid = [10374, 1, 0, number as i32];
            let tags = Tag::List(vec![
                Tag::String("subject".into()),
                Tag::String(from.into()),
            ]);
            let raw = Tag::compound([
                (
                    "id",
                    Tag::String(format!("minecraft:{from}").as_str().into()),
                ),
                ("UUID", Tag::IntArray(uuid.to_vec())),
                (
                    "Pos",
                    Tag::List(vec![
                        Tag::Double(0.5_f64.to_bits()),
                        Tag::Double(70.0_f64.to_bits()),
                        Tag::Double(0.5_f64.to_bits()),
                    ]),
                ),
                ("NoAI", Tag::Byte(1)),
                ("NoGravity", Tag::Byte(1)),
                ("Tags", tags.clone()),
                ("sunrise:old_entity_only", Tag::Byte(1)),
            ]);
            let old_id = game.load_mob(lp, raw, None).unwrap();
            assert_eq!(game.tags_of(lp, Target::Mob(old_id)), ["subject", from]);
            let source_key = entity_key(lp, old_id).unwrap();
            let source = lp.common.lv.bodies.mobs.get(source_key).unwrap().clone();
            let new_id = game
                .convert_to(
                    lp,
                    source_key,
                    &source,
                    &format!("minecraft:{to}"),
                    sunrise_sim::mobs::conversion::Params::KEEP_ALL,
                    false,
                    |_, _lp, _| {},
                )
                .unwrap();
            assert_ne!(old_id, new_id);
            assert_eq!(
                game.tags_of(lp, Target::Mob(new_id)),
                ["subject", from],
                "converted ID must keep tags"
            );
            let new_key = entity_key(lp, new_id).unwrap();
            let saved = game.mob_tree_nbt(lp, new_key);
            assert_eq!(saved.get("Tags"), Some(&tags));
            assert_eq!(
                sunrise_sim::entity_nbt::kind(&saved).as_deref(),
                Some(format!("minecraft:{to}").as_str())
            );
            assert_ne!(sunrise_sim::entity_nbt::uuid(&saved), Some(uuid));
            assert!(saved.get("sunrise:old_entity_only").is_none());
            game.remove_mob_now(lp, new_id, false);
            let reloaded = game.load_mob(lp, saved, None).unwrap();
            assert_eq!(game.tags_of(lp, Target::Mob(reloaded)), ["subject", from]);
        }
    })
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
