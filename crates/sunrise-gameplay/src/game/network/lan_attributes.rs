//! The attribute instances a server syncs for the living entities it tracks
//! (`ClientboundUpdateAttributesPacket`, lan/attributes.rs): the ones
//! vanilla's `AttributeMap` would have created by then, since only those are
//! sent, never the type's other defaults.
use crate::game::ServerGame;
use std::sync::Arc;
use sunrise_items::items::ItemStack;
use sunrise_items::items::Items;
use sunrise_protocol::packets::play::{AttributeModifier, AttributeSnapshot};
use sunrise_sim::{
    lan::attributes::{instance, operation_id, operation_named, syncable_snapshots},
    living_attributes::LivingAttributes,
    mobs::{
        GearKnockback, Mob, MobSyncedRef, Species,
        finalize::{self, Attr, Op, equipment_attribute_seed},
        strider, witch,
    },
};
use sunrise_world::attribute_map::ValueKind;
use sunrise_world::attributes::{Modifier, entity::Catalog};

/// The ids of the speed modifiers [`speed_transients`] reads, in its order.
const SPEED_TRANSIENTS: [&str; 4] = [
    "minecraft:baby",
    "minecraft:drinking",
    "minecraft:suffocating",
    "minecraft:sprinting",
];

/// Each of [`SPEED_TRANSIENTS`]' amount and operation on the mob now, or None while its state is off.
fn speed_transients(m: &Mob, mob_synced: MobSyncedRef<'_>) -> [Option<(f64, Op)>; 4] {
    [
        finalize::transient(m, Attr::MovementSpeed).filter(|(_, op)| *op == Op::AddMultipliedBase),
        witch::drinking_modifier(m),
        strider::suffocating_modifier(m),
        mob_synced
            .sprinting()
            .then_some((f64::from(0.3f32), Op::AddMultipliedTotal)),
    ]
}

/// A horse's rolled jump strength (`vector[0]`) when no stored base records it.
fn rolled_jump_base(m: &Mob) -> Option<f64> {
    let rolled = matches!(
        m.species(),
        Species::Horse | Species::SkeletonHorse | Species::ZombieHorse
    );
    let jump_base = m
        .extra
        .attributes
        .as_deref()
        .is_some_and(|s| s.bases.iter().any(|(a, _)| *a == Attr::JumpStrength));
    (rolled && !jump_base && m.extra.vector[0] > 0.0).then_some(m.extra.vector[0])
}

/// Whether a held modifier is the wanted one, amount compared by bits.
fn same_modifier(held: Option<(f64, Op)>, wanted: Option<(f64, Op)>) -> bool {
    match (held, wanted) {
        (Some((a, x)), Some((b, y))) => a.to_bits() == b.to_bits() && x == y,
        (held, wanted) => held.is_none() && wanted.is_none(),
    }
}

fn wire_modifier(id: &str, amount: f64, op: Op) -> AttributeModifier {
    AttributeModifier {
        id: id.into(),
        amount,
        operation: operation_id(op.into()),
    }
}

/// The modifier at the end of `attribute`'s snapshot, moved there if it is already in it.
fn add_last(
    out: &mut Vec<AttributeSnapshot>,
    attribute: i32,
    base: f64,
    modifier: AttributeModifier,
) {
    let snapshot = instance(out, attribute, base);
    snapshot.modifiers.retain(|m| m.id != modifier.id);
    snapshot.modifiers.push(modifier);
}

/// `EquipmentSlotGroup.test`: whether a modifier's slot group covers a slot.
/// For one snapshot of the mobs, each type's movement speed: its synced
/// instance (`synced_attribute`) and the type's default base, both looked up
/// by name. The pointers are only compared while the snapshot holds the types.
#[derive(Default)]
pub struct SpeedByType(sunrise_level::fast_hash::FxHashMap<usize, (Option<i32>, Option<f64>)>);

impl SpeedByType {
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

fn slot_in_group(group: &str, slot: &str) -> bool {
    group == slot
        || group == "any"
        || (group == "hand" && matches!(slot, "mainhand" | "offhand"))
        || (group == "armor" && matches!(slot, "feet" | "legs" | "chest" | "head" | "body"))
}

/// The hand and armor slots, mainhand to head, with their names.
const GEAR: [(usize, &str); 6] = {
    use sunrise_items::equipment::{CHEST, FEET, HEAD, LEGS, MAINHAND, OFFHAND};
    [
        (MAINHAND, "mainhand"),
        (OFFHAND, "offhand"),
        (FEET, "feet"),
        (LEGS, "legs"),
        (CHEST, "chest"),
        (HEAD, "head"),
    ]
};

/// The knockback resistance modifiers of the stacks `worn` in `GEAR`'s
/// slots, where their slot groups cover the slot.
fn gear_knockback(items: &Items, worn: &[Option<&ItemStack>; 6]) -> Vec<(f64, Op)> {
    let mut modifiers = Vec::new();
    for ((_, slot), stack) in GEAR.iter().zip(worn) {
        let Some(stack) = stack else {
            continue;
        };
        for row in sunrise_sim::item_attributes::attribute_modifiers(stack, items).iter() {
            if row.attribute == "minecraft:knockback_resistance" && slot_in_group(&row.slot, slot) {
                let op = match operation_named(&row.operation) {
                    1 => Op::AddMultipliedBase,
                    2 => Op::AddMultipliedTotal,
                    _ => Op::AddValue,
                };
                modifiers.push((row.amount, op));
            }
        }
    }
    modifiers
}

/// The registry id of a client-syncable attribute the entity type has, by name (`AttributeMap.getInstance` is null for the others).
pub(in crate::game) fn synced_attribute(
    catalog: &Catalog,
    entity: &str,
    name: &str,
) -> Option<i32> {
    let id = catalog.id(name)?;
    (catalog.attribute(id).syncable && catalog.default_base(entity, id).is_some())
        .then(|| id.registry_id())
}

/// The type's base value of an attribute, as the instance starts.
pub(in crate::game) fn attribute_default(catalog: &Catalog, entity: &str, name: &str) -> f64 {
    catalog
        .id(name)
        .and_then(|id| catalog.default_base(entity, id))
        .unwrap_or(0.0)
}

/// A mob's pairing instances: its live map's syncable ones (#941) plus movement speed, which its first `aiStep` creates, each modifier once.
pub(in crate::game) fn mob_attributes(
    catalog: &Arc<Catalog>,
    m: &Mob,
    mob_synced: MobSyncedRef<'_>,
    speeds: &mut SpeedByType,
    out: &mut Vec<AttributeSnapshot>,
) {
    let kind = m.kind.id.as_str();
    // Movement speed is read up to three times below: its instance and default are looked up once per type and snapshot.
    let (synced, default) = *speeds
        .0
        .entry(Arc::as_ptr(&m.kind) as usize)
        .or_insert_with(|| {
            (
                synced_attribute(catalog, kind, Attr::MovementSpeed.id()),
                finalize::default_value(m, Attr::MovementSpeed),
            )
        });
    let speed = synced.map(|a| {
        (
            a,
            finalize::base_value_with(m, Attr::MovementSpeed, || default),
        )
    });
    if let Some((a, base)) = speed {
        instance(out, a, base);
    }
    // The live map's syncable instances (built by this read on first use) are sent once, with their own base.
    let _ = m.extra.live.read(
        catalog,
        kind,
        Attr::MovementSpeed.id(),
        sunrise_world::attribute_map::ValueKind::Computed,
        || {
            sunrise_sim::entity_nbt::attribute_entries(m)
                .into_iter()
                .map(|(_, e)| e)
                .collect()
        },
    );
    if let Some(live) = m.extra.live.built() {
        for s in syncable_snapshots(live) {
            let (attribute, base) = (s.attribute, s.base);
            *instance(out, attribute, base) = s;
        }
    }
    // AbstractHorse.randomizeAttributes rolls the jump base (`vector[0]`), so the instance is synced for `getCustomJump`.
    if let Some(jump) = rolled_jump_base(m)
        && let Some(a) = synced_attribute(catalog, kind, Attr::JumpStrength.id())
    {
        instance(out, a, jump).base = jump;
    }
    let Some((a, base)) = speed else {
        return;
    };
    let [baby, drinking, suffocating, sprinting] = speed_transients(m, mob_synced);
    // `setBaby` runs at spawn, before any effect, so the baby modifier goes before the effects' ones.
    if let Some((amount, op)) = baby {
        add_before_effects(out, a, base, wire_modifier(SPEED_TRANSIENTS[0], amount, op));
    }
    // Witch.setUsingItem, Strider.setSuffocating and LivingEntity.setSprinting re-add theirs when the state starts.
    let states = [drinking, suffocating, sprinting];
    for (id, state) in SPEED_TRANSIENTS[1..].iter().zip(states) {
        if let Some((amount, op)) = state {
            add_last(out, a, base, wire_modifier(id, amount, op));
        }
    }
}

/// An armor stand's synced instances: movement speed (its first `aiStep`) and its live map's, built by the read on first use.
pub(in crate::game) fn stand_attributes(
    catalog: &Arc<Catalog>,
    live: &LivingAttributes,
    out: &mut Vec<AttributeSnapshot>,
) {
    const KIND: &str = "minecraft:armor_stand";
    if let Some(a) = synced_attribute(catalog, KIND, "minecraft:movement_speed") {
        instance(
            out,
            a,
            attribute_default(catalog, KIND, "minecraft:movement_speed"),
        );
    }
    let _ = live.read(
        catalog,
        KIND,
        "minecraft:movement_speed",
        sunrise_world::attribute_map::ValueKind::Computed,
        Vec::new,
    );
    if let Some(map) = live.built() {
        for s in syncable_snapshots(map) {
            let (attribute, base) = (s.attribute, s.base);
            *instance(out, attribute, base) = s;
        }
    }
}

impl ServerGame<'_> {
    /// Each mob's gear knockback modifiers, which `Mob::knockback_resistance` adds to the
    /// mob's attribute at each push. A worn or held stack is read again only when it changed
    /// (`ItemStack.matches`, as `collectEquipmentChanges` asks), so a tick
    /// with the same gear reads no item data and allocates nothing.
    pub fn refresh_gear_knockback_resistance(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let items = self.common.res.items();
        for (_, m) in lp.common.lv.bodies.mobs.iter_mut() {
            let worn = GEAR.map(|(slot, _)| m.extra.slot_stack(slot));
            if worn.iter().all(Option::is_none) {
                m.extra.gear_knockback = None;
                continue;
            }
            let same = m.extra.gear_knockback.as_ref().is_some_and(|g| {
                g.worn.iter().zip(&worn).all(|pair| match pair {
                    (Some(was), Some(now)) => now.matches(was),
                    (was, now) => was.is_none() && now.is_none(),
                })
            });
            if !same {
                let gear = GearKnockback {
                    modifiers: gear_knockback(items, &worn),
                    worn: worn.map(|stack| stack.cloned()),
                };
                m.extra.gear_knockback = Some(Box::new(gear));
            }
        }
    }

    /// [`mob_attributes`] over this game's attribute catalog.
    pub fn mob_attributes(
        &self,
        m: &Mob,
        mob_synced: MobSyncedRef<'_>,
        speeds: &mut SpeedByType,
        out: &mut Vec<AttributeSnapshot>,
    ) {
        mob_attributes(self.common.motion.attributes(), m, mob_synced, speeds, out);
    }

    /// Keeps a mob's state speed modifiers and rolled jump base in its live map, dirtying the instance as `AttributeInstance` does on each change.
    pub(in crate::game::server_side) fn sync_mob_transient_attributes(
        &self,
        m: &mut Mob,
        mob_synced: MobSyncedRef<'_>,
    ) {
        let wanted = speed_transients(m, mob_synced);
        let jump = rolled_jump_base(m);
        let speed = Attr::MovementSpeed.id();
        if m.extra.live.built().is_none() {
            for (id, want) in SPEED_TRANSIENTS.into_iter().zip(wanted) {
                if want.is_none() {
                    m.extra.live.keep_transient(speed, id, None);
                }
            }
        }
        let held = |live: &LivingAttributes, id: &str| {
            live.built()
                .and_then(|map| map.modifiers(speed))
                .and_then(|modifiers| modifiers.iter().find(|x| x.id() == id))
                .map(|x| (x.amount(), Op::from(x.operation())))
        };
        let settled = wanted.iter().all(Option::is_none)
            && jump.is_none()
            && m.extra.live.built().is_none_or(|map| {
                map.modifiers(speed)
                    .is_none_or(|all| !all.iter().any(|x| SPEED_TRANSIENTS.contains(&x.id())))
            });
        if settled {
            return;
        }
        let catalog = self.common.motion.attributes();
        let mut live = std::mem::take(&mut m.extra.live);
        for (id, want) in SPEED_TRANSIENTS.into_iter().zip(wanted) {
            let now = held(&live, id);
            if same_modifier(now, want) {
                continue;
            }
            let Some((amount, op)) = want else {
                live.edit(
                    catalog,
                    &m.kind.id,
                    speed,
                    false,
                    || equipment_attribute_seed(m),
                    |inst, obs| inst.remove(id, obs),
                );
                live.keep_transient(speed, id, None);
                continue;
            };
            let modifier = Modifier::new(id, amount, op.into()).expect("vanilla speed modifier id");
            let added = live.edit(
                catalog,
                &m.kind.id,
                speed,
                false,
                || equipment_attribute_seed(m),
                |inst, obs| {
                    let kept = inst
                        .modifier(id)
                        .map(|x| (x.amount(), Op::from(x.operation())));
                    if same_modifier(kept, want) {
                        return Ok(());
                    }
                    inst.remove(id, obs)?;
                    inst.add_transient(modifier.clone(), obs)
                },
            );
            if added.is_some() {
                live.keep_transient(speed, id, Some(modifier));
            }
        }
        if let Some(jump) = jump {
            let name = Attr::JumpStrength.id();
            let base = live
                .built()
                .and_then(|map| map.value(map.key(name), ValueKind::Base).ok());
            if base != Some(jump) {
                live.edit(
                    catalog,
                    &m.kind.id,
                    name,
                    false,
                    || equipment_attribute_seed(m),
                    |inst, obs| inst.set_base_value(jump, obs),
                );
            }
        }
        m.extra.live = live;
    }

    /// [`Self::sync_mob_transient_attributes`] for every live mob of the level, before its tracked states are read.
    pub(in crate::game::server_side) fn sync_level_mob_transient_attributes(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let lv = &mut lp.common.lv;
        for (key, m) in lv.bodies.mobs.iter_mut() {
            if lv.store.base(key).is_none_or(|base| base.is_removed()) {
                continue;
            }
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lv.store, key) else {
                continue;
            };
            self.sync_mob_transient_attributes(m, synced);
        }
    }

    /// The instances a server player's tick creates, and
    /// `ServerPlayer.updatePlayerAttributes`: a creative player reaches 0.5
    /// further to blocks and 2 to entities. Its client reads the reach from
    /// these synced modifiers. The crouch modifier belongs to the server's
    /// effective transmit range, like the item's equipment modifier.
    pub fn update_player_attributes(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let creative = self.common.mode_id(&lp.common) == 1;
        let Some(p) = lp.common.pl.player.as_mut() else {
            return;
        };
        // LivingEntity.aiStep's removeFrost reads the movement speed instance
        // every tick, which creates it (and its first sync).
        if let Some(key) = p.attributes.key("minecraft:movement_speed") {
            let _ = p.attributes.get_instance(Some(key));
        }
        for (attribute, id, amount) in [
            (
                "minecraft:block_interaction_range",
                "minecraft:creative_mode_block_range",
                0.5,
            ),
            (
                "minecraft:entity_interaction_range",
                "minecraft:creative_mode_entity_range",
                2.0,
            ),
        ] {
            let Some(key) = p.attributes.key(attribute) else {
                continue;
            };
            // getAttribute creates the instance, a creative player's or not.
            if !matches!(p.attributes.get_instance(Some(key.clone())), Ok(Some(_))) {
                continue;
            }
            // addOrUpdateTransientModifier with the same modifier and
            // removeModifier of a missing one leave the instance clean.
            let has = p.attributes.has_modifier(Some(key), id).unwrap_or(false);
            if has != creative {
                let _ = p.set_modifier(attribute, id, amount, "add_value", creative);
            }
        }
        use sunrise_world::attributes::{Modifier, Operation};
        const CROUCH_ID: &str = "minecraft:waypoint_transmit_range_crouch";
        static CROUCH: std::sync::LazyLock<Modifier> = std::sync::LazyLock::new(|| {
            Modifier::new(CROUCH_ID, -1.0, Operation::AddMultipliedTotal)
                .expect("vanilla crouch modifier id")
        });
        if let Some(key) = p.attributes.key("minecraft:waypoint_transmit_range")
            && let Ok(Some(handle)) = p.attributes.get_instance(Some(key))
        {
            let crouching = p.pose == sunrise_sim::pose::Pose::Crouching;
            let _ = p.attributes.edit(&handle, |value, observer| {
                if crouching {
                    value.add_or_update_transient(CROUCH.clone(), observer)
                } else {
                    value.remove(CROUCH_ID, observer).map(|_| ())
                }
            });
        }
    }
}

/// Nondestructive snapshot of a live attribute map's dirty syncable instances.
pub(in crate::game) fn snapshot_dirty_attributes(
    live: &sunrise_sim::living_attributes::Live,
) -> Vec<AttributeSnapshot> {
    if live.sync().is_empty() {
        return Vec::new();
    }
    live.sync()
        .values()
        .flatten()
        .filter_map(|handle| {
            let key = live.attribute(handle).ok()?;
            Some(sunrise_sim::lan::attributes::snapshot(
                key.attribute(),
                live.instance(handle).ok()?,
            ))
        })
        .collect()
}

/// Clears a live attribute map's dirty sync latch once its tracker row has drained it.
pub(in crate::game) fn clear_dirty_attributes(live: &mut sunrise_sim::living_attributes::Live) {
    live.sync_mut().clear();
}

/// The modifier placed (or moved) before the instance's first `minecraft:effect.<name>` modifier.
fn add_before_effects(
    out: &mut Vec<AttributeSnapshot>,
    attribute: i32,
    base: f64,
    modifier: AttributeModifier,
) {
    let snapshot = instance(out, attribute, base);
    snapshot.modifiers.retain(|m| m.id != modifier.id);
    let at = snapshot
        .modifiers
        .iter()
        .position(|m| m.id.starts_with("minecraft:effect."))
        .unwrap_or(snapshot.modifiers.len());
    snapshot.modifiers.insert(at, modifier);
}

#[cfg(test)]
mod tests {
    use super::{clear_dirty_attributes, slot_in_group, snapshot_dirty_attributes};

    #[test]
    fn slot_groups_cover_their_slots() {
        assert!(slot_in_group("head", "head"));
        assert!(slot_in_group("armor", "chest"));
        assert!(!slot_in_group("armor", "mainhand"));
        assert!(slot_in_group("hand", "offhand"));
        assert!(slot_in_group("any", "feet"));
        assert!(!slot_in_group("mainhand", "offhand"));
    }

    #[test]
    fn dirty_attribute_snapshot_keeps_latch_until_cleared() {
        use std::sync::Arc;
        use sunrise_world::attributes::{Modifier, Operation, entity::Catalog};
        let bits = |n: f64| format!("{:016x}", n.to_bits());
        let catalog = Arc::new(
            Catalog::from_json(&serde_json::json!({
                "data_version": sunrise_world::DATA_VERSION,
                "attributes": [{"id": "minecraft:max_health", "default": bits(20.0), "syncable": true}],
                "entities": {"minecraft:zombie": {"minecraft:max_health": bits(20.0)}}
            }))
            .unwrap(),
        );
        let mut live = sunrise_sim::living_attributes::new_live(&catalog, "minecraft:zombie")
            .expect("zombie attribute map");
        let key = live.key("minecraft:max_health").unwrap();
        let handle = live.get_instance(Some(key)).unwrap().unwrap();
        live.edit(&handle, |instance, observer| {
            instance.add_transient(
                Modifier::new("test:health", 4.0, Operation::AddValue).unwrap(),
                observer,
            )
        })
        .unwrap();
        let first = snapshot_dirty_attributes(&live);
        assert_eq!(first.len(), 1);
        assert_eq!(snapshot_dirty_attributes(&live), first);
        clear_dirty_attributes(&mut live);
        assert!(snapshot_dirty_attributes(&live).is_empty());
    }
}
