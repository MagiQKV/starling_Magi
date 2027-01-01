//! A hoglin that retaliates keeps attacking its own attacker when a
//! neighbouring hoglin is hit in the same tick: `HoglinAi.broadcastAttackTarget`
//! gives each visible adult hoglin the nearer of its current target and the
//! new one (`setAttackTargetIfCloserThanCurrent`)
//! (tools/test_hoglin_repeat_attack_parity.py measures the same on vanilla 26.3).
use crate::game::load_resources;
use crate::settings::Settings;
use mod_api::EntityId;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::Options;
#[cfg(test)]
use sunrise_gameplay_common::game::commands_common::Target;
#[cfg(test)]
use sunrise_gameplay_common::game::commands_common::entity_key_of;
#[cfg(test)]
use sunrise_gameplay_common::game::execution_role;
use sunrise_gameplay_common::game::resource_load::Progress;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::Mob;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;

const NEAR_HOGLIN: &str = "00006093-0000-0000-0000-000000000003";
const NEAR_PIG: &str = "00006093-0000-0000-0000-00000000000d";
const HOGLIN: &str = "00006093-0000-0000-0000-000000000001";
const PIG: &str = "00006093-0000-0000-0000-00000000000b";

fn mob(lp: &ServerTurn, id: u32) -> &Mob {
    let key = entity_key_of(&lp.common.lv.store, id).unwrap();
    lp.common.lv.bodies.mobs.get(key).unwrap()
}

fn synced_health(lp: &ServerTurn, id: u32) -> f32 {
    let key = entity_key_of(&lp.common.lv.store, id).unwrap();
    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
        .unwrap()
        .health()
}

fn base_of(lp: &ServerTurn, id: u32) -> EntityBase {
    let key = entity_key_of(&lp.common.lv.store, id).unwrap();
    *lp.common.lv.store.base(key).unwrap()
}

fn mob_mut(lp: &mut ServerTurn, id: u32) -> &mut Mob {
    let key = entity_key_of(&lp.common.lv.store, id).unwrap();
    lp.common.lv.bodies.mobs.get_mut(key).unwrap()
}

/// The guest on LAN that mob `id` is bound to, from its selected incarnation.
fn selected_conn(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &ServerTurn,
    id: u32,
) -> Option<u32> {
    let key = entity_key_of(&lp.common.lv.store, id)?;
    let hub = &game.server.lan.as_ref()?.hub;
    let incarnation = lp.common.lv.bodies.living(key)?.selected?;
    hub.guests
        .by_incarnation(incarnation)
        .map(|guest| guest.conn)
}

fn select_guest(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    id: u32,
    conn: u32,
) {
    let key = entity_key_of(&lp.common.lv.store, id).unwrap();
    let incarnation = game.server.lan.as_ref().unwrap().hub.conn_incarnation(conn);
    lp.common.lv.bodies.ensure_living_mut(key).selected = incarnation;
}

fn entity_ref(epoch: mod_api::WorldEpoch, id: u32) -> mod_api::EntityRef {
    mod_api::EntityRef::new(
        epoch,
        EntityId::new(id).unwrap(),
        mod_api::Incarnation::ENTITY,
    )
}

fn push_guest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    mut guest: sunrise_sim::lan::guest::Guest,
    at: [f64; 3],
) {
    let server = &mut game.server;
    guest.player = sunrise_sim::lan::PlayerSlab::allocate(
        &mut server.players,
        sunrise_sim::lan::ActorIdentity {
            conn: guest.conn,
            uuid: guest.uuid,
            entity_id: guest.entity_id,
            fake: guest.is_fake(),
            name: guest.name.as_str().into(),
        },
    )
    .unwrap();
    server
        .players
        .get_mut(guest.player)
        .unwrap()
        .body_parts()
        .seed(at);
    server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .push(guest, &mut server.players);
}

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = sunrise_gameplay::game::ServerGame::new(
        res,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {game.build_registries();
    game.native_lifecycle
        .begin_open(Some(mod_api::Authority::IntegratedServer));
    game.set_allow_commands(true);
    for cx in 0..2 {
        lp.common.lv
            .world
            .chunks
            .insert((cx, 0), Arc::new(Chunk::empty(cx, 0)));
        lp.common.lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(cx, 0))
            .unwrap();
    }
    for cx in 0..2 {
        lp.common.load_ticking_neighbourhood(cx, 0);
    }
    for command in [
        "difficulty normal",
        "forceload add 0 0 31 15",
        "fill 0 99 0 31 99 15 warped_nylium",
        "tick freeze",
    ] {
        assert!(game.run_command(lp, command), "{command}");
    }
    // Two glass pens 16 blocks apart, each with a hoglin and a sturdy NoAI pig.
    for (x0, n) in [(0, 3), (16, 1)] {
        assert!(game.run_command(lp, &format!("fill {} 100 4 {} 102 12 glass", x0 + 4, x0 + 10)));
        assert!(game.run_command(lp, &format!("fill {} 100 5 {} 102 11 air", x0 + 5, x0 + 9)));
        assert!(game.run_command(lp, &format!(
            "summon hoglin {}.5 100 8.5 {{PersistenceRequired:1b,IsImmuneToZombification:1b,Health:40f,UUID:[I;24723,0,0,{n}]}}",
            x0 + 6
        )));
        assert!(game.run_command(lp, &format!(
            "summon pig {}.5 100 8.5 {{NoAI:1b,PersistenceRequired:1b,Silent:1b,attributes:[{{id:\"minecraft:max_health\",base:100d}}],Health:100f,UUID:[I;24723,0,0,{}]}}",
            x0 + 7,
            10 + n
        )));
    }});
    game
}

fn health(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    uuid: &str,
) -> f32 {
    let target = game
        .target_with_uuid(lp, sunrise_sim::save::uuid_from_text(uuid).unwrap())
        .expect("the entity is in the level");
    match target {
        Target::Mob(id) => synced_health(lp, id),
        other => panic!("{other:?} is not a mob"),
    }
}

fn step(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ticks: u32,
) {
    for _ in 0..ticks {
        assert!(game.run_command(lp, "tick step 1"));
        game.tick_server(lp, false).unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn a_hoglin_keeps_attacking_its_attacker_beside_another_hit_hoglin() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        step(game, lp, 40);
        // The neighbour's hoglin first, then this one, in the same tick.
        assert!(game.run_command(
            lp,
            &format!("damage {NEAR_HOGLIN} 1 minecraft:mob_attack by {NEAR_PIG}")
        ));
        assert!(game.run_command(
            lp,
            &format!("damage {HOGLIN} 1 minecraft:mob_attack by {PIG}")
        ));
        step(game, lp, 5);
        let after_first = health(game, lp, PIG);
        assert!(
            after_first < 100.0,
            "the first retaliation hits ({after_first})"
        );
        let near_first = health(game, lp, NEAR_PIG);
        assert!(
            near_first < 100.0,
            "the neighbour retaliates ({near_first})"
        );
        // MeleeAttack's 40-tick cooldown: two more hits are due within 90 ticks.
        step(game, lp, 90);
        let near_later = health(game, lp, NEAR_PIG);
        assert!(
            near_later < near_first,
            "the neighbour hits again ({near_later})"
        );
        let later = health(game, lp, PIG);
        assert!(
            later < after_first,
            "this hoglin hits its attacker again ({later})"
        );
    });
}

fn hurt_time(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    uuid: &str,
) -> i32 {
    let id = mob_id(game, lp, uuid);
    mob(lp, id).hurt_time
}

/// Vanilla 26.3's hit pen: the hoglin enters the fight activity at the end of
/// the tick after the hit (`HoglinAi.updateActivity` follows the brain), hits
/// in the next one, and again 41 ticks later. The pig ticks after the hoglin,
/// so it reads `HurtTime` 9 on the tick of each hit.
#[test]
#[ignore = "daily"]
fn a_hoglin_hits_from_its_second_fighting_tick_every_41_ticks() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        step(game, lp, 40);
        assert!(game.run_command(
            lp,
            &format!("damage {HOGLIN} 1 minecraft:mob_attack by {PIG}")
        ));
        let mut hits = Vec::new();
        for tick in 1..=90 {
            step(game, lp, 1);
            if hurt_time(game, lp, PIG) == 9 {
                hits.push(tick);
            }
        }
        assert_eq!(hits, [2, 43, 84]);
    });
}

#[test]
#[ignore = "daily"]
fn deferred_stronger_hits_do_not_count_hurt_timers_down_twice() {
    use sunrise_sim::mobs::Damage;
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        let first = mob_id(game, lp, NEAR_HOGLIN);
        let second = mob_id(game, lp, HOGLIN);
        let target = mob_id(game, lp, PIG);
        for id in [first, second, target] {
            let key = sunrise_gameplay_common::game::resident_memory::resolve_entity_key(
                &lp.common.lv.store,
                id,
            )
            .unwrap();
            lp.common.lv.bodies.mark_ticked(key, lp.lv.tick_pass);
        }
        game.creatures.deferred_hits = true;
        assert!(game.mob_hits_mob(lp, target, 4.0, Damage::mob(first, [0.0; 3])));
        assert!(game.mob_hits_mob(lp, target, 6.0, Damage::mob(second, [0.0; 3])));
        let victim = mob(lp, target);
        assert_eq!((victim.hurt_time, victim.invulnerable), (9, 19));
        assert_eq!(synced_health(lp, target), 94.0);

        // A stronger hit on the following tick also leaves the already-counted
        // timers alone rather than decrementing them again.
        let victim = mob_mut(lp, target);
        victim.hurt_time = 8;
        victim.invulnerable = 18;
        assert!(game.mob_hits_mob(lp, target, 8.0, Damage::mob(first, [0.0; 3])));
        let victim = mob(lp, target);
        assert_eq!((victim.hurt_time, victim.invulnerable), (8, 18));
        assert_eq!(synced_health(lp, target), 92.0);
    });
}

/// Added controls (after the frozen baseline above).
fn mob_id(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    uuid: &str,
) -> u32 {
    match game.target_with_uuid(lp, sunrise_sim::save::uuid_from_text(uuid).unwrap()) {
        Some(Target::Mob(id)) => id,
        other => panic!("{other:?}"),
    }
}

/// `setAttackTargetIfCloserThanCurrent` on the receiver: pacified ignores
/// the broadcast; a nearer current target stays; a nearer (or equally near)
/// incoming one replaces a farther one; none current takes the new one.
#[test]
#[ignore = "daily"]
fn a_broadcast_target_replaces_only_a_farther_one() {
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::mobs::{Who, piglin::receive_attack_target};
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        let receiver = mob_id(game, lp, HOGLIN);
        let (near, far) = (mob_id(game, lp, PIG), mob_id(game, lp, NEAR_PIG));
        let place = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                     lp: &sunrise_gameplay::game::server_side::ServerTurn,
                     id: u32| {
            let key = entity_key_of(&lp.common.lv.store, id).unwrap();
            lp.common.lv.store.base(key).unwrap().position()
        };
        let (near_at, far_at) = (place(game, lp, near), place(game, lp, far));
        let position = |who: Who, _current| match who {
            Who::Mob(id) if id == near => Some(near_at),
            Who::Mob(id) if id == far => Some(far_at),
            _ => None::<Vec3>,
        };
        let base = base_of(lp, receiver);
        let m = mob_mut(lp, receiver);
        // No current target: the broadcast's is taken.
        m.ai.target = None;
        let proposal = receive_attack_target(m, &base, Who::Mob(far), position);
        assert_eq!(proposal, Some(Who::Mob(far)), "no current target");
        assert_eq!(
            m.ai.target, None,
            "selection leaves committing to the event hook"
        );
        // Pacified: nothing changes.
        m.ai.target = None;
        m.extra.ints[0] = 200;
        assert_eq!(
            receive_attack_target(m, &base, Who::Mob(near), position),
            None,
            "pacified"
        );
        m.extra.ints[0] = 0;
        // A nearer current target stays.
        m.ai.target = Some(Who::Mob(near));
        assert_eq!(
            receive_attack_target(m, &base, Who::Mob(far), position),
            None,
            "nearer current"
        );
        // A nearer incoming target replaces a farther current one.
        m.ai.target = Some(Who::Mob(far));
        assert_eq!(
            receive_attack_target(m, &base, Who::Mob(near), position),
            Some(Who::Mob(near)),
            "nearer incoming"
        );
        // A tie takes the incoming one (`getTargetNearestMe`: current only if strictly nearer).
        m.ai.target = Some(Who::Mob(far));
        assert_eq!(
            receive_attack_target(m, &base, Who::Mob(near), |_, _| Some(near_at)),
            Some(Who::Mob(near)),
            "tie"
        );
    });
}

/// The broadcast's receivers are the sensed visible adult hoglins
/// (`NEAREST_VISIBLE_ADULT_HOGLINS`): not a baby, not one behind stone.
#[test]
#[ignore = "daily"]
fn the_sensed_receivers_are_visible_adult_hoglins() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // Inside this hoglin's pen: an adult and a baby. Beyond a stone wall: an adult.
    game.with_turn(|game, lp| {assert!(game.run_command(
        lp, "summon hoglin 24.5 100 10.5 {PersistenceRequired:1b,IsImmuneToZombification:1b,NoAI:1b,UUID:[I;24723,0,0,6]}"
    ));
    assert!(game.run_command(
        lp, "summon hoglin 24.5 100 6.5 {PersistenceRequired:1b,IsImmuneToZombification:1b,Age:-24000,UUID:[I;24723,0,0,4]}"
    ));
    assert!(game.run_command(lp, "fill 27 100 0 27 104 15 stone"));
    assert!(game.run_command(
        lp, "summon hoglin 29.5 100 8.5 {PersistenceRequired:1b,IsImmuneToZombification:1b,NoAI:1b,UUID:[I;24723,0,0,5]}"
    ));
    step(game, lp, 40);
    let receiver = mob_id(game, lp, HOGLIN);
    let near = mob_id(game, lp, "00006093-0000-0000-0000-000000000006");
    let baby = mob_id(game, lp, "00006093-0000-0000-0000-000000000004");
    let walled = mob_id(game, lp, "00006093-0000-0000-0000-000000000005");
    let adults = &mob(lp, receiver).extra.piglin.adults;
    assert!(
        adults.contains(&near),
        "the visible adult neighbour: {adults:?}"
    );
    assert!(!adults.contains(&baby), "not a baby: {adults:?}");
    assert!(
        !adults.contains(&walled),
        "not one behind stone: {adults:?}"
    );});
}

#[derive(Default)]
struct BroadcastTargetListener {
    state: Arc<
        std::sync::Mutex<(
            usize,
            Option<mod_api::LivingRef>,
            Option<mod_api::LivingRef>,
        )>,
    >,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for BroadcastTargetListener {
    fn living_change_target(
        &self,
        _host: &dyn mod_api::Host,
        event: &mut mod_api::LivingChangeTargetEvent<'_>,
    ) -> mod_api::Flow {
        assert!(event.is_brain, "hoglin targets use the brain event");
        let mut state = self.state.lock().unwrap();
        state.0 += 1;
        state.2 = event.original_target;
        if let Some(redirect) = state.1 {
            *event.new_target = Some(redirect);
            mod_api::Flow::Continue
        } else {
            mod_api::Flow::Cancel
        }
    }
}

#[test]
#[ignore = "daily"]
fn hoglin_broadcast_obeys_target_cancellation_and_redirection() {
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    use sunrise_sim::mobs::{Mob, MobEvent, Who};

    let state = Arc::new(std::sync::Mutex::new((0, None, None)));
    let mods = vec![mod_api::ModEntry::new(
        "hoglin_target_listener",
        Box::new(BroadcastTargetListener {
            state: state.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:hoglin")
                    .unwrap()
                    .clone();
                for (id, x) in [(9001, 0.0), (9002, 4.0), (9003, 2.0)] {
                    let spawned = Mob::new(kind.clone(), 0.0);
                    let base = EntityBase::new(
                        EntityId::new(id).unwrap(),
                        spawned.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::new(x, 64.0, 0.0),
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), spawned);
                }
                let broadcast = || {
                    vec![MobEvent::HoglinAttackTarget {
                        mob: 9001,
                        target: Who::Mob(9002),
                        player: None,
                    }]
                };
                game.handle_mob_events(lp, broadcast()).unwrap();
                assert_eq!(state.lock().unwrap().0, 1);
                assert_eq!(
                    mob(lp, 9001).ai.target,
                    None,
                    "cancellation preserves target"
                );

                let epoch = game.native_lifecycle.epoch().unwrap();
                state.lock().unwrap().1 = Some(mod_api::LivingRef::new(entity_ref(epoch, 9003)));
                game.handle_mob_events(lp, broadcast()).unwrap();
                assert_eq!(state.lock().unwrap().0, 2);
                assert_eq!(
                    mob(lp, 9001).ai.target,
                    Some(Who::Mob(9003)),
                    "listener redirect is committed"
                );

                // A nearer current target and a pacified receiver reject the proposal
                // before listener dispatch, preserving vanilla's broadcast selection.
                game.handle_mob_events(lp, broadcast()).unwrap();
                assert_eq!(state.lock().unwrap().0, 2);
                mob_mut(lp, 9001).ai.target = None;
                mob_mut(lp, 9001).extra.ints[0] = 200;
                game.handle_mob_events(lp, broadcast()).unwrap();
                assert_eq!(state.lock().unwrap().0, 2);
                assert_eq!(mob(lp, 9001).ai.target, None);

                use {
                    sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan,
                    sunrise_gameplay_common::game::server_side::native_item_places::tests::guest,
                };
                open_to_lan(game, lp);
                for conn in [12, 13] {
                    let mut placed = guest(conn);
                    placed.loaded = true;
                    push_guest(
                        game,
                        placed,
                        [if conn == 12 { 4.0 } else { 2.0 }, 64.0, 0.0],
                    );
                }
                let attacker_id = game.guest_identity(12).unwrap().1;
                let attacker = mod_api::LivingRef::new(entity_ref(epoch, attacker_id));
                mob_mut(lp, 9001).extra.ints[0] = 0;
                select_guest(game, lp, 9001, 13);
                let broadcast_player = || {
                    vec![MobEvent::HoglinAttackTarget {
                        mob: 9001,
                        target: Who::Player,
                        player: Some(12),
                    }]
                };
                state.lock().unwrap().1 = None;
                game.handle_mob_events(lp, broadcast_player()).unwrap();
                assert_eq!(state.lock().unwrap().2, Some(attacker));
                assert_eq!(mob(lp, 9001).ai.target, None);
                assert_eq!(selected_conn(game, lp, 9001), Some(13));
                state.lock().unwrap().1 = Some(attacker);
                game.handle_mob_events(lp, broadcast_player()).unwrap();
                assert_eq!(state.lock().unwrap().2, Some(attacker));
                assert_eq!(mob(lp, 9001).ai.target, Some(Who::Player));
                assert_eq!(selected_conn(game, lp, 9001), Some(12));
                // Concrete players must be compared, not the shared Who::Player tag.
                let nearer_mob = mod_api::LivingRef::new(entity_ref(epoch, 9003));
                state.lock().unwrap().1 = Some(nearer_mob);
                let before = state.lock().unwrap().0;
                game.handle_mob_events(
                    lp,
                    vec![MobEvent::HoglinAttackTarget {
                        mob: 9001,
                        target: Who::Mob(9003),
                        player: None,
                    }],
                )
                .unwrap();
                assert_eq!(state.lock().unwrap().0, before + 1);
                assert_eq!(
                    mob(lp, 9001).ai.target,
                    Some(Who::Mob(9003)),
                    "player at four loses to mob at two"
                );
                mob_mut(lp, 9001).ai.target = Some(Who::Mob(9002));
                let nearer_player =
                    mod_api::LivingRef::new(entity_ref(epoch, game.guest_identity(13).unwrap().1));
                state.lock().unwrap().1 = Some(nearer_player);
                let broadcast_nearer_player = || {
                    vec![MobEvent::HoglinAttackTarget {
                        mob: 9001,
                        target: Who::Player,
                        player: Some(13),
                    }]
                };
                game.handle_mob_events(lp, broadcast_nearer_player())
                    .unwrap();
                assert_eq!(state.lock().unwrap().0, before + 2);
                assert_eq!(mob(lp, 9001).ai.target, Some(Who::Player));
                assert_eq!(selected_conn(game, lp, 9001), Some(13));
                select_guest(game, lp, 9001, 12);
                game.handle_mob_events(lp, broadcast_nearer_player())
                    .unwrap();
                assert_eq!(state.lock().unwrap().0, before + 3);
                assert_eq!(selected_conn(game, lp, 9001), Some(13));
            });
        });
    });
}

/// The broadcast as the flush applies it (`MobEvent::HoglinAttackTarget`).
fn broadcast(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    mob: u32,
    from: u32,
    target: sunrise_sim::mobs::Who,
) {
    let player = selected_conn(game, lp, from);
    let event = sunrise_sim::mobs::MobEvent::HoglinAttackTarget {
        mob,
        target,
        player,
    };
    game.handle_mob_events(lp, vec![event]).unwrap();
}

fn target_of(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::mobs::Who> {
    mob(lp, id).ai.target
}

fn set_target(
    _game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    target: Option<sunrise_sim::mobs::Who>,
) {
    mob_mut(lp, id).ai.target = target;
}

fn place_player(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    x: f64,
    z: f64,
) {
    if let Some(player) = lp.common.pl.player.as_mut() {
        player.position = Vec3::new(x, 100.0, z);
    } else {
        game.server.next_entity += 1;
        let id = game.server.next_entity;
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(x, 100.0, z)));
        super::native_entity_refs::tests::bind_local_player(game, lp, id, 1);
    }
}

/// A player on either side is placed and compared like a mob
/// (`getTargetNearestMe` compares positions, whoever the targets are).
#[test]
#[ignore = "daily"]
fn a_broadcast_player_is_compared_by_distance() {
    use sunrise_sim::mobs::Who;
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        let receiver = mob_id(game, lp, HOGLIN);
        let from = mob_id(game, lp, NEAR_HOGLIN);
        // The receiver at x 22.5, its pig at 23.5, the other pen's pig at 7.5.
        let (pig, other_pig) = (mob_id(game, lp, PIG), mob_id(game, lp, NEAR_PIG));
        // The player 2 blocks away beats the pig 15 blocks away.
        place_player(game, lp, 22.5, 10.5);
        set_target(game, lp, receiver, Some(Who::Mob(other_pig)));
        broadcast(game, lp, receiver, from, Who::Player);
        assert_eq!(
            target_of(game, lp, receiver),
            Some(Who::Player),
            "a nearer player"
        );
        // A current player 2 blocks away stays against the pig 15 blocks away.
        broadcast(game, lp, receiver, from, Who::Mob(other_pig));
        assert_eq!(
            target_of(game, lp, receiver),
            Some(Who::Player),
            "a nearer current player"
        );
        // The player 21 blocks away loses to the pig 1 block away, either way round.
        place_player(game, lp, 2.5, 2.5);
        broadcast(game, lp, receiver, from, Who::Mob(pig));
        assert_eq!(
            target_of(game, lp, receiver),
            Some(Who::Mob(pig)),
            "a farther current player"
        );
        broadcast(game, lp, receiver, from, Who::Player);
        assert_eq!(
            target_of(game, lp, receiver),
            Some(Who::Mob(pig)),
            "a farther player"
        );
    });
}

/// A host on LAN with one placed guest (conn 2) at `guest_at`.
fn host_with_guest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    guest_at: [f64; 3],
) {
    use sunrise_protocol::packets::configuration::ClientInformation;
    use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    let net = NetConfig {
        announce: false,
        ..NetConfig::lan(0, "hoglin-broadcast-test".into(), 2)
    };
    let settings = sunrise_gameplay::game::server_side::lan::LanSettings {
        port: 0,
        guest_commands: true,
        force_game_mode: false,
    };
    let hub = HubConfig {
        default_game_mode: 0,
        guest_commands: true,
        force_game_mode: false,
        hardcore: false,
        view_distance: 2,
        simulation_distance: 2,
        allow_flight: false,
        seed: 0,
        max_players: 2,
        integrated: false,
        levels: Default::default(),
        level_seeds: Default::default(),
    };
    game.lan_host(lp, settings, net, hub).unwrap();
    let (tx, _rx) = std::sync::mpsc::channel();
    let joined = Joined {
        conn: 2,
        uuid: 2,
        name: "HoglinGuest".into(),
        properties: Vec::new(),
        info: ClientInformation::new(2),
        brand: "test".into(),
        sender: PlayerSender::new(tx, Arc::default()),
        latency: Arc::new(std::sync::atomic::AtomicI32::new(0)),
        address: "127.0.0.1:25565".parse().unwrap(),
        expected: false,
    };
    game.server.next_entity += 1;
    let key = sunrise_sim::lan::PlayerSlab::allocate(
        &mut game.server.players,
        sunrise_sim::lan::ActorIdentity {
            conn: 2,
            uuid: 2,
            entity_id: i32::try_from(game.server.next_entity)
                .expect("fixture entity ID fits the protocol"),
            fake: false,
            name: "HoglinGuest".into(),
        },
    )
    .unwrap();
    let mut guest = Guest::new(
        key,
        joined,
        i32::try_from(game.server.next_entity).expect("fixture entity ID fits the protocol"),
        guest_at,
        0,
    );
    guest.placed = true;
    guest.loaded = true;
    let server = &mut game.server;
    server
        .players
        .get_mut(key)
        .unwrap()
        .body_parts()
        .seed(guest_at);
    server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .push(guest, &mut server.players);
}

/// On LAN, `Who::Player` is each mob's own player (`mob_players`): a hoglin
/// that a guest's attacker is broadcast to compares that guest, not the
/// host, and once it takes the guest it is bound to them.
#[test]
#[ignore = "daily"]
fn a_guest_broadcast_is_placed_as_the_guest() {
    use sunrise_sim::mobs::Who;
    let mut resources = None;
    let mut game = game(&mut resources);
    // The host 21 blocks from the receiver, the guest 2 blocks.
    game.with_turn(|game, lp| {
        place_player(game, lp, 2.5, 2.5);
        host_with_guest(game, lp, [22.5, 100.0, 10.5]);
        let receiver = mob_id(game, lp, HOGLIN);
        let from = mob_id(game, lp, NEAR_HOGLIN);
        let other_pig = mob_id(game, lp, NEAR_PIG);
        let bound = |game: &sunrise_gameplay::game::ServerGame<'_>, lp: &ServerTurn| {
            selected_conn(game, lp, receiver)
        };
        // From a hoglin that sees the host: the host is farther than the pig 15 blocks away.
        set_target(game, lp, receiver, Some(Who::Mob(other_pig)));
        broadcast(game, lp, receiver, from, Who::Player);
        assert_eq!(
            target_of(game, lp, receiver),
            Some(Who::Mob(other_pig)),
            "the host is farther"
        );
        assert_eq!(bound(game, lp), None);
        // From a hoglin bound to the guest: the guest is nearer, and the receiver
        // now sees that guest.
        select_guest(game, lp, from, 2);
        broadcast(game, lp, receiver, from, Who::Player);
        assert_eq!(
            target_of(game, lp, receiver),
            Some(Who::Player),
            "the guest is nearer"
        );
        assert_eq!(bound(game, lp), Some(2), "bound to the guest");
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
