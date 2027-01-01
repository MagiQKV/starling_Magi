//! A spawn egg used on a mob of its own kind: `Mob.checkAndHandleImportantInteractions`
//! answers `SUCCESS_SERVER` for it, so `Mob.interact` posts `ENTITY_INTERACT` with the
//! player as its source, at the mob. The offspring is `getBreedOffspring(level, this)`,
//! so a mooshroom's 1-in-1024 colour flip is rolled with the parent as its own mate.
#![cfg(feature = "client")]
use sunrise_core::geometry::Vec3;
use sunrise_core::random::{LegacyRandom, RandomSource};
use sunrise_gameplay_common::game::InteractTarget;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::{Mob, Species, Who};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

#[allow(unused_imports)]
pub(crate) use crate::game::client_side::creatures_client::spawn_egg_mob_tests::game;

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

pub(crate) fn spawn(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: &str,
    id: u32,
    at: [f64; 3],
) {
    sunrise_gameplay::game::server_side::creatures_server::projectile_targets_tests::clear_entities(
        game, lp,
    );
    let kind = game.res.mob_types().get(kind).unwrap().clone();
    let mob = Mob::new(kind, 0.0);
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        Vec3::new(at[0], at[1], at[2]),
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob);
}

pub(crate) fn target(id: u32) -> Option<InteractTarget> {
    Some(InteractTarget {
        id: id as i32,
        location: [0.0, 1.0, 0.0],
    })
}

pub(crate) fn watch() {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|events| *events.borrow_mut() = Some(Vec::new()));
}

pub(crate) fn posted() -> Vec<(&'static str, [f64; 3], Option<Who>)> {
    sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
        .with(|events| std::mem::take(events.borrow_mut().as_mut().unwrap()))
}

#[test]
#[ignore = "daily"]
fn an_egg_used_on_a_mob_posts_entity_interact() {
    let mut resources = None;
    let mut game = game(&mut resources);
    watch();
    game.with_turn(|game, lp| {
        spawn(game, lp, "minecraft:cow", 7, [2.5, 64.0, 2.5]);
        lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:cow_spawn_egg", 1));
        assert!(game.interact_mob(lp, target(7)).unwrap());
        // `Mob.interact`: `this.gameEvent(GameEvent.ENTITY_INTERACT, player)` at
        // `this.position`.
        assert_eq!(
            posted(),
            vec![(
                "minecraft:entity_interact",
                [2.5, 64.0, 2.5],
                Some(Who::Player)
            )]
        );
        let babies = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter(|(_, m)| m.species() == Species::Cow && m.is_baby())
            .count();
        assert_eq!(babies, 1, "the egg's baby");
        // A click that consumes nothing (a stick on a cow) posts nothing.
        spawn(game, lp, "minecraft:cow", 8, [2.5, 64.0, 2.5]);
        lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:stick", 1));
        assert!(!game.interact_mob(lp, target(8)).unwrap());
        assert!(posted().is_empty());
        sunrise_gameplay_common::game::side_ops::events::TEST_POSTED_EVENTS
            .with(|events| *events.borrow_mut() = None);
    });
}

#[test]
#[ignore = "daily"]
fn a_mooshroom_egg_child_rolls_the_colour_flip() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // `MushroomCow.getBreedOffspring(level, this)` on the egg path: the mate is
    // the parent, so `nextInt(1024) == 0` always changes the colour, and every
    // other roll spends the coin flip that can only pick the same colour.
    let flip = (0..)
        .find(|&s| LegacyRandom::new(s).next_int_bound(1024).unwrap() == 0)
        .unwrap();
    let keep = (0..)
        .find(|&s| LegacyRandom::new(s).next_int_bound(1024).unwrap() != 0)
        .unwrap();
    game.with_turn(|game, lp| {
        for (seed, parent) in [(flip, 0), (flip, 1), (keep, 0), (keep, 1)] {
            spawn(game, lp, "minecraft:mooshroom", 9, [2.5, 64.0, 2.5]);
            let key = entity_key(lp, 9).unwrap();
            lp.common.lv.bodies.mobs.get_mut(key).unwrap().extra.variant = parent;
            lp.common.lv.bodies.mobs.get_mut(key).unwrap().random = LegacyRandom::new(seed);
            lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:mooshroom_spawn_egg", 1));
            assert!(game.interact_mob(lp, target(9)).unwrap());
            let child_key = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .map(|(key, _)| key)
                .find(|key| lp.common.lv.store.base(*key).unwrap().id.get() != 9)
                .expect("the egg's baby");
            let child = lp.common.lv.bodies.mobs.get(child_key).unwrap();
            assert_eq!(child.species(), Species::Mooshroom);
            assert!(child.is_baby(), "seed {seed}");
            let flipped = seed == flip;
            let expected = if flipped { 1 - parent } else { parent };
            assert_eq!(
                child.extra.variant, expected,
                "seed {seed}, parent colour {parent}"
            );
            // The parent's own random rolled it: `nextInt(1024)`, then the coin
            // flip when the colour stayed.
            let mut rolled = LegacyRandom::new(seed);
            let _ = rolled.next_int_bound(1024).unwrap();
            if !flipped {
                let _ = rolled.next_boolean();
            }
            assert_eq!(
                lp.common.lv.bodies.mobs.get(key).unwrap().random.state(),
                rolled.state(),
                "seed {seed}: the draws"
            );
        }
    })
}
