#![cfg(test)]
use mod_api::EntityRef;

#[cfg(feature = "client")]
#[path = "native_entity_nbt.rs"]
mod client_nbt_tests;
#[cfg(test)]
pub(crate) mod tests {

    #[cfg(feature = "client")]
    use sunrise_gameplay::game::server_side::native_entity_state::tests::with_player;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    #[cfg(feature = "client")]
    use sunrise_gameplay_common::game::native_entity_state_common::NativeEntityStateCommonGameExt1 as _;
    #[cfg(feature = "client")]
    use sunrise_gameplay_common::game::native_server::NativeServerGameExt1;
    #[cfg(feature = "client")]
    use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1;

    use super::*;

    #[cfg(feature = "client")]
    use sunrise_sim::motion::PlayerMotion;
    use sunrise_sim::thrown_trident::ThrownTrident;

    #[cfg(feature = "client")]
    use super::super::native_entity_refs::tests::{run_fresh_cases, with_client_game};

    #[cfg(feature = "client")]
    use super::super::native_guest_turn_tests::with_resident_guests;

    #[cfg(feature = "client")]
    use mod_api::MainHand;

    #[cfg(feature = "client")]
    use sunrise_protocol::entity_data::{Value, serializer};

    #[cfg(feature = "client")]
    use sunrise_protocol::packets::play::{self, Clientbound as C};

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

    #[allow(dead_code)]
    fn mob_of(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> &sunrise_sim::mobs::Mob {
        lp.common
            .lv
            .bodies
            .mobs
            .get(entity_key(lp, id).unwrap())
            .unwrap()
    }

    fn mob_of_mut(
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> &mut sunrise_sim::mobs::Mob {
        let key = entity_key(lp, id).unwrap();
        lp.common.lv.bodies.mobs.get_mut(key).unwrap()
    }

    fn admit_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        kind: std::sync::Arc<sunrise_sim::mobs::MobType>,
        at: sunrise_core::geometry::Vec3,
    ) {
        let mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
        let base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            at,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, sunrise_sim::store::cold::ColdBase::new(), mob);
    }

    fn admit_cart(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        cart: sunrise_gameplay_common::game::minecarts::Minecart,
    ) {
        let base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mod_api::__private::entity_types::MINECART,
            [0, 0, 0, id as i32],
            sunrise_core::geometry::Vec3::ZERO,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        game.admit_new_cart(lp, base, sunrise_sim::store::cold::ColdBase::new(), cart);
    }

    fn admit_boat(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        boat: sunrise_gameplay_common::game::boats_common::Boat,
    ) {
        let base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mod_api::__private::entity_types::OAK_BOAT,
            [0, 0, 0, id as i32],
            sunrise_core::geometry::Vec3::ZERO,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        game.admit_new_boat(lp, base, sunrise_sim::store::cold::ColdBase::new(), boat);
    }

    fn id_of(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
    ) -> u32 {
        lp.common.lv.store.base(key).unwrap().id.get()
    }

    fn base_of(
        id: u32,
        kind: mod_api::EntityTypeKey,
        at: sunrise_core::geometry::Vec3,
    ) -> sunrise_sim::store::base::EntityBase {
        sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            at,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        )
    }

    fn admit_body(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        base: sunrise_sim::store::base::EntityBase,
        bounds: sunrise_core::geometry::Aabb,
        insert: impl FnOnce(
            &mut sunrise_gameplay_common::game::resident_state::LevelBodies,
            sunrise_sim::store::key::EntityKey,
        ),
    ) {
        let kind = base.kind;
        sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            sunrise_sim::store::cold::ColdBase::new(),
            bounds,
            sunrise_sim::store::entity_store::FamilyBody::for_kind(kind),
            &[],
            true,
            insert,
        )
        .unwrap();
    }

    #[cfg(feature = "client")]
    fn local_entity(
        game: &sunrise_client_gameplay::game::ClientGame<'_>,
        lp: &sunrise_client_gameplay::game::ClientTurn,
    ) -> EntityRef {
        let at = sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp };
        let host: &dyn mod_api::Host = &at;
        game.local_player().unwrap().body(host).unwrap().entity()
    }

    #[cfg(feature = "client")]
    fn server_body(
        game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        player: mod_api::PlayerRef,
    ) -> EntityRef {
        let at = sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp };
        let host: &dyn mod_api::Host = &at;
        player.body(host).unwrap().entity()
    }

    #[test]
    #[ignore = "daily"]
    fn tick_count_reads_supported_entities_and_refuses_others() {
        use super::super::native_entity_refs::tests::bind_local_player;
        use super::super::native_guest_turn_tests::with_resident_guests;
        use mod_api::WorldEpoch;
        use sunrise_core::geometry::Vec3;
        use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart};
        use sunrise_items::items::ItemStack;
        use sunrise_sim::entities::ExperienceOrb;
        use sunrise_sim::motion::PlayerMotion;

        with_resident_guests(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                bind_local_player(game, lp, 20, 123);
                let player = game.entity(lp, 20).unwrap();
                lp.common.pl.player.as_mut().unwrap().health.tick_count = i32::MAX;
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .health
                    .advance_entity_clock();
                assert_eq!(
                    player.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(i32::MIN)
                );

                let acting_guest = game.entity(lp, 12).unwrap();
                let parked_guest = game.entity(lp, 13).unwrap();
                assert_eq!(
                    parked_guest.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                game.as_player(lp, 13, |_game, lp| {
                    lp.common.pl.player.as_mut().unwrap().health.tick_count = 314;
                })
                .unwrap();
                assert_eq!(
                    parked_guest.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(314)
                );

                game.as_player(lp, 12, |game, lp| {
                    lp.common.pl.player.as_mut().unwrap().health.tick_count = 2718;
                    assert_eq!(
                        acting_guest.tick_count(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ),
                        Some(2718)
                    );
                })
                .unwrap();

                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                admit_mob(game, lp, 42, kind, Vec3::ZERO);
                game.with_mob_turn(lp, entity_key(lp, 42).unwrap(), |t| {
                    t.base.tick_count = 2401
                })
                .unwrap();
                mob_of_mut(lp, 42).extra.age = -24000;
                let mob = game.entity(lp, 42).unwrap();
                assert_eq!(
                    mob.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(2401)
                );

                let mut dropped = sunrise_sim::entities::ItemEntity::new(
                    ItemStack {
                        item: "minecraft:stone".into(),
                        count: 1,
                        damage: 0,
                        extra: None,
                    },
                    Vec3::ZERO,
                    0.0,
                );
                dropped.age = 5000;
                let mut base = base_of(46, mod_api::__private::entity_types::ITEM, Vec3::ZERO);
                base.tick_count = 77;
                admit_body(
                    game,
                    lp,
                    base,
                    dropped.bounds_at(Vec3::ZERO),
                    |bodies, key| {
                        bodies.items.insert(key, dropped);
                    },
                );
                let item = game.entity(lp, 46).unwrap();
                assert_eq!(
                    item.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(77)
                );

                let orb_body = ExperienceOrb {
                    size_answer: None,
                    attachment_lifetime: Default::default(),
                    previous: Vec3::ZERO,
                    value: 7,
                    age: 600,
                    ground: sunrise_world::ground_support::GroundState::from_ground_flag(true),
                    count: 1,
                    health: 5,
                    air: 300,
                    no_gravity: true,
                    following: None,
                    first_tick: true,
                    stuck: Vec3::ZERO,
                };
                let mut base = base_of(
                    43,
                    mod_api::__private::entity_types::EXPERIENCE_ORB,
                    Vec3::ZERO,
                );
                base.tick_count = 21;
                admit_body(
                    game,
                    lp,
                    base,
                    orb_body.bounds_at(Vec3::ZERO),
                    |bodies, key| {
                        bodies.orbs.insert(key, orb_body);
                    },
                );
                let orb = game.entity(lp, 43).unwrap();
                assert_eq!(
                    orb.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(21)
                );

                let mut ticked = Minecart::new(CartKind::Rideable, Vec3::ZERO);
                ticked.tick_count = 5;
                admit_cart(game, lp, 44, ticked);
                let cart = game.entity(lp, 44).unwrap();
                assert_eq!(
                    cart.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(5)
                );

                admit_boat(
                    game,
                    lp,
                    45,
                    sunrise_gameplay_common::game::boats_common::Boat::new(
                        "oak".into(),
                        Vec3::ZERO,
                        0.0,
                    ),
                );
                let boat = game.entity(lp, 45).unwrap();
                assert_eq!(
                    boat.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                let stale = EntityRef::new(
                    WorldEpoch::new(mob.epoch().get() + 1),
                    mob.id(),
                    mod_api::Incarnation::ENTITY,
                );
                assert_eq!(
                    stale.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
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
    fn portal_cooldown_reads_simulated_kinds_and_refuses_others() {
        use super::super::native_guest_turn_tests::with_resident_guests;
        use mod_api::WorldEpoch;
        use sunrise_core::{geometry::Vec3, position::BlockPos};
        use sunrise_gameplay_common::game::{
            Dim, FallingBlock, boats_common::Boat, fireworks::Rocket, minecarts::CartKind,
            minecarts::Minecart,
        };
        use sunrise_items::items::ItemStack;
        use sunrise_sim::entities::{ArmorStand, ExperienceOrb};
        use sunrise_sim::projectiles::{Projectile, ProjectileKind};

        with_resident_guests(|game| {
            game.with_turn(|game, lp| {
                // Players keep their own state: in place during their turn, beside the hub otherwise.
                let host = game.server.lan.as_mut().unwrap();
                game.server
                    .players
                    .by_conn_mut(host, 12)
                    .unwrap()
                    .common
                    .portal_player
                    .cooldown = 7;
                game.server
                    .players
                    .by_conn_mut(host, 13)
                    .unwrap()
                    .common
                    .portal_player
                    .cooldown = 4;
                lp.common.pl.portal_player.cooldown = 99;
                let (acting, other) = (game.entity(lp, 12).unwrap(), game.entity(lp, 13).unwrap());
                assert_eq!(
                    acting.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(7)
                );
                game.as_player(lp, 12, |game, lp| {
                    assert_eq!(
                        acting.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(7)
                    );
                    assert_eq!(
                        other.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(4)
                    );
                })
                .unwrap();
                assert_eq!(
                    acting.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(7)
                );
                assert_eq!(
                    other.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(4)
                );

                // A mob counts down from `setPortalCooldown`'s 300 as the level ticks.
                let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                admit_mob(game, lp, 40, kind, Vec3::ZERO);
                let mob = game.entity(lp, 40).unwrap();
                assert_eq!(
                    mob.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                game.set_portal_cooldown(lp, 40);
                assert_eq!(
                    mob.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(300)
                );
                game.handle_entity_portals(lp);
                assert_eq!(
                    mob.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(299)
                );

                // The other kinds the level carries through portals.
                game.spawn_item(
                    lp,
                    ItemStack {
                        item: "minecraft:stone".into(),
                        count: 1,
                        damage: 0,
                        extra: None,
                    },
                    [0.0; 3],
                    [0.0; 3],
                    0,
                );
                let (item_key, _) = lp.common.lv.bodies.items.iter().next().unwrap();
                let item = id_of(lp, item_key);
                let orb_body = ExperienceOrb {
                    size_answer: None,
                    attachment_lifetime: Default::default(),
                    no_gravity: false,
                    previous: Vec3::ZERO,
                    value: 1,
                    age: 0,
                    ground: Default::default(),
                    count: 1,
                    health: 5,
                    air: 300,
                    following: None,
                    first_tick: true,
                    stuck: Vec3::ZERO,
                };
                let base = base_of(
                    41,
                    mod_api::__private::entity_types::EXPERIENCE_ORB,
                    Vec3::ZERO,
                );
                admit_body(
                    game,
                    lp,
                    base,
                    orb_body.bounds_at(Vec3::ZERO),
                    |bodies, key| {
                        bodies.orbs.insert(key, orb_body);
                    },
                );
                admit_boat(game, lp, 42, Boat::new("oak".into(), Vec3::ZERO, 0.0));
                admit_cart(game, lp, 43, Minecart::new(CartKind::Rideable, Vec3::ZERO));
                game.add_primed_tnt(lp, BlockPos::new(0, 64, 0), 0.0, 80, None, None);
                let (tnt_key, _) = lp.common.lv.bodies.tnts.iter().next().unwrap();
                let tnt = id_of(lp, tnt_key);
                let arrow = Projectile::new(
                    ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    Vec3::ZERO,
                    None,
                );
                let random = || {
                    sunrise_core::random::EntityRandom::own(
                        sunrise_core::random::LegacyRandom::new(0),
                    )
                };
                let (_, arrow) = game
                    .add_projectile(
                        lp,
                        arrow,
                        Vec3::ZERO,
                        sunrise_sim::save::Constructed::from_random(random()),
                    )
                    .unwrap();
                let (_, snowball) = game
                    .add_projectile(
                        lp,
                        Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None),
                        Vec3::ZERO,
                        sunrise_sim::save::Constructed::from_random(random()),
                    )
                    .unwrap();
                let rocket = Rocket::remote(Vec3::ZERO);
                let base = base_of(
                    44,
                    mod_api::__private::entity_types::FIREWORK_ROCKET,
                    Vec3::ZERO,
                );
                admit_body(
                    game,
                    lp,
                    base,
                    rocket.bounds_of(Vec3::ZERO),
                    |bodies, key| {
                        bodies.rockets.insert(key, rocket);
                    },
                );
                let trident = ThrownTrident::remote(Vec3::ZERO, 0.0, 0.0);
                let base = base_of(45, mod_api::__private::entity_types::TRIDENT, Vec3::ZERO);
                admit_body(
                    game,
                    lp,
                    base,
                    trident.bounds_at(Vec3::ZERO),
                    |bodies, key| {
                        bodies.tridents.insert(key, trident);
                    },
                );
                // Entity defaults to 300; VehicleEntity overrides it to 10 and
                // Projectile to 2 (`getDimensionChangingDelay` in vanilla 26.3).
                for (id, delay) in [
                    (item, 300),
                    (41, 300),
                    (42, 10),
                    (43, 10),
                    (tnt, 300),
                    (arrow, 2),
                    (snowball, 2),
                    (44, 2),
                    (45, 2),
                ] {
                    let entity = game.entity(lp, id).unwrap();
                    assert_eq!(
                        entity.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(0),
                        "entity {id}"
                    );
                    game.set_portal_cooldown(lp, id);
                    assert_eq!(
                        entity.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(delay),
                        "entity {id}"
                    );
                }

                // A falling block keeps its own, as its save does.
                let state = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sand")
                    .unwrap();
                game.server.next_entity += 1;
                let falling = game.server.next_entity;
                let falling_body = FallingBlock {
                    size_answer: None,
                    ground: Default::default(),
                    fire_ticks: 0,
                    sync_delta: sunrise_sim::store::entity_store::SyncBits::EMPTY,
                    attachment_lifetime: Default::default(),
                    rotation: [0.0, 0.0],
                    state,
                    blocks_building: true,
                    start_pos: BlockPos::default(),
                    previous: Vec3::ZERO,
                    age: 0,
                    no_gravity: false,
                    portal: sunrise_sim::nether_portal::PortalState {
                        cooldown: 25,
                        process: None,
                    },
                    drop_item: false,
                    fall_distance: 0.0,
                    stuck: Vec3::ZERO,
                    damage: sunrise_sim::falling_block::Damage::falling("minecraft:sand"),
                    saved: None,
                };
                let base = base_of(
                    falling,
                    mod_api::__private::entity_types::FALLING_BLOCK,
                    Vec3::ZERO,
                );
                game.admit_new_falling(
                    lp,
                    base,
                    sunrise_sim::store::cold::ColdBase::new(),
                    falling_body,
                );
                let falling = game.entity(lp, falling).unwrap();
                assert_eq!(
                    falling.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(25)
                );

                // No portal cooldown: an armor stand, a wind charge, a stale handle, a parked level.
                let base = base_of(
                    46,
                    mod_api::__private::entity_types::ARMOR_STAND,
                    Vec3::ZERO,
                );
                game.admit_new_armor_stand(
                    lp,
                    base,
                    sunrise_sim::store::cold::ColdBase::new(),
                    ArmorStand::new(Vec3::ZERO, 0.0),
                );
                let stand = game.entity(lp, 46).unwrap();
                assert_eq!(
                    stand.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                let (_, charge_id) = game
                    .add_projectile(
                        lp,
                        Projectile::new(ProjectileKind::WindCharge, Vec3::ZERO, None),
                        Vec3::ZERO,
                        sunrise_sim::save::Constructed::from_random(
                            sunrise_core::random::EntityRandom::own(
                                sunrise_core::random::LegacyRandom::new(0),
                            ),
                        ),
                    )
                    .unwrap();
                let charge = game.entity(lp, charge_id).unwrap();
                assert_eq!(
                    charge.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                let stale = EntityRef::new(
                    WorldEpoch::new(mob.epoch().get() + 1),
                    mob.id(),
                    mod_api::Incarnation::ENTITY,
                );
                assert_eq!(
                    stale.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                game.set_root_dim(lp, Dim::Nether).unwrap();
                assert_eq!(
                    mob.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                assert_eq!(
                    mob.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(299)
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn portal_cooldown_write_is_refused_for_an_acting_guest() {
        use super::super::native_guest_turn_tests::with_resident_guests;

        with_resident_guests(|game| {
            game.with_turn(|game, lp| {
                let host = game.server.lan.as_mut().unwrap();
                game.server
                    .players
                    .by_conn_mut(host, 12)
                    .unwrap()
                    .common
                    .portal_player
                    .cooldown = 7;
                let guest = game.entity(lp, 12).unwrap();
                assert!(!guest.set_portal_cooldown(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    40
                ));
                assert_eq!(
                    game.server
                        .players
                        .by_conn(game.server.lan.as_ref().unwrap(), 12)
                        .unwrap()
                        .common
                        .portal_player
                        .cooldown,
                    7
                );
                assert_eq!(
                    guest.portal_cooldown(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(7)
                );
            });
        });
    }
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn on_fire_reads_timers_immunity_and_client_shared_flag() {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            with_player(|g, lp, player| {
                for ticks in [-1, 0, 1] {
                    lp.common.pl.player.as_mut().unwrap().fire_ticks = ticks;
                    assert_eq!(
                        player.is_on_fire(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*g,
                            lp: &*lp
                        }),
                        Some(ticks > 0)
                    );
                }
                for (id, kind, expected) in [
                    (40, "minecraft:zombie", true),
                    (41, "minecraft:blaze", false),
                ] {
                    let kind = g.res.mob_types().get(kind).unwrap().clone();
                    admit_mob(g, lp, id, kind, sunrise_core::geometry::Vec3::ZERO);
                    g.with_mob_turn(lp, entity_key(lp, id).unwrap(), |t| t.base.fire_ticks = 20)
                        .unwrap();
                    assert_eq!(
                        g.entity(lp, id).unwrap().is_on_fire(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: &*g, lp: &*lp }
                        ),
                        Some(expected)
                    );
                }
                assert_eq!(
                    EntityRef::new(
                        mod_api::WorldEpoch::new(0),
                        mod_api::EntityId::new(40).unwrap(),
                        mod_api::Incarnation::ENTITY
                    )
                    .is_on_fire(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: &*g, lp: &*lp }
                    ),
                    None
                );
            });
            super::super::native_entity_refs::tests::with_client_game(|g| {
                g.with_here(|g, lp| {
                let _server = sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client(g, lp);
                lp.common.pl.player.set_live(PlayerMotion::new(
                    g.motion,
                    sunrise_core::geometry::Vec3::ZERO,
                ));
                let local = g.entity(lp, 7).unwrap();
                // Spawn actual renderable client copies through the normal packet path.
                for (id, name) in [(15, "minecraft:armor_stand"), (16, "minecraft:zombie")] {
                    let kind = g
                        .client
                        .remote
                        .as_ref()
                        .unwrap()
                        .builtin
                        .get("minecraft:entity_type")
                        .unwrap()
                        .id(name)
                        .unwrap();
                    g.handle_packet(lp, sunrise_protocol::packets::play::Clientbound::AddEntity(
                        sunrise_protocol::packets::play::AddEntity {
                            id,
                            uuid: id as u128,
                            kind,
                            position: [0.0; 3],
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 0,
                            data: 0,
                        },
                    ))
                    .unwrap();
                }
                let stand = g.entity(lp, 15).unwrap();
                let zombie = g.entity(lp, 16).unwrap();
                // Tracked copies answer the same type-level fire immunity as the server.
                for (id, name, immune) in [
                    (17, "minecraft:tnt", true),
                    (18, "minecraft:end_crystal", true),
                    (19, "minecraft:blaze", true),
                    (20, "minecraft:pig", false),
                ] {
                    let kind = g
                        .client
                        .remote
                        .as_ref()
                        .unwrap()
                        .builtin
                        .get("minecraft:entity_type")
                        .unwrap()
                        .id(name)
                        .unwrap();
                    g.handle_packet(lp, sunrise_protocol::packets::play::Clientbound::AddEntity(
                        sunrise_protocol::packets::play::AddEntity {
                            id,
                            uuid: id as u128,
                            kind,
                            position: [0.0; 3],
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 0,
                            data: 0,
                        },
                    ))
                    .unwrap();
                    assert_eq!(
                        g.entity(lp, id as u32)
                            .unwrap()
                            .fire_immune(&sunrise_client_gameplay::game::client_side::ClientAtRef { g: &*g, lp: &*lp } as &dyn mod_api::ClientHost),
                        Some(immune),
                        "{name}"
                    );
                }
                for flag in [1, 0] {
                    for id in [7, 15, 16] {
                        g.handle_packet(
                            lp, sunrise_protocol::packets::play::Clientbound::SetEntityData(
                                sunrise_protocol::packets::play::SetEntityData {
                                    id,
                                    values: vec![(
                                        0,
                                        0,
                                        sunrise_protocol::entity_data::Value::Byte(flag),
                                    )],
                                },
                            ),
                        )
                        .unwrap();
                    }
                    assert_eq!(
                        local.is_on_fire(&sunrise_client_gameplay::game::client_side::ClientAtRef { g: &*g, lp: &*lp } as &dyn mod_api::ClientHost),
                        Some(flag != 0)
                    );
                    assert_eq!(
                        stand.is_on_fire(&sunrise_client_gameplay::game::client_side::ClientAtRef { g: &*g, lp: &*lp } as &dyn mod_api::ClientHost),
                        Some(flag != 0)
                    );
                    assert!(local.set_client_fire_immunity(&mut sunrise_client_gameplay::game::client_side::ClientAt { g, lp }, true));
                    assert_eq!(local.fire_immune(&sunrise_client_gameplay::game::client_side::ClientAtRef { g, lp: &*lp }), Some(true));
                    assert_eq!(local.is_on_fire(&sunrise_client_gameplay::game::client_side::ClientAtRef { g, lp: &*lp }), Some(false));
                    assert!(local.set_client_fire_immunity(&mut sunrise_client_gameplay::game::client_side::ClientAt { g, lp }, false));
                    assert_eq!(local.is_on_fire(&sunrise_client_gameplay::game::client_side::ClientAtRef { g, lp: &*lp }), Some(flag != 0));
                    // Revoking while the server flag is unchanged must reveal the
                    // existing flame again, both in the handle and in the draw state.
                    for (grant, burning) in [(true, false), (false, flag != 0)] {
                        assert!(zombie.set_client_fire_immunity(&mut sunrise_client_gameplay::game::client_side::ClientAt { g, lp }, grant));
                        assert!(stand.set_client_fire_immunity(&mut sunrise_client_gameplay::game::client_side::ClientAt { g, lp }, grant));
                        assert_eq!(zombie.is_on_fire(&sunrise_client_gameplay::game::client_side::ClientAtRef { g, lp: &*lp }), Some(burning));
                        assert_eq!(stand.is_on_fire(&sunrise_client_gameplay::game::client_side::ClientAtRef { g, lp: &*lp }), Some(burning));
                        let zombie_key = g
                            .client
                            .replicas
                            .key_by_wire(mod_api::EntityId::new(16).unwrap())
                            .unwrap();
                        let stand_key = g
                            .client
                            .replicas
                            .key_by_wire(mod_api::EntityId::new(15).unwrap())
                            .unwrap();
                        let stand_fire = g.client.replica_store.base(stand_key).unwrap().fire_ticks;
                        let zombie_base = g.client.replica_store.base(zombie_key).unwrap();
                        assert_eq!(
                            lp.common
                                .lv
                                .bodies
                                .mobs
                                .get(zombie_key)
                                .unwrap()
                                .is_on_fire_with_synced(zombie_base, g.tracked_entity_on_fire(16)),
                            burning
                        );
                        assert_eq!(
                            lp.common
                                .lv
                                .bodies
                                .armor_stands
                                .get(stand_key)
                                .unwrap()
                                .is_on_fire_with_synced(stand_fire, g.tracked_entity_on_fire(15)),
                            burning
                        );
                    }
                }
                lp.common.pl.player.as_mut().unwrap().fire_ticks = 2;
                assert_eq!(
                    local.is_on_fire(&sunrise_client_gameplay::game::client_side::ClientAtRef { g: &*g, lp: &*lp } as &dyn mod_api::ClientHost),
                    Some(true)
                );
            });
            });
        });
    }
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn under_water_reads_previous_eye_sample_and_current_contact_on_both_sides() {
        fn check_under_water<'g, G: sunrise_gameplay_common::game::SideGame<'g>>(
            g: &mut G,
            lp: &mut sunrise_gameplay_common::game::Turn<G::TurnSide>,
            client: bool,
            player: EntityRef,
            mob: EntityRef,
            mob_key: sunrise_sim::store::key::EntityKey,
            set_contact: impl Fn(&mut G, &mut sunrise_gameplay_common::game::Turn<G::TurnSide>, bool),
        ) {
            for old_eye in [false, true] {
                for contact in [false, true] {
                    let p = lp.common.pl.player.as_mut().unwrap();
                    p.fluids.was_eye_in_water = old_eye;
                    p.fluids.was_touching_water = contact;
                    assert_eq!(
                        g.entity_is_under_water(lp, player),
                        Some(if client { old_eye } else { old_eye && contact })
                    );
                    let m = lp.common.lv.bodies.mobs.get_mut(mob_key).unwrap();
                    m.was_eye_in_water = old_eye;
                    m.fluids.eye_in_water = !old_eye;
                    set_contact(g, lp, contact);
                    assert_eq!(g.entity_is_under_water(lp, mob), Some(old_eye && contact));
                    assert_eq!(
                        g.entity_is_under_water(
                            lp,
                            EntityRef::new(
                                mod_api::WorldEpoch::new(0),
                                mod_api::EntityId::new(15).unwrap(),
                                mod_api::Incarnation::ENTITY
                            )
                        ),
                        None
                    );
                }
            }
        }
        mod_platform::testing::with_mods(Vec::new().into(), || {
            super::super::native_entity_refs::tests::with_resident_game(|g| {
                g.with_turn(|g, lp| {
                    lp.common.pl.player.set_live(PlayerMotion::new(
                        g.motion,
                        sunrise_core::geometry::Vec3::ZERO,
                    ));
                    g.options.dedicated = Some(Vec::new());
                    super::super::native_entity_refs::tests::bind_local_player(g, lp, 7, 123);
                    let player = g.entity(lp, 7).unwrap();
                    let kind = g.res.mob_types().get("minecraft:zombie").unwrap().clone();
                    admit_mob(g, lp, 15, kind, sunrise_core::geometry::Vec3::ZERO);
                    let mob = g.entity(lp, 15).unwrap();
                    let mob_key = entity_key(lp, 15).unwrap();
                    check_under_water(g, lp, false, player, mob, mob_key, |g, lp, contact| {
                        let mut base = *lp.common.lv.store.base(mob_key).unwrap();
                        base.flags
                            .set(sunrise_sim::store::base::BaseFlags::IN_WATER, contact);
                        g.commit_base(lp, mob_key, &base);
                    });
                });
            });
            super::super::native_entity_refs::tests::with_client_game(|g| {
                g.with_here(|g, lp| {
                let _server = sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client(g, lp);
                lp.common.pl.player.set_live(PlayerMotion::new(
                    g.motion,
                    sunrise_core::geometry::Vec3::ZERO,
                ));
                let player = g.entity(lp, 7).unwrap();
                g.spawn_entity(lp, 15, "minecraft:zombie", [0.0; 3], [0.0; 3]);
                let mob = g.entity(lp, 15).unwrap();
                let mob_key = g
                    .client
                    .replicas
                    .key_by_wire(mod_api::EntityId::new(15).unwrap())
                    .unwrap();
                check_under_water(g, lp, true, player, mob, mob_key, |g, _, contact| {
                    let mut edit = g.client.replica_store.edit();
                    if let Some((mut live, _)) = edit.turn_view(mob_key) {
                        live.set_in_water(contact);
                    }
                    edit.commit();
                });
            });
            });
        });
    }
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn secondary_use_reads_reachable_client_handles_and_keeps_server_flags() {
        use sunrise_core::geometry::Vec3;
        use sunrise_protocol::connection::Pipe;
        use winit::keyboard::KeyCode;

        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "SneakReadTest").unwrap();
                // The joined client's state; the local-player and entity constructors must both
                // resolve it, not just a hand-built entity id accepted by an unreachable stub.
                let remote = game.client.remote.as_mut().unwrap();
                remote.logged_in = true;
                remote.entity_id = 7;
                remote.profile = 42;
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                let entity = game.entity(lp, 7).unwrap();
                assert_eq!(local_entity(game, lp), entity);
                game.insert_device_key(KeyCode::ShiftLeft);
                assert!(!lp.common.pl.player.as_ref().unwrap().shift_key_down);
                assert_eq!(
                    entity.is_shift_key_down(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    Some(true)
                );
                game.remove_device_key(&KeyCode::ShiftLeft);
                lp.common.pl.player.as_mut().unwrap().shift_key_down = true;
                assert_eq!(
                    entity.is_shift_key_down(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    Some(false),
                    "live secondary use, not last tick's body flag"
                );
                let stale = EntityRef::new(
                    mod_api::WorldEpoch::new(0),
                    mod_api::EntityId::new(7).unwrap(),
                    mod_api::Incarnation::ENTITY,
                );
                assert_eq!(
                    stale.is_shift_key_down(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    None
                );
                game.client.remote.as_mut().unwrap().logged_in = false;
                assert!(game.local_player().is_none());
                assert_eq!(
                    entity.is_shift_key_down(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    None
                );
                game.clear_device_keys();
            });
        });
        with_player(|game, lp, player| {
            lp.common.pl.player.as_mut().unwrap().shift_key_down = true;
            assert_eq!(
                player.is_shift_key_down(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp
                }),
                Some(true),
                "server keeps its semantic entity flag"
            );
        });
    }
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn client_fluid_reads_use_cached_local_and_tracked_bodies() {
        use super::super::native_entity_refs::tests::with_client_game;
        use mod_api::EntityReadError;
        use std::ops::ControlFlow;
        use sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client;
        use sunrise_core::geometry::Vec3;
        use sunrise_protocol::packets::play;

        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                let local = game.entity(lp, 7).unwrap();
                let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp,
                } as &dyn mod_api::ClientHost;
                assert_eq!(
                    local.visit_fluid_heights(host, &mut |_, _| panic!("dry player visited")),
                    Ok(ControlFlow::Continue(()))
                );
                assert_eq!(local.eye_fluid(host), Some(None));

                game.spawn_entity(lp, 15, "minecraft:zombie", [2.0, 0.0, 0.0], [0.0; 3]);
                let zombie = game.entity(lp, 15).unwrap();
                let zombie_key = game
                    .client
                    .replicas
                    .key_by_wire(mod_api::EntityId::new(15).unwrap())
                    .unwrap();
                // No water or lava in the world: these answers must come from the last
                // client fluid update, without a fresh world query or a server body.
                for (water, lava, eye_water, eye_lava, expected, eye) in [
                    (
                        0.75,
                        0.0,
                        true,
                        false,
                        vec![("minecraft:water".to_owned(), 0.75)],
                        Some("minecraft:water"),
                    ),
                    (
                        0.0,
                        0.5,
                        false,
                        false,
                        vec![("minecraft:lava".to_owned(), 0.5)],
                        None,
                    ),
                    (
                        0.25,
                        1.5,
                        false,
                        true,
                        vec![
                            ("minecraft:lava".to_owned(), 1.5),
                            ("minecraft:water".to_owned(), 0.25),
                        ],
                        Some("minecraft:lava"),
                    ),
                    (0.0, 0.0, false, false, Vec::new(), None),
                ] {
                    let fluids = &mut lp.common.lv.bodies.mobs.get_mut(zombie_key).unwrap().fluids;
                    fluids.water = water;
                    fluids.lava = lava;
                    fluids.eye_in_water = eye_water;
                    fluids.eye_in_lava = eye_lava;
                    let mut edit = game.client.replica_store.edit();
                    if let Some((mut live, _)) = edit.turn_view(zombie_key) {
                        live.set_in_water(water > 0.0);
                        live.set_in_lava(lava > 0.0);
                    }
                    edit.commit();
                    let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp,
                    } as &dyn mod_api::ClientHost;
                    let mut fluids = Vec::new();
                    assert_eq!(
                        zombie.visit_fluid_heights(host, &mut |id, depth| {
                            fluids.push((id.to_owned(), depth));
                            ControlFlow::Continue(())
                        }),
                        Ok(ControlFlow::Continue(()))
                    );
                    assert_eq!(fluids, expected);
                    assert_eq!(zombie.eye_fluid(host), Some(eye));
                }
                game.spawn_entity(lp, 16, "minecraft:armor_stand", [2.0, 0.0, 0.0], [0.0; 3]);
                let stand = game.entity(lp, 16).unwrap();
                let host = &sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp,
                } as &dyn mod_api::ClientHost;
                assert_eq!(
                    stand.visit_fluid_heights(host, &mut |_, _| panic!("absent fluid visit")),
                    Err(EntityReadError::Unavailable)
                );
                assert_eq!(stand.eye_fluid(host), None);
                let stale = EntityRef::new(
                    mod_api::WorldEpoch::new(0),
                    mod_api::EntityId::new(15).unwrap(),
                    mod_api::Incarnation::ENTITY,
                );
                assert_eq!(
                    stale.visit_fluid_heights(host, &mut |_, _| panic!("absent fluid visit")),
                    Err(EntityReadError::Stale)
                );
                assert_eq!(stale.eye_fluid(host), None);
                game.handle_packet(
                    lp,
                    play::Clientbound::RemoveEntities(play::RemoveEntities { ids: vec![15] }),
                )
                .unwrap();
                assert_eq!(
                    zombie.visit_fluid_heights(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: &*game,
                            lp: &*lp
                        } as &dyn mod_api::ClientHost,
                        &mut |_, _| panic!("absent fluid visit")
                    ),
                    Err(EntityReadError::Stale)
                );
                assert_eq!(
                    zombie.eye_fluid(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp
                    } as &dyn mod_api::ClientHost),
                    None
                );
                game.client.remote.as_mut().unwrap().logged_in = false;
                assert_eq!(
                    local.visit_fluid_heights(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: &*game,
                            lp: &*lp
                        } as &dyn mod_api::ClientHost,
                        &mut |_, _| panic!("absent fluid visit")
                    ),
                    Err(EntityReadError::Unavailable)
                );
                assert_eq!(
                    local.eye_fluid(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp
                    } as &dyn mod_api::ClientHost),
                    None
                );
            });
        });
    }
    /// A client reads every entity it tracks as the server sent it: a mob's left-handed flag
    /// (`Mob.DATA_MOB_FLAGS_ID`) and another player's main hand (`Avatar.DATA_PLAYER_MAIN_HAND`);
    /// its own player follows its Main Hand option. An entity that isn't living, and one the
    /// client doesn't track, has none.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_client_reads_the_main_arm_the_server_sent() {
        if run_fresh_cases(
            "cut_layout::game::server_side::native_entity_state::tests::a_client_reads_the_main_arm_the_server_sent",
            "SUNRISE_TEST_CLIENT_MAIN_ARM_CASE",
            &["client"],
        ) {
            return;
        }
        use sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client;
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::motion::PlayerMotion;
        mod_platform::testing::with_mods(Default::default(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _server = logged_client(game, lp);
                    lp.common
                        .pl
                        .player
                        .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
                    let types = game.client.remote.as_ref().unwrap().builtin.clone();
                    let kind = |name: &str| {
                        types
                            .get("minecraft:entity_type")
                            .unwrap()
                            .id(name)
                            .unwrap()
                    };
                    game.handle_packet(
                        lp,
                        C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                            actions: 1,
                            entries: vec![play::PlayerInfo {
                                uuid: 132,
                                name: Some("Remote".into()),
                                ..Default::default()
                            }],
                        }),
                    )
                    .unwrap();
                    for (id, name) in [
                        (31, "minecraft:zombie"),
                        (32, "minecraft:player"),
                        (33, "minecraft:experience_orb"),
                    ] {
                        game.handle_packet(
                            lp,
                            C::AddEntity(play::AddEntity {
                                id,
                                uuid: 100 + id as u128,
                                kind: kind(name),
                                position: [2.0, 64.0, 3.0],
                                velocity: [0.0; 3],
                                pitch: 0,
                                yaw: 0,
                                head_yaw: 0,
                                data: 0,
                            }),
                        )
                        .unwrap();
                    }
                    let (zombie, player, orb) = (
                        game.entity(lp, 31).unwrap(),
                        game.entity(lp, 32).unwrap(),
                        game.entity(lp, 33).unwrap(),
                    );
                    let local = local_entity(game, lp);
                    let read = |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                                lp: &sunrise_client_gameplay::game::ClientTurn,
                                entity: EntityRef| {
                        let host: &dyn mod_api::ClientHost =
                            &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: game,
                                lp,
                            };
                        entity.main_arm(host)
                    };
                    assert_eq!(read(game, lp, zombie), Some(MainHand::Right));
                    assert_eq!(read(game, lp, player), Some(MainHand::Right));
                    for left in [true, false] {
                        // No AI 1, left-handed 2, aggressive 4; HumanoidArm 0 is the left arm.
                        let flags = if left { 2 | 4 } else { 4 };
                        game.handle_packet(
                            lp,
                            C::SetEntityData(play::SetEntityData {
                                id: 31,
                                values: vec![(15, serializer::BYTE, Value::Byte(flags))],
                            }),
                        )
                        .unwrap();
                        game.handle_packet(
                            lp,
                            C::SetEntityData(play::SetEntityData {
                                id: 32,
                                values: vec![(
                                    15,
                                    serializer::HUMANOID_ARM,
                                    Value::Id(i32::from(!left)),
                                )],
                            }),
                        )
                        .unwrap();
                        game.client.settings.main_hand_left = left;
                        let arm = if left {
                            MainHand::Left
                        } else {
                            MainHand::Right
                        };
                        assert_eq!(read(game, lp, zombie), Some(arm), "the mob");
                        assert_eq!(read(game, lp, player), Some(arm), "the other player");
                        assert_eq!(read(game, lp, local), Some(arm), "the local player");
                    }
                    assert_eq!(read(game, lp, orb), None, "not a living entity");
                    assert_eq!(
                        read(
                            game,
                            lp,
                            EntityRef::new(
                                local.epoch(),
                                mod_api::EntityId::new(99).unwrap(),
                                mod_api::Incarnation::ENTITY
                            )
                        ),
                        None
                    );
                });
            });
        });
    }
    /// On a client the frozen ticks are those the server synced (`DATA_TICKS_FROZEN`), for the
    /// local player and a tracked mob; an unknown handle reads None.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn ticks_frozen_reads_the_synced_data_on_a_client() {
        use sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client;
        mod_platform::testing::with_mods(Default::default(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _server = logged_client(game, lp);
                    lp.common.pl.player.set_live(PlayerMotion::new(
                        game.motion,
                        sunrise_core::geometry::Vec3::ZERO,
                    ));
                    let kind = game
                        .client
                        .remote
                        .as_ref()
                        .unwrap()
                        .builtin
                        .get("minecraft:entity_type")
                        .unwrap()
                        .id("minecraft:zombie")
                        .unwrap();
                    game.handle_packet(
                        lp,
                        C::AddEntity(play::AddEntity {
                            id: 16,
                            uuid: 16,
                            kind,
                            position: [0.0; 3],
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 0,
                            data: 0,
                        }),
                    )
                    .unwrap();
                    let local = local_entity(game, lp);
                    let zombie = game.entity(lp, 16).unwrap();
                    for (id, ticks) in [(local.wire_id(), 140), (16, 33)] {
                        game.handle_packet(
                            lp,
                            C::SetEntityData(play::SetEntityData {
                                id,
                                values: vec![(7, serializer::INT, Value::Int(ticks))],
                            }),
                        )
                        .unwrap();
                    }
                    let host: &dyn mod_api::ClientHost =
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp,
                        };
                    assert_eq!(local.ticks_frozen(host), Some(140));
                    assert_eq!(zombie.ticks_frozen(host), Some(33));
                    assert_eq!(
                        EntityRef::new(
                            local.epoch(),
                            mod_api::EntityId::new(99).unwrap(),
                            mod_api::Incarnation::ENTITY
                        )
                        .ticks_frozen(host),
                        None
                    );
                });
            });
        });
    }
    /// A server reads a player's main arm from the Main Hand its client reported, and a mob's
    /// from its left-handed flag.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn a_server_reads_the_reported_main_hand_and_the_left_handed_flag() {
        if run_fresh_cases(
            "cut_layout::game::server_side::native_entity_state::tests::a_server_reads_the_reported_main_hand_and_the_left_handed_flag",
            "SUNRISE_TEST_SERVER_MAIN_ARM_CASE",
            &["server"],
        ) {
            return;
        }
        with_resident_guests(|game| {
            game.with_turn(|game, lp| {
                let (a, b) = (game.player(lp, 12).unwrap(), game.player(lp, 13).unwrap());
                let host = game.server.lan.as_mut().unwrap();
                host.hub.update_guest(12, |g| g.info.main_hand = 0).unwrap();
                let read = |game: &sunrise_gameplay::game::ServerGame<'_>,
                            lp: &sunrise_gameplay::game::server_side::ServerTurn,
                            entity: EntityRef| {
                    let at = sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp };
                    let host: &dyn mod_api::Host = &at;
                    entity.main_arm(host)
                };
                let (a, b) = (server_body(game, lp, a), server_body(game, lp, b));
                assert_eq!(read(game, lp, a), Some(MainHand::Left));
                assert_eq!(read(game, lp, b), Some(MainHand::Right));
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let at = sunrise_core::geometry::Vec3::ZERO;
                admit_mob(game, lp, 500, zombie, at);
                let mob = game.entity(lp, 500).unwrap();
                assert_eq!(read(game, lp, mob), Some(MainHand::Right));
                let key = entity_key(lp, 500).unwrap();
                game.with_mob_synced(lp, key, |w| w.set_left_handed(true));
                assert_eq!(read(game, lp, mob), Some(MainHand::Left));
            });
        });
    }
}
