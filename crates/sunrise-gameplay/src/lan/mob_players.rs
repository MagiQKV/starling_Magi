//! Which player a mob sees in an open world, and how the blocks that look for players see a guest.
use crate::lan::player_grid::{PlayerFacts, PlayerGrid, Tier};
use sunrise_core::geometry::{Aabb, Vec3};
pub use sunrise_gameplay_common::lan::mob_players::{GuestViews, acts_on_player};
use sunrise_sim::mobs::{Mob, PlayerView, Species, Who};
use sunrise_sim::store::base::EntityBase;

/// The player a mob sees this tick: `None` for the host, else a guest.
/// A mob's target is one player (`Mob.getTarget` is an entity): while it has
/// one, it keeps that player, host or guest, as long as they are in play, and
/// its goals drop a target that stopped being valid; it never passes to
/// another player. A mob that a guest hurt in the last 100 ticks
/// (`LivingEntity.getLastHurtByMob`), or an angry golem, keeps that guest while
/// they are still a valid target; otherwise it sees the nearest player
/// (`TargetingConditions`: alive, neither creative nor spectator), or the
/// nearest one that is not a spectator if none qualifies.
pub fn player_for(
    m: &Mob,
    base: &EntityBase,
    host: Option<&PlayerView>,
    guests: &GuestViews,
    bound: Option<u32>,
) -> Option<u32> {
    player_for_in(m, base, &Linear { host, guests }, bound)
}

/// [`player_for`] over any [`SeenPlayers`], such as a level's [`PlayerGrid`].
pub fn player_for_in(
    m: &Mob,
    base: &EntityBase,
    players: &impl SeenPlayers,
    bound: Option<u32>,
) -> Option<u32> {
    let at = base.position();
    // A tame cat reads its owner wherever they are while they sleep, or just
    // woke up (`CatRelaxOnOwnerGoal` uses `getOwner`, not the nearest player).
    if m.species() == Species::Cat
        && m.extra.tame
        && let Some(owner) = m.extra.owner
        && let Some(seen) = players.first_of(owner, |f| f.asleep)
    {
        return seen;
    }
    // An iron golem's anger is for the player who hit it (`NeutralMob` keeps
    // the angry-at UUID), and outlasts the 100 ticks of `getLastHurtByMob`:
    // while it lasts, the golem keeps that player, not whoever is nearest.
    let angry = m.species() == Species::IronGolem && m.extra.angry_at == Some(Who::Player);
    let targeting = m.ai.target == Some(Who::Player)
        || angry
        || m.ai.last_hurt_by == Some(Who::Player)
            && base.tick_count as i32 - m.ai.last_hurt_by_time <= 100;
    // A tame wolf, cat or parrot sees its owner (`TamableAnimal.getOwner`), while they
    // are in play, whoever is nearer. Not while it targets or was just hurt by
    // a player: then `Who::Player` is that attacker, whoever it is, and the
    // owner goals ignore it until the wolf lets go.
    if !targeting
        && matches!(m.species(), Species::Wolf | Species::Cat | Species::Parrot)
        && m.extra.tame
        && let Some(owner) = m.extra.owner
        && let Some(seen) = players.first_of(owner, |f| f.alive)
    {
        return seen;
    }
    // A mob on a player's lead follows and measures its rope against the
    // player who holds it, not whoever is nearest or in survival mode.
    if m.extra.leash == Some(sunrise_sim::mobs::leash::Holder::Player)
        && let Some(holder) = m.extra.leash_player
        && let Some(seen) = players.first_of(holder, |_| true)
    {
        return seen;
    }
    let aimed = m.ai.target == Some(Who::Player);
    choose_in(at, targeting, aimed, players, bound)
}

pub fn choose(
    at: Vec3,
    targeting: bool,
    aimed: bool,
    host: Option<&PlayerView>,
    guests: &GuestViews,
    bound: Option<u32>,
) -> Option<u32> {
    choose_in(at, targeting, aimed, &Linear { host, guests }, bound)
}

/// [`choose`] over any [`SeenPlayers`], such as a level's [`PlayerGrid`].
pub fn choose_in(
    at: Vec3,
    targeting: bool,
    aimed: bool,
    players: &impl SeenPlayers,
    bound: Option<u32>,
) -> Option<u32> {
    if aimed {
        match bound {
            Some(conn) if players.guest_where(conn, |_| true) => return Some(conn),
            None if players.has_host() => return None,
            _ => {}
        }
    }
    if targeting
        && let Some(conn) = bound
        && players.guest_where(conn, PlayerFacts::targetable)
    {
        return Some(conn);
    }
    players
        .nearest(at, Tier::Targetable)
        .or_else(|| players.nearest(at, Tier::Present))
        .flatten()
}

/// The players a mob decision reads; a player is `None` for the host, else a guest's connection.
pub trait SeenPlayers {
    fn has_host(&self) -> bool;
    /// The first player, host first, with this UUID whose facts pass `ok`.
    fn first_of(&self, uuid: [i32; 4], ok: impl Fn(PlayerFacts) -> bool) -> Option<Option<u32>>;
    /// Whether a guest on this connection passes `ok`.
    fn guest_where(&self, conn: u32, ok: impl Fn(PlayerFacts) -> bool) -> bool;
    /// The first player, host first, strictly nearer than every earlier one in the tier.
    fn nearest(&self, at: Vec3, tier: Tier) -> Option<Option<u32>>;
}

/// The host and the guests as given, scanned in order.
struct Linear<'a> {
    host: Option<&'a PlayerView>,
    guests: &'a GuestViews,
}

impl SeenPlayers for Linear<'_> {
    fn has_host(&self) -> bool {
        self.host.is_some()
    }
    fn first_of(&self, uuid: [i32; 4], ok: impl Fn(PlayerFacts) -> bool) -> Option<Option<u32>> {
        let hit = |v: &PlayerView| v.uuid == uuid && ok(PlayerFacts::of(v));
        if self.host.is_some_and(hit) {
            return Some(None);
        }
        self.guests
            .iter()
            .find(|(_, v)| hit(v))
            .map(|(conn, _)| Some(*conn))
    }
    fn guest_where(&self, conn: u32, ok: impl Fn(PlayerFacts) -> bool) -> bool {
        self.guests
            .iter()
            .any(|(c, v)| *c == conn && ok(PlayerFacts::of(v)))
    }
    fn nearest(&self, at: Vec3, tier: Tier) -> Option<Option<u32>> {
        let d = |v: &PlayerView| at.distance_squared(v.position);
        let ok = |v: &PlayerView| tier.admits(PlayerFacts::of(v));
        let mut best = self.host.filter(|v| ok(v)).map(|v| (None, d(v)));
        for (conn, v) in self.guests.iter().filter(|(_, v)| ok(v)) {
            if best.is_none_or(|(_, b)| d(v) < b) {
                best = Some((Some(*conn), d(v)));
            }
        }
        best.map(|(conn, _)| conn)
    }
}

impl SeenPlayers for PlayerGrid {
    fn has_host(&self) -> bool {
        PlayerGrid::has_host(self)
    }
    fn first_of(&self, uuid: [i32; 4], ok: impl Fn(PlayerFacts) -> bool) -> Option<Option<u32>> {
        PlayerGrid::first_of(self, uuid, ok).map(|row| row.conn)
    }
    fn guest_where(&self, conn: u32, ok: impl Fn(PlayerFacts) -> bool) -> bool {
        PlayerGrid::guest_where(self, conn, ok)
    }
    fn nearest(&self, at: Vec3, tier: Tier) -> Option<Option<u32>> {
        PlayerGrid::nearest(self, at, tier).map(|row| row.conn)
    }
}

// Expressions stay at their original field positions, including the acting armour hook.
macro_rules! player_view_from_motion {
    (
        $motion:ident, $position:expr, $bounds:expr, $eye:expr, $armor:expr, $effects:expr,
        creative: $creative:expr,
        sneaking: $sneaking:expr,
        look: $look:expr,
        main_hand: $main_hand:expr,
        off_hand: $off_hand:expr,
        spectator: $spectator:expr,
        gold_armor: $gold_armor:expr,
        hurt_by: $hurt_by:expr,
        velocity: $velocity:expr,
        yaw: $yaw:expr,
        sprinting: $sprinting:expr,
        hero: $hero:expr,
        uuid: $uuid:expr,
        remote: $remote:expr,
        sleeping: $sleeping:expr,
        sleep_timer: $sleep_timer:expr,
        vehicle_id: $vehicle_id:expr,
        vehicle_view: $vehicle_view:expr $(,)?
    ) => {
        sunrise_sim::mobs::PlayerView {
            position: $position,
            bounds: $bounds,
            eye: $eye,
            alive: !$motion.health.dead_or_dying(),
            invulnerable: $motion.invulnerable
                || $motion.health.permanently_invulnerable
                || $motion.health.invulnerable_time > 0,
            creative: $creative,
            sneaking: $sneaking,
            swimming: $motion.swimming,
            look: $look,
            main_hand: $main_hand,
            off_hand: ($off_hand).as_ref().map(|s| s.item.clone()),
            head: ($armor)[0].as_ref().map(|s| s.item.clone()),
            chest: ($armor)[1].as_ref().map(|s| s.item.clone()),
            legs: ($armor)[2].as_ref().map(|s| s.item.clone()),
            feet: ($armor)[3].as_ref().map(|s| s.item.clone()),
            armor_cover: ($armor).iter().filter(|slot| slot.is_some()).count() as f32 / 4.0,
            invisible: ($effects).get("invisibility").is_some(),
            spectator: $spectator,
            gold_armor: $gold_armor,
            hurt_by: $hurt_by,
            last_hurt: $motion.health.last_hurt_mob,
            velocity: $velocity,
            yaw: $yaw,
            sprinting: $sprinting,
            riding: ($vehicle_id).is_some(),
            hero: $hero,
            effects: ($effects).list.iter().map(|e| e.id).collect(),
            uuid: $uuid,
            remote: $remote,
            sleeping: $sleeping,
            sleep_timer: $sleep_timer,
            passenger: ($vehicle_id).is_some(),
            riding_vehicle: $vehicle_id,
            vehicle: ($vehicle_id).and_then($vehicle_view),
        }
    };
}

pub(crate) use player_view_from_motion;

/// A guest's `player_view`, taken with their state swapped in, as the mobs see
/// them. Their last attacker and last victim stay: a tamed wolf defends and
/// helps whoever owns it (`OwnerHurtByTargetGoal`, `OwnerHurtTargetGoal`), and
/// the window's own player is a guest of its server thread.
pub fn guest_view(mut v: PlayerView, uuid: u128, moved: [f64; 3]) -> PlayerView {
    v.hero = false;
    v.velocity = Vec3::new(moved[0], moved[1], moved[2]);
    v.uuid = sunrise_sim::lan::playerdata::uuid_ints(uuid);
    v.remote = true;
    v
}

/// A guest as the blocks that look for players see them
/// (`PlayerDetector`, `level.getPlayers`: the dead ones too).
pub struct Present {
    pub uuid: [i32; 4],
    pub position: [f64; 3],
    pub eye: [f64; 3],
    pub height: f32,
    pub creative: bool,
    pub spectator: bool,
    pub alive: bool,
    /// Trial Omen, else Bad Omen, among the guest's effects.
    pub omen: Option<sunrise_sim::mobs::trial_spawner::Omen>,
}

/// `TrialSpawner.findPlayerWithOminousEffect`: Trial Omen first, then Bad Omen.
pub fn omen_of(
    effects: &sunrise_level::effects::PlayerEffects,
) -> Option<sunrise_sim::mobs::trial_spawner::Omen> {
    use sunrise_sim::mobs::trial_spawner::Omen;
    if effects.get("trial_omen").is_some() {
        Some(Omen::Trial)
    } else {
        effects.get("bad_omen").map(|_| Omen::Bad)
    }
}

/// A guest's bounding box, by its pose (`Avatar.POSES`).
pub fn guest_bounds(g: sunrise_sim::lan::GuestRead<'_>) -> Aabb {
    g.bounds()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::player_grid::tests::view;
    use sunrise_core::random::{LegacyRandom, RandomSource};

    fn pick<T: Copy>(r: &mut LegacyRandom, from: &[T]) -> T {
        from[r.next_int_bound(from.len() as i32).unwrap() as usize]
    }

    fn coord(r: &mut LegacyRandom, odd: bool) -> f64 {
        if odd && r.next_int_bound(30).unwrap() == 0 {
            pick(r, &[f64::NAN, f64::INFINITY, -2.0e9])
        } else {
            pick(
                r,
                &[
                    -160.0, -64.0, -48.0, -0.0, 0.0, 16.0, 48.0, 64.0, 128.0, 640.0,
                ],
            )
        }
    }

    fn player(r: &mut LegacyRandom, odd: bool) -> PlayerView {
        let at = Vec3::new(coord(r, odd), pick(r, &[64.0, 64.5]), coord(r, odd));
        let mut v = view(at, 0.3);
        v.uuid = [r.next_int_bound(6).unwrap(), 0, 0, 0];
        v.alive = r.next_int_bound(4).unwrap() != 0;
        v.creative = r.next_int_bound(4).unwrap() == 0;
        v.spectator = r.next_int_bound(5).unwrap() == 0;
        v.sleeping = r.next_int_bound(4).unwrap() == 0;
        v
    }

    #[test]
    fn the_grid_decides_as_the_scan_does() {
        let mut r = LegacyRandom::new(2026);
        let mut grid = PlayerGrid::default();
        for _ in 0..800 {
            let odd = r.next_int_bound(4).unwrap() == 0;
            let host = (r.next_int_bound(2).unwrap() == 0).then(|| player(&mut r, odd));
            let guests: GuestViews = (0..r.next_int_bound(24).unwrap())
                .map(|_| (r.next_int_bound(12).unwrap() as u32, player(&mut r, odd)))
                .collect();
            grid.refresh(host.as_ref(), &guests);
            let revision = grid.revision();
            assert!(!grid.refresh(host.as_ref(), &guests));
            assert_eq!(grid.revision(), revision);
            let linear = Linear {
                host: host.as_ref(),
                guests: &guests,
            };
            for _ in 0..8 {
                let at = Vec3::new(coord(&mut r, true), 64.0, coord(&mut r, true));
                for tier in [Tier::Targetable, Tier::Present] {
                    assert_eq!(
                        grid.nearest(at, tier).map(|row| row.conn),
                        linear.nearest(at, tier)
                    );
                }
                let bound = pick(&mut r, &[None, Some(0), Some(3), Some(7), Some(12)]);
                for (targeting, aimed) in
                    [(false, false), (true, false), (true, true), (false, true)]
                {
                    assert_eq!(
                        choose_in(at, targeting, aimed, &grid, bound),
                        choose(at, targeting, aimed, host.as_ref(), &guests, bound),
                    );
                }
            }
            for uuid in (0..7).map(|k| [k, 0, 0, 0]) {
                let asleep = |f: PlayerFacts| f.asleep;
                let alive = |f: PlayerFacts| f.alive;
                assert_eq!(
                    SeenPlayers::first_of(&grid, uuid, asleep),
                    linear.first_of(uuid, asleep)
                );
                assert_eq!(
                    SeenPlayers::first_of(&grid, uuid, alive),
                    linear.first_of(uuid, alive)
                );
                assert_eq!(
                    SeenPlayers::first_of(&grid, uuid, |_| true),
                    linear.first_of(uuid, |_| true)
                );
            }
        }
        let counters = grid.counters();
        assert!(counters.ring_queries > 0 && counters.short_scans > 0 && counters.domain_scans > 0);
    }
}
