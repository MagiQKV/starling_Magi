//! `Zombie.doHurtTarget`'s burn, through the game's mob event handling with
//! real resources: it rides a blow that hurt, on the local difficulty's chance.
use sunrise_core::random::LegacyRandom;
use sunrise_sim::mobs::{Who, ai::do_hurt_target, goals::Cx};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};
use sunrise_world::food::Difficulty;
use {
    crate::game::*,
    sunrise_gameplay_common::game::{Arc, Mob, PlayerMotion, Vec3, World},
};

fn with_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    let mut resources = None;
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
    let g = fixture.game_mut();
    g.with_turn(|g, lp| {
        g.options.dedicated = Some(Vec::new());
        g.replace_world_for_test(lp, World::new(g.res.facts().air, 1));
    });
    test(g);
}

/// One blow: a mob of `kind` holding `hand`, burning or not, its own random
/// seeded `seed`, on the level's `difficulty`; `landed` false puts the player
/// inside the hurt cooldown, where `hurtServer` refuses the blow
/// (`damageCooldownTime > 10` and no harder than the last hit).
type Case = (
    &'static str,
    Option<&'static str>,
    bool,
    i64,
    bool,
    Difficulty,
);

/// The fresh player starts with zero fire ticks, and each blow records its fire and the mob’s next random float.
fn blows(cases: &[Case]) -> Vec<(i32, f32)> {
    let mut out = Vec::new();
    let mut previous = None;
    with_game(|g| {
        g.with_turn(|g, lp| {
            for &(kind, hand, burning, seed, landed, difficulty) in cases {
                g.level_data.health_rules.difficulty = difficulty;
                if let Some(previous) = previous.take().and_then(|id| g.entity(lp, id)) {
                    assert!(g.entity_remove(lp, previous, mod_api::RemovalReason::Discarded));
                    g.native_removals_flush(lp);
                }
                // A whole player each blow: the earlier ones took health away.
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(g.motion, Vec3::new(0.5, 64.0, 0.5)));
                let p = lp.common.pl.player.as_mut().unwrap();
                p.entity_id = 77;
                if !landed {
                    p.health.hurt.cooldown = 20;
                    p.health.hurt.last_hurt = 100.0;
                }
                let type_ = g.res.mob_types().get(kind).unwrap().clone();
                let mut m = Mob::new(type_, 0.0);
                m.extra.set_main_hand(hand.map(Arc::from));
                m.random = LegacyRandom::new(seed);
                let id = g.take_entity_id();
                previous = Some(id);
                let mut base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    m.kind.type_key,
                    [0, 0, 0, id as i32],
                    Vec3::new(2.5, 64.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                base.fire_ticks = if burning { 100 } else { 0 };
                let key = g.admit_new_mob(lp, base, ColdBase::new(), m);
                // The mob out of the level while its own blow runs, as in its tick.
                let mut mob = lp.common.lv.bodies.mobs.remove(key).unwrap();
                let mut mob_base = *lp.common.lv.store.base(key).unwrap();
                let mut synced = sunrise_sim::mobs::MobSyncedWork::lend(
                    &mob_base,
                    lp.common.lv.store.cold(key).unwrap(),
                    lp.common.lv.store.body(key).unwrap(),
                )
                .unwrap();
                let mut test_level = sunrise_sim::health::TestLevel::new(0);
                let mut level = test_level.level();
                let mut events = Vec::new();
                {
                    let at = sunrise_gameplay::game::server_side::ServerAtRef { g: &*g, lp: &*lp };
                    let w = at.mob_world_base(&[]);
                    let mut cx = Cx {
                        base: &mut mob_base,
                        synced: &mut synced,
                        w: &w,
                        level: &mut level,
                        events: &mut events,
                    };
                    do_hurt_target(&mut mob, Who::Player, &mut cx);
                }
                lp.common.lv.bodies.mobs.insert(key, mob);
                g.handle_mob_events(lp, events).unwrap();
                out.push((
                    lp.common.pl.player.as_ref().unwrap().fire_ticks,
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(key)
                        .unwrap()
                        .random
                        .next_float(),
                ));
            }
        })
    });
    out
}

/// `Zombie.doHurtTarget`: a burning zombie with an empty main hand sets the
/// target of a blow that landed alight, for `2 * (int)effectiveDifficulty`
/// seconds, on `effectiveDifficulty * 0.3` of those blows. Every species that
/// extends `Zombie` has it, but a fire-immune one is never on fire. The level's effective difficulty is 1.5 on normal
/// and 2.25 on hard here (no chunk is inhabited and the clock is at zero), so
/// the chances are 0.45 and 0.675. java.util.Random's first nextFloat is
/// 0.0978928804397583 for seed 4096, 0.6392364501953125 for 1024 and
/// 0.7309677600860596 for 0, so each expected pair below is that seed's first
/// float where the chance was not drawn and its second where it was.
#[test]
#[ignore = "daily"]
fn a_burning_zombies_burn_rides_a_blow_that_landed() {
    let (normal, hard) = (Difficulty::Normal, Difficulty::Hard);
    let zombie = "minecraft:zombie";
    let cases: [Case; 13] = [
        // 1.5 * 0.3 > 0.098: 2 * (int)1.5 s of fire, 2 * (int)2.25 s on hard.
        (zombie, None, true, 4096, true, normal),
        (zombie, None, true, 4096, true, hard),
        // 1.5 * 0.3 < 0.639 < 2.25 * 0.3: the same draw misses on normal and
        // burns on hard.
        (zombie, None, true, 1024, true, normal),
        (zombie, None, true, 1024, true, hard),
        // Every zombie has the burn, bare handed.
        ("minecraft:husk", None, true, 4096, true, normal),
        ("minecraft:drowned", None, true, 4096, true, normal),
        ("minecraft:zombie_villager", None, true, 4096, true, normal),
        // But a zombified piglin is fire immune, so never `isOnFire`
        // (`Entity.isOnFire`), whatever its fire ticks: no burn, no draw.
        ("minecraft:zombified_piglin", None, true, 4096, true, normal),
        // A skeleton, a weapon in the main hand and a zombie that is not on
        // fire: nothing, and the chance is not drawn.
        ("minecraft:skeleton", None, true, 4096, true, normal),
        (
            zombie,
            Some("minecraft:iron_sword"),
            true,
            4096,
            true,
            normal,
        ),
        (zombie, None, false, 4096, true, normal),
        // 0.731 is past both chances: the chance was drawn, nothing burned.
        (zombie, None, true, 0, true, hard),
        // A blow that hurt nobody (the hurt cooldown refuses it) sets nothing
        // alight. Sunrise still draws the chance here, where vanilla does not
        // (the blow resolves after `do_hurt_target`): a known gap.
        (zombie, None, true, 4096, false, normal),
    ];
    let expected = [
        (40, 0.875_477_85),
        (80, 0.875_477_85),
        (0, 0.320_431_77),
        (80, 0.320_431_77),
        (40, 0.875_477_85),
        (40, 0.875_477_85),
        (40, 0.875_477_85),
        (0, 0.097_892_88),
        (0, 0.097_892_88),
        (0, 0.097_892_88),
        (0, 0.097_892_88),
        (0, 0.831_441),
        (0, 0.875_477_85),
    ];
    assert_eq!(blows(&cases), expected);
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
