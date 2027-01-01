#[cfg(test)]
pub(crate) mod tests {
    use crate::game::native_entity_refs::tests::with_client_game;
    use mod_api::{Hooks, Identifier, ModEntry, TagMembers, TagsUpdateCause, TagsUpdatedEvent};
    use mod_platform::__private::part_tests::block_key;
    use std::sync::{Arc, Mutex};
    use sunrise_gameplay_common::game::tables::{GameItems, WorldTablesExt};
    use sunrise_protocol::{
        packets::{
            configuration::{RegistryTags, TagEntry, UpdateTags},
            play::{self, Clientbound as C},
        },
        registry::Builtin,
    };

    struct NoSources;

    impl sunrise_world::rows::RegistryRows for NoSources {
        fn row(
            &self,
            _: sunrise_world::rows::RowRegistry,
            _: &sunrise_core::identifier::Identifier,
        ) -> Option<u32> {
            None
        }
        fn has_tag(
            &self,
            _: sunrise_world::rows::RowRegistry,
            _: &sunrise_core::identifier::Identifier,
            _: u32,
        ) -> bool {
            false
        }
    }

    impl sunrise_world::loot::bind::GenerationSources for NoSources {
        fn rows(&self) -> &dyn sunrise_world::rows::RegistryRows {
            self
        }
        fn has_entry(
            &self,
            _: sunrise_world::loot::kinds::RegistryKind,
            _: &sunrise_core::identifier::Identifier,
        ) -> bool {
            false
        }
        fn has_tag(
            &self,
            _: sunrise_world::loot::kinds::RegistryKind,
            _: &sunrise_core::identifier::Identifier,
        ) -> bool {
            false
        }
        fn has_row_tag(
            &self,
            _: sunrise_world::rows::RowRegistry,
            _: &sunrise_core::identifier::Identifier,
        ) -> bool {
            false
        }
        fn has_param_set(&self, _: &sunrise_core::identifier::Identifier) -> bool {
            false
        }
        fn registered(&self) -> Option<&dyn sunrise_world::loot::bind::LootRegistry> {
            None
        }
    }

    pub(crate) fn update(builtin: &Builtin, tags: &[(&str, &str, &[&str])]) -> UpdateTags {
        let mut registries = std::collections::BTreeMap::<_, Vec<_>>::new();
        for &(registry, tag, members) in tags {
            let names = builtin.get(registry).unwrap();
            registries.entry(registry).or_default().push(TagEntry {
                name: tag.into(),
                ids: members.iter().map(|name| names.id(name).unwrap()).collect(),
            });
        }
        UpdateTags {
            registries: registries
                .into_iter()
                .map(|(registry, tags)| RegistryTags {
                    registry: registry.into(),
                    tags,
                })
                .collect(),
        }
    }
    /// The damage types a server syncs in configuration, which a session over an idle pipe never receives.
    pub(crate) fn sync_damage_types(game: &mut sunrise_client_gameplay::game::ClientGame<'_>) {
        let remote = game.client.remote.as_mut().unwrap();
        Arc::make_mut(&mut remote.registries)
            .add(sunrise_client_gameplay::game::client_side::remote_tags::built_in_damage_types());
    }
    pub(crate) fn login() -> C {
        C::Login(play::Login {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: play::SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                seed: 1,
                game_type: 0,
                previous_game_type: None,
                debug: false,
                flat: false,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            online_mode: false,
            enforces_secure_chat: false,
        })
    }
    fn power_update(builtin: &Builtin, tags: &[(&str, &[&str])]) -> UpdateTags {
        let blocks = builtin.get("minecraft:block").unwrap();
        UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:block".into(),
                tags: tags
                    .iter()
                    .map(|(name, members)| TagEntry {
                        name: (*name).into(),
                        ids: members.iter().map(|id| blocks.id(id).unwrap()).collect(),
                    })
                    .collect(),
            }],
        }
    }

    #[derive(Debug, PartialEq)]
    struct Seen {
        cause: TagsUpdateCause,
        items: TagMembers<mod_api::ItemKey>,
        empty_items: TagMembers<mod_api::ItemKey>,
        fluids: TagMembers<mod_api::FluidKey>,
        stone_in_block_tag: Option<bool>,
        dirt_in_block_tag: Option<bool>,
        stick_in_item_tag: Option<bool>,
        lava_in_fluid_tag: Option<bool>,
    }

    struct Probe(Arc<Mutex<Vec<Seen>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Probe {
        fn tags_updated(&self, context: &dyn mod_api::ReloadContext, event: &mut TagsUpdatedEvent) {
            assert!(
                matches!(event.cause, TagsUpdateCause::ClientPacketReceived { .. }),
                "the server's tags are a client's to apply"
            );
            let tags = context.tags();
            let key = |tag| tags.key(&Identifier::parse(tag).unwrap()).unwrap();
            let stick = context
                .item_key(&Identifier::parse("minecraft:stick").unwrap())
                .unwrap();
            let lava = mod_api::__private::fluid_key("minecraft:lava").unwrap();
            let blocks = key("test:blocks").typed();
            let items = key("test:items").typed();
            let fluids = key("test:fluids").typed();
            self.0.lock().unwrap().push(Seen {
                cause: event.cause,
                items: tags.items(items),
                empty_items: tags.items(key("test:empty_items").typed()),
                fluids: tags.fluids(fluids),
                stone_in_block_tag: block_key("minecraft:stone").is_in_tag(tags, blocks),
                dirt_in_block_tag: block_key("minecraft:dirt").is_in_tag(tags, blocks),
                stick_in_item_tag: stick.is_in_tag(tags, items),
                lava_in_fluid_tag: lava.is_in_tag(tags, fluids),
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn item_tag_lists_follow_server_reload_and_client_packets() {
        use {
            sunrise_gameplay::game::lan::sync,
            sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
            sunrise_gameplay::game::native_entity_refs::tests::with_game,
            sunrise_gameplay::game::world_loading::WorldRequest,
        };

        if run_fresh_cases(
            "cut_layout::game::client_side::remote_tags::tests::item_tag_lists_follow_server_reload_and_client_packets",
            "SUNRISE_ITEM_TAG_LIST_FIXTURE",
            &["reload"],
        ) {
            return;
        }

        struct ItemTagProbe(Arc<Mutex<Vec<TagsUpdateCause>>>);
        #[mod_api::__subscriptions]
        impl Hooks for ItemTagProbe {
            fn tags_updated(
                &self,
                context: &dyn mod_api::ReloadContext,
                event: &mut TagsUpdatedEvent,
            ) {
                let mut seen = self.0.lock().unwrap();
                let tags = context.tags();
                let id = |path| Identifier::from_parts("item_tag_listing", path).unwrap();
                // Allocating a key for an unbound name must not make it discoverable.
                tags.key(&id("never_bound")).unwrap();
                let stick = context
                    .item_key(&Identifier::parse("minecraft:stick").unwrap())
                    .unwrap();
                // Login binds the synced damage types before any item tag arrives.
                if tags.item_tag_names().is_none() {
                    assert_eq!(tags.item_tags(stick), None);
                    return;
                }
                let scoped = |names: Option<Vec<Identifier>>| {
                    let mut names: Vec<_> = names
                        .unwrap()
                        .into_iter()
                        .filter(|id| id.namespace() == "item_tag_listing")
                        .collect();
                    names.sort_unstable();
                    names
                };
                let reloaded = seen.len() % 2 == 1;
                let current = if reloaded { "new" } else { "old" };
                assert_eq!(scoped(tags.item_tags(stick)), [id("always"), id(current)]);
                assert_eq!(
                    scoped(tags.item_tag_names()),
                    [id("always"), id("empty"), id(current)]
                );
                let key = |path| tags.key(&id(path)).unwrap().typed();
                assert_eq!(tags.is_in_tag(stick, key(current)), Some(true));
                if reloaded {
                    assert_eq!(tags.is_in_tag(stick, key("old")), Some(false));
                }
                assert_eq!(tags.items(key("empty")), TagMembers::Members(vec![]));
                seen.push(event.cause);
            }
        }

        let save = tempfile::tempdir().unwrap();
        let pack = save.path().join("datapacks/test");
        let tags = pack.join("data/item_tag_listing/tags/item");
        std::fs::create_dir_all(&tags).unwrap();
        std::fs::write(
            save.path().join("datapacks.json"),
            br#"{"enabled":["vanilla","file/test"],"disabled":[]}"#,
        )
        .unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            br#"{"pack":{"description":"Item tag listing fixture","min_format":94,"max_format":94}}"#,
        )
        .unwrap();
        let write = |path: &str, values: &[&str]| {
            std::fs::write(
                tags.join(path),
                serde_json::json!({"values": values}).to_string(),
            )
            .unwrap();
        };
        write("old.json", &["minecraft:stick"]);
        write("always.json", &["minecraft:stick"]);
        write("empty.json", &[]);

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "item_tag_listing",
            Box::new(ItemTagProbe(seen.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            let mut packets = Vec::new();
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let mut request = WorldRequest::new(
                        "test",
                        Some("test"),
                        Some(1),
                        true,
                        None,
                        Arc::new(sunrise_game_data::gamerules::RuleRegistry::vanilla()),
                    )
                    .unwrap();
                    request.save_root = save.path().to_owned();
                    game.load_world(lp, request).unwrap();
                    let packet = |game: &sunrise_gameplay::game::ServerGame<'_>| {
                        sync::sync_data(
                            &game.options.resources,
                            &game.res.core.item_data,
                            GameItems::items(game),
                            &game.pack_files(),
                            &GameItems::items(game).loot_generation_arc(),
                            &NoSources,
                        )
                        .unwrap()
                        .tags
                        .clone()
                    };
                    packets.push(packet(game));
                    std::fs::remove_file(tags.join("old.json")).unwrap();
                    write("new.json", &["minecraft:stick"]);
                    game.reload_datapacks(lp, true, &game.level.enabled_features.clone())
                        .unwrap();
                    packets.push(packet(game));
                });
            });
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, pipe, "Steve").unwrap();
                    sync_damage_types(game);
                    game.handle_packet(lp, login()).unwrap();
                    let stick = mod_api::__private::item_key("minecraft:stick").unwrap();
                    let at = sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp,
                    };
                    let host: &dyn mod_api::Host = &at;
                    assert_eq!(host.tags().item_tags(stick), None);
                    assert_eq!(host.tags().item_tag_names(), None);
                    for packet in packets {
                        game.handle_packet(lp, C::UpdateTags(packet)).unwrap();
                    }
                })
            });
        });
        let received = TagsUpdateCause::ClientPacketReceived {
            integrated_server: false,
        };
        assert_eq!(
            *seen.lock().unwrap(),
            [
                TagsUpdateCause::ServerDataLoad { reload: false },
                TagsUpdateCause::ServerDataLoad { reload: true },
                received,
                received,
            ]
        );
    }
    #[test]
    #[ignore = "daily"]
    fn a_client_notice_reads_each_applied_set_of_server_tags() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("tags_probe", Box::new(Probe(seen.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, pipe, "Steve").unwrap();
                    sync_damage_types(game);
                    let builtin = game.client.remote.as_ref().unwrap().builtin.clone();

                    use mod_api::LoopContext;
                    use sunrise_level::api_context::LoopReader;
                    let tag =
                        mod_api::__private::tag_key(&Identifier::parse("test:items").unwrap())
                            .unwrap()
                            .typed();
                    let stick = mod_api::__private::item_key("minecraft:stick").unwrap();
                    let potion = mod_api::__private::item_key("minecraft:potion").unwrap();
                    let empty_tag = mod_api::__private::tag_key(
                        &Identifier::parse("test:empty_items").unwrap(),
                    )
                    .unwrap()
                    .typed();
                    assert_eq!(
                        mod_api::Tags::items(
                            &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                            tag
                        ),
                        TagMembers::Unavailable
                    );
                    let item_reads = |game: &sunrise_client_gameplay::game::ClientGame<'_>| {
                        let reader = LoopReader(&game.loop_context);
                        let view = reader.context();
                        (
                            view.is_in_tag(stick, tag),
                            view.items_in_tag(tag).map(<[_]>::to_vec),
                        )
                    };

                    // Configuration's tags wait for the login, which binds the client's blocks.
                    let registries = &mut game.client.remote.as_mut().unwrap().registries;
                    Arc::make_mut(registries).add_tags(&update(
                        &builtin,
                        &[
                            (
                                "minecraft:block",
                                "test:blocks",
                                &["minecraft:stone", "minecraft:dirt"],
                            ),
                            ("minecraft:fluid", "test:fluids", &["minecraft:lava"]),
                        ],
                    ));
                    assert!(seen.lock().unwrap().is_empty());
                    assert!(game.native_tag_items().is_none());

                    game.handle_packet(lp, login()).unwrap();
                    let lava = mod_api::__private::fluid_key("minecraft:lava").unwrap();
                    let received = TagsUpdateCause::ClientPacketReceived {
                        integrated_server: false,
                    };
                    assert_eq!(seen.lock().unwrap()[0].stone_in_block_tag, Some(true));
                    assert_eq!(seen.lock().unwrap()[0].items, TagMembers::Unavailable);
                    assert_eq!(seen.lock().unwrap()[0].stick_in_item_tag, None);
                    assert_eq!(item_reads(game), (None, None));

                    game.handle_packet(
                        lp,
                        C::UpdateTags(UpdateTags {
                            registries: vec![RegistryTags {
                                registry: "minecraft:item".into(),
                                tags: Vec::new(),
                            }],
                        }),
                    )
                    .unwrap();
                    assert_eq!(item_reads(game), (Some(false), Some(vec![])));
                    assert_eq!(seen.lock().unwrap()[1].items, TagMembers::Missing);
                    assert_eq!(seen.lock().unwrap()[1].stick_in_item_tag, Some(false));

                    let mut files: Vec<_> =
                        sunrise_gameplay_common::game::native_tags::PACK_BINDING_CASES
                            .iter()
                            .map(|(path, bytes, _)| {
                                (format!("tags/binding:item/{path}"), vec![bytes.to_vec()])
                            })
                            .collect();
                    files.extend([
                        (
                            "tags/test:item/items".into(),
                            vec![br#"{"values":["minecraft:potion","minecraft:stick"]}"#.to_vec()],
                        ),
                        (
                            "tags/test:item/empty_items".into(),
                            vec![br#"{"values":[]}"#.to_vec()],
                        ),
                    ]);
                    let overlay = sunrise_world::loot::PackOverlay::new(&files);
                    let root = &game.options.resources;
                    let item_data = &game.res.core.item_data;
                    // Build the server's item catalog from its packs, not the client table whose
                    // item tags were intentionally replaced by the preceding empty update.
                    let server_items =
                        sunrise_items::items::Items::catalog(root, &overlay, item_data.defaults())
                            .unwrap();
                    let sources = sunrise_gameplay_common::game::lan_common::sync::server_sources(
                        root,
                        item_data,
                        &server_items,
                        &overlay,
                    )
                    .unwrap();
                    let wire = sunrise_sim::lan::data::SyncData::load(
                        root,
                        &overlay,
                        item_data.defaults(),
                        &sources,
                        server_items.loot_generation_arc(),
                        &NoSources,
                    )
                    .unwrap();
                    // Deliver just the item table: the block/fluid snapshots above are independent.
                    let registries = wire
                        .tags
                        .registries
                        .into_iter()
                        .filter(|tags| tags.registry == "minecraft:item")
                        .collect();
                    game.handle_packet(lp, C::UpdateTags(UpdateTags { registries }))
                        .unwrap();
                    for (path, _, is_bound) in
                        sunrise_gameplay_common::game::native_tags::PACK_BINDING_CASES
                    {
                        let key = mod_api::__private::tag_key(
                            &Identifier::parse(&format!("binding:{path}")).unwrap(),
                        )
                        .unwrap()
                        .typed();
                        assert_eq!(
                            mod_api::Tags::items(
                                &sunrise_client_gameplay::game::client_side::ClientAt {
                                    g: game,
                                    lp
                                },
                                key
                            ),
                            if is_bound {
                                TagMembers::Members(vec![])
                            } else {
                                TagMembers::Missing
                            }
                        );
                    }
                    assert_eq!(item_reads(game), (Some(true), Some(vec![potion, stick])));
                    assert_eq!(
                        seen.lock().unwrap()[2],
                        Seen {
                            cause: received,
                            items: TagMembers::Members(vec![potion, stick]),
                            empty_items: TagMembers::Members(vec![]),
                            fluids: TagMembers::Members(vec![lava]),
                            stone_in_block_tag: Some(true),
                            dirt_in_block_tag: Some(true),
                            stick_in_item_tag: Some(true),
                            lava_in_fluid_tag: Some(true),
                        }
                    );

                    game.handle_packet(
                        lp,
                        C::UpdateTags(update(
                            &builtin,
                            &[("minecraft:block", "test:blocks", &["minecraft:stone"])],
                        )),
                    )
                    .unwrap();
                    assert_eq!(item_reads(game), (Some(true), Some(vec![potion, stick])));

                    // An update in play replaces the registries it names and keeps the others.
                    game.handle_packet(
                        lp,
                        C::UpdateTags(update(
                            &builtin,
                            &[
                                ("minecraft:block", "test:blocks", &["minecraft:dirt"]),
                                ("minecraft:item", "test:other", &["minecraft:stick"]),
                            ],
                        )),
                    )
                    .unwrap();
                    assert_eq!(item_reads(game), (Some(false), Some(vec![])));
                    assert_eq!(
                        mod_api::Tags::items(
                            &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                            empty_tag
                        ),
                        TagMembers::Missing
                    );
                    let seen = seen.lock().unwrap();
                    assert_eq!(seen.len(), 5);
                    assert_eq!(
                        seen[4],
                        Seen {
                            cause: received,
                            items: TagMembers::Missing,
                            empty_items: TagMembers::Missing,
                            fluids: TagMembers::Members(vec![lava]),
                            stone_in_block_tag: Some(false),
                            dirt_in_block_tag: Some(true),
                            stick_in_item_tag: Some(false),
                            lava_in_fluid_tag: Some(true),
                        }
                    );
                });
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn remote_tag_packets_rebuild_vanilla_enchant_providers_and_transmitters_without_mods() {
        use {
            crate::game::client_side::enchant_power_beam_tests::enchant_particles,
            crate::game::client_side::enchant_power_beam_tests::place,
        };
        mod_platform::testing::with_mods(Vec::new().into(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, pipe, "PowerTags").unwrap();
                    sync_damage_types(game);
                    game.handle_packet(lp, login()).unwrap();
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                    place(game, lp, [0, 0, 0], "minecraft:enchanting_table");
                    place(game, lp, [-2, 0, -1], "minecraft:bookshelf");
                    let builtin = game.client.remote.as_ref().unwrap().builtin.clone();
                    let mut send = |providers: &[&str], transmitters: &[&str]| {
                        game.handle_packet(
                            lp,
                            C::UpdateTags(power_update(
                                &builtin,
                                &[
                                    ("minecraft:enchantment_power_provider", providers),
                                    ("minecraft:enchantment_power_transmitter", transmitters),
                                ],
                            )),
                        )
                        .unwrap();
                        enchant_particles(game, lp)
                    };
                    assert!(send(&["minecraft:bookshelf"], &["minecraft:air"]) > 0);
                    assert_eq!(send(&[], &["minecraft:air"]), 0, "provider tag removed");
                    assert!(send(&["minecraft:bookshelf"], &["minecraft:air"]) > 0);
                    assert_eq!(
                        send(&["minecraft:bookshelf"], &[]),
                        0,
                        "transmitter tag removed"
                    );
                    assert!(send(&["minecraft:bookshelf"], &["minecraft:air"]) > 0);
                });
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn remote_enchant_snapshot_follows_tag_rebinding_and_tags_updated_callbacks() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use {
            crate::game::client_side::enchant_power_beam_tests::enchant_particles,
            crate::game::client_side::enchant_power_beam_tests::place,
        };
        static ENABLED: AtomicBool = AtomicBool::new(false);
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        static NOTICES: AtomicUsize = AtomicUsize::new(0);
        struct Provider(mod_api::TagKey<mod_api::BlockKey>);
        #[mod_api::sunrise_part]
        impl mod_api::BlockPart for Provider {
            fn enchant_power_bonus(
                &self,
                host: &dyn mod_api::Host,
                event: &mut mod_api::EnchantPowerBonusEvent,
            ) {
                CALLS.fetch_add(1, Ordering::Relaxed);
                let received = event.state.is_in_tag(host.tags(), self.0) == Some(true);
                event.power = if received && ENABLED.load(Ordering::Relaxed) {
                    2.0
                } else {
                    0.0
                };
            }
        }
        struct PowerMod {
            glass: std::sync::OnceLock<mod_api::BlockKey>,
            enabled: std::sync::OnceLock<mod_api::TagKey<mod_api::BlockKey>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for PowerMod {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                let _ = self.glass.set(r.block_key("minecraft:glass"));
                let providers = r.tag_key("power_test:providers").typed();
                let _ = self.enabled.set(r.tag_key("power_test:enabled").typed());
                r.block_part_tag("power_test:providers", Provider(providers));
            }
            fn tags_updated(
                &self,
                context: &dyn mod_api::ReloadContext,
                event: &mut TagsUpdatedEvent,
            ) {
                if !matches!(event.cause, TagsUpdateCause::ClientPacketReceived { .. }) {
                    return;
                }
                ENABLED.store(
                    self.glass
                        .get()
                        .unwrap()
                        .is_in_tag(context.tags(), *self.enabled.get().unwrap())
                        == Some(true),
                    Ordering::Relaxed,
                );
                NOTICES.fetch_add(1, Ordering::Relaxed);
            }
        }
        let mods: mod_api::Mods = vec![ModEntry::new(
            "power_test",
            Box::new(PowerMod {
                glass: std::sync::OnceLock::new(),
                enabled: std::sync::OnceLock::new(),
            }),
        )]
        .into();
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        crate::entry::install_client_hooks();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, pipe, "PowerCallbacks").unwrap();
                    sync_damage_types(game);
                    game.handle_packet(lp, login()).unwrap();
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                    place(game, lp, [0, 0, 0], "minecraft:enchanting_table");
                    place(game, lp, [-2, 0, -1], "minecraft:glass");
                    let builtin = game.client.remote.as_ref().unwrap().builtin.clone();
                    let mut send = |attached: bool, enabled: bool| {
                        let calls = CALLS.load(Ordering::Relaxed);
                        let notices = NOTICES.load(Ordering::Relaxed);
                        game.handle_packet(
                            lp,
                            C::UpdateTags(power_update(
                                &builtin,
                                &[
                                    ("minecraft:enchantment_power_provider", &[]),
                                    (
                                        "minecraft:enchantment_power_transmitter",
                                        &["minecraft:air"],
                                    ),
                                    (
                                        "power_test:providers",
                                        if attached { &["minecraft:glass"] } else { &[] },
                                    ),
                                    (
                                        "power_test:enabled",
                                        if enabled { &["minecraft:glass"] } else { &[] },
                                    ),
                                ],
                            )),
                        )
                        .unwrap();
                        assert_eq!(NOTICES.load(Ordering::Relaxed), notices + 1);
                        assert_eq!(
                            CALLS.load(Ordering::Relaxed),
                            calls + usize::from(attached),
                            "one snapshot after publication, never before the callback"
                        );
                        let particles = enchant_particles(game, lp);
                        assert_eq!(
                            CALLS.load(Ordering::Relaxed),
                            calls + usize::from(attached),
                            "particle frames must not query parts"
                        );
                        particles
                    };
                    assert!(
                        send(true, true) > 0,
                        "new tags visible to both callback and part"
                    );
                    assert_eq!(
                        send(true, false),
                        0,
                        "callback answer changed before snapshot"
                    );
                    assert!(send(true, true) > 0);
                    assert_eq!(
                        send(false, true),
                        0,
                        "tag-bound part detached before snapshot"
                    );
                });
            });
        });
    }
    /// A client's damage type tags are the ones its server sent, at join and after a tag
    /// update, for its own tag service, a tag listener and the hit host of a mount it predicts.
    /// A loaded shader pack's `%tag` entries (4.1) follow the tags a server sends, at once:
    /// `ClientboundUpdateTags` in play replaces them, and the pack's entity, item and block
    /// entity ids read the new members before any frame, a name's own entry still winning.
    #[test]
    #[ignore = "daily"]
    fn a_shader_packs_tag_ids_follow_the_servers_tags() {
        use sunrise_items::items::TagRegistry;
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                game.connect_local(lp, pipe, "Steve").unwrap();
                sync_damage_types(game);
                let builtin = game.client.remote.as_ref().unwrap().builtin.clone();
                game.handle_packet(lp, login()).unwrap();
                game.client.pack_ids = Some(
                    sunrise_client_gameplay::game::client_side::shader_packs::PackIds::of_files(
                        game,
                        "block.42=%test:signs\n",
                        "item.10=%test:blades\nitem.11=minecraft:iron_sword\n",
                        "entity.20=%test:bones\nentity.21=minecraft:stray\n",
                    ),
                );
                let registry = game.pack.assets.registry;
                let oak_sign = registry.default_state("minecraft:oak_sign").unwrap().0;
                let reads = |game: &sunrise_client_gameplay::game::ClientGame<'_>| {
                    game.client.entity_spans.borrow_mut().clear();
                    game.mark_block_entity(0, oak_sign);
                    let sign = game.client.entity_spans.borrow()[0].id;
                    [
                        game.entity_part_span(0, "minecraft:skeleton", false)
                            .unwrap()
                            .id,
                        game.entity_part_span(0, "minecraft:stray", false)
                            .unwrap()
                            .id,
                        game.rendered_item_id("minecraft:iron_sword"),
                        game.rendered_item_id("minecraft:golden_sword"),
                        sign,
                    ]
                };
                // No such tags yet: the names' own entries, and the ids of names the files lack.
                assert_eq!(reads(game), [65535, 21, 11, 65535, 65535]);
                let send = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                            lp: &mut sunrise_client_gameplay::game::ClientTurn,
                            bones: &[&str],
                            blades: &[&str],
                            signs| {
                    let update = update(
                        &builtin,
                        &[
                            ("minecraft:entity_type", "test:bones", bones),
                            ("minecraft:item", "test:blades", blades),
                            ("minecraft:block", "test:signs", signs),
                        ],
                    );
                    game.handle_packet(lp, C::UpdateTags(update)).unwrap();
                };
                send(
                    game,
                    lp,
                    &["minecraft:skeleton", "minecraft:stray"],
                    &["minecraft:golden_sword", "minecraft:iron_sword"],
                    &["minecraft:oak_sign"],
                );
                assert_eq!(reads(game), [20, 21, 11, 10, 42]);
                // Block and item tables that don't hold the tags the server sent: the ids still
                // read the sent tags.
                let mut window = game.items().clone();
                window.set_tags(TagRegistry::Block, Default::default());
                window.set_tags(TagRegistry::Item, Default::default());
                game.server_items = Some(Arc::new(window));
                game.sync_pack_ids();
                assert_eq!(reads(game), [20, 21, 11, 10, 42], "the sent tags");
                send(
                    game,
                    lp,
                    &["minecraft:stray"],
                    &["minecraft:iron_sword"],
                    &[],
                );
                assert_eq!(reads(game), [65535, 21, 11, 65535, 65535]);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_client_reads_the_damage_type_tags_its_server_sent() {
        use mod_api::{LevelHost, Tags};
        use sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases;
        if run_fresh_cases(
            "cut_layout::game::client_side::remote_tags::tests::a_client_reads_the_damage_type_tags_its_server_sent",
            "SUNRISE_TEST_CLIENT_DAMAGE_TYPE_TAGS",
            &["client", "no_group"],
        ) {
            return;
        }
        let case = std::env::var("SUNRISE_TEST_CLIENT_DAMAGE_TYPE_TAGS").unwrap();
        const TYPES: [&str; 3] = [
            "minecraft:arrow",
            "minecraft:mob_attack",
            "minecraft:in_fire",
        ];
        /// Whether `arrow` and `mob_attack` are in `minecraft:is_projectile`, and what an
        /// unknown damage type answers.
        type Reads = [Option<bool>; 3];
        fn reads(tags: &dyn Tags) -> Reads {
            let key = tags
                .key(&Identifier::parse("minecraft:is_projectile").unwrap())
                .unwrap()
                .typed();
            [
                tags.damage_type_in_tag("minecraft:arrow", key),
                tags.damage_type_in_tag("minecraft:mob_attack", key),
                tags.damage_type_in_tag("test:no_such_damage_type", key),
            ]
        }
        struct DamageTagProbe(Arc<Mutex<Vec<Reads>>>);
        #[mod_api::__subscriptions]
        impl Hooks for DamageTagProbe {
            fn tags_updated(&self, context: &dyn mod_api::ReloadContext, _: &mut TagsUpdatedEvent) {
                self.0.lock().unwrap().push(reads(context.tags()));
            }
        }
        // `is_projectile` holding the damage types at these registry ids.
        let projectiles = |ids: Vec<i32>| UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:damage_type".into(),
                tags: vec![TagEntry {
                    name: "minecraft:is_projectile".into(),
                    ids,
                }],
            }],
        };
        let predicting =
            |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
             lp: &mut sunrise_client_gameplay::game::ClientTurn| {
                let hooks = game.damage_hooks.client_side();
                let mut lent = sunrise_sim::health::LentLevel::take(&mut lp.common.lv.world)
                    .expect("the level random is not lent");
                let seen = {
                    let hit = sunrise_gameplay_common::game::native_hooks::HitLevel(
                        game.predicting_damage_level(lp, &mut lent, &hooks),
                    );
                    reads(hit.tags())
                };
                assert!(lent.give_back(&mut lp.common.lv.world).is_ok());
                seen
            };
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "damage_tag_probe",
            Box::new(DamageTagProbe(seen.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, pipe, "Steve").unwrap();
                    let mut damage_types =
                        sunrise_client_gameplay::game::client_side::remote_tags::built_in_damage_types();
                    // TYPES sync first, so the tags below name them by ids 0, 1 and 2.
                    let rest = std::mem::take(&mut damage_types.entries);
                    damage_types.entries = TYPES
                        .iter()
                        .map(|&id| sunrise_protocol::packets::configuration::RegistryEntry {
                            id: id.into(),
                            data: None,
                        })
                        .chain(
                            rest.into_iter()
                                .filter(|entry| !TYPES.contains(&entry.id.as_str())),
                        )
                        .collect();
                    let registries =
                        Arc::make_mut(&mut game.client.remote.as_mut().unwrap().registries);
                    registries.add(damage_types);
                    if case == "no_group" {
                        // A registry sent with no damage type tags: its types are known and
                        // in no tag; an unknown type stays unanswered.
                        game.handle_packet(lp, login()).unwrap();
                        let joined = [Some(false), Some(false), None];
                        assert_eq!(
                            reads(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: game,
                                lp: &*lp
                            }),
                            joined,
                            "at join with no tag group"
                        );
                        assert_eq!(predicting(game, lp), joined, "the predicting hit host");
                        assert_eq!(*seen.lock().unwrap(), [joined]);
                        return;
                    }
                    registries.add_tags(&projectiles(vec![0]));
                    assert_eq!(
                        reads(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        [None; 3],
                        "before the login installs them"
                    );
                    // Only a driven mount builds the predicting host, so before login none can.
                    assert!(
                        game.client
                            .remote
                            .as_ref()
                            .unwrap()
                            .tag_generation()
                            .is_none(),
                        "no tag generation before the login"
                    );
                    assert!(!game.remote_riding(), "nothing ridden before the login");
                    assert!(
                        !game.remote_ride(lp, sunrise_sim::sprint::Keys::default()),
                        "no mount ticks, so no predicting hit host, before the login"
                    );

                    game.handle_packet(lp, login()).unwrap();
                    let joined = [Some(true), Some(false), None];
                    assert_eq!(
                        reads(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        joined,
                        "at join"
                    );
                    assert_eq!(
                        predicting(game, lp),
                        joined,
                        "the predicting hit host at join"
                    );

                    game.handle_packet(lp, C::UpdateTags(projectiles(vec![1])))
                        .unwrap();
                    let updated = [Some(false), Some(true), None];
                    assert_eq!(
                        reads(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        updated,
                        "after a tag update"
                    );
                    assert_eq!(
                        predicting(game, lp),
                        updated,
                        "the predicting hit host after it"
                    );
                    assert_eq!(*seen.lock().unwrap(), [joined, updated]);
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn remote_block_tags_exclude_generated_class_tags_and_follow_updates() {
        use mod_api::Tags as _;

        struct TagPresenceMod;
        #[mod_api::__subscriptions]
        impl Hooks for TagPresenceMod {}

        let mods = vec![ModEntry::new("tag_presence", Box::new(TagPresenceMod))].into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    fn at<'a, 'g>(
                        g: &'a sunrise_client_gameplay::game::ClientGame<'g>,
                        lp: &'a sunrise_client_gameplay::game::ClientTurn,
                    ) -> sunrise_client_gameplay::game::client_side::ClientAtRef<'a, 'g>
                    {
                        sunrise_client_gameplay::game::client_side::ClientAtRef { g, lp }
                    }
                    let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, pipe, "Steve").unwrap();
                    let builtin = game.client.remote.as_ref().unwrap().builtin.clone();
                    game.handle_packet(lp, login()).unwrap();

                    let oak_fence = block_key("minecraft:oak_fence");
                    let water = mod_api::__private::fluid_key("minecraft:water").unwrap();
                    assert_eq!(at(game, lp).block_tags(oak_fence), None);
                    assert_eq!(at(game, lp).fluid_tags(water), None);

                    game.handle_packet(
                        lp,
                        C::UpdateTags(UpdateTags {
                            registries: vec![
                                RegistryTags {
                                    registry: "minecraft:block".into(),
                                    tags: Vec::new(),
                                },
                                RegistryTags {
                                    registry: "minecraft:fluid".into(),
                                    tags: Vec::new(),
                                },
                            ],
                        }),
                    )
                    .unwrap();
                    let class_fence = at(game, lp)
                        .key(&Identifier::parse("sunrise:class/fence").unwrap())
                        .unwrap()
                        .typed();
                    assert_eq!(
                        at(game, lp).block_in_tag(oak_fence, class_fence),
                        Some(true)
                    );
                    assert_eq!(at(game, lp).block_tags(oak_fence), Some(Vec::new()));
                    assert_eq!(at(game, lp).fluid_tags(water), Some(Vec::new()));

                    game.handle_packet(
                        lp,
                        C::UpdateTags(update(
                            &builtin,
                            &[
                                ("minecraft:block", "test:first", &["minecraft:oak_fence"]),
                                ("minecraft:fluid", "test:first_fluid", &["minecraft:water"]),
                            ],
                        )),
                    )
                    .unwrap();
                    assert_eq!(
                        at(game, lp).block_tags(oak_fence),
                        Some(vec![Identifier::parse("test:first").unwrap()])
                    );
                    assert_eq!(
                        at(game, lp).fluid_tags(water),
                        Some(vec![Identifier::parse("test:first_fluid").unwrap()])
                    );

                    game.handle_packet(
                        lp,
                        C::UpdateTags(update(
                            &builtin,
                            &[
                                ("minecraft:block", "test:second", &["minecraft:oak_fence"]),
                                ("minecraft:fluid", "test:second_fluid", &["minecraft:water"]),
                            ],
                        )),
                    )
                    .unwrap();
                    assert_eq!(
                        at(game, lp).block_tags(oak_fence),
                        Some(vec![Identifier::parse("test:second").unwrap()])
                    );
                    assert_eq!(
                        at(game, lp).fluid_tags(water),
                        Some(vec![Identifier::parse("test:second_fluid").unwrap()])
                    );
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn recipe_fluid_ingredient_follows_live_tags_and_reloads() {
        use {
            crate::native_item_places_test_support::with_game_role_client,
            sunrise_core::prepared_test_support::{SERVER_INPUTS, WORLDGEN_INPUTS},
            sunrise_gameplay::game::lan::sync,
            sunrise_gameplay::game::native_entity_refs::tests::{run_fresh_cases, with_game_at},
            sunrise_gameplay::game::world_loading::WorldRequest,
            sunrise_gameplay_common::game::execution_role::ExecutionRole,
        };

        if run_fresh_cases(
            "cut_layout::game::client_side::remote_tags::tests::recipe_fluid_ingredient_follows_live_tags_and_reloads",
            "SUNRISE_FLUID_INGREDIENT_RELOAD_FIXTURE",
            &["reload"],
        ) {
            return;
        }

        const PLAIN: &str = r#"{"ingredient": "minecraft:water", "amount": 1000}"#;
        const TAG: &str = r##"{"ingredient": "#minecraft:water", "amount": 1000}"##;
        const COMBINED: &str =
            r##"{"ingredient": ["#minecraft:water", "minecraft:lava"], "amount": 1000}"##;
        const COOLANT: &str = r##"{"ingredient": "#fluid_ing_test:coolant", "amount": 1000}"##;
        const UNKNOWN: &str = r#"{"ingredient": "minecraft:no_such_fluid", "amount": 1000}"#;
        const COMPONENTS: &str = r#"{"ingredient": {"type": "neoforge:components", "fluids": "minecraft:water", "components": {}}, "amount": 1000}"#;

        fn check_unpublished<H: mod_api::prelude::RecipesHost + ?Sized>(recipes: &H) {
            assert!(recipes.recipe_fluid_ingredient(PLAIN).unwrap().is_none());
            assert!(recipes.recipe_fluid_ingredient(TAG).unwrap().is_none());
            assert!(recipes.recipe_fluid_ingredient(COOLANT).unwrap().is_none());
            assert_eq!(
                recipes.recipe_fluid_ingredient("not json").unwrap_err(),
                mod_api::RecipeJsonError::InvalidJson
            );
        }

        fn check_all<H: mod_api::prelude::RecipesHost + ?Sized>(
            recipes: &H,
            water: mod_api::FluidKey,
            lava: mod_api::FluidKey,
            emptied: bool,
        ) {
            let water_1000 = mod_api::FluidStack::new(water, 1000);
            let water_999 = mod_api::FluidStack::new(water, 999);
            let lava_1000 = mod_api::FluidStack::new(lava, 1000);

            let plain = recipes
                .recipe_fluid_ingredient(PLAIN)
                .unwrap()
                .expect("plain fluid id parses after publication");
            assert!(plain.test(&water_1000));
            assert!(!plain.test(&lava_1000));

            let combined = recipes
                .recipe_fluid_ingredient(COMBINED)
                .unwrap()
                .expect("combined fluid ingredient parses");
            assert!(combined.test(&water_1000));
            assert!(combined.test(&lava_1000));
            assert!(!combined.test(&water_999));

            assert!(recipes.recipe_fluid_ingredient(UNKNOWN).unwrap().is_none());
            assert!(
                recipes
                    .recipe_fluid_ingredient(COMPONENTS)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                recipes.recipe_fluid_ingredient("not json").unwrap_err(),
                mod_api::RecipeJsonError::InvalidJson
            );

            let coolant = recipes
                .recipe_fluid_ingredient(COOLANT)
                .unwrap()
                .expect("existing tag parses even when emptied");
            if emptied {
                assert!(coolant.ingredient.fluids().is_empty());
                assert!(!coolant.test(&water_1000));
            } else {
                assert!(coolant.test(&water_1000));
                assert!(!coolant.test(&water_999));
                assert!(!coolant.test(&lava_1000));
            }
        }

        struct FluidIngredientProbe {
            seen: Arc<Mutex<Vec<TagsUpdateCause>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for FluidIngredientProbe {
            fn tags_updated(
                &self,
                context: &dyn mod_api::ReloadContext,
                event: &mut TagsUpdatedEvent,
            ) {
                let mut seen = self.seen.lock().unwrap();
                let water = context.fluid_key("minecraft:water").unwrap();
                // Login binds the synced damage types before any fluid tag arrives.
                if context.tags().fluid_tags(water).is_none() {
                    check_unpublished(context);
                    return;
                }
                let emptied = seen.len() % 2 == 1;
                let lava = context.fluid_key("minecraft:lava").unwrap();
                check_all(context, water, lava, emptied);
                seen.push(event.cause);
            }
        }

        let root = crate::prepared_test_root::prepared_root(&[SERVER_INPUTS, WORLDGEN_INPUTS]);
        let save = tempfile::tempdir().unwrap();
        let pack = save.path().join("datapacks/test");
        let fluid_tags = pack.join("data/fluid_ing_test/tags/fluid");
        std::fs::create_dir_all(&fluid_tags).unwrap();
        std::fs::write(
            save.path().join("datapacks.json"),
            br#"{"enabled":["vanilla","file/test"],"disabled":[]}"#,
        )
        .unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            br#"{"pack":{"description":"Fluid ingredient reload fixture","min_format":94,"max_format":94}}"#,
        )
        .unwrap();
        let write_coolant = |replace: bool, values: &[&str]| {
            std::fs::write(
                fluid_tags.join("coolant.json"),
                serde_json::json!({"replace": replace, "values": values}).to_string(),
            )
            .unwrap();
        };
        write_coolant(false, &["minecraft:water"]);

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "fluid_ing_test",
            Box::new(FluidIngredientProbe { seen: seen.clone() }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            let mut packets = Vec::new();
            with_game_at(root.clone(), |game| {
                game.with_turn(|game, lp| {
                    let at = sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp,
                    };
                    let host: &dyn mod_api::Host = &at;
                    check_unpublished(host);

                    let mut request = WorldRequest::new(
                        "test",
                        Some("test"),
                        Some(1),
                        true,
                        None,
                        Arc::new(sunrise_game_data::gamerules::RuleRegistry::vanilla()),
                    )
                    .unwrap();
                    request.save_root = save.path().to_owned();
                    game.load_world(lp, request).unwrap();
                    let at = sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp,
                    };
                    let host: &dyn mod_api::Host = &at;
                    let water = host.fluid_key("minecraft:water").unwrap();
                    let lava = host.fluid_key("minecraft:lava").unwrap();
                    check_all(host, water, lava, false);

                    let packet = |game: &sunrise_gameplay::game::ServerGame<'_>| {
                        sync::sync_data(
                            &game.options.resources,
                            &game.res.core.item_data,
                            GameItems::items(game),
                            &game.pack_files(),
                            &GameItems::items(game).loot_generation_arc(),
                            &NoSources,
                        )
                        .unwrap()
                        .tags
                        .clone()
                    };
                    packets.push(packet(game));

                    write_coolant(true, &[]);
                    game.reload_datapacks(lp, true, &game.level.enabled_features.clone())
                        .unwrap();
                    let at = sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp,
                    };
                    let host: &dyn mod_api::Host = &at;
                    check_all(host, water, lava, true);
                    packets.push(packet(game));
                });
            });
            with_game_role_client(root.clone(), ExecutionRole::Client, |game| {
                game.with_here(|game, lp| {
                    let at = sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp,
                    };
                    let host: &dyn mod_api::Host = &at;
                    check_unpublished(host);

                    let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, pipe, "Steve").unwrap();
                    sync_damage_types(game);
                    game.handle_packet(lp, login()).unwrap();
                    let at = sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp,
                    };
                    let host: &dyn mod_api::Host = &at;
                    check_unpublished(host);

                    let water = mod_api::__private::fluid_key("minecraft:water").unwrap();
                    let lava = mod_api::__private::fluid_key("minecraft:lava").unwrap();
                    for (index, packet) in packets.into_iter().enumerate() {
                        game.handle_packet(lp, C::UpdateTags(packet)).unwrap();
                        let at = sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: &*game,
                            lp: &*lp,
                        };
                        let host: &dyn mod_api::Host = &at;
                        check_all(host, water, lava, index == 1);
                    }
                });
            });
        });
        let received = TagsUpdateCause::ClientPacketReceived {
            integrated_server: false,
        };
        assert_eq!(
            *seen.lock().unwrap(),
            [
                TagsUpdateCause::ServerDataLoad { reload: false },
                TagsUpdateCause::ServerDataLoad { reload: true },
                received,
                received,
            ]
        );
    }
}
