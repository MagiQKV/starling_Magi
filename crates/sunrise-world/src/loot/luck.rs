//! `LootContext::getLuck`'s readers, shared by this crate's loot evaluator and `sunrise-items`'.
use super::roll_random::RollRandom;
use sunrise_core::mth;

/// The range of vanilla's `minecraft:luck` attribute, which a roll's luck is held to.
pub const MAX_LUCK: f32 = 1024.0;

/// The most rolls luck can add to one pool, a Sunrise bound against a stalled server.
pub const MAX_BONUS_ROLLS: i32 = 4096;

/// A caller's luck made safe to roll with: NaN is no luck, anything else is held to `MAX_LUCK`.
pub fn bounded_luck(luck: f32) -> f32 {
    if luck.is_nan() {
        0.0
    } else {
        luck.clamp(-MAX_LUCK, MAX_LUCK)
    }
}

/// `LootPool.addRandomItems`: `rolls + floor(bonusRolls * luck)`, the bonus held to `MAX_BONUS_ROLLS`.
pub fn pool_rolls(rolls: i32, bonus_rolls: f32, luck: f32) -> i32 {
    rolls.saturating_add(mth::floor_f32(bonus_rolls * luck).min(MAX_BONUS_ROLLS))
}

/// `LootPoolSingletonContainer`'s `getWeight`: `max(floor(weight + quality * luck), 0)`.
pub fn entry_weight(weight: i64, quality: i64, luck: f32) -> i32 {
    mth::floor_f32(weight as f32 + quality as f32 * luck).max(0)
}

/// A pick below `total`, the sum of a pool's positive weights, which may pass `i32`.
pub fn weight_draw(random: &mut dyn RollRandom, total: i64) -> i64 {
    if total <= i64::from(i32::MAX) {
        i64::from(random.next_int_bound(total as i32).unwrap_or(0))
    } else {
        ((random.next_long() as u64) % total as u64) as i64
    }
}
