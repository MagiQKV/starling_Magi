use super::*;
use mod_api::{LevelRef, RandomDraw, RandomSource as _};
use std::cell::RefCell;
use std::rc::Rc;
use sunrise_core::random::LegacyRandom;
use sunrise_gameplay_common::game::api_values::with_live_level_random;
use sunrise_gameplay_common::game::native_hooks::animate_tick::LentRandom;
use sunrise_gameplay_common::game::native_hooks::animate_tick::LevelRandom;

impl crate::game::ClientGame<'_> {
    /// Lend the client level's live stream (`ClientLevel.random`) directly to `draw`, matching
    /// `LevelRef::with_random`. Declines without running `draw` on a server, when no client level
    /// is loaded, or for a stale/foreign handle. Draws stay in the stream even on unwind.
    pub(in crate::game) fn with_level_random(&mut self, level: LevelRef, draw: RandomDraw<'_>) {
        if !self.common.native_window() || self.native_client_level() != Some(level) {
            return;
        }
        if let Some(lent) = self.client.lent_level_random.0.clone() {
            draw.run(&mut *lent.borrow_mut());
        } else {
            with_live_level_random(self.client.particles.0.level_random(), draw);
        }
    }

    /// Draw `ClientLevel.random.nextLong()` for a local client sound (`ClientLevel.playLocalSound`),
    /// sharing the stream with any client Part currently holding `lent_level_random`.
    pub(in crate::game) fn next_client_level_random_long(&self) -> i64 {
        if let Some(lent) = self.client.lent_level_random.0.as_ref() {
            lent.borrow_mut().next_long()
        } else {
            self.client.particles.0.next_level_random_long()
        }
    }

    /// Lend `ClientLevel.random` to a client Part, sharing the stream with any callbacks
    /// and host effects it calls before returning.
    pub(in crate::game) fn lend_client_level_random<R>(
        &mut self,
        f: impl FnOnce(&mut Self, &mut dyn mod_api::RandomSource) -> R,
    ) -> R {
        if let Some(lent) = self.client.lent_level_random.0.clone() {
            return f(self, &mut LevelRandom(lent));
        }
        let lent: LentRandom = Rc::new(RefCell::new(mod_api::LegacyRandomSource::from(<(
            u64,
            Option<f64>,
        )>::from(
            &*self.client.particles.0.level_random(),
        ))));
        self.client.lent_level_random.0 = Some(lent.clone());
        struct LendGuard<'g, 'a> {
            game: &'g mut crate::game::ClientGame<'a>,
            lent: LentRandom,
        }
        impl Drop for LendGuard<'_, '_> {
            fn drop(&mut self) {
                self.game.client.lent_level_random.0 = None;
                *self.game.client.particles.0.level_random() =
                    LegacyRandom::from(<(u64, Option<f64>)>::from(&*self.lent.borrow()));
            }
        }
        let guard = LendGuard {
            game: self,
            lent: lent.clone(),
        };
        f(guard.game, &mut LevelRandom(lent))
    }
    /// Runs `f`, which draws from the level random (breaking-particle position, `add_particle`'s limiter or
    /// the poofs from `create_fireworks`), on the stream a client Part
    /// holds as `event.random`: the engine's random is that stream for `f`, and
    /// `f`'s draws stay in it.
    pub(crate) fn with_lent_level_random<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let Some(lent) = self.client.lent_level_random.0.clone() else {
            return f(self);
        };
        *self.client.particles.0.level_random() =
            LegacyRandom::from(<(u64, Option<f64>)>::from(&*lent.borrow()));
        struct SyncGuard<'g, 'a> {
            game: &'g mut crate::game::ClientGame<'a>,
            lent: LentRandom,
        }
        impl Drop for SyncGuard<'_, '_> {
            fn drop(&mut self) {
                *self.lent.borrow_mut() = mod_api::LegacyRandomSource::from(
                    <(u64, Option<f64>)>::from(&*self.game.client.particles.0.level_random()),
                );
            }
        }
        let guard = SyncGuard { game: self, lent };
        f(guard.game)
    }
}
