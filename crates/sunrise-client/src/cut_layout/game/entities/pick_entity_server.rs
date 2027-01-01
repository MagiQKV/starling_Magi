#![cfg(test)]

#[cfg(test)]
pub(crate) mod tests {
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_gameplay_common::game::creatures::SpawnSite;
    use sunrise_gameplay_common::game::dragon_common::dragon_part_id;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
    use sunrise_gameplay_common::game::pick_entity_common::PickEntityCommonGameExt1;
    use sunrise_items::items::ItemStack;
    use sunrise_sim::motion::PlayerMotion;

    #[test]
    #[ignore = "daily"]
    fn an_entitys_pick_result_reads_through_its_handle() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::pick_entity_server::tests::an_entitys_pick_result_reads_through_its_handle",
            || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        lp.common
                            .pl
                            .player
                            .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 65.0, 0.5)));
                        sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                            game, lp, 20, 123,
                        );
                        // The summoned entities resolve in a loaded chunk.
                        lp.common.lv.world.chunks.insert(
                            (0, 0),
                            std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                        );
                        lp.common
                            .lv
                            .block_ticks
                            .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                            .unwrap();
                        let mut summon = |kind: &str, nbt: &str| match game
                            .summon_with_nbt(lp, kind, [2.5, 65.0, 2.5], nbt)
                            .unwrap()
                        {
                            Some(
                                Target::Mob(id)
                                | Target::Stand(id)
                                | Target::Boat(id)
                                | Target::Frame(id)
                                | Target::Projectile(id),
                            ) => id,
                            other => panic!("{kind} summoned as {other:?}"),
                        };
                        let cases = [
                            (
                                summon("minecraft:zombie", "{}"),
                                Some("minecraft:zombie_spawn_egg"),
                            ),
                            (
                                summon("minecraft:armor_stand", "{}"),
                                Some("minecraft:armor_stand"),
                            ),
                            (
                                summon("minecraft:oak_boat", "{}"),
                                Some("minecraft:oak_boat"),
                            ),
                            (
                                summon(
                                    "minecraft:item_frame",
                                    r#"{Item:{id:"minecraft:diamond",count:1}}"#,
                                ),
                                Some("minecraft:diamond"),
                            ),
                            (summon("minecraft:arrow", "{}"), None),
                            (20, None),
                        ];
                        for (id, want) in cases {
                            let entity = game
                                .entity(lp, id)
                                .unwrap_or_else(|| panic!("no handle for {id}"));
                            let picked = entity
                                .pick_result(&sunrise_gameplay::game::server_side::ServerAtRef {
                                    g: game,
                                    lp: &*lp,
                                })
                                .map(|stack| {
                                    mod_api::__private::item_key_id(stack.item())
                                        .unwrap()
                                        .to_owned()
                                });
                            assert_eq!(picked.as_deref(), want, "entity {id}");
                        }
                    })
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn server_entity_pick_returns_lead_and_delegates_dragon_parts() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::pick_entity_server::tests::server_entity_pick_returns_lead_and_delegates_dragon_parts",
            || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        lp.common
                            .pl
                            .player
                            .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 65.0, 0.5)));
                        let knot = game.tie_knot(lp, [0, 65, 2]);
                        let far_knot = game.tie_knot(lp, [0, 65, 10]);
                        let Some(Target::Other(explicit_knot)) = game
                            .summon_with_nbt(lp, "minecraft:leash_knot", [1.5, 65.0, 2.5], "{}")
                            .unwrap()
                        else {
                            panic!("expected an explicit leash knot");
                        };
                        for id in [knot, explicit_knot] {
                            assert!(
                                game.within_entity_range(lp, id as i32),
                                "knot {id} is reachable"
                            );
                            assert_eq!(
                                game.pick_result_of(lp, id as i32),
                                Some(ItemStack::new("minecraft:lead", 1))
                            );
                        }
                        assert!(
                            !game.within_entity_range(lp, far_knot as i32),
                            "far knot outside reach+3 must fail server reach"
                        );
                        // Cross the signed i32 boundary so later dragon parts carry negative wire IDs.
                        game.server.next_entity = (i32::MAX as u32) - 3;
                        let dragon = game
                            .spawn_dragon_facing(lp, [0.5, 65.0, 3.5], SpawnSite::Plain, Some(0.0))
                            .unwrap();
                        let parent_result = game.pick_result_of(lp, dragon as i32);
                        assert_eq!(
                            parent_result,
                            Some(ItemStack::new("minecraft:ender_dragon_spawn_egg", 1))
                        );
                        let body_part_id = dragon_part_id(dragon, 2) as i32;
                        assert!(body_part_id < 0, "expected negative signed part wire ID");
                        assert!(game.within_entity_range(lp, body_part_id));
                        for part in 0..8 {
                            assert_eq!(
                                game.pick_result_of(lp, dragon_part_id(dragon, part) as i32),
                                parent_result
                            );
                        }

                        // Exercise the real PickItemFromEntity server packet handler through a creative guest.
                        let (mut hub, _rx, _other) =
                            sunrise_gameplay::game::server_side::lan_particles::tests::test_hub(
                                "PickEntity",
                                Vec::new(),
                                None,
                            );
                        let gi = hub.guests.connection_index(1).unwrap();
                        for at in 0..hub.guests.len() {
                            let (conn, uuid, entity_id, name) = {
                                let g = &hub.guests[at];
                                (g.conn, g.uuid, g.entity_id, g.name.as_str().into())
                            };
                            let key = sunrise_sim::lan::PlayerSlab::allocate(
                                &mut game.server.players,
                                sunrise_sim::lan::ActorIdentity {
                                    conn,
                                    uuid,
                                    entity_id,
                                    fake: false,
                                    name,
                                },
                            )
                            .unwrap();
                            sunrise_sim::lan::PlayerSlab::set_link(
                                &mut game.server.players,
                                key,
                                sunrise_sim::lan::GuestLink::Listed,
                            );
                            hub.guests.update(at, |g| g.player = key);
                        }
                        let key = hub.guests[gi].player;
                        game.server
                            .players
                            .get_mut(key)
                            .unwrap()
                            .body_parts()
                            .seed([0.5, 65.0, 0.5]);
                        game.server
                            .players
                            .get_mut(key)
                            .unwrap()
                            .mode_parts()
                            .set_mode(sunrise_core::game_mode::GameMode::Creative);
                        hub.guests.update(gi, |g| {
                            g.placed = true;
                            g.dimension = "minecraft:overworld".into();
                        });
                        {
                            let record = game.server.players.get_mut(key).unwrap();
                            record.common.inventory[0] = None;
                            record.common.selected = 0;
                        }
                        game.install_test_hub(lp, hub);

                        for (id, expected) in [
                            (far_knot as i32, None),
                            (knot as i32, Some("minecraft:lead")),
                            (explicit_knot as i32, Some("minecraft:lead")),
                            (body_part_id, Some("minecraft:ender_dragon_spawn_egg")),
                        ] {
                            {
                                let record = game.server.players.get_mut(key).unwrap();
                                record.common.inventory[0] = None;
                                record.common.selected = 0;
                            }
                            game.lan_guest_packet(
                                lp,
                                1,
                                sunrise_protocol::packets::play::Serverbound::PickItemFromEntity(
                                    sunrise_protocol::packets::play::PickItemFromEntity {
                                        id,
                                        include_data: false,
                                    },
                                ),
                            );
                            let held = game.server.players.get(key).unwrap().common.inventory[0]
                                .as_ref()
                                .map(|s| &*s.item);
                            assert_eq!(held, expected, "PickItemFromEntity({id})");
                        }
                    })
                });
            },
        );
    }
}
