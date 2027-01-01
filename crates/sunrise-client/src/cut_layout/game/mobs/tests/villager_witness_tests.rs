//! Actual murder notification, with no server or world tick.
use sunrise_core::geometry::Vec3;
use sunrise_sim::mobs::villager_brain;
use sunrise_sim::mobs::{Damage, Who};
use sunrise_sim::mobs::{Mob, MobSyncedWork};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};
use {
    sunrise_gameplay::game::native_entity_refs::tests::bind_acting_guest,
    sunrise_gameplay::game::native_entity_refs::tests::bind_local_player,
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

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

fn standalone_base(id: u32, uuid: [i32; 4], at: Vec3, mob: &Mob) -> EntityBase {
    EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        uuid,
        at,
        DEFAULT_MAX_AIR,
    )
}

fn admit_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    uuid: [i32; 4],
    at: Vec3,
    mob: Mob,
) -> sunrise_sim::store::key::EntityKey {
    let base = standalone_base(id, uuid, at, &mob);
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

fn clear_entities(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    let dragons: Vec<_> = lp
        .common
        .lv
        .bodies
        .dragons
        .iter()
        .map(|(key, _)| key)
        .collect();
    for key in dragons {
        game.discard_resident_dragon(lp, key);
    }
    sunrise_gameplay::game::server_side::creatures_server::projectile_targets_tests::clear_entities(
        game, lp,
    );
}

#[test]
#[ignore = "daily"]
fn murder_uses_only_the_victims_sensor_memory() {
    run_murder_uses_only_the_victims_sensor_memory();
}

pub(crate) fn run_murder_uses_only_the_victims_sensor_memory() {
    crate::game::server_side::kill_die_vibration_tests::game(|game| {
        game.with_turn(|game, lp| {
            clear_entities(game, lp);
            let player = [0, 0, 0, 101];
            game.level.player_uuid = Some(player);
            let kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let mut victim = Mob::new(kind.clone(), 0.0);
            let mut victim_base =
                standalone_base(91, [0, 0, 0, 91], Vec3::new(1.0, 100.0, 1.0), &victim);
            let mut victim_synced = MobSyncedWork::for_mob(&victim, None);
            admit_mob(
                game,
                lp,
                92,
                [0, 0, 0, 92],
                Vec3::new(2.0, 100.0, 1.0),
                Mob::new(kind, 0.0),
            );
            game.villager_murdered(lp, &victim, &victim_base, true, None);
            assert_eq!(
                game.villager_reputation_of(lp, 92, player),
                0,
                "a nearby villager absent from the last scan is not a witness"
            );
            let snapshot: Vec<_> = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .map(|(key, m)| {
                    m.seen(
                        lp.common.lv.store.base(key).unwrap(),
                        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap(),
                        &sunrise_sim::mobs::EmptyRides,
                        None,
                        game.items(),
                    )
                })
                .collect();
            let at = sunrise_gameplay::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            };
            let world = at.mob_world_base(&snapshot);
            let mut level = sunrise_sim::health::TestLevel::new(0);
            let mut events = Vec::new();
            for _ in 0..20 {
                villager_brain::tick(
                    &mut victim,
                    &mut victim_base,
                    &mut victim_synced,
                    &world,
                    &mut level.level(),
                    &mut events,
                );
            }
            assert_eq!(
                villager_brain::murder_witnesses(&mut victim, &victim_base, &world),
                vec![92]
            );
            game.villager_murdered(lp, &victim, &victim_base, true, None);
            assert_eq!(game.villager_reputation_of(lp, 92, player), -125);
        });
    });
}

/// Accepted damage writes the hit's own gossip in `Villager.setLastHurtByMob`, before
/// either the next hit or removal of its attacker. No world tick or artificial reset.
#[test]
#[ignore = "daily"]
fn every_accepted_hurt_counts_for_its_own_attacker() {
    run_every_accepted_hurt_counts_for_its_own_attacker();
}

pub(crate) fn run_every_accepted_hurt_counts_for_its_own_attacker() {
    if run_fresh_cases(
        "cut_layout::game::server_side::villagers::witness_tests::every_accepted_hurt_counts_for_its_own_attacker",
        "SUNRISE_VILLAGER_HURT_SEQUENCE_CHILD",
        &["same-tick"],
    ) {
        return;
    }
    with_game(|game| {
        game.with_turn(|game, lp| {
            clear_entities(game, lp);
            let kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let at = Vec3::new(1.0, 100.0, 1.0);
            game.server.next_entity = 100;
            let dragon = game
                .spawn_mob_spawned(
                    lp,
                    "minecraft:ender_dragon",
                    at.components(),
                    sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                        sunrise_sim::mobs::spawn_rules::Reason::SpawnItemUse,
                    ),
                )
                .expect("a dragon admitted by the egg path");
            let mob_uuid = game
                .known_attacker_uuid(lp, dragon)
                .expect("the dragon has its UUID before tracking or saving");
            for (id, uuid) in [(91, [0, 0, 0, 91]), (92, [0, 0, 0, 4])] {
                admit_mob(game, lp, id, uuid, at, Mob::new(kind.clone(), 0.0));
            }
            lp.common
                .pl
                .player
                .set_live(sunrise_sim::motion::PlayerMotion::new(game.motion, at));
            let player_hit = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                              lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                              uuid,
                              amount| {
                bind_local_player(game, lp, 300, uuid);
                game.mob_hits_mob(lp, 91, amount, Damage::player([at.x, at.y, at.z]))
            };
            assert!(player_hit(game, lp, 2, 1.0));
            assert!(player_hit(game, lp, 3, 3.0));
            let mob = Damage::mob(dragon, at.components());
            assert!(game.mob_hits_mob(lp, 91, 5.0, mob));
            assert!(!game.mob_hits_mob(lp, 91, 2.0, Damage::mob(92, [at.x, at.y, at.z])));
            assert!(game.mob_hits_mob(lp, 91, 7.0, mob));
            let dragon_key = entity_key(lp, dragon).unwrap();
            game.discard_resident_dragon(lp, dragon_key);
            assert!(player_hit(game, lp, 5, 1000.0));
            let victim = entity_key(lp, 91).unwrap();
            assert!(
                !sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, victim)
                    .unwrap()
                    .alive()
            );
            let got = [
                mob_uuid,
                [0, 0, 0, 2],
                [0, 0, 0, 3],
                [0, 0, 0, 4],
                [0, 0, 0, 5],
            ]
            .map(|uuid| game.villager_reputation_of(lp, 91, uuid));
            let expected: Vec<i32> = match std::env::var_os("SUNRISE_REPUTATION_ORACLE") {
                Some(oracle) => std::fs::read_to_string(oracle)
                    .unwrap()
                    .lines()
                    .find_map(|l| l.strip_prefix("hurt "))
                    .unwrap()
                    .trim_matches(['[', ']'])
                    .split(',')
                    .map(|s| s.parse().unwrap())
                    .collect(),
                None => vec![-50, -25, -25, 0, -25],
            };
            assert_eq!(got.as_slice(), expected);
        });
    });
}

/// The no-knockback-credit sting during the borrowed pufferfish tick uses the UUID
/// allocated when that fish entered the world, not a new identity at the point of damage.
#[test]
#[ignore = "daily"]
fn two_hits_of_a_mob_without_uuid_share_one() {
    run_two_hits_of_a_mob_without_uuid_share_one();
}

pub(crate) fn run_two_hits_of_a_mob_without_uuid_share_one() {
    if run_fresh_cases(
        "cut_layout::game::server_side::villagers::witness_tests::two_hits_of_a_mob_without_uuid_share_one",
        "SUNRISE_VILLAGER_HURT_STING_CHILD",
        &["sting"],
    ) {
        return;
    }
    with_game(|game| {
        game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            game.build_registries();
            lp.lv.streaming.insert_remote(
                &mut lp.common.lv.world,
                sunrise_level::chunk::Chunk::empty(0, 0),
            );
            clear_entities(game, lp);
            let fish = game
                .res
                .mob_types()
                .get("minecraft:pufferfish")
                .unwrap()
                .clone();
            let villager = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let mut fish = Mob::new(fish, 0.0);
            fish.extra.size = 2;
            let mut fish_synced = MobSyncedWork::for_mob(&fish, None);
            fish_synced.set_no_ai(true);
            fish_synced.set_no_gravity(true);
            let fish_base = standalone_base(90, [0, 0, 0, 90], Vec3::new(1.5, 80.0, 1.5), &fish);
            let fish_key =
                game.admit_new_mob_with_synced(lp, fish_base, ColdBase::new(), fish, &fish_synced);
            for (id, x) in [(91, 1.25), (92, 1.75)] {
                let target = Mob::new(villager.clone(), 0.0);
                let mut target_synced = MobSyncedWork::for_mob(&target, None);
                target_synced.set_no_ai(true);
                target_synced.set_no_gravity(true);
                let base =
                    standalone_base(id, [0, 0, 0, id as i32], Vec3::new(x, 80.0, 1.5), &target);
                game.admit_new_mob_with_synced(lp, base, ColdBase::new(), target, &target_synced);
            }
            let uuid = lp.common.lv.store.base(fish_key).unwrap().uuid;
            game.tick_creature_entities(lp).unwrap();
            assert_eq!(lp.common.lv.store.base(fish_key).unwrap().uuid, uuid);
            assert_eq!(game.villager_reputation_of(lp, 91, uuid), -25);
            assert_eq!(game.villager_reputation_of(lp, 92, uuid), -25);
        });
    });
}

/// An indirect hit credits the cloud's guest owner, not the player in the acting body.
#[test]
#[ignore = "daily"]
fn hurt_gossip_belongs_to_the_hits_own_player() {
    run_hurt_gossip_belongs_to_the_hits_own_player();
}

pub(crate) fn run_hurt_gossip_belongs_to_the_hits_own_player() {
    if run_fresh_cases(
        "cut_layout::game::server_side::villagers::witness_tests::hurt_gossip_belongs_to_the_hits_own_player",
        "SUNRISE_VILLAGER_HURT_CLOUD_CHILD",
        &["cloud"],
    ) {
        return;
    }
    with_game(|game| {
        game.with_turn(|game, lp| {
            clear_entities(game, lp);
            let kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let at = Vec3::new(1.0, 100.0, 1.0);
            admit_mob(game, lp, 91, [0, 0, 0, 91], at, Mob::new(kind, 0.0));
            lp.common
                .pl
                .player
                .set_live(sunrise_sim::motion::PlayerMotion::new(game.motion, at));
            bind_local_player(game, lp, 301, 9);
            game.server.players.forged_actor().conn = Some(7);
            game.server.players.forged_actor().name = Some("Cloud owner".into());
            bind_acting_guest(game, lp);
            game.server.players.forged_actor().conn = None;
            bind_local_player(game, lp, 302, 2);
            game.cloud_affect(
                lp,
                sunrise_gameplay_common::game::potions_common::Victim::Mob(91),
                &[sunrise_level::effects::EffectInstance::new(
                    "instant_damage",
                    1,
                    0,
                )],
                1.0,
                [at.x, at.y, at.z],
                &sunrise_game_data::text::Text::literal("Cloud"),
                (Some(Who::Player), Some(7)),
                None,
            );
            assert_eq!(game.villager_reputation_of(lp, 91, [0, 0, 0, 9]), -25);
            assert_eq!(game.villager_reputation_of(lp, 91, [0, 0, 0, 2]), 0);
        });
    });
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
