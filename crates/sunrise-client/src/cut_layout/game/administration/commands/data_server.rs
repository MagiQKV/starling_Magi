#![cfg(any(test, feature = "parity-fixtures"))]
#[cfg(test)]
use sunrise_core::nbt::Tag;
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_core::nbt::Compound;
    use sunrise_gameplay::game::commands::data::DataRef;
    use sunrise_gameplay::game::native_entity_refs::tests::{
        bind_local_player, fixture_resident_column, run_fresh_cases, with_game,
    };
    use sunrise_gameplay_common::game::commands_common::{OtherEntity, Target};
    use sunrise_gameplay_common::game::dragon_common::Breath;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
    use sunrise_gameplay_common::game::potions_common::Victim;
    use sunrise_sim::mobs::Who;
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
    use sunrise_sim::store::cold::ColdBase;
    use sunrise_sim::store::entity_store::FamilyBody;

    fn uuid_text(uuid: [i32; 4]) -> String {
        sunrise_protocol::crypto::uuid_string(sunrise_sim::lan::playerdata::ints_uuid(uuid))
    }

    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<sunrise_sim::store::key::EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    /// `EntityDataAccessor.setData` keeps the entity's id and UUID: a
    /// `/data merge` that carries a different UUID does not take, and a
    /// display's load marks its start delay forced
    /// (`Display.setTransformationInterpolationDelay`).
    #[test]
    #[ignore = "daily"]
    fn merging_display_nbt_keeps_the_uuid_and_forces_the_start_delay() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let mut raw = Compound::new();
                raw.insert(
                    "Pos".into(),
                    Tag::List(
                        [0.5f64, 64.0, 0.5]
                            .map(|v| Tag::Double(v.to_bits()))
                            .to_vec(),
                    ),
                );
                let raw = Tag::Compound(raw);
                admit_other_display(game, lp, 12, [1, 2, 3, 4], AT);
                game.replace_persist_raw(lp, 12, Some(raw));
                let mut merge = Compound::new();
                merge.insert(
                    "Pos".into(),
                    Tag::List(
                        [0.5f64, 64.0, 0.5]
                            .map(|v| Tag::Double(v.to_bits()))
                            .to_vec(),
                    ),
                );
                merge.insert("UUID".into(), Tag::IntArray(vec![9, 9, 9, 9]));
                merge.insert("start_interpolation".into(), Tag::Int(0));
                merge.insert("view_range".into(), Tag::Float(2.5_f32.to_bits()));
                game.apply_entity_nbt(lp, Target::Other(12), Tag::Compound(merge))
                    .unwrap();
                assert_eq!(game.uuid_for(lp, 12), [1, 2, 3, 4]);
                let entity = game.entity(lp, 12).unwrap();
                assert_eq!(
                    game.display(lp, entity).unwrap().view_range(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ),
                    Some(2.5)
                );
                assert!(
                    game.common
                        .persist_raw(&lp.common, 12)
                        .unwrap()
                        .get("view_range")
                        .is_none()
                );
                let ctx = sunrise_command::Context {
                    root: 0,
                    nodes: vec![],
                    args: vec![sunrise_command::ParsedArg {
                        name: "nbt".into(),
                        value: sunrise_command::Arg::Str("{start_interpolation:0}".into()),
                        range: (0, 23),
                    }],
                    command: None,
                    executor: None,
                    range: (0, 23),
                    child: None,
                    literals: vec![],
                };
                for _ in 0..2 {
                    assert_eq!(
                        game.cmd_data_in(
                            lp,
                            "data.merge",
                            &ctx,
                            DataRef::Entity(Target::Other(12))
                        )
                        .unwrap(),
                        1
                    );
                }
            })
        });
    }

    const DISPLAY: u32 = 12;
    const PIG_UUID: [i32; 4] = [7, 8, 9, 10];
    const AT: [f64; 3] = [0.5, 64.0, 0.5];

    /// Each case boots `with_game` and installs process-wide hook tables, so it
    /// runs in its own fresh child (dailies below run the parent, which spawns it).
    fn at_tag() -> Tag {
        Tag::List(AT.map(|v| Tag::Double(v.to_bits())).to_vec())
    }

    fn admit_other_display(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        uuid: [i32; 4],
        at: [f64; 3],
    ) {
        let type_key =
            mod_api::__private::resolved_entity_type_key("minecraft:block_display").unwrap();
        let at = Vec3::new(at[0], at[1], at[2]);
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            type_key,
            uuid,
            at,
            DEFAULT_MAX_AIR,
        );
        let other = OtherEntity {
            size_answer: None,
            attachment_lifetime: Default::default(),
            interaction: None,
            knot_check: None,
            id,
            kind: "minecraft:block_display".into(),
            position: at,
            yaw: 0.0,
            pitch: 0.0,
        };
        sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            Aabb::new(at, Vec3::new(at.x + 1.0, at.y + 1.0, at.z + 1.0)),
            FamilyBody::for_kind(type_key),
            &[],
            true,
            move |bodies, key| {
                bodies.others.insert(key, other);
            },
        )
        .unwrap();
    }

    fn push_display(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) {
        admit_other_display(game, lp, id, [1, 2, 3, 4], AT);
        game.replace_persist_raw(lp, id, Some(Tag::compound([("Pos", at_tag())])));
    }

    /// What a fixture pig rides: a non-player entity, or the local player by id.
    #[derive(Clone, Copy)]
    enum Vehicle {
        Other(u32),
        Player(u32),
    }

    /// A resident pig seated on `vehicle` through the riding graph, as a mod's `ride_player` leaves one.
    fn load_pig_on(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        vehicle: Vehicle,
    ) -> u32 {
        let id = game
            .load_mob(
                lp,
                Tag::compound([
                    ("id", Tag::String("minecraft:pig".into())),
                    ("UUID", Tag::IntArray(PIG_UUID.to_vec())),
                    ("Pos", at_tag()),
                    ("Health", Tag::Float(10.0_f32.to_bits())),
                    ("NoAI", Tag::Byte(1)),
                ]),
                None,
            )
            .unwrap();
        match vehicle {
            Vehicle::Other(vehicle) => {
                assert!(game.start_riding_target(
                    lp,
                    Target::Mob(id),
                    Target::Other(vehicle),
                    true
                ));
            }
            Vehicle::Player(player) => {
                let (pig, player_ref) = (
                    game.entity(lp, id).unwrap(),
                    game.entity(lp, player).unwrap(),
                );
                assert_eq!(game.entity_ride_player(lp, pig, player_ref, true), Ok(()));
            }
        }
        id
    }

    fn passengers(tag: &Tag) -> &[Tag] {
        match tag.get("Passengers") {
            Some(Tag::List(list)) => list,
            _ => panic!("a vehicle must write its passengers: {tag:?}"),
        }
    }

    /// `Entity.saveWithoutId` writes `Passengers` for any vehicle, not only a mob,
    /// a boat or a cart: a display carrying a pig reads it back (#6772).
    #[test]
    #[ignore = "daily"]
    fn a_display_vehicle_reads_its_mob_passenger() {
        if run_fresh_cases(
            "cut_layout::game::server_side::commands_server::data::tests::a_display_vehicle_reads_its_mob_passenger",
            "SUNRISE_VEHICLE_PASSENGERS_DISPLAY_READ",
            &["display"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                push_display(game, lp, DISPLAY);
                load_pig_on(game, lp, Vehicle::Other(DISPLAY));
                let tag = game.command_target_nbt(lp, Target::Other(DISPLAY)).unwrap();
                let passengers = passengers(&tag);
                assert_eq!(passengers.len(), 1);
                assert_eq!(
                    passengers[0].get("id"),
                    Some(&Tag::String("minecraft:pig".into()))
                );
                assert_eq!(
                    passengers[0].get("UUID"),
                    Some(&Tag::IntArray(PIG_UUID.to_vec()))
                );
            });
        });
    }

    /// A `/data merge` reads the live tree first. `Entity.load` reads no
    /// `Passengers`, so the merge must keep the saved key (here absent) instead
    /// of storing a copy of the live rider that the next read would append to.
    #[test]
    #[ignore = "daily"]
    fn merging_display_nbt_keeps_the_live_rider_unsaved() {
        if run_fresh_cases(
            "cut_layout::game::server_side::commands_server::data::tests::merging_display_nbt_keeps_the_live_rider_unsaved",
            "SUNRISE_VEHICLE_PASSENGERS_DISPLAY_MERGE",
            &["display_merge"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                push_display(game, lp, DISPLAY);
                load_pig_on(game, lp, Vehicle::Other(DISPLAY));
                let ctx = sunrise_command::Context {
                    root: 0,
                    nodes: vec![],
                    args: vec![sunrise_command::ParsedArg {
                        name: "nbt".into(),
                        value: sunrise_command::Arg::Str(
                            r#"{CustomName:'{"text":"Renamed"}'}"#.into(),
                        ),
                        range: (0, 32),
                    }],
                    command: None,
                    executor: None,
                    range: (0, 32),
                    child: None,
                    literals: vec![],
                };
                assert_eq!(
                    game.cmd_data_in(
                        lp,
                        "data.merge",
                        &ctx,
                        DataRef::Entity(Target::Other(DISPLAY))
                    )
                    .unwrap(),
                    1
                );
                let display_raw = game.common.persist_raw(&lp.common, DISPLAY).unwrap();
                assert!(
                    display_raw.get("Passengers").is_none(),
                    "a merge must not save the live riders: {:?}",
                    display_raw
                );
                let tag = game.command_target_nbt(lp, Target::Other(DISPLAY)).unwrap();
                let passengers = passengers(&tag);
                assert_eq!(
                    passengers.len(),
                    1,
                    "the next read appended the rider again: {tag:?}"
                );
                assert_eq!(
                    passengers[0].get("UUID"),
                    Some(&Tag::IntArray(PIG_UUID.to_vec()))
                );
            });
        });
    }

    /// A mob a mod seated on the player rides the player: the entity read writes
    /// it, while the player file keeps no passenger list.
    #[test]
    #[ignore = "daily"]
    fn a_player_nbt_read_contains_the_seated_mob() {
        if run_fresh_cases(
            "cut_layout::game::server_side::commands_server::data::tests::a_player_nbt_read_contains_the_seated_mob",
            "SUNRISE_VEHICLE_PASSENGERS_PLAYER_READ",
            &["player"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(AT[0], AT[1], AT[2]),
                    ));
                bind_local_player(game, lp, 77, 0x6772);
                load_pig_on(game, lp, Vehicle::Player(77));
                let tag = game.command_target_nbt(lp, Target::Player).unwrap();
                let passengers = passengers(&tag);
                assert_eq!(passengers.len(), 1);
                assert_eq!(
                    passengers[0].get("UUID"),
                    Some(&Tag::IntArray(PIG_UUID.to_vec()))
                );
                assert!(
                    game.player_nbt(lp).unwrap().get("Passengers").is_none(),
                    "the player file must keep no passenger list"
                );
            });
        });
    }

    /// A lone traveller moves only its body: its riders stay behind as
    /// `removeAfterChangingDimensions` leaves them, so the snapshot must not
    /// carry a rider the destination would recreate.
    #[test]
    #[ignore = "daily"]
    fn a_portal_lone_traveller_carries_no_rider() {
        if run_fresh_cases(
            "cut_layout::game::server_side::commands_server::data::tests::a_portal_lone_traveller_carries_no_rider",
            "SUNRISE_VEHICLE_PASSENGERS_PORTAL",
            &["portal"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                game.set_allow_commands(true);
                game.options.dedicated = Some(Vec::new());
                game.native_lifecycle.world_open_ready().unwrap();
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                push_display(game, lp, DISPLAY);
                let pig = load_pig_on(game, lp, Vehicle::Other(DISPLAY));
                let entry = sunrise_core::position::BlockPos::new(8, 70, 8);
                let portal = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:nether_portal")
                    .unwrap();
                lp.common
                    .lv
                    .world
                    .set(entry.x, entry.y, entry.z, portal)
                    .unwrap();
                game.send_through_portal(lp, DISPLAY, entry);
                assert_eq!(game.server.portals.pending.len(), 1);
                assert!(
                    entity_key(lp, pig).is_some_and(|key| lp.common.lv.bodies.mobs.contains(key)),
                    "the rider stays in the level"
                );
            });
        });
    }
    /// `EntityDataAccessor.setData` loads a live `AreaEffectCloud` as well as a
    /// mob: an Age/Radius `/data merge` keeps a thrown lingering cloud's live
    /// effects, particle, owner and victim history (#6769).
    #[test]
    #[ignore = "daily"]
    fn a_data_merge_keeps_a_lingering_clouds_live_potion_and_victims() {
        if run_fresh_cases(
            "cut_layout::game::server_side::commands_server::data::tests::a_data_merge_keeps_a_lingering_clouds_live_potion_and_victims",
            "SUNRISE_TEST_CLOUD_DATA_MERGE_CASE",
            &["lingering"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                game.build_registries();
                game.set_allow_commands(true);
                let created = Tag::compound([
                    (
                        "Pos",
                        Tag::List(
                            [0.5f64, 64.0, 0.5]
                                .map(|v| Tag::Double(v.to_bits()))
                                .to_vec(),
                        ),
                    ),
                    ("Age", Tag::Int(3)),
                    ("Duration", Tag::Int(600)),
                    ("Radius", Tag::Float(3.0_f32.to_bits())),
                    ("WaitTime", Tag::Int(20)),
                    (
                        "potion_contents",
                        Tag::compound([("potion", Tag::String("minecraft:swiftness".into()))]),
                    ),
                    (
                        "custom_particle",
                        Tag::compound([("type", Tag::String("flame".into()))]),
                    ),
                ]);
                let id = game
                    .load_potion_cloud(lp, &created)
                    .expect("the cloud loads");
                let uuid = game.uuid_for(lp, id);
                // A thrown lingering potion's cloud is live state the command
                // snapshot never wrote back: effects, owner and recent victims.
                let key = entity_key(lp, id).unwrap();
                let c = lp.common.lv.bodies.clouds.get_mut(key).unwrap();
                let potion = c.potion.as_mut().unwrap();
                potion.owner = Some(Who::Player);
                potion.guest = Some(7);
                potion.victims.push((Victim::Mob(99), 40));
                c.victims.push((Victim::Mob(99), 40));
                let cloud = format!("data merge entity {} ", uuid_text(uuid));
                assert!(
                    game.run_command(lp, &format!("{cloud}{{Age:42,Radius:5.0f}}")),
                    "an Age/Radius merge"
                );
                let c = lp.common.lv.bodies.clouds.get(key).unwrap();
                assert_eq!((c.age, c.radius), (42, 5.0));
                let potion = c.potion.as_ref().unwrap();
                assert!(
                    potion
                        .contents
                        .effects()
                        .any(|e| e.id == "speed" || e.id == "minecraft:speed"),
                    "the live swiftness effect survives the unrelated merge"
                );
                assert_eq!(potion.settings.wait_time, 20);
                assert!(potion.custom_particle.is_some(), "the custom particle");
                assert_eq!((potion.owner, potion.guest), (Some(Who::Player), Some(7)));
                assert_eq!(potion.victims.len(), 1);
                assert!(matches!(potion.victims[0].0, Victim::Mob(99)));
                assert_eq!(c.victims.len(), 1);
                assert_eq!(game.uuid_for(lp, id), uuid);
                let saved = game.command_target_nbt(lp, Target::Cloud(id)).unwrap();
                assert_eq!(saved.get("Age"), Some(&Tag::Int(42)));
                assert_eq!(saved.get("Radius"), Some(&Tag::Float(5.0_f32.to_bits())));

                // An unrecognized key is command input, not saved entity data.
                assert!(game.run_command(lp, &format!("{cloud}{{Bogus:1}}")));
                let saved = game.command_target_nbt(lp, Target::Cloud(id)).unwrap();
                assert!(saved.get("Bogus").is_none(), "an unknown key is not saved");

                // `Entity.load` keeps the current position when Pos is absent.
                let before = lp.common.lv.bodies.clouds.get(key).unwrap().at;
                assert!(
                    game.run_command(lp, &format!("data remove entity {} Pos", uuid_text(uuid)))
                );
                let c = lp.common.lv.bodies.clouds.get(key).unwrap();
                assert_eq!(c.at, before, "removing Pos keeps the live position");
                assert!(
                    game.command_target_nbt(lp, Target::Cloud(id))
                        .unwrap()
                        .get("Pos")
                        .is_some()
                );

                // An out-of-bounds saved position is clamped, not copied.
                assert!(
                    game.run_command(lp, &format!("{cloud}{{Pos:[40000000d,64d,-40000000d]}}"))
                );
                let c = lp.common.lv.bodies.clouds.get(key).unwrap();
                assert_eq!(c.at, [30_000_512.0, 64.0, -30_000_512.0]);
            });
        });
    }

    /// A generated dragon cloud stays in the dragon tick through an unrelated
    /// `/data merge`: its damage family, particle/growth state and victims stay.
    #[test]
    #[ignore = "daily"]
    fn a_data_merge_keeps_generated_dragon_clouds_in_the_dragon_tick() {
        if run_fresh_cases(
            "cut_layout::game::server_side::commands_server::data::tests::a_data_merge_keeps_generated_dragon_clouds_in_the_dragon_tick",
            "SUNRISE_TEST_DRAGON_CLOUD_DATA_MERGE_CASE",
            &["dragon"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                game.build_registries();
                game.set_allow_commands(true);
                let add = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                           lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                           from_dragon: bool,
                           age: i32,
                           radius: f32,
                           uuid: [i32; 4]| {
                    let id = game.take_entity_id();
                    let kind =
                        mod_api::__private::resolved_entity_type_key("minecraft:area_effect_cloud")
                            .unwrap();
                    let at = Vec3::new(0.5, 64.0, 0.5);
                    let base = EntityBase::new(
                        mod_api::EntityId::new(id).unwrap(),
                        kind,
                        uuid,
                        at,
                        DEFAULT_MAX_AIR,
                    );
                    let cloud = Breath {
                        attachment_lifetime: Default::default(),
                        at: [0.5, 64.0, 0.5],
                        motion: [0.0; 3],
                        fall_distance: 0.0,
                        fire_ticks: 0,
                        first_tick: true,
                        radius,
                        age,
                        duration: 200,
                        from_dragon,
                        victims: vec![(Victim::Mob(5), 99)],
                        potion: None,
                    };
                    sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
                        game,
                        lp,
                        base,
                        ColdBase::new(),
                        Aabb::new(at, Vec3::new(at.x + 1.0, at.y + 1.0, at.z + 1.0)),
                        FamilyBody::for_kind(kind),
                        &[],
                        true,
                        move |bodies, key| {
                            bodies.clouds.insert(key, cloud);
                        },
                    )
                    .unwrap();
                    id
                };
                let flame = add(game, lp, true, 0, 5.0, [24730, 0, 0, 1]);
                let fireball = add(game, lp, false, 30, 3.0, [24730, 0, 0, 2]);
                game.server.ticked_entities_through = fireball;
                for uuid in [[24730, 0, 0, 1], [24730, 0, 0, 2]] {
                    assert!(game.run_command(
                        lp,
                        &format!(
                            "data merge entity {} {{Age:30,Radius:6.0f}}",
                            uuid_text(uuid)
                        )
                    ));
                }
                for (id, from_dragon) in [(flame, true), (fireball, false)] {
                    let c = lp
                        .common
                        .lv
                        .bodies
                        .clouds
                        .get(entity_key(lp, id).unwrap())
                        .unwrap();
                    assert_eq!((c.age, c.radius), (30, 6.0));
                    assert!(c.potion.is_none(), "still a dragon-tick cloud");
                    assert_eq!(c.from_dragon, from_dragon);
                    assert_eq!(c.victims.len(), 1);
                }
                // The potion pass leaves them, the dragon pass ticks both; the
                // fireball's cloud grows after its wait, the flame's radius does not.
                let clouds: Vec<_> = lp
                    .common
                    .lv
                    .bodies
                    .clouds
                    .iter()
                    .map(|(key, _)| key)
                    .collect();
                for key in clouds {
                    game.tick_potion_cloud_body(lp, key).unwrap();
                }
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .clouds
                        .iter()
                        .all(|(_, c)| c.age == 30 && c.potion.is_none())
                );
                game.tick_breath(lp);
                let flame = lp
                    .common
                    .lv
                    .bodies
                    .clouds
                    .get(entity_key(lp, flame).unwrap())
                    .unwrap();
                let fireball = lp
                    .common
                    .lv
                    .bodies
                    .clouds
                    .get(entity_key(lp, fireball).unwrap())
                    .unwrap();
                assert_eq!((flame.age, flame.radius), (31, 6.0));
                assert_eq!(fireball.age, 31);
                assert!(fireball.radius > 6.0, "the fireball cloud still grows");
                assert_eq!((flame.from_dragon, fireball.from_dragon), (true, false));
                assert!(flame.potion.is_none() && fireball.potion.is_none());
            });
        });
    }
}

#[cfg(any(test, feature = "parity-fixtures"))]
#[path = "data/eye_item_tests_server.rs"]
pub(crate) mod eye_item_tests;

#[cfg(test)]
#[path = "data/saved_tag_tests_server.rs"]
pub(crate) mod saved_tag_tests;

#[cfg(test)]
pub(crate) mod modern_literal_tests {
    use super::*;
    use sunrise_gameplay::game::commands::execute::ExecState;
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };

    #[test]
    #[ignore = "daily"]
    fn admitted_modern_literals_reach_actual_storage_as_typed_tags() {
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
        let run = |g: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn, line: &str| {
            g.server.exec.0 = ExecState::default();
            let source = g.player_source(lp);
            g.execute_line(lp, line, source)
        };
        let cases = [
            ("hex", "0x10", "16", Tag::Int(16)),
            ("underscore", "1_000", "1000", Tag::Int(1000)),
            ("unicode4", r#""\u0041""#, r#""A""#, Tag::String("A".into())),
            ("hex2", r#""\x41""#, r#""A""#, Tag::String("A".into())),
            (
                "unicode8",
                r#""\U00000041""#,
                r#""A""#,
                Tag::String("A".into()),
            ),
            (
                "trailing",
                "{n:3,}",
                "{n:3}",
                Tag::compound([("n", Tag::Int(3))]),
            ),
            ("plain", "plain", r#""plain""#, Tag::String("plain".into())),
        ];
        let clock = game.level_data.game_time;
        let mut differences = Vec::new();
        for (name, modern, plain, expected) in &cases {
            for route in ["merge", "modify"] {
                let target = format!("h189:{route}_{name}");
                let reference = format!("h189:ref_{route}_{name}");
                let seed = ["data merge storage ", &target, r#" {v:"seed"}"#].concat();
                assert_eq!(run(game, lp, &seed).unwrap(), 1);
                assert_eq!(
                    game.score.storage.get(&target).get("v"),
                    Some(&Tag::String("seed".into()))
                );
                let canonical = ["data merge storage ", &reference, " {v:", plain, "}"].concat();
                assert_eq!(run(game, lp, &canonical).unwrap(), 1);
                assert_eq!(game.score.storage.get(&reference).get("v"), Some(expected));
                let command = if route == "merge" {
                    ["data merge storage ", &target, " {v:", modern, "}"].concat()
                } else {
                    ["data modify storage ", &target, " v set value ", modern].concat()
                };
                let dispatcher = sunrise_command::vanilla::game_dispatcher();
                assert!(
                    dispatcher
                        .parse(&command, &game.ui.registries)
                        .executable()
                        .is_ok(),
                    "admission: {route}/{name}"
                );
                let result = run(game, lp, &command);
                let actual = game.score.storage.get(&target).get("v").cloned();
                if result.as_ref().ok() != Some(&1) || actual.as_ref() != Some(expected) {
                    differences.push(format!("{route}/{name}: result={result:?}, stored={actual:?}, expected={expected:?}"));
                }
                // Copy actual canonical stored data back: equality is a real
                // no-change failure, independent of a formatter or parser stub.
                let copy = [
                    "data modify storage ",
                    &target,
                    " v set from storage ",
                    &reference,
                    " v",
                ]
                .concat();
                if run(game, lp, &copy).is_ok() {
                    differences.push(format!(
                        "{route}/{name}: canonical copy changed the stored Tag"
                    ));
                }
                assert_eq!(game.score.storage.get(&target).get("v"), Some(expected));
            }
        }
        assert_eq!(game.level_data.game_time, clock);
        assert!(differences.is_empty(), "{}", differences.join("\n"));});
    }
}

#[cfg(test)]
pub(crate) mod falling_live_adoption_tests {
    use crate::game::server_side::commands::data::falling_live_adoption_tests::with_game;
    use sunrise_core::nbt::Tag;
    use sunrise_core::{geometry::Vec3, position::BlockPos};
    use sunrise_gameplay_common::game::commands_common::{Target, entity_uuid_of};

    #[test]
    #[ignore = "daily"]
    fn commands_mutate_the_resident_falling_model_without_rejoining() {
        with_game(|game| {
            game.with_turn(|game, lp| {
            let uuid = "000003d4-0000-0000-0000-000000000001";
            assert!(game.run_command(lp, "summon falling_block 4.5 200 5.5 {UUID:[I;980,0,0,1],BlockState:\"minecraft:gravel\",Time:5,DropItem:1b,NoGravity:1b,Motion:[0d,0d,0d],Tags:[keep],Silent:1b}"));
            assert!(game.run_command(lp, &format!(
                "execute as {uuid} if entity @s[type=falling_block]"
            )));
            let key = lp
                .common
                .lv
                .store
                .by_uuid(sunrise_sim::lan::playerdata::ints_uuid([980, 0, 0, 1]))
                .and_then(|occupant| occupant.entity_key())
                .unwrap();
            let falling = lp.common.lv.bodies.falling.get_mut(key).unwrap();
            falling.start_pos = BlockPos::new(9, 201, 11);
            falling.stuck = Vec3::new(0.2, 0.3, 0.4);
            falling.portal.cooldown = 17;
            falling.portal.process = Some(sunrise_sim::nether_portal::Process {
                entry: BlockPos::new(8, 199, 8),
                time: 7,
                inside: true,
            });
            let before = lp.common.lv.bodies.falling.get(key).unwrap().clone();
            let (before_id, before_at, before_vel) = lp
                .common
                .lv
                .store
                .base(key)
                .map(|base| (base.id, base.position(), base.velocity))
                .unwrap();
            assert_eq!((before.age, before.drop_item), (5, true));
            let next_id = game.server.next_entity;
            let clock = game.level_data.game_time;
            assert!(!game.run_command(lp, &format!("data merge entity {uuid} {{Time:5}}")));
            assert!(
                game.run_command(lp, &format!("data merge entity {uuid} {{Time:12}}")),
                "valid Time update must reach model"
            );
            assert_eq!(lp.common.lv.bodies.falling.get(key).unwrap().age, 12);
            assert!(game.run_command(lp, &format!("data merge entity {uuid} {{DropItem:0b}}")));
            assert!(!lp.common.lv.bodies.falling.get(key).unwrap().drop_item);
            let f = lp.common.lv.bodies.falling.get(key).unwrap();
            assert_eq!(
                (
                    lp.common.lv.store.base(key).unwrap().id,
                    f.start_pos,
                    f.stuck
                ),
                (before_id, before.start_pos, before.stuck)
            );
            let base = lp.common.lv.store.base(key).unwrap();
            assert_eq!(
                (
                    base.position(),
                    f.previous,
                    base.velocity,
                    f.rotation,
                    f.state,
                    f.no_gravity,
                    f.damage,
                    f.fall_distance
                ),
                (
                    before_at,
                    before_at,
                    before_vel,
                    before.rotation,
                    before.state,
                    before.no_gravity,
                    before.damage,
                    before.fall_distance
                )
            );
            assert_eq!(f.portal.cooldown, before.portal.cooldown);
            let (a, b) = (f.portal.process.unwrap(), before.portal.process.unwrap());
            assert_eq!((a.entry, a.time, a.inside), (b.entry, b.time, b.inside));
            assert_eq!(f.saved.as_ref().unwrap().0, [980, 0, 0, 1]);
            let id = lp.common.lv.store.base(key).unwrap().id.get();
            assert_eq!(
                entity_uuid_of(&lp.common.lv.store, id),
                Some([980, 0, 0, 1])
            );
            let saved = game.command_target_nbt(lp, Target::Falling(id)).unwrap();
            assert_eq!(saved.get("Time"), Some(&Tag::Int(12)));
            assert_eq!(saved.get("DropItem"), Some(&Tag::Byte(0)));
            assert_eq!(
                saved.get("BlockState"),
                Some(&Tag::String("minecraft:gravel".into()))
            );
            assert_eq!(
                saved.get("Tags"),
                Some(&Tag::List(vec![Tag::String("keep".into())]))
            );
            assert_eq!(saved.get("Silent"), Some(&Tag::Byte(1)));
            assert_eq!(lp.common.lv.bodies.falling.iter().len(), 1);
            assert_eq!(game.server.next_entity, next_id);
            assert_eq!(game.level_data.game_time, clock);
        });
        });
    }
}
#[cfg(test)]
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
