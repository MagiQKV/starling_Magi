use super::*;
use std::sync::Arc;

fn mob(species: Species) -> (Mob, EntityBase, MobSyncedWork) {
    let mut t = (*crate::mobs::sensor_scan_tests::kind()).clone();
    t.species = species;
    let m = Mob::new(Arc::new(t), 0.0);
    let base = crate::mobs::living::test_base(&m, 1, Vec3::ZERO);
    let synced = MobSyncedWork::for_mob(&m, None);
    (m, base, synced)
}

#[test]
fn forgiveness_keeps_cancelled_target_but_ends_anger() {
    let (mut golem, golem_base, golem_synced) = mob(Species::IronGolem);
    golem.extra.angry_at = Some(Who::Player);
    golem.extra.anger = 300;
    golem.ai.target = Some(Who::Player);
    assert!(forgives_dead_player(&golem));
    forgive_dead_player_with_change(
        &mut golem,
        &golem_base,
        golem_synced.read(),
        super::super::TargetChange::Keep,
    );
    assert_eq!(golem.ai.target, Some(Who::Player));
    assert_eq!(golem.extra.anger, 0);

    golem.extra.angry_at = Some(Who::Player);
    forgive_dead_player_with_change(
        &mut golem,
        &golem_base,
        golem_synced.read(),
        super::super::TargetChange::Set(Some(Who::Mob(7))),
    );
    assert_eq!(golem.ai.target, Some(Who::Mob(7)));
}

#[test]
#[ignore = "daily"]
fn peaceful_drops_an_iron_golems_existing_player_target() {
    crate::mobs::world::with_prepared_test_world(&[], |world, _| {
        let mut world = world.clone();
        world.player = Some(crate::mobs::world::test_player(Vec3::new(1.0, 0.0, 0.0)));
        world.difficulty = super::super::spawning::LocalDifficulty::new(0, 18000, 0, 0.0);
        let (mut golem, mut golem_base, mut golem_synced) = mob(Species::IronGolem);
        golem.ai.target = Some(Who::Player);
        golem.extra.anger = 300;
        golem.ai.last_hurt_by = Some(Who::Player);
        let mut events = Vec::new();
        let old_pos = golem.server_old().pos;
        tick(
            &mut MobTurn {
                mob: &mut golem,
                base: &mut golem_base,
                synced: &mut golem_synced,
            },
            old_pos,
            &world,
            &mut crate::health::TestLevel::new(0).level(),
            &mut events,
        );
        assert_eq!(golem.ai.target, None);
        assert_eq!(golem.extra.anger, 0);
        assert_eq!(golem.ai.last_hurt_by, None);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, MobEvent::AttackPlayer(..)))
        );
    });
}

/// The enderman's and zombified piglin's persistent anger is the target they hold: a dying player they are angry at takes it (and the last hurt by) with them, as `NeutralMob.playerDied` does through `stopBeingAngry`.
#[test]
fn a_target_anger_at_the_dying_player_ends() {
    for species in [Species::Enderman, Species::ZombifiedPiglin] {
        let (mut m, base, _) = mob(species);
        m.ai.target = Some(Who::Player);
        m.ai.last_hurt_by = Some(Who::Player);
        forgive_dead_player(&mut m, &base);
        assert_eq!(m.ai.target, None, "{species:?}");
        assert_eq!(m.ai.last_hurt_by, None, "{species:?}");
        // Anger at something else is not the dying player's to end.
        let (mut m, base, _) = mob(species);
        m.ai.target = Some(Who::Mob(7));
        forgive_dead_player(&mut m, &base);
        assert_eq!(m.ai.target, Some(Who::Mob(7)), "{species:?}");
    }
}

/// The iron golem's anger is a timer and its target: the dying player it is angry at ends both (`NeutralMob.playerDied`), even once the golem has lost sight of them, and anger at another mob stays.
#[test]
fn an_iron_golems_timer_and_target_end_together() {
    for target in [Some(Who::Player), None] {
        let (mut golem, golem_base, _) = mob(Species::IronGolem);
        golem.extra.anger = 300;
        golem.extra.angry_at = Some(Who::Player);
        golem.ai.target = target;
        golem.ai.last_hurt_by = Some(Who::Player);
        forgive_dead_player(&mut golem, &golem_base);
        assert_eq!(golem.extra.anger, 0, "{target:?}");
        assert_eq!(golem.extra.angry_at, None, "{target:?}");
        assert_eq!(golem.ai.target, None, "{target:?}");
        assert_eq!(golem.ai.last_hurt_by, None, "{target:?}");
    }

    let (mut golem, golem_base, _) = mob(Species::IronGolem);
    golem.extra.anger = 300;
    golem.extra.angry_at = Some(Who::Mob(7));
    golem.ai.target = Some(Who::Mob(7));
    forgive_dead_player(&mut golem, &golem_base);
    assert_eq!(golem.extra.anger, 300, "anger at another mob stays");
    assert_eq!(golem.ai.target, Some(Who::Mob(7)));
}
