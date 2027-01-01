//! `Mob.convertTo` with `ConversionType.SINGLE`: one mob turns into another
//! of a different type in its place, keeping what the old one had. [`common`]
//! is also what a cube mob's split children get (`SPLIT_ON_DEATH`).
use super::{Mob, MobSyncedRef, MobSyncedWork};
use crate::store::base::{BaseFlags, EntityBase};
use crate::store::synced::types::SlotComponent;
use sunrise_core::random::RandomSource;

/// `ConversionParams` of a `SINGLE` conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    /// `keepEquipment`: the worn and held items move to the new mob, with
    /// their drop chances.
    pub keep_equipment: bool,
    /// `preserveCanPickUpLoot`.
    pub preserve_can_pick_up_loot: bool,
}
impl Params {
    /// `ConversionParams.single(mob, true, true)`, what `ConversionTracker`
    /// uses (zombie to drowned, husk to zombie, skeleton to stray).
    pub const KEEP_ALL: Self = Self {
        keep_equipment: true,
        preserve_can_pick_up_loot: true,
    };
    /// `ConversionParams.single(mob, false, false)`: the old mob's gear stays
    /// behind and the new mob keeps its own `canPickUpLoot` (`MushroomCow.shear`,
    /// `Villager.thunderHit`).
    pub const NONE: Self = Self {
        keep_equipment: false,
        preserve_can_pick_up_loot: false,
    };
}

/// `ConversionParams.AfterConversion`: what the converting mob does once the
/// new one exists (`MobEvent::Convert`'s `after`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum After {
    /// No step: `Mob.convertTo` with a bare `ConversionParams.single`.
    #[default]
    None,
    /// `AbstractPiglin.finishConversion` and `Hoglin.finishConversion`: the
    /// new mob is nauseous for 10 seconds.
    Nausea,
    /// `Pig.thunderHit`: `populateDefaultEquipmentSlots` off the pig's own
    /// random, then `setPersistenceRequired`.
    ZombifiedPiglinGear,
    /// `Villager.thunderHit`: `finalizeSpawn(CONVERSION)`, then
    /// `setPersistenceRequired`.
    Witch,
    /// `Tadpole.ageUp`: `finalizeSpawn(CONVERSION)`, then
    /// `setPersistenceRequired`.
    Finalize,
}

impl After {
    /// Whether the caller already asked `LivingConversionEvent.Pre`: the
    /// lightning picks its outcome from the answer, so `convert_to` must not
    /// ask again.
    pub fn pre_checked(self) -> bool {
        matches!(self, Self::ZombifiedPiglinGear | Self::Witch)
    }
}

/// `Pig.thunderHit`'s completion after `single`: choose the converted pig's
/// weapon from the source pig's RNG and prevent the result from despawning.
pub fn pig_thunder_hit(from: &mut Mob, to: &mut Mob) {
    let spear = from.random.next_int_bound(20).unwrap_or(1) == 0;
    to.extra.set_main_hand(Some(if spear {
        "minecraft:golden_spear".into()
    } else {
        "minecraft:golden_sword".into()
    }));
    to.persistent = true;
}

/// The state [`single`] reads that the rest of a mob's tick changes after a conversion it made
/// inside its AI step (`Mob.convertTo` runs then, before `travel`): `source` takes its
/// position, rotation and motion from `at`, the mob as it was when it converted.
pub fn motion_at(
    source: &mut Mob,
    source_base: &mut EntityBase,
    source_synced: &mut MobSyncedWork,
    at: &Mob,
    at_base: &EntityBase,
    at_synced: MobSyncedRef<'_>,
) {
    super::set_base_position(source_base, at_base.position());
    source_base.yaw = at_base.yaw;
    source.head_yaw = at.head_yaw;
    source_base.pitch = at_base.pitch;
    source.body_yaw = at.body_yaw;
    source_base.velocity = at_base.velocity;
    source_base.fall_distance = at_base.fall_distance;
    source_synced.set_fall_flying(at_synced.fall_flying());
    source_base.flags.set(
        BaseFlags::ON_GROUND,
        at_base.flags.contains(BaseFlags::ON_GROUND),
    );
}

/// `ConversionType.SINGLE.convert` and `ConversionType.convertCommon`: `to`
/// is a fresh mob (`EntityType.create(level, CONVERSION)`, no spawn
/// finalization) that takes `from`'s place, motion, ride, lead, equipment,
/// effects, age, name and flags. Its health stays its own type's.
pub fn single(
    from: &Mob,
    from_base: &EntityBase,
    from_synced: MobSyncedRef<'_>,
    to: &mut Mob,
    to_base: &mut EntityBase,
    to_synced: &mut MobSyncedWork,
    params: Params,
) {
    // copyPosition and setDeltaMovement; the host moves the ride (`convert_riding`).
    super::set_base_position(to_base, from_base.position());
    to.previous = from_base.position();
    to_base.yaw = from_base.yaw;
    to.previous_yaw = from_base.yaw;
    to.head_yaw = from.head_yaw;
    to.previous_head_yaw = from.head_yaw;
    to_base.pitch = from_base.pitch;
    to.previous_head_pitch = from_base.pitch;
    to_base.velocity = from_base.velocity;
    to.extra.passenger = from.extra.passenger;
    if params.keep_equipment {
        // Every slot, copyAndClear, and setDropChance from the old mob.
        for slot in sunrise_items::equipment::MAINHAND..=sunrise_items::equipment::BODY {
            to.extra
                .set_slot_stack(slot, from.extra.slot_stack(slot).cloned());
        }
        to.extra.gear = from.extra.gear.clone();
        to.extra.drop_chances = from.extra.drop_chances.clone();
    }
    to_base.fall_distance = from_base.fall_distance;
    to_synced.set_fall_flying(from_synced.fall_flying());
    to.ai.last_hurt_by_player = from.ai.last_hurt_by_player;
    to.hurt_time = from.hurt_time;
    to.body_yaw = from.body_yaw;
    to.previous_body_yaw = from.body_yaw;
    to_base.flags.set(
        BaseFlags::ON_GROUND,
        from_base.flags.contains(BaseFlags::ON_GROUND),
    );
    to.extra.leash = from.extra.leash;
    to.extra.leash_pending = from.extra.leash_pending;
    to.extra.leash_player = from.extra.leash_player;
    common(
        from,
        from_base,
        from_synced,
        to,
        to_base,
        to_synced,
        params.preserve_can_pick_up_loot,
    );
    // A zombie that turns into another zombie keeps canBreakDoors.
    if super::doors::is_zombie(from.species()) && super::doors::is_zombie(to.species()) {
        super::doors::set_can_break_doors(to, from.extra.can_break_doors);
    }
}

/// `ConversionType.convertCommon`, what every conversion carries over (`SINGLE` and `SPLIT_ON_DEATH`):
/// absorption, effects, babyhood and age, the flags, the custom name. `preserve_can_pick_up_loot`
/// is the params' `preserveCanPickUpLoot`.
pub fn common(
    from: &Mob,
    from_base: &EntityBase,
    from_synced: MobSyncedRef<'_>,
    to: &mut Mob,
    to_base: &mut EntityBase,
    to_synced: &mut MobSyncedWork,
    preserve_can_pick_up_loot: bool,
) {
    // convertCommon, in its order: the absorption first, then the effects. setAbsorptionAmount clamps to
    // the fresh mob's max_absorption.
    let maximum = *to
        .kind
        .attributes
        .get("minecraft:max_absorption")
        .unwrap_or(&0.0) as f32;
    to.absorption = from.absorption.clamp(0.0, maximum);
    // addEffect for each: Absorption's onEffectStarted raises it again, and
    // onEffectAdded stores each effect's attribute modifiers on the new mob.
    for effect in &from.extra.effects {
        to.add_effect(to_synced, effect.id, effect.duration, effect.amplifier);
        // `new MobEffectInstance(effect)` copies its icon flag too.
        if let Some(copy) = to.extra.effects.iter_mut().find(|e| e.id == effect.id) {
            copy.show_icon = effect.show_icon;
        }
    }
    to.extra.hidden_effects = from.extra.hidden_effects.clone();
    to.extra.effect_chains = from.extra.effect_chains.clone();
    to.extra.ambient_effects = from.extra.ambient_effects.clone();
    if from.is_baby() {
        super::finalize::set_baby(to, to_base, to_synced, true);
    }
    // An ageable pair keeps the exact age, an adult's breeding cooldown too.
    if super::finalize::ageable(from.species()) && super::finalize::ageable(to.species()) {
        super::finalize::set_age(to, to_base, to_synced, from.extra.age, None);
        to.extra.forced_age = from.extra.forced_age;
        to.extra.forced_age_timer = from.extra.forced_age_timer;
    }
    if preserve_can_pick_up_loot {
        to.extra.pick_up_loot = from.extra.pick_up_loot;
    }
    to_synced.set_left_handed(from_synced.left_handed());
    to_synced.set_no_ai(from_synced.no_ai());
    to.persistent |= from.persistent;
    to_synced.set_name_visible(from_synced.name_visible());
    to_base.flags.set(
        BaseFlags::INVULNERABLE,
        from_base.flags.contains(BaseFlags::INVULNERABLE),
    );
    // setInvulnerableTime(getInvulnerableTime()); the hurt cooldown is not copied.
    to.invulnerable_time = from.invulnerable_time;
    to_synced.set_no_gravity(from_synced.no_gravity());
    to_synced.set_silent(from_synced.silent());
    // COMPONENTS_TO_COPY: the custom name.
    to_synced.set_custom_name(from_synced.custom_name().cloned().map(SlotComponent));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        items::ItemStack,
        mobs::{TestMob, world::with_test_world},
    };
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_core::nbt::Tag;

    #[test]
    #[ignore = "daily"]
    fn absorption_is_clamped_then_restarted_by_a_copied_absorption_effect() {
        assert!(
            with_test_world(&[], |_, types| {
                let mob = |id, kind: &str| {
                    TestMob::new(id, Arc::new(types.types[kind].clone()), Vec3::ZERO, 0.0)
                };
                let mut s = mob(1, "minecraft:skeleton");
                s.absorption = 3.5;
                let mut plain = mob(2, "minecraft:stray");
                single(
                    &s.mob,
                    &s.base,
                    s.synced.read(),
                    &mut plain.mob,
                    &mut plain.base,
                    &mut plain.synced,
                    Params::KEEP_ALL,
                );
                assert_eq!(plain.absorption, 0.0);
                // AbsorptionMobEffect.onEffectStarted: 4 per level, amplifier 1.
                s.extra.effects.push(crate::mobs::StoredEffect::new(
                    "minecraft:absorption",
                    600,
                    1,
                ));
                let mut boosted = mob(3, "minecraft:stray");
                single(
                    &s.mob,
                    &s.base,
                    s.synced.read(),
                    &mut boosted.mob,
                    &mut boosted.base,
                    &mut boosted.synced,
                    Params::KEEP_ALL,
                );
                assert_eq!(boosted.absorption, 8.0);
                assert_eq!(
                    boosted.extra.effects,
                    vec![crate::mobs::StoredEffect::new(
                        "minecraft:absorption",
                        600,
                        1
                    )]
                );
            }),
            "vanilla data is missing"
        );
    }
    #[test]
    #[ignore = "daily"]
    fn a_frozen_skeleton_becomes_a_stray_that_keeps_its_bow_and_name() {
        assert!(
            with_test_world(&[], |_, types| {
                let mob = |id, kind: &str| {
                    TestMob::new(
                        id,
                        Arc::new(types.types[kind].clone()),
                        Vec3::new(3.5, 70.0, -2.5),
                        0.0,
                    )
                };
                let mut s = mob(1, "minecraft:skeleton");
                s.base.yaw = 90.0;
                s.synced
                    .set_custom_name(Some(SlotComponent(Tag::String("Frosty".into()))));
                s.synced.set_no_ai(true);
                s.absorption = 3.5;
                s.extra
                    .set_main_hand_stack(Some(ItemStack::new("minecraft:bow", 1)));
                s.extra.set_slot_id(
                    sunrise_items::equipment::CHEST,
                    Some("minecraft:chainmail_chestplate".into()),
                );
                let mut offhand = ItemStack::new("minecraft:shield", 2);
                offhand.damage = 5;
                crate::mobs::finalize::set_item_stack(
                    &mut s,
                    crate::mobs::finalize::OFFHAND,
                    offhand.clone(),
                );
                let mut armor = ItemStack::new("minecraft:wolf_armor", 1);
                armor.damage = 7;
                armor.data_mut().custom_name = Some(sunrise_core::nbt::Tag::String("kept".into()));
                s.extra.set_body_stack(Some(armor));
                s.extra.leash = Some(crate::mobs::leash::Holder::Knot([3, 71, -3]));
                s.extra.passenger = true;
                let mut st = mob(2, "minecraft:stray");
                single(
                    &s.mob,
                    &s.base,
                    s.synced.read(),
                    &mut st.mob,
                    &mut st.base,
                    &mut st.synced,
                    Params::KEEP_ALL,
                );
                assert_eq!(st.synced.custom_name(), Some(&Tag::String("Frosty".into())));
                assert!(st.synced.no_ai());
                assert_eq!(st.absorption, 0.0);
                assert_eq!(st.base.yaw, 90.0);
                assert_eq!(
                    st.extra.main_hand_stack().map(|s| &*s.item),
                    Some("minecraft:bow")
                );
                assert_eq!(
                    st.extra.slot_id(sunrise_items::equipment::CHEST),
                    Some("minecraft:chainmail_chestplate")
                );
                assert_eq!(
                    st.extra.leash,
                    Some(crate::mobs::leash::Holder::Knot([3, 71, -3]))
                );
                assert!(st.extra.passenger);
                assert_eq!(st.extra.body_id(), Some("minecraft:wolf_armor"));
                assert_eq!(st.extra.body_damage(), 7);
                assert_eq!(st.equipment_stacks()[1], Some(offhand));
                assert_eq!(st.extra.body_stack(), s.extra.body_stack());
                // Health is the new type's own, not copied.
                assert_eq!(
                    st.synced.health(),
                    mob(3, "minecraft:stray").synced.health()
                );
                // Without keepEquipment the gear stays behind.
                let mut bare = mob(4, "minecraft:stray");
                single(
                    &s.mob,
                    &s.base,
                    s.synced.read(),
                    &mut bare.mob,
                    &mut bare.base,
                    &mut bare.synced,
                    Params {
                        keep_equipment: false,
                        preserve_can_pick_up_loot: false,
                    },
                );
                assert!(
                    bare.extra.main_hand_id().is_none()
                        && bare
                            .extra
                            .slot_stack(sunrise_items::equipment::CHEST)
                            .is_none()
                        && bare.extra.body_id().is_none()
                );
                assert_eq!(
                    bare.synced.custom_name(),
                    Some(&Tag::String("Frosty".into()))
                );
            }),
            "vanilla data is missing"
        );
    }
    /// `ConversionType.convertCommon` copies absorption through the target's
    /// setter, so it survives when the target's max absorption permits it.
    #[test]
    #[ignore = "daily"]
    fn a_converting_mob_keeps_its_absorption() {
        assert!(
            with_test_world(&[], |_, types| {
                let mob = |id, kind: &str| {
                    TestMob::new(
                        id,
                        Arc::new(types.types[kind].clone()),
                        Vec3::new(3.5, 70.0, -2.5),
                        0.0,
                    )
                };
                let mut z = mob(1, "minecraft:zombie");
                z.absorption = 3.0;
                let mut d = mob(2, "minecraft:drowned");
                // LivingEntity.setAbsorptionAmount clamps to the new mob's maximum
                // before effects are copied. An unmodified drowned has maximum 0.
                Arc::make_mut(&mut Arc::make_mut(&mut d.kind).attributes)
                    .insert("minecraft:max_absorption".into(), 3.0);
                single(
                    &z.mob,
                    &z.base,
                    z.synced.read(),
                    &mut d.mob,
                    &mut d.base,
                    &mut d.synced,
                    Params::KEEP_ALL,
                );
                assert_eq!(d.absorption, 3.0, "the absorption crosses the conversion");
            }),
            "vanilla data is missing"
        );
    }
}
