//! `LivingEntity.updateFallFlying` for a mob: the glide's checks and its gliders' wear.
use super::*;

/// `LivingEntity.updateFallFlying` on the server, which `aiStep` calls while
/// the glide flag is set, with or without AI: a mob that cannot glide
/// (`canGlide`: on the ground, riding, levitating, or no slot holding a
/// glider whose next damage will not break it, `canGlideUsing`) stops
/// gliding; else on every 20th glide tick one of its gliders, picked with
/// `Util.getRandom` from the mob's own random, takes a point of wear.
/// It starts with `checkFallDistanceAccumulation`: a glide that is not
/// diving keeps at most 1 of its fall. Every 10th glide tick, after the
/// wear, the mob posts `GameEvent.ELYTRA_GLIDE` at its position.
pub(super) fn update_fall_flying(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    use sunrise_core::equipment_slot::EquipmentSlot;
    if !synced.fall_flying() {
        return;
    }
    crate::mobs::leash::check_fall_distance(m, base);
    let gliders: Vec<EquipmentSlot> = match w.items {
        Some(items) => EquipmentSlot::ALL
            .into_iter()
            .filter(|&slot| {
                crate::mobs::finalize::equipment_stack(m, slot).is_some_and(|stack| {
                    crate::item_sync::can_glide_using(&stack, glider_slot_name(slot), items)
                })
            })
            .collect(),
        None => Vec::new(),
    };
    if base.flags.contains(BaseFlags::ON_GROUND)
        || w.rides.vehicle(base.id.get()).is_some()
        || m.has_effect("minecraft:levitation")
        || gliders.is_empty()
    {
        synced.set_fall_flying(false);
        return;
    }
    let ticks = m.extra.fall_fly_ticks + 1;
    if ticks % 10 != 0 {
        return;
    }
    if (ticks / 10) % 2 == 0 {
        let pick = m.random.next_int_bound(gliders.len() as i32).unwrap_or(0) as usize;
        events.push(MobEvent::GliderWear {
            mob: base.id.get(),
            slot: gliders[pick],
        });
    }
    let p = base.position();
    events.push(MobEvent::GameEvent {
        event: "minecraft:elytra_glide",
        at: [p.x, p.y, p.z],
        source: base.id.get(),
        state: sunrise_world::registry::BlockStateId(0),
    });
}
/// `EquipmentSlot`'s serialized name, which `equippable` names its slot by.
fn glider_slot_name(slot: sunrise_core::equipment_slot::EquipmentSlot) -> &'static str {
    use sunrise_core::equipment_slot::EquipmentSlot as S;
    match slot {
        S::MainHand => "mainhand",
        S::OffHand => "offhand",
        S::Feet => "feet",
        S::Legs => "legs",
        S::Chest => "chest",
        S::Head => "head",
        S::Body => "body",
        S::Saddle => "saddle",
    }
}
