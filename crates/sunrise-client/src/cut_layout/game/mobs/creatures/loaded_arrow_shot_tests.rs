use std::sync::Arc;
use sunrise_core::{
    geometry::Vec3,
    position::ChunkPos,
    random::{EntityRandom, LegacyRandom, RandomSource},
};
use sunrise_level::chunk::Chunk;
use sunrise_sim::{
    mobs::Who,
    motion::PlayerMotion,
    projectiles::{Projectile, ProjectileKind},
    store::key::EntityKey,
};
use {
    crate::game::load_resources, crate::settings::Settings, sunrise_gameplay_common::game::Options,
    sunrise_gameplay_common::game::Progress,
};
pub(crate) fn with_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    let root = crate::prepared_test_root::prepared_root(&[]);
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.game_dir = Some(
        std::path::PathBuf::from(std::env::var_os("SUNRISE_HOME").unwrap())
            .join(format!("h114-{:?}", std::thread::current().id())),
    );
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);

        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command(lp, "difficulty normal"));
        assert!(game.run_command(lp, "forceload add 0 0"));
        for (x, z) in [(0, 1), (1, 0), (1, 1)] {
            lp.common
                .lv
                .world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(x, z))
                .unwrap();
        }
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)));
        lp.common.pl.creative = true;
        assert!(game.run_command(lp, "fill 0 199 0 31 199 31 stone"));
        assert!(game.run_command(
            lp,
            "summon pig 13.5 200 2.5 {UUID:[I;114,0,0,99],NoAI:1b,NoGravity:1b}"
        ));
        lp.common.lv.world.random.get_mut().set_seed(114);
    });
    test(&mut game);
}
pub(crate) fn start_events() {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|v| *v.borrow_mut() = Some(Vec::new()));
}
pub(crate) fn take_shots() -> Vec<(&'static str, [f64; 3], Option<Who>)> {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS.with(|v| {
        std::mem::take(v.borrow_mut().as_mut().unwrap())
            .into_iter()
            .filter(|e| e.0 == "minecraft:projectile_shoot")
            .collect()
    })
}
pub(crate) fn stop_events() {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|v| *v.borrow_mut() = None);
}
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}
pub(crate) fn owner(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> u32 {
    let key = lp
        .common
        .lv
        .store
        .by_uuid(sunrise_sim::lan::playerdata::ints_uuid([114, 0, 0, 99]))
        .and_then(|occupant| occupant.entity_key())
        .filter(|key| lp.common.lv.bodies.mobs.contains(*key))
        .unwrap();
    lp.common.lv.store.base(key).unwrap().id.get()
}

#[test]
#[ignore = "daily"]
fn loaded_arrow_first_tick_dispatches_once_with_its_real_owner() {
    with_game(|game| {
        game.with_turn(|game, lp| {
        let owner = owner(game, lp);
        // Already-shot is an independent silent control before the old failure.
        for (n, flag) in [(1, Some(1)), (2, None), (3, Some(0))] {
            let extra = flag
                .map(|f| format!(",HasBeenShot:{f}b"))
                .unwrap_or_default();
            assert!(game.run_command(lp, &format!("summon arrow 6.5 201.5 10.5 {{UUID:[I;114,0,0,{n}],NoGravity:1b,Motion:[0d,0d,0d],Owner:[I;114,0,0,99]{extra}}}")));
            let key = lp
                .common
                .lv
                .store
                .by_uuid(sunrise_sim::lan::playerdata::ints_uuid([114, 0, 0, n]))
                .and_then(|occupant| occupant.entity_key())
                .unwrap();
            let id = lp.common.lv.store.base(key).unwrap().id.get();
            let p = lp.common.lv.bodies.projectiles.get(key).unwrap();
            let base = lp.common.lv.store.base(key).unwrap();
            assert_eq!(p.owner_ref.as_ref().map(|o| sunrise_sim::store::base::u128_to_uuid(o.uuid())), Some([114, 0, 0, 99]));
            assert_eq!(p.arrow.as_ref().unwrap().has_been_shot, flag == Some(1));
            assert!(p.no_gravity);
            assert_eq!(base.velocity, Vec3::ZERO);
            start_events();
            game.tick_projectiles(lp).unwrap();
            let key = entity_key(lp, id).unwrap();
            let p = lp.common.lv.bodies.projectiles.get(key).unwrap();
            let base = lp.common.lv.store.base(key).unwrap();
            assert!(p.arrow.as_ref().unwrap().has_been_shot);
            assert_eq!(base.position(), Vec3::new(6.5, 201.5, 10.5));
            assert_eq!(base.velocity, Vec3::ZERO);
            let first = take_shots();
            game.tick_projectiles(lp).unwrap();
            let second = take_shots();
            stop_events();
            assert!(second.is_empty(), "no repeated shot on tick2");
            let expected = if flag == Some(1) {
                Vec::new()
            } else {
                vec![(
                    "minecraft:projectile_shoot",
                    [6.5, 201.5, 10.5],
                    Some(Who::Mob(owner)),
                )]
            };
            assert_eq!(first, expected, "actual first tick, input={flag:?}");
            assert!(game.run_command(lp, &format!(
                "kill {}",
                sunrise_protocol::crypto::uuid_string(sunrise_sim::lan::playerdata::ints_uuid([
                    114, 0, 0, n
                ]))
            )));
        }
    })
    });
}
pub(crate) fn natural(kind: &str) {
    with_game(|game| {
        game.with_turn(|game, lp| {
        let shooter = owner(game, lp);
        match kind {
            "bow"=>{
                assert!(game.run_command(lp, "item replace entity @s weapon.mainhand with bow"));
                assert!(game.run_command(lp, "item replace entity @s hotbar.1 with arrow 4"));
            },
            "crossbow"=>assert!(game.run_command(lp, "item replace entity @s weapon.mainhand with crossbow[charged_projectiles=[{id:\"minecraft:arrow\",count:1}]]")),
            _=>{}
        }
        let clock = game.level_data.game_time;
        start_events();
        match kind {
            "bow" => {
                let bow = game.held(&lp.common).unwrap().clone();
                game.release_bow(lp, &bow, 20);
            }
            "crossbow" => {
                let bow = game.held(&lp.common).unwrap().clone();
                assert!(game.use_crossbow(lp, &bow));
            }
            "mob" => {
                let p = Projectile::new(
                    ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    Vec3::new(6.5, 201.5, 6.5),
                    Some(Who::Mob(shooter)),
                );
                game.launch_mob_projectile(
                    lp,
                    p,
                    Vec3::new(0.0, 0.0, 1.0),
                    sunrise_sim::save::Constructed::from_random(EntityRandom::own(
                        LegacyRandom::new(0),
                    )),
                );
            }
            _ => unreachable!(),
        }
        assert_eq!(lp.common.lv.bodies.projectiles.iter().len(), 1, "real launch {kind}");
        let (key, p) = lp.common.lv.bodies.projectiles.iter().next().unwrap();
        let id = lp.common.lv.store.base(key).unwrap().id.get();
        assert!(id > 0);
        assert!(
            !p.arrow.as_ref().unwrap().has_been_shot,
            "saved pre-tick state"
        );
        let launch = take_shots();
        game.tick_projectiles(lp).unwrap();
        let key = entity_key(lp, id).unwrap();
        let p = lp.common.lv.bodies.projectiles.get(key).unwrap();
        assert!(p.arrow.as_ref().unwrap().has_been_shot);
        let position = lp.common.lv.store.base(key).unwrap().position();
        let at = [position.x, position.y, position.z];
        let first = take_shots();
        game.tick_projectiles(lp).unwrap();
        let second = take_shots();
        stop_events();
        assert_eq!(
            game.level_data.game_time, clock,
            "fixture directly invokes actual projectile ticks; runtime clocks independently admitted"
        );
        println!("H114_RNG {kind} {}", lp.common.lv.world.random.get_mut().next_long());
        assert_eq!(
            [launch.len(), first.len(), second.len()],
            [0, 1, 0],
            "actual launch/tick1/tick2 counts {kind}"
        );
        assert_eq!(
            first[0],
            (
                "minecraft:projectile_shoot",
                at,
                Some(if kind == "mob" {
                    Who::Mob(shooter)
                } else {
                    Who::Player
                })
            )
        );
    });
    });
}
#[test]
#[ignore = "daily"]
fn bow_launch_uses_only_the_first_tick_event() {
    natural("bow")
}
#[test]
#[ignore = "daily"]
fn crossbow_launch_uses_only_the_first_tick_event() {
    natural("crossbow")
}
#[test]
#[ignore = "daily"]
fn mob_launch_uses_only_the_first_tick_event() {
    natural("mob")
}
#[test]
#[ignore = "daily"]
fn rocket_posts_only_on_its_first_tick() {
    with_game(|game| {
        game.with_turn(|game, lp| {
        assert!(game.run_command(lp, "item replace entity @s weapon.mainhand with crossbow[charged_projectiles=[{id:\"minecraft:firework_rocket\",count:1}]]"));
        start_events();
        let bow = game.held(&lp.common).unwrap().clone();
        assert!(game.use_crossbow(lp, &bow));
        assert_eq!(lp.common.lv.bodies.rockets.iter().len(), 1);
        assert!(take_shots().is_empty(), "no rocket shot before its tick");
        let rocket = lp.common.lv.bodies.rockets.iter().next().unwrap().0;
        game.tick_rocket_body(lp, rocket).unwrap();
        assert_eq!(take_shots().len(), 1, "rocket first tick");
        game.tick_rocket_body(lp, rocket).unwrap();
        assert!(take_shots().is_empty(), "no repeated rocket shot");
        stop_events();
    })
    });
}
#[test]
#[ignore = "daily"]
fn finish_hit_dispatches_once_and_the_next_tick_does_not_repeat_it() {
    with_game(|game| {
        game.with_turn(|game, lp| {
        assert!(game.run_command(lp, "summon arrow 6.5 201.5 10.5 {UUID:[I;114,0,0,20],NoGravity:1b,Motion:[0d,0d,0d],Owner:[I;114,0,0,99]}"));
        let key = lp.common.lv.bodies.projectiles.iter().last().unwrap().0;
        let mut arrow = lp.common.lv.bodies.projectiles.remove(key).unwrap();
        let owner = owner(game, lp);
        assert_eq!(arrow.owner_ref.as_ref().map(|o| sunrise_sim::store::base::u128_to_uuid(o.uuid())), Some([114, 0, 0, 99]));
        // Resolve through the actual registered owner, as tick_projectiles does.
        let uuid = sunrise_sim::store::base::u128_to_uuid(arrow.owner_ref.as_ref().unwrap().uuid());
        arrow.owner = game.mob_by_uuid(lp, uuid).map(Who::Mob);
        assert_eq!(arrow.owner, Some(Who::Mob(owner)));
        assert!(!arrow.arrow.as_ref().unwrap().has_been_shot);
        let id = lp.common.lv.store.base(key).unwrap().id.get();
        start_events();
        game.finish_arrow_hit(lp, key, arrow, sunrise_sim::entities::arrows::EntityHit::Deflected);
        let first = take_shots();
        assert!(
            lp.common.lv
                .bodies
                .projectiles
                .get(entity_key(lp, id).unwrap())
                .unwrap()
                .arrow
                .as_ref()
                .unwrap()
                .has_been_shot
        );
        game.tick_projectiles(lp).unwrap();
        assert!(take_shots().is_empty());
        stop_events();
        assert_eq!(
            first,
            vec![(
                "minecraft:projectile_shoot",
                [6.5, 201.5, 10.5],
                Some(Who::Mob(owner))
            )]
        );
    });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
