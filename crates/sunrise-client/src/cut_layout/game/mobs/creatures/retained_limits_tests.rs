use mod_api::EntityId;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_core::geometry::Vec3;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};
use {
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

pub(crate) const ZOMBIE: u32 = 71;
pub(crate) const TARGET_GUEST: u32 = 12;
pub(crate) const OTHER_GUEST: u32 = 13;

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

#[test]
#[ignore = "daily"]
fn pending_pushes_deliver_once_and_do_not_cross_world_reset() {
    if run_fresh_cases(
        "cut_layout::game::creatures::retained_limits_tests::pending_pushes_deliver_once_and_do_not_cross_world_reset",
        "SUNRISE_PENDING_MOB_PUSHES_CASE",
        &["delivery-and-reset"],
    ) {
        return;
    }

    with_game(|game| {
        game.with_turn(|game, lp| {
            const RECIPIENT: u32 = 72;
            const BYSTANDER: u32 = 73;
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mob = |id: u32, x| {
                let m = Mob::new(kind.clone(), 0.0);
                let base = EntityBase::new(
                    EntityId::new(id).unwrap(),
                    m.kind.type_key,
                    [0, 0, 0, id as i32],
                    Vec3::new(x, 80.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                (base, m)
            };
            let velocity = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                            lp: &sunrise_gameplay::game::server_side::ServerTurn,
                            id| {
                let key = entity_key(lp, id).unwrap();
                lp.common.lv.store.base(key).unwrap().velocity
            };

            // Only test delivery of already accepted pushes: skip ordinary mob travel in
            // the unloaded chunk so drag and new pushes cannot obscure the impulses.
            assert!(!lp.common.lv.world.loaded(64, 0));
            let (base, m) = mob(BYSTANDER, 64.5);
            game.admit_new_mob(lp, base, ColdBase::new(), m);
            let (base, m) = mob(RECIPIENT, 65.5);
            game.admit_new_mob(lp, base, ColdBase::new(), m);
            let pushes = &mut lp.lv.mob_outputs.pushes;
            pushes.push(RECIPIENT, Vec3::new(0.25, 0.0, 0.0));
            pushes.push(RECIPIENT, Vec3::new(0.0, 0.0, -0.125));

            let expected = Vec3::new(0.25, 0.0, -0.125);
            for tick in ["delivery", "next tick"] {
                game.tick_creature_entities(lp).unwrap();
                assert_eq!(
                    velocity(game, lp, RECIPIENT),
                    expected,
                    "{tick}: lost or replayed push"
                );
                assert_eq!(
                    velocity(game, lp, BYSTANDER),
                    Vec3::ZERO,
                    "{tick}: wrong recipient"
                );
            }

            lp.lv
                .mob_outputs
                .pushes
                .push(RECIPIENT, Vec3::new(-0.125, 0.0, 0.0));
            game.clear_entities(lp);
            let (base, m) = mob(RECIPIENT, 66.5);
            game.admit_new_mob(lp, base, ColdBase::new(), m);
            game.tick_creature_entities(lp).unwrap();
            assert_eq!(
                velocity(game, lp, RECIPIENT),
                Vec3::ZERO,
                "a queued push crossed the world reset to a reused ID"
            );
        });
    });
}

pub(crate) struct PanicInMovement(pub(crate) Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for PanicInMovement {
    fn living_speed(
        &self,
        _: &dyn mod_api::LoopContext,
        event: &mut mod_api::LivingSpeedEvent<'_>,
    ) {
        if event.entity == ZOMBIE {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("zombie speed listener failed");
        }
    }
}

pub(crate) struct ObserveMovement(pub(crate) Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for ObserveMovement {
    fn living_speed(
        &self,
        _: &dyn mod_api::LoopContext,
        event: &mut mod_api::LivingSpeedEvent<'_>,
    ) {
        if event.entity == ZOMBIE {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}
