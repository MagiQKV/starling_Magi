//! `Zombie.hurtServer`'s reinforcements: a hurt zombie on Hard may call
//! another of its kind from 7 to 40 blocks away to fight its target.
use super::spawner::{open_level_random, settle_level_random};
use crate::game::ServerGame;
use sunrise_core::random::{LegacyRandom, LevelRandom, RandomSource};
use sunrise_sim::mobs::{
    MobType, Species, Who,
    finalize::{self, Attr, Op},
    spawn_rules::{self, Reason},
    spawn_selection::{self, NaturalLevel},
    spawner::SpawnerLevel,
};
use sunrise_world::food::Difficulty;

/// `Zombie.REINFORCEMENT_ATTEMPTS`.
const ATTEMPTS: usize = 50;
/// `Zombie.REINFORCEMENT_RANGE_MIN` and `REINFORCEMENT_RANGE_MAX`.
const RANGE_MIN: i32 = 7;
const RANGE_MAX: i32 = 40;

/// One axis of the offset: `Mth.nextInt(random, 7, 40) * Mth.nextInt(random, -1, 1)`.
fn offset(random: &mut LegacyRandom) -> i32 {
    let distance = random
        .next_int_between_inclusive(RANGE_MIN, RANGE_MAX)
        .unwrap_or(RANGE_MIN);
    distance * random.next_int_between_inclusive(-1, 1).unwrap_or(0)
}

impl ServerGame<'_> {
    /// `Zombie.hurtServer` after the hit: on Hard, with the zombie's chance
    /// and monsters spawning, a copy of it appears out of sight and takes
    /// `target`; both then call less often.
    pub(in crate::game::server_side) fn call_reinforcements(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        caller: u32,
        target: Who,
    ) {
        let Some(key) = self.mob_key_by_id(lp, caller) else {
            return;
        };
        if self.level_data.health_rules.difficulty != Difficulty::Hard {
            return;
        }
        let Some(zombie) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        if f64::from(zombie.random.next_float()) >= zombie.attrs.spawn_reinforcements {
            return;
        }
        // ServerLevel.isSpawningMonsters.
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MOBS)
            || !self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MONSTERS)
        {
            return;
        }
        let kind = zombie.kind.clone();
        let Some(base) = lp.common.lv.store.base(key) else {
            return;
        };
        let from = base.position().components().map(|v| v.floor() as i32);
        let mut own = zombie.random.clone();
        let ran = match open_level_random(self, lp) {
            Ok(mut scope) => {
                let ran = scope.run(|game, lp, loan| {
                    game.reinforcement_spot(lp, &kind, from, &mut own, &mut loan.random)
                });
                settle_level_random(scope, ran)
            }
            Err(error) => Err(error),
        };
        if let Some(zombie) = lp.common.lv.bodies.mobs.get_mut(key) {
            zombie.random = own;
        }
        let spot = match ran {
            Ok(spot) => spot,
            Err(error) => {
                log::error!("zombie reinforcements skipped: {error}");
                return;
            }
        };
        let Some(spot) = spot else {
            return;
        };
        let Some(id) = self.spawn_mob(
            lp,
            &kind.id,
            spot.map(f64::from),
            false,
            sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                sunrise_sim::mobs::spawn_rules::Reason::Reinforcement,
            ),
        ) else {
            return;
        };
        let player = self
            .server
            .lan
            .as_ref()
            .and_then(|host| {
                let inc = lp.common.lv.bodies.living(key)?.selected?;
                Some(host.hub.guests.by_incarnation(inc)?.conn)
            })
            .or(self.server.players.actor_conn());
        self.set_event_ai_target(lp, id, Some(target), player);
        if let Some(reinforcement) = self.mob_object_mut(lp, id) {
            // ZOMBIE_REINFORCEMENT_CALLEE_CHARGE.
            finalize::add_modifier(
                reinforcement,
                Attr::SpawnReinforcements,
                "minecraft:reinforcement_callee_charge",
                -f64::from(0.05f32),
                Op::AddValue,
            );
        }
        // The caller's charge grows by 0.05 each time it calls.
        let Some(caller) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let charged = finalize::modifier_amount(
            caller,
            Attr::SpawnReinforcements,
            "minecraft:reinforcement_caller_charge",
        )
        .unwrap_or(0.0);
        finalize::add_modifier(
            caller,
            Attr::SpawnReinforcements,
            "minecraft:reinforcement_caller_charge",
            charged - 0.05,
            Op::AddValue,
        );
    }
    /// The block `Zombie.hurtServer` puts the reinforcement at: the first of
    /// 50 random offsets with a valid spawn surface, no alive player within
    /// 7 blocks, and room for the zombie standing on the block's corner.
    fn reinforcement_spot(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        kind: &MobType,
        from: [i32; 3],
        own: &mut LegacyRandom,
        rules: &mut LevelRandom,
    ) -> Option<[i32; 3]> {
        let view = crate::game::server_side::ServerAtRef { g: self, lp };
        view.with_natural_level(|level| {
            let (width, height) = (kind.width as f32, kind.height as f32);
            for _ in 0..ATTEMPTS {
                let [x, y, z] = from.map(|v| v + offset(own));
                if !spawn_rules::is_spawn_position_ok(&kind.id, kind.species, level, x, y, z)
                    || !spawn_rules::check_spawn_rules(
                        kind.into(),
                        level,
                        Reason::Reinforcement,
                        rules,
                        [x, y, z],
                    )
                {
                    continue;
                }
                // setPos(x, y, z): the box is centred on the block's corner.
                let bounds = spawn_selection::spawn_box(
                    f64::from(x),
                    f64::from(y),
                    f64::from(z),
                    width,
                    height,
                );
                // Drowned.canSpawnInLiquids.
                let wet_ok = kind.species == Species::Drowned
                    || !spawn_selection::contains_any_liquid(level, bounds);
                if !level.alive_player_near(f64::from(x), f64::from(y), f64::from(z), 7.0)
                    && level.unobstructed(bounds)
                    && level.no_collision(bounds)
                    && wet_ok
                {
                    return Some([x, y, z]);
                }
            }
            None
        })
    }
}
