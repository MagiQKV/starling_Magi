#![cfg(test)]

#[cfg(test)]
mod attachment_membership_tests {
    use mod_api::EntityId;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_gameplay_common::game::mod_api_host::AttachmentAccess;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
    use sunrise_gameplay_common::game::{fishing_common::Hook, resident_state::LevelBodies};
    use sunrise_sim::{
        mobs::Mob,
        store::{
            base::{DEFAULT_MAX_AIR, EntityBase},
            cold::ColdBase,
            entity_store::FamilyBody,
            key::EntityKey,
        },
    };
    use {
        sunrise_gameplay::game::native_entity_refs::tests::with_game,
        sunrise_gameplay_common::game::commands_common::Target,
    };

    fn admit_at(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
        at: Vec3,
        insert: impl FnOnce(&mut LevelBodies, EntityKey),
    ) {
        let kind = mod_api::__private::resolved_entity_type_key(kind).unwrap();
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        let bounds = Aabb::new(at, Vec3::new(at.x + 1.0, at.y + 1.0, at.z + 1.0));
        sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            bounds,
            FamilyBody::for_kind(kind),
            &[],
            true,
            insert,
        )
        .unwrap();
    }
    fn walked_membership(
        game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        lp.common
            .lv
            .store
            .view()
            .iter_bases()
            .any(|(_, base)| base.id.get() == id && !base.is_removed())
            || game.level_dragon_part(lp, id).is_some()
    }
    fn assert_membership(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) {
        assert_eq!(
            game.attachment_entity_exists(lp, id),
            walked_membership(game, lp, id),
            "id {id}"
        );
    }
    #[test]
    #[ignore = "daily"]
    fn attachment_off_walk_membership_matches_old_walk() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                macro_rules! summon {
                    ($name:literal, $col:ident) => {{
                        game.summon_with_nbt(
                            lp,
                            concat!("minecraft:", $name),
                            [0.5, 70.0, 0.5],
                            "{}",
                        )
                        .unwrap();
                        let key = lp.common.lv.bodies.$col.iter().last().unwrap().0;
                        let id = lp.common.lv.store.base(key).unwrap().id.get();
                        assert_membership(game, lp, id);
                    }};
                }
                summon!("pig", mobs);
                summon!("item_frame", item_frames);
                summon!("painting", paintings);
                for name in ["marker", "leash_knot"] {
                    game.summon_with_nbt(lp, &format!("minecraft:{name}"), [0.5, 70.0, 0.5], "{}")
                        .unwrap();
                    let id = game.test_last_other_id(lp);
                    assert_membership(game, lp, id);
                }
                summon!("area_effect_cloud", clouds);
                summon!("end_crystal", crystals);
                summon!("cushion", cushions);
                game.add_fangs(lp, [0.5, 70.0, 0.5], 0.0, 0, 0);
                let fang = lp.common.lv.bodies.fangs.iter().next().unwrap().0;
                let id = lp.common.lv.store.base(fang).unwrap().id.get();
                assert_membership(game, lp, id);
                game.add_ominous_item_spawner(
                    lp,
                    sunrise_items::items::ItemStack::new("minecraft:stone", 1),
                    [0.5, 70.0, 0.5],
                    60,
                );
                let spawner = lp
                    .common
                    .lv
                    .bodies
                    .ominous_spawners
                    .iter()
                    .next()
                    .unwrap()
                    .0;
                let id = lp.common.lv.store.base(spawner).unwrap().id.get();
                assert_membership(game, lp, id);
                let fence = [0, 70, 0];
                game.tie_knot(lp, fence);
                let mob_key = lp.common.lv.bodies.mobs.iter().next().unwrap().0;
                let mob = lp.common.lv.store.base(mob_key).unwrap().id.get();
                assert!(game.set_leash(
                    lp,
                    Target::Mob(mob),
                    sunrise_sim::mobs::leash::Holder::Knot(fence),
                    None
                ));
                let knot = lp.common.lv.bodies.knots.iter().next().unwrap().0;
                let id = lp.common.lv.store.base(knot).unwrap().id.get();
                assert_membership(game, lp, id);
                // Also cover a player-tied natural knot, besides the explicitly summoned knot.
                let natural_fence = [3, 70, 3];
                assert!(game.set_leash(
                    lp,
                    Target::Mob(mob),
                    sunrise_sim::mobs::leash::Holder::Player,
                    None
                ));
                assert!(game.use_knot(lp, natural_fence, false));
                let natural = lp
                    .common
                    .lv
                    .bodies
                    .knots
                    .iter()
                    .find(|(_, knot)| knot.fence == natural_fence)
                    .unwrap()
                    .0;
                let id = lp.common.lv.store.base(natural).unwrap().id.get();
                assert_membership(game, lp, id);
                let mut player = sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::ZERO);
                player.entity_id = 880;
                lp.common.pl.player.set_live(player);
                let player_id = lp.common.pl.player.as_ref().unwrap().entity_id as u32;
                assert_membership(game, lp, player_id);
                assert!(!walked_membership(game, lp, player_id));
                admit_at(
                    game,
                    lp,
                    900,
                    "minecraft:fishing_bobber",
                    Vec3::ZERO,
                    |bodies, key| {
                        bodies.hooks.insert(key, Hook::remote(Vec3::ZERO));
                    },
                );
                assert_membership(game, lp, 900);
                assert!(
                    game.attachment_slot(
                        lp,
                        mod_api::Holder::Entity(900),
                        AttachmentAccess::Existing
                    )
                    .is_ok()
                );
                lp.common.lv.persist.push_removal(Target::Hook(900), None);
                assert_membership(game, lp, 900);
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn attachment_guest_hook_membership_matches_old_walk() {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                for id in [12, 13] {
                    assert_membership(game, lp, id);
                    assert!(
                        !walked_membership(game, lp, id),
                        "players are not entity attachment holders"
                    );
                }
                game.as_player(lp, 12, |game, lp| {
                    admit_at(
                        game,
                        lp,
                        901,
                        "minecraft:fishing_bobber",
                        Vec3::ZERO,
                        |bodies, key| {
                            bodies.hooks.insert(key, Hook::remote(Vec3::ZERO));
                        },
                    );
                    assert_membership(game, lp, 901);
                    assert!(
                        game.attachment_slot(
                            lp,
                            mod_api::Holder::Entity(901),
                            AttachmentAccess::Existing
                        )
                        .is_ok()
                    );
                })
                .unwrap();
                assert_membership(game, lp, 901);
                assert!(
                    game.attachment_slot(
                        lp,
                        mod_api::Holder::Entity(901),
                        AttachmentAccess::Existing
                    )
                    .is_ok()
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn attachment_membership_matches_old_walk() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let mob = Mob::new(kind, 0.0);
                let base = EntityBase::new(
                    EntityId::new(410).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 410],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let check =
                    |game: &sunrise_gameplay::game::ServerGame<'_>,
                     lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                        for id in [0, 410, 999] {
                            assert_eq!(
                                game.attachment_entity_exists(lp, id),
                                walked_membership(game, lp, id),
                                "id {id}"
                            );
                        }
                    };
                check(game, lp);
                admit_at(
                    game,
                    lp,
                    420,
                    "minecraft:painting",
                    Vec3::new(0.0, 64.0, 0.0),
                    |bodies, key| {
                        bodies.paintings.insert(
                            key,
                            sunrise_sim::entities::Painting {
                                attachment_lifetime: Default::default(),
                                pos: [0, 64, 0],
                                facing: 2,
                                variant: Some("minecraft:kebab".into()),
                                asset: None,
                                width: 1,
                                height: 1,
                                check_interval: 0,
                                ticks: 0,
                            },
                        );
                    },
                );
                lp.common
                    .lv
                    .persist
                    .push_removal(Target::Painting(420), None);
                assert_eq!(
                    game.attachment_entity_exists(lp, 420),
                    walked_membership(game, lp, 420)
                );
                assert!(
                    game.attachment_slot(
                        lp,
                        mod_api::Holder::Entity(420),
                        AttachmentAccess::Existing
                    )
                    .is_ok()
                );
                assert!(
                    game.attachment_slot(lp, mod_api::Holder::Entity(420), AttachmentAccess::Store)
                        .is_err()
                );
                let mob_key = lp.common.lv.bodies.mobs.iter().next().unwrap().0;
                let taken = lp.common.lv.bodies.mobs.remove(mob_key).unwrap();
                assert!(matches!(
                    game.attachment_slot(
                        lp,
                        mod_api::Holder::Entity(410),
                        AttachmentAccess::Existing
                    ),
                    Err(mod_api::AttachmentError::HolderBusy)
                ));
                lp.common.lv.bodies.mobs.insert(mob_key, taken);
                let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                    Vec3::ZERO,
                    0.0,
                    sunrise_level::random_source::fresh_entity_random(),
                );
                dragon.id = 500;
                game.admit_dragon(lp, dragon, None);
                for id in 500..=508 {
                    assert_eq!(
                        game.attachment_entity_exists(lp, id),
                        walked_membership(game, lp, id)
                    );
                }
                lp.common.lv.persist.push_removal(Target::Dragon(500), None);
                for id in 500..=508 {
                    assert_eq!(
                        game.attachment_entity_exists(lp, id),
                        walked_membership(game, lp, id)
                    );
                }
                lp.common.lv.persist.push_removal(Target::Mob(410), None);
                check(game, lp);
                lp.common
                    .lv
                    .persist
                    .destroying_vehicle_stack
                    .push(Target::Mob(410));
                check(game, lp);
                let mob_id = lp.common.lv.store.base(mob_key).unwrap().id.get();
                let mob_ref = game.entity(lp, mob_id).unwrap();
                assert!(game.entity_remove(lp, mob_ref, mod_api::RemovalReason::Discarded));
                check(game, lp);
                game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                    .unwrap();
                check(game, lp);
                game.set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                    .unwrap();
                let holder = mod_api::Holder::Entity(999);
                game.entity_initialization.active = Some(
                sunrise_gameplay_common::game::entity_initialization_common::Construction::Holder(
                    holder,
                ),
            );
                assert!(
                    game.attachment_slot(lp, holder, AttachmentAccess::Existing)
                        .is_ok()
                );
                game.entity_initialization.active = None;
                assert!(
                    game.attachment_slot(lp, holder, AttachmentAccess::Existing)
                        .is_err()
                );
            });
        });
    }
    #[test]
    #[ignore = "manual attachment scaling benchmark; needs SUNRISE_TEST_RESOURCES"]
    fn attachment_entity_read_bench() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                for population in [300, 3000, 10000] {
                    while lp.common.lv.bodies.mobs.iter().len() < population {
                        let id = lp.common.lv.bodies.mobs.iter().len() as u32 + 100;
                        let mob = Mob::new(kind.clone(), 0.0);
                        let base = EntityBase::new(
                            EntityId::new(id).unwrap(),
                            mob.kind.type_key,
                            [0, 0, 0, id as i32],
                            Vec3::ZERO,
                            DEFAULT_MAX_AIR,
                        );
                        game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    }
                    let holder = mod_api::Holder::Entity(100);
                    game.attachment_slot(lp, holder, AttachmentAccess::Existing)
                        .unwrap();
                    let start = std::time::Instant::now();
                    for _ in 0..100_000 {
                        std::hint::black_box(
                            game.attachment_slot(lp, holder, AttachmentAccess::Existing)
                                .unwrap(),
                        );
                    }
                    println!(
                        "attachment entity population={population} ns/read={:.2}",
                        start.elapsed().as_nanos() as f64 / 100_000.0
                    );
                }
            })
        });
    }
}
