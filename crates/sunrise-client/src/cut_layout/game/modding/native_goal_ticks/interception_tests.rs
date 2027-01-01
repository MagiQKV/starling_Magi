//! Installed native listeners intercept the AI setter through the real server host.
use mod_api::{EntityId, EntityRef, Incarnation, LivingRef};
use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_sim::mobs;
use sunrise_sim::mobs::Mob;
use sunrise_sim::mobs::Who;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

#[derive(Clone, Copy, Default)]
enum Decision {
    #[default]
    Cancel,
    Replace(Option<LivingRef>),
}

type ObservedTarget = (u32, bool, Option<u32>);

#[derive(Default)]
struct Intercept {
    decision: Arc<Mutex<Decision>>,
    calls: Arc<Mutex<Vec<ObservedTarget>>>,
}

#[mod_api::sunrise_mod]
impl mod_api::Hooks for Intercept {
    fn living_change_target(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::LivingChangeTargetEvent<'_>,
    ) -> mod_api::Flow {
        // The actor is outside the game's mob collection during an AI tick. These reads must
        // use the tick's scoped backend, rather than accidentally consult Game.
        assert!(event.mob.living().health(host).is_some());
        if let Some(target) = event.original_target {
            assert!(target.health(host).is_some());
        }
        self.calls.lock().unwrap().push((
            event.mob.entity().id().get(),
            event.is_brain,
            event
                .original_target
                .map(|target| target.entity().id().get()),
        ));
        match *self.decision.lock().unwrap() {
            Decision::Cancel => return mod_api::Flow::Cancel,
            Decision::Replace(target) => *event.new_target = target,
        }
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn installed_native_listener_intercepts_ai_setter_and_preserves_species_effects() {
    let decision = Arc::new(Mutex::new(Decision::Cancel));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "target-interception",
        Box::new(Intercept {
            decision: decision.clone(),
            calls: calls.clone(),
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
                    .get("minecraft:iron_golem")
                    .unwrap()
                    .clone();
                let target_id: u32 = 9010;
                let target = Mob::new(kind, 0.0);
                let target_base = EntityBase::new(
                    EntityId::new(target_id).unwrap(),
                    target.kind.type_key,
                    [0, 0, 0, target_id as i32],
                    Vec3::new(2.0, 64.0, 0.0),
                    DEFAULT_MAX_AIR,
                );
                let target_synced = mobs::MobSyncedWork::for_mob(&target, None);
                let seen = [target.seen(
                    &target_base,
                    target_synced.read(),
                    &sunrise_sim::mobs::EmptyRides,
                    None,
                    game.items(),
                )];
                let epoch = game.native_lifecycle.epoch().unwrap();
                let replacement = LivingRef::new(EntityRef::new(
                    epoch,
                    EntityId::new(target_id).unwrap(),
                    Incarnation::ENTITY,
                ));
                game.admit_new_mob(lp, target_base, ColdBase::new(), target);
                let at = sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let world = at.mob_world_base(&seen);
                assert!(world.mob_hooks.is_some());
                assert!(world.goal_host.is_some());

                // Both paths use the installed dispatcher, with the brain flag
                // derived from the actor's species rather than supplied by a test.
                for (id, species, brain) in [
                    (9001, "minecraft:enderman", false),
                    (9002, "minecraft:breeze", true),
                ] {
                    let kind = game.res.mob_types().get(species).unwrap().clone();
                    let mut actor = Mob::new(kind, 0.0);
                    let mut actor_base = EntityBase::new(
                        EntityId::new(id).unwrap(),
                        actor.kind.type_key,
                        [0, 0, 0, id as i32],
                        Vec3::ZERO,
                        DEFAULT_MAX_AIR,
                    );
                    actor_base.tick_count = 321;
                    let actor_synced = mobs::MobSyncedWork::for_mob(&actor, None);
                    actor.set_target(&actor_base, actor_synced.read(), Some(Who::Mob(target_id)));
                    let flag_before = actor.extra.flag;
                    let counter_before = actor.extra.counter;
                    *decision.lock().unwrap() = Decision::Cancel;
                    assert_eq!(
                        actor.set_ai_target(&mut actor_base, actor_synced.read(), &world, None),
                        mobs::TargetChange::Keep
                    );
                    assert_eq!(actor.ai.target, Some(Who::Mob(target_id)));
                    assert_eq!(
                        (actor.extra.flag, actor.extra.counter),
                        (flag_before, counter_before)
                    );

                    *decision.lock().unwrap() = Decision::Replace(Some(LivingRef::new(
                        EntityRef::new(epoch, EntityId::new(99999).unwrap(), Incarnation::ENTITY),
                    )));
                    assert_eq!(
                        actor.set_ai_target(&mut actor_base, actor_synced.read(), &world, None),
                        mobs::TargetChange::Keep
                    );
                    assert_eq!(actor.ai.target, Some(Who::Mob(target_id)));
                    assert_eq!(
                        (actor.extra.flag, actor.extra.counter),
                        (flag_before, counter_before)
                    );

                    *decision.lock().unwrap() = Decision::Replace(None);
                    assert_eq!(
                        actor.set_ai_target(
                            &mut actor_base,
                            actor_synced.read(),
                            &world,
                            Some(Who::Mob(target_id))
                        ),
                        mobs::TargetChange::Set(None)
                    );
                    assert_eq!(actor.ai.target, None);
                    if !brain {
                        assert!(!actor.extra.flag);
                        assert_eq!(actor.extra.counter, 0);
                    }

                    *decision.lock().unwrap() = Decision::Replace(Some(replacement));
                    assert_eq!(
                        actor.set_ai_target(&mut actor_base, actor_synced.read(), &world, None),
                        mobs::TargetChange::Set(Some(Who::Mob(target_id)))
                    );
                    assert_eq!(actor.ai.target, Some(Who::Mob(target_id)));
                    if !brain {
                        assert!(actor.extra.flag);
                        assert_eq!(actor.extra.counter, 321);
                    }
                }
                assert_eq!(
                    *calls.lock().unwrap(),
                    [
                        (9001, false, None),
                        (9001, false, None),
                        (9001, false, Some(9010)),
                        (9001, false, None),
                        (9002, true, None),
                        (9002, true, None),
                        (9002, true, Some(9010)),
                        (9002, true, None),
                    ]
                );
            });
        });
    });
}

use sunrise_gameplay_common::game::tables::GameItems as _;
