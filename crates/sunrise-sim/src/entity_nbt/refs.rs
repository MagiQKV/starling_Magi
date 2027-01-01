//! `EntityReference`s a mob's compound holds: a UUID, resolved against what is in the level.
use super::{number, uuid_from_tag};
use crate::mobs::Mob;
use crate::store::base::EntityBase;
use sunrise_core::nbt::Tag;

/// `LivingEntity.readAdditionalSaveData`: `last_hurt_by_mob` is a lazy `EntityReference` and its timestamp is `tickCount - ticks_since_last_hurt_by_mob`.
pub(super) fn read_last_hurt_by(m: &mut Mob, base: &EntityBase, tag: &Tag) {
    m.ai.last_hurt_by_ref = uuid_from_tag(tag.get("last_hurt_by_mob"));
    m.ai.last_hurt_by_time = (base.tick_count as i32)
        .wrapping_sub(number(tag.get("ticks_since_last_hurt_by_mob")).unwrap_or(0) as i32);
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::mobs::{Species, sensor_scan_tests::kind};

    fn types() -> HashMap<String, std::sync::Arc<crate::mobs::MobType>> {
        let mut pig = (*kind()).clone();
        pig.id = "minecraft:pig".into();
        pig.species = Species::Pig;
        HashMap::from([("minecraft:pig".to_owned(), std::sync::Arc::new(pig))])
    }

    fn load_with_base(snbt: &str) -> (crate::store::base::EntityBase, Mob) {
        let tag = sunrise_core::nbt::parse_snbt(snbt).unwrap().0;
        let (base, mob, _) = mob_from_nbt(&tag, &types(), 7, None).unwrap();
        (base, mob)
    }

    fn load(snbt: &str) -> Mob {
        load_with_base(snbt).1
    }

    /// `lastHurtByMob` is the UUID, `lastHurtByMobTimestamp = tickCount - ticks_since_last_hurt_by_mob`, and a fresh load has `tickCount` 0, so 30 saved ticks make -30.
    #[test]
    fn a_saved_hurt_by_mob_is_read_back_as_a_reference_and_a_timestamp() {
        let (base, m) = load_with_base(
            r#"{id:"minecraft:pig",UUID:[I;5,0,0,1],Pos:[2.5d,200d,4.5d],Health:10f,last_hurt_by_mob:[I;5,0,0,2],ticks_since_last_hurt_by_mob:30}"#,
        );
        assert_eq!(base.tick_count, 0);
        assert_eq!(m.ai.last_hurt_by_ref, Some([5, 0, 0, 2]));
        assert_eq!(m.ai.last_hurt_by_time, -30);
        // Not resolved yet: `getLastHurtByMob` answers nothing.
        assert_eq!(m.ai.last_hurt_by, None);
    }

    /// Missing keys: no reference, and `getIntOr("ticks_since...", 0)` stamps the timestamp at `tickCount`.
    #[test]
    fn a_save_without_a_hurt_by_mob_has_none() {
        let m = load(r#"{id:"minecraft:pig",UUID:[I;5,0,0,1],Pos:[2.5d,200d,4.5d],Health:10f}"#);
        assert_eq!(m.ai.last_hurt_by_ref, None);
        assert_eq!(m.ai.last_hurt_by_time, 0);
        // A key that is not a UUID int array is no reference (the codec fails).
        let m = load(
            r#"{id:"minecraft:pig",UUID:[I;5,0,0,1],Pos:[2.5d,200d,4.5d],Health:10f,last_hurt_by_mob:"x"}"#,
        );
        assert_eq!(m.ai.last_hurt_by_ref, None);
    }
}
