#![cfg(any(test, feature = "parity-fixtures"))]
/// Gives guest `conn`'s record `body`, replacing the one it has.
fn put_body(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    conn: u32,
    body: sunrise_sim::motion::PlayerMotion,
) {
    let host = game.server.lan.as_ref().unwrap();
    let mut parts = game
        .server
        .players
        .by_conn_mut(host, conn)
        .unwrap()
        .body_parts();
    if let Some(old) = parts.body.motion_mut() {
        *old = body;
    } else {
        parts.body.install(|_| Box::new(body));
    }
}

#[cfg(any(test, feature = "parity-fixtures"))]
pub(crate) mod arrow_hit_sound_tests {
    use super::put_body;
    use std::fmt::Write as _;
    use std::path::PathBuf;
    use std::sync::{Arc, atomic::AtomicUsize, mpsc};
    use sunrise_command::args::GameMode;
    use sunrise_core::geometry::Vec3;
    use sunrise_core::random::{EntityRandom, LegacyRandom};
    use sunrise_game_data::gamerules::Value;
    use sunrise_protocol::packets::play::Clientbound;
    use sunrise_sim::{
        lan::{Out, PlayerSender},
        motion::PlayerMotion,
        projectiles::{Hit, Projectile, ProjectileKind},
    };
    use {sunrise_gameplay::game::server_side::lan_pvp::Victim, sunrise_sim::mobs::Who};

    fn load_witness() -> Witness {
        let value = std::env::var_os("SUNRISE_ARROW_HIT_DING_WITNESS").unwrap_or_else(|| {
            panic!(
                "SUNRISE_ARROW_HIT_DING_WITNESS is unset; run tools/test_arrow_hit_ding_parity.py, which records the witness"
            )
        });
        let raw_path = PathBuf::from(value);
        let path = if raw_path.is_dir() {
            raw_path.join("arrow_hit_ding.json")
        } else {
            raw_path
        };
        let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "failed to read witness {} (record via tools/test_arrow_hit_ding_parity.py): {e}",
                path.display()
            )
        });
        serde_json::from_str(&raw).expect("valid 26.3 arrow-hit witness JSON")
    }

    #[derive(serde::Deserialize)]
    struct Witness {
        minecraft_version: String,
        cases: Vec<WitnessCase>,
    }

    #[derive(serde::Deserialize)]
    struct WitnessCase {
        name: String,
        shooter: String,
        victim: String,
        silent: bool,
        pvp: bool,
        victim_mode: String,
        victim_hurt: bool,
        victim_health_before_bits: String,
        victim_health_after_bits: String,
        alice_game_events: Vec<WireGameEvent>,
        bob_game_events: Vec<WireGameEvent>,
    }

    #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
    struct WireGameEvent {
        event: u8,
        param_bits: String,
        payload_hex: String,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct CaseOutcome {
        victim_hurt: bool,
        victim_health_before_bits: String,
        victim_health_after_bits: String,
        alice_game_events: Vec<WireGameEvent>,
        bob_game_events: Vec<WireGameEvent>,
    }

    fn hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            write!(out, "{b:02x}").unwrap();
        }
        out
    }

    fn float_bits_hex(value: f32) -> String {
        format!("{:08x}", value.to_bits())
    }

    fn player_conn(name: &str) -> u32 {
        match name {
            "Alice" => 12,
            "Bob" => 13,
            other => panic!("unexpected witness player: {other}"),
        }
    }

    /// Wire `ClientboundGameEventPacket` records sent to a guest connection.
    fn game_events(receiver: &mpsc::Receiver<Out>) -> Vec<WireGameEvent> {
        let mut events = Vec::new();
        for sent in receiver.try_iter() {
            let bodies = match sent {
                Out::Packet(p) => vec![p],
                Out::Packets(p) => p,
                Out::Disconnect(_) => panic!("unexpected disconnect"),
            };
            for body in bodies {
                let mut reader = sunrise_protocol::buf::Reader::new(&body);
                let id = reader.varint().unwrap();
                if let Ok(Clientbound::GameEvent(e)) = Clientbound::decode(id, reader.rest()) {
                    events.push(WireGameEvent {
                        event: e.event,
                        param_bits: float_bits_hex(e.param),
                        payload_hex: hex(&body),
                    });
                }
            }
        }
        events
    }

    /// Run one recorded vanilla 26.3 arrow-hit case between guests 12 (Alice) and 13 (Bob).
    fn run_case(case: &WitnessCase) -> CaseOutcome {
        let shooter = player_conn(&case.shooter);
        let victim = player_conn(&case.victim);
        let victim_mode = match case.victim_mode.as_str() {
            "survival" => GameMode::Survival,
            "creative" => GameMode::Creative,
            other => panic!("unexpected witness victim_mode: {other}"),
        };
        let mut outcome = None;
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|game, lp| {
                let mut receivers = Vec::new();
                for conn in [12, 13] {
                    let (tx, rx) = mpsc::channel();
                    game.server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(conn, |g| {
                            g.sender = PlayerSender::new(tx, Arc::new(AtomicUsize::new(0)));
                        })
                        .unwrap();
                    receivers.push(rx);
                }
                let mut body = PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0));
                body.entity_id = victim as i32;
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(victim, |g| g.load_timeout = 0)
                    .unwrap();
                put_body(game, victim, body);
                assert!(game.ui.rules.set("pvp", Value::Bool(case.pvp)));
                game.as_player(lp, victim, |g, lp| {
                    g.set_game_mode(lp, GameMode::Creative);
                    if victim_mode != GameMode::Creative {
                        g.set_game_mode(lp, victim_mode);
                    }
                })
                .unwrap();
                for g in &game.server.lan.as_ref().unwrap().hub.guests {
                    g.sender.flush();
                }
                for rx in &receivers {
                    while rx.try_recv().is_ok() {}
                }
                let host = game.server.lan.as_ref().unwrap();
                let health_before = game
                    .server
                    .players
                    .by_conn(host, victim)
                    .unwrap()
                    .body_view()
                    .body
                    .health();
                let mut arrow = Projectile::new(
                    ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    Vec3::new(1.0, 65.0, 5.0),
                    Some(Who::Player),
                );
                arrow.guest = Some(shooter);
                let (key, arrow_id) = game
                    .add_projectile(
                        lp,
                        arrow,
                        Vec3::new(0.0, -1.0, 0.0),
                        sunrise_sim::save::Constructed::from_random(EntityRandom::own(
                            LegacyRandom::new(0),
                        )),
                    )
                    .unwrap();
                if case.silent {
                    game.replace_persist_raw(
                        lp,
                        arrow_id,
                        Some(sunrise_core::nbt::Tag::compound([(
                            "Silent",
                            sunrise_core::nbt::Tag::Byte(1),
                        )])),
                    );
                }
                let arrow = lp.common.lv.bodies.projectiles.get(key).unwrap().clone();
                let hit = Hit::Entity {
                    who: Who::Player,
                    at: Vec3::new(2.7, 65.0, 5.0),
                };
                game.projectile_hits_player(lp, key, &arrow, hit, Victim::Guest(victim))
                    .unwrap();
                let host = game.server.lan.as_ref().unwrap();
                let health_after = game
                    .server
                    .players
                    .by_conn(host, victim)
                    .unwrap()
                    .body_view()
                    .body
                    .health();
                for g in &game.server.lan.as_ref().unwrap().hub.guests {
                    g.sender.flush();
                }
                outcome = Some(CaseOutcome {
                    victim_hurt: health_after < health_before,
                    victim_health_before_bits: float_bits_hex(health_before),
                    victim_health_after_bits: float_bits_hex(health_after),
                    alice_game_events: game_events(&receivers[0]),
                    bob_game_events: game_events(&receivers[1]),
                });
            });
        });
        outcome.unwrap()
    }

    /// Vanilla 26.3 witness recorded by `tools/test_arrow_hit_ding_parity.py`: exact wire `ClientboundGameEventPacket` and victim health bits on player arrow hits.
    #[test]
    #[ignore = "run by tools/test_arrow_hit_ding_parity.py"]
    fn an_arrow_that_hurts_another_player_dings_its_shooter() {
        run_an_arrow_that_hurts_another_player_dings_its_shooter();
    }

    pub(crate) fn run_an_arrow_that_hurts_another_player_dings_its_shooter() {
        let witness = load_witness();
        assert_eq!(witness.minecraft_version, "26.3");
        assert!(!witness.cases.is_empty());
        for case in witness.cases {
            let actual = run_case(&case);
            let expected = CaseOutcome {
                victim_hurt: case.victim_hurt,
                victim_health_before_bits: case.victim_health_before_bits,
                victim_health_after_bits: case.victim_health_after_bits,
                alice_game_events: case.alice_game_events,
                bob_game_events: case.bob_game_events,
            };
            assert_eq!(actual, expected, "26.3 witness case {}", case.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::put_body;
    use mod_api::EntityId;
    use sunrise_command::args::GameMode;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_core::random::{EntityRandom, LegacyRandom};
    use sunrise_game_data::gamerules::Value;
    use sunrise_gameplay::game::native_entity_refs::tests::{
        bind_local_player, fixture_resident_column, run_fresh_cases, run_with_game_stack,
    };
    use sunrise_gameplay::game::native_guest_turn_tests::with_guests;
    use sunrise_gameplay::game::server_side::lan_pvp::{Strike, Sweep, Victim};
    use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
    use sunrise_items::items::ItemStack;
    use sunrise_sim::mobs::Who;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };
    use sunrise_sim::{
        mobs::Mob,
        motion::PlayerMotion,
        projectiles::{Hit, Projectile, ProjectileKind},
    };

    fn ready_victim(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        with_full_armor: bool,
    ) {
        game.server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |guest| {
                guest.loaded = true;
                guest.load_timeout = 0;
            })
            .unwrap();
        game.as_player(lp, 13, |game, lp| {
            game.set_mode(lp, GameMode::Survival);
            let mut chest = ItemStack::new("minecraft:diamond_chestplate", 1);
            chest.set_crafting_enchantments(vec![("minecraft:thorns".into(), 255)]);
            lp.common.pl.armor[1] = Some(chest);
            if with_full_armor {
                lp.common.pl.armor[0] = Some(ItemStack::new("minecraft:diamond_helmet", 1));
                lp.common.pl.armor[2] = Some(ItemStack::new("minecraft:diamond_leggings", 1));
                lp.common.pl.armor[3] = Some(ItemStack::new("minecraft:diamond_boots", 1));
            }
            game.put_equipment_modifiers(lp);
        })
        .unwrap();
    }

    /// A fresh survival body for guest `conn` (entity `conn`), where `with_guests` stands it.
    fn fresh_body(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let mut body =
            sunrise_sim::motion::PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0));
        body.entity_id = conn as i32;
        game.server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(conn, |g| {
                g.load_timeout = 0;
                g.loaded = true;
            })
            .unwrap();
        put_body(game, conn, body);
        game.as_player(lp, conn, |g, lp| {
            g.set_game_mode(lp, GameMode::Creative);
            g.set_game_mode(lp, GameMode::Survival);
        })
        .unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn pvp_mace_smash_keeps_the_players_breach_and_does_not_retaliate_on_a_bystander() {
        if run_fresh_cases(
            "cut_layout::game::server_side::lan_pvp::tests::pvp_mace_smash_keeps_the_players_breach_and_does_not_retaliate_on_a_bystander",
            "SUNRISE_PVP_MACE_SMASH_CHILD",
            &["smash"],
        ) {
            return;
        }
        run_with_game_stack(|| {
            with_guests(|game| {
                game.with_turn(|game, lp| {
                    fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                    ready_victim(game, lp, true);
                    game.level_data.health_rules.difficulty = sunrise_world::food::Difficulty::Hard;
                    let mut mace = ItemStack::new("minecraft:mace", 1);
                    mace.enchant("minecraft:breach", 4);
                    let key = game
                        .server
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(12)
                        .unwrap()
                        .player;
                    let record = game.server.players.get_mut(key).unwrap();
                    let selected = record.common.selected;
                    record.common.inventory[selected] = Some(mace);
                    let mut strike = Strike::test_blow(12);
                    strike.amount = 5.0;
                    strike.damage_type = "minecraft:mace_smash".into();
                    let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                    let mob = Mob::new(cow, 0.0);
                    let base = EntityBase::new(
                        EntityId::new(41).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, 41],
                        Vec3::new(3.0, 64.0, 5.0),
                        DEFAULT_MAX_AIR,
                    );
                    let bystander = game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    let bystander_health =
                        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, bystander)
                            .unwrap()
                            .health();
                    assert!(game.pvp_land(lp, Victim::Guest(13), &strike).is_some());
                    // CombatRules.getDamageAfterAbsorb: full diamond blocks 0.75 of a 5-point
                    // hit; Breach IV subtracts 0.60 from that fraction, leaving 4.25 damage.
                    assert_eq!(guest_health(game, 13), 15.75);
                    assert_eq!(
                        sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, bystander)
                            .unwrap()
                            .health(),
                        bystander_health
                    );
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn guest_thorns_answers_the_host_that_shot_the_arrow() {
        if run_fresh_cases(
            "cut_layout::game::server_side::lan_pvp::tests::guest_thorns_answers_the_host_that_shot_the_arrow",
            "SUNRISE_PVP_ARROW_THORNS_CHILD",
            &["arrow"],
        ) {
            return;
        }
        run_with_game_stack(|| {
            with_guests(|game| {
                game.with_turn(|game, lp| {
                    fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                    ready_victim(game, lp, false);
                    let start = Vec3::new(1.0, 65.0, 5.0);
                    lp.common
                        .pl
                        .player
                        .set_live(PlayerMotion::new(game.motion, start));
                    bind_local_player(game, lp, 77, 77);
                    game.set_mode(lp, GameMode::Survival);
                    let before = lp.common.pl.player.as_ref().unwrap().health.health();
                    let at = Vec3::new(3.0, 65.0, 5.0);
                    let arrow = Projectile::new(
                        ProjectileKind::Arrow {
                            base_damage: 2.0,
                            critical: false,
                            effect: None,
                        },
                        at,
                        Some(Who::Player),
                    );
                    let (key, _) = game
                        .add_projectile(
                            lp,
                            arrow,
                            Vec3::new(2.0, 0.0, 0.0),
                            sunrise_sim::save::Constructed::from_random(EntityRandom::own(
                                LegacyRandom::new(0),
                            )),
                        )
                        .unwrap();
                    let arrow = lp.common.lv.bodies.projectiles.get_mut(key).unwrap();
                    arrow.previous = start;
                    let arrow = arrow.clone();
                    game.projectile_hits_player(
                        lp,
                        key,
                        &arrow,
                        Hit::Entity {
                            who: Who::Mob(13),
                            at,
                        },
                        Victim::Guest(13),
                    )
                    .unwrap();
                    assert!(
                        guest_health(game, 13) < 20.0,
                        "the arrow did not hurt the guest"
                    );
                    let host = lp.common.pl.player.as_ref().unwrap();
                    assert_eq!(host.entity_id, 77);
                    assert!(
                        host.health.health() < before,
                        "Thorns did not hurt the shooter"
                    );
                });
            });
        });
    }

    fn guest_health(game: &sunrise_gameplay::game::ServerGame<'_>, conn: u32) -> f32 {
        let host = game.server.lan.as_ref().unwrap();
        let record = game.server.players.by_conn(host, conn).unwrap();
        record.body_view().body.health()
    }

    fn health(game: &sunrise_gameplay::game::ServerGame<'_>, conn: u32) -> f32 {
        let host = game.server.lan.as_ref().unwrap();
        game.server
            .players
            .by_conn(host, conn)
            .unwrap()
            .body_view()
            .body
            .motion()
            .unwrap()
            .health
            .health()
    }

    /// What each player-on-player rule answers for guest 12 on guest 13, each from a fresh
    /// body: the `PlayerRef::can_harm` read, an arrow (`AbstractArrow.canHitEntity`), another
    /// projectile or a trident (the victim's hurt), a spear's stab, a melee blow, its sweep
    /// (which also spares allies, `doSweepAttack`'s `isAlliedTo`) and a blast of guest 12's
    /// primed TNT.
    fn every_site(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) -> [bool; 7] {
        let (a, b) = (game.player(lp, 12).unwrap(), game.player(lp, 13).unwrap());
        fresh_body(game, lp, 13);
        let read = a.can_harm(
            &sunrise_gameplay::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            },
            b,
        ) == Some(true);
        let arrow = game.can_arrow_harm_player(lp, Who::Mob(12), None, Who::Mob(13));
        let projectile = game.guest_may_harm(lp, Some(12), 13);
        let spear = game.stab_players_for(lp, 12).iter().any(|p| p.conn == 13);
        let attacker_team = game.score.board.players_team("guest12").cloned();
        let mut blow = Strike::test_blow(12);
        blow.team = attacker_team.clone();
        let melee = game.pvp_land(lp, Victim::Guest(13), &blow).is_some();

        fresh_body(game, lp, 13);
        let sweep = Sweep {
            attacker: Some(12),
            creative: false,
            from: [3.0, 64.0, 5.0],
            damage: 1.0,
            enchanted_damage: None,
            knockback: (0.0, 0.0),
            team: attacker_team,
            hit_box: Aabb::new(Vec3::new(0.0, 60.0, 0.0), Vec3::new(6.0, 70.0, 10.0)),
            skip: None,
        };
        let before = health(game, 13);
        game.sweep_players(lp, &sweep);
        let swept = health(game, 13) < before;

        fresh_body(game, lp, 13);
        lp.pl.combat.0.blast_owner = Some((12, sunrise_game_data::text::Text::literal("guest12")));
        lp.pl.combat.0.blast_owner_player = true;
        lp.pl.combat.0.blast_guest = Some(12);
        let before = health(game, 13);
        game.server_explode(
            lp,
            [3.0, 64.0, 8.0],
            2.0,
            sunrise_gameplay::game::server_side::explosion::BlockInteraction::Keep,
            false,
        )
        .unwrap();
        let blasted = health(game, 13) < before;
        lp.pl.combat.0.blast_owner = None;
        lp.pl.combat.0.blast_owner_player = false;
        lp.pl.combat.0.blast_guest = None;
        [read, arrow, projectile, spear, melee, swept, blasted]
    }

    /// The guests of `with_guests`, in an empty chunk the blasts see through.
    fn with_two_guests(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
        super::super::native_guest_turn_tests::with_guests(|game| {
            game.with_turn(|_, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
            });
            test(game);
        });
    }

    /// `ServerPlayer.canHarmPlayer` is answered in one place,
    /// [`can_harm_player`](sunrise_client::health::can_harm_player), and every
    /// player-on-player rule takes its answer for guest 12 on guest 13, the `pvp` rule first,
    /// then the teams. The sweep alone also spares allies.
    #[test]
    #[ignore = "daily"]
    fn every_player_on_player_rule_takes_can_harm_player() {
        with_two_guests(|game| {
            game.with_turn(|game, lp| {
                let mut answers = Vec::new();
                for (pvp, team) in [
                    (true, None),
                    (false, None),
                    (true, Some(false)),
                    (true, Some(true)),
                ] {
                    game.ui.rules.set("pvp", Value::Bool(pvp));
                    if let Some(friendly_fire) = team {
                        let board = &mut game.score.board;
                        board.add_team("red").allow_friendly_fire = friendly_fire;
                        board.add_to_team("guest12", "red");
                        board.add_to_team("guest13", "red");
                    }
                    let board = &game.score.board;
                    let (own, other) =
                        (board.players_team("guest12"), board.players_team("guest13"));
                    let allied = sunrise_game_data::scoreboard::teams_allied(own, other);
                    let expected = sunrise_sim::health::can_harm_player(12, 13, pvp, own, other);
                    answers.push(expected);
                    let mut wanted = [expected; 7];
                    wanted[5] = expected && !allied;
                    assert_eq!(every_site(game, lp), wanted, "pvp {pvp}, team {team:?}");
                }
                assert_eq!(answers, [true, false, false, true]);
            });
        });
    }

    /// A mod's row that changes `canHarmPlayer`'s answer changes it at every site: with the
    /// answer replaced on this thread (`rule_replacements::HARM`), two players on a server with
    /// `pvp` off hurt each other everywhere, and with `pvp` on and no teams nowhere.
    #[test]
    #[ignore = "daily"]
    fn a_replaced_can_harm_player_answer_reaches_every_site() {
        use sunrise_gameplay_common::game::rule_replacements::{HARM, replaced};
        with_two_guests(|game| {
            game.with_turn(|game, lp| {
                game.ui.rules.set("pvp", Value::Bool(false));
                let sites = replaced(&HARM, |_, _| true, || every_site(game, lp));
                assert_eq!(sites, [true; 7], "pvp off, answered true");
                game.ui.rules.set("pvp", Value::Bool(true));
                let sites = replaced(&HARM, |_, _| false, || every_site(game, lp));
                assert_eq!(sites, [false; 7], "pvp on, answered false");
            });
        });
    }
}
