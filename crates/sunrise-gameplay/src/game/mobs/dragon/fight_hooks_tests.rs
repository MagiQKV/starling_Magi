//! The End fight's hooks and its level reads and writes (`EnderDragonFight`).
use super::*;
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
use mod_api::{
    DragonFightState, DragonFightTickEvent, DragonFightWonEvent, DragonRespawnStage,
    DragonRespawnStageEvent, EndCrystalDestroyedEvent, Flow, Hooks, Host, ServerHost,
};
use std::sync::{Arc, Mutex};
use sunrise_gameplay_common::game::{
    Dim, SideGame as _, native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
};
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::FamilyBody,
};

fn admit_crystal(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
    at: Vec3,
) {
    let crystal = Crystal::new(id, at, false, 0);
    let kind = mod_api::__private::entity_types::END_CRYSTAL;
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    let bounds = crystal.bounds();
    crate::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        FamilyBody::for_kind(kind),
        &[],
        true,
        move |bodies, key| {
            bodies.crystals.insert(key, crystal);
        },
    )
    .unwrap();
}

#[derive(Default)]
struct Log {
    cancel: bool,
    ticks: usize,
    stages: Vec<DragonRespawnStage>,
    answer: Option<bool>,
    wins: Vec<(BlockPos, bool)>,
    crystals: Vec<(BlockPos, bool)>,
}

struct Probe(Arc<Mutex<Log>>);
#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn dragon_fight_tick(&self, _: &mut dyn ServerHost, _: &mut DragonFightTickEvent) -> Flow {
        let mut log = self.0.lock().unwrap();
        log.ticks += 1;
        if log.cancel {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
    fn dragon_respawn_stage(&self, _: &mut dyn ServerHost, event: &mut DragonRespawnStageEvent) {
        self.0.lock().unwrap().stages.push(event.stage);
    }
    fn end_crystal_destroyed(&self, _: &mut dyn ServerHost, event: &mut EndCrystalDestroyedEvent) {
        let mut log = self.0.lock().unwrap();
        log.crystals.push((event.pos, event.respawn_crystal));
    }
    fn dragon_fight_won(&self, _: &dyn Host, event: &mut DragonFightWonEvent) -> Option<bool> {
        let mut log = self.0.lock().unwrap();
        log.wins.push((event.egg_pos, event.previously_won));
        log.answer
    }
}

#[test]
#[ignore = "daily"]
fn the_end_fight_hooks_cancel_answer_and_hear_the_fight() {
    if run_fresh_cases(
        "game::server_side::dragon::fight_hooks_tests::the_end_fight_hooks_cancel_answer_and_hear_the_fight",
        "SUNRISE_DRAGON_FIGHT_HOOKS_CHILD",
        &["end"],
    ) {
        return;
    }
    let log = Arc::new(Mutex::new(Log::default()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "probe",
        Box::new(Probe(log.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                assert_eq!(
                    (lp.common.lv.dim() != Dim::End
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game.set_root_dim(lp, Dim::End).is_ok()),
                    Some(Dim::Overworld)
                );
                let level = game.level(lp, "minecraft:the_end").unwrap();
                assert_eq!(
                    level.dragon_fight(&game.at_ref(lp)),
                    Some(DragonFightState {
                        won: false,
                        previously_won: false,
                        respawn_stage: None,
                        alive_crystals: 0,
                    }),
                    "set up as the End opens"
                );
                let console_body = Box::new(PlayerMotion::new(
                    game.common.motion,
                    Vec3::new(0.5, 128.0, 0.5),
                ));
                game.with_console_body(lp, console_body, |game, lp| {
                    // The chunks `EnderDragonFight.isArenaLoaded` waits for.
                    {
                        let streaming = &mut lp.lv.streaming;
                        let world = &mut lp.common.lv.world;
                        for z in -2..=1 {
                            for x in -2..=1 {
                                streaming.insert_remote(world, Chunk::empty(x, z));
                            }
                        }
                    }

                    // Canceled ticks scan no players, so no dragon is made.
                    log.lock().unwrap().cancel = true;
                    for _ in 0..20 {
                        game.tick_fight(lp);
                    }
                    assert_eq!(log.lock().unwrap().ticks, 20);
                    assert!(
                        lp.common.lv.bodies.dragons.iter().next().is_none(),
                        "a canceled fight makes no dragon"
                    );
                    // `updatePlayers` every 20 ticks, then `findOrCreateDragon`.
                    log.lock().unwrap().cancel = false;
                    for _ in 0..20 {
                        game.tick_fight(lp);
                    }
                    assert!(
                        lp.common.lv.bodies.dragons.iter().next().is_some(),
                        "the fight made its dragon"
                    );
                    let fight = level.dragon_fight(&game.at_ref(lp)).unwrap();
                    assert!(!fight.won && !fight.previously_won);
                    assert_eq!(fight.respawn_stage, None);
                    assert!(
                        !level.dragon_fight_try_respawn(&mut game.at(lp)),
                        "no respawn while unwon"
                    );

                    // The first win with no answer: vanilla's egg on top of the podium's pillar
                    // (origin to origin + 3), the MOTION_BLOCKING height of the column.
                    let origin = [0, 70, 0];
                    game.set_exit_portal(lp, origin);
                    game.dragon_killed(lp);
                    let egg = BlockPos::new(0, origin[1] + 4, 0);
                    assert_eq!(log.lock().unwrap().wins, [(egg, false)]);
                    assert_eq!(
                        &*game.block_name_at(lp, [0, egg.y, 0]),
                        "minecraft:dragon_egg"
                    );
                    let air = game
                        .common
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:air")
                        .unwrap();
                    let _ = game.level_set(lp, [0, egg.y, 0], air);
                    // A later win places none unless a listener answers.
                    game.dragon_killed(lp);
                    assert_eq!(&*game.block_name_at(lp, [0, egg.y, 0]), "minecraft:air");
                    log.lock().unwrap().answer = Some(true);
                    game.dragon_killed(lp);
                    assert_eq!(
                        &*game.block_name_at(lp, [0, egg.y, 0]),
                        "minecraft:dragon_egg"
                    );
                    assert_eq!(log.lock().unwrap().wins[1..], [(egg, true), (egg, true)]);
                    assert_eq!(
                        level.dragon_fight(&game.at_ref(lp)),
                        Some(DragonFightState {
                            won: true,
                            previously_won: true,
                            respawn_stage: None,
                            alive_crystals: lp.lv.fight.alive_crystals,
                        })
                    );

                    // A crystal on each side of the exit portal: `tryRespawn` starts.
                    let mut ids = Vec::new();
                    for [dx, dz] in [[0, -1], [0, 1], [-1, 0], [1, 0]] {
                        game.server.next_entity += 1;
                        ids.push(game.server.next_entity);
                        let at = Vec3::new(
                            f64::from(origin[0] + dx * 3) + 0.5,
                            f64::from(origin[1] + 1),
                            f64::from(origin[2] + dz * 3) + 0.5,
                        );
                        let id = game.server.next_entity;
                        admit_crystal(game, lp, id, at);
                    }
                    assert!(level.dragon_fight_try_respawn(&mut game.at(lp)));
                    assert!(
                        !level.dragon_fight_try_respawn(&mut game.at(lp)),
                        "one respawn at a time"
                    );
                    assert_eq!(log.lock().unwrap().stages, [DragonRespawnStage::Start]);
                    let fight = level.dragon_fight(&game.at_ref(lp)).unwrap();
                    assert_eq!(fight.respawn_stage, Some(DragonRespawnStage::Start));
                    // Destroying one aborts it, and the listener hears it after.
                    game.kill_crystal(lp, ids[0]);
                    let first = BlockPos::new(origin[0], origin[1] + 1, origin[2] - 3);
                    assert_eq!(log.lock().unwrap().crystals, [(first, true)]);
                    assert_eq!(
                        level.dragon_fight(&game.at_ref(lp)).unwrap().respawn_stage,
                        None
                    );
                    assert!(level.dragon_fight_reset_spike_crystals(&mut game.at(lp)));

                    // A crystal destroyed outside the End is no fight's.
                    let _ = (lp.common.lv.dim() != Dim::Overworld
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game.set_root_dim(lp, Dim::Overworld).is_ok());
                    assert!(
                        !level.dragon_fight_reset_spike_crystals(&mut game.at(lp)),
                        "the End is parked"
                    );
                    assert!(
                        level.dragon_fight(&game.at_ref(lp)).is_some(),
                        "read while parked"
                    );
                    game.server.next_entity += 1;
                    let stray = game.server.next_entity;
                    admit_crystal(game, lp, stray, Vec3::new(0.5, 64.0, 0.5));
                    game.kill_crystal(lp, stray);
                    assert_eq!(log.lock().unwrap().crystals.len(), 1);
                })
            });
        });
    });
}
