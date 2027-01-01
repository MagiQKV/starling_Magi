use super::*;
use std::sync::Arc;
fn mob() -> (Mob, EntityBase, MobSyncedWork) {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:pig".into();
    kind.species = Species::Pig;
    let m = Mob::new(Arc::new(kind), 0.0);
    let base = crate::mobs::living::test_base(&m, 202, Vec3::ZERO);
    let synced = MobSyncedWork::for_mob(&m, None);
    (m, base, synced)
}
#[test]
fn zero_active_never_promotes_and_infinite_fallback_counts_once() {
    let (mut m, mut base, mut synced) = mob();
    m.add_effect(&mut synced, "speed", 200, 0);
    m.add_effect(&mut synced, "speed", 0, 1);
    assert_eq!(m.extra.effect_chains.len(), 1);
    tick_effects(
        &mut m,
        &mut base,
        &mut synced,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        None,
    );
    assert!(m.extra.effects.is_empty() && m.extra.effect_chains.is_empty());
    m.add_effect(&mut synced, "speed", -1, 0);
    m.add_effect(&mut synced, "speed", 2, 1);
    tick_effects(
        &mut m,
        &mut base,
        &mut synced,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        None,
    );
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration, e.amplifier))
            .collect::<Vec<_>>(),
        [("minecraft:speed", 1, 1)]
    );
    assert_eq!(m.extra.effect_chains[0].duration, -1);
    tick_effects(
        &mut m,
        &mut base,
        &mut synced,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        None,
    );
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration, e.amplifier))
            .collect::<Vec<_>>(),
        [("minecraft:speed", -1, 0)]
    );
    tick_effects(
        &mut m,
        &mut base,
        &mut synced,
        crate::test_resources::server_loop_context(),
        &mut crate::health::TestLevel::new(0).level(),
        None,
    );
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration, e.amplifier))
            .collect::<Vec<_>>(),
        [("minecraft:speed", -1, 0)]
    );
    assert!(m.extra.effect_chains.is_empty());
}
#[test]
fn native_cancellation_drops_the_whole_chain_before_promotion() {
    struct Cancel(std::cell::Cell<usize>);
    impl crate::mobs::ModEffectTicks for Cancel {
        fn effect_expired(&self, _: u32, _: usize, _: i32, _: &mut bool) {}
        fn tick_mod_effect(
            &self,
            _: usize,
            m: &Mob,
            _: &EntityBase,
            _: MobSyncedRef<'_>,
            count: i32,
            amp: i32,
        ) -> crate::mobs::ModEffectTick {
            assert_eq!((m.extra.effects[0].id, amp), ("h202:cancel", 1));
            assert!(count == 1 || count == 17);
            self.0.set(self.0.get() + 1);
            crate::mobs::ModEffectTick {
                keep: false,
                actions: Vec::new(),
            }
        }
    }
    for duration in [1, -1] {
        let (mut m, mut base, mut synced) = mob();
        base.tick_count = 17;
        m.add_effect(&mut synced, "h202:cancel", 200, 0);
        if duration == -1 {
            // A loaded subtree can accompany an infinite active instance.
            m.extra.effects[0].duration = -1;
            let h = crate::effects::EffectInstance {
                id: "h202:cancel",
                registry_index: Some(0),
                client_blend: (false, false),
                duration: 200,
                amplifier: 0,
                ambient: false,
                visible: true,
                show_icon: true,
                hidden: None,
            };
            m.extra.effects[0].amplifier = 1;
            m.extra.effect_chains.push(h);
        } else {
            m.add_effect(&mut synced, "h202:cancel", duration, 1);
        }
        // This fixture stands in for a registered mod effect at slot zero.
        m.extra.effects[0].registry_index = Some(0);
        let cancel = Cancel(std::cell::Cell::new(0));
        tick_effects(
            &mut m,
            &mut base,
            &mut synced,
            crate::test_resources::server_loop_context(),
            &mut crate::health::TestLevel::new(0).level(),
            Some(&cancel),
        );
        assert_eq!(cancel.0.get(), 1);
        assert!(m.extra.effects.is_empty() && m.extra.effect_chains.is_empty());
    }
}
