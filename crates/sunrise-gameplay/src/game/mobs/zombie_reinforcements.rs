//! `Zombie.hurtServer`'s reinforcements: a hurt zombie on Hard may call
//! another of its kind from 7 to 40 blocks away to fight its target.
use crate::game::ServerGame;
use sunrise_core::random::{LegacyRandom, RandomSource};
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
    pub(in crate::game::server_side) fn call_reinforcements(&mut self, caller: u32, target: Who) {
        let Some(index) = self
            .common
            .entities
            .mobs
            .iter()
            .position(|m| m.core.id == caller)
        else {
            return;
        };
        if self.common.world.health_rules.difficulty != Difficulty::Hard {
            return;
        }
        let zombie = &mut self.common.entities.mobs[index];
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
        let from = [
            zombie.core.position.x.floor() as i32,
            zombie.core.position.y.floor() as i32,
            zombie.core.position.z.floor() as i32,
        ];
        let mut own = std::mem::replace(&mut zombie.random, LegacyRandom::new(0));
        let mut rules = std::mem::replace(
            &mut self.common.world.random,
            crate::rng_count::placeholder_level(LegacyRandom::new(0)),
        );
        let lent = crate::game::server_side::native_level_spawning::LevelRandomLent::start();
        let spot = self.reinforcement_spot(&kind, from, &mut own, &mut rules);
        self.common.entities.mobs[index].random = own;
        drop(lent);
        self.common.world.random = rules;
        let Some(spot) = spot else {
            return;
        };
        let Some(id) = self.spawn_mob(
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
            .and_then(|host| host.mob_players.get(&caller).copied())
            .or(self.server.lan_acting);
        self.set_event_ai_target(id, Some(target), player);
        if let Some(reinforcement) = self
            .common
            .entities
            .mobs
            .iter_mut()
            .find(|m| m.core.id == id)
        {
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
        let caller = &mut self.common.entities.mobs[index];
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
        kind: &MobType,
        from: [i32; 3],
        own: &mut LegacyRandom,
        rules: &mut LegacyRandom,
    ) -> Option<[i32; 3]> {
        let level = self.natural_level();
        let (width, height) = (kind.width as f32, kind.height as f32);
        for _ in 0..ATTEMPTS {
            let [x, y, z] = from.map(|v| v + offset(own));
            if !spawn_rules::is_spawn_position_ok(&kind.id, kind.species, &level, x, y, z)
                || !spawn_rules::check_spawn_rules(
                    kind.into(),
                    &level,
                    Reason::Reinforcement,
                    rules,
                    [x, y, z],
                )
            {
                continue;
            }
            // setPos(x, y, z): the box is centred on the block's corner.
            let bounds =
                spawn_selection::spawn_box(f64::from(x), f64::from(y), f64::from(z), width, height);
            // Drowned.canSpawnInLiquids.
            let wet_ok = kind.species == Species::Drowned
                || !spawn_selection::contains_any_liquid(&level, bounds);
            if !level.alive_player_near(f64::from(x), f64::from(y), f64::from(z), 7.0)
                && level.unobstructed(bounds)
                && level.no_collision(bounds)
                && wet_ok
            {
                return Some([x, y, z]);
            }
        }
        None
    }
}
