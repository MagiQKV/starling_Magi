use mod_api::EntityId;
use std::sync::atomic::Ordering;
use sunrise_core::geometry::Vec3;
use sunrise_core::random::{EntityRandom, LegacyRandom};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    key::EntityKey,
};
use sunrise_sim::thrown_trident::ThrownTrident;
use {
    crate::game::server_side::native_projectiles::impact_probe::Action,
    crate::game::server_side::native_projectiles::impact_probe::with_probe,
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
};

/// The key of the live trident with wire id 71.
pub(crate) fn trident_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(71)?)?.entity_key()
}

pub(crate) fn aim_trident_at_wall(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> mod_api::EntityRef {
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    lp.common.lv.world.set(2, 64, 0, stone).unwrap();
    let at = Vec3::new(0.5, 64.5, 0.5);
    let mut base = EntityBase::new(
        EntityId::new(71).unwrap(),
        mod_api::__private::entity_types::TRIDENT,
        [0, 0, 0, 71],
        at,
        DEFAULT_MAX_AIR,
    );
    base.velocity = Vec3::new(4.0, 0.0, 0.0);
    let mut t = ThrownTrident::remote(at, 0.0, 0.0);
    t.owner = 7;
    t.left_owner = true;
    t.has_been_shot = false;
    game.spawn_trident(lp, base, t, EntityRandom::own(LegacyRandom::new(0)));
    game.native_joins_skip(lp);
    game.entity(lp, 71).unwrap()
}

#[test]
#[ignore = "daily"]
fn an_already_discarded_trident_is_not_ticked_before_sweep() {
    const CASE: &str = "SUNRISE_TRIDENT_DISCARD_BEFORE_TICK_CASE";
    if run_fresh_cases(
        "cut_layout::game::server_side::trident::impact_tests::an_already_discarded_trident_is_not_ticked_before_sweep",
        CASE,
        &["committed", "journaled"],
    ) {
        return;
    }
    let journaled = std::env::var(CASE).as_deref() == Ok("journaled");
    with_probe(Action::Allow, true, |game, observed| {
        game.with_turn(|game, lp| {
            let handle = aim_trident_at_wall(game, lp);
            let scope = game.storage_scope_guard(lp, journaled);
            let actor = &mut *scope.game;
            let slp = &mut *scope.lp;
            assert!(actor.entity_discard(slp, handle));
            assert!(actor.entity(slp, 71).is_none());
            let key = trident_key(slp).unwrap();
            let read = |slp: &sunrise_gameplay::game::server_side::ServerTurn| {
                (
                    slp.common.lv.bodies.tridents.get(key).unwrap().age,
                    slp.common.lv.store.base(key).unwrap().position(),
                )
            };
            let (age, at) = read(slp);
            actor.tick_trident_body(slp, key).unwrap();
            assert_eq!(read(slp), (age, at));
            assert!(observed.hits.lock().unwrap().is_empty());
            assert_eq!(observed.lands.load(Ordering::Relaxed), 0);
            scope.close(true);
            game.native_removals_flush(lp);
            assert!(lp.common.lv.bodies.tridents.iter().len() == 0);
            assert_eq!(*observed.leaves.lock().unwrap(), [71]);
        });
    });
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
