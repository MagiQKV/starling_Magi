//! Test pending children through real splitting and breeding with a native listener.

use super::pending_birth_tests::{SPLIT_DISPLACEMENT, YAWS, find};
use mod_api::{BabyEntitySpawnEvent, Flow, Hooks, MobSplitEvent, ServerHost};
use sunrise_gameplay_common::game::commands_common::Target;
use {
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

#[path = "pending_birth_matrix_tests/fixture.rs"]
pub(crate) mod fixture;

pub(crate) struct Native;
#[mod_api::__subscriptions]
impl Hooks for Native {
    fn mob_split(&self, host: &mut dyn ServerHost, event: &mut MobSplitEvent<'_>) -> Flow {
        fixture::mob_split(host, event)
    }
    fn baby_entity_spawn(
        &self,
        host: &mut dyn ServerHost,
        event: &mut BabyEntitySpawnEvent<'_>,
    ) -> Flow {
        fixture::baby_entity_spawn(host, event)
    }
}

#[allow(unused_imports)]
pub(crate) use sunrise_gameplay::game::server_side::creatures_server::pending_birth_matrix_tests::split;

#[allow(unused_imports)]
pub(crate) use sunrise_gameplay::game::server_side::creatures_server::pending_birth_matrix_tests::breed;

fn kid_bases(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Vec<sunrise_sim::store::base::EntityBase> {
    use sunrise_gameplay::game::server_side::creatures_server::pending_birth_matrix_tests::AT;
    let lv = &lp.common.lv;
    lv.bodies
        .mobs
        .iter()
        .filter_map(|(key, _)| lv.store.base(key).copied())
        .filter(|base| {
            let at = base.position();
            (at.x, at.y, at.z) != (AT[0], AT[1], AT[2])
        })
        .collect()
}

fn kid_xs(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> Vec<f64> {
    kid_bases(lp).iter().map(|base| base.position().x).collect()
}

pub(crate) fn matrix(mods: mod_api::Mods) {
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                // No change: the vanilla three, in order.
                let kids = split(game, lp, 0);
                assert_eq!(kids.len(), 3);
                assert!(kids.iter().all(|k| k.extra.size == 2));
                assert_eq!(kid_bases(lp)[0].yaw, YAWS[0]);
                // Cancel: none.
                assert!(split(game, lp, 1).is_empty());
                // Edit A, remove B, append D: [A, C, D].
                let kids = split(game, lp, 2);
                let xs = kid_xs(lp);
                assert_eq!(kids.len(), 3);
                assert_eq!(kid_bases(lp)[0].yaw, 90.0);
                assert_eq!(kid_bases(lp)[1].yaw, YAWS[2]);
                assert_eq!(xs[1].to_bits(), (10.0 - SPLIT_DISPLACEMENT).to_bits());
                assert_eq!(
                    (xs[2], kid_bases(lp)[2].yaw, kids[2].extra.size),
                    (3.0, 12.0, 2)
                );
                // Replace C with E (and round-trip insert/remove at index 0).
                let kids = split(game, lp, 3);
                let xs = kid_xs(lp);
                assert_eq!(kids.len(), 3);
                assert_eq!(kid_bases(lp)[0].yaw, YAWS[0]);
                assert_eq!(kids[2].kind.id, "minecraft:magma_cube");
                assert_eq!((xs[2], kid_bases(lp)[2].yaw), (8.0, 33.0));
                // Invalid inputs (NaN pos, unknown kind, wrong dimension, out-of-bounds insert/replace,
                // NaN move -> six Invalid=4 digits) refuse cleanly while the unbounded list grows to 70.
                let kids = split(game, lp, 4);
                assert_eq!(kids.len(), 70);
                assert_eq!(kid_bases(lp)[0].yaw, 444_444.0);
                // Clearing the list spawns no children.
                assert!(split(game, lp, 5).is_empty());

                // Breeding: untouched baby.
                let (_, _, child) = breed(game, lp, 0);
                assert_eq!(find(game, lp, child.unwrap()).extra.age, -24000);
                // Veto (mode 1): no child, both parents reset to age 6000 and in_love 0.
                let (parent, partner, child) = breed(game, lp, 1);
                assert_eq!(child, None);
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .iter()
                        .all(|(_, m)| m.extra.age >= 0)
                );
                assert_eq!(find(game, lp, parent).extra.age, 6000);
                assert_eq!(find(game, lp, parent).extra.in_love, 0);
                assert_eq!(find(game, lp, partner).extra.age, 6000);
                assert_eq!(find(game, lp, partner).extra.in_love, 0);
                // Uncanceled empty slot (mode 3): no child, parents are NOT cooled down.
                let (parent, partner, child) = breed(game, lp, 3);
                assert_eq!(child, None);
                assert!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .iter()
                        .all(|(_, m)| m.extra.age >= 0)
                );
                assert_eq!(find(game, lp, parent).extra.age, 0);
                assert_eq!(find(game, lp, parent).extra.in_love, 600);
                assert_eq!(find(game, lp, partner).extra.age, 0);
                assert_eq!(find(game, lp, partner).extra.in_love, 600);
                // Replace with a pig baby; post-event snap puts it at parent's position with yaw 0,
                // and a detached second baby dropped without attaching never joins.
                let (parent_id, _, child) = breed(game, lp, 2);
                let parent = find(game, lp, parent_id);
                let pig = find(game, lp, child.unwrap());
                assert_eq!(pig.kind.id, "minecraft:pig");
                assert!(pig.extra.age < 0);
                assert_eq!(pig.position, parent.position);
                assert_eq!(pig.base.yaw, 0.0);
                assert_eq!(pig.base.pitch, 0.0);
                assert!(
                    game.tags_of(lp, Target::Mob(pig.id))
                        .iter()
                        .any(|t| t == "replaced_pig")
                );
                assert_eq!(lp.common.lv.bodies.mobs.iter().len(), 3);
                // A grown replacement is accepted: `Animal.spawnChildFromBreeding` calls
                // `setBaby(true)` on whatever child the event leaves.
                let (_, _, child) = breed(game, lp, 4);
                let baby = find(game, lp, child.unwrap());
                assert_eq!(baby.kind.id, "minecraft:pig");
                assert_eq!(baby.extra.age, -24000);
                assert_eq!(baby.base.yaw, 0.0);
                assert!(
                    game.tags_of(lp, Target::Mob(baby.id))
                        .iter()
                        .any(|t| t == "grown_pig")
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn native_pending_children_shared_matrix() {
    if run_fresh_cases(
        "cut_layout::game::creatures::pending_birth_matrix_tests::native_pending_children_shared_matrix",
        "SUNRISE_PENDING_CHILDREN_MATRIX",
        &["native"],
    ) {
        return;
    }
    matrix(
        vec![mod_api::ModEntry::new(
            "pending_children_fixture",
            Box::new(Native),
        )]
        .into(),
    );
}
