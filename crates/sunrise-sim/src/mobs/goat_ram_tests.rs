//! `RamTarget.tick` hurts with `DamageSources.noAggroMobAttack`, the one type in
//! `DamageTypeTags.NO_ANGER`: a mob the goat rams loses health but never names
//! the goat as its last attacker (`LivingEntity.resolveMobResponsibleForDamage`),
//! so `HurtByTargetGoal`, which turns a mob on whoever last hurt it, never
//! starts. A plain `mob_attack` still angers its victim.
use super::ram_tick;
use crate::health::TestLevel;
use crate::mobs::goals::Cx;
use crate::mobs::world::with_test_world;
use crate::mobs::{Damage, DamageKind, MobEvent, MobTypes, MobWorld, TestMob, Who};
use std::sync::Arc;
use sunrise_core::geometry::Vec3;

fn summon(types: &MobTypes, id: &str, mob_id: u32) -> TestMob {
    TestMob::new(
        mob_id,
        Arc::new(types.types[id].clone()),
        Vec3::new(0.5, 64.0, 0.5),
        0.0,
    )
}

/// What a hit did to a mob: the health it took, who it blames, and whether its
/// `HurtByTargetGoal` started on that attacker.
#[derive(Debug, PartialEq)]
struct Hurt {
    lost: f32,
    by: Option<Who>,
    retaliates: bool,
    target: Option<Who>,
}

/// Hits `victim` with `source`, then ticks its target selector once, as the
/// mob's own tick does.
fn hit(victim: &mut TestMob, w: &MobWorld, amount: f32, source: Damage) -> Hurt {
    // `HurtByTargetGoal.canUse` refuses a hurt stamped at the goal's own
    // timestamp (0), and a hit records `age` as its time.
    victim.base.tick_count = 100;
    let before = victim.synced.health();
    let mut test_level = TestLevel::new(0);
    let mut level = test_level.level();
    assert!(victim.damage(&mut level, amount, source), "the hit lands");
    let mut events = Vec::new();
    let mut targets = std::mem::take(&mut victim.ai.targets);
    let mut cx = Cx {
        w,
        base: &mut victim.base,
        synced: &mut victim.synced,
        level: &mut level,
        events: &mut events,
    };
    targets.tick(&mut victim.mob, &mut cx);
    let hurt = Hurt {
        lost: before - victim.synced.health(),
        by: victim.ai.last_hurt_by,
        retaliates: targets.is_running("HurtByTarget"),
        target: victim.ai.target,
    };
    victim.ai.targets = targets;
    hurt
}

/// A goat's ram hurts a creeper and a zombie with `mob_attack_no_aggro`: they
/// lose health and blame nobody, so `HurtByTargetGoal` leaves them alone,
/// while the same creeper hit by a zombie's `mob_attack` turns on the zombie.
#[test]
#[ignore = "daily"]
fn a_ram_angers_no_mob_but_a_plain_mob_attack_does() {
    let mut outcomes = None;
    let ran = with_test_world(&[], |w, types| {
        let items = crate::items::Items::empty();
        let mut out = Vec::new();
        for victim_id in ["minecraft:creeper", "minecraft:zombie"] {
            let mut goat = summon(types, "minecraft:goat", 1);
            goat.attrs.attack_damage = 2.0;
            let mut victim = summon(types, victim_id, 2);
            let zombie = summon(types, "minecraft:zombie", 3);
            let seen = [
                goat.seen(&crate::mobs::EmptyRides, None, &items),
                victim.seen(&crate::mobs::EmptyRides, None, &items),
                zombie.seen(&crate::mobs::EmptyRides, None, &items),
            ];
            let mut scene = w.clone();
            scene.others = &seen;
            let mut test_level = TestLevel::new(0);
            let mut events = Vec::new();
            ram_tick(
                &mut goat.mob,
                &mut Cx {
                    w: &scene,
                    base: &mut goat.base,
                    synced: &mut goat.synced,
                    level: &mut test_level.level(),
                    events: &mut events,
                },
            );
            let (amount, source) = events
                .iter()
                .find_map(|e| match e {
                    MobEvent::AttackMob {
                        target: 2,
                        amount,
                        source,
                        ..
                    } => Some((*amount, *source)),
                    _ => None,
                })
                .expect("the ram hits the mob in front of it");
            assert_eq!(
                source.kind,
                DamageKind::MobAttackNoAggro,
                "{victim_id} takes the ram's no-aggro type"
            );
            out.push((victim_id, hit(&mut victim, &scene, amount, source)));
        }
        // A plain `mob_attack` (a zombie's blow) still angers its victim.
        let mut plain = summon(types, "minecraft:creeper", 4);
        let zombie = summon(types, "minecraft:zombie", 3);
        let seen = [zombie.seen(&crate::mobs::EmptyRides, None, &items)];
        let mut scene = w.clone();
        scene.others = &seen;
        out.push((
            "minecraft:creeper",
            hit(&mut plain, &scene, 2.0, Damage::mob(3, [0.5, 64.0, 0.5])),
        ));
        outcomes = Some(out);
    });
    if !ran {
        return;
    }
    let Some(mut outcomes) = outcomes else { return };
    let (_, plain) = outcomes.pop().expect("the plain hit");
    for (victim_id, rammed) in outcomes {
        assert!(rammed.lost > 0.0, "{victim_id} lost health");
        assert_eq!(
            rammed.by, None,
            "{victim_id} has nobody to retaliate against"
        );
        assert!(!rammed.retaliates, "{victim_id} does not turn on the goat");
        assert_eq!(rammed.target, None, "{victim_id} keeps its target");
    }
    assert!(plain.lost > 0.0, "the zombie's blow lands");
    assert_eq!(
        plain.by,
        Some(Who::Mob(3)),
        "a mob_attack names its attacker"
    );
    assert!(plain.retaliates, "a mob_attack angers the creeper");
    assert_eq!(plain.target, Some(Who::Mob(3)));
}
