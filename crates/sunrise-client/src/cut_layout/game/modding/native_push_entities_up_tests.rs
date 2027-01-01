//! `LevelWriteHost::push_entities_up` (`Block.pushEntitiesUp`): a block part that turns a short
//! block into a full one in `random_tick` calls it right before `set_block`, and what stands on
//! the block (the player, a pig, a pig riding a boat) ends on top of the new block without
//! leaving its vehicle. Through a transaction, the push runs at the commit and not after an abort.
use mod_api::{
    BlockPart, BlockUpdateFlags, EntityEnteringSectionEvent, EntityRef, Flow, Hooks, HostSide,
    IsBonemealSuccessEvent, IsValidBonemealTargetEvent, LevelRandomHost, LevelSide, LevelWriteHost,
    PerformBonemealEvent, RandomTickEvent, Registrar,
};
use std::sync::{Arc, Mutex, mpsc::Receiver};
use sunrise_core::{
    geometry::Vec3,
    nbt::{Compound, Tag},
    position::BlockPos,
};
use sunrise_gameplay_common::game::{
    Dim, GameGameExt1, Hit, LevelDimension, boats_common::Boat, commands_common::Target,
    entity_sections::EntitySectionsGameExt1 as _,
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
};
use sunrise_items::items::ItemStack;
use sunrise_protocol::{
    buf::Reader,
    packets::play::{self, Clientbound, relative},
};
use sunrise_sim::{
    first_person_sim::Hand,
    lan::{Out, guest::InboxItem},
    motion::PlayerMotion,
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
        occupant::ServerOccupant,
    },
};
use sunrise_world::level::LevelEvent;

/// Soul sand's collision shape is 14/16 high, so a body stands at y 63.875 on one at y 63.
const SAND_TOP: f64 = 63.875;
/// Where a full block at y 63 puts what stood on it: a new entity section.
const FULL_TOP: f64 = 64.0;
const POS: [i32; 3] = [0, 63, 0];
/// `Relative.ALL`: the client adds what it gets to its place, look and motion.
const ALL: i32 = relative::X
    | relative::Y
    | relative::Z
    | relative::Y_ROT
    | relative::X_ROT
    | relative::DELTA_X
    | relative::DELTA_Y
    | relative::DELTA_Z
    | relative::ROTATE_DELTA;

/// A part whose random tick makes its block a full one, the way a farmland-like soil
/// does: it asks for the push first and writes the block after.
struct Grow {
    /// Writes the short block back in the same hook, before the queued push runs.
    back: bool,
}

impl Grow {
    fn grow(&self, level: &mut dyn LevelWriteHost, pos: [i32; 3]) {
        let old = level.block_state(pos).unwrap();
        let stone = level.block_state_id("minecraft:stone").unwrap();
        assert!(level.push_entities_up(pos, old, stone));
        assert!(level.set_block(pos, stone, BlockUpdateFlags::CLIENTS));
        if self.back {
            assert!(level.set_block(pos, old, BlockUpdateFlags::CLIENTS));
        }
    }
}

#[mod_api::sunrise_part]
impl BlockPart for Grow {
    fn random_tick(&self, level: &mut dyn LevelWriteHost, event: &mut RandomTickEvent) -> Flow {
        self.grow(level, [event.pos.x, event.pos.y, event.pos.z]);
        Flow::Continue
    }
    fn is_valid_bonemeal_target(
        &self,
        _: LevelSide<'_>,
        _: &mut IsValidBonemealTargetEvent,
    ) -> Option<bool> {
        Some(true)
    }
    fn is_bonemeal_success(&self, _: &mut dyn LevelRandomHost, event: &mut IsBonemealSuccessEvent) {
        event.success = true;
    }
    fn perform_bonemeal(&self, level: &mut dyn LevelWriteHost, event: &mut PerformBonemealEvent) {
        self.grow(level, [event.pos.x, event.pos.y, event.pos.z]);
    }
}

struct GrowMod;

#[mod_api::__subscriptions]
impl Hooks for GrowMod {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let sand = r.block_key("minecraft:soul_sand");
        r.block_part(sand, Grow { back: false });
        // Mud's collision shape is soul sand's, 14/16 high.
        let mud = r.block_key("minecraft:mud");
        r.block_part(mud, Grow { back: true });
    }
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)
        .and_then(|occupant| occupant.entity_key())
}

fn entity_y(lp: &sunrise_gameplay::game::server_side::ServerTurn, entity: EntityRef) -> f64 {
    let key = entity_key(lp, entity.id().get()).unwrap();
    lp.common.lv.store.base(key).unwrap().position().y
}

/// The y of guest `conn` on the server.
fn guest_y(game: &sunrise_gameplay::game::ServerGame<'_>, conn: u32) -> f64 {
    let key = game
        .server
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guest(conn)
        .unwrap()
        .player;
    game.server
        .players
        .get(key)
        .unwrap()
        .body_view()
        .body
        .position()[1]
}

/// Stands a new guest `conn` on the block at `POS`; returns what is sent to it.
fn guest_on_block(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    conn: u32,
) -> Receiver<Out> {
    guest_at(game, lp, conn, SAND_TOP)
}

/// [`guest_on_block`] with the guest's feet at height `y`.
fn guest_at(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    conn: u32,
    y: f64,
) -> Receiver<Out> {
    let rx =
        sunrise_gameplay::game::native_guest_turn_tests::add_fixture_guest_listening(game, conn);
    sunrise_gameplay::game::native_guest_turn_tests::give_admitted_guest_body(
        game,
        lp,
        conn,
        PlayerMotion::new(game.motion, Vec3::new(0.5, y, 0.5)),
        true,
    );
    let dimension = lp.common.lv.dim().id().to_owned();
    game.server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(conn, |guest| {
            guest.dimension = dimension;
            guest.loaded = true;
            guest.load_timeout = 0;
            guest.center = Some((0, 0));
            guest.sent_chunks.extend([(0, 0)]);
            guest.first_good = [0.5, y, 0.5];
        })
        .unwrap();
    rx
}

/// The position packets waiting in `rx`, in order.
fn positions(rx: &Receiver<Out>) -> Vec<play::PlayerPosition> {
    let bodies = rx.try_iter().flat_map(|out| match out {
        Out::Packet(body) => vec![body],
        Out::Packets(bodies) => bodies,
        Out::Disconnect(_) => panic!("unexpected disconnect"),
    });
    bodies
        .filter_map(|body| {
            let mut reader = Reader::new(&body);
            let id = reader.varint().unwrap();
            match Clientbound::decode(id, reader.rest()).unwrap() {
                Clientbound::PlayerPosition(p) => Some(p),
                _ => None,
            }
        })
        .collect()
}

/// Where `sent` leaves a client's player that stood at `at`.
fn client_at(sent: &[play::PlayerPosition], mut at: [f64; 3]) -> [f64; 3] {
    for p in sent {
        for (k, flag) in [relative::X, relative::Y, relative::Z]
            .into_iter()
            .enumerate()
        {
            at[k] = if p.relatives & flag != 0 {
                at[k] + p.position[k]
            } else {
                p.position[k]
            };
        }
    }
    at
}

fn client_y(rx: &Receiver<Out>, y: f64) -> f64 {
    client_at(&positions(rx), [0.5, y, 0.5])[1]
}

/// `ServerPlayer.teleportRelative(0, dy, 0)`: everything relative, nothing but the height changed.
fn assert_lift(p: &play::PlayerPosition, dy: f64) {
    assert_eq!(
        p.relatives, ALL,
        "a lift keeps the client's look and motion"
    );
    assert_eq!((p.position[0], p.position[2]), (0.0, 0.0), "{p:?}");
    assert_at(p.position[1], dy, "the lift's shift");
    assert_eq!((p.delta, p.yaw, p.pitch), ([0.0; 3], 0.0, 0.0), "{p:?}");
}

/// The guest `conn` accepts teleport `id` from `at`; the server takes it and corrects nothing.
fn accept(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    conn: u32,
    id: i32,
    at: [f64; 3],
    rx: &Receiver<Out>,
) {
    let [x, y, z] = at;
    let host = game.server.lan.as_mut().unwrap();
    let i = host.hub.guests.connection_index(conn).unwrap();
    assert_eq!(
        host.hub.guests[i].awaiting_teleport.map(|(id, _)| id),
        Some(id)
    );
    let ack = play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
        id,
        x,
        y,
        z,
        yaw: 0.0,
        pitch: 0.0,
    });
    host.hub
        .guests
        .update(i, |g| g.inbox.push_back(InboxItem::Packet(ack, None)));
    game.tick_lan_ingress(lp);
    let host = game.server.lan.as_ref().unwrap();
    assert_eq!(host.hub.guests[i].awaiting_teleport, None, "accepted");
    assert_at(guest_y(game, conn), y, "the player after the accept");
    assert_eq!(positions(rx), [], "no correction after the accept");
}

/// A body of `kind` at `at` that stays where it is put.
fn summon(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
    at: [f64; 3],
) -> EntityRef {
    let nbt: Compound = [
        ("NoGravity".into(), Tag::Byte(1)),
        ("NoAI".into(), Tag::Byte(1)),
        ("Silent".into(), Tag::Byte(1)),
    ]
    .into_iter()
    .collect();
    let level = game.level(lp, lp.common.lv.dim().id()).expect("level");
    game.level_summon(lp, level, kind, at, nbt)
        .expect("summon write")
        .unwrap_or_else(|| panic!("a {kind}"))
}

fn assert_at(y: f64, expected: f64, what: &str) {
    assert!(
        (y - expected).abs() < 1e-6,
        "{what} is at y {y}, not {expected}"
    );
}

/// Puts `block` at `POS`, runs its part's random tick as a guest's turn does, and returns with
/// the level's events still unprocessed: the push is queued, the writes are done.
fn random_tick_the_block(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    block: &str,
) {
    let sand = game.pack.assets.registry.default_state(block).unwrap();
    lp.common
        .lv
        .world
        .set(POS[0], POS[1], POS[2], sand)
        .unwrap();
    let mut handled = false;
    game.as_player(lp, 12, |game, lp| {
        game.with_level(lp, |_, level, ticks| {
            level.native_random_tick(
                ticks,
                LevelDimension::Overworld,
                BlockPos::new(POS[0], POS[1], POS[2]),
                sand,
                &mut handled,
            );
        });
    })
    .unwrap();
}

fn with_grow_mod(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    with_mods_and_grow(Vec::new(), test);
}

fn with_mods_and_grow(
    others: Vec<mod_api::ModEntry>,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    let mut entries = vec![mod_api::ModEntry::new("push-up", Box::new(GrowMod))];
    entries.extend(others);
    let mods: mod_api::Mods = entries.into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_guest_turn_tests::with_resident_guests(|game| {
            game.with_turn(|game, _| {
                game.options.dedicated = Some(Vec::new());
            });
            test(game);
        });
    });
}

/// The push the part queued: both states, at its position, once.
fn assert_one_push(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    old: sunrise_world::registry::BlockStateId,
    new: sunrise_world::registry::BlockStateId,
) {
    let pushes: Vec<_> = lp
        .common
        .lv
        .level_events
        .iter()
        .filter(|event| matches!(event, LevelEvent::PushEntitiesUp { .. }))
        .collect();
    assert_eq!(
        pushes,
        [&LevelEvent::PushEntitiesUp {
            pos: BlockPos::new(POS[0], POS[1], POS[2]),
            old,
            new,
        }]
    );
}

#[test]
#[ignore = "daily"]
fn a_block_that_grows_in_random_tick_lifts_the_player_and_a_pig_onto_itself() {
    with_grow_mod(|game| {
        game.with_turn(|game, lp| {
            let sand = game
                .pack
                .assets
                .registry
                .default_state("minecraft:soul_sand")
                .unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let pig = summon(game, lp, "minecraft:pig", [0.5, SAND_TOP, 0.5]);
            let rx = guest_on_block(game, lp, 14);
            random_tick_the_block(game, lp, "minecraft:soul_sand");

            // Queued before the write, run after it: the block is full and nobody has moved yet.
            assert_eq!(lp.common.lv.world.block(POS[0], POS[1], POS[2]), stone);
            assert_one_push(lp, sand, stone);
            assert_at(
                guest_y(game, 14),
                SAND_TOP,
                "the player before the events run",
            );
            assert_at(entity_y(lp, pig), SAND_TOP, "the pig before the events run");
            assert_at(
                client_y(&rx, SAND_TOP),
                SAND_TOP,
                "the client before the events run",
            );

            game.server_process_level_events(lp).unwrap();
            assert_at(guest_y(game, 14), FULL_TOP, "the player");
            assert_at(entity_y(lp, pig), FULL_TOP, "the pig");
            assert_at(client_y(&rx, SAND_TOP), FULL_TOP, "the client's player");
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_block_that_is_short_again_before_the_queued_push_runs_still_lifts() {
    with_grow_mod(|game| {
        game.with_turn(|game, lp| {
            let mud = game
                .pack
                .assets
                .registry
                .default_state("minecraft:mud")
                .unwrap();
            let pig = summon(game, lp, "minecraft:pig", [0.5, SAND_TOP, 0.5]);
            random_tick_the_block(game, lp, "minecraft:mud");
            assert_eq!(lp.common.lv.world.block(POS[0], POS[1], POS[2]), mud);

            game.server_process_level_events(lp).unwrap();
            assert_at(entity_y(lp, pig), FULL_TOP, "the pig");
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_pig_riding_a_boat_stays_in_the_boat_when_the_block_under_it_grows() {
    with_grow_mod(|game| {
        game.with_turn(|game, lp| {
            let boat = summon(game, lp, "minecraft:oak_boat", [0.5, SAND_TOP, 0.5]);
            let pig = summon(game, lp, "minecraft:pig", [0.5, SAND_TOP + 0.5, 0.5]);
            game.entity_start_riding(lp, pig, boat, true).unwrap();
            let seat = |lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                lp.common
                    .lv
                    .store
                    .riding()
                    .vehicle_of(ServerOccupant::Entity(
                        entity_key(lp, pig.id().get()).unwrap(),
                    ))
            };
            let boat_occupant = Some(ServerOccupant::Entity(
                entity_key(lp, boat.id().get()).unwrap(),
            ));
            assert_eq!(seat(lp), boat_occupant);

            random_tick_the_block(game, lp, "minecraft:soul_sand");
            game.server_process_level_events(lp).unwrap();

            // The boat stood in the added part and is on the full block; the pig never left it
            // (a rider isn't lifted on its own, it follows its vehicle's tick).
            assert_at(entity_y(lp, boat), FULL_TOP, "the boat");
            assert_eq!(seat(lp), boat_occupant, "the pig is still in the boat");
            assert!(
                entity_y(lp, pig) >= entity_y(lp, boat),
                "the pig sits on the boat"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_transaction_pushes_entities_up_at_the_commit_and_not_after_an_abort() {
    use sunrise_gameplay::game::journal_level_write::JournalLevelWrite;
    use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            game.native_lifecycle
                .begin_open(Some(mod_api::Authority::IntegratedServer));
            game.options.dedicated = Some(Vec::new());
            game.native_level_opened(lp, Dim::Overworld);
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
            lp.lv.streaming.forced.insert((0, 0));
            game.native_joins_skip(lp);
            let level = game.level(lp, "minecraft:overworld").unwrap();
            let sand = game
                .pack
                .assets
                .registry
                .default_state("minecraft:soul_sand")
                .unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();

            // The last pass writes the short block back before the commit.
            for (commit, back) in [(false, false), (true, false), (true, true)] {
                let pig = summon(game, lp, "minecraft:pig", [0.5, SAND_TOP, 0.5]);
                lp.common
                    .lv
                    .world
                    .set(POS[0], POS[1], POS[2], sand)
                    .unwrap();
                let from = entity_y(lp, pig);
                game.storage_scope(lp, |game, lp, _| {
                    {
                        let mut host = JournalLevelWrite::new(lp, game, level).unwrap();
                        let host: &mut dyn LevelWriteHost = &mut host;
                        let old = host.block_state(POS).unwrap();
                        let full = host.block_state_id("minecraft:stone").unwrap();
                        assert!(host.push_entities_up(POS, old, full));
                        let flags = BlockUpdateFlags::CLIENTS | BlockUpdateFlags::KNOWN_SHAPE;
                        assert!(host.set_block(POS, full, flags));
                        if back {
                            assert!(host.set_block(POS, old, flags));
                        }
                    }
                    // The writes are staged in the level; the push waits for the root commit.
                    let held = if back { sand } else { stone };
                    assert_eq!(lp.common.lv.world.block(POS[0], POS[1], POS[2]), held);
                    assert_at(entity_y(lp, pig), from, "the pig inside the transaction");
                    ((), commit)
                });
                if commit {
                    let held = if back { sand } else { stone };
                    assert_eq!(lp.common.lv.world.block(POS[0], POS[1], POS[2]), held);
                    assert_at(entity_y(lp, pig), FULL_TOP, "the pig after the commit");
                } else {
                    assert_eq!(lp.common.lv.world.block(POS[0], POS[1], POS[2]), sand);
                    assert_at(entity_y(lp, pig), SAND_TOP, "the pig after the abort");
                }
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_guest_that_bone_meals_the_block_under_itself_is_lifted_keeping_its_motion() {
    // The second height is under a hundredth of a block short of the new top.
    for start in [SAND_TOP, FULL_TOP - 0.005] {
        with_grow_mod(|game| {
            game.with_turn(|game, lp| {
                let sand = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:soul_sand")
                    .unwrap();
                lp.common
                    .lv
                    .world
                    .set(POS[0], POS[1], POS[2], sand)
                    .unwrap();
                let rx = guest_at(game, lp, 14, start);
                let key = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(14)
                    .unwrap()
                    .player;
                game.server.players.get_mut(key).unwrap().common.inventory[0] =
                    Some(ItemStack::new("minecraft:bone_meal", 1));
                positions(&rx);
                let gi = game
                    .server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .connection_index(14)
                    .unwrap();
                let hit = Hit {
                    pos: POS,
                    face: [0, 1, 0],
                    point: [0.5, SAND_TOP, 0.5],
                    inside: false,
                };
                let used = game.guest_use_item_on(lp, 14, gi, hit, Hand::Main, None);
                assert_eq!(used, Ok(true), "the bone meal is used");

                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                assert_eq!(lp.common.lv.world.block(POS[0], POS[1], POS[2]), stone);
                assert_at(guest_y(game, 14), FULL_TOP, "the player");
                let sent = positions(&rx);
                assert_eq!(sent.len(), 1, "one lift, no correction: {sent:?}");
                assert_lift(&sent[0], FULL_TOP - start);
                accept(game, lp, 14, sent[0].teleport, [0.5, FULL_TOP, 0.5], &rx);
            });
        });
    }
}

/// Where the listener below sends the first guest lifted.
const AWAY: [f64; 3] = [5.5, 70.0, 5.5];

/// When guest 15 enters a section, teleports guest 14 away.
#[derive(Default)]
struct SendAway(Mutex<Option<EntityRef>>);

#[mod_api::__subscriptions]
impl Hooks for SendAway {
    fn entity_entering_section(&self, host: HostSide<'_>, event: &mut EntityEnteringSectionEvent) {
        let HostSide::Server(host) = host else {
            return;
        };
        let mut first = self.0.lock().unwrap();
        match event.entity.id().get() {
            14 => *first = Some(event.entity),
            15 => {
                if let Some(first) = first.take() {
                    assert!(first.teleport_to(host, AWAY, None));
                }
            }
            _ => {}
        }
    }
}

#[test]
#[ignore = "daily"]
fn a_teleport_from_a_listener_during_a_later_lift_is_not_undone() {
    // With the first lifted guest resting, then with the push run inside its own turn.
    for own_turn in [false, true] {
        let others = vec![mod_api::ModEntry::new(
            "send-away",
            Box::new(SendAway::default()),
        )];
        with_mods_and_grow(others, |game| {
            game.with_turn(|game, lp| {
                let sand = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:soul_sand")
                    .unwrap();
                lp.common
                    .lv
                    .world
                    .set(POS[0], POS[1], POS[2], sand)
                    .unwrap();
                let first = guest_on_block(game, lp, 14);
                let second = guest_on_block(game, lp, 15);
                for id in [14, 15] {
                    game.entity_section_moved_id(lp, id);
                }
                random_tick_the_block(game, lp, "minecraft:soul_sand");
                positions(&first);
                positions(&second);

                if own_turn {
                    game.as_player(lp, 14, |game, lp| {
                        game.server_process_level_events(lp).unwrap();
                    })
                    .unwrap();
                } else {
                    game.server_process_level_events(lp).unwrap();
                }

                assert_at(guest_y(game, 14), AWAY[1], "the teleported player");
                assert_at(guest_y(game, 15), FULL_TOP, "the other player");
                let sent = positions(&first);
                assert_eq!(sent.len(), 2, "the lift, then the teleport: {sent:?}");
                assert_lift(&sent[0], FULL_TOP - SAND_TOP);
                assert_eq!(client_at(&sent, [0.5, SAND_TOP, 0.5]), AWAY, "{sent:?}");
                let lift = positions(&second);
                assert_eq!(lift.len(), 1, "{lift:?}");
                assert_lift(&lift[0], FULL_TOP - SAND_TOP);
                accept(game, lp, 14, sent[1].teleport, AWAY, &first);
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn a_refused_push_keeps_the_teleport_a_listener_queued_for_the_acting_guest() {
    let others = vec![mod_api::ModEntry::new(
        "send-away",
        Box::new(SendAway::default()),
    )];
    with_mods_and_grow(others, |game| {
        game.with_turn(|game, lp| {
            let registry = game.pack.assets.registry;
            let sand = registry.default_state("minecraft:soul_sand").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            lp.common
                .lv
                .world
                .set(POS[0], POS[1], POS[2], sand)
                .unwrap();
            let first = guest_on_block(game, lp, 14);
            let second = guest_on_block(game, lp, 15);
            for id in [14, 15] {
                game.entity_section_moved_id(lp, id);
            }
            positions(&first);
            positions(&second);

            // A teleport already waits for the acting guest's turn's end; the listener replaces it, then the push is refused.
            game.as_player(lp, 14, |game, lp| {
                lp.common
                    .pl
                    .player
                    .as_mut()
                    .unwrap()
                    .queue_teleport([false; 3]);
                let done =
                    sunrise_gameplay::game::native_guest_turn_tests::push_entities_up_refused(
                        game, lp, POS, sand, stone,
                    );
                assert!(!done, "the write refuses");
            })
            .unwrap();

            assert_at(guest_y(game, 14), AWAY[1], "the teleported player");
            assert_at(guest_y(game, 15), SAND_TOP, "the other player, put back");
            let sent = positions(&first);
            assert_eq!(sent.len(), 2, "the lift, then the teleport: {sent:?}");
            assert_lift(&sent[0], FULL_TOP - SAND_TOP);
            assert_eq!(client_at(&sent, [0.5, SAND_TOP, 0.5]), AWAY, "{sent:?}");
            let back = positions(&second);
            assert_eq!(back.len(), 2, "the lift, then the way back: {back:?}");
            assert_eq!(client_at(&back, [0.5, SAND_TOP, 0.5]), [0.5, SAND_TOP, 0.5]);
            accept(game, lp, 14, sent[1].teleport, AWAY, &first);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_player_riding_a_boat_keeps_its_seat_when_the_block_under_it_grows() {
    with_grow_mod(|game| {
        game.with_turn(|game, lp| {
            let rx = guest_on_block(game, lp, 14);
            game.server.next_entity += 1;
            let wire = game.server.next_entity;
            let at = Vec3::new(0.5, SAND_TOP, 0.5);
            let hull = Boat::new("oak".into(), at, 0.0);
            let base = EntityBase::new(
                mod_api::EntityId::new(wire).unwrap(),
                hull.kind(),
                [0, 0, 0, wire as i32],
                at,
                DEFAULT_MAX_AIR,
            );
            game.admit_new_boat(lp, base, ColdBase::new(), hull);
            let boat = game.entity(lp, wire).unwrap();
            let boarded =
                game.try_start_riding_target(lp, Target::Guest(14), Target::Boat(wire), true);
            assert_eq!(boarded, Ok(()));
            assert_eq!(game.seated_passengers(lp, wire), [(0, 14, true)]);
            let seat = guest_y(game, 14);
            positions(&rx);

            random_tick_the_block(game, lp, "minecraft:soul_sand");
            game.server_process_level_events(lp).unwrap();
            assert_at(entity_y(lp, boat), FULL_TOP, "the boat");
            assert_eq!(game.seated_passengers(lp, wire), [(0, 14, true)]);
            let sent = positions(&rx);
            assert_eq!(sent.len(), 1, "{sent:?}");
            assert_eq!(sent[0].relatives, ALL);

            // The ordered tick seats the rider at the end of its ride tick.
            game.tick_entities_walk(lp, true).unwrap();
            assert_at(
                guest_y(game, 14),
                seat + (FULL_TOP - SAND_TOP),
                "the player's seat on the lifted boat",
            );
        });
    });
}
