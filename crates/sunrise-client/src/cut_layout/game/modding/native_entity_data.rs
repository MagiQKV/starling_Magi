#![cfg(test)]

#[cfg(test)]
mod tests {
    use mod_api::{EntityId, EntityRef, MobCategory};
    use sunrise_core::geometry::Vec3;
    use sunrise_core::nbt::{JavaString, Tag};
    use sunrise_game_data::text::Text;
    use sunrise_gameplay_common::game::api_values::TryIntoApi;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };
    use sunrise_sim::{entities::ArmorStand, mobs::Mob};

    /// The entity refs fixture with chunk (0, 0) loaded: a handle resolves only for an
    /// entity in an accessible section (`LevelEntityGetter`), and every entity here stands in it.
    fn with_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|_, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
            });
            test(game);
        });
    }

    fn push_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
    ) -> EntityRef {
        let kind = game.res.mob_types().get(kind).unwrap().clone();
        let mob = Mob::new(kind, 0.0);
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::new(0.5, 70.0, 0.5),
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
        game.entity(lp, id).unwrap()
    }

    fn push_armor_stand(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> EntityRef {
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            mod_api::__private::entity_types::ARMOR_STAND,
            [0, 0, 0, id as i32],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_armor_stand(lp, base, ColdBase::new(), ArmorStand::new(Vec3::ZERO, 0.0));
        game.entity(lp, id).unwrap()
    }

    /// `EntityType.getCategory()` read from the type alone (#6044), matching what a live mob
    /// of the type reports.
    #[test]
    #[ignore = "daily"]
    fn an_entity_types_category_reads_without_an_entity() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let key = |id: &str| mod_api::__private::resolved_entity_type_key(id).unwrap();
                for (id, expected) in [
                    ("minecraft:zombie", MobCategory::Monster),
                    ("minecraft:cow", MobCategory::Creature),
                    ("minecraft:bat", MobCategory::Ambient),
                    ("minecraft:axolotl", MobCategory::Axolotls),
                    (
                        "minecraft:glow_squid",
                        MobCategory::UndergroundWaterCreature,
                    ),
                    ("minecraft:dolphin", MobCategory::WaterCreature),
                    ("minecraft:cod", MobCategory::WaterAmbient),
                    ("minecraft:ender_dragon", MobCategory::Monster),
                    ("minecraft:item", MobCategory::Misc),
                    ("minecraft:player", MobCategory::Misc),
                ] {
                    assert_eq!(
                        key(id).category(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp
                        }),
                        Some(expected),
                        "{id}"
                    );
                }
                let zombie = push_mob(game, lp, 41, "minecraft:zombie");
                assert_eq!(
                    zombie.classification(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp
                    }),
                    key("minecraft:zombie").category(
                        &sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp
                        }
                    )
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn live_entity_tags_lend_exact_utf16_without_changing_command_text() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let mob = push_mob(game, lp, 11, "minecraft:zombie");
                assert!(
                    mob.tags(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
                    .iter_utf16()
                    .next()
                    .is_none()
                );

                game.put_saved(
                    lp,
                    mob.id().into(),
                    "Tags",
                    Some(Tag::List(vec![
                        Tag::String("tag".into()),
                        Tag::String("\u{1f680}".into()),
                        Tag::Byte(7),
                        Tag::String(JavaString(vec![0xD800])),
                    ])),
                );

                let at = sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                let tags = mob.tags(&at).unwrap();
                let expected: [&[u16]; 3] =
                    [&[0x0074, 0x0061, 0x0067], &[0xD83D, 0xDE80], &[0xD800]];
                assert_eq!(tags.iter_utf16().collect::<Vec<_>>(), expected);
                assert!(tags.contains("tag"));
                assert!(tags.contains("\u{1f680}"));
                assert!(!tags.contains("\u{fffd}"));

                // `/tag ... list` still receives the same strings, in the same order.
                let target = game.native_entity_target(lp, mob).unwrap();
                assert_eq!(game.tags_of(lp, target), ["tag", "\u{1f680}", "\u{fffd}"]);

                assert!(
                    mob.discard(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
                );
                assert!(
                    mob.tags(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .is_none()
                );
            });
        });
    }

    /// `Entity.getCustomName` (#5380): None until a name is set, then the name as set, style
    /// included, for a mob, an armor stand and a kind whose name lives in its saved data (a
    /// dropped item); None again once taken away. A spawn's plain mob name, a cushion's own
    /// name and an orb's saved name read too; the player has none.
    #[test]
    #[ignore = "daily"]
    fn custom_name_reads_the_styled_name_or_none() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let mob = push_mob(game, lp, 15, "minecraft:zombie");
                assert_eq!(
                    mob.custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                    None
                );
                let name: mod_api::Text =
                    Text::colored("Grumbles", 0xFF5555).try_into_api().unwrap();
                assert!(
                    mob.set_custom_name(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(name.clone())
                    )
                    .unwrap()
                );
                assert_eq!(
                    mob.custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                    Some(name.clone())
                );
                assert!(
                    mob.set_custom_name(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        None
                    )
                    .unwrap()
                );
                assert_eq!(
                    mob.custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                    None
                );

                let stand = push_armor_stand(game, lp, 16);
                assert_eq!(
                    stand
                        .custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap(),
                    None
                );
                assert!(
                    stand
                        .set_custom_name(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            Some(name.clone())
                        )
                        .unwrap()
                );
                assert_eq!(
                    stand
                        .custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap(),
                    Some(name.clone())
                );

                let stone = sunrise_items::items::ItemStack::new("minecraft:stone", 1);
                game.spawn_item(lp, stone, [0.5, 70.0, 0.5], [0.0; 3], 0);
                let item_key = lp.common.lv.bodies.items.iter().last().unwrap().0;
                let item_id = lp.common.lv.store.base(item_key).unwrap().id.get();
                let item = game.entity(lp, item_id).unwrap();
                assert_eq!(
                    item.custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                    None
                );
                assert!(
                    item.set_custom_name(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(name.clone())
                    )
                    .unwrap()
                );
                assert_eq!(
                    item.custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                    Some(name)
                );

                // A mob a spawn named with a plain name: no styled text, the name all the same.
                let key = lp
                    .common
                    .lv
                    .store
                    .by_id(mod_api::EntityId::new(15).unwrap())
                    .unwrap()
                    .entity_key()
                    .unwrap();
                game.with_mob_synced(lp, key, |w| {
                    w.set_custom_name(Some(sunrise_sim::store::synced::types::SlotComponent(
                        Tag::String("Plain".into()),
                    )))
                })
                .unwrap();
                assert_eq!(
                    mob.custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                    Some(mod_api::Text::literal("Plain"))
                );

                // A cushion keeps its name on itself, not in the saved data.
                let (seat, _) = sunrise_core::nbt::parse_snbt(
                    r#"{Pos:[2.5d,70d,2.5d],block_pos:[2,70,2],color:"white",CustomName:"Seat"}"#,
                )
                .unwrap();
                game.load_cushion(lp, seat, None);
                let seat_id = game.server.next_entity;
                let cushion = game.entity(lp, seat_id).unwrap();
                assert_eq!(
                    cushion
                        .custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap(),
                    Some(mod_api::Text::literal("Seat"))
                );

                // An experience orb, a kind whose name only its saved `CustomName` holds.
                game.spawn_orbs(lp, [0.5, 70.0, 0.5], 3);
                let orb_key = lp.common.lv.bodies.orbs.iter().last().unwrap().0;
                let orb_id = lp.common.lv.store.base(orb_key).unwrap().id.get();
                let orb = game.entity(lp, orb_id).unwrap();
                assert_eq!(
                    orb.custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                    None
                );
                game.put_saved(lp, orb_id, "CustomName", Some(Tag::String("Shiny".into())));
                assert_eq!(
                    orb.custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                    Some(mod_api::Text::literal("Shiny"))
                );

                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::ZERO,
                    ));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 20, 123,
                );
                let player = game.entity(lp, 20).unwrap();
                assert_eq!(
                    player
                        .custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap(),
                    None
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn custom_name_and_visibility_are_saved_and_load_again() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let mob = push_mob(game, lp, 12, "minecraft:zombie");
                assert_eq!(
                    mob.custom_name_visible(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(false)
                );
                let name = Text::colored("Grumbles", 0xFF5555);
                assert!(
                    mob.set_custom_name(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(name.try_into_api().unwrap())
                    )
                    .unwrap()
                );
                assert!(mob.set_custom_name_visible(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert_eq!(
                    mob.name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .as_deref(),
                    Some("Grumbles")
                );
                assert_eq!(
                    mob.custom_name_visible(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(true)
                );
                let saved = game.entity_nbt(lp, mob).unwrap();
                assert_eq!(saved.get_str("CustomNameVisible"), Some(&Tag::Byte(1)));

                // Taken away: neither the name nor the flag is saved.
                assert!(
                    mob.set_custom_name(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        None
                    )
                    .unwrap()
                );
                assert!(mob.set_custom_name_visible(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    false
                ));
                assert_ne!(
                    mob.name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .as_deref(),
                    Some("Grumbles")
                );
                assert_eq!(
                    mob.custom_name_visible(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(false)
                );
                let cleared = game.entity_nbt(lp, mob).unwrap();
                assert!(!cleared.contains_key(&"CustomName".into()));
                assert!(!cleared.contains_key(&"CustomNameVisible".into()));

                // The saved data loads back with the styled name and the flag.
                let t = game.native_entity_target(lp, mob).unwrap();
                game.apply_entity_nbt(lp, t, Tag::Compound(saved)).unwrap();
                assert_eq!(
                    mob.custom_name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap(),
                    Some(name.try_into_api().unwrap())
                );
                assert_eq!(
                    mob.name(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .as_deref(),
                    Some("Grumbles")
                );
                assert_eq!(
                    mob.custom_name_visible(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(true)
                );

                // An armor stand keeps its name in its own field.
                let stand = push_armor_stand(game, lp, 13);
                assert!(
                    stand
                        .set_custom_name(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            Some(mod_api::Text::literal("Sign"))
                        )
                        .unwrap()
                );
                assert_eq!(
                    stand
                        .name(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .as_deref(),
                    Some("Sign")
                );
                let saved = game.entity_nbt(lp, stand).unwrap();
                let loaded = saved
                    .get_str("CustomName")
                    .map(sunrise_sim::entity_nbt::name_text);
                assert_eq!(loaded, Some(Text::literal("Sign")));
                assert!(
                    stand
                        .set_custom_name(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            None
                        )
                        .unwrap()
                );
                let saved = game.entity_nbt(lp, stand).unwrap();
                assert!(!saved.contains_key(&"CustomName".into()));

                // The dragon keeps no name: refused, and a stale handle too.
                let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                    Vec3::ZERO,
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 14;
                game.admit_dragon(lp, dragon, None);
                let dragon = game.entity(lp, 14).unwrap();
                assert!(
                    !dragon
                        .set_custom_name(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            Some(mod_api::Text::literal("Puff"))
                        )
                        .unwrap()
                );
                assert!(!dragon.set_custom_name_visible(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert!(
                    mob.discard(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
                );
                assert!(
                    !mob.set_custom_name(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Some(mod_api::Text::literal("Gone"))
                    )
                    .unwrap()
                );
                assert_eq!(
                    mob.custom_name_visible(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn classification_is_the_types_category() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                for (id, kind, category) in [
                    (20, "minecraft:zombie", MobCategory::Monster),
                    (21, "minecraft:cow", MobCategory::Creature),
                    (22, "minecraft:bat", MobCategory::Ambient),
                    (23, "minecraft:axolotl", MobCategory::Axolotls),
                    (
                        24,
                        "minecraft:glow_squid",
                        MobCategory::UndergroundWaterCreature,
                    ),
                    (25, "minecraft:dolphin", MobCategory::WaterCreature),
                    (26, "minecraft:cod", MobCategory::WaterAmbient),
                ] {
                    let mob = push_mob(game, lp, id, kind);
                    assert_eq!(
                        mob.classification(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(category),
                        "{kind}"
                    );
                }
                let stand = push_armor_stand(game, lp, 27);
                assert_eq!(
                    stand.classification(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(MobCategory::Misc)
                );
                let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                    Vec3::ZERO,
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 28;
                game.admit_dragon(lp, dragon, None);
                let dragon = game.entity(lp, 28).unwrap();
                assert_eq!(
                    dragon.classification(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(MobCategory::Monster)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn an_entity_is_in_its_level_from_its_join_until_its_removal() {
        use mod_api::{EntityJoinLevelEvent, Flow, Hooks, Host, ServerHost};
        use std::sync::{Arc, Mutex};

        /// Whether the joining entity was in its level while the hook ran.
        struct Observer(Arc<Mutex<Vec<bool>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Observer {
            fn entity_join_level(
                &self,
                host: &mut dyn ServerHost,
                event: &mut EntityJoinLevelEvent<'_>,
            ) -> Flow {
                let host: &dyn Host = host;
                let entity = host.entity(event.subject.id().into()).unwrap();
                self.0.lock().unwrap().push(entity.added_to_level(host));
                Flow::Continue
            }
        }
        let during = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "level-membership-observer",
            Box::new(Observer(during.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    game.native_joins_skip(lp);
                    game.server.next_entity += 1;
                    let id = game.server.next_entity;
                    let cow = push_mob(game, lp, id, "minecraft:cow");
                    // In the lists, but not yet let in.
                    assert!(!cow.added_to_level(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ));
                    game.native_joins_flush(lp, false, 0);
                    assert_eq!(*during.lock().unwrap(), [false]);
                    assert!(cow.added_to_level(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ));
                    assert!(
                        cow.discard(&mut sunrise_gameplay::game::server_side::ServerAt {
                            g: game,
                            lp
                        })
                    );
                    assert!(!cow.added_to_level(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ));
                });
            });
        });
    }
}
