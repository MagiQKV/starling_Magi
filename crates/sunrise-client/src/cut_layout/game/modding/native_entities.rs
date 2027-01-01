#![cfg(test)]
use sunrise_core::nbt::Tag;
#[cfg(test)]
pub(crate) mod tests {

    use super::*;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;

    use crate::game::native_entity_refs::tests::collect_entities_in;

    use mod_api::ServerHost;

    /// Admits a body of kind `kind` under the already-minted `id`, filed by `insert`.
    fn admit_as(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
        at: sunrise_core::geometry::Vec3,
        insert: impl FnOnce(
            &mut sunrise_gameplay_common::game::resident_state::LevelBodies,
            sunrise_sim::store::key::EntityKey,
        ),
    ) {
        use sunrise_core::geometry::Aabb;
        use sunrise_sim::store::{
            base::{DEFAULT_MAX_AIR, EntityBase},
            cold::ColdBase,
            entity_store::FamilyBody,
        };
        let kind = mod_api::__private::resolved_entity_type_key(kind).unwrap();
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            Aabb::new(at, at),
            FamilyBody::for_kind(kind),
            &[],
            true,
            insert,
        )
        .unwrap();
    }

    /// Admits a mob of type `kind` at the origin, minting its id in admission order.
    fn admit_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        kind: std::sync::Arc<sunrise_sim::mobs::MobType>,
    ) -> u32 {
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::mobs::Mob;
        use sunrise_sim::store::{base::DEFAULT_MAX_AIR, base::EntityBase, cold::ColdBase};
        let id = game.take_entity_id();
        let mob = Mob::new(kind, 0.0);
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
        id
    }

    #[test]
    #[ignore = "daily"]
    fn saved_display_and_utility_entities_join_once_and_are_queryable() {
        use mod_api::{EntityJoinLevelEvent, Flow, Hooks};
        use std::sync::{Arc, Mutex};
        let joins = Arc::new(Mutex::new(Vec::new()));
        struct Observer(Arc<Mutex<Vec<(String, bool)>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Observer {
            fn entity_join_level(
                &self,
                host: &mut dyn ServerHost,
                event: &mut EntityJoinLevelEvent<'_>,
            ) -> Flow {
                let entity = host
                    .entity(event.subject.id().into())
                    .expect("joining handle");
                assert_eq!(
                    entity.kind(host).and_then(|kind| kind.id(host)).as_deref(),
                    Some(event.kind)
                );
                assert_eq!(entity.position(host), Some(event.pos));
                let level = host.level(event.dimension).unwrap();
                if event.kind != "minecraft:eye_of_ender" {
                    assert!(
                        collect_entities_in(host, level, [4.0, 63.0, 4.0], [6.0, 66.0, 6.0])
                            .unwrap()
                            .contains(&entity)
                    );
                }
                self.0
                    .lock()
                    .unwrap()
                    .push((event.kind.to_owned(), event.loaded_from_disk));
                Flow::Continue
            }
        }
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "saved-display-joins",
            Box::new(Observer(joins.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                    game.native_joins_skip(lp);
                    let kinds = [
                        "minecraft:block_display",
                        "minecraft:item_display",
                        "minecraft:text_display",
                        "minecraft:marker",
                        "minecraft:interaction",
                    ];
                    for kind in kinds {
                        game.summon_with_nbt(lp, kind, [5.0, 64.0, 5.0], "{}")
                            .unwrap();
                    }
                    game.native_joins_flush(lp, false, 0);
                    assert_eq!(
                        *joins.lock().unwrap(),
                        kinds.map(|kind| (kind.to_owned(), false))
                    );
                    let level = game.level(lp, "minecraft:overworld").unwrap();
                    let handles = collect_entities_in(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        level,
                        [4.0, 63.0, 4.0],
                        [6.0, 66.0, 6.0],
                    )
                    .unwrap();
                    assert_eq!(handles.len(), 5);
                    let mut chunks =
                        game.entity_chunks(lp, &std::collections::HashSet::from([(0, 0)]), true);
                    assert_eq!(chunks.len(), 1);
                    let (_, saved) = chunks.pop().unwrap();
                    assert_eq!(saved.len(), 5);
                    game.native_leaves_flush(lp);
                    assert!(
                        collect_entities_in(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            level,
                            [4.0, 63.0, 4.0],
                            [6.0, 66.0, 6.0]
                        )
                        .unwrap()
                        .is_empty()
                    );
                    lp.common.lv.world.queue_entity_nbt((0, 0), saved);
                    game.spawn_loaded_entities(lp);
                    game.native_joins_flush(lp, true, 0);
                    game.native_leaves_flush(lp);
                    assert_eq!(
                        *joins.lock().unwrap(),
                        kinds
                            .into_iter()
                            .map(|k| (k.to_owned(), false))
                            .chain(kinds.into_iter().map(|k| (k.to_owned(), true)))
                            .collect::<Vec<_>>()
                    );
                    let reloaded = collect_entities_in(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        level,
                        [4.0, 63.0, 4.0],
                        [6.0, 66.0, 6.0],
                    )
                    .unwrap();
                    assert_eq!(reloaded.len(), 5);
                    assert!(handles.iter().all(|e| {
                        e.kind(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp,
                        })
                        .is_none()
                    }));
                    assert!(reloaded.iter().all(|e| e.position(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                    ) == Some([5.0, 64.0, 5.0])));
                    assert_eq!(
                        lp.common.lv.persist.live.len(),
                        5,
                        "resident utilities must not spuriously leave"
                    );
                    // The join moment covers the fallback store, not a fixed list of kinds.
                    game.summon_with_nbt(lp, "minecraft:eye_of_ender", [5.0, 64.0, 5.0], "{}")
                        .unwrap();
                    game.native_joins_flush(lp, false, 0);
                    assert_eq!(joins.lock().unwrap().len(), 11);
                    assert_eq!(
                        joins.lock().unwrap().last(),
                        Some(&("minecraft:eye_of_ender".to_owned(), false))
                    );
                    // A quarantined missing-mod record shares storage, not level membership.
                    let record = Tag::compound([
                        ("id", Tag::String("missing:object".into())),
                        (
                            "Pos",
                            Tag::List(
                                [5.0_f64, 64.0, 5.0]
                                    .map(|n| Tag::Double(n.to_bits()))
                                    .to_vec(),
                            ),
                        ),
                    ]);
                    lp.common.lv.world.queue_entity_nbt((0, 0), vec![record]);
                    game.spawn_loaded_entities(lp);
                    game.native_joins_flush(lp, true, 0);
                    assert_eq!(
                        joins.lock().unwrap().len(),
                        11,
                        "opaque saved data must not join"
                    );
                });
            });
        });
    }

    fn falling_body(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<&sunrise_gameplay_common::game::FallingBlock> {
        let key = lp
            .common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()?;
        lp.common.lv.bodies.falling.get(key)
    }

    #[test]
    #[ignore = "daily"]
    fn native_roots_keep_the_loaded_id_and_do_not_allocate_twice() {
        use sunrise_level::chunk::Chunk;
        for (kind, nbt) in [
            ("minecraft:tnt", "{fuse:80s}"),
            (
                "minecraft:falling_block",
                "{BlockState:{Name:\"minecraft:sand\"},Time:1}",
            ),
            ("minecraft:firework_rocket", "{LifeTime:20}"),
        ] {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
                    game.summon_with_nbt(lp, kind, [2.0, 70.0, 1.0], nbt)
                        .unwrap();
                    let base = game.server.next_entity;
                    let (Tag::Compound(tag), _) = sunrise_core::nbt::parse_snbt(nbt).unwrap()
                    else {
                        unreachable!()
                    };
                    let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                    let entity = game
                        .level_summon(lp, level, kind, [1.0, 70.0, 1.0], tag)
                        .unwrap()
                        .unwrap();
                    let id = entity.id().get();
                    assert_eq!(id, base + 1);
                    assert_eq!(game.server.next_entity, base + 1);
                    assert_eq!(game.entity(lp, id), Some(entity));
                    if kind == "minecraft:falling_block" {
                        let (Tag::Compound(unknown_state), _) = sunrise_core::nbt::parse_snbt(
                            "{BlockState:{Name:\"test:missing\"},Time:1}",
                        )
                        .unwrap() else {
                            unreachable!()
                        };
                        let fallback = game
                            .level_summon(lp, level, kind, [1.0, 70.0, 1.0], unknown_state)
                            .unwrap()
                            .unwrap()
                            .id()
                            .get();
                        assert_eq!(fallback, base + 2);
                        assert_eq!(game.server.next_entity, base + 2);
                        assert_eq!(lp.common.lv.bodies.falling.iter().len(), 3);
                        assert!(falling_body(lp, id).is_some());
                        assert_eq!(
                            falling_body(lp, fallback).map(|f| f.state),
                            Some(
                                game.pack
                                    .assets
                                    .registry
                                    .default_state("minecraft:sand")
                                    .unwrap()
                            )
                        );
                    }
                })
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn joins_follow_admission_order_and_canceled_entities_never_leave() {
        use mod_api::{self, EntityJoinLevelEvent, EntityLeaveLevelEvent, Flow, Hooks};
        use std::sync::{Arc, Mutex};
        use sunrise_core::geometry::Vec3;

        type Joins = Arc<Mutex<Vec<(u32, String, bool)>>>;
        struct Observer {
            joins: Joins,
            leaves: Arc<Mutex<Vec<u32>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Observer {
            fn entity_join_level(
                &self,
                _: &mut dyn ServerHost,
                event: &mut EntityJoinLevelEvent<'_>,
            ) -> Flow {
                self.joins.lock().unwrap().push((
                    event.subject.id().into(),
                    event.kind.into(),
                    event.loaded_from_disk,
                ));
                if event.kind == "minecraft:sheep" {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
            fn entity_leave_level(
                &self,
                _: mod_api::HostSide<'_>,
                event: &mut EntityLeaveLevelEvent<'_>,
            ) {
                self.leaves.lock().unwrap().push(event.entity);
            }
        }
        let joins = Joins::default();
        let leaves = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "join-order-observer",
            Box::new(Observer {
                joins: joins.clone(),
                leaves: leaves.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    game.native_joins_skip(lp);
                    let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                    let sheep = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
                    let first = admit_mob(game, lp, cow.clone());
                    let second = admit_mob(game, lp, cow);
                    game.native_joins_flush(lp, false, 0);
                    assert_eq!(
                        *joins.lock().unwrap(),
                        vec![
                            (first, "minecraft:cow".into(), false),
                            (second, "minecraft:cow".into(), false)
                        ]
                    );
                    let canceled = admit_mob(game, lp, sheep);
                    assert!(!game.native_joins_flush(lp, true, canceled));
                    assert!(!lp.common.lv.bodies.mobs.iter().any(|(key, _)| {
                        lp.common
                            .lv
                            .store
                            .base(key)
                            .is_some_and(|base| base.id.get() == canceled)
                    }));
                    game.native_entity_left(lp, canceled);
                    assert!(leaves.lock().unwrap().is_empty());
                    assert_eq!(
                        joins.lock().unwrap().last(),
                        Some(&(canceled, "minecraft:sheep".into(), true))
                    );

                    let crystal = game.take_entity_id();
                    admit_as(
                        game,
                        lp,
                        crystal,
                        "minecraft:end_crystal",
                        Vec3::ZERO,
                        |b, key| {
                            b.crystals.insert(
                                key,
                                sunrise_gameplay_common::game::dragon_common::Crystal::new(
                                    crystal,
                                    Vec3::ZERO,
                                    true,
                                    0,
                                ),
                            );
                        },
                    );
                    let cushion = game.take_entity_id();
                    admit_as(
                        game,
                        lp,
                        cushion,
                        "minecraft:cushion",
                        Vec3::ZERO,
                        |b, key| {
                            b.cushions.insert(
                                key,
                                sunrise_sim::entities::Cushion {
                                    attachment_lifetime: Default::default(),
                                    pos: [0; 3],
                                    yaw: 0.0,
                                    color: 0,
                                    check_interval: 0,
                                    custom_name: None,
                                },
                            );
                        },
                    );
                    let painting = game.take_entity_id();
                    admit_as(
                        game,
                        lp,
                        painting,
                        "minecraft:painting",
                        Vec3::ZERO,
                        |b, key| {
                            b.paintings.insert(
                                key,
                                sunrise_sim::entities::Painting {
                                    attachment_lifetime: Default::default(),
                                    pos: [0; 3],
                                    facing: 0,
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
                    let frame = game.take_entity_id();
                    admit_as(
                        game,
                        lp,
                        frame,
                        "minecraft:item_frame",
                        Vec3::ZERO,
                        |b, key| {
                            b.item_frames.insert(
                                key,
                                sunrise_sim::entities::ItemFrame {
                                    attachment_lifetime: Default::default(),
                                    pos: [0; 3],
                                    facing: 0,
                                    glow: false,
                                    item: None,
                                    rotation: 0,
                                    drop_chance: 1.0,
                                    fixed: false,
                                    invisible: false,
                                    custom_name: None,
                                    check_interval: 0,
                                    ticks: 0,
                                },
                            );
                        },
                    );
                    let dragon_id = game.take_entity_id();
                    let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                        Vec3::ZERO,
                        0.0,
                        sunrise_level::random_source::fresh_entity_random(),
                    );
                    dragon.id = dragon_id;
                    admit_as(
                        game,
                        lp,
                        dragon_id,
                        "minecraft:ender_dragon",
                        Vec3::ZERO,
                        |b, key| {
                            b.dragons.insert(key, dragon);
                        },
                    );
                    game.native_joins_flush(lp, true, 0);
                    game.native_joins_flush(lp, true, 0);
                    let seen = joins.lock().unwrap();
                    assert_eq!(
                        &seen[3..],
                        &[
                            (crystal, "minecraft:end_crystal".into(), true),
                            (cushion, "minecraft:cushion".into(), true),
                            (painting, "minecraft:painting".into(), true),
                            (frame, "minecraft:item_frame".into(), true),
                            (dragon_id, "minecraft:ender_dragon".into(), true)
                        ]
                    );
                    drop(seen);
                    let tnt = game.take_entity_id();
                    admit_as(game, lp, tnt, "minecraft:tnt", Vec3::ZERO, |b, key| {
                        b.tnts.insert(
                            key,
                            sunrise_gameplay_common::game::tnt_common::PrimedTnt {
                                size_answer: None,
                                attachment_lifetime: Default::default(),
                                rotation: [0.0, 0.0],
                                previous: Vec3::ZERO,
                                fuse: 80,
                                ticks: 0,
                                ground: Default::default(),
                                in_water: false,
                                stuck: Vec3::ZERO,
                                fall_distance: 0.0,
                                owner: None,
                                guest: None,
                                no_gravity: false,
                                power: 4.0,
                                used_portal: false,
                                block_state: None,
                            },
                        );
                    });
                    game.native_joins_flush(lp, false, 0);
                    game.native_joins_flush(lp, false, 0);
                    assert_eq!(
                        joins.lock().unwrap().last(),
                        Some(&(tnt, "minecraft:tnt".into(), false))
                    );
                    assert_eq!(joins.lock().unwrap().len(), 9);
                });
            });
        });
    }
}
