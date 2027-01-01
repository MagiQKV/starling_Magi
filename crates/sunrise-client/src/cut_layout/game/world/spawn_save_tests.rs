//! Publishing spawn batches must not expose a partially published snapshot.
use super::*;
use mod_api::{EntityJoinLevelEvent, Flow, Hooks, ServerHost};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_core::geometry::Vec3;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

#[derive(Default)]
struct SaveOnSpawnJoin {
    calls: Arc<AtomicUsize>,
    succeeded: Arc<AtomicUsize>,
}
#[mod_api::sunrise_mod]
impl Hooks for SaveOnSpawnJoin {
    fn entity_join_level(
        &self,
        host: &mut dyn ServerHost,
        _: &mut EntityJoinLevelEvent<'_>,
    ) -> Flow {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if host.commands().run_command("save-all flush") {
            self.succeeded.fetch_add(1, Ordering::SeqCst);
        }
        Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn spawn_batches_refuse_saves_until_all_rows_are_published() {
    let root = PathBuf::from(std::env::var_os("SUNRISE_HOME").unwrap()).join("save-spawn-batch");
    std::fs::create_dir_all(&root).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let succeeded = Arc::new(AtomicUsize::new(0));
    visibility_unwind_tests::with_save_game(&root, |game| {
        game.with_turn(|game, lp| {
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
                "save-spawn-batch",
                Box::new(SaveOnSpawnJoin {
                    calls: calls.clone(),
                    succeeded: succeeded.clone(),
                }),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                mod_api::__private::mark_game_thread();
                let _lease = sunrise_gameplay_common::game::transactions::SaveGateLease::enter();
                for i in 1..=2u32 {
                    let id = game.take_entity_id();
                    let mob = sunrise_sim::mobs::Mob::new(kind.clone(), 0.0);
                    let base = EntityBase::new(
                        mod_api::EntityId::new(id).unwrap(),
                        mob.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::new(5.0 + f64::from(i), 64.0, 5.0),
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), mob);
                }
            });
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            assert_eq!(succeeded.load(Ordering::SeqCst), 0);
            assert_eq!(lp.common.lv.bodies.mobs.iter().len(), 2);
            lp.lv.save.0.flush().unwrap();
            assert!(lp.lv.save.0.load_entities(0, 0).unwrap().is_empty());
            game.save_game(lp).unwrap();
            assert_eq!(lp.lv.save.0.load_entities(0, 0).unwrap().len(), 2);
        });
    });
}
