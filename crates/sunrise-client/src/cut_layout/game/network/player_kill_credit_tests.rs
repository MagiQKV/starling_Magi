//! `ServerPlayer.die`'s `killer.awardKillScore(this, source)` and
//! `this.createWitherRose(killer)` for a dying player: the killer's kill
//! counts and `player_kills` whatever killed them, and the wither rose a
//! wither's kill leaves where they fell.
use super::{native_entity_refs::tests::run_fresh_cases, *};
use mod_api::{Flow, Hooks, PlayerStatAwardEvent, ServerHost, StatType};
use std::sync::{Arc, Mutex, atomic::AtomicI32, mpsc};
use sunrise_game_data::{
    scoreboard::{RenderType, stat_criteria},
    text::Text,
};
use sunrise_gameplay_common::game::chat_common::PLAYER_NAME;
use sunrise_gameplay_common::game::creatures::KnownCause;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::{
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
    motion::PlayerMotion,
};

/// The guest's connection: the victim of every test.
const CONN: u32 = 2;
const VICTIM_ID: u32 = 2;
const VICTIM: &str = "H039Victim";
/// A second guest, the killer in the guest-on-guest tests.
const KILLER_CONN: u32 = 3;
const KILLER_ID: u32 = 3;
const KILLER: &str = "H039Killer";
/// The host's own body (`self.player`).
const HOST: u32 = 100;
const FRESH: &str = "SUNRISE_TEST_PLAYER_KILL_CREDIT";

fn last_mob_id(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> u32 {
    let (key, _) = lp.common.lv.bodies.mobs.iter().last().unwrap();
    lp.common.lv.store.base(key).unwrap().id.get()
}

fn fresh(name: &str, cases: &[&str]) -> bool {
    let (_, module) = module_path!().split_once("::").unwrap();
    run_fresh_cases(&format!("{module}::{name}"), FRESH, cases)
}

/// A host on a dirt floor, its own player at (4.5, 100, 6.5), and one
/// connected, placed guest standing on the floor at (22.5, 100, 9.5).
fn game<'a>(
    resources: &'a mut Option<Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        for x in 0..2 {
            lp.common
                .lv
                .world
                .chunks
                .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(sunrise_core::position::ChunkPos::new(x, 0))
                .unwrap();
        }
        assert!(game.run_command(lp, "fill 0 99 0 31 99 15 dirt"));
        // A hostile mob spawns and the player takes damage on any but peaceful.
        assert!(game.run_command(lp, "difficulty normal"));
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(4.5, 100.0, 6.5)));
        lp.common.pl.player.as_mut().unwrap().entity_id = HOST as i32;
        game.server.next_entity = game
            .server
            .next_entity
            .max(HOST.max(VICTIM_ID).max(KILLER_ID));
        game.lan_host(
            lp,
            sunrise_gameplay::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::lan(0, "h039-test".into(), 2)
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
        add_guest(game, CONN, VICTIM_ID as i32, VICTIM, [22.5, 100.0, 9.5]);
    });
    let _ = game;
    fixture
}

/// A connected, placed guest at `at`, whose client has loaded the world
/// (`ServerGamePacketListenerImpl.hasClientLoaded`).
fn add_guest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    conn: u32,
    entity_id: i32,
    name: &str,
    at: [f64; 3],
) {
    let player = sunrise_sim::lan::PlayerSlab::allocate(
        &mut game.server.players,
        sunrise_sim::lan::ActorIdentity {
            conn,
            uuid: u128::from(conn),
            entity_id,
            fake: false,
            name: name.into(),
        },
    )
    .unwrap();
    let (tx, _rx) = mpsc::channel();
    let mut guest = Guest::new(
        player,
        Joined {
            conn,
            uuid: u128::from(conn),
            name: name.into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        entity_id,
        at,
        1,
    );
    guest.placed = true;
    guest.loaded = true;
    guest.load_timeout = 0;
    game.server
        .players
        .get_mut(player)
        .unwrap()
        .body_parts()
        .seed(at);
    game.server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .push(guest, &mut game.server.players);
}

fn is_dead(game: &sunrise_gameplay::game::ServerGame<'_>, conn: u32) -> bool {
    let host = game.server.lan.as_ref().unwrap();
    let record = game.server.players.by_conn(host, conn).unwrap();
    record.body_view().death.dead
}

enum Attacker {
    Player(u32, &'static str),
    Mob(u32),
    None,
}

/// Hurts the guest to death and checks that `ServerPlayer.die` ran inside the hit.
fn kill(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    attacker: Attacker,
    ty: &str,
) {
    game.as_player(lp, CONN, |g, lp| {
        let known = match attacker {
            Attacker::Player(id, name) => {
                g.note_player_attacker(lp, ty, id, Text::literal(name), None);
                KnownCause::None
            }
            Attacker::Mob(id) => KnownCause::Entity(id),
            Attacker::None => KnownCause::None,
        };
        assert!(
            g.hurt_player_from(lp, 100.0, Some([22.5, 100.0, 9.5]), ty, known, false),
            "the guest is hurt"
        );
        assert_eq!(lp.common.pl.player.as_ref().unwrap().health.health(), 0.0);
        assert!(lp.pl.death.dead);
    })
    .unwrap();
}

/// The score `holder` has on the objective `objective`, if any.
fn score(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    holder: &str,
    objective: &str,
) -> Option<i32> {
    game.score.board.score(holder, objective).map(|s| s.value)
}

fn add_objectives(game: &mut sunrise_gameplay::game::ServerGame<'_>) {
    let player_kills = stat_criteria("minecraft:custom", "minecraft:player_kills");
    for (name, criteria) in [
        ("kills", "totalKillCount"),
        ("pvp", "playerKillCount"),
        ("player_kills_stat", &player_kills),
        ("teamkill", "teamkill.blue"),
        ("killedbyteam", "killedByTeam.red"),
    ] {
        assert!(game.score.board.add_objective(
            name,
            criteria,
            serde_json::json!(name),
            RenderType::Integer,
            name == "kills",
            None,
        ));
    }
}

pub fn guest_stats<'a>(
    game: &'a sunrise_gameplay::game::ServerGame<'_>,
    conn: u32,
) -> &'a sunrise_gameplay::game::stats::Stats {
    &game
        .server
        .players
        .by_conn(game.server.lan.as_ref().unwrap(), conn)
        .unwrap()
        .common
        .stats
}

fn assert_player_kill(game: &sunrise_gameplay::game::ServerGame<'_>, killer: &str) {
    assert_eq!(score(game, killer, "kills"), Some(1));
    assert_eq!(score(game, killer, "pvp"), Some(1));
    assert_eq!(score(game, VICTIM, "kills"), None);
    assert_eq!(score(game, VICTIM, "pvp"), None);
    let victim = guest_stats(game, CONN);
    assert_eq!(victim.get("custom", "minecraft:player_kills"), 0);
    assert_eq!(victim.get("custom", "minecraft:deaths"), 1);
    assert_eq!(victim.get("killed_by", "minecraft:player"), 1);
}

/// `ServerPlayer.awardKillScore` credits the killer even while their body is displaced.
#[test]
#[ignore = "daily"]
fn a_player_killing_another_player_credits_the_kill() {
    if fresh(
        "a_player_killing_another_player_credits_the_kill",
        &["local"],
    ) {
        return;
    }
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        add_objectives(game);
        let host_team = game.score.board.add_team("host");
        host_team.color = Some("red".into());
        host_team.prefix = sunrise_game_data::scoreboard::literal("Host: ");
        game.score.board.add_team("guest").color = Some("blue".into());
        assert!(game.score.board.add_to_team(PLAYER_NAME, "host"));
        assert!(game.score.board.add_to_team(VICTIM, "guest"));

        kill(
            game,
            lp,
            Attacker::Player(HOST, PLAYER_NAME),
            "minecraft:player_attack",
        );
        assert_player_kill(&*game, PLAYER_NAME);
        assert_eq!(
            lp.common.pl.stats.get("custom", "minecraft:player_kills"),
            1
        );
        assert_eq!(lp.common.pl.stats.get("custom", "minecraft:deaths"), 0);
        assert_eq!(lp.common.pl.stats.get("killed_by", "minecraft:player"), 0);
        assert_eq!(score(&*game, PLAYER_NAME, "teamkill"), Some(1));
        assert_eq!(score(&*game, VICTIM, "killedbyteam"), Some(1));
        let display = game
            .score
            .board
            .score(PLAYER_NAME, "kills")
            .unwrap()
            .display
            .as_ref()
            .unwrap();
        assert_eq!(
            sunrise_game_data::scoreboard::comp_text(display).plain(),
            format!("Host: {PLAYER_NAME}")
        );
        game.tick_scoreboard(lp);
        assert_eq!(score(&*game, PLAYER_NAME, "player_kills_stat"), Some(1));
        assert_eq!(score(&*game, VICTIM, "player_kills_stat"), None);
    });
}

/// `Player.doSweepAttack` uses the local player's source for a secondary victim.
#[test]
#[ignore = "daily"]
fn a_local_player_sweep_credits_the_secondary_kill() {
    if fresh(
        "a_local_player_sweep_credits_the_secondary_kill",
        &["sweep"],
    ) {
        return;
    }
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        add_objectives(game);
        add_guest_killer(game);
        lp.common.pl.player.as_mut().unwrap().position = Vec3::new(20.5, 100.0, 9.5);
        let primary = game.guest_index(KILLER_CONN).unwrap();
        let victim = game.guest_index(CONN).unwrap();
        let host = game.server.lan.as_ref().unwrap();
        let (victim_key, primary_key) = (
            host.hub.guests[victim].player,
            host.hub.guests[primary].player,
        );
        game.server
            .players
            .get_mut(victim_key)
            .unwrap()
            .body_parts()
            .body
            .set_health(1.0);
        game.server
            .players
            .get_mut(primary_key)
            .unwrap()
            .body_parts()
            .body
            .set_position([21.5, 100.0, 9.5]);
        let host = game.server.lan.as_ref().unwrap();
        let target =
            sunrise_sim::lan::GuestRead::of(&host.hub.guests[primary], &game.server.players)
                .unwrap()
                .bounds();
        game.sweep_damage(
            lp,
            target,
            sunrise_gameplay::game::server_side::mace::Spared::Player(KILLER_ID as i32),
            1.0,
        );

        assert!(is_dead(game, CONN));
        assert!(!is_dead(game, KILLER_CONN));
        assert_player_kill(&*game, PLAYER_NAME);
        assert_eq!(
            lp.common.pl.stats.get("custom", "minecraft:player_kills"),
            1
        );
        game.tick_scoreboard(lp);
        assert_eq!(score(&*game, PLAYER_NAME, "player_kills_stat"), Some(1));
        assert_eq!(score(&*game, VICTIM, "player_kills_stat"), None);
    });
}

/// The same for a LAN guest's kill: a hosted world's players are all guests,
/// the owner's window too, so the killer's own record takes the kill.
#[test]
#[ignore = "daily"]
fn a_guest_killing_another_guest_credits_the_kill() {
    if fresh(
        "a_guest_killing_another_guest_credits_the_kill",
        &["parked"],
    ) {
        return;
    }
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        add_guest_killer(game);
        add_objectives(game);
        kill(
            game,
            lp,
            Attacker::Player(KILLER_ID, KILLER),
            "minecraft:player_attack",
        );
        assert_player_kill(&*game, KILLER);
        assert_eq!(
            guest_stats(&*game, KILLER_CONN).get("custom", "minecraft:player_kills"),
            1
        );
        assert_eq!(score(&*game, KILLER, "player_kills_stat"), Some(1));
        // The host's own body is not the killer.
        assert_eq!(score(&*game, PLAYER_NAME, "kills"), None);
        assert_eq!(
            lp.common.pl.stats.get("custom", "minecraft:player_kills"),
            0
        );
    });
}

fn add_guest_killer(game: &mut sunrise_gameplay::game::ServerGame<'_>) {
    add_guest(
        game,
        KILLER_CONN,
        KILLER_ID as i32,
        KILLER,
        [18.5, 100.0, 9.5],
    );
}

struct RewriteKillerAward;

#[mod_api::__subscriptions]
impl Hooks for RewriteKillerAward {
    fn player_stat_award(
        &self,
        _: &mut dyn ServerHost,
        event: &mut PlayerStatAwardEvent<'_>,
    ) -> Flow {
        if event.player == u128::from(KILLER_CONN)
            && event.stat.as_str() == "minecraft:player_kills"
        {
            event.value *= 2;
        }
        Flow::Continue
    }
}

/// A killer displaced by a nested turn is not in their hub record either.
/// The statistic still goes through the killer's award hook.
#[test]
#[ignore = "daily"]
fn a_guest_killing_another_guest_while_displaced_credits_the_kill() {
    if fresh(
        "a_guest_killing_another_guest_while_displaced_credits_the_kill",
        &["nested"],
    ) {
        return;
    }
    let mods = vec![mod_api::ModEntry::new(
        "rewrite",
        Box::new(RewriteKillerAward),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut fixture = game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            add_guest_killer(game);
            add_objectives(game);
            game.as_player(lp, KILLER_CONN, |g, lp| {
                kill(
                    g,
                    lp,
                    Attacker::Player(KILLER_ID, KILLER),
                    "minecraft:player_attack",
                );
                assert_player_kill(g, KILLER);
                assert_eq!(
                    lp.common.pl.stats.get("custom", "minecraft:player_kills"),
                    2
                );
                assert!(lp.common.pl.stats.take_dirty().contains(&(
                    "minecraft:custom".into(),
                    "minecraft:player_kills".into(),
                    2,
                )));
            })
            .unwrap();
            assert_eq!(
                guest_stats(&*game, KILLER_CONN).get("custom", "minecraft:player_kills"),
                2
            );
            assert_eq!(score(&*game, KILLER, "player_kills_stat"), Some(2));
            assert_eq!(score(&*game, PLAYER_NAME, "kills"), None);
            assert_eq!(
                lp.common.pl.stats.get("custom", "minecraft:player_kills"),
                0
            );
        });
    });
}

/// The arrow's causal player is displaced when the mob resists the shot.
#[test]
#[ignore = "daily"]
fn a_displaced_archer_receives_resistance_credit() {
    use sunrise_sim::{
        mobs::{Damage, Who},
        projectiles::{Projectile, ProjectileKind},
    };

    if fresh("a_displaced_archer_receives_resistance_credit", &["nested"]) {
        return;
    }
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {add_guest_killer(game);
    assert!(game.run_command(lp, "summon pig 7.5 100 6.5 {NoAI:1b,NoGravity:1b}"));
    assert!(
        game.run_command(lp, "effect give @e[type=pig,limit=1] minecraft:resistance infinite 0 true")
    );
    let pig = last_mob_id(lp);
    let at = Vec3::new(5.5, 100.0, 6.5);
    let mut arrow = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        at,
        Some(Who::Player),
    );
    arrow.guest = Some(KILLER_CONN);
    let (_, shot) = game
        .add_projectile(
            lp,
            arrow.clone(),
            Vec3::ZERO,
            sunrise_sim::save::Constructed::from_random(sunrise_core::random::EntityRandom::own(
                sunrise_core::random::LegacyRandom::new(0),
            )),
        )
        .unwrap();
    let source = Damage {
        kind: game.projectile_damage_kind(&arrow),
        attacker: arrow.owner,
        from: Some(at.components()),
        direct: None,
        direct_on_fire: false,
        attacker_species: None,
    };
    let stat = "minecraft:damage_dealt_resisted";
    game.as_player(lp, KILLER_CONN, |g, lp| {
        g.as_player(lp, CONN, |g, lp| {
            assert!(matches!(
                g.combat_player(lp, KILLER_ID),
                Some(sunrise_gameplay::game::server_side::lan_actions_server::turn_state::CombatPlayer::Home { row: Some(guest), .. })
                    if g.test_lan_guest_swaps().contains(&guest.conn)
            ));
            assert!(g.damage_projectile_with_weapon(lp, shot, &arrow, pig, 5.25, source, None));
            assert_eq!(lp.common.pl.stats.get("custom", stat), 0);
        })
        .unwrap();
        assert_eq!(lp.common.pl.stats.get("custom", stat), 11);
    })
    .unwrap();
    assert_eq!(guest_stats(&*game, KILLER_CONN).get("custom", stat), 11);
    assert_eq!(guest_stats(&*game, CONN).get("custom", stat), 0);});
}

struct ResistanceOrder(Arc<Mutex<Vec<&'static str>>>);

#[mod_api::__subscriptions]
impl Hooks for ResistanceOrder {
    fn player_stat_award(
        &self,
        _: &mut dyn ServerHost,
        event: &mut PlayerStatAwardEvent<'_>,
    ) -> Flow {
        if event.stat.as_str() == "minecraft:damage_dealt_resisted" {
            self.0.lock().unwrap().push("award");
        }
        Flow::Continue
    }

    fn living_damage_pre(
        &self,
        _: &mut dyn mod_api::HitHost,
        _: &mut mod_api::LivingDamagePreEvent<'_>,
    ) {
        self.0.lock().unwrap().push("pre");
    }

    fn living_damage_post(
        &self,
        _: &mut dyn mod_api::HitHost,
        _: &mut mod_api::LivingDamagePostEvent<'_>,
    ) {
        self.0.lock().unwrap().push("post");
    }
}

#[test]
#[ignore = "daily"]
fn surviving_mob_hit_awards_resistance_before_pre_and_post() {
    use sunrise_sim::mobs::Damage;

    if fresh(
        "surviving_mob_hit_awards_resistance_before_pre_and_post",
        &["native"],
    ) {
        return;
    }
    let order = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "resistance_order",
        Box::new(ResistanceOrder(Arc::clone(&order))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut fixture = game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            assert!(game.run_command(lp, "summon pig 7.5 100 6.5 {NoAI:1b,NoGravity:1b}"));
            assert!(game.run_command(
                lp,
                "effect give @e[type=pig,limit=1] minecraft:resistance infinite 0 true"
            ));
            let pig = last_mob_id(lp);
            game.as_player(lp, CONN, |game, lp| {
                assert!(game.mob_hits_mob(lp, pig, 2.5, Damage::player([5.5, 100.0, 6.5])));
                let victim_key = lp
                    .common
                    .lv
                    .store
                    .by_id(mod_api::EntityId::new(pig).unwrap())
                    .unwrap()
                    .entity_key()
                    .unwrap();
                let victim = sunrise_sim::mobs::mob_read(
                    &lp.common.lv.bodies.mobs,
                    &lp.common.lv.store,
                    victim_key,
                )
                .unwrap();
                assert!(victim.synced.alive());
                assert_eq!(victim.synced.health(), 8.0);
            })
            .unwrap();
            assert_eq!(&*order.lock().unwrap(), &["award", "pre", "post"]);
            assert_eq!(
                guest_stats(&*game, CONN).get("custom", "minecraft:damage_dealt_resisted"),
                5
            );
        });
    });
}

struct ReadKillerBeforeAward;

#[mod_api::__subscriptions]
impl Hooks for ReadKillerBeforeAward {
    fn player_stat_award(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerStatAwardEvent<'_>,
    ) -> Flow {
        if event.player == u128::from(KILLER_CONN)
            && event.stat.as_str() == "minecraft:player_kills"
            && let Some(killer) = host.players().player_by_name(event.name)
            && killer.uuid() == event.player
            && killer.stat(host, StatType::Custom, "minecraft:player_kills") == Some(7)
        {
            event.value = 3;
        }
        Flow::Continue
    }
}

/// NeoForge's `StatAwardEvent` sees the killer's unchanged count in either turn arrangement.
#[test]
#[ignore = "daily"]
fn a_stat_award_listener_reads_the_killers_pre_award_count() {
    if fresh(
        "a_stat_award_listener_reads_the_killers_pre_award_count",
        &["parked", "displaced"],
    ) {
        return;
    }
    let mods = vec![mod_api::ModEntry::new(
        "read_killer",
        Box::new(ReadKillerBeforeAward),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut fixture = game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            add_guest_killer(game);
            add_objectives(game);
            game.as_player(lp, KILLER_CONN, |_g, lp| {
                lp.common.pl.stats.custom("player_kills", 7)
            })
            .unwrap();
            let hit =
                |g: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    kill(
                        g,
                        lp,
                        Attacker::Player(KILLER_ID, KILLER),
                        "minecraft:player_attack",
                    );
                };
            match std::env::var(FRESH).unwrap().as_str() {
                "parked" => hit(game, lp),
                "displaced" => game.as_player(lp, KILLER_CONN, hit).unwrap(),
                case => panic!("unexpected fresh case {case}"),
            }
            assert_player_kill(&*game, KILLER);
            assert_eq!(
                guest_stats(&*game, KILLER_CONN).get("custom", "minecraft:player_kills"),
                10
            );
            assert_eq!(score(&*game, KILLER, "player_kills_stat"), Some(10));
        });
    });
}

/// The victim's `KilledTrigger` evaluates the actual killer's predicate data.
#[test]
#[ignore = "daily"]
fn a_victim_advancement_matches_the_displaced_killers_facts() {
    use sunrise_items::items::ItemStack;
    use sunrise_sim::advancements::{Advancement, Criterion, Rewards, Tree};

    if fresh(
        "a_victim_advancement_matches_the_displaced_killers_facts",
        &["local", "nested"],
    ) {
        return;
    }
    const ADVANCEMENT: &str = "test:know_the_killer";
    const TRIGGER: &str = "minecraft:entity_killed_player";
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {add_guest_killer(game);
    game.score.board.add_team("killers");
    assert!(game.score.board.add_to_team(PLAYER_NAME, "killers"));
    assert!(game.score.board.add_to_team(KILLER, "killers"));
    let mut tree = Tree::default();
    tree.list.push(Advancement {
        id: ADVANCEMENT.into(),
        parent: None,
        display: None,
        criteria: vec![Criterion {
            name: "killed".into(),
            trigger: TRIGGER.into(),
            conditions: serde_json::json!({ "entity": [{
                "condition": "minecraft:entity_properties",
                "entity": "this",
                "predicate": {
                    "minecraft:team": "killers",
                    "minecraft:equipment": {
                        "mainhand": { "items": "minecraft:iron_sword" },
                        "offhand": { "items": "minecraft:shield" },
                        "head": { "items": "minecraft:iron_helmet" }
                    },
                    "minecraft:type_specific/player": {
                        "level": 13,
                        "stats": [{"type": "minecraft:custom", "stat": "minecraft:jump", "value": 37}],
                        "recipes": {"minecraft:bread": true}
                    }
                }
            }] }).into(),
            player: None,
        }],
        requirements: vec![vec!["killed".into()]],
        rewards: Rewards::default(),
    });
    tree.by_id.insert(ADVANCEMENT.into(), 0);
    tree.by_trigger.insert(TRIGGER.into(), vec![(0, 0)]);
    tree.index_player_facts();
    game.adv.tree = Arc::new(tree);

    let hit = |g: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn, id, name| {
        lp.common.pl.selected = 4;
        lp.common.pl.inventory[4] = Some(ItemStack::new("minecraft:iron_sword", 1));
        lp.common.pl.offhand = Some(ItemStack::new("minecraft:shield", 1));
        lp.common.pl.armor[0] = Some(ItemStack::new("minecraft:iron_helmet", 1));
        lp.common.pl.experience.level = 13;
        lp.common.pl.stats.loaded = true;
        lp.common.pl.stats.custom("jump", 37);
        lp.pl.data.recipe_book.recipes.insert("minecraft:bread".into());
        kill(g, lp, Attacker::Player(id, name), "minecraft:player_attack");
    };
    match std::env::var(FRESH).unwrap().as_str() {
        "local" => hit(game, lp, HOST, PLAYER_NAME),
        "nested" => game
            .as_player(lp, KILLER_CONN, |g, lp| hit(g, lp, KILLER_ID, KILLER))
            .unwrap(),
        case => panic!("unexpected fresh case {case}"),
    }
    let host = game.server.lan.as_ref().unwrap();
    let victim = game.server.players.by_conn(host, CONN).unwrap();
    assert!(victim.common.adv_progress.has(ADVANCEMENT, "killed"));});
}

/// No kill score for the victim's own hit, or for damage with no killer.
#[test]
#[ignore = "daily"]
fn self_kills_and_uncredited_deaths_award_no_kill_score() {
    if fresh(
        "self_kills_and_uncredited_deaths_award_no_kill_score",
        &["self", "fall"],
    ) {
        return;
    }
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        add_objectives(game);
        let (attacker, ty, killed_by_player) = match std::env::var(FRESH).unwrap().as_str() {
            "self" => (
                Attacker::Player(VICTIM_ID, VICTIM),
                "minecraft:player_attack",
                1,
            ),
            "fall" => (Attacker::None, "minecraft:fall", 0),
            case => panic!("unexpected fresh case {case}"),
        };
        kill(game, lp, attacker, ty);
        for holder in [PLAYER_NAME, VICTIM] {
            assert_eq!(score(&*game, holder, "kills"), None);
            assert_eq!(score(&*game, holder, "pvp"), None);
        }
        assert_eq!(
            lp.common.pl.stats.get("custom", "minecraft:player_kills"),
            0
        );
        let victim = guest_stats(&*game, CONN);
        assert_eq!(victim.get("custom", "minecraft:player_kills"), 0);
        assert_eq!(victim.get("custom", "minecraft:deaths"), 1);
        assert_eq!(
            victim.get("killed_by", "minecraft:player"),
            killed_by_player
        );
    });
}

/// `LivingEntity.createWitherRose`: a player a wither kills leaves a rose where
/// they died, and a mob's kill credits no score.
#[test]
#[ignore = "daily"]
fn a_wither_killing_a_player_leaves_a_rose() {
    if fresh("a_wither_killing_a_player_leaves_a_rose", &["block"]) {
        return;
    }
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        add_objectives(game);
        assert!(game.run_command(
            lp,
            "summon wither 8.5 100 4.5 {NoAI:1b,Silent:1b,PersistenceRequired:1b}"
        ));
        let wither = last_mob_id(lp);
        kill(game, lp, Attacker::Mob(wither), "minecraft:mob_attack");
        let name = &*game
            .res
            .facts()
            .get(lp.common.lv.world.block(22, 100, 9))
            .name;
        assert_eq!(name, "minecraft:wither_rose", "the rose block");
        assert_eq!(
            score(&*game, PLAYER_NAME, "kills"),
            None,
            "a mob's kill credits no score"
        );
        assert_eq!(
            lp.common.pl.stats.get("custom", "minecraft:player_kills"),
            0
        );
        assert!(
            lp.common.lv.bodies.items.iter().len() == 0,
            "the block leaves no item"
        );
    });
}

/// The same with mobGriefing off: the rose is an item at the death position.
#[test]
#[ignore = "daily"]
fn a_wither_killing_a_player_without_mob_griefing_drops_the_rose() {
    if fresh(
        "a_wither_killing_a_player_without_mob_griefing_drops_the_rose",
        &["item"],
    ) {
        return;
    }
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    // Experience to drop: `dropAllDeathLoot` drops it before the rose.
    game.with_turn(|game, lp| {
        let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
        game.server
            .players
            .get_mut(key)
            .unwrap()
            .common
            .experience
            .level = 5;
        assert!(game.run_command(lp, "gamerule mob_griefing false"));
        assert!(game.run_command(
            lp,
            "summon wither 8.5 100 4.5 {NoAI:1b,Silent:1b,PersistenceRequired:1b}"
        ));
        let wither = last_mob_id(lp);
        kill(game, lp, Attacker::Mob(wither), "minecraft:mob_attack");
        let (rose_key, rose) = lp
            .common
            .lv
            .bodies
            .items
            .iter()
            .last()
            .expect("a rose item");
        let rose_base = lp.common.lv.store.base(rose_key).unwrap();
        assert_eq!(&*rose.stack.item, "minecraft:wither_rose");
        assert_eq!(rose.stack.count, 1);
        let p = rose_base.position();
        assert_eq!((p.x, p.y, p.z), (22.5, 100.0, 9.5));
        // `dropAllDeathLoot` drops the experience first: the orbs take their ids
        // and their own randoms' seeds before the rose's item entity.
        assert!(
            lp.common.lv.bodies.orbs.iter().len() != 0,
            "the experience orbs"
        );
        assert!(
            lp.common.lv.bodies.orbs.iter().all(|(k, _)| {
                lp.common.lv.store.base(k).unwrap().id.get() < rose_base.id.get()
            }),
            "the rose's item entity comes after the orbs"
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
