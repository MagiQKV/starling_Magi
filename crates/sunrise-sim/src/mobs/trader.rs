//! The wandering trader (`WanderingTrader`): drinking invisibility at night
//! and milk by day, fleeing monsters, walking to the place it came to
//! visit, staying within its home, trading and leaving after its despawn
//! delay.
use super::{
    Mob, MobEvent, MobSyncedWork, MobWorld, Species,
    goals::{
        Avoid, AvoidEntity, Cx, Float, Goal, JUMP, LOOK, LookAtPlayer, MOVE, Panic, Stroll,
        goal_clone,
    },
};
use crate::store::base::{BaseFlags, EntityBase, RemovalReason};
use sunrise_core::random::RandomSource;

// Trader state: `point` the wander target, `ints[5]` the despawn delay, `flag2` whether
// a player is trading with it and `using_item` how long it has been
// drinking.

/// `WanderingTraderSpawner.spawn`: set the trader's visit and home.
pub fn start_visit(m: &mut Mob, reference: [i32; 3]) {
    m.extra.ints[5] = DESPAWN_DELAY;
    m.extra.point = Some(reference.map(f64::from));
    m.ai.restore_home(reference, 16);
}

/// `WanderingTraderSpawner`: how long a spawned trader stays.
pub const DESPAWN_DELAY: i32 = 48000;
const DRINK_TICKS: i32 = 32;
const INVISIBILITY: &str = "minecraft:invisibility";

pub fn register(m: &mut Mob) {
    let g = &mut m.ai.goals;
    g.add(0, Float);
    g.add(
        0,
        DrinkItem {
            item: "minecraft:potion",
            finish_sound: "entity.wandering_trader.disappeared",
            dark: true,
        },
    );
    g.add(
        0,
        DrinkItem {
            item: "minecraft:milk_bucket",
            finish_sound: "entity.wandering_trader.reappeared",
            dark: false,
        },
    );
    g.add(1, TradeWithPlayer);
    for (species, distance) in [
        (Species::Zombie, 8.0),
        (Species::Evoker, 12.0),
        (Species::Vindicator, 8.0),
        (Species::Vex, 8.0),
        (Species::Pillager, 15.0),
        (Species::Illusioner, 12.0),
        (Species::Zoglin, 10.0),
    ] {
        // `Zombie.class` covers the zombie family.
        let list = if species == Species::Zombie {
            vec![
                Species::Zombie,
                Species::Husk,
                Species::Drowned,
                Species::ZombieVillager,
                Species::ZombifiedPiglin,
            ]
        } else {
            vec![species]
        };
        g.add(
            1,
            AvoidEntity::new(Avoid::Species(list), distance, 0.5, 0.5),
        );
    }
    g.add(1, Panic::new(0.5));
    g.add(1, LookAtTradingPlayer);
    g.add(
        2,
        WanderToPosition {
            stop: 2.0,
            speed: 0.35,
        },
    );
    g.add(4, MoveTowardsRestriction::new(0.35));
    g.add(8, Stroll::avoiding_water(0.35));
    g.add(9, LookAtPlayer::interact(3.0, 1.0));
    g.add(10, LookAtPlayer::mobs(8.0));
}
fn invisible(m: &Mob) -> bool {
    m.extra.effects.iter().any(|e| e.id == INVISIBILITY)
}
/// `UseItemGoal`: drink a potion of invisibility once it is dark outside,
/// or milk to clear it by day.
#[derive(Clone, Debug)]
struct DrinkItem {
    item: &'static str,
    finish_sound: &'static str,
    dark: bool,
}
impl Goal for DrinkItem {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        0
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // Fixed-time dimensions are neither dark nor bright outside.
        if self.dark {
            cx.w.is_dark_outside() && !invisible(m)
        } else {
            cx.w.is_bright_outside() && invisible(m)
        }
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        m.extra.using_item > 0
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        // The potion of invisibility keeps its contents (the item model tints by them).
        if self.item == "minecraft:potion" {
            m.extra.set_main_hand_stack(Some(
                crate::items::ItemStack::new(self.item, 1).with_potion("minecraft:invisibility"),
            ));
        } else {
            m.extra.set_main_hand(Some(self.item.into()));
        }
        m.extra.using_item = 1;
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
        if m.extra.using_item != 0 {
            m.extra.set_main_hand(None);
            m.extra.using_item = 0;
        }
        let pitch = m.random.next_float() * 0.2 + 0.9;
        let at = m.center(cx.base);
        cx.events.push(MobEvent::Sound(
            self.finish_sound,
            [at.x, at.y, at.z],
            1.0,
            pitch,
        ));
    }
}

/// `LivingEntity.updatingUsingItem`: the trader's goal starts the use, but
/// `completeUsingItem` belongs to the living tick, before its goal selector.
pub(super) fn tick_drink(
    m: &mut Mob,
    base: &EntityBase,
    events: &mut Vec<MobEvent>,
) -> Option<crate::items::ItemStack> {
    if m.extra.using_item == 0 {
        return None;
    }
    super::spear_use::count_use_tick(m);
    if m.extra.using_item <= DRINK_TICKS {
        return None;
    }
    m.extra.using_item = 0;
    let stack = m.extra.main_hand_stack()?.clone();
    let sound = if &*stack.item == "minecraft:milk_bucket" {
        "entity.wandering_trader.drink_milk"
    } else {
        "entity.wandering_trader.drink_potion"
    };
    let at = m.center(base);
    events.push(MobEvent::Sound(sound, [at.x, at.y, at.z], 1.0, 1.0));
    Some(stack)
}

/// `TradeWithPlayerGoal`: stand still while trading.
#[derive(Clone, Debug)]
struct TradeWithPlayer;
impl Goal for TradeWithPlayer {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        MOVE | JUMP
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        // `TradeWithPlayerGoal.canUse`: alive, dry, on the ground, not hurt
        // recently, and within four blocks of the trading player.
        m.extra.flag2
            && cx.synced.alive()
            && m.hurt_time <= 0
            && !cx.base.flags.contains(BaseFlags::IN_WATER)
            && cx.base.flags.contains(BaseFlags::ON_GROUND)
            && cx
                .w
                .selected_player()
                .is_some_and(|p| m.distance_sqr(cx.base, p.position) <= 16.0)
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, _: &mut Cx) {
        m.nav_stop();
    }
}
/// `LookAtTradingPlayerGoal`.
#[derive(Clone, Debug)]
struct LookAtTradingPlayer;
impl Goal for LookAtTradingPlayer {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        LOOK
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra.flag2 && cx.w.selected_player().is_some()
    }
    #[inline]
    fn every_tick(&self) -> bool {
        true
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        if let Some(p) = cx.w.selected_player() {
            m.look_at([p.position.x, p.eye[1], p.position.z]);
        }
    }
}
/// `WanderingTrader.WanderToPositionGoal`: head for the wander target, in
/// hops of ten blocks while it is far.
#[derive(Clone, Debug)]
struct WanderToPosition {
    stop: f64,
    speed: f64,
}
fn too_far(base: &EntityBase, p: [f64; 3], distance: f64) -> bool {
    // BlockPos.closerToCenterThan.
    let (x, y, z) = (p[0].floor() + 0.5, p[1].floor() + 0.5, p[2].floor() + 0.5);
    let at = base.position();
    let d = (x - at.x).powi(2) + (y - at.y).powi(2) + (z - at.z).powi(2);
    d >= distance * distance
}
impl Goal for WanderToPosition {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        MOVE
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        m.extra
            .point
            .is_some_and(|p| too_far(cx.base, p, self.stop))
    }
    #[inline]
    fn stop(&mut self, m: &mut Mob, _: &mut Cx) {
        m.extra.point = None;
        m.nav_stop();
    }
    #[inline]
    fn tick(&mut self, m: &mut Mob, cx: &mut Cx) {
        let Some(p) = m.extra.point else { return };
        if !m.ai.nav.is_done() {
            return;
        }
        if too_far(cx.base, p, 10.0) {
            let from = cx.base.position();
            let d = [
                p[0].floor() - from.x,
                p[1].floor() - from.y,
                p[2].floor() - from.z,
            ];
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-9);
            let at = [
                d[0] / len * 10.0 + from.x,
                d[1] / len * 10.0 + from.y,
                d[2] / len * 10.0 + from.z,
            ];
            m.nav_move_to(cx.base, cx.synced.read(), cx.w, at, self.speed);
        } else {
            m.nav_move_to(
                cx.base,
                cx.synced.read(),
                cx.w,
                [p[0].floor(), p[1].floor(), p[2].floor()],
                self.speed,
            );
        }
    }
}
/// `Mob.isWithinHome`.
pub fn within_home(m: &Mob, base: &EntityBase) -> bool {
    let Some((home, radius)) = m.ai.home else {
        return true;
    };
    let at = base.position();
    let pos = [
        at.x.floor() as i32,
        at.y.floor() as i32,
        at.z.floor() as i32,
    ];
    super::goals::within_home(home, radius, pos)
}
/// `MoveTowardsRestrictionGoal`, also the guardian's priority-5 goal.
#[derive(Clone, Debug)]
pub(crate) struct MoveTowardsRestriction {
    speed: f64,
    wanted: [f64; 3],
    /// `setFlags(MOVE, LOOK)`, which `Guardian.registerGoals` adds to it.
    look: bool,
}
impl MoveTowardsRestriction {
    pub(crate) fn new(speed: f64) -> Self {
        Self {
            speed,
            wanted: [0.0; 3],
            look: false,
        }
    }
    pub(crate) fn looking(mut self) -> Self {
        self.look = true;
        self
    }
}
impl Goal for MoveTowardsRestriction {
    goal_clone!();
    #[inline]
    fn flags(&self) -> u8 {
        if self.look { MOVE | LOOK } else { MOVE }
    }
    #[inline]
    fn can_use(&mut self, m: &mut Mob, cx: &mut Cx) -> bool {
        if within_home(m, cx.base) {
            return false;
        }
        let Some((h, _)) = m.ai.home else {
            return false;
        };
        let to = [
            f64::from(h[0]) + 0.5,
            f64::from(h[1]),
            f64::from(h[2]) + 0.5,
        ];
        match m.default_random_pos_towards(cx.base, cx.w, 16, 7, to, std::f64::consts::FRAC_PI_2) {
            Some(p) => {
                self.wanted = p;
                true
            }
            None => false,
        }
    }
    #[inline]
    fn can_continue(&mut self, m: &mut Mob, _: &mut Cx) -> bool {
        !m.ai.nav.is_done()
    }
    #[inline]
    fn start(&mut self, m: &mut Mob, cx: &mut Cx) {
        m.nav_move_to(cx.base, cx.synced.read(), cx.w, self.wanted, self.speed);
    }
}
/// `WanderingTrader.maybeDespawn` in `aiStep`.
pub fn ai_step(m: &mut Mob, synced: &mut MobSyncedWork, _w: &MobWorld) {
    if m.extra.ints[5] > 0 && !m.extra.flag2 {
        m.extra.ints[5] -= 1;
        if m.extra.ints[5] == 0 {
            synced.mark_removed(RemovalReason::Discarded);
        }
    }
}
#[cfg(test)]
fn test_base(at: sunrise_core::geometry::Vec3) -> EntityBase {
    let kind = mod_api::__private::entity_types::vanilla_key("minecraft:wandering_trader")
        .expect("the wandering trader is a vanilla type");
    let id = mod_api::EntityId::new(1).expect("a non-zero entity id");
    EntityBase::new(id, kind, [0; 4], at, crate::store::base::DEFAULT_MAX_AIR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_world::dimension_type::DimensionFacts;

    #[test]
    fn despawn_delay_is_two_days() {
        assert_eq!(DESPAWN_DELAY, 2 * 24000);
    }

    /// `UseItemGoal` for the wandering trader: the End has a fixed time, so
    /// it is neither dark nor bright outside and the trader drinks nothing.
    #[test]
    #[ignore = "daily"]
    fn a_trader_does_not_drink_in_the_end() {
        use crate::mobs::world::with_test_world;
        use std::sync::Arc;
        use sunrise_core::geometry::Vec3;
        assert!(
            with_test_world(&[], |w, types| {
                let kind = Arc::new(types.types["minecraft:wandering_trader"].clone());
                let mut m = Mob::new(kind, 0.0);
                let mut potion = DrinkItem {
                    item: "minecraft:potion",
                    finish_sound: "entity.wandering_trader.disappeared",
                    dark: true,
                };
                let mut milk = DrinkItem {
                    item: "minecraft:milk_bucket",
                    finish_sound: "entity.wandering_trader.reappeared",
                    dark: false,
                };
                let mut base = test_base(Vec3::new(0.5, 80.0, 0.5));
                let mut decide = |world: &MobWorld,
                                  m: &mut Mob,
                                  potion: &mut DrinkItem,
                                  milk: &mut DrinkItem| {
                    let mut test_level = crate::health::TestLevel::new(1);
                    let mut events = Vec::new();
                    let mut synced = crate::mobs::MobSyncedWork::for_mob(m, None);
                    let mut cx = Cx {
                        w: world,
                        level: &mut test_level.level(),
                        events: &mut events,
                        base: &mut base,
                        synced: &mut synced,
                    };
                    let dark = potion.can_use(m, &mut cx);
                    let day = milk.can_use(m, &mut cx);
                    (dark, day)
                };
                let mut night = w.clone();
                night.daylight = false;
                night.env.sky_darken = 11;
                night.dimension_type = DimensionFacts::overworld();
                assert_eq!(
                    decide(&night, &mut m, &mut potion, &mut milk),
                    (true, false)
                );
                let mut end_dark = night.clone();
                end_dark.dimension_type = DimensionFacts::vanilla("minecraft:the_end").unwrap();
                assert_eq!(
                    decide(&end_dark, &mut m, &mut potion, &mut milk),
                    (false, false)
                );
                m.extra
                    .effects
                    .push(crate::mobs::StoredEffect::new(INVISIBILITY, 3600, 0));
                let mut day = w.clone();
                day.daylight = true;
                day.env.sky_darken = 0;
                day.dimension_type = DimensionFacts::overworld();
                assert_eq!(decide(&day, &mut m, &mut potion, &mut milk), (false, true));
                let mut end_bright = day.clone();
                end_bright.dimension_type = DimensionFacts::vanilla("minecraft:the_end").unwrap();
                assert_eq!(
                    decide(&end_bright, &mut m, &mut potion, &mut milk),
                    (false, false)
                );
            }),
            "vanilla data is missing"
        );
    }
}

#[cfg(test)]
mod trade_start_tests {
    use super::*;
    use crate::mobs::world::{test_player, with_test_world};
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;

    /// `TradeWithPlayerGoal.canUse`: alive, dry, on the ground, not hurt
    /// recently and within four blocks of the trading player. A hurt trader,
    /// or one whose customer walked away, must not start the stand-still goal.
    #[test]
    #[ignore = "daily"]
    fn a_trader_stops_trading_when_hurt_or_out_of_reach() {
        let mut outcomes = Vec::new();
        let ran = with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:wandering_trader"].clone());
            for (label, hurt_time, distance) in [
                ("trading", 0, 2.0),
                ("hurt", 5, 2.0),
                ("out of reach", 0, 5.0),
            ] {
                let mut m = Mob::new(kind.clone(), 0.0);
                let mut base = test_base(Vec3::new(0.5, 64.0, 0.5));
                m.extra.flag2 = true;
                base.flags.set(BaseFlags::ON_GROUND, true);
                m.hurt_time = hurt_time;
                m.ai.goals.add(1, TradeWithPlayer);
                let mut world = w.clone();
                world.player = Some(test_player(Vec3::new(0.5 + distance, 64.0, 0.5)));
                let mut fixture = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut synced = crate::mobs::MobSyncedWork::for_mob(&m, None);
                let mut cx = Cx {
                    w: &world,
                    level: &mut fixture.level(),
                    events: &mut events,
                    base: &mut base,
                    synced: &mut synced,
                };
                let mut goals = std::mem::take(&mut m.ai.goals);
                goals.tick(&mut m, &mut cx);
                outcomes.push((label, goals.is_running("TradeWithPlayer")));
                m.ai.goals = goals;
            }
        });
        if !ran {
            return;
        }
        assert_eq!(
            outcomes,
            vec![("trading", true), ("hurt", false), ("out of reach", false)],
            "TradeWithPlayerGoal starts only for an unhurt trader within four blocks"
        );
    }
}

#[cfg(test)]
mod use_overflow_tests {
    use super::*;
    use crate::mobs::world::with_test_world;
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;

    #[test]
    #[ignore = "daily"]
    fn trader_drink_completes_at_max_use_counter() {
        assert!(
            with_test_world(&[], |w, types| {
                let kind = Arc::new(types.types["minecraft:wandering_trader"].clone());
                let mut m = Mob::new(kind, 0.0);
                let mut goal = DrinkItem {
                    item: "minecraft:potion",
                    finish_sound: "entity.wandering_trader.disappeared",
                    dark: true,
                };
                let mut fixture = crate::health::TestLevel::new(0);
                let mut events = Vec::new();
                let mut base = test_base(Vec3::new(0.5, 80.0, 0.5));
                let mut synced = crate::mobs::MobSyncedWork::for_mob(&m, None);
                goal.start(
                    &mut m,
                    &mut Cx {
                        w,
                        level: &mut fixture.level(),
                        events: &mut events,
                        base: &mut base,
                        synced: &mut synced,
                    },
                );
                m.extra.using_item = i32::MAX;
                let drink = tick_drink(&mut m, &base, &mut events).unwrap();
                assert_eq!(m.extra.using_item, 0);
                assert_eq!(drink.potion(), Some("minecraft:invisibility"));
            }),
            "prepared mob resources required"
        );
    }
}

/// Whether the wandering trader currently has invisibility.
pub fn is_invisible(m: &Mob) -> bool {
    invisible(m)
}
