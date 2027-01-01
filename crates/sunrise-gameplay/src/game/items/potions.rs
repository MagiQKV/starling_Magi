#[cfg(test)]
pub(crate) mod tests {

    use sunrise_gameplay_common::game::client_side::potions::tests::flt;

    use sunrise_core::{
        geometry::{Aabb, Vec3},
        nbt::Tag,
    };
    use sunrise_level::{
        brewing::PotionContents, effects::EffectInstance, particle_options::ParticleType,
    };
    use sunrise_sim::{
        health::source_damage_type,
        mobs::{Damage, NamedDamage},
        store::{column::SlotColumn, key::EntityKey},
    };

    use sunrise_gameplay_common::game::dragon_common::Breath;

    use sunrise_gameplay_common::game::potions_common::{
        CloudSettings, PotionCloud, area_effect_cloud_to_nbt,
    };

    use crate::game::server_side::potions_server::{
        collect_dragon_breath, mob_can_be_affected, potion_cloud_from_nbt,
    };

    /// `AreaEffectCloud.updateParticle` with a `custom_particle`: the codec's
    /// type and payload win over the potion colour; none falls back to the
    /// entity effect in that colour.
    #[test]
    fn cloud_custom_particle_overrides_potion_colour() {
        let cloud = |custom: Option<Tag>| {
            let mut tag = Tag::compound([
                ("Pos", Tag::List(vec![Tag::Double(0f64.to_bits()); 3])),
                ("Radius", flt(3.0)),
                ("Duration", Tag::Int(200)),
            ]);
            if let (Tag::Compound(map), Some(custom)) = (&mut tag, custom) {
                map.insert("custom_particle".into(), custom);
            }
            potion_cloud_from_nbt(&tag).unwrap().1.potion.unwrap()
        };
        let none = cloud(None).particle();
        assert_eq!(none.ty, ParticleType::EntityEffect);
        let flame = cloud(Some(Tag::compound([("type", Tag::String("flame".into()))])));
        assert_eq!(flame.particle().ty, ParticleType::Flame);
        let dust = cloud(Some(Tag::compound([
            ("type", Tag::String("minecraft:dust".into())),
            ("color", Tag::List(vec![flt(1.0), flt(0.0), flt(0.0)])),
            ("scale", flt(2.0)),
        ])))
        .particle();
        assert_eq!(dust.ty, ParticleType::Dust);
        assert_eq!(dust.color[..3], [1.0, 0.0, 0.0]);
        assert_eq!(dust.scale, 2.0);
        let effect = cloud(Some(Tag::compound([
            ("type", Tag::String("entity_effect".into())),
            ("color", Tag::Int(0x00FF_8000u32 as i32)),
        ])))
        .particle();
        assert_eq!(effect.ty, ParticleType::EntityEffect);
        assert_eq!(effect.color[..3], [1.0, 128.0 / 255.0, 0.0]);
    }
    /// Command reads and chunk saves preserve the contents; the cloud doses each
    /// victim with the named potion's effect first and the custom instance second.
    #[test]
    #[ignore = "daily"]
    fn cloud_potion_contents_match_command_and_chunk_save() {
        use crate::game::{
            commands::data::DataRef,
            native_entity_refs::tests::{bind_local_player, with_game_at},
            persist::EntitySnapshot,
        };
        use std::{
            collections::HashSet,
            sync::{Arc, Mutex},
        };
        use sunrise_core::prepared_test_support::{SERVER_INPUTS, WORLDGEN_INPUTS};
        use sunrise_gameplay_common::game::commands_common::Target;
        use sunrise_sim::motion::PlayerMotion;

        type Dose = (u32, Option<String>, i32, bool, bool, bool);
        struct ObserveDoses(Arc<Mutex<Vec<Dose>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for ObserveDoses {
            fn mob_effect_added(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::MobEffectAddedEvent<'_>,
            ) {
                let effect = event.new_effect;
                self.0.lock().unwrap().push((
                    event.entity.entity().id().get(),
                    effect.id.id(host).map(str::to_owned),
                    effect.duration,
                    effect.visible,
                    effect.ambient,
                    effect.show_icon,
                ));
            }
        }

        let root = crate::prepared_test_root::prepared_root(&[WORLDGEN_INPUTS, SERVER_INPUTS]);
        with_game_at(root, |game| {
            game.with_turn(|game, lp| {
            let particle = Tag::compound([("type", Tag::String("minecraft:flame".into()))]);
            for (uuid, x, input, contents, scale) in [
                (
                    [328, 0, 0, 10],
                    52.5,
                    r#"potion_contents:{potion:"minecraft:poison",custom_effects:[]},potion_duration_scale:1.0f"#,
                    Some(Tag::compound([(
                        "potion",
                        Tag::String("minecraft:poison".into()),
                    )])),
                    None,
                ),
                (
                    [328, 0, 0, 11],
                    20.5,
                    r#"potion_contents:{custom_name:"tinted",custom_color:-13083194},potion_duration_scale:0.25f"#,
                    Some(Tag::compound([
                        ("custom_name", Tag::String("tinted".into())),
                        ("custom_color", Tag::Int(-13_083_194)),
                    ])),
                    Some(Tag::Float(0.25_f32.to_bits())),
                ),
                (
                    [328, 0, 0, 12],
                    36.5,
                    "potion_contents:{custom_effects:[]}",
                    None,
                    None,
                ),
                (
                    [328, 0, 0, 13],
                    4.5,
                    r#"Age:19,potion_duration_scale:0.25f,potion_contents:{potion:"minecraft:poison",custom_effects:[{id:"minecraft:poison",duration:120,amplifier:1b,ambient:1b,show_particles:0b}]}"#,
                    Some(sunrise_core::nbt::parse_snbt(
                        r#"{potion:"minecraft:poison",custom_effects:[{id:"minecraft:poison",duration:120,amplifier:1b,ambient:1b,show_particles:0b,show_icon:0b}]}"#,
                    ).unwrap().0),
                    Some(flt(0.25)),
                ),
            ] {
                let [a, b, c, d] = uuid;
                let nbt = format!(
                    r#"{{UUID:[I;{a},{b},{c},{d}],custom_particle:{{type:"minecraft:flame"}},{input}}}"#
                );
                let target = game
                    .summon_with_nbt(lp, "minecraft:area_effect_cloud", [x, 200.0, 4.5], &nbt)
                    .unwrap()
                    .expect("the cloud is live");
                assert!(matches!(target, Target::Cloud(_)));
                let read = game.data_of(lp, &DataRef::Entity(target)).unwrap();

                let chunk = (x as i32 / 16, 0);
                let (chunks, failed) =
                    game.snapshot_entity_chunks(lp, &HashSet::from([chunk]), EntitySnapshot::Save);
                assert!(failed.is_empty());
                let saved = chunks
                    .iter()
                    .flat_map(|(_, tags)| tags)
                    .find(|tag| sunrise_sim::entity_nbt::uuid(tag) == Some(uuid))
                    .expect("the cloud is saved with its chunk");
                for (path, tag) in [("/data get", &read), ("chunk save", saved)] {
                    assert_eq!(
                        tag.get("potion_contents"),
                        contents.as_ref(),
                        "{path}, {input}"
                    );
                    assert_eq!(
                        tag.get("custom_particle"),
                        Some(&particle),
                        "{path}, {input}"
                    );
                    assert_eq!(
                        tag.get("potion_duration_scale"),
                        scale.as_ref(),
                        "{path}, {input}"
                    );
                }
            }

            let at = Vec3::new(4.5, 200.0, 4.5);
            let console_body = Box::new(PlayerMotion::new(game.motion, at));
            game.with_console_body(lp, console_body, |game, lp| {
                let player = game.take_entity_id();
                bind_local_player(game, lp, player, 42);
                let Some(Target::Mob(cow)) = game
                    .summon_with_nbt(lp, "minecraft:cow", at.components(), "{}")
                    .unwrap()
                else {
                    panic!("the cow is live");
                };
                let doses = Arc::new(Mutex::new(Vec::new()));
                let mods = [mod_api::ModEntry::new(
                    "cloud-doses",
                    Box::new(ObserveDoses(doses.clone())),
                )];
                let keys: Vec<_> = lp.common.lv.bodies.clouds.iter().map(|(key, _)| key).collect();
                mod_platform::testing::with_mods(Arc::from(mods), || {
                    for key in keys {
                        game.tick_potion_cloud_body(lp, key).unwrap();
                    }
                });
                let expected: Vec<Dose> = [player, cow]
                    .into_iter()
                    .flat_map(|id| {
                        [
                            (id, Some("minecraft:poison".into()), 225, true, false, true),
                            (id, Some("minecraft:poison".into()), 30, false, true, false),
                        ]
                    })
                    .collect();
                assert_eq!(*doses.lock().unwrap(), expected);

                let active = lp.common.pl.potion_effects.get("poison").unwrap();
                let previous = active.hidden.as_ref().unwrap();
                assert_eq!((active.duration, active.visible), (30, false));
                assert_eq!((previous.duration, previous.visible), (225, true));
            })
        })
        });
    }

    #[test]
    fn cloud_without_a_potion_saves_vanilla_defaults() {
        let cloud = Breath {
            attachment_lifetime: Default::default(),
            at: [0.0, 64.0, 0.0],
            motion: [-0.0, 0.0, 0.0],
            fall_distance: -0.0,
            fire_ticks: 0,
            first_tick: true,
            radius: 3.0,
            age: 0,
            duration: 200,
            from_dragon: true,
            victims: Vec::new(),
            potion: None,
        };
        let uuid = [1, 2, 3, 4];
        let saved = area_effect_cloud_to_nbt(&cloud, uuid, None);
        for (key, value) in [
            ("WaitTime", Tag::Int(20)),
            ("ReapplicationDelay", Tag::Int(20)),
            ("DurationOnUse", Tag::Int(0)),
            ("RadiusOnUse", flt(0.0)),
            ("RadiusPerTick", flt(0.0)),
            ("Motion", Tag::List(vec![Tag::Double(0); 3])),
            ("fall_distance", Tag::Double(0)),
        ] {
            assert_eq!(saved.get(key), Some(&value), "{key}");
        }
        assert_eq!(saved.get("potion_duration_scale"), None);

        let particle = Tag::compound([("type", Tag::String("minecraft:dragon_breath".into()))]);
        let raw = Tag::compound([("custom_particle", particle.clone())]);
        let saved = area_effect_cloud_to_nbt(&cloud, uuid, Some(&raw));
        assert_eq!(saved.get("custom_particle"), Some(&particle));
    }
    /// A mod effect's damage type keeps its registry id whether it is vanilla's
    /// or a datapack's, and one the registry lacks is refused.
    #[test]
    fn effect_damage_sources_retain_their_ids() {
        let type_json = |id: &str| {
            serde_json::json!({
                "id": id, "message_id": "m", "exhaustion": "00000000",
                "scaling": "never", "effects": "hurt", "death_message_type": "default"
            })
        };
        let catalog = sunrise_world::damage_source::Catalog::from_json(
            &serde_json::json!({
                "data_version": sunrise_world::DATA_VERSION,
                "types": [type_json("minecraft:magic"), type_json("demo:scorch")],
            }),
            &serde_json::json!({
                "minecraft:is_fire": "{\"values\":[\"demo:scorch\"]}",
                "minecraft:bypasses_armor": "{\"values\":[\"demo:scorch\",\"minecraft:magic\"]}",
            }),
        )
        .unwrap();
        for id in ["minecraft:magic", "demo:scorch"] {
            let named = NamedDamage::registered(&catalog, id).unwrap();
            assert_eq!(named.name, id);
            let kind = crate::game::ServerGame::damage_kind(&catalog, id);
            assert_eq!(source_damage_type(Damage::of(kind)), id);
        }
        assert_eq!(NamedDamage::registered(&catalog, "demo:missing"), None);
    }
    /// `AreaEffectCloud.addAdditionalSaveData` with `readAdditionalSaveData`: a
    /// lingering cloud written at a save reads back with its lifetime, radius,
    /// use settings and the effects it sprays, with the hidden and ambient
    /// flags it carried.
    #[test]
    fn a_lingering_cloud_survives_a_save() {
        let cloud = Breath {
            attachment_lifetime: Default::default(),
            at: [1.5, 64.0, -2.5],
            motion: [0.6, 0.0, 0.0],
            fall_distance: 0.0,
            fire_ticks: 0,
            first_tick: true,
            radius: 3.5,
            age: 12,
            duration: 400,
            from_dragon: false,
            victims: Vec::new(),
            potion: Some(PotionCloud::new(
                sunrise_level::brewing::PotionContents {
                    custom_color: Some(0x0033_FF44),
                    custom_effects: vec![
                        EffectInstance::new("minecraft:poison", 200, 1).with_flags(true, true),
                        EffectInstance::new("minecraft:slowness", 100, 0).with_flags(false, false),
                    ],
                    ..Default::default()
                },
                CloudSettings {
                    wait_time: 10,
                    reapplication_delay: 25,
                    radius_on_use: -0.5,
                    duration_on_use: -5,
                    duration_scale: 0.5,
                },
                -0.008_750,
            )),
        };
        let tag = area_effect_cloud_to_nbt(&cloud, [1, 2, 3, 4], None);
        assert_eq!(tag.get("potion_duration_scale"), Some(&flt(0.5)));
        let (expected_contents, _) = sunrise_core::nbt::parse_snbt(
            r#"{custom_color:3407684,custom_effects:[{id:"minecraft:poison",duration:200,amplifier:1b,ambient:1b,show_icon:1b},{id:"minecraft:slowness",duration:100,show_particles:0b,show_icon:0b}]}"#,
        ).unwrap();
        assert_eq!(tag.get("potion_contents"), Some(&expected_contents));
        let (at, back) = potion_cloud_from_nbt(&tag).expect("the cloud reads back");
        assert_eq!(at, Vec3::new(1.5, 64.0, -2.5), "the position");
        assert_eq!(back.motion, [0.6, 0.0, 0.0], "the motion");
        assert_eq!((back.age, back.duration), (12, 400));
        assert!((back.radius - 3.5).abs() < 1.0e-6, "{}", back.radius);
        let potion = back.potion.expect("a potion cloud");
        assert_eq!(
            (
                potion.settings.wait_time,
                potion.settings.reapplication_delay,
                potion.settings.duration_on_use
            ),
            (10, 25, -5)
        );
        assert!((potion.settings.radius_on_use + 0.5).abs() < 1.0e-6);
        assert!((potion.settings.duration_scale - 0.5).abs() < 1.0e-6);
        assert!((potion.radius_per_tick + 0.008_750).abs() < 1.0e-6);
        assert_eq!(
            potion.contents.effects().collect::<Vec<_>>(),
            [
                EffectInstance::new("minecraft:poison", 200, 1).with_flags(true, true),
                EffectInstance::new("minecraft:slowness", 100, 0).with_flags(false, false),
            ]
        );
        assert_eq!(potion.color, 0x0033_FF44, "the colour it was drawn in");
        // The vanilla field names the reader of another client would look for.
        for key in [
            "Age",
            "Duration",
            "Radius",
            "RadiusPerTick",
            "WaitTime",
            "ReapplicationDelay",
            "RadiusOnUse",
            "DurationOnUse",
            "potion_duration_scale",
            "potion_contents",
        ] {
            assert!(tag.get(key).is_some(), "{key}");
        }
        assert_eq!(
            sunrise_sim::entity_nbt::kind(&tag).as_deref(),
            Some("minecraft:area_effect_cloud")
        );
    }
    /// `WitherBoss.canBeAffected` refuses only the wither effect: its `addEffect`
    /// refuses the rest, but a cloud of strength or healing still counts the boss
    /// as a victim (`AreaEffectCloud.serverTick` asks `canBeAffected`).
    #[test]
    fn a_cloud_still_counts_the_wither_as_a_victim() {
        let tags = sunrise_items::items::EntityTypeTags::default();
        for effect in ["strength", "instant_health"] {
            assert!(
                mob_can_be_affected(&tags, "minecraft:wither", None, effect),
                "{effect}"
            );
        }
        assert!(!mob_can_be_affected(
            &tags,
            "minecraft:wither",
            None,
            "wither"
        ));
    }
    /// Mod recording every `(entity, effect)` asked by `mob_effect_applicable` and denying `deny`.
    struct EffectGate {
        watch: &'static [&'static str],
        deny: &'static [&'static str],
        asked: std::sync::Arc<std::sync::Mutex<Vec<(u32, Option<String>)>>>,
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for EffectGate {
        fn mob_effect_applicable(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::MobEffectApplicableEvent,
        ) -> Option<mod_api::EffectApplicable> {
            let id = self
                .watch
                .iter()
                .copied()
                .find(|name| host.effect_key(name) == Some(event.effect));
            let denied = id.is_some_and(|id| self.deny.contains(&id));
            self.asked
                .lock()
                .unwrap()
                .push((event.entity.entity().id().get(), id.map(str::to_owned)));
            denied.then_some(mod_api::EffectApplicable::Deny)
        }
    }
    /// Lingering cloud at age 14 (`wait_time` 10) so the next tick sprays effects.
    fn cloud_ready_to_use(at: [f64; 3], effects: Vec<EffectInstance>) -> Breath {
        Breath {
            attachment_lifetime: Default::default(),
            at,
            motion: [0.0; 3],
            fall_distance: 0.0,
            fire_ticks: 0,
            first_tick: false,
            radius: 3.0,
            age: 14,
            duration: 200,
            from_dragon: false,
            victims: Vec::new(),
            potion: Some(PotionCloud::new(
                PotionContents {
                    custom_effects: effects,
                    ..Default::default()
                },
                CloudSettings {
                    wait_time: 10,
                    reapplication_delay: 20,
                    radius_on_use: -0.5,
                    duration_on_use: -5,
                    duration_scale: 1.0,
                },
                0.0,
            )),
        }
    }
    /// A one-cloud column under a fixed key.
    fn column(cloud: Breath) -> SlotColumn<Breath> {
        let mut column = SlotColumn::new();
        column.insert(EntityKey::from_parts(0, 0), cloud);
        column
    }
    /// The radius of the column's only cloud.
    fn radius(column: &SlotColumn<Breath>) -> f32 {
        column.iter().next().map(|(_, cloud)| cloud.radius).unwrap()
    }
    /// Runs one `AreaEffectCloud.serverTick` under a store row spawned at the cloud's position.
    fn tick_cloud(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        cloud: &mut Breath,
    ) -> bool {
        let stand_in = cloud_ready_to_use(cloud.at, Vec::new());
        let (_, key) = game
            .spawn_cloud_body(lp, stand_in)
            .expect("the cloud row spawns");
        lp.common.lv.bodies.clouds.remove(key);
        game.tick_potion_cloud(lp, key, cloud)
    }
    /// A player denied every cloud effect is skipped without recording a victim or spending cloud use (#6852).
    #[test]
    #[ignore = "daily"]
    fn a_cloud_skips_a_player_every_effect_is_denied_for() {
        use crate::game::server_side::native_guest_turn_tests::{place_host, with_guests_at};
        use std::sync::{Arc, Mutex};
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mods = [mod_api::ModEntry::new(
            "cloud-effect-gate",
            Box::new(EffectGate {
                watch: &["minecraft:poison", "minecraft:speed"],
                deny: &["minecraft:poison", "minecraft:speed"],
                asked: asked.clone(),
            }),
        )];
        mod_platform::testing::with_mods(Arc::from(mods), || {
            let root = crate::prepared_test_root::prepared_root(&[]);
            with_guests_at(root, |game| {
                game.with_turn(|game, lp| {
                    place_host(game, lp);
                    let mut cloud = cloud_ready_to_use(
                        [0.0, 64.0, 0.0],
                        vec![
                            EffectInstance::new("poison", 100, 0),
                            EffectInstance::new("speed", 100, 0),
                        ],
                    );
                    assert!(tick_cloud(game, lp, &mut cloud));

                    let potion = cloud.potion.as_ref().unwrap();
                    assert!(potion.victims.is_empty());
                    assert_eq!((cloud.radius, cloud.duration), (3.0, 200));
                    assert!(lp.common.pl.potion_effects.get("poison").is_none());
                    assert!(lp.common.pl.potion_effects.get("speed").is_none());
                    // Only the pre-check ran; no second ask before effect application occurred.
                    assert_eq!(
                        *asked.lock().unwrap(),
                        vec![
                            (99, Some("minecraft:poison".into())),
                            (99, Some("minecraft:speed".into())),
                        ]
                    );
                });
            });
        });
    }
    /// One applicable effect admits the player, applies it, and spends cloud radius and duration once.
    #[test]
    #[ignore = "daily"]
    fn a_cloud_takes_a_player_one_effect_can_reach() {
        use crate::game::server_side::native_guest_turn_tests::{place_host, with_guests_at};
        use std::sync::{Arc, Mutex};
        use sunrise_gameplay_common::game::dragon_common::FightWho;
        use sunrise_gameplay_common::game::potions_common::Victim;
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mods = [mod_api::ModEntry::new(
            "cloud-effect-gate",
            Box::new(EffectGate {
                watch: &["minecraft:poison", "minecraft:speed"],
                deny: &["minecraft:poison"],
                asked: asked.clone(),
            }),
        )];
        mod_platform::testing::with_mods(Arc::from(mods), || {
            let root = crate::prepared_test_root::prepared_root(&[]);
            with_guests_at(root, |game| {
                game.with_turn(|game, lp| {
                    place_host(game, lp);
                    let mut cloud = cloud_ready_to_use(
                        [0.0, 64.0, 0.0],
                        vec![
                            EffectInstance::new("poison", 100, 0),
                            EffectInstance::new("speed", 100, 0),
                        ],
                    );
                    assert!(tick_cloud(game, lp, &mut cloud));

                    let potion = cloud.potion.as_ref().unwrap();
                    assert!(potion.victims == [(Victim::Player(FightWho::Host), 15 + 20)]);
                    assert_eq!((cloud.radius, cloud.duration), (2.5, 195));
                    assert!(lp.common.pl.potion_effects.get("poison").is_none());
                    assert_eq!(
                        lp.common.pl.potion_effects.get("speed").unwrap().duration,
                        100
                    );
                    // Gate asks both effects, then application re-asks each as vanilla `addEffect` does.
                    assert_eq!(
                        *asked.lock().unwrap(),
                        vec![
                            (99, Some("minecraft:poison".into())),
                            (99, Some("minecraft:speed".into())),
                            (99, Some("minecraft:poison".into())),
                            (99, Some("minecraft:speed".into())),
                        ]
                    );
                });
            });
        });
    }
    /// LAN guests check applicability under their own entity ID rather than the host's (#6852).
    #[test]
    #[ignore = "daily"]
    fn a_cloud_asks_the_guest_own_applicability() {
        use crate::game::server_side::native_guest_turn_tests::{place_host, with_guests_at};
        use std::sync::{Arc, Mutex};
        use sunrise_gameplay_common::game::dragon_common::FightWho;
        use sunrise_gameplay_common::game::potions_common::Victim;
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mods = [mod_api::ModEntry::new(
            "cloud-effect-gate",
            Box::new(EffectGate {
                watch: &["minecraft:poison", "minecraft:speed"],
                deny: &["minecraft:poison"],
                asked: asked.clone(),
            }),
        )];
        mod_platform::testing::with_mods(Arc::from(mods), || {
            let root = crate::prepared_test_root::prepared_root(&[]);
            with_guests_at(root, |game| {
                game.with_turn(|game, lp| {
                    place_host(game, lp);
                    // Only guest 12 is loaded; the second guest is still loading and not in the level.
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(12, |g| g.loaded = true)
                        .unwrap();

                    // The cloud sits on the guests, not on the host at the origin.
                    let mut cloud = cloud_ready_to_use(
                        [3.0, 64.0, 5.0],
                        vec![
                            EffectInstance::new("poison", 100, 0),
                            EffectInstance::new("speed", 100, 0),
                        ],
                    );
                    assert!(tick_cloud(game, lp, &mut cloud));

                    let potion = cloud.potion.as_ref().unwrap();
                    assert!(potion.victims == [(Victim::Player(FightWho::Guest(12)), 15 + 20)]);
                    assert_eq!((cloud.radius, cloud.duration), (2.5, 195));
                    let guest = game.server.lan.as_ref().unwrap().hub.guest(12).unwrap();
                    let effects = &game
                        .server
                        .players
                        .get(guest.player)
                        .unwrap()
                        .common
                        .potion_effects;
                    assert!(effects.get("poison").is_none());
                    assert_eq!(effects.get("speed").unwrap().duration, 100);
                    assert_eq!(
                        *asked.lock().unwrap(),
                        vec![
                            (12, Some("minecraft:poison".into())),
                            (12, Some("minecraft:speed".into())),
                            (12, Some("minecraft:poison".into())),
                            (12, Some("minecraft:speed".into())),
                        ]
                    );
                });
            });
        });
    }
    /// `BottleItem.use`: collecting dragon's breath from an ender dragon's cloud (#8054).
    #[test]
    fn glass_bottle_collects_dragon_breath_from_dragon_cloud() {
        let player_box = Aabb::new(Vec3::new(-0.3, 64.0, -0.3), Vec3::new(0.3, 65.8, 0.3));
        let mut clouds = column(Breath {
            attachment_lifetime: Default::default(),
            at: [1.0, 64.0, 0.0],
            motion: [0.0; 3],
            fall_distance: 0.0,
            fire_ticks: 0,
            first_tick: true,
            radius: 5.0,
            age: 0,
            duration: 200,
            from_dragon: true,
            victims: Vec::new(),
            potion: None,
        });
        assert!(collect_dragon_breath(player_box, &mut clouds).is_some());
        assert_eq!(radius(&clouds), 4.5);
        assert!(collect_dragon_breath(player_box, &mut clouds).is_some());
        assert_eq!(radius(&clouds), 4.0);
    }
    /// `BottleItem.use`: clouds that are expired, non-dragon, lingering potions,
    /// or out of reach cannot be bottled (#8054).
    #[test]
    fn glass_bottle_ignores_non_dragon_or_expired_or_out_of_range_clouds() {
        let player_box = Aabb::new(Vec3::new(-0.3, 64.0, -0.3), Vec3::new(0.3, 65.8, 0.3));
        // Non-dragon cloud (`from_dragon: false`).
        let mut non_dragon = column(Breath {
            attachment_lifetime: Default::default(),
            at: [0.0, 64.0, 0.0],
            motion: [0.0; 3],
            fall_distance: 0.0,
            fire_ticks: 0,
            first_tick: true,
            radius: 3.0,
            age: 0,
            duration: 600,
            from_dragon: false,
            victims: Vec::new(),
            potion: None,
        });
        assert!(collect_dragon_breath(player_box, &mut non_dragon).is_none());
        assert_eq!(radius(&non_dragon), 3.0);

        // Lingering potion cloud (`potion: Some(...)`).
        let mut lingering = column(Breath {
            attachment_lifetime: Default::default(),
            at: [0.0, 64.0, 0.0],
            motion: [0.0; 3],
            fall_distance: 0.0,
            fire_ticks: 0,
            first_tick: true,
            radius: 3.0,
            age: 0,
            duration: 600,
            from_dragon: true,
            victims: Vec::new(),
            potion: Some(PotionCloud::new(
                Default::default(),
                CloudSettings::lingering(),
                -3.0 / 600.0,
            )),
        });
        assert!(collect_dragon_breath(player_box, &mut lingering).is_none());
        assert_eq!(radius(&lingering), 3.0);

        // Its last tick before the wait-shifted end still holds breath
        // (`tickCount - waitTime < duration`).
        let mut last = column(Breath {
            attachment_lifetime: Default::default(),
            at: [0.0, 64.0, 0.0],
            motion: [0.0; 3],
            fall_distance: 0.0,
            fire_ticks: 0,
            first_tick: true,
            radius: 5.0,
            age: 219,
            duration: 200,
            from_dragon: true,
            victims: Vec::new(),
            potion: None,
        });
        assert!(collect_dragon_breath(player_box, &mut last).is_some());
        assert_eq!(radius(&last), 4.5);

        // Expired cloud (`tickCount - waitTime >= duration`).
        let mut expired = column(Breath {
            attachment_lifetime: Default::default(),
            at: [0.0, 64.0, 0.0],
            motion: [0.0; 3],
            fall_distance: 0.0,
            fire_ticks: 0,
            first_tick: true,
            radius: 5.0,
            age: 220,
            duration: 200,
            from_dragon: true,
            victims: Vec::new(),
            potion: None,
        });
        assert!(collect_dragon_breath(player_box, &mut expired).is_none());
        assert_eq!(radius(&expired), 5.0);

        // Out of horizontal reach: cloud at 10 blocks away with radius 1:
        // cloud X range [9.0, 11.0], player inflated X range [-2.3, 2.3] -> no overlap.
        let mut far = column(Breath {
            attachment_lifetime: Default::default(),
            at: [10.0, 64.0, 0.0],
            motion: [0.0; 3],
            fall_distance: 0.0,
            fire_ticks: 0,
            first_tick: true,
            radius: 1.0,
            age: 0,
            duration: 200,
            from_dragon: true,
            victims: Vec::new(),
            potion: None,
        });
        assert!(collect_dragon_breath(player_box, &mut far).is_none());
        assert_eq!(radius(&far), 1.0);

        // Out of vertical reach: cloud at Y=64.0 (Y bounds [64.0, 64.5]),
        // player at Y=67.0 (inflated Y bounds [65.0, 70.8] does not reach 64.5).
        let high_player = Aabb::new(Vec3::new(-0.3, 67.0, -0.3), Vec3::new(0.3, 68.8, 0.3));
        let mut ground_cloud = column(Breath {
            attachment_lifetime: Default::default(),
            at: [0.0, 64.0, 0.0],
            motion: [0.0; 3],
            fall_distance: 0.0,
            fire_ticks: 0,
            first_tick: true,
            radius: 1.0,
            age: 0,
            duration: 200,
            from_dragon: true,
            victims: Vec::new(),
            potion: None,
        });
        assert!(collect_dragon_breath(high_player, &mut ground_cloud).is_none());
        assert_eq!(radius(&ground_cloud), 1.0);
    }
    /// Lingering potion clouds tick through `ordered_tick` / `tick_cloud_body`, shrink, apply effects, and expire.
    #[test]
    #[ignore = "daily"]
    fn lingering_potion_cloud_ticks_shrinks_applies_and_expires_via_ordered_tick() {
        use crate::game::server_side::native_guest_turn_tests::{place_host, with_guests_at};
        use sunrise_gameplay_common::game::GameGameExt1 as _;

        let root = crate::prepared_test_root::prepared_root(&[]);
        with_guests_at(root, |game| {
            game.with_turn(|game, lp| {
                place_host(game, lp);
                lp.common.load_ticking_neighbourhood(0, 0);
                game.update_chunk_tickets(lp);
                assert!(
                    game.entity_ticking_area(lp)(0, 0),
                    "the cloud's chunk ticks entities"
                );

                let cloud = Breath {
                    attachment_lifetime: Default::default(),
                    at: [0.0, 64.0, 0.0],
                    motion: [0.0; 3],
                    fall_distance: 0.0,
                    fire_ticks: 0,
                    first_tick: true,
                    radius: 3.0,
                    age: 0,
                    duration: 6,
                    from_dragon: false,
                    victims: Vec::new(),
                    potion: Some(PotionCloud::new(
                        PotionContents {
                            custom_effects: vec![EffectInstance::new("speed", 100, 0)],
                            ..Default::default()
                        },
                        CloudSettings {
                            wait_time: 2,
                            reapplication_delay: 20,
                            radius_on_use: 0.0,
                            duration_on_use: 0,
                            duration_scale: 1.0,
                        },
                        -0.1,
                    )),
                };
                let (id, key) = game
                    .spawn_cloud_body(lp, cloud)
                    .expect("the lingering cloud spawns");

                // Admission gate blocks clouds with id > ticked_entities_through.
                game.server.ticked_entities_through = id - 1;
                game.tick_cloud_body(lp, key).unwrap();
                assert_eq!(lp.common.lv.bodies.clouds.get(key).unwrap().age, 0);
                game.server.ticked_entities_through = u32::MAX;

                // Tick 1 (wait_time = 2): ages without shrinking or applying.
                game.tick_entities_walk(lp, true).unwrap();
                let c = lp.common.lv.bodies.clouds.get(key).unwrap();
                assert_eq!(c.age, 1);
                assert_eq!(c.radius, 3.0);
                assert!(lp.common.pl.potion_effects.get("speed").is_none());

                // Tick 2: wait ends, radius shrinks by radius_per_tick.
                game.tick_entities_walk(lp, true).unwrap();
                let c = lp.common.lv.bodies.clouds.get(key).unwrap();
                assert_eq!(c.age, 2);
                assert!((c.radius - 2.9).abs() < 1e-5, "radius={}", c.radius);
                assert!(lp.common.pl.potion_effects.get("speed").is_none());

                // Ticks 3..=5: direct tick_cloud_body and ordered walk both advance and apply on age % 5 == 0.
                game.tick_cloud_body(lp, key).unwrap();
                game.tick_entities_walk(lp, true).unwrap();
                game.tick_entities_walk(lp, true).unwrap();
                let c = lp.common.lv.bodies.clouds.get(key).unwrap();
                assert_eq!(c.age, 5);
                assert!((c.radius - 2.6).abs() < 1e-5, "radius={}", c.radius);
                assert_eq!(
                    lp.common.pl.potion_effects.get("speed").unwrap().duration,
                    100
                );

                // Ticks 6..=7: still live until age == duration + wait_time (8).
                game.tick_entities_walk(lp, true).unwrap();
                game.tick_entities_walk(lp, true).unwrap();
                assert_eq!(lp.common.lv.bodies.clouds.get(key).unwrap().age, 7);

                // Tick 8: expires and is removed from both bodies.clouds and store.
                game.tick_entities_walk(lp, true).unwrap();
                assert!(!lp.common.lv.bodies.clouds.contains(key));
                assert!(lp.common.lv.store.base(key).is_none_or(|b| b.is_removed()));
            });
        });
    }
}
