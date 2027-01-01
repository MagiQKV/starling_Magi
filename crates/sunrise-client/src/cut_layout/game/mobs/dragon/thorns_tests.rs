//! Exercise the server's attack entry points with real enchantment data.
#![cfg(feature = "client")]
use mod_api::EntityId;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::{Arc, ItemStack, Vec3};
use sunrise_sim::{
    mobs::{Damage, Mob, MobEvent, Who, finalize as f, mob_synced_ref},
    projectiles::{Hit, Projectile, ProjectileKind},
    store::{
        base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    },
};

#[allow(unused_imports)]
pub(crate) use crate::game::client_side::dragon_client::thorns_tests::{
    mob, mob_base, mob_mut, with_game,
};
pub(crate) fn thorny() -> ItemStack {
    let mut stack = ItemStack::new("minecraft:diamond_chestplate", 1);
    stack.set_crafting_enchantments(vec![("minecraft:thorns".into(), 255)]);
    stack
}
fn health_of(lp: &ServerTurn, id: u32) -> f32 {
    let key = lp
        .common
        .lv
        .store
        .by_id(EntityId::new(id).unwrap())
        .unwrap()
        .entity_key()
        .unwrap();
    mob_synced_ref(&lp.common.lv.store, key).unwrap().health()
}
#[allow(unused_imports)]
pub(crate) use crate::game::client_side::dragon_client::thorns_tests::check_answer;
#[allow(unused_imports)]
pub(crate) use crate::game::client_side::dragon_client::thorns_tests::pair;
#[test]
#[ignore = "daily"]
fn mob_thorns_melee_projectiles_and_non_attacks() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            for slot in [f::MAINHAND, f::OFFHAND, f::FEET, f::LEGS, f::CHEST, f::HEAD] {
                let source = pair(g, lp, slot);
                g.handle_mob_events(
                    lp,
                    vec![MobEvent::AttackMob {
                        target: 42,
                        amount: 1.0,
                        source,
                        remember_target: true,
                    }],
                )
                .unwrap();
                check_answer(g, lp, slot, true);
                assert_eq!(health_of(lp, 41), 96.139_27); // Java Random(1), then the husk's 2 armor.
            }
            for case in 0..5 {
                let source = pair(g, lp, f::CHEST);
                let event = match case {
                    0 => MobEvent::AttackMobWithEffect {
                        target: 42,
                        amount: 1.0,
                        source,
                        effect: "minecraft:poison",
                        ticks: 20,
                        amplifier: 0,
                    },
                    1 => MobEvent::CubeHurtMob {
                        cube: 41,
                        target: 42,
                        amount: 1.0,
                        source,
                    },
                    2 => MobEvent::IronGolemHit {
                        target: Who::Mob(42),
                        amount: 1.0,
                        source,
                    },
                    3 => MobEvent::DamageMob {
                        target: 42,
                        amount: 1.0,
                        source,
                    },
                    _ => {
                        mob_mut(lp, 42).invulnerable = 20;
                        mob_mut(lp, 42).last_hurt = 10.0;
                        MobEvent::AttackMob {
                            target: 42,
                            amount: 1.0,
                            source,
                            remember_target: true,
                        }
                    }
                };
                g.handle_mob_events(lp, vec![event]).unwrap();
                check_answer(g, lp, f::CHEST, case < 3);
            }
            for (kind, answers) in [
                (
                    ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    true,
                ),
                (ProjectileKind::SmallFireball, true),
                (ProjectileKind::LargeFireball { power: 0 }, true),
                (ProjectileKind::LlamaSpit, true),
                (
                    ProjectileKind::ShulkerBullet {
                        target: None,
                        dir: None,
                        steps: 0,
                        delta: [0.0; 3],
                    },
                    true,
                ),
                (ProjectileKind::WitherSkull { dangerous: false }, true),
                (ProjectileKind::WindCharge, true),
                (ProjectileKind::BreezeWindCharge, true),
                (ProjectileKind::Snowball, false),
                (ProjectileKind::Egg, false),
            ] {
                pair(g, lp, f::CHEST);
                let p = Projectile::new(kind, mob_base(lp, 42).position(), Some(Who::Mob(41)));
                let (key, _) = g
                    .add_projectile(
                        lp,
                        p,
                        Vec3::new(-1.0, 0.0, 0.0),
                        sunrise_sim::save::Constructed::from_random(
                            sunrise_core::random::EntityRandom::own(
                                sunrise_core::random::LegacyRandom::new(0),
                            ),
                        ),
                    )
                    .unwrap();
                let p = lp.common.lv.bodies.projectiles.get(key).unwrap().clone();
                g.projectile_hit(
                    lp,
                    key,
                    &p,
                    Hit::Entity {
                        who: Who::Mob(42),
                        at: p.previous,
                    },
                )
                .unwrap();
                check_answer(g, lp, f::CHEST, answers);
            }
            pair(g, lp, f::CHEST);
            g.add_fangs(lp, [0.5, 64.0, 0.5], 0.0, -7, 41);
            g.tick_fangs_now(lp).unwrap();
            check_answer(g, lp, f::CHEST, true);
        });
    });
}

/// `Guardian.hurtServer`: a still guardian's spikes are 2 of
/// `minecraft:thorns` on the player whose blow it was, dealt inside that hurt
/// (before any tick runs) — not at the end of the tick, where the outbox
/// sweep has no player in place: a serving thread's players are all guests.
#[test]
#[ignore = "daily"]
fn a_still_guardian_spikes_the_player_who_hit_it() {
    use std::sync::{atomic::AtomicI32, mpsc};
    use sunrise_protocol::packets::configuration::ClientInformation;
    use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};

    with_game(|g| {
        g.with_turn(|g, lp| {
            g.lan_host(
                lp,
                sunrise_gameplay::game::lan::LanSettings {
                    port: 0,
                    guest_commands: true,
                    force_game_mode: false,
                },
                NetConfig {
                    announce: false,
                    ..NetConfig::loopback(0, "guardian-test".into(), 2)
                },
                HubConfig {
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
                },
            )
            .unwrap();
            // Keep the channels alive just as for connected guests.
            let mut receivers = Vec::new();
            for (conn, entity) in [(11, 101), (22, 202)] {
                let (tx, rx) = mpsc::channel();
                receivers.push(rx);
                let key = sunrise_sim::lan::PlayerSlab::allocate(
                    &mut g.server.players,
                    sunrise_sim::lan::ActorIdentity {
                        conn,
                        uuid: u128::from(conn),
                        entity_id: entity,
                        fake: false,
                        name: format!("GuardianGuest{conn}").as_str().into(),
                    },
                )
                .unwrap();
                let mut guest = Guest::new(
                    key,
                    Joined {
                        conn,
                        uuid: u128::from(conn),
                        name: format!("GuardianGuest{conn}"),
                        properties: Vec::new(),
                        info: ClientInformation::new(2),
                        brand: "test".into(),
                        sender: PlayerSender::new(tx, Arc::default()),
                        latency: Arc::new(AtomicI32::new(0)),
                        address: "127.0.0.1:25565".parse().unwrap(),
                        expected: false,
                    },
                    entity,
                    [9.5, 64.0, 0.5],
                    2,
                );
                guest.dimension = "minecraft:overworld".into();
                guest.placed = true;
                guest.loaded = true;
                guest.load_timeout = 0;
                let server = &mut g.server;
                server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .body_parts()
                    .seed([9.5, 64.0, 0.5]);
                server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .push(guest, &mut server.players);
            }
            discard_mobs(g, lp);
            let kind = g.res.mob_types().get("minecraft:guardian").unwrap().clone();
            let guardian = Mob::new(kind.clone(), 0.0);
            let mut base = EntityBase::new(
                EntityId::new(41).unwrap(),
                kind.type_key,
                [0, 0, 0, 41],
                Vec3::new(10.5, 64.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            // Even a refused hit retaliates, before LivingEntity's guards.
            base.flags.set(BaseFlags::INVULNERABLE, true);
            let guardian_key = g.admit_new_mob(lp, base, ColdBase::new(), guardian);
            let before: Vec<_> = [11, 22]
                .into_iter()
                .map(|conn| guest_health(g, conn))
                .collect();
            g.as_player(lp, 11, |g, lp| {
                lp.common.pl.player.as_mut().unwrap().health.advance_clock();
                assert!(
                    !g.hurt_by_player(lp, guardian_key, 2.0, Damage::player([9.5, 64.0, 0.5]))
                        .0
                );
                lp.common.pl.player.as_mut().unwrap().health.advance_clock();
                assert_eq!(
                    lp.common.pl.player.as_ref().unwrap().health.health(),
                    before[0] - 2.0,
                    "synchronous thorns must hurt the original attacker (connection 11)"
                );
            })
            .unwrap();
            // The guardian changes targets, and the next player's turn drains the
            // real outbox. A deferred or redirected thorns hit must not reach 22.
            mob_mut(lp, 41).ai.target = Some(Who::Mob(202));
            g.as_player(lp, 22, |g, lp| {
                lp.common.pl.player.as_mut().unwrap().health.advance_clock();
                let queued = std::mem::take(&mut mob_mut(lp, 41).outbox);
                g.handle_mob_events(lp, queued).unwrap();
                lp.common.pl.player.as_mut().unwrap().health.advance_clock();
            })
            .unwrap();
            for (conn, expected) in [(11, before[0] - 2.0), (22, before[1])] {
                assert_eq!(
                    guest_health(g, conn),
                    expected,
                    "only the original attacking guest takes thorns: connection {conn}"
                );
            }
        })
    });
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

fn discard_mobs(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    let ids: Vec<u32> = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .map(|(key, _)| lp.common.lv.store.base(key).unwrap().id.get())
        .collect();
    for id in ids {
        let entity = game.entity(lp, id).unwrap();
        assert!(game.entity_discard(lp, entity));
    }
    game.native_removals_flush(lp);
}

fn guest_health(game: &sunrise_gameplay::game::ServerGame<'_>, conn: u32) -> f32 {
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
        .health()
}
