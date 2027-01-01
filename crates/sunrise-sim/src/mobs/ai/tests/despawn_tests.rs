use super::*;
/// Village villagers are placed without PersistenceRequired (unlike the village's iron golem), so they must never despawn for distance.
#[test]
fn villagers_traders_and_golems_never_despawn_for_distance() {
    for s in [
        Species::Villager,
        Species::WanderingTrader,
        Species::IronGolem,
        Species::SnowGolem,
        Species::CopperGolem,
        Species::Shulker,
    ] {
        assert!(never_removed_when_far(s), "{s:?}");
    }
    for s in [Species::Zombie, Species::ZombieVillager, Species::Pillager] {
        assert!(!never_removed_when_far(s), "{s:?}");
    }
}

/// `Cat.removeWhenFarAway` (`!isTame() && tickCount > 2400`) and `Ocelot.removeWhenFarAway` (`!isTrusting() && tickCount > 2400`): the two animals vanilla lets go, on `Entity.tickCount` and never on `AgeableMob.age`, which an adult keeps at 0.
#[test]
fn an_untamed_feline_goes_once_it_is_old() {
    for s in [Species::Cat, Species::Ocelot] {
        assert!(!feline_removed_when_far(s, false, 2400), "{s:?}");
        assert!(feline_removed_when_far(s, false, 2401), "{s:?}");
        assert!(!feline_removed_when_far(s, true, 12000), "{s:?}");
    }
    // Animal.removeWhenFarAway: every other animal stays at any age.
    for s in [Species::Cow, Species::Sheep, Species::Wolf] {
        assert!(!feline_removed_when_far(s, false, 12000), "{s:?}");
    }
}
/// `AbstractFish.removeWhenFarAway` and `Axolotl.removeWhenFarAway`: a fish or an axolotl with a custom name is kept however far it swims, while the name saves no other mob — a monster still goes.
#[test]
#[ignore = "daily"]
fn a_named_fish_or_axolotl_never_despawns() {
    crate::mobs::world::with_prepared_test_world(&[], |w, types| {
        let far = MobWorld {
            side: crate::motion::dry_side(),
            variant_tables: None,
            // 200 blocks from the player: past the 128 a monster loses.
            nearest_player: Some(Vec3::new(200.0, 64.0, 0.0)),
            ..w.clone()
        };
        let checked = |id: &str, name: Option<&str>| {
            let kind = std::sync::Arc::new(types.types[id].clone());
            let mut m = Mob::new(kind, 0.0);
            let base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.0, 64.0, 0.0));
            let mut synced = MobSyncedWork::for_mob(&m, None);
            synced.set_custom_name(name.map(|name| {
                crate::store::synced::types::SlotComponent(sunrise_core::nbt::Tag::String(
                    name.into(),
                ))
            }));
            despawn_check(&mut m, &base, synced.read(), &far)
        };
        for fish in ["minecraft:cod", "minecraft:salmon", "minecraft:axolotl"] {
            assert!(checked(fish, Some("Bubbles")), "{fish} keeps its name");
            assert!(!checked(fish, None), "{fish} without one goes");
        }
        // A name is not persistence for anything else.
        assert!(!checked("minecraft:zombie", Some("Bubbles")));
    });
}

fn kind_of(species: Species, category: &str) -> std::sync::Arc<crate::mobs::MobType> {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.species = species;
    kind.id = format!("minecraft:{species:?}").to_ascii_lowercase();
    kind.category = category.into();
    kind.flags = Default::default();
    std::sync::Arc::new(kind)
}

fn mob_of(kind: std::sync::Arc<crate::mobs::MobType>) -> (Mob, EntityBase) {
    let m = Mob::new(kind, 0.0);
    let base = crate::mobs::living::test_base(&m, 1, Vec3::new(0.0, 64.0, 0.0));
    (m, base)
}

fn despawn_at(
    m: &mut Mob,
    base: &EntityBase,
    peaceful: bool,
    nearest_player: Option<Vec3>,
) -> bool {
    let synced = MobSyncedWork::for_mob(m, None);
    check_despawn_at(
        m,
        base,
        synced.read(),
        &crate::mobs::EmptyRides,
        peaceful,
        nearest_player,
    )
}

#[test]
fn a_wither_clears_its_idle_time_without_a_despawn_roll() {
    // (a) Wither 40 blocks from player: resets no_action_time and does not draw nextInt(800).
    let (mut m, base) = mob_of(kind_of(Species::Wither, "monster"));
    m.ai.no_action_time = 601;
    let mut before = m.random.clone();
    assert!(despawn_at(
        &mut m,
        &base,
        false,
        Some(Vec3::new(40.0, 64.0, 0.0))
    ));
    assert_eq!(m.ai.no_action_time, 0);
    assert_eq!(
        m.random.next_int(),
        before.next_int(),
        "no nextInt(800) draw"
    );

    // (b) Wither with no player at all still resets no_action_time.
    m.ai.no_action_time = 601;
    assert!(despawn_at(&mut m, &base, false, None));
    assert_eq!(m.ai.no_action_time, 0);

    // (c) Wither 200 blocks away (past 128) survives.
    m.ai.no_action_time = 0;
    assert!(despawn_at(
        &mut m,
        &base,
        false,
        Some(Vec3::new(200.0, 64.0, 0.0))
    ));

    // Peaceful discard runs before the Wither's no_action_time reset.
    let mut peaceful_kind = (*kind_of(Species::Wither, "monster")).clone();
    peaceful_kind.flags.not_in_peaceful = true;
    let (mut mp, peaceful_base) = mob_of(std::sync::Arc::new(peaceful_kind));
    mp.ai.no_action_time = 601;
    assert!(!despawn_at(&mut mp, &peaceful_base, true, None));

    // (d) Zombie control at 40 blocks: keeps no_action_time and draws nextInt(800) once.
    let (mut z, zombie_base) = mob_of(kind_of(Species::Zombie, "monster"));
    z.ai.no_action_time = 601;
    let mut expected = z.random.clone();
    let _ = expected.next_int_bound(800);
    let _ = despawn_at(
        &mut z,
        &zombie_base,
        false,
        Some(Vec3::new(40.0, 64.0, 0.0)),
    );
    assert_eq!(z.ai.no_action_time, 601);
    assert_eq!(
        z.random.next_int(),
        expected.next_int(),
        "the generic path draws once"
    );
}
