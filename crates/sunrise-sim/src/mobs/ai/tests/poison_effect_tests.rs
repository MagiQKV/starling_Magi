use super::*;
use crate::mobs::MobTypes;
use crate::mobs::turn::tests::Rig;
use std::sync::Arc;

fn prepared_types() -> &'static MobTypes {
    static TYPES: std::sync::OnceLock<MobTypes> = std::sync::OnceLock::new();
    TYPES.get_or_init(|| {
        let root = crate::prepared_test_root::prepared_root(&[&["entity-types.json"]]);
        MobTypes::load(&root).unwrap()
    })
}

#[test]
#[ignore = "daily"]
fn poison_effect_damages_living_mobs_but_not_undead() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let data = prepared_types();

    // Pig is not undead: should take damage from poison.
    let pig_kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(pig_kind, 0.0);
    let mut pig_base = crate::mobs::living::test_base(&pig, 1, Vec3::new(0.0, 4.0, 0.0));
    let mut pig_synced = MobSyncedWork::for_mob(&pig, None);
    pig.add_effect(&mut pig_synced, "poison", 100, 0);
    assert_eq!(pig.extra.effects[0].id, "minecraft:poison");
    let initial_pig_health = pig_synced.health();
    tick_effects(
        &mut pig,
        &mut pig_base,
        &mut pig_synced,
        crate::test_resources::server_loop_context(),
        level,
        None,
    );
    assert_eq!(
        pig_synced.health(),
        initial_pig_health - 1.0,
        "living mob should take 1.0 damage from poison"
    );

    // Zombie is undead: immune to poison damage.
    let zombie_kind = Arc::new(data.types.get("minecraft:zombie").unwrap().clone());
    let mut zombie = Mob::new(zombie_kind, 0.0);
    let mut zombie_base = crate::mobs::living::test_base(&zombie, 2, Vec3::new(0.0, 4.0, 0.0));
    let mut zombie_synced = MobSyncedWork::for_mob(&zombie, None);
    zombie.add_effect(&mut zombie_synced, "poison", 100, 0);
    let initial_zombie_health = zombie_synced.health();
    tick_effects(
        &mut zombie,
        &mut zombie_base,
        &mut zombie_synced,
        crate::test_resources::server_loop_context(),
        level,
        None,
    );
    assert_eq!(
        zombie_synced.health(),
        initial_zombie_health,
        "undead mobs are immune to poison"
    );
}

/// `LivingEntity.addEffect` runs `AbsorptionMobEffect.onEffectStarted` for every effect it accepts: the same Absorption given again refills the shield, and a weaker one still tops it up to its own level (#11386).
#[test]
#[ignore = "daily"]
fn absorption_refills_on_every_accepted_add() {
    use std::sync::Arc;
    let data = prepared_types();
    let kind = Arc::new(data.types.get("minecraft:cow").unwrap().clone());
    let mut cow = Mob::new(kind, 0.0);
    let mut cow_synced = MobSyncedWork::for_mob(&cow, None);
    cow.add_effect(&mut cow_synced, "absorption", 600, 0);
    assert_eq!(cow.absorption, 4.0);
    // A hit used it up.
    cow.absorption = 0.0;
    cow.add_effect(&mut cow_synced, "absorption", 600, 0);
    assert_eq!(cow.absorption, 4.0, "the same effect again refills it");
    cow.add_effect(&mut cow_synced, "absorption", 600, 2);
    assert_eq!(cow.absorption, 12.0);
    cow.absorption = 2.0;
    cow.add_effect(&mut cow_synced, "absorption", 600, 0);
    assert_eq!(cow.absorption, 4.0, "a weaker one tops it up to its level");
}

/// Instant health and harm given at amplifier 32 shift by 0, as Java's `<<` does (#11386).
#[test]
#[ignore = "daily"]
fn instant_effects_shift_like_java_on_mobs() {
    use std::sync::Arc;
    let data = prepared_types();
    let kind = Arc::new(data.types.get("minecraft:iron_golem").unwrap().clone());
    let mut golem = Mob::new(kind, 0.0);
    let mut golem_base = crate::mobs::living::test_base(&golem, 1, Vec3::new(0.0, 4.0, 0.0));
    let mut golem_synced = MobSyncedWork::for_mob(&golem, None);
    golem.attrs.max_health = 100.0;
    golem_synced.set_health(60.0);
    golem.add_effect(&mut golem_synced, "instant_health", 6, 32);
    tick_effects(
        &mut golem,
        &mut golem_base,
        &mut golem_synced,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        None,
    );
    assert_eq!(golem_synced.health(), 64.0);
}

/// A mob's effects act on it: instant health and harm (inverted for the undead), Resistance taking 20% a level off a hit, Absorption soaking damage before health, Slow Falling capping gravity while it falls.
#[test]
#[ignore = "daily"]
fn mob_effects_heal_harm_resist_absorb_and_slow_the_fall() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    use std::sync::Arc;
    let data = prepared_types();
    let make = |name: &str| {
        let kind = Arc::new(data.types.get(name).unwrap().clone());
        let mut m = Mob::new(kind, 0.0);
        m.attrs.max_health = 100.0;
        let base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
        let mut synced = MobSyncedWork::for_mob(&m, None);
        synced.set_health(60.0);
        (m, base, synced)
    };
    // instant_health 1 heals 8 a tick, instant_damage 0 hurts 6 once (hit frames).
    let (mut golem, mut golem_base, mut golem_synced) = make("minecraft:iron_golem");
    golem.add_effect(&mut golem_synced, "instant_health", 6, 1);
    tick_effects(
        &mut golem,
        &mut golem_base,
        &mut golem_synced,
        crate::test_resources::server_loop_context(),
        level,
        None,
    );
    assert_eq!(golem_synced.health(), 68.0);
    let (mut golem, mut golem_base, mut golem_synced) = make("minecraft:iron_golem");
    golem.add_effect(&mut golem_synced, "instant_damage", 6, 0);
    tick_effects(
        &mut golem,
        &mut golem_base,
        &mut golem_synced,
        crate::test_resources::server_loop_context(),
        level,
        None,
    );
    assert_eq!(golem_synced.health(), 54.0);
    // The undead are healed by harm.
    let (mut zombie, mut zombie_base, mut zombie_synced) = make("minecraft:zombie");
    zombie.add_effect(&mut zombie_synced, "instant_damage", 6, 0);
    tick_effects(
        &mut zombie,
        &mut zombie_base,
        &mut zombie_synced,
        crate::test_resources::server_loop_context(),
        level,
        None,
    );
    assert_eq!(zombie_synced.health(), 64.0);
    // Resistance V (amplifier 4) takes it all, III takes 80%.
    let (mut golem, mut golem_base, mut golem_synced) = make("minecraft:iron_golem");
    golem_synced.set_health(100.0);
    golem.add_effect(&mut golem_synced, "resistance", 100, 4);
    golem.damage(
        &mut golem_base,
        &mut golem_synced,
        level,
        5.0,
        Damage::of(DamageKind::Generic),
    );
    assert_eq!(golem_synced.health(), 100.0);
    let (mut golem, mut golem_base, mut golem_synced) = make("minecraft:iron_golem");
    golem_synced.set_health(100.0);
    golem.add_effect(&mut golem_synced, "resistance", 100, 2);
    golem.damage(
        &mut golem_base,
        &mut golem_synced,
        level,
        10.0,
        Damage::of(DamageKind::Generic),
    );
    assert_eq!(golem_synced.health(), 96.0);
    // Absorption II: 8 hearts-halves, 5 damage leaves 3 and costs no health.
    let (mut golem, mut golem_base, mut golem_synced) = make("minecraft:iron_golem");
    golem_synced.set_health(100.0);
    golem.add_effect(&mut golem_synced, "absorption", 100, 1);
    assert_eq!(golem.absorption, 8.0);
    golem.damage(
        &mut golem_base,
        &mut golem_synced,
        level,
        5.0,
        Damage::of(DamageKind::Generic),
    );
    assert_eq!((golem_synced.health(), golem.absorption), (100.0, 3.0));
    // Slow Falling: gravity floors at 0.01 while falling, not while rising.
    let (mut pig, mut pig_base, mut pig_synced) = make("minecraft:pig");
    let full = pig.effective_gravity(&pig_base, pig_synced.read());
    pig.add_effect(&mut pig_synced, "slow_falling", 100, 0);
    assert!(full > 0.01);
    assert_eq!(pig.effective_gravity(&pig_base, pig_synced.read()), 0.01);
    pig_base.velocity.y = 0.5;
    assert_eq!(pig.effective_gravity(&pig_base, pig_synced.read()), full);
}

/// One server tick of `pig`'s effects on its stored slots, then `ServerEntity.sendChanges`'s `updateDataBeforeSync`.
fn tick_then_sync(
    rig: &mut Rig,
    key: EntityKey,
    pig: &mut Mob,
    base: &mut EntityBase,
    level: &mut DamageLevel<'_>,
) {
    let mut work = rig.lend(key);
    tick_effects(
        pig,
        base,
        &mut work,
        crate::test_resources::server_loop_context(),
        level,
        None,
    );
    rig.write_back(key, pig, &work);
    rig.before_sync(key, pig);
}

/// A manual `setInvisible`, published through the stored slots.
fn set_invisible(rig: &mut Rig, key: EntityKey, pig: &Mob, on: bool) {
    let mut work = rig.lend(key);
    work.set_invisible(on);
    rig.write_back(key, pig, &work);
}

/// A pig admitted into a test store with `effect` added through its lent slots.
fn pig_with_effect(effect: &'static str, duration: i32) -> (Rig, EntityKey, Mob) {
    let data = prepared_types();
    let kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(kind, 0.0);
    let mut rig = Rig::new();
    let key = rig.admit(&pig);
    let mut work = rig.lend(key);
    pig.add_effect(&mut work, effect, duration, 0);
    rig.write_back(key, &pig, &work);
    (rig, key, pig)
}

#[test]
#[ignore = "daily"]
fn invisibility_flag_updates_only_when_effects_change() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let (mut rig, key, mut pig) = pig_with_effect("invisibility", 4);
    let mut pig_base = crate::mobs::living::test_base(&pig, 1, Vec3::new(0.0, 4.0, 0.0));
    assert!(!rig.invisible(key), "adding the effect waits for the sync");
    tick_then_sync(&mut rig, key, &mut pig, &mut pig_base, level);
    assert!(rig.invisible(key));
    set_invisible(&mut rig, key, &pig, false);
    tick_then_sync(&mut rig, key, &mut pig, &mut pig_base, level);
    assert!(
        !rig.invisible(key),
        "a clean effect list keeps the manual flag"
    );
    let mut work = rig.lend(key);
    pig.add_effect(&mut work, "speed", 10, 0);
    rig.write_back(key, &pig, &work);
    tick_then_sync(&mut rig, key, &mut pig, &mut pig_base, level);
    assert!(rig.invisible(key));
    tick_then_sync(&mut rig, key, &mut pig, &mut pig_base, level);
    assert!(
        !rig.invisible(key),
        "the expired invisibility clears the flag"
    );
}

#[test]
#[ignore = "daily"]
fn effect_refresh_every_600_ticks_resets_manual_visibility() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let (mut rig, key, mut pig) = pig_with_effect("speed", 602);
    let mut pig_base = crate::mobs::living::test_base(&pig, 1, Vec3::new(0.0, 4.0, 0.0));
    tick_then_sync(&mut rig, key, &mut pig, &mut pig_base, level);
    assert!(!rig.invisible(key));
    set_invisible(&mut rig, key, &pig, true);
    let mut work = rig.lend(key);
    tick_effects(
        &mut pig,
        &mut pig_base,
        &mut work,
        crate::test_resources::server_loop_context(),
        level,
        None,
    );
    rig.write_back(key, &pig, &work);
    assert_eq!(pig.extra.effects[0].duration, 600);
    assert!(
        rig.invisible(key),
        "the tick only marks the effects dirty; the flag waits for the sync"
    );
    rig.before_sync(key, &mut pig);
    assert!(
        !rig.invisible(key),
        "LivingEntity's periodic effect update clears the manual flag at duration 600"
    );
}

/// `LivingEntity.tickEffects` ticks each effect with the mob's list in place: a Poison hit reads Resistance there (0.8 of 1.0 at level I).
#[test]
#[ignore = "daily"]
fn effect_ticks_find_the_other_effects() {
    let root = crate::prepared_test_root::prepared_root(&[&[
        "entity-types.json",
        "data/minecraft/pig_sound_variant",
    ]]);
    // A pig always holds a sound variant, so a hurt pig always makes its sound and draws the voice pitch before `onMobHurt` rolls Infested.
    let tables = crate::mobs::variants::VariantTables::load_prepared(&root);
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level().with_variants(&tables);
    let data = prepared_types();
    let pig_kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(pig_kind.clone(), 0.0);
    let mut pig_base = crate::mobs::living::test_base(&pig, 1, Vec3::new(0.0, 4.0, 0.0));
    let mut pig_synced = MobSyncedWork::for_mob(&pig, None);
    pig_synced.set_health(20.0);
    pig.extra
        .effects
        .push(crate::mobs::StoredEffect::new("minecraft:poison", 25, 0));
    pig.extra.effects.push(crate::mobs::StoredEffect::new(
        "minecraft:resistance",
        -1,
        0,
    ));
    tick_effects(
        &mut pig,
        &mut pig_base,
        &mut pig_synced,
        crate::test_resources::server_loop_context(),
        level,
        None,
    );
    assert_eq!(pig_synced.health(), 19.2);
    // `onMobHurt` finds Infested in the same in-place list: the hurt mob leaves a silverfish call in the outbox.
    let spawned = (0..100).any(|seed| {
        let mut pig = Mob::new(pig_kind.clone(), 0.0);
        let mut pig_base = crate::mobs::living::test_base(&pig, 2, Vec3::new(0.0, 4.0, 0.0));
        let mut pig_synced = MobSyncedWork::for_mob(&pig, None);
        pig.random = sunrise_core::random::LegacyRandom::new(seed);
        pig.extra
            .effects
            .push(crate::mobs::StoredEffect::new("minecraft:poison", 25, 0));
        pig.extra
            .effects
            .push(crate::mobs::StoredEffect::new("minecraft:infested", -1, 0));
        tick_effects(
            &mut pig,
            &mut pig_base,
            &mut pig_synced,
            crate::test_resources::server_loop_context(),
            level,
            None,
        );
        pig.outbox
            .iter()
            .any(|e| matches!(e, MobEvent::Infested { .. }))
    });
    assert!(spawned, "a hurt while infested pushes Infested");
}

/// `MobEffectInstance.hasRemainingDuration` is false at 0 ticks, so an effect loaded with `duration: 0` is over on its first tick instead of counting down to -1, the value that means infinite.
#[test]
#[ignore = "daily"]
fn a_zero_duration_effect_is_dropped_not_made_infinite() {
    let data = prepared_types();
    let pig_kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(pig_kind, 0.0);
    let mut pig_base = crate::mobs::living::test_base(&pig, 1, Vec3::new(0.0, 4.0, 0.0));
    let mut pig_synced = MobSyncedWork::for_mob(&pig, None);
    pig_synced.set_health(20.0);
    pig.extra
        .effects
        .push(crate::mobs::StoredEffect::new("minecraft:poison", 0, 0));
    let mut test_level = crate::health::TestLevel::new(0);
    tick_effects(
        &mut pig,
        &mut pig_base,
        &mut pig_synced,
        crate::test_resources::server_loop_context(),
        &mut test_level.level(),
        None,
    );
    assert!(pig.extra.effects.is_empty());
    // A poison with no remaining duration does not get its first tick either.
    assert_eq!(pig_synced.health(), 20.0);
}

/// `checkTotemDeathProtection` inside a tick's damage adds the totem's effects to the live list: they stay on the mob after the tick.
#[test]
#[ignore = "daily"]
fn a_totem_fired_by_effect_damage_keeps_its_effects() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let data = prepared_types();
    let pig_kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(pig_kind, 0.0);
    let mut pig_base = crate::mobs::living::test_base(&pig, 1, Vec3::new(0.0, 4.0, 0.0));
    let mut pig_synced = MobSyncedWork::for_mob(&pig, None);
    pig.extra
        .set_main_hand_stack(Some(crate::mobs::totem_tests::totem_with_components()));
    pig.extra.effects.push(crate::mobs::StoredEffect::new(
        "minecraft:instant_damage",
        5,
        4,
    ));
    tick_effects(
        &mut pig,
        &mut pig_base,
        &mut pig_synced,
        crate::test_resources::server_loop_context(),
        level,
        None,
    );
    assert_eq!(pig_synced.health(), 1.0);
    for effect in [
        "minecraft:regeneration",
        "minecraft:absorption",
        "minecraft:fire_resistance",
    ] {
        assert!(
            pig.extra
                .effects
                .iter()
                .any(|e| e.id == effect && e.duration > 0),
            "{effect} kept after the totem fired"
        );
    }
}

/// `WitherMobEffect.applyEffectTick` hurts with `wither`, not `magic`: the damage the tick deals keeps its kind.
#[test]
#[ignore = "daily"]
fn the_wither_effect_hurts_with_wither() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let data = prepared_types();
    let pig_kind = Arc::new(data.types.get("minecraft:pig").unwrap().clone());
    let mut pig = Mob::new(pig_kind, 0.0);
    let mut pig_base = crate::mobs::living::test_base(&pig, 1, Vec3::new(0.0, 4.0, 0.0));
    let mut pig_synced = MobSyncedWork::for_mob(&pig, None);
    pig.extra
        .effects
        .push(crate::mobs::StoredEffect::new("minecraft:wither", 40, 0));
    tick_effects(
        &mut pig,
        &mut pig_base,
        &mut pig_synced,
        crate::test_resources::server_loop_context(),
        level,
        None,
    );
    assert_eq!(
        pig.last_damage.map(|(d, _)| d.kind),
        Some(DamageKind::Wither)
    );
}
