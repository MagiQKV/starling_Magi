use super::super::goals::Goal;
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Debug)]
struct TrackedGoal {
    progress: i32,
    drops: Arc<AtomicUsize>,
}
impl Drop for TrackedGoal {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}
impl Goal for TrackedGoal {
    #[inline]
    fn flags(&self) -> u8 {
        0
    }
    #[inline]
    fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
        false
    }
    #[inline]
    fn box_clone(&self) -> Box<dyn Goal> {
        panic!("selectors must not clone goals")
    }
    #[inline]
    fn set_start_delay(&mut self, ticks: i32) {
        self.progress = ticks;
    }
    #[inline]
    fn name(&self) -> &'static str {
        if self.progress == 7 {
            "progress"
        } else {
            "initial"
        }
    }
}

// Exercise the production acquisition site, not just the restoration helper. This is an engine Goal callback, not native Game integration coverage.
#[test]
#[ignore = "daily"]
fn server_ai_step_restores_live_selectors_after_goal_unwind() {
    use crate::mobs::world::with_prepared_built_test_world;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::{Mutex, atomic::AtomicBool};
    #[derive(Debug)]
    struct Probe {
        calls: Arc<Mutex<Vec<(usize, u32)>>>,
        panic: Arc<AtomicBool>,
        ticks: u32,
    }
    impl Goal for Probe {
        #[inline]
        fn flags(&self) -> u8 {
            0
        }
        #[inline]
        fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
            true
        }
        #[inline]
        fn every_tick(&self) -> bool {
            true
        }
        #[inline]
        fn box_clone(&self) -> Box<dyn Goal> {
            panic!("live goals must not clone")
        }
        #[inline]
        fn tick(&mut self, _: &mut Mob, _: &mut Cx) {
            self.ticks += 1;
            self.calls
                .lock()
                .unwrap()
                .push((self as *const Self as usize, self.ticks));
            if self.panic.load(Ordering::SeqCst) {
                std::panic::resume_unwind(Box::new(73_u32));
            }
        }
    }
    with_prepared_built_test_world(
        &[],
        |_, _| {},
        |world, _| {
            for panic_at in [None, Some(0), Some(1)] {
                // Full selector tick and the alternate running-only production path.
                for age in [0, 2] {
                    let kind = crate::mobs::sensor_scan_tests::kind();
                    let mut mob = Mob::new(kind, 0.0);
                    let mut mob_base = crate::mobs::living::test_base(&mob, 1, Vec3::ZERO);
                    let mut mob_synced = MobSyncedWork::for_mob(&mob, None);
                    mob_base.tick_count = 0;
                    mob.ai.targets.clear();
                    mob.ai.goals.clear();
                    let calls = [
                        Arc::new(Mutex::new(Vec::new())),
                        Arc::new(Mutex::new(Vec::new())),
                    ];
                    let panics = [
                        Arc::new(AtomicBool::new(false)),
                        Arc::new(AtomicBool::new(false)),
                    ];
                    let mut identities = [0; 2];
                    for (i, selector) in [&mut mob.ai.targets, &mut mob.ai.goals]
                        .into_iter()
                        .enumerate()
                    {
                        let goal = Box::new(Probe {
                            calls: calls[i].clone(),
                            panic: panics[i].clone(),
                            ticks: 0,
                        });
                        identities[i] = &*goal as *const Probe as usize;
                        selector.add_boxed(1, goal);
                    }
                    let mut level = crate::health::TestLevel::new(0);
                    let mut events = Vec::new();
                    // Start both live goals before testing either production branch.
                    let _ = server_ai_step(
                        &mut mob,
                        &mut mob_base,
                        &mut mob_synced,
                        world,
                        &mut level.level(),
                        &mut events,
                        false,
                    );
                    mob_base.tick_count = age;
                    if let Some(i) = panic_at {
                        panics[i].store(true, Ordering::SeqCst);
                    }
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        let _ = server_ai_step(
                            &mut mob,
                            &mut mob_base,
                            &mut mob_synced,
                            world,
                            &mut level.level(),
                            &mut events,
                            false,
                        );
                    }));
                    if panic_at.is_some() {
                        assert_eq!(*result.unwrap_err().downcast::<u32>().unwrap(), 73);
                    } else {
                        assert!(result.is_ok());
                    }
                    assert_eq!(
                        mob.ai.targets.entries().count(),
                        1,
                        "actual target selector lost"
                    );
                    assert_eq!(
                        mob.ai.goals.entries().count(),
                        1,
                        "actual action selector lost"
                    );
                    for panic in &panics {
                        panic.store(false, Ordering::SeqCst);
                    }
                    let _ = server_ai_step(
                        &mut mob,
                        &mut mob_base,
                        &mut mob_synced,
                        world,
                        &mut level.level(),
                        &mut events,
                        false,
                    );
                    for i in 0..2 {
                        let expected_ticks = if panic_at == Some(0) && i == 1 { 2 } else { 3 };
                        let expected: Vec<_> = (1..=expected_ticks)
                            .map(|tick| (identities[i], tick))
                            .collect();
                        assert_eq!(
                            *calls[i].lock().unwrap(),
                            expected,
                            "live goal identity/progress {i}"
                        );
                    }
                }
            }
        },
    );
}

// Lower-layer ownership test, not a native callback integration test.
#[test]
fn selector_ownership_survives_normal_return_and_unwind() {
    for unwind in [false, true] {
        let mut mob = Mob::new(crate::mobs::sensor_scan_tests::kind(), 0.0);
        mob.ai.targets.clear();
        mob.ai.goals.clear();
        let drops = Arc::new(AtomicUsize::new(0));
        for selector in [&mut mob.ai.targets, &mut mob.ai.goals] {
            selector.add(
                1,
                TrackedGoal {
                    progress: 0,
                    drops: drops.clone(),
                },
            );
        }
        let payload = Arc::new(17);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut borrowed = BorrowedGoalSelectors::new(&mut mob);
            borrowed.targets.set_start_delay("initial", 7);
            borrowed.goals.set_start_delay("initial", 7);
            borrowed.targets.disabled = 3;
            borrowed.goals.disabled = 5;
            if unwind {
                std::panic::resume_unwind(Box::new(payload.clone()));
            }
        }));
        if unwind {
            let caught = result.unwrap_err().downcast::<Arc<i32>>().unwrap();
            assert!(Arc::ptr_eq(&caught, &payload));
        } else {
            assert!(result.is_ok());
        }
        assert!(mob.ai.targets.has("progress"));
        assert!(mob.ai.goals.has("progress"));
        assert_eq!(mob.ai.targets.disabled, 3);
        assert_eq!(mob.ai.goals.disabled, 5);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        drop(mob);
        assert_eq!(drops.load(Ordering::SeqCst), 2);
    }
}
