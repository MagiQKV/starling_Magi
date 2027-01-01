//! `NeutralMob`'s persistent anger: the absolute end time vanilla saves
//! (`anger_end_time`) beside Sunrise's per-tick countdown (`Extra::anger`).

use super::{Mob, MobSyncedRef, MobTurn, Species};
use crate::store::base::EntityBase;

/// `NeutralMob.readPersistentAngerSaveData`: the anger runs until its end
/// time, so a mob that is loaded again is angry for what is left of it.
pub fn anger_left(anger_end: i64, game_time: i64) -> i32 {
    if anger_end <= 0 {
        return 0;
    }
    (anger_end - game_time).clamp(0, i64::from(i32::MAX)) as i32
}
/// The `NeutralMob`s whose anger is `Extra::anger`: they write and read
/// `anger_end_time` and `angry_at`. The bee keeps its own anger, and a
/// piglin's is a brain memory, not `NeutralMob`'s.
pub fn persistent_anger(s: Species) -> bool {
    matches!(
        s,
        Species::Wolf
            | Species::IronGolem
            | Species::PolarBear
            | Species::Enderman
            | Species::ZombifiedPiglin
    )
}
/// `NeutralMob.readPersistentAngerSaveData`: the gameplay countdown restarts
/// from the end time just read, and the pair is remembered as untouched.
pub fn adopt_anger_end(m: &mut Mob, base: &EntityBase, game_time: i64) {
    m.extra.anger = anger_left(m.extra.anger_end, game_time);
    m.extra.anger_stamp = Some((m.extra.anger, base.tick_count));
}
/// Before a `NeutralMob`'s tick: a countdown nothing changed since the end
/// time was last settled runs from that end time, so ticks the mob missed (its
/// chunk out of the entity-ticking area) still count, as they do for vanilla's
/// `isAngry`. The countdown is what is left after the previous tick, so in
/// a mob ticked every tick nothing changes.
pub fn resume_anger(m: &mut Mob, base: &EntityBase, game_time: i64) {
    if m.extra.anger_stamp == Some((m.extra.anger, base.tick_count)) {
        m.extra.anger = anger_left(m.extra.anger_end, game_time - 1);
        m.extra.anger_stamp = Some((m.extra.anger, base.tick_count));
    }
}
/// `NeutralMob.getPersistentAngerEndTime` at `game_time`, from Sunrise's
/// countdown. Vanilla keeps an absolute end time that only
/// `setPersistentAngerEndTime` changes (`startPersistentAngerTimer`,
/// `stopBeingAngry`): it is not rewritten when it passes, and it does not move
/// while the mob is not ticked. So the end stays as it is while the countdown
/// is what the end time says (`anger_left`), or the countdown has not changed
/// since the end was last read or written (`anger_stamp`: the mob has not
/// ticked, or does not count its anger down: NoAI, an enderman). Only a
/// countdown the gameplay set otherwise moves the end to `game_time` plus it,
/// or to -1 for anger the gameplay stopped.
pub fn settle_anger_end(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    game_time: i64,
) -> i64 {
    let anger = m.extra.anger;
    let untouched = m.extra.anger_stamp.is_some_and(|(stamped, age)| {
        stamped == anger
            && (age == base.tick_count || synced.no_ai() || m.species() == Species::Enderman)
    });
    if anger != anger_left(m.extra.anger_end, game_time) && !untouched {
        m.extra.anger_end = if anger > 0 {
            game_time + i64::from(anger)
        } else {
            -1
        };
    }
    m.extra.anger_stamp = Some((anger, base.tick_count));
    m.extra.anger_end
}
/// `Wolf.defineSynchedData`: DATA_ANGER_END_TIME starts at -1 (the other
/// `NeutralMob`s keep a plain long field, 0 until something sets it).
pub fn init(m: &mut Mob) {
    if m.species() == Species::Wolf {
        m.extra.anger_end = -1;
    }
}
/// `NeutralMob.stopBeingAngry`'s anger: no countdown, end time -1.
pub fn stop(m: &mut Mob) {
    m.extra.anger = 0;
    m.extra.anger_end = -1;
}
/// One tick of a mob: a `NeutralMob`'s countdown resumes from its end time
/// before, and the end time is settled after.
pub fn around_tick(
    t: &mut MobTurn<'_>,
    game_time: i64,
    tick: impl FnOnce(&mut MobTurn<'_>) -> bool,
) -> bool {
    before_tick(t.mob, t.base, game_time);
    let kept = tick(t);
    after_tick(t.mob, t.base, t.synced.read(), game_time);
    kept
}

/// The pausable counterpart of `around_tick`: do not settle at a consumption
/// pause; the resumed segment completes the same tick.
pub(super) fn tick_until_consumption(
    t: &mut MobTurn<'_>,
    w: &super::MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
    movement: &mut Option<super::ai::MobMovement>,
) -> super::ai::TickProgress {
    before_tick(t.mob, t.base, w.game_time);
    let old_pos = t.mob.server_old().pos;
    let progress = super::ai::tick_until_consumption(t, old_pos, w, level, events, movement);
    if matches!(progress, super::ai::TickProgress::Complete(_)) {
        after_tick(t.mob, t.base, t.synced.read(), w.game_time);
    }
    progress
}

/// Start either a complete tick or the first segment of a pausable tick.
pub(super) fn before_tick(m: &mut Mob, base: &EntityBase, game_time: i64) {
    if persistent_anger(m.species()) {
        resume_anger(m, base, game_time);
    }
}

/// Settle only after the complete AI tick, including any resumed segment.
pub(super) fn after_tick(m: &mut Mob, base: &EntityBase, synced: MobSyncedRef<'_>, game_time: i64) {
    if persistent_anger(m.species()) {
        settle_anger_end(m, base, synced, game_time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::{MobSyncedWork, sensor_scan_tests};
    use std::sync::Arc;

    /// A `NeutralMob` of `species`; no resources are needed, only the species
    /// decides how its anger is kept.
    fn neutral(species: Species, id: &str) -> (Mob, EntityBase) {
        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.id = id.into();
        kind.species = species;
        let m = Mob::new(Arc::new(kind), 0.0);
        let base = crate::mobs::living::test_base(&m, 1, sunrise_core::geometry::Vec3::ZERO);
        (m, base)
    }
    /// The mob as `readPersistentAngerSaveData` leaves it at `game_time`.
    fn loaded(species: Species, id: &str, end: i64, game_time: i64) -> (Mob, EntityBase) {
        let (mut m, base) = neutral(species, id);
        m.extra.anger_end = end;
        adopt_anger_end(&mut m, &base, game_time);
        (m, base)
    }
    /// The mob's synced slots as its turn lends them.
    fn slots(m: &Mob) -> MobSyncedWork {
        MobSyncedWork::for_mob(m, None)
    }
    /// One tick at `game_time` of the mob's own countdown (`age` goes on with
    /// it), bracketed as `Mob::tick` does.
    fn tick(m: &mut Mob, base: &mut EntityBase, synced: MobSyncedRef<'_>, game_time: i64) {
        resume_anger(m, base, game_time);
        base.tick_count += 1;
        if m.extra.anger > 0 {
            m.extra.anger -= 1;
        }
        settle_anger_end(m, base, synced, game_time);
    }

    /// #13076: vanilla writes the end time as it was read, whatever it is,
    /// past, zero, absent (-1) or future, as long as nothing restarted the anger.
    #[test]
    fn a_loaded_end_time_is_written_back_unchanged() {
        for end in [1, 0, -1, -5, 99, 999_999] {
            let (mut m, mut base) = loaded(Species::Wolf, "minecraft:wolf", end, 100);
            let ms = slots(&m);
            assert_eq!(
                settle_anger_end(&mut m, &base, ms.read(), 100),
                end,
                "read at once: {end}"
            );
            assert_eq!(
                settle_anger_end(&mut m, &base, ms.read(), 100),
                end,
                "read again: {end}"
            );
            tick(&mut m, &mut base, ms.read(), 101);
            assert_eq!(
                settle_anger_end(&mut m, &base, ms.read(), 101),
                end,
                "one tick on: {end}"
            );
        }
    }
    /// #13076: the end time is absolute, so an iron golem that stops ticking
    /// (its chunk left the entity-ticking area) while the clock goes on keeps
    /// 999999, not 999999 plus the ticks it missed.
    #[test]
    fn a_mob_that_misses_ticks_keeps_its_end_time() {
        let (mut m, mut base) = loaded(Species::IronGolem, "minecraft:iron_golem", 999_999, 100);
        let ms = slots(&m);
        assert_eq!(settle_anger_end(&mut m, &base, ms.read(), 100), 999_999);
        assert_eq!(settle_anger_end(&mut m, &base, ms.read(), 105), 999_999);
        // Ticking again, the countdown counts the missed ticks.
        tick(&mut m, &mut base, ms.read(), 106);
        assert_eq!(m.extra.anger, 999_999 - 106);
        assert_eq!(settle_anger_end(&mut m, &base, ms.read(), 106), 999_999);
        // Also when nothing read the end time while it missed them.
        let (mut g, mut g_base) = loaded(Species::IronGolem, "minecraft:iron_golem", 2_000, 100);
        let gs = slots(&g);
        tick(&mut g, &mut g_base, gs.read(), 101);
        tick(&mut g, &mut g_base, gs.read(), 150);
        assert_eq!(g.extra.anger, 2_000 - 150);
        assert_eq!(settle_anger_end(&mut g, &g_base, gs.read(), 150), 2_000);
    }
    /// A mob whose AI is off (or an enderman, which has no countdown of its
    /// own) ages without counting down: its end time stays.
    #[test]
    fn a_mob_that_does_not_count_down_keeps_its_end_time() {
        let (mut m, mut base) = loaded(Species::Wolf, "minecraft:wolf", 999_999, 100);
        let mut ms = slots(&m);
        ms.set_no_ai(true);
        base.tick_count += 3;
        assert_eq!(settle_anger_end(&mut m, &base, ms.read(), 103), 999_999);
        let (mut e, mut e_base) = loaded(Species::Enderman, "minecraft:enderman", 5_000, 100);
        let es = slots(&e);
        e_base.tick_count += 3;
        assert_eq!(settle_anger_end(&mut e, &e_base, es.read(), 103), 5_000);
    }
    /// `startPersistentAngerTimer` at 150 with 400 ticks ends at 550, and the
    /// countdown going on from there keeps that end.
    #[test]
    fn restarted_anger_ends_from_the_clock() {
        let (mut m, mut base) = loaded(Species::Wolf, "minecraft:wolf", -1, 100);
        let ms = slots(&m);
        base.tick_count += 50;
        m.extra.anger = 400;
        assert_eq!(settle_anger_end(&mut m, &base, ms.read(), 150), 550);
        for t in 151..=160 {
            tick(&mut m, &mut base, ms.read(), t);
            assert_eq!(
                settle_anger_end(&mut m, &base, ms.read(), t),
                550,
                "tick {t}"
            );
        }
        // Set within its own tick: the same end.
        let (mut w, mut w_base) = loaded(Species::Wolf, "minecraft:wolf", -1, 100);
        let ws = slots(&w);
        resume_anger(&mut w, &w_base, 150);
        w_base.tick_count += 1;
        w.extra.anger = 400;
        settle_anger_end(&mut w, &w_base, ws.read(), 150);
        assert_eq!(w.extra.anger_end, 550);
        // A NoAI mob the gameplay angers once (nothing counts it down after).
        let (mut n, n_base) = loaded(Species::Wolf, "minecraft:wolf", -1, 100);
        let mut ns = slots(&n);
        ns.set_no_ai(true);
        n.extra.anger = 50;
        assert_eq!(settle_anger_end(&mut n, &n_base, ns.read(), 100), 150);
        assert_eq!(settle_anger_end(&mut n, &n_base, ns.read(), 101), 150);
    }
    /// Anger the gameplay ends early (`stopBeingAngry`) writes -1.
    #[test]
    fn stopped_anger_writes_minus_one() {
        let (mut m, mut base) = loaded(
            Species::ZombifiedPiglin,
            "minecraft:zombified_piglin",
            900,
            100,
        );
        let ms = slots(&m);
        tick(&mut m, &mut base, ms.read(), 101);
        m.extra.anger = 0;
        assert_eq!(settle_anger_end(&mut m, &base, ms.read(), 101), -1);
    }
    /// The constructors: a wolf's synched data starts at -1, the plain long
    /// field of the other `NeutralMob`s at 0.
    #[test]
    fn a_new_mob_starts_at_its_classes_default() {
        assert_eq!(
            neutral(Species::Wolf, "minecraft:wolf").0.extra.anger_end,
            -1
        );
        assert_eq!(
            neutral(Species::IronGolem, "minecraft:iron_golem")
                .0
                .extra
                .anger_end,
            0
        );
    }
}
