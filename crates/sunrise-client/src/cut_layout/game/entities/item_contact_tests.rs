use mod_api::{
    self, BlockPart, Flow, Hooks, HostSide, ItemAfterVerticalCollisionEvent, Registrar,
    RegistrationContext,
};
use std::sync::Arc;
use std::sync::Mutex;
use sunrise_core::geometry::Vec3;
use sunrise_core::position::BlockPos;
use sunrise_gameplay::game::{ServerGame, server_side::ServerTurn};
use sunrise_gameplay_common::world_items;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_level::world::World;
use sunrise_sim::entities::ItemEntity;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

type Contact = (bool, u32, [i32; 3], [f64; 3], u32);

struct LentItem {
    id: u32,
    item: ItemEntity,
    pos: Vec3,
    vel: Vec3,
    fall: f64,
    fire: i32,
    ticks: u32,
}

impl LentItem {
    fn resident(lp: &ServerTurn, id: u32) -> Self {
        let key = entity_key(lp, id).unwrap();
        let base = lp.common.lv.store.base(key).unwrap();
        Self {
            id,
            item: lp.common.lv.bodies.items.get(key).unwrap().clone(),
            pos: base.position(),
            vel: base.velocity,
            fall: base.fall_distance,
            fire: base.fire_ticks,
            ticks: base.tick_count,
        }
    }

    fn take(lp: &mut ServerTurn, id: u32) -> Self {
        let lent = Self::resident(lp, id);
        let key = entity_key(lp, id).unwrap();
        lp.common.lv.bodies.items.remove(key);
        lent
    }

    fn tick<'g, G: sunrise_gameplay_common::game::SideGame<'g>>(
        &mut self,
        game: &mut G,
        lp: &mut sunrise_gameplay_common::game::Turn<G::TurnSide>,
        escape_speed: Option<f32>,
        client: bool,
    ) -> (bool, bool) {
        game.tick_item_with_block_contacts(
            lp,
            &mut self.item,
            self.id,
            (
                &mut self.pos,
                &mut self.vel,
                &mut self.fall,
                &mut self.fire,
                &mut self.ticks,
            ),
            escape_speed,
            &[],
            client,
            &mut |_| {},
        )
    }
}

fn spawn_lent(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    stack: ItemStack,
    position: [f64; 3],
    velocity: [f64; 3],
    pickup_delay: i32,
) -> LentItem {
    game.spawn_item(lp, stack, position, velocity, pickup_delay);
    LentItem::resident(lp, game.server.next_entity)
}

fn clear_items(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    let ids: Vec<u32> = lp
        .common
        .lv
        .bodies
        .items
        .iter()
        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
        .collect();
    for id in ids {
        let item = game.entity(lp, id).unwrap();
        assert!(game.entity_remove(lp, item, mod_api::RemovalReason::Discarded));
    }
    game.native_removals_flush(lp);
}

#[derive(Clone, Default)]
struct Probe {
    contacts: Arc<Mutex<Vec<Contact>>>,
}

#[mod_api::sunrise_part]
impl BlockPart for Probe {
    fn item_after_vertical_collision(
        &self,
        _: HostSide,
        event: &mut ItemAfterVerticalCollisionEvent<'_>,
    ) -> Flow {
        let stack = event.stack.as_ref().expect("active item stack");
        self.contacts.lock().unwrap().push((
            event.client,
            event.entity,
            event.block_pos,
            event.item_pos,
            stack.count(),
        ));
        if stack.count() == 1 {
            return Flow::Cancel;
        }
        *event.stack = event.stack.take().unwrap().shrink(2);
        Flow::Continue
    }
}

#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let key = r.block_key("minecraft:stone");
        r.block_part(key, self.clone());
    }
}

#[test]
#[ignore = "daily"]
fn the_active_stack_survives_a_partial_contact_and_consumption_removes_the_entity() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_contact_tests::the_active_stack_survives_a_partial_contact_and_consumption_removes_the_entity",
        the_active_stack_survives_a_partial_contact_and_consumption_removes_the_entity_isolated,
    );
}

fn the_active_stack_survives_a_partial_contact_and_consumption_removes_the_entity_isolated() {
    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    let prepare = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                   lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
        game.options.dedicated = Some(Vec::new());
        game.native_lifecycle
            .begin_open(Some(mod_api::Authority::IntegratedServer));
        game.replace_world_for_test(lp, World::new(game.res.facts().air, 1));
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        lp.common.lv.world.set(4, 63, 4, stone).unwrap();
        lp.lv.chunk_ticking.tickets.update(None);
    };

    // The centre of the item is outside the block, while its box overlaps it.
    let landing = [3.99, 64.0, 4.5];
    let mut input = ItemStack::new("minecraft:iron_ingot", 13);
    input
        .data_mut()
        .set_other("fixture:opaque", Some(sunrise_core::nbt::Tag::Long(99)));
    let spawn = |game: &mut ServerGame<'_>, lp: &mut ServerTurn, count| {
        clear_items(game, lp);
        let mut stack = input.clone();
        stack.count = count;
        let item = spawn_lent(
            game,
            lp,
            stack,
            [landing[0], 64.1, landing[2]],
            [0.0, -0.3, 0.0],
            20,
        );
        game.server.ticked_entities_through = game.server.next_entity;
        item
    };
    let mut vanilla = None;
    with_game(|game| {
        game.with_turn(|game, lp| {
            prepare(game, lp);
            let before = spawn(game, lp, 13);
            game.tick_mobs(lp).unwrap();
            let item = LentItem::resident(lp, before.id);
            assert_eq!(item.pos, Vec3::new(landing[0], landing[1], landing[2]));
            assert_eq!(item.vel, Vec3::ZERO);
            assert_eq!(item.item.stack, input);
            assert_eq!(item.item.age, 1);

            vanilla = Some(item);
        });
    });
    let vanilla = vanilla.unwrap();

    let probe = Probe::default();
    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("contact", Box::new(probe.clone()))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        with_game(|game| {
            game.with_turn(|game, lp| {
                prepare(game, lp);
                let old = spawn(game, lp, 13);
                game.tick_mobs(lp).unwrap();
                let item = LentItem::resident(lp, old.id);
                assert_eq!(item.pos, vanilla.pos);
                assert_eq!(item.vel, vanilla.vel);
                let mut expected = input.clone();
                expected.count = 11;
                assert_eq!(item.item.stack, expected);
                assert_eq!(
                    probe.contacts.lock().unwrap().as_slice(),
                    &[(false, old.id, [4, 63, 4], landing, 13)]
                );

                for count in [1, 2] {
                    spawn(game, lp, count);
                    game.tick_mobs(lp).unwrap();
                    assert_eq!(
                        lp.common.lv.bodies.items.iter().len(),
                        0,
                        "consumed stack of {count}"
                    );
                }
            })
        });
    });
}

type BounceContact = (bool, i32, String, [i32; 3]);

#[derive(Clone, Default)]
struct BounceProbe {
    calls: Arc<Mutex<Vec<BounceContact>>>,
    bounced: Arc<Mutex<Vec<(i32, [i32; 3])>>>,
}

#[mod_api::sunrise_part]
impl BlockPart for BounceProbe {
    fn bounce_restitution(
        &self,
        level: mod_api::LevelSide<'_>,
        event: &mut mod_api::BounceRestitutionEvent<'_>,
    ) {
        let (client, host) = match level {
            mod_api::LevelSide::Client(host) => (true, host),
            mod_api::LevelSide::Server(host) => (false, host),
        };
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        assert_eq!(host.block_state(pos), Some(event.state));
        self.calls
            .lock()
            .unwrap()
            .push((client, event.entity, event.kind.into(), pos));
        event.factor = 0.67_f32;
    }

    fn bounce_on(
        &self,
        _: &mut dyn mod_api::LevelRandomHost,
        event: &mut mod_api::BounceOnEvent<'_>,
    ) {
        self.bounced
            .lock()
            .unwrap()
            .push((event.entity, [event.pos.x, event.pos.y, event.pos.z]));
    }
}

#[mod_api::__subscriptions]
impl Hooks for BounceProbe {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        for block in [
            "minecraft:glass",
            "minecraft:white_carpet",
            "minecraft:honey_block",
        ] {
            let key = r.block_key(block);
            r.block_part(key, self.clone());
        }
    }
}

#[cfg(feature = "client")]
fn client_item(
    id: u32,
    stack: ItemStack,
    position: [f64; 3],
    velocity: [f64; 3],
    pickup_delay: i32,
) -> LentItem {
    let at = Vec3::new(position[0], position[1], position[2]);
    let mut item = ItemEntity::new(stack, at, 0.0);
    item.pickup_delay = pickup_delay;
    LentItem {
        id,
        item,
        pos: at,
        vel: Vec3::new(velocity[0], velocity[1], velocity[2]),
        fall: 0.0,
        fire: 0,
        ticks: 0,
    }
}

#[cfg(feature = "client")]
fn replace_client_world<'g, G: sunrise_gameplay_common::game::SideGame<'g>>(
    game: &mut G,
    lp: &mut sunrise_gameplay_common::game::Turn<G::TurnSide>,
    world: World,
) {
    let (dim, clock) = (lp.common.lv.dim(), lp.common.lv.clock());
    drop(
        sunrise_gameplay_common::game::CommonLevel::replace_lifetime(
            &mut lp.common.lv,
            dim,
            clock,
            world,
            &game.transactions,
        ),
    );
}

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn item_restitution_uses_the_legacy_contact_on_both_simulating_sides() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_contact_tests::item_restitution_uses_the_legacy_contact_on_both_simulating_sides",
        || {
            use {
                crate::game::server_side::native_entity_refs::tests::with_client_game,
                sunrise_gameplay::game::native_entity_refs::tests::with_game,
            };
            let part = BounceProbe::default();
            let mods: mod_api::Mods =
                vec![mod_api::ModEntry::new("bounce", Box::new(part.clone()))].into();
            mod_platform::testing::with_mods(mods.clone(), || {
                sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
                sunrise_gameplay_common::game::native_hooks::install_block_contact_hooks();
                fn run<'g, G: sunrise_gameplay_common::game::SideGame<'g>>(
                    game: &mut G,
                    lp: &mut sunrise_gameplay_common::game::Turn<G::TurnSide>,
                    client: bool,
                    part: &BounceProbe,
                    mut reset: impl FnMut(
                        &mut G,
                        &mut sunrise_gameplay_common::game::Turn<G::TurnSide>,
                        World,
                    ),
                    mut make_item: impl FnMut(
                        &mut G,
                        &mut sunrise_gameplay_common::game::Turn<G::TurnSide>,
                        [f64; 3],
                        [f64; 3],
                    ) -> LentItem,
                ) {
                    let registry = game.pack.assets.registry;
                    let block = |name| registry.default_state(name).unwrap();
                    let glass = block("minecraft:glass");
                    let carpet = block("minecraft:white_carpet");
                    let stone = block("minecraft:stone");
                    let slime = block("minecraft:slime_block");
                    let honey = block("minecraft:honey_block");
                    let cases = [
                        // The item's centre lies outside the block; its moved footprint does not.
                        (
                            glass,
                            None,
                            None,
                            3.99,
                            64.25,
                            -0.96,
                            64.0,
                            0.5278801619529518_f64,
                            true,
                        ),
                        // The carpet supports the box, but getOnPosLegacy addresses the glass below it.
                        (
                            glass,
                            Some(carpet),
                            None,
                            4.5,
                            64.3125,
                            -0.96,
                            64.0625,
                            0.5278801619529518_f64,
                            true,
                        ),
                        (
                            stone,
                            Some(carpet),
                            None,
                            4.5,
                            64.3125,
                            -0.96,
                            64.0625,
                            0.0_f64,
                            false,
                        ),
                        (
                            slime,
                            None,
                            None,
                            4.5,
                            64.25,
                            -0.96,
                            64.0,
                            0.7878808308504466_f64,
                            false,
                        ),
                        (
                            honey, None, None, 4.5, 64.25, -0.96, 63.9375, 0.0_f64, false,
                        ),
                        (glass, None, None, 4.5, 64.03125, 0.0, 64.0, 0.0_f64, false),
                        // A ceiling collision addresses the carpet cell but never queries its factor.
                        (
                            stone,
                            Some(carpet),
                            Some(glass),
                            4.5,
                            64.5,
                            1.0,
                            64.75,
                            -0.0_f64,
                            false,
                        ),
                    ];
                    for (floor, above, ceiling, x, y, vy, landed_y, expected_y, calls) in cases {
                        let fresh = World::new(game.res.facts().air, 1);
                        reset(game, lp, fresh);
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                        lp.common.lv.world.set(4, 63, 4, floor).unwrap();
                        if let Some(above) = above {
                            lp.common.lv.world.set(4, 64, 4, above).unwrap();
                        }
                        if let Some(ceiling) = ceiling {
                            lp.common.lv.world.set(4, 65, 4, ceiling).unwrap();
                        }
                        part.calls.lock().unwrap().clear();
                        part.bounced.lock().unwrap().clear();
                        let mut item = make_item(game, lp, [x, y, 4.5], [0.0, vy, 0.0]);
                        if let Some(key) =
                            sunrise_gameplay_common::game::resident_memory::resolve_entity_key(
                                &lp.common.lv.store,
                                item.id,
                            )
                            && let Some(rest) = lp.common.lv.store.level_at_rest()
                        {
                            lp.common.lv.store.ack_sync(
                                &rest,
                                key,
                                sunrise_sim::store::entity_store::SyncBits::POSITION,
                            );
                        }
                        let dim = lp.common.lv.dim().id();
                        let result =
                            sunrise_sim::block_contact::in_level(game.tick, Some(dim), || {
                                item.tick(game, lp, None, client)
                            });
                        assert_eq!(result, (true, false));
                        assert_eq!(item.pos.y, landed_y);
                        assert_eq!(
                            item.vel.y.to_bits(),
                            expected_y.to_bits(),
                            "floor {floor:?}, start {y}"
                        );
                        assert_eq!(
                            sunrise_gameplay_common::game::resident_memory::resolve_entity_key(
                                &lp.common.lv.store,
                                item.id,
                            )
                            .and_then(|key| lp.common.lv.store.sync(key))
                            .is_some_and(|bits| {
                                bits.contains(sunrise_sim::store::entity_store::SyncBits::POSITION)
                            }),
                            !client && expected_y > 0.0
                        );
                        let bounced = part.bounced.lock().unwrap();
                        if !client && calls {
                            assert_eq!(*bounced, [(item.id as i32, [4, 63, 4])]);
                        } else {
                            assert!(
                                bounced.is_empty(),
                                "unexpected bounce callback: {bounced:?}"
                            );
                        }
                        let got = part.calls.lock().unwrap();
                        if calls {
                            assert_eq!(
                                *got,
                                [(
                                    client,
                                    item.id as i32,
                                    "minecraft:item".to_owned(),
                                    [4, 63, 4]
                                )]
                            );
                        } else {
                            assert!(got.is_empty(), "unexpected query: {got:?}");
                        }
                    }
                }
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        run(
                            game,
                            lp,
                            false,
                            &part,
                            |game, lp, world| {
                                game.replace_world_for_test(lp, world);
                            },
                            |game, lp, pos, vel| {
                                spawn_lent(
                                    game,
                                    lp,
                                    ItemStack::new("minecraft:iron_ingot", 1),
                                    pos,
                                    vel,
                                    20,
                                )
                            },
                        );
                    });
                });
                let mut next_id = 1_u32;
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        run(
                            game,
                            lp,
                            true,
                            &part,
                            replace_client_world,
                            |_game, _lp, pos, vel| {
                                let id = next_id;
                                next_id += 1;
                                client_item(
                                    id,
                                    ItemStack::new("minecraft:iron_ingot", 1),
                                    pos,
                                    vel,
                                    20,
                                )
                            },
                        );
                    });
                });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn tnt_cart_fall_dispatches_restitution_only_if_the_cart_survives() {
    use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart, cart_key};
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_contact_tests::tnt_cart_fall_dispatches_restitution_only_if_the_cart_survives",
        || {
            let part = BounceProbe::default();
            let mods: mod_api::Mods =
                vec![mod_api::ModEntry::new("bounce", Box::new(part.clone()))].into();
            mod_platform::testing::with_mods(mods.clone(), || {
                sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
                sunrise_gameplay_common::game::native_hooks::install_block_contact_hooks();
                sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                    let glass = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:glass")
                        .unwrap();
                    use mod_api::MoveCause;
                    use sunrise_core::geometry::Aabb;
                    use sunrise_gameplay_common::game::piston_push::Lid;

                    for (round, mover) in [
                        None,
                        Some(MoveCause::SelfMovement),
                        Some(MoveCause::Piston),
                        Some(MoveCause::ShulkerBox),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        for (id, fall, survives) in [(71, 0.0, true), (72, 3.5, false)] {
                            let id = id + 10 * round as u32;
                            game.replace_world_for_test(lp, World::new(game.res.facts().air, 1));
                            lp.common.lv
                                .world
                                .chunks
                                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                            lp.common.lv.world.set(4, 63, 4, glass).unwrap();
                            let at = Vec3::new(4.5, 64.25, 4.5);
                            let mut base = EntityBase::new(
                                mod_api::EntityId::new(id).unwrap(),
                                cart_key(CartKind::Tnt),
                                [0, 0, 0, id as i32],
                                at,
                                DEFAULT_MAX_AIR,
                            );
                            base.velocity = Vec3::new(0.0, -1.0, 0.0);
                            let mut cart = Minecart::new(CartKind::Tnt, at);
                            cart.fall_distance = fall;
                            let key = game.admit_new_cart(lp, base, ColdBase::new(), cart);
                            part.calls.lock().unwrap().clear();
                            sunrise_sim::block_contact::in_level(
                                game.tick,
                                Some(lp.common.lv.dim().id()),
                                || {
                                    match mover {
                                        None => {
                                            // The tick moves a clone of its joined resident row.
                                            let mut cart =
                                                lp.common.lv.bodies.carts.get(key).unwrap().clone();
                                            assert_eq!(
                                                game.move_cart(
                                                    lp, key, &mut cart,
                                                    Vec3::new(0.0, -0.5, 0.0),
                                                    false
                                                ),
                                                survives
                                            );
                                        }
                                        Some(MoveCause::ShulkerBox) => game.lid_push(
                                            lp, Lid::Box,
                                            Aabb::new(
                                                Vec3::new(4.0, 64.5, 4.0),
                                                Vec3::new(5.0, 65.0, 5.0),
                                            ),
                                            Vec3::new(0.0, -0.5, 0.0),
                                        ),
                                        Some(cause) => {
                                            let entity = game.entity(lp, id).unwrap();
                                            assert!(
                                                entity
                                                    .move_by(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, [0.0, -0.5, 0.0], cause)
                                                    .is_ok()
                                            );
                                        }
                                    }
                                },
                            );
                            assert_eq!(
                                lp.common.lv.bodies.carts.contains(key),
                                survives,
                                "{mover:?}"
                            );
                            let calls = part.calls.lock().unwrap();
                            if survives {
                                let cart = lp.common.lv.store.base(key).unwrap();
                                assert_eq!(cart.position().y.to_bits(), 64.0_f64.to_bits());
                                assert_eq!(
                                    *calls,
                                    [(
                                        false,
                                        id as i32,
                                        "minecraft:tnt_minecart".to_owned(),
                                        [4, 63, 4]
                                    )]
                                );
                                assert!(cart.velocity.y > 0.0);
                            } else {
                                assert!(calls.is_empty(), "{mover:?}");
                            }
                        }
                    }
                })
                });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn item_support_survives_idle_then_clears_on_an_airborne_move() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_contact_tests::item_support_survives_idle_then_clears_on_an_airborne_move",
        || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    let air = game.res.facts().air;
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    let support = BlockPos::new(4, 63, 4);
                    game.replace_world_for_test(lp, World::new(air, 1));
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                    lp.common
                        .lv
                        .world
                        .set(support.x, support.y, support.z, stone)
                        .unwrap();
                    let mut item = spawn_lent(
                        game,
                        lp,
                        ItemStack::new("minecraft:iron_ingot", 1),
                        [4.5, 64.25, 4.5],
                        [1.0, -0.96, 0.0],
                        20,
                    );
                    assert_eq!(item.tick(game, lp, None, false), (true, false));
                    assert_eq!(item.pos, Vec3::new(5.5, 64.0, 4.5));
                    // Only the old horizontal footprint had a supporting block.
                    assert!(item.item.ground.on_ground);
                    assert_eq!(item.item.ground.supporting_block, Some(support));

                    lp.common
                        .lv
                        .world
                        .set(support.x, support.y, support.z, air)
                        .unwrap();
                    item.vel = Vec3::ZERO;
                    // The next tick must not be one of the four-tick movement updates.
                    item.ticks = item.id.wrapping_neg() & 3;
                    assert_eq!(item.tick(game, lp, None, false), (true, false));
                    assert_eq!(item.pos, Vec3::new(5.5, 64.0, 4.5));
                    assert_eq!(item.item.ground.supporting_block, Some(support));

                    item.vel = Vec3::new(0.1, 0.2, 0.0);
                    assert_eq!(item.tick(game, lp, None, false), (true, false));
                    assert!(item.pos.y > 64.0);
                    assert!(!item.item.ground.on_ground);
                    assert_eq!(item.item.ground.supporting_block, None);
                });
            });
        },
    );
}

#[cfg(feature = "client")]
type StepCall = (bool, i32, [i32; 3], bool);

#[cfg(feature = "client")]
#[derive(Clone, Default)]
struct StepProbe {
    calls: Arc<Mutex<Vec<StepCall>>>,
}

#[cfg(feature = "client")]
#[mod_api::sunrise_part]
impl BlockPart for StepProbe {
    fn step_on(&self, level: mod_api::LevelRandomSide<'_>, event: &mut mod_api::StepOnEvent<'_>) {
        let (client, host): (bool, &dyn mod_api::LevelHost) = match level {
            mod_api::LevelRandomSide::Client(host) => (true, host),
            mod_api::LevelRandomSide::Server(host) => (false, host),
        };
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        assert_eq!(host.block_state(pos), Some(event.state));
        let first = {
            let mut calls = self.calls.lock().unwrap();
            let first = !calls.iter().any(|call| call.1 == event.entity);
            calls.push((client, event.entity, pos, event.stepping_carefully));
            first
        };
        event.movement[0] = 0.25;
        if !client {
            let write = match event.kind {
                "minecraft:armor_stand" => mod_api::EntityWrite::Push([0.25, 0.0, 0.0]),
                "minecraft:item" => mod_api::EntityWrite::StuckIn([0.5, 0.25, 0.5]),
                "minecraft:oak_boat" if first => mod_api::EntityWrite::SetFireTicks(40),
                _ => return,
            };
            assert!(event.write_entity(write));
        }
    }

    fn entity_inside(
        &self,
        _: &mut dyn mod_api::LevelRandomHost,
        event: &mut mod_api::EntityInsideEvent<'_>,
    ) {
        // A later inside write wins over the step; settle then drags this movement.
        event.run_after(mod_api::InsideEffect::Freeze, |view| {
            view.set_delta_movement([0.5, 0.0, 0.0]);
        });
    }

    fn item_after_vertical_collision(
        &self,
        _: HostSide<'_>,
        event: &mut ItemAfterVerticalCollisionEvent<'_>,
    ) -> Flow {
        if event.stack.as_ref().is_some_and(|stack| stack.count() == 1) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

#[cfg(feature = "client")]
#[mod_api::__subscriptions]
impl Hooks for StepProbe {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        let cobweb = r.block_key("minecraft:cobweb");
        r.block_part(stone, self.clone());
        r.block_part(cobweb, self.clone());
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn step_on_edits_grounded_bodies_before_inside_effects_and_settle() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_contact_tests::step_on_edits_grounded_bodies_before_inside_effects_and_settle",
        || {
            use sunrise_sim::motion::{MotionWorld, PlayerMotion};
            use {
                crate::game::server_side::native_entity_refs::tests::with_client_game,
                sunrise_gameplay::game::native_entity_refs::tests::with_game,
            };

            let part = StepProbe::default();
            let mods: mod_api::Mods =
                vec![mod_api::ModEntry::new("step", Box::new(part.clone()))].into();
            mod_platform::testing::with_mods(mods.clone(), || {
                sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
                sunrise_gameplay_common::game::native_hooks::install_block_contact_hooks();
                fn run_common<'g, G: sunrise_gameplay_common::game::SideGame<'g>>(
                    game: &mut G,
                    lp: &mut sunrise_gameplay_common::game::Turn<G::TurnSide>,
                    client: bool,
                    part: &StepProbe,
                    mut reset: impl FnMut(
                        &mut G,
                        &mut sunrise_gameplay_common::game::Turn<G::TurnSide>,
                        World,
                    ),
                    mut spawn: impl FnMut(
                        &mut G,
                        &mut sunrise_gameplay_common::game::Turn<G::TurnSide>,
                        u32,
                        f64,
                    ) -> LentItem,
                ) {
                    let registry = game.pack.assets.registry;
                    let stone = registry.default_state("minecraft:stone").unwrap();
                    let web = registry.default_state("minecraft:cobweb").unwrap();
                    let air = game.res.facts().air;
                    let floor = [4, 63, 4];
                    let fresh = World::new(air, 1);
                    reset(game, lp, fresh);
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                    lp.common.lv.world.set(4, 63, 4, stone).unwrap();
                    if !client {
                        lp.common.lv.world.set(4, 64, 4, web).unwrap();
                    }
                    let tick = |game: &mut G,
                                lp: &mut sunrise_gameplay_common::game::Turn<G::TurnSide>,
                                item: &mut LentItem,
                                escape| {
                        sunrise_sim::block_contact::in_level(
                            sunrise_sim::parallel::TickThread::mint(),
                            Some("minecraft:overworld"),
                            || item.tick(game, lp, escape, client),
                        )
                    };
                    let clear_calls = || std::mem::take(&mut *part.calls.lock().unwrap());
                    let mut item = spawn(game, lp, 2, 64.25);
                    assert_eq!(tick(game, lp, &mut item, None), (true, false));
                    assert_eq!(item.pos.y, 64.0);
                    let settled = if client { 0.25 } else { 0.5 } * f64::from(0.98_f32 * 0.6_f32);
                    assert_eq!(item.vel.x, settled);
                    assert_eq!(clear_calls(), [(client, item.id as i32, floor, false)]);

                    lp.common.lv.world.set(4, 64, 4, air).unwrap();
                    item.vel = Vec3::ZERO;
                    item.ticks = item.id.wrapping_neg() & 3;
                    assert_eq!(tick(game, lp, &mut item, None), (true, false));
                    assert_eq!(item.pos, Vec3::new(4.5, 64.0, 4.5));
                    assert_eq!(item.vel.x, 0.25); // no movement drag on an idle tick
                    assert_eq!(clear_calls(), [(client, item.id as i32, floor, false)]);
                    assert_eq!(tick(game, lp, &mut item, None), (true, false));
                    let displacement = if client { 0.25 } else { 0.125 };
                    assert_eq!(item.pos.x, 4.5 + displacement);
                    assert_eq!(clear_calls(), [(client, item.id as i32, floor, false)]);
                    if !client {
                        // The actual next move spent the preceding multiplier and
                        // the stone Part installed a fresh one on its own step.
                        assert_eq!(item.item.stuck, Vec3::new(0.5, 0.25, 0.5));
                    }

                    assert_eq!(tick(game, lp, &mut item, Some(0.1)), (true, false));
                    let mut airborne = spawn(game, lp, 2, 69.0);
                    assert_eq!(tick(game, lp, &mut airborne, None), (true, false));
                    let mut consumed = spawn(game, lp, 1, 64.25);
                    assert_eq!(tick(game, lp, &mut consumed, None), (false, true));
                    assert!(clear_calls().is_empty());

                    let position = Vec3::new(4.5, 64.0, 4.5);
                    let mut player = PlayerMotion::new(game.motion, position);
                    player.entity_id = 77;
                    player.ground.on_ground = true;
                    player.shift_key_down = true;
                    let (common, state) =
                        sunrise_gameplay_common::game::SideGame::common_and_state_mut(game);
                    let level = common.native_lifecycle.epoch().and_then(|epoch| {
                        let key = lp.common.lv.dim().key();
                        let id = mod_api::__private::dimension_id(key)?;
                        Some(mod_api::LevelRef::with_generation(
                            epoch,
                            key,
                            sunrise_gameplay_common::game::Side::levels_generation(state, id),
                        ))
                    });
                    let side = sunrise_gameplay_common::game_side!(lp;
                        common,
                        sunrise_gameplay_common::game::native_surface::SideMeta::without_actor(sunrise_gameplay_common::game::Side::actor_uuid(state), level, false),
                        sunrise_gameplay_common::game::side_ops::tables::SideOps::side_level_features(state, common.level.enabled_features.as_arc()),
                        sunrise_gameplay_common::game::side_ops::tables::SideOps::side_game_tag_items(state, &common.res)
                    );
                    let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
                    let mut motion = MotionWorld {
                        side: &side,
                        entities: &[],
                        player: &mut player,
                        scene: &mut lp.common.lv.world,
                        assets: &common.pack.assets,
                        collision_binding: common.collision,
                        resources: common.motion,
                        game_time: common.level_data.game_time,
                        health_rules: common.level_data.health_rules,
                        health: &common.health_resources,
                        loop_context: &common.loop_context,
                        damage_hooks: &common.damage_hooks,
                        tag_items: None,
                        damage_tags: &damage_tags,
                        block_registries: Some(&common.pack.block_registries),
                    };
                    if client {
                        motion.apply_effects_from_blocks().unwrap();
                    } else {
                        motion.server_stuck_in_blocks(position).unwrap();
                        assert!(clear_calls().is_empty());
                        motion.server_block_damage(position).unwrap();
                    }
                    assert_eq!(player.velocity.x, 0.25);
                    assert_eq!(clear_calls(), [(client, 77, floor, true)]);
                }
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        run_common(
                            game,
                            lp,
                            false,
                            &part,
                            |game, lp, world| {
                                game.replace_world_for_test(lp, world);
                            },
                            |game, lp, count, height| {
                                spawn_lent(
                                    game,
                                    lp,
                                    ItemStack::new("minecraft:iron_ingot", count),
                                    [4.5, height, 4.5],
                                    [0.0, -0.96, 0.0],
                                    20,
                                )
                            },
                        );
                        let stone = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:stone")
                            .unwrap();
                        let floor = [4, 63, 4];
                        let clear_calls = || std::mem::take(&mut *part.calls.lock().unwrap());
                        lp.lv.chunk_ticking.tickets.update(Some(
                            sunrise_sim::ticket_levels::Sources {
                                forced: vec![(0, 0)],
                                ..Default::default()
                            },
                        ));
                        let stand_at = Vec3::new(4.5, 64.25, 4.5);
                        let mut stand_base = EntityBase::new(
                            mod_api::EntityId::new(78).unwrap(),
                            mod_api::__private::entity_types::ARMOR_STAND,
                            [0, 0, 0, 78],
                            stand_at,
                            DEFAULT_MAX_AIR,
                        );
                        stand_base.velocity.y = -0.5;
                        let stand_key = game.admit_new_armor_stand(
                            lp,
                            stand_base,
                            ColdBase::new(),
                            sunrise_sim::entities::ArmorStand::new(stand_at, 0.0),
                        );
                        game.tick_armor_stands(lp).unwrap();
                        let stand_now = lp.common.lv.store.base(stand_key).unwrap();
                        assert_eq!(stand_now.position().y, 64.0);
                        assert_eq!(stand_now.velocity.x, 0.5);
                        assert_eq!(clear_calls(), [(false, 78, floor, false)]);

                        use sunrise_gameplay_common::game::commands_common::Target;
                        use {
                            sunrise_gameplay::game::native_entity_refs::tests::bind_acting_guest,
                            sunrise_gameplay::game::native_entity_refs::tests::bind_local_player,
                        };
                        let seat = Vec3::new(8.5, 64.0, 4.5);
                        lp.common.lv.world.set(8, 63, 4, stone).unwrap();
                        lp.common
                            .pl
                            .player
                            .set_live(PlayerMotion::new(game.motion, seat));
                        bind_local_player(game, lp, 80, 1);
                        game.server.players.forged_actor().conn = Some(2);
                        game.server.players.forged_actor().name = Some("boat_step".into());
                        bind_acting_guest(game, lp);
                        game.server.players.forged_actor().conn = None;
                        let mut boat = sunrise_gameplay_common::game::boats_common::Boat::new(
                            "oak".into(),
                            seat,
                            0.0,
                        );
                        boat.ground.on_ground = true;
                        let boat_base = EntityBase::new(
                            mod_api::EntityId::new(79).unwrap(),
                            boat.kind(),
                            [0, 0, 0, 79],
                            seat,
                            DEFAULT_MAX_AIR,
                        );
                        let boat_key = game.admit_new_boat(lp, boat_base, ColdBase::new(), boat);
                        assert!(game.start_riding_target(
                            lp,
                            Target::Guest(2),
                            Target::Boat(79),
                            true
                        ));
                        game.tick_boat_body(lp, boat_key).unwrap();
                        assert_eq!(lp.common.lv.store.base(boat_key).unwrap().fire_ticks, 40);
                        assert_eq!(clear_calls(), [(false, 79, [8, 63, 4], false); 2]);
                    });
                });
                let mut next_id = 1_u32;
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        run_common(
                            game,
                            lp,
                            true,
                            &part,
                            replace_client_world,
                            |_game, _lp, count, height| {
                                let id = next_id;
                                next_id += 1;
                                client_item(
                                    id,
                                    ItemStack::new("minecraft:iron_ingot", count),
                                    [4.5, height, 4.5],
                                    [0.0, -0.96, 0.0],
                                    20,
                                )
                            },
                        );
                    });
                });
            });
        },
    );
}

#[cfg(feature = "client")]
#[derive(Clone, Default)]
struct StepWrites(
    Arc<Mutex<Vec<[[f64; 3]; 2]>>>,
    Option<mod_api::DamageTypeKey>,
);

#[cfg(feature = "client")]
#[mod_api::sunrise_part]
impl BlockPart for StepWrites {
    fn step_on(&self, level: mod_api::LevelRandomSide<'_>, event: &mut mod_api::StepOnEvent<'_>) {
        self.0.lock().unwrap().push(event.bounds);
        let hurt = mod_api::EntityWrite::Hurt {
            damage_type: self.1.unwrap(),
            amount: 0.5,
        };
        match level {
            mod_api::LevelRandomSide::Server(level) => {
                let state = level.block_state_id("minecraft:glass").unwrap();
                assert!(event.write_entity(hurt));
                assert!(event.request(mod_api::LandingWrite::SetBlock(state)));
            }
            mod_api::LevelRandomSide::Client(_) => {
                assert!(!event.write_entity(hurt));
                assert!(!event.request(mod_api::LandingWrite::DestroyBlock { drop: false }));
            }
        }
    }
}

#[cfg(feature = "client")]
#[mod_api::__subscriptions]
impl Hooks for StepWrites {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        let generic = r.damage_type_key("minecraft:generic");
        r.block_part(stone, Self(self.0.clone(), Some(generic)));
    }
}

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn step_on_hurts_the_stepping_body_and_guards_its_block_writes() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_contact_tests::step_on_hurts_the_stepping_body_and_guards_its_block_writes",
        || {
            use {
                crate::game::server_side::native_entity_refs::tests::with_client_game,
                sunrise_gameplay::game::native_entity_refs::tests::with_game,
            };
            let part = StepWrites::default();
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "step_writes",
                Box::new(part.clone()),
            )]
            .into();
            mod_platform::testing::with_mods(mods.clone(), || {
                sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
                sunrise_gameplay_common::game::native_hooks::install_block_contact_hooks();
                let run = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                           lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                           client,
                           change_first| {
                    let registry = game.pack.assets.registry;
                    let stone = registry.default_state("minecraft:stone").unwrap();
                    let glass = registry.default_state("minecraft:glass").unwrap();
                    let dirt = registry.default_state("minecraft:dirt").unwrap();
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                    lp.common.lv.world.set(4, 63, 4, stone).unwrap();
                    clear_items(game, lp);
                    let mut item = spawn_lent(
                        game,
                        lp,
                        ItemStack::new("minecraft:iron_ingot", 2),
                        [4.5, 64.25, 4.5],
                        [0.0, -0.96, 0.0],
                        20,
                    );
                    let before = item.item.health;
                    sunrise_sim::block_contact::in_level(
                        game.tick,
                        Some(lp.common.lv.dim().id()),
                        || {
                            assert_eq!(item.tick(game, lp, None, client), (true, false));
                        },
                    );
                    assert_eq!(item.item.health, before - i32::from(!client));
                    assert_eq!(
                        lp.common.lv.world.block(4, 63, 4),
                        stone,
                        "block write stays queued"
                    );
                    if change_first {
                        lp.common.lv.world.set(4, 63, 4, dirt).unwrap();
                    }
                    game.drain_entity_inside(lp);
                    let kept = if change_first {
                        dirt
                    } else if client {
                        stone
                    } else {
                        glass
                    };
                    assert_eq!(lp.common.lv.world.block(4, 63, 4), kept);
                    if !client && !change_first {
                        lp.common.lv.world.set(4, 63, 4, stone).unwrap();
                        let mut stack = ItemStack::new("minecraft:shulker_box", 1);
                        let contents: Vec<_> = (0..27)
                            .map(|slot| {
                                (
                                    slot,
                                    ItemStack::new("minecraft:diamond", u32::from(slot) + 1),
                                )
                            })
                            .collect();
                        stack.data_mut().container = contents.clone();
                        clear_items(game, lp);
                        game.spawn_item(lp, stack, [4.5, 64.25, 4.5], [0.0, -0.96, 0.0], 20);
                        let id = game.server.next_entity;
                        let key = entity_key(lp, id).unwrap();
                        lp.common.lv.bodies.items.get_mut(key).unwrap().health = 1;
                        let mut item = LentItem::take(lp, id);
                        sunrise_sim::block_contact::in_level(
                            game.tick,
                            Some(lp.common.lv.dim().id()),
                            || {
                                assert_eq!(item.tick(game, lp, None, false), (false, true));
                            },
                        );
                        let mut dropped: Vec<_> = lp
                            .common
                            .lv
                            .bodies
                            .items
                            .iter()
                            .map(|(key, drop)| {
                                (
                                    drop.stack.clone(),
                                    lp.common.lv.store.base(key).unwrap().position(),
                                )
                            })
                            .collect();
                        assert_eq!(dropped.len(), contents.len());
                        dropped.sort_by_key(|(stack, _)| stack.count);
                        for ((drop, at), (_, stack)) in dropped.into_iter().zip(contents) {
                            assert_eq!(drop, stack);
                            assert_eq!(at, item.pos);
                        }
                        game.drain_entity_inside(lp);
                    }
                };
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        game.options.dedicated = Some(Vec::new());
                        run(game, lp, false, false);
                        run(game, lp, false, true);
                    });
                });
                with_client_game(|game| {
                    game.with_here(|game, lp| {
                        let stone = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:stone")
                            .unwrap();
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                        lp.common.lv.world.set(4, 63, 4, stone).unwrap();
                        let mut item = client_item(
                            1,
                            ItemStack::new("minecraft:iron_ingot", 2),
                            [4.5, 64.25, 4.5],
                            [0.0, -0.96, 0.0],
                            20,
                        );
                        let before = item.item.health;
                        sunrise_sim::block_contact::in_level(
                            game.tick,
                            Some(lp.common.lv.dim().id()),
                            || {
                                assert_eq!(item.tick(game, lp, None, true), (true, false));
                            },
                        );
                        assert_eq!(item.item.health, before);
                        assert_eq!(lp.common.lv.world.block(4, 63, 4), stone);
                    });
                });
                assert_eq!(
                    *part.0.lock().unwrap(),
                    [[[4.375, 64.0, 4.375], [4.625, 64.25, 4.625]]; 4]
                );
            });
        },
    );
}

type LivingStep = (i32, Option<bool>);

#[derive(Clone, Default)]
struct LivingFloor(Arc<Mutex<Vec<LivingStep>>>, Option<mod_api::DamageTypeKey>);

#[mod_api::sunrise_part]
impl BlockPart for LivingFloor {
    fn step_on(&self, level: mod_api::LevelRandomSide<'_>, event: &mut mod_api::StepOnEvent<'_>) {
        let mod_api::LevelRandomSide::Server(level) = level else {
            return;
        };
        let living = level.entity_type_is_living(event.kind);
        self.0.lock().unwrap().push((event.entity, living));
        if living == Some(true) && !event.stepping_carefully {
            // MagmaBlock.stepOn hurts with the hot floor damage type.
            event.write_entity(mod_api::EntityWrite::Hurt {
                damage_type: self.1.unwrap(),
                amount: 1.0,
            });
        }
    }
}

#[mod_api::__subscriptions]
impl Hooks for LivingFloor {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        let hot_floor = r.damage_type_key("minecraft:hot_floor");
        r.block_part(stone, Self(self.0.clone(), Some(hot_floor)));
    }
}

#[test]
#[ignore = "daily"]
fn step_on_can_hurt_only_living_bodies_on_the_same_block() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_contact_tests::step_on_can_hurt_only_living_bodies_on_the_same_block",
        || {
            let part = LivingFloor::default();
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "living_floor",
                Box::new(part.clone()),
            )]
            .into();
            mod_platform::testing::with_mods(mods.clone(), || {
                sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
                sunrise_gameplay_common::game::native_hooks::install_block_contact_hooks();
                sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                        let stone = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:stone")
                            .unwrap();
                        lp.common.lv.world.set(4, 63, 4, stone).unwrap();
                        lp.lv.chunk_ticking.tickets.update(None);

                        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                        let pig = sunrise_sim::mobs::Mob::new(kind, 0.0);
                        let mut pig_synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&pig, None);
                        pig_synced.set_no_ai(true);
                        let pig_health = pig_synced.health();
                        let mut pig_base = EntityBase::new(
                            mod_api::EntityId::new(77).unwrap(),
                            pig.kind.type_key,
                            [0, 0, 0, 77],
                            Vec3::new(4.5, 64.0, 4.5),
                            DEFAULT_MAX_AIR,
                        );
                        pig_base
                            .flags
                            .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
                        let pig_key = game.admit_new_mob_with_synced(
                            lp,
                            pig_base,
                            ColdBase::new(),
                            pig,
                            &pig_synced,
                        );
                        let spawned = spawn_lent(
                            game,
                            lp,
                            ItemStack::new("minecraft:iron_ingot", 1),
                            [4.5, 64.25, 4.5],
                            [0.0, -0.96, 0.0],
                            20,
                        );
                        let mut item = LentItem::take(lp, spawned.id);
                        let item_health = item.item.health;

                        sunrise_sim::block_contact::in_level(
                            game.tick,
                            Some(lp.common.lv.dim().id()),
                            || {
                                game.tick_creature_entities(lp).unwrap();
                                assert_eq!(item.tick(game, lp, None, false), (true, false));
                            },
                        );
                        let seen = part.0.lock().unwrap();
                        assert!(seen.contains(&(77, Some(true))), "pig contact: {seen:?}");
                        assert!(
                            seen.contains(&(item.id as i32, Some(false))),
                            "item contact: {seen:?}"
                        );
                        assert_eq!(
                            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, pig_key)
                                .unwrap()
                                .health(),
                            pig_health - 1.0
                        );
                        assert_eq!(item.item.health, item_health);
                    });
                });
            });
        },
    );
}

const ACCEPT_BEFORE: u8 = 0;
const REJECT: u8 = 1;
const ACCEPT_AFTER: u8 = 2;

#[derive(Clone, Copy)]
struct StepAnswer<const ORDER: u8>(Option<mod_api::DamageTypeKey>);

#[mod_api::sunrise_part]
impl<const ORDER: u8> BlockPart for StepAnswer<ORDER> {
    fn step_on(&self, level: mod_api::LevelRandomSide<'_>, event: &mut mod_api::StepOnEvent<'_>) {
        use mod_api::{EntityWrite, LandingWrite};
        let mod_api::LevelRandomSide::Server(level) = level else {
            return;
        };
        match ORDER {
            ACCEPT_BEFORE => {
                event.movement[0] = 0.25;
                let push = if event.pos.x == 9 { f64::MAX } else { 0.5 };
                event.write_entity(EntityWrite::Push([push, 0.0, 0.0]));
                event.request(LandingWrite::SetBlock(
                    level.block_state_id("minecraft:glass").unwrap(),
                ));
            }
            REJECT => {
                assert_eq!(event.movement[0], 0.25);
                event.movement[0] = 3.0;
                event.write_entity(EntityWrite::Hurt {
                    damage_type: self.0.unwrap(),
                    amount: 10.0,
                });
                event.request(LandingWrite::DestroyBlock { drop: false });
                match event.pos.x {
                    4 => {
                        let unknown = mod_api::__private::block_state_from_ordinal(
                            event.state.block(),
                            u16::MAX,
                        );
                        event.request(LandingWrite::SetBlock(unknown));
                    }
                    5 => {
                        event.write_entity(EntityWrite::SetMovement([f64::INFINITY, 0.0, 0.0]));
                    }
                    6 => {
                        event.write_entity(EntityWrite::Push([f64::NAN, 0.0, 0.0]));
                    }
                    8 => {
                        event.write_entity(EntityWrite::Push([f64::MAX, 0.0, 0.0]));
                        event.write_entity(EntityWrite::Push([f64::MAX, 0.0, 0.0]));
                    }
                    9 => {
                        event.write_entity(EntityWrite::Push([f64::MAX, 0.0, 0.0]));
                    }
                    _ => event.movement[0] = f64::NAN,
                }
            }
            ACCEPT_AFTER => {
                assert_eq!(event.movement[0], 0.25);
                event.movement[0] += 0.75;
                event.write_entity(EntityWrite::Push([0.5, 0.0, 0.0]));
            }
            _ => unreachable!(),
        }
    }
}

#[mod_api::__subscriptions]
impl<const ORDER: u8> Hooks for StepAnswer<ORDER> {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        let generic = r.damage_type_key("minecraft:generic");
        r.block_part(stone, Self(Some(generic)));
    }
}

#[test]
#[ignore = "daily"]
fn step_on_refuses_only_the_invalid_part_outputs() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_contact_tests::step_on_refuses_only_the_invalid_part_outputs",
        || {
            let mods: mod_api::Mods = vec![
                mod_api::ModEntry::new("a_before", Box::new(StepAnswer::<ACCEPT_BEFORE>(None))),
                mod_api::ModEntry::new("b_invalid", Box::new(StepAnswer::<REJECT>(None))),
                mod_api::ModEntry::new("c_after", Box::new(StepAnswer::<ACCEPT_AFTER>(None))),
            ]
            .into();
            mod_platform::testing::with_mods(mods.clone(), || {
                sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
                sunrise_gameplay_common::game::native_hooks::install_block_contact_hooks();
                sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                    game.with_turn(|game, lp| {
                        game.options.dedicated = Some(Vec::new());
                        let registry = game.pack.assets.registry;
                        let stone = registry.default_state("minecraft:stone").unwrap();
                        let glass = registry.default_state("minecraft:glass").unwrap();
                        lp.common
                            .lv
                            .world
                            .chunks
                            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                        for x in 4..=9 {
                            lp.common.lv.world.set(x, 63, 4, stone).unwrap();
                            game.spawn_item(
                                lp,
                                ItemStack::new("minecraft:iron_ingot", 1),
                                [f64::from(x) + 0.5, 64.25, 4.5],
                                [0.0, -0.96, 0.0],
                                20,
                            );
                            let mut item = LentItem::take(lp, game.server.next_entity);
                            sunrise_sim::block_contact::in_level(
                                game.tick,
                                Some(lp.common.lv.dim().id()),
                                || {
                                    assert_eq!(item.tick(game, lp, None, false), (true, false));
                                },
                            );
                            assert_eq!(item.item.health, 5);
                            let written = if x == 9 { f64::MAX } else { 2.0 };
                            assert_eq!(item.vel.x, written * f64::from(0.98_f32 * 0.6_f32));
                            assert_eq!(lp.common.lv.world.block(x, 63, 4), stone);
                            game.drain_entity_inside(lp);
                            assert_eq!(lp.common.lv.world.block(x, 63, 4), glass);
                        }
                    })
                });
            });
        },
    );
}

struct ContactHeat(mod_api::DamageTypeKey);

#[mod_api::sunrise_part]
impl BlockPart for ContactHeat {
    fn step_on(&self, _: mod_api::LevelRandomSide<'_>, event: &mut mod_api::StepOnEvent<'_>) {
        event.write_entity(mod_api::EntityWrite::Hurt {
            damage_type: self.0,
            amount: 40.0,
        });
    }
}

struct HeatedBlocks;

#[mod_api::__subscriptions]
impl Hooks for HeatedBlocks {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        for (block, damage_type) in [
            ("minecraft:stone", "minecraft:hot_floor"),
            ("minecraft:glass", "test:stove_burn"),
            ("minecraft:terracotta", "minecraft:fall"),
        ] {
            let block = r.block_key(block);
            let damage_type = r.damage_type_key(damage_type);
            r.block_part(block, ContactHeat(damage_type));
        }
    }
}

fn with_heated_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("heat", Box::new(HeatedBlocks))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        sunrise_gameplay_common::game::native_hooks::install_block_contact_hooks();
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|_, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            });
            test(game);
        });
    });
}

/// The live entity `id` names in this level.
fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

#[test]
#[ignore = "daily"]
fn contact_hurt_uses_the_world_damage_type_tags_and_death_message() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_contact_tests::contact_hurt_uses_the_world_damage_type_tags_and_death_message",
        || {
            use sunrise_gameplay::game::native_entity_refs::tests::fixture_root;
            with_heated_game(|game| {
                game.with_turn(|game, lp| {
                    for (id, x, kind, block) in [
                        (71, 4, "minecraft:blaze", "minecraft:stone"),
                        (72, 7, "minecraft:pig", "minecraft:stone"),
                        (73, 10, "minecraft:pig", "minecraft:glass"),
                        (74, 4, "minecraft:zombie", "minecraft:stone"),
                        (75, 7, "minecraft:cat", "minecraft:terracotta"),
                        (76, 10, "minecraft:pig", "minecraft:terracotta"),
                    ] {
                        let z = if id <= 73 { 4 } else { 8 };
                        let support = game.pack.assets.registry.default_state(block).unwrap();
                        lp.common.lv.world.set(x, 63, z, support).unwrap();
                        let mut mob = sunrise_sim::mobs::Mob::new(
                            game.res.mob_types().get(kind).unwrap().clone(),
                            0.0,
                        );
                        let mut synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&mob, None);
                        synced.set_no_ai(true);
                        let mut base = EntityBase::new(
                            mod_api::EntityId::new(id).unwrap(),
                            mob.kind.type_key,
                            [0, 0, 0, id as i32],
                            Vec3::new(f64::from(x) + 0.5, 64.0, f64::from(z) + 0.5),
                            DEFAULT_MAX_AIR,
                        );
                        base.velocity.y = -0.08;
                        base.flags
                            .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
                        if id == 74 {
                            let mut boots = ItemStack::new("minecraft:leather_boots", 1);
                            boots.enchant("minecraft:frost_walker", 1);
                            assert!(
                                mob.set_equipment_stack(
                                    sunrise_items::equipment::FEET,
                                    Some(boots)
                                )
                            );
                        }
                        game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
                    }
                    let health = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                                  lp: &sunrise_gameplay::game::server_side::ServerTurn,
                                  id| {
                        let key = entity_key(lp, id).unwrap();
                        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                            .unwrap()
                            .health()
                    };
                    game.tick_mobs(lp).unwrap();
                    assert_eq!(health(game, lp, 71), 20.0, "hot floor is fire damage");
                    assert_eq!(
                        health(game, lp, 72),
                        0.0,
                        "the same hit kills a non-immune pig"
                    );
                    assert_eq!(
                        health(game, lp, 73),
                        10.0,
                        "no generic fallback for a missing type"
                    );
                    assert_eq!(health(game, lp, 74), 20.0, "Frost Walker stops hot floor");
                    assert_eq!(health(game, lp, 75), 10.0, "cats are immune to fall damage");
                    assert_eq!(
                        health(game, lp, 76),
                        0.0,
                        "fall damage kills the untagged pig"
                    );

                    let files = [(
                        "damage_type/test:stove_burn".into(),
                        vec![
                            br#"{"message_id":"stove_burn","scaling":"never","exhaustion":0.0}"#
                                .to_vec(),
                        ],
                    )];
                    game.health_resources = game
                        .health_resources
                        .with_packs(
                            &fixture_root(),
                            &sunrise_world::loot::PackOverlay::new(&files),
                            false,
                        )
                        .unwrap();
                    game.tick_mobs(lp).unwrap();
                    let dead_key = entity_key(lp, 73).unwrap();
                    let dead = lp.common.lv.bodies.mobs.get(dead_key).unwrap().clone();
                    let dead_ticks = lp.common.lv.store.base(dead_key).unwrap().tick_count;
                    let dead_synced = sunrise_sim::mobs::MobSyncedWork::lend(
                        lp.common.lv.store.base(dead_key).unwrap(),
                        lp.common.lv.store.cold(dead_key).unwrap(),
                        lp.common.lv.store.body(dead_key).unwrap(),
                    )
                    .unwrap();
                    assert_eq!(dead_synced.health(), 0.0);
                    assert_eq!(
                        game.mob_death_message(lp, &dead, dead_synced.read(), dead_ticks, None)
                            .component()["translate"],
                        "death.attack.stove_burn"
                    );
                });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn contact_hurt_uses_the_player_creative_and_frost_walker_bypass_tag() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_contact_tests::contact_hurt_uses_the_player_creative_and_frost_walker_bypass_tag",
        || {
            use sunrise_gameplay::game::native_entity_refs::tests::fixture_root;
            use sunrise_sim::motion::{MotionWorld, PlayerMotion};
            use sunrise_world::loot::PackOverlay;

            with_heated_game(|game| {
                game.with_turn(|game, lp2| {
                let registry = game.pack.assets.registry;
                lp2.common.lv
                    .world
                    .set(4, 63, 4, registry.default_state("minecraft:glass").unwrap())
                    .unwrap();
                let at = Vec3::new(4.5, 64.0, 4.5);
                let mut boots = ItemStack::new("minecraft:leather_boots", 1);
                boots.enchant("minecraft:frost_walker", 1);
                for (bypass, creative, wears_boots, health) in [
                    (false, false, true, 20.0),
                    (false, false, false, 0.0),
                    (true, true, true, 0.0),
                ] {
                    let mut files = vec![
                        (
                            "damage_type/test:stove_burn".into(),
                            vec![br#"{"message_id":"stove_burn","scaling":"never","exhaustion":0.0}"#.to_vec()],
                        ),
                        (
                            "tags/minecraft:damage_type/burn_from_stepping".into(),
                            vec![br#"{"values":["test:stove_burn"]}"#.to_vec()],
                        ),
                    ];
                    if bypass {
                        files.push((
                            "tags/minecraft:damage_type/bypasses_invulnerability".into(),
                            vec![br#"{"values":["test:stove_burn"]}"#.to_vec()],
                        ));
                    }
                    game.health_resources = game
                        .health_resources
                        .with_packs(&fixture_root(), &PackOverlay::new(&files), false)
                        .unwrap();
                    let mut items = world_items!(game).clone();
                    Arc::make_mut(&mut items.enchantments)
                        .bind_damage_catalog(&game.health_resources.damage);
                    game.server_items = Some(Arc::new(items));
                    let resources = game.motion;
                    let new_player = || {
                        let mut player = PlayerMotion::new(resources, at);
                        player.ground.on_ground = true;
                        player.invulnerable = creative;
                        player
                    };
                    lp2.common.pl.player.set_live(new_player());
                    // Equip or remove the boots and hit immediately, without a body tick.
                    lp2.common.pl.armor[3] = wears_boots.then(|| boots.clone());
                    game.hurt_player_by(lp2, "test:stove_burn", 40.0);
                    assert_eq!(
                        lp2.common.pl.player.as_ref().unwrap().health.health(),
                        health,
                        "direct hit, boots: {wears_boots}, bypass tag: {bypass}"
                    );
                    lp2.common.pl.player.set_live(new_player());
                    let (common, state) =
                        sunrise_gameplay_common::game::SideGame::common_and_state_mut(game);
                    let items = match (
                        &common.server_items,
                        sunrise_gameplay_common::game::Side::world_tables(state),
                    ) {
                        (Some(items), _) => &**items,
                        (None, Some(tables)) => &tables.items,
                        (None, None) => common.res.items(),
                    };
                    let level = common.native_lifecycle.epoch().and_then(|epoch| {
                        let key = lp2.common.lv.dim().key();
                        let id = mod_api::__private::dimension_id(key)?;
                        Some(mod_api::LevelRef::with_generation(
                            epoch,
                            key,
                            sunrise_gameplay_common::game::Side::levels_generation(state, id),
                        ))
                    });
                    let side = sunrise_gameplay_common::game_side!(lp2;
                        common,
                        sunrise_gameplay_common::game::native_surface::SideMeta::without_actor(sunrise_gameplay_common::game::Side::actor_uuid(state), level, false),
                        sunrise_gameplay_common::game::side_ops::tables::SideOps::side_level_features(state, common.level.enabled_features.as_arc()),
                        sunrise_gameplay_common::game::side_ops::tables::SideOps::side_game_tag_items(state, &common.res)
                    );
                    let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
                    let mut world = MotionWorld {
                        player: lp2.common.pl.player.as_mut().unwrap(),
                        scene: &mut lp2.common.lv.world,
                        assets: &common.pack.assets,
                        collision_binding: common.collision,
                        resources: common.motion,
                        game_time: common.level_data.game_time,
                        health_rules: common.level_data.health_rules,
                        health: &common.health_resources,
                        tag_items: Some(items),
                        damage_tags: &damage_tags,
                        loop_context: &common.loop_context,
                        side: &side,
                        damage_hooks: &common.damage_hooks,
                        block_registries: Some(&common.pack.block_registries),
                        entities: &[],
                    };
                    sunrise_sim::block_contact::in_level(
                        common.tick,
                        Some("minecraft:overworld"),
                        || {
                            world.apply_effects_from_blocks().unwrap();
                        },
                    );
                    assert_eq!(
                        world.player.health.health(),
                        health,
                        "step-on hit, boots: {wears_boots}, bypass tag: {bypass}"
                    );
                }
            })
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn contact_hurt_uses_the_orbs_level_fall_immunity_tag() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::item_contact_tests::contact_hurt_uses_the_orbs_level_fall_immunity_tag",
        || {
            use sunrise_items::items::EntityTypeTags;
            use sunrise_sim::{entities::ExperienceOrb, store::entity_store::FamilyBody};
            with_heated_game(|game| {
                game.with_turn(|game, lp| {
                    let block = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:terracotta")
                        .unwrap();
                    lp.common.lv.world.set(4, 63, 4, block).unwrap();
                    lp.lv.chunk_ticking.tickets.update(None);
                    for tagged in [false, true] {
                        let mut items = world_items!(game).clone();
                        let mut tags = items.entity_type_tags.ordered().clone();
                        let members = tags
                            .entry("minecraft:fall_damage_immune".into())
                            .or_default();
                        members.retain(|id| id != "minecraft:experience_orb");
                        if tagged {
                            members.push("minecraft:experience_orb".into());
                        }
                        items.set_entity_type_tags(EntityTypeTags::from_ordered(
                            tags,
                            items.entity_type_tags.ids().clone(),
                        ));
                        game.server_items = Some(Arc::new(items));
                        let id = 17 + u32::from(tagged);
                        let at = Vec3::new(4.5, 64.25, 4.5);
                        let orb = ExperienceOrb::new(at, 1);
                        let mut base = EntityBase::new(
                            mod_api::EntityId::new(id).unwrap(),
                            mod_api::__private::entity_types::EXPERIENCE_ORB,
                            [0, 0, 0, id as i32],
                            at,
                            DEFAULT_MAX_AIR,
                        );
                        base.velocity = Vec3::new(0.0, -0.5, 0.0);
                        let bounds = orb.bounds_at(at);
                        let key =
                            sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
                                game,
                                lp,
                                base,
                                ColdBase::new(),
                                bounds,
                                FamilyBody::for_kind(
                                    mod_api::__private::entity_types::EXPERIENCE_ORB,
                                ),
                                &[],
                                true,
                                |bodies, key| {
                                    bodies.orbs.insert(key, orb);
                                },
                            )
                            .unwrap();
                        sunrise_sim::block_contact::in_level(
                            game.tick,
                            Some("minecraft:overworld"),
                            || {
                                game.tick_mobs(lp).unwrap();
                            },
                        );
                        if tagged {
                            assert_eq!(lp.common.lv.bodies.orbs.iter().len(), 1);
                            assert_eq!(
                                lp.common.lv.store.base(key).unwrap().position().y.to_bits(),
                                64.0_f64.to_bits()
                            );
                            assert_eq!(lp.common.lv.bodies.orbs.get(key).unwrap().health, 5);
                        } else {
                            assert_eq!(lp.common.lv.bodies.orbs.iter().len(), 0);
                        }
                    }
                })
            });
        },
    );
}

use sunrise_gameplay_common::game::entity_common::EntityCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
