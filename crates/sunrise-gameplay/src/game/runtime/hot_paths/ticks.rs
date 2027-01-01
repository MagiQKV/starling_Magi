//! The server level's tick over mobs and over hoppers, at two sizes each: a cost that grows
//! faster than the count shows as a higher cost per entity at the larger size.
use super::{Recorder, world::FLOOR};
use sunrise_core::random::{LegacyRandom, RandomSource};
use sunrise_game_data::Result;

/// Ticks run before the measured ones, so one-time work (first paths, grown buffers) is done.
const WARMUP: u64 = 20;

impl crate::game::ServerGame<'_> {
    pub(super) fn hot_ticks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        recorder: &mut Recorder,
    ) -> Result<()> {
        if recorder.wants("server.tick.empty") {
            self.hot_level(lp, 1, 2)?;
            self.hot_tick_region(lp, recorder, "server.tick.empty", 200, 200, false)?;
        }
        for (name, count, radius, ticks) in [
            ("server.tick.mobs_128", 128, 2, 100),
            ("server.tick.mobs_2048", 2048, 10, 20),
        ] {
            if recorder.wants(name) {
                self.hot_level(lp, 2, radius)?;
                self.hot_mobs(lp, count, radius)?;
                self.hot_tick_region(lp, recorder, name, ticks, ticks * count, true)?;
            }
        }
        for (name, count, radius, ticks) in [
            ("server.tick.hoppers_128", 128, 2, 100),
            ("server.tick.hoppers_2048", 2048, 6, 20),
        ] {
            if recorder.wants(name) {
                self.hot_level(lp, 3, radius)?;
                self.hot_hoppers(lp, count, radius)?;
                self.hot_tick_region(lp, recorder, name, ticks, ticks * count, true)?;
            }
        }
        Ok(())
    }

    /// `count` cows, sheep, pigs and chickens at seeded places on the floor, each with its own
    /// seeded random (a summoned mob's is drawn from the system's).
    pub(super) fn hot_mobs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        count: u64,
        radius: i32,
    ) -> Result<()> {
        let mut places = LegacyRandom::new(20261112);
        let (low, span) = (-radius * 16 + 2, (radius * 2 + 1) * 16 - 4);
        for index in 0..count {
            let kind = ["cow", "sheep", "pig", "chicken"][index as usize % 4];
            let x = low + places.next_int_bound(span)?;
            let z = low + places.next_int_bound(span)?;
            self.hot_command(
                lp,
                &format!("summon minecraft:{kind} {x}.5 {} {z}.5", FLOOR + 1),
            )?;
        }
        let mut seed = 0;
        for (_, mob) in lp.common.lv.bodies.mobs.iter_mut() {
            seed += 1;
            mob.random = LegacyRandom::new(seed);
        }
        let summoned = lp.common.lv.bodies.mobs.iter().len();
        if summoned as u64 != count {
            return Err(format!("{summoned} of {count} mobs were summoned").into());
        }
        self.hot_tick(lp)?;
        Ok(())
    }

    /// `count` hoppers in rows of 16, each holding 32 cobblestone and facing the next; a row's
    /// last one faces a chest. Every hopper hands an item on whenever its cooldown ends, so none
    /// of them sleeps.
    pub(super) fn hot_hoppers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        count: u64,
        radius: i32,
    ) -> Result<()> {
        let low = -radius * 16;
        let columns = ((radius * 2 + 1) * 16 / 18) as u64;
        let y = FLOOR + 1;
        for row in 0..count / 16 {
            let x = low + (row % columns) as i32 * 18;
            let z = low + (row / columns) as i32 * 2;
            self.hot_command(lp, &format!("setblock {} {y} {z} minecraft:chest", x + 16))?;
            for hopper in (0..16).rev() {
                let at = format!("{} {y} {z}", x + hopper);
                self.hot_command(lp, &format!("setblock {at} minecraft:hopper[facing=east]"))?;
                self.hot_command(
                    lp,
                    &format!("item replace block {at} container.0 with minecraft:cobblestone 32"),
                )?;
            }
        }
        Ok(())
    }

    /// Tick the level `ticks` times as the measured region `name`, after the warm-up ticks.
    fn hot_tick_region(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        recorder: &mut Recorder,
        name: &str,
        ticks: u64,
        operations: u64,
        changes: bool,
    ) -> Result<()> {
        for _ in 0..WARMUP {
            self.hot_tick(lp)?;
        }
        let before = self.hot_level_state(lp);
        let mut failed = Ok(());
        let mut changed = false;
        recorder.measure(name, operations, || {
            for _ in 0..ticks {
                if let Err(error) = self.hot_tick(lp) {
                    failed = Err(error);
                    break;
                }
            }
            let after = self.hot_level_state(lp);
            changed = after != before;
            after
        })?;
        failed?;
        // Mobs that stand still or hoppers that hand nothing on would measure an idle level.
        if changes && !changed {
            return Err(format!("{name}: the ticks changed nothing").into());
        }
        Ok(())
    }

    fn hot_tick(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> Result<()> {
        self.tick_world(lp, true)
    }

    /// What the ticks left: where every mob stands and what every container holds.
    fn hot_level_state(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> (Vec<[u64; 3]>, Vec<((i32, i32, i32), u32)>) {
        let mobs = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| {
                let at = lp
                    .common
                    .lv
                    .store
                    .base(key)
                    .expect("a mob body has a base")
                    .position();
                [at.x.to_bits(), at.y.to_bits(), at.z.to_bits()]
            })
            .collect();
        let mut held: Vec<_> = lp
            .common
            .lv
            .world
            .block_entities
            .iter()
            .map(|(at, entity)| {
                let count = entity
                    .slots()
                    .iter()
                    .flatten()
                    .map(|stack| stack.count)
                    .sum();
                (*at, count)
            })
            .collect();
        held.sort_unstable();
        (mobs, held)
    }
}
