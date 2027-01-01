//! Player statistics (`ServerStatsCounter`): the custom counters, blocks
//! mined, items used/crafted/broken/picked up/dropped and mobs killed or
//! killed by, saved to `players/stats/<uuid>.json`, plus the phantom
//! spawner that reads the time since rest (`PhantomSpawner`).
use super::Dim;
#[cfg(any(test, feature = "test-support"))]
use std::path::PathBuf;
use sunrise_core::{geometry::Vec3, identifier::Identifier, jmath, random::RandomSource};
use sunrise_gameplay_common::game::PhantomSpawnResult;

pub use sunrise_gameplay_common::stats::{Stats, locate_player_json, player_json};
use sunrise_gameplay_common::stats::{namespaced, stat_registry};

/// One player `PhantomSpawner.tick` visits. `identity` is the server player's uuid and
/// name, absent for a game's own player, which no server player stands for.
struct PhantomTarget {
    position: Vec3,
    since_rest: i32,
    identity: Option<(u128, String)>,
}

impl crate::game::ServerGame<'_> {
    /// Resolve a hook's complete award before any statistic, scoreboard or packet is changed.
    /// Only listener calls allocate; ordinary per-tick awards keep their borrowed identifiers.
    pub(in crate::game::server_side) fn edited_stat_award(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: u128,
        name: &str,
        ty: &str,
        key: &str,
        n: i32,
    ) -> Option<(String, String, i32)> {
        let mut new_ty = ty.to_owned();
        let mut new_key = key.to_owned();
        let mut amount = n;
        let mut cancel = false;
        self.native_player_stat_award(
            lp,
            player,
            name,
            &mut new_ty,
            &mut new_key,
            &mut amount,
            &mut cancel,
        );
        if cancel {
            return None;
        }
        let valid = amount >= 0
            && stat_registry(&new_ty).is_some_and(|registry| {
                // Unlike a save document, rewrites must already use the canonical spelling
                // shared by counters, criteria and packets.
                let (Some(ty), Some(key)) = (
                    Identifier::parse_namespaced(&new_ty),
                    Identifier::parse_namespaced(&new_key),
                ) else {
                    return false;
                };
                self.stat_registry_contains("minecraft:stat_type", &ty)
                    && self.stat_registry_contains(registry, &key)
            });
        if valid {
            Some((new_ty, new_key, amount))
        } else {
            static WARNED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                log::warn!(
                    "player_stat_award refused invalid rewrite ({new_ty}/{new_key}, {amount}); retaining original award"
                );
            }
            Some((ty.to_owned(), key.to_owned(), n))
        }
    }
    pub(in crate::game::server_side) fn stat_registry_contains(
        &self,
        registry: &str,
        id: &Identifier,
    ) -> bool {
        if let Some(host) = self.server.lan.as_ref() {
            return Identifier::parse_namespaced(registry)
                .is_some_and(|registry| host.hub.synced_id(&registry, id).is_some());
        }
        self.common
            .ui
            .registries
            .ids(registry)
            .iter()
            .any(|entry| entry.split_once(':') == Some((id.namespace(), id.path())))
    }

    /// Runs `f` on the owner's statistics file under the open world's admission.
    fn in_stats_file<T>(&self, f: impl FnOnce(&std::path::Path) -> T) -> Option<T> {
        let uuid = self.common.level.player_uuid?;
        let name = self.common.options.player_name();
        self.with_world_dir(|world| f(&locate_player_json(world, "stats", uuid, &name)))
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn stats_path(&self) -> Option<PathBuf> {
        self.in_stats_file(std::path::Path::to_path_buf)
    }
    /// `ServerStatsCounter.parseLocal`.
    pub(in crate::game) fn load_stats(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if lp.common.pl.stats.loaded || !self.common.is_logical_server() || self.no_player_here(lp)
        {
            return;
        }
        lp.common.pl.stats.loaded = true;
        if let Some(values) = self.in_stats_file(|path| Stats::read(path).values) {
            lp.common.pl.stats.values = values;
        }
    }
    /// `ServerStatsCounter.save`.
    pub fn save_stats(&self, lp: &crate::game::server_side::ServerTurn) {
        if !lp.common.pl.stats.loaded
            || self.no_player_here(lp)
            || self
                .server
                .crash_save
                .holds_interrupted(self.server.players.actor_conn())
        {
            return;
        }
        let stats = &lp.common.pl.stats;
        self.in_stats_file(|path| stats.write(path));
    }
    /// `ServerPlayer.awardStat`: `n` more of the statistic `ty` (a bare type
    /// such as `used`) and `key`, unless a native mod cancels the award.
    pub fn award_stat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ty: &str,
        key: &str,
        n: i32,
    ) {
        if self.server.players.actor_fake() {
            return;
        }
        let who = mod_api::__private::listened(mod_api::HookId::PlayerStatAward)
            .then(|| {
                let players = &self.server.players;
                players
                    .actor_uuid()
                    .zip(players.actor_name().map(str::to_owned))
            })
            .flatten();
        self.award_stat_to(
            lp,
            ty,
            key,
            n,
            move |_| who,
            |_game, lp| &mut lp.common.pl.stats,
        );
    }

    pub(in crate::game) fn server_award_stat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ty: &str,
        key: &str,
        n: i32,
    ) {
        self.award_stat(lp, ty, key, n);
    }

    /// Edit the award before borrowing its owner's stats. The normal counter,
    /// dirty set and scoreboard event are all written by `Stats::add`.
    pub(in crate::game::server_side) fn award_stat_to(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ty: &str,
        key: &str,
        n: i32,
        identity: impl FnOnce(&Self) -> Option<(u128, String)>,
        stats: impl for<'a> FnOnce(
            &'a mut Self,
            &'a mut crate::game::server_side::ServerTurn,
        ) -> &'a mut Stats,
    ) {
        // No listener, no player name copied: per-tick counters come through here.
        if mod_api::__private::listened(mod_api::HookId::PlayerStatAward)
            && let Some((player, name)) = identity(self)
        {
            if let Some((ty, key, amount)) = namespaced(ty, |stat_type| {
                self.edited_stat_award(lp, player, &name, stat_type, key, n)
            }) {
                stats(self, lp).add(ty.strip_prefix("minecraft:").unwrap_or(&ty), &key, amount);
            }
        } else {
            stats(self, lp).add(ty, key, n);
        }
    }
    /// `Player.awardStat(Identifier)`: `n` more of the custom statistic `key`.
    pub(in crate::game) fn award_custom_stat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: &str,
        n: i32,
    ) {
        namespaced(key, |key| self.award_stat(lp, "custom", key, n));
    }

    pub(in crate::game) fn server_award_custom_stat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: &str,
        n: i32,
    ) {
        self.award_custom_stat(lp, key, n);
    }
    /// `ServerPlayer.awardStat` for a causing entity, regardless of who owns the acting turn.
    pub(in crate::game::server_side) fn award_custom_stat_for(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: u32,
        key: &str,
        n: i32,
    ) {
        use crate::game::server_side::lan_actions_server::CombatPlayer;
        use crate::game::server_side::players::Member;
        match self.combat_player(lp, player) {
            Some(CombatPlayer::Actor) => self.award_custom_stat(lp, key, n),
            Some(CombatPlayer::Home { row: None, .. }) => {
                self.award_displaced_stat(lp, Member::Console, key, n)
            }
            Some(CombatPlayer::Home {
                row: Some(guest), ..
            }) => match self.server.players.suspension_of_conn(guest.conn) {
                Some(suspended) => self.award_displaced_stat(lp, suspended.member, key, n),
                None => {
                    self.as_player(lp, guest.conn, |g, lp| g.award_custom_stat(lp, key, n));
                }
            },
            None => {}
        }
    }

    pub(in crate::game::server_side) fn award_displaced_stat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        member: crate::game::server_side::players::Member,
        key: &str,
        n: i32,
    ) {
        use crate::game::server_side::players::Member;
        let fake = match member {
            Member::Console => false,
            Member::Player(key) => self
                .server
                .players
                .identity(key)
                .is_some_and(|identity| identity.fake),
        };
        if fake || self.server.players.record(member).is_none() {
            return;
        }
        namespaced(key, |key| {
            self.award_stat_to(
                lp,
                "custom",
                key,
                n,
                |game| match member {
                    Member::Console => None,
                    Member::Player(key) => game
                        .server
                        .players
                        .identity(key)
                        .map(|identity| (identity.uuid, identity.name.to_string())),
                },
                |game, _lp| {
                    &mut game
                        .server
                        .players
                        .record_mut(member)
                        .expect("a suspended turn keeps its outer player's boxes")
                        .common
                        .stats
                },
            );
        });
    }
    /// The per-tick counters (`Player.tick`/`ServerPlayer.tick` awardStat).
    pub(in crate::game::server_side) fn tick_player_stat_counters(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.load_stats(lp);
        self.count_tick_stats(lp, lp.common.pl.sleeping.is_some());
        self.tick_movement_stats(lp);
    }
    /// `Player.tick`'s counters for the player in `self.player`.
    pub(in crate::game::server_side) fn count_tick_stats(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        sleeping: bool,
    ) {
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        let alive = !p.health.dead_or_dying();
        let crouching = p.pose == sunrise_sim::pose::Pose::Crouching;
        self.award_custom_stat(lp, "play_time", 1);
        self.award_custom_stat(lp, "total_world_time", 1);
        if alive {
            self.award_custom_stat(lp, "time_since_death", 1);
        }
        if crouching {
            self.award_custom_stat(lp, "sneak_time", 1);
        }
        // ServerPlayer.doTick: dead or alive, every tick out of bed.
        if !sleeping {
            self.award_custom_stat(lp, "time_since_rest", 1);
        }
    }
    fn tick_movement_stats(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        let d = p.position.subtract(self.common.previous_position);
        self.movement_stats(lp, d);
    }
    /// `Player.checkMovementStatistics` / `checkRidingStatistics` for one move.
    pub(in crate::game::server_side) fn movement_stats(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        d: Vec3,
    ) {
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        let horizontal = jmath::round_f32((d.x * d.x + d.z * d.z).sqrt() as f32 * 100.0);
        let total = jmath::round_f32((d.x * d.x + d.y * d.y + d.z * d.z).sqrt() as f32 * 100.0);
        // Teleports are not travel.
        if total <= 0 || total > 1000 {
            return;
        }
        let crouching = p.pose == sunrise_sim::pose::Pose::Crouching;
        let feet = [
            p.position.x.floor() as i32,
            p.position.y.floor() as i32,
            p.position.z.floor() as i32,
        ];
        let eye_in_water = self.common.res.facts().get(lp.common.lv.world.block(
            feet[0],
            (p.position.y + f64::from(p.dimensions.eye_height)).floor() as i32,
            feet[2],
        ));
        let in_water = self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(feet[0], feet[1], feet[2]))
            .fluid
            == sunrise_items::blocks::Fluid::Water;
        let on_ground = p.ground.on_ground;
        let (sprinting, gliding, swimming) = (
            p.sprinting,
            p.fall_flying,
            p.pose == sunrise_sim::pose::Pose::Swimming,
        );
        let climbing = p.last_climbable.is_some() && d.y > 0.0;
        let riding = self.server_acting_vehicle_id(lp).map(|id| {
            lp.common
                .lv
                .bodies
                .mobs
                .iter()
                .find(|(key, _)| {
                    lp.common
                        .lv
                        .store
                        .base(*key)
                        .is_some_and(|b| b.id.get() == id)
                })
                .map(|(_, m)| m.species())
                .ok_or(())
        });
        match riding {
            Some(Ok(sp)) => {
                use sunrise_sim::mobs::Species;
                // `checkRidingStatistics`: only these mounts count, the horse
                // family by the full 3D distance; any other mount nothing.
                match sp {
                    Species::Pig => self.award_custom_stat(lp, "pig_one_cm", total),
                    Species::Strider => self.award_custom_stat(lp, "strider_one_cm", total),
                    Species::HappyGhast => self.award_custom_stat(lp, "happy_ghast_one_cm", total),
                    Species::Nautilus | Species::ZombieNautilus => {
                        self.award_custom_stat(lp, "nautilus_one_cm", total)
                    }
                    sp if sunrise_sim::mobs::equine::is_equine(sp) => {
                        self.award_custom_stat(lp, "horse_one_cm", total)
                    }
                    _ => {}
                }
            }
            Some(Err(())) => {
                let riding_id = self.server_acting_vehicle_id(lp);
                let is_riding = |key: &sunrise_sim::store::key::EntityKey| {
                    lp.common
                        .lv
                        .store
                        .base(*key)
                        .is_some_and(|b| Some(b.id.get()) == riding_id)
                };
                if lp
                    .common
                    .lv
                    .bodies
                    .boats
                    .iter()
                    .any(|(key, _)| is_riding(&key))
                {
                    self.award_custom_stat(lp, "boat_one_cm", total)
                } else if lp
                    .common
                    .lv
                    .bodies
                    .carts
                    .iter()
                    .any(|(key, _)| is_riding(&key))
                {
                    self.award_custom_stat(lp, "minecart_one_cm", total)
                }
            }
            None if swimming => self.award_custom_stat(lp, "swim_one_cm", total),
            None if eye_in_water.fluid == sunrise_items::blocks::Fluid::Water => {
                self.award_custom_stat(lp, "walk_under_water_one_cm", total)
            }
            None if in_water => {
                if horizontal > 0 {
                    self.award_custom_stat(lp, "walk_on_water_one_cm", horizontal)
                }
            }
            None if climbing => {
                self.award_custom_stat(lp, "climb_one_cm", jmath::round_f64(d.y * 100.0) as i32)
            }
            None if on_ground => {
                if horizontal > 0 {
                    if sprinting {
                        self.award_custom_stat(lp, "sprint_one_cm", horizontal)
                    } else if crouching {
                        self.award_custom_stat(lp, "crouch_one_cm", horizontal)
                    } else {
                        self.award_custom_stat(lp, "walk_one_cm", horizontal)
                    }
                }
            }
            None if gliding => self.award_custom_stat(lp, "aviate_one_cm", total),
            // Airborne and not gliding: more than 25 cm sideways per move
            // (creative flight, or a long jump), not only flying.
            None if horizontal > 25 => self.award_custom_stat(lp, "fly_one_cm", horizontal),
            None => {}
        }
    }
    /// `PhantomSpawner.tick` (`ServerLevel.tickCustomSpawners`): tired players
    /// under an open night sky draw phantoms. `spawn_enemies` is the chunk
    /// source's stored setting, independent of Peaceful difficulty. The game's
    /// own and hosted players count (a server thread's players are all hosted).
    pub(in crate::game) fn tick_phantom_spawner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        spawn_enemies: bool,
    ) {
        if !spawn_enemies
            || !self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_PHANTOMS)
            || lp.common.lv.dim() != Dim::Overworld
        {
            return;
        }
        if lp.common.pl.stats.phantom_tick_down() > 0 {
            return;
        }
        let r = lp.common.lv.world.random.get_mut();
        lp.common
            .pl
            .stats
            .phantom_tick_add((60 + r.next_int_bound(60).unwrap_or(0)) * 20);
        if self.sky_darken(lp) < 5 {
            return;
        }
        let rest = |s: &Stats| s.get("custom", "minecraft:time_since_rest");
        // `level.players()`: each player who isn't a spectator.
        let mut players = Vec::new();
        if let Some(p) = lp.common.pl.player.as_ref()
            && !self.common.spectator(&lp.common)
        {
            players.push(PhantomTarget {
                position: p.position,
                since_rest: rest(&lp.common.pl.stats),
                identity: None,
            });
        }
        if let Some(host) = self.server.lan.as_ref() {
            let level = lp.common.lv.dim().id();
            let records = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            for g in host
                .hub
                .guests
                .iter()
                .filter(|g| g.placed && g.participates_online() && g.dimension == level)
                .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
                .filter(|g| !g.spectator())
            {
                let since = self
                    .server
                    .players
                    .by_conn(host, g.conn)
                    .map_or(0, |p| rest(&p.common.stats));
                players.push(PhantomTarget {
                    position: {
                        let [x, y, z] = g.position();
                        Vec3::new(x, y, z)
                    },
                    since_rest: since,
                    identity: (!mod_api::__private::mods().is_empty())
                        .then(|| (g.uuid, g.name.clone())),
                });
            }
        }
        for target in players {
            self.spawn_phantoms_near(lp, target);
        }
    }
    /// Direct test entry for `PhantomSpawner.tick` with the chunk pass's eligibility check.
    #[cfg(any(test, feature = "test-support"))]
    pub fn spawn_phantoms(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if !self.server.world_debug
            && self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MOBS)
        {
            let spawn_enemies = lp.lv.chunk_spawn_enemies;
            self.tick_phantom_spawner(lp, spawn_enemies);
        }
    }
    /// One player's turn of `PhantomSpawner.tick`.
    fn spawn_phantoms_near(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: PhantomTarget,
    ) {
        let PhantomTarget {
            position,
            since_rest,
            identity,
        } = target;
        let pos = [
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        ];
        let difficulty_id = self.difficulty_id(lp);
        let mut result = None;
        let mut phantoms = None;
        if let Some((player, name)) = identity {
            phantoms = Some(phantom_group_size(
                lp.common.lv.world.random.get_mut(),
                difficulty_id,
            ));
            self.native_player_spawn_phantoms(lp, player, &name, pos, &mut result, &mut phantoms);
        }
        let attempt = match result.unwrap_or(PhantomSpawnResult::Default) {
            PhantomSpawnResult::Allow => true,
            PhantomSpawnResult::Default => {
                pos[1] >= lp.common.lv.dim().sea_level()
                    && crate::game::server_side::ServerAtRef {
                        g: &*self,
                        lp: &*lp,
                    }
                    .mob_world_base(&[])
                    .can_see_sky(pos[0], pos[1], pos[2])
            }
            PhantomSpawnResult::Deny => false,
            _ => unreachable!("PhantomSpawnResult: unhandled variant"),
        };
        if !attempt {
            return;
        }
        // `getCurrentDifficultyAt(playerPos).isHarderThan(random * 3)`.
        let difficulty = self
            .common
            .local_difficulty(&lp.common, [position.x, position.y, position.z]);
        let r = lp.common.lv.world.random.get_mut();
        if difficulty.effective <= r.next_float() * 3.0 {
            return;
        }
        if r.next_int_bound(since_rest.max(1)).unwrap_or(0) < 72000 {
            return;
        }
        // `playerPos.above(20 + nextInt(15)).east(-10 + nextInt(21)).south(...)`:
        // the height is drawn first.
        let up = 20 + r.next_int_bound(15).unwrap_or(0);
        let east = -10 + r.next_int_bound(21).unwrap_or(10);
        let south = -10 + r.next_int_bound(21).unwrap_or(10);
        let at = [pos[0] + east, pos[1] + up, pos[2] + south];
        if !self
            .common
            .res
            .facts()
            .is_air(lp.common.lv.world.block(at[0], at[1], at[2]))
        {
            return;
        }
        let group = phantoms.unwrap_or_else(|| {
            phantom_group_size(lp.common.lv.world.random.get_mut(), difficulty_id)
        });
        for _ in 0..group {
            let _ = self.spawn_mob(
                lp,
                "minecraft:phantom",
                [
                    f64::from(at[0]) + 0.5,
                    f64::from(at[1]),
                    f64::from(at[2]) + 0.5,
                ],
                false,
                sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                    sunrise_sim::mobs::spawn_rules::Reason::Natural,
                ),
            );
        }
    }
}

/// `1 + random.nextInt(difficulty.getId() + 1)` of `PhantomSpawner.tick`: Peaceful still draws.
fn phantom_group_size(random: &mut impl RandomSource, difficulty_id: i32) -> i32 {
    1 + random.next_int_bound(difficulty_id + 1).unwrap_or(0)
}

use sunrise_gameplay_common::game::weather::WeatherGameExt as _;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phantom_group_size_follows_difficulty() {
        // Expected from java.util.Random(12345): 1 + nextInt(id + 1), six draws each.
        let expected: [(i32, [i32; 6]); 4] = [
            (0, [1, 1, 1, 1, 1, 1]),
            (1, [1, 2, 2, 2, 2, 1]),
            (2, [2, 2, 1, 1, 2, 2]),
            (3, [2, 3, 4, 4, 4, 1]),
        ];
        for (id, sizes) in expected {
            let mut r = sunrise_core::random::LegacyRandom::new(12345);
            let got: Vec<i32> = (0..6).map(|_| phantom_group_size(&mut r, id)).collect();
            assert_eq!(got, sizes, "difficulty {id}");
        }
    }
}
