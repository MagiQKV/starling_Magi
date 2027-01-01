//! A mob lent during finalization or the position check, or just after a natural spawn attempt:
//! the scoped read-only view ([`BorrowedUnspawnedMob`]) and mutable editor
//! ([`BorrowedUnspawnedMobMut`]), the shared read/write helpers used by pending children, and
//! the spawn group data at the API boundary (`SpawnGroup`).

use super::living_attributes::{AttributeWrite, collect_equipment, write_unspawned_attribute};
use crate::game::ServerGame;
use mod_api::{
    AgeableGroup, AttributeModifier, AttributeOperation, EntityId, EntityRef, EquipmentSlot,
    Identifier, Incarnation, ItemStack, SpawnGroup, TropicalVariant, UnspawnedMobError,
    UnspawnedMobRead, UnspawnedMobWrite, WorldEpoch,
};
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::JavaString;
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::api_values::{TryIntoApi, TryIntoEngine};
use sunrise_items::items::Items;
use sunrise_sim::mobs::finalize::{Ageable, Group};
use sunrise_sim::mobs::{Mob, MobSyncedRef, MobSyncedWork, equine, llama};
use sunrise_sim::store::base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::synced::types::SlotComponent;
use sunrise_world::attribute_map::ValueKind;
use sunrise_world::attributes::{Operation, entity::Catalog};

/// The most tags an entity holds (`Entity.addTag`).
const MAX_TAGS: usize = 1024;

/// Read-only scoped borrow of an unspawned mob (or metadata-only when `mob` is `None`).
pub struct BorrowedUnspawnedMob<'a> {
    kind: &'a str,
    position: [f64; 3],
    mob: Option<(&'a Mob, MobSyncedRef<'a>)>,
    attributes: &'a Arc<Catalog>,
}

impl BorrowedUnspawnedMob<'_> {
    #[inline]
    fn lent(&self) -> Result<(&Mob, MobSyncedRef<'_>), UnspawnedMobError> {
        self.mob.ok_or(UnspawnedMobError::Unsupported)
    }
}

impl UnspawnedMobRead for BorrowedUnspawnedMob<'_> {
    fn kind(&self) -> Result<Identifier, UnspawnedMobError> {
        match self.mob {
            Some((mob, _)) => read_mob_kind(mob),
            None => Identifier::parse(self.kind).map_err(|_| UnspawnedMobError::Unsupported),
        }
    }

    fn position(&self) -> Result<[f64; 3], UnspawnedMobError> {
        Ok(self.position)
    }

    fn equipment(&self, slot: EquipmentSlot) -> Result<Option<ItemStack>, UnspawnedMobError> {
        read_mob_equipment(self.lent()?.0, slot)
    }

    fn attribute_base(&self, attribute: &Identifier) -> Result<f64, UnspawnedMobError> {
        read_mob_attribute_base(self.lent()?.0, self.attributes, attribute)
    }

    fn attribute_value(&self, attribute: &Identifier) -> Result<f64, UnspawnedMobError> {
        read_mob_attribute_value(self.lent()?.0, self.attributes, attribute)
    }

    fn tags(&self) -> Result<Vec<String>, UnspawnedMobError> {
        read_mob_tags(self.lent()?.0)
    }

    fn custom_name(&self) -> Result<Option<mod_api::Text>, UnspawnedMobError> {
        read_mob_custom_name(self.lent()?.1)
    }
}

/// Mutable scoped loan of an unspawned mob and its synced work (or metadata-only when `mob` is `None`).
pub struct BorrowedUnspawnedMobMut<'a> {
    kind: &'a str,
    position: [f64; 3],
    mob: LentMob<'a>,
    items: &'a Items,
    attributes: &'a Arc<Catalog>,
}

impl BorrowedUnspawnedMobMut<'_> {
    #[inline]
    fn view(&self) -> Result<(&Mob, MobSyncedRef<'_>), UnspawnedMobError> {
        self.mob
            .as_ref()
            .map(|(mob, _, synced)| (&**mob, synced.read()))
            .ok_or(UnspawnedMobError::Unsupported)
    }
}

impl UnspawnedMobRead for BorrowedUnspawnedMobMut<'_> {
    fn kind(&self) -> Result<Identifier, UnspawnedMobError> {
        match self.view() {
            Ok((mob, _)) => read_mob_kind(mob),
            Err(_) => Identifier::parse(self.kind).map_err(|_| UnspawnedMobError::Unsupported),
        }
    }

    fn position(&self) -> Result<[f64; 3], UnspawnedMobError> {
        Ok(self.position)
    }

    fn equipment(&self, slot: EquipmentSlot) -> Result<Option<ItemStack>, UnspawnedMobError> {
        read_mob_equipment(self.view()?.0, slot)
    }

    fn attribute_base(&self, attribute: &Identifier) -> Result<f64, UnspawnedMobError> {
        read_mob_attribute_base(self.view()?.0, self.attributes, attribute)
    }

    fn attribute_value(&self, attribute: &Identifier) -> Result<f64, UnspawnedMobError> {
        read_mob_attribute_value(self.view()?.0, self.attributes, attribute)
    }

    fn tags(&self) -> Result<Vec<String>, UnspawnedMobError> {
        read_mob_tags(self.view()?.0)
    }

    fn custom_name(&self) -> Result<Option<mod_api::Text>, UnspawnedMobError> {
        read_mob_custom_name(self.view()?.1)
    }
}

impl UnspawnedMobWrite for BorrowedUnspawnedMobMut<'_> {
    fn set_equipment(
        &mut self,
        slot: EquipmentSlot,
        item: Option<ItemStack>,
    ) -> Result<(), UnspawnedMobError> {
        write_mob_equipment(
            lent_mob(&mut self.mob)?,
            self.items,
            self.attributes,
            slot,
            item,
        )
    }

    fn set_attribute_base(
        &mut self,
        attribute: &Identifier,
        base: f64,
    ) -> Result<(), UnspawnedMobError> {
        let (mob, synced) = lent_pair(&mut self.mob)?;
        write_mob_attribute_base(mob, synced, self.items, self.attributes, attribute, base)
    }

    fn add_attribute_modifier(
        &mut self,
        attribute: &Identifier,
        modifier: AttributeModifier,
    ) -> Result<(), UnspawnedMobError> {
        let (mob, synced) = lent_pair(&mut self.mob)?;
        write_mob_add_attribute_modifier(
            mob,
            synced,
            self.items,
            self.attributes,
            attribute,
            modifier,
        )
    }

    fn remove_attribute_modifier(
        &mut self,
        attribute: &Identifier,
        id: &Identifier,
    ) -> Result<bool, UnspawnedMobError> {
        let (mob, synced) = lent_pair(&mut self.mob)?;
        write_mob_remove_attribute_modifier(mob, synced, self.items, self.attributes, attribute, id)
    }

    fn add_tag(&mut self, tag: &str) -> Result<bool, UnspawnedMobError> {
        write_mob_add_tag(lent_mob(&mut self.mob)?, tag)
    }

    fn remove_tag(&mut self, tag: &str) -> Result<bool, UnspawnedMobError> {
        write_mob_remove_tag(lent_mob(&mut self.mob)?, tag)
    }

    fn set_custom_name(&mut self, name: Option<mod_api::Text>) -> Result<(), UnspawnedMobError> {
        write_mob_set_custom_name(lent_synced(&mut self.mob)?, name)
    }

    fn set_no_ai(&mut self, on: bool) -> Result<(), UnspawnedMobError> {
        write_mob_set_no_ai(lent_synced(&mut self.mob)?, on)
    }

    fn set_invulnerable(&mut self, invulnerable: bool) -> Result<(), UnspawnedMobError> {
        write_mob_set_invulnerable(lent_base(&mut self.mob)?, invulnerable)
    }

    fn set_silent(&mut self, on: bool) -> Result<(), UnspawnedMobError> {
        write_mob_set_silent(lent_synced(&mut self.mob)?, on)
    }

    fn set_baby(&mut self, baby: bool) -> Result<(), UnspawnedMobError> {
        let (mob, synced) = lent_pair(&mut self.mob)?;
        write_mob_set_baby(mob, synced, baby, UnspawnedMobError::Unsupported)
    }

    fn set_health(&mut self, health: f32) -> Result<(), UnspawnedMobError> {
        let (mob, synced) = lent_pair(&mut self.mob)?;
        write_mob_set_health(mob, synced, health)
    }

    fn set_fire_ticks(&mut self, ticks: i32) -> Result<(), UnspawnedMobError> {
        write_mob_set_fire_ticks(lent_base(&mut self.mob)?, ticks)
    }
}

type LentMob<'a> = Option<(&'a mut Mob, &'a mut EntityBase, &'a mut MobSyncedWork)>;

/// The lent mob, or `Unsupported` where the game keeps none behind the loan.
#[inline]
fn lent_mob<'m>(lent: &'m mut LentMob<'_>) -> Result<&'m mut Mob, UnspawnedMobError> {
    lent.as_mut()
        .map(|(mob, _, _)| &mut **mob)
        .ok_or(UnspawnedMobError::Unsupported)
}

/// The lent mob's base, or `Unsupported` where the game keeps none behind the loan.
#[inline]
fn lent_base<'m>(lent: &'m mut LentMob<'_>) -> Result<&'m mut EntityBase, UnspawnedMobError> {
    lent.as_mut()
        .map(|(_, base, _)| &mut **base)
        .ok_or(UnspawnedMobError::Unsupported)
}

/// The lent mob's synced work, or `Unsupported` where the game keeps none behind the loan.
#[inline]
fn lent_synced<'m>(lent: &'m mut LentMob<'_>) -> Result<&'m mut MobSyncedWork, UnspawnedMobError> {
    lent.as_mut()
        .map(|(_, _, synced)| &mut **synced)
        .ok_or(UnspawnedMobError::Unsupported)
}

/// The lent mob with its synced work, or `Unsupported` where the game keeps none behind the loan.
#[inline]
fn lent_pair<'m>(
    lent: &'m mut LentMob<'_>,
) -> Result<(&'m mut Mob, &'m mut MobSyncedWork), UnspawnedMobError> {
    lent.as_mut()
        .map(|(mob, _, synced)| (&mut **mob, &mut **synced))
        .ok_or(UnspawnedMobError::Unsupported)
}

pub(super) fn read_mob_kind(mob: &Mob) -> Result<Identifier, UnspawnedMobError> {
    Identifier::parse(&mob.kind.id).map_err(|_| UnspawnedMobError::Unsupported)
}

pub(super) fn read_mob_equipment(
    mob: &Mob,
    slot: EquipmentSlot,
) -> Result<Option<ItemStack>, UnspawnedMobError> {
    mob.equipment_stacks()[slot as usize]
        .try_into_api()
        .map_err(|error| error.into_write_error().into())
}

pub(super) fn read_mob_attribute_base(
    mob: &Mob,
    attributes: &Arc<Catalog>,
    attribute: &Identifier,
) -> Result<f64, UnspawnedMobError> {
    read_mob_attribute(mob, attributes, attribute, ValueKind::Base)
}

pub(super) fn read_mob_attribute_value(
    mob: &Mob,
    attributes: &Arc<Catalog>,
    attribute: &Identifier,
) -> Result<f64, UnspawnedMobError> {
    read_mob_attribute(mob, attributes, attribute, ValueKind::Computed)
}

fn read_mob_attribute(
    mob: &Mob,
    attributes: &Arc<Catalog>,
    attribute: &Identifier,
    kind: ValueKind,
) -> Result<f64, UnspawnedMobError> {
    mob.extra
        .live
        .read(
            attributes,
            &mob.kind.id,
            &attribute.to_string(),
            kind,
            || {
                sunrise_sim::entity_nbt::attribute_entries(mob)
                    .into_iter()
                    .map(|(_, entry)| entry)
                    .collect()
            },
        )
        .ok_or(UnspawnedMobError::Unsupported)
}

pub(super) fn read_mob_tags(mob: &Mob) -> Result<Vec<String>, UnspawnedMobError> {
    Ok(mob.extra.spawn_tags.clone())
}

pub(super) fn read_mob_custom_name(
    synced: MobSyncedRef<'_>,
) -> Result<Option<mod_api::Text>, UnspawnedMobError> {
    super::native_entity_data::mob_custom_name(synced)
        .try_into_api()
        .map_err(Into::into)
}

pub(super) fn write_mob_equipment(
    mob: &mut Mob,
    items: &Items,
    attributes: &Arc<Catalog>,
    slot: EquipmentSlot,
    item: Option<ItemStack>,
) -> Result<(), UnspawnedMobError> {
    let stack = item
        .try_into_engine(items)
        .map_err(|_| UnspawnedMobError::Invalid)?;
    if !mob.set_equipment_stack(slot as usize, stack) {
        return Err(UnspawnedMobError::Unsupported);
    }
    collect_equipment(attributes, items, mob);
    Ok(())
}

pub(super) fn write_mob_attribute_base(
    mob: &mut Mob,
    synced: &mut MobSyncedWork,
    items: &Items,
    attributes: &Arc<Catalog>,
    attribute: &Identifier,
    base: f64,
) -> Result<(), UnspawnedMobError> {
    if !base.is_finite() {
        return Err(UnspawnedMobError::Invalid);
    }
    write_mob_attribute(
        mob,
        synced,
        items,
        attributes,
        attribute,
        AttributeWrite::Base(base),
    )
    .map(|_| ())
}

pub(super) fn write_mob_add_attribute_modifier(
    mob: &mut Mob,
    synced: &mut MobSyncedWork,
    items: &Items,
    attributes: &Arc<Catalog>,
    attribute: &Identifier,
    modifier: AttributeModifier,
) -> Result<(), UnspawnedMobError> {
    let operation = match modifier.operation {
        AttributeOperation::AddValue => Operation::AddValue,
        AttributeOperation::AddMultipliedBase => Operation::AddMultipliedBase,
        AttributeOperation::AddMultipliedTotal => Operation::AddMultipliedTotal,
        _ => return Err(UnspawnedMobError::Invalid),
    };
    if !modifier.amount.is_finite() {
        return Err(UnspawnedMobError::Invalid);
    }
    let write = AttributeWrite::add(
        &modifier.id.to_string(),
        modifier.amount,
        operation,
        true,
        false,
    )
    .ok_or(UnspawnedMobError::Invalid)?;
    match write_mob_attribute(mob, synced, items, attributes, attribute, write)? {
        true => Ok(()),
        false => Err(UnspawnedMobError::Invalid),
    }
}

pub(super) fn write_mob_remove_attribute_modifier(
    mob: &mut Mob,
    synced: &mut MobSyncedWork,
    items: &Items,
    attributes: &Arc<Catalog>,
    attribute: &Identifier,
    id: &Identifier,
) -> Result<bool, UnspawnedMobError> {
    write_mob_attribute(
        mob,
        synced,
        items,
        attributes,
        attribute,
        AttributeWrite::Remove(id.to_string()),
    )
}

fn write_mob_attribute(
    mob: &mut Mob,
    synced: &mut MobSyncedWork,
    items: &Items,
    attributes: &Arc<Catalog>,
    attribute: &Identifier,
    write: AttributeWrite,
) -> Result<bool, UnspawnedMobError> {
    let name = attribute.to_string();
    // Every write here is a mod's, so a base stays in the attribute's range.
    let write = match write {
        AttributeWrite::Base(base) => AttributeWrite::Base(
            attributes
                .definition(&name)
                .map_or(base, |d| d.sanitize(base)),
        ),
        other => other,
    };
    write_unspawned_attribute(attributes, items, mob, synced, &name, write)
        .ok_or(UnspawnedMobError::Unsupported)
}

pub(super) fn write_mob_add_tag(mob: &mut Mob, tag: &str) -> Result<bool, UnspawnedMobError> {
    let tags = &mut mob.extra.spawn_tags;
    if tags.iter().any(|t| t == tag) {
        return Ok(false);
    }
    if tag.is_empty() || tags.len() >= MAX_TAGS {
        return Err(UnspawnedMobError::Invalid);
    }
    tags.push(tag.to_owned());
    Ok(true)
}

pub(super) fn write_mob_remove_tag(mob: &mut Mob, tag: &str) -> Result<bool, UnspawnedMobError> {
    let tags = &mut mob.extra.spawn_tags;
    let before = tags.len();
    tags.retain(|t| t != tag);
    Ok(tags.len() != before)
}

pub(super) fn write_mob_set_custom_name(
    synced: &mut MobSyncedWork,
    name: Option<mod_api::Text>,
) -> Result<(), UnspawnedMobError> {
    let name: Option<Text> = name.try_into_engine(&())?;
    synced.set_custom_name(name.map(|name| {
        SlotComponent(sunrise_game_data::scoreboard::component_tag(
            &name.component(),
        ))
    }));
    Ok(())
}

/// `Mob.setNoAi`.
#[inline]
pub(super) fn write_mob_set_no_ai(
    synced: &mut MobSyncedWork,
    on: bool,
) -> Result<(), UnspawnedMobError> {
    synced.set_no_ai(on);
    Ok(())
}

/// `Entity.setInvulnerable`: the permanent `Invulnerable` flag, saved as `Invulnerable`.
#[inline]
pub(super) fn write_mob_set_invulnerable(
    base: &mut EntityBase,
    invulnerable: bool,
) -> Result<(), UnspawnedMobError> {
    base.flags.set(BaseFlags::INVULNERABLE, invulnerable);
    Ok(())
}

/// `Entity.setSilent`.
#[inline]
pub(super) fn write_mob_set_silent(
    synced: &mut MobSyncedWork,
    on: bool,
) -> Result<(), UnspawnedMobError> {
    synced.set_silent(on);
    Ok(())
}

/// `Mob.setBaby`, which a mob that cannot be a baby ignores: a baby state is refused with
/// `refused` there, and an adult one changes nothing.
#[inline]
pub(super) fn write_mob_set_baby(
    mob: &mut Mob,
    synced: &mut MobSyncedWork,
    baby: bool,
    refused: UnspawnedMobError,
) -> Result<(), UnspawnedMobError> {
    if baby && !sunrise_sim::mobs::finalize::supports_baby(mob.species()) {
        return Err(refused);
    }
    // No level holds this mob yet; with no world lent, `set_baby` never reads the base.
    let mut base = EntityBase::new(
        EntityId::new(1).expect("non-zero entity id"),
        mob.kind.type_key,
        [0; 4],
        Vec3::ZERO,
        DEFAULT_MAX_AIR,
    );
    sunrise_sim::mobs::finalize::set_baby(mob, &mut base, synced, baby);
    Ok(())
}

/// `LivingEntity.setHealth`: `Mth.clamp(health, 0, getMaxHealth())`.
#[inline]
pub(super) fn write_mob_set_health(
    mob: &Mob,
    synced: &mut MobSyncedWork,
    health: f32,
) -> Result<(), UnspawnedMobError> {
    if !health.is_finite() {
        return Err(UnspawnedMobError::Invalid);
    }
    synced.set_health(health.max(0.0).min(mob.attrs.max_health));
    Ok(())
}

/// `Entity.setRemainingFireTicks`.
#[inline]
pub(super) fn write_mob_set_fire_ticks(
    base: &mut EntityBase,
    ticks: i32,
) -> Result<(), UnspawnedMobError> {
    base.fire_ticks = ticks;
    Ok(())
}

impl ServerGame<'_> {
    /// Builds a read-only scoped borrow of an unspawned mob (or metadata-only when `mob` is `None`).
    pub fn borrowed_unspawned_mob<'a>(
        &'a self,
        kind: &'a str,
        position: [f64; 3],
        mob: Option<(&'a Mob, MobSyncedRef<'a>)>,
    ) -> BorrowedUnspawnedMob<'a> {
        BorrowedUnspawnedMob {
            kind,
            position,
            mob,
            attributes: self.common.motion.attributes(),
        }
    }

    /// Builds a mutable scoped loan of an unspawned mob (or metadata-only when `mob` is `None`).
    pub fn borrowed_unspawned_mob_mut<'a>(
        &'a self,
        kind: &'a str,
        position: [f64; 3],
        mob: LentMob<'a>,
    ) -> BorrowedUnspawnedMobMut<'a> {
        BorrowedUnspawnedMobMut {
            kind,
            position,
            mob,
            items: server_world_items!(self),
            attributes: self.common.motion.attributes(),
        }
    }

    /// The world a lend's handles belong to; a game with none open lends
    /// under epoch 0, which no open world has.
    pub fn lend_epoch(&self) -> WorldEpoch {
        self.common
            .native_lifecycle
            .epoch()
            .unwrap_or(WorldEpoch::new(0))
    }

    /// The tags a mod gave the mob before it joined move to where the level keeps a joined entity's tags.
    pub(in crate::game) fn join_spawn_tags(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let lv = &mut lp.common.lv;
        let Some(mob) = lv.bodies.mobs.get_mut(key) else {
            return;
        };
        if mob.extra.spawn_tags.is_empty() {
            return;
        }
        let given = std::mem::take(&mut mob.extra.spawn_tags);
        let Some(base) = lv.store.base(key) else {
            return;
        };
        let target = super::commands::Target::Mob(base.id.get());
        self.with_live_tags(lp, target, |live| {
            for tag in given {
                live.add(JavaString::from(tag.as_str()));
            }
        });
    }
}

/// The pack's group data as the API's, a school's leader a handle of `epoch`;
/// None where a value has no API name.
pub(in crate::game) fn native_spawn_group(
    group: &Group,
    epoch: WorldEpoch,
    variants: &sunrise_sim::mobs::variants::VariantTables,
) -> Option<SpawnGroup> {
    let named = |names: &[&'static str], i: u8| names.get(usize::from(i)).map(|n| (*n).to_owned());
    Some(match group {
        Group::Ageable(a) => SpawnGroup::Ageable(native_ageable(a)),
        Group::Zombie { baby, jockey, husk } => SpawnGroup::Zombie {
            baby: *baby,
            jockey: *jockey,
            tried_camel: *husk,
        },
        Group::Spider(effect) => SpawnGroup::Spider {
            effect: match effect {
                Some(e) => Some(Identifier::parse(e).ok()?),
                None => None,
            },
        },
        Group::Horse(a, v) => SpawnGroup::Horse {
            ageable: native_ageable(a),
            variant: named(&equine::VARIANT_NAMES, *v)?,
        },
        Group::Llama(a, v) => SpawnGroup::Llama {
            ageable: native_ageable(a),
            variant: named(&llama::VARIANTS, *v)?,
        },
        Group::Fox(a, v) => SpawnGroup::Fox {
            ageable: native_ageable(a),
            variant: named(&FOX_VARIANTS, *v)?,
        },
        Group::Rabbit(a, v) => SpawnGroup::Rabbit {
            ageable: native_ageable(a),
            variant: RABBIT_VARIANTS
                .iter()
                .find(|(id, _)| id == v)
                .map(|(_, n)| (*n).to_owned())?,
        },
        Group::Axolotl(a, [first, second]) => SpawnGroup::Axolotl {
            ageable: native_ageable(a),
            variants: [
                named(&sunrise_sim::entity_nbt::AXOLOTL_VARIANTS, *first)?,
                named(&sunrise_sim::entity_nbt::AXOLOTL_VARIANTS, *second)?,
            ],
        },
        Group::Wolf(a, v) => SpawnGroup::Wolf {
            ageable: native_ageable(a),
            variant: Identifier::parse(variants.wolf.id(*v)?).ok()?,
        },
        Group::School(leader, look) => SpawnGroup::School {
            leader: EntityRef::new(epoch, EntityId::new(*leader)?, Incarnation::ENTITY),
            tropical: match look {
                Some((pattern, base, color)) => Some(TropicalVariant::new(
                    named(&sunrise_sim::entity_nbt::TROPICAL_PATTERNS, *pattern)?,
                    named(&sunrise_level::dyes::DYE_NAMES, *base)?,
                    named(&sunrise_level::dyes::DYE_NAMES, *color)?,
                )),
                None => None,
            },
        },
    })
}

/// The API's group data as the game's; None for a name the game does not know,
/// which drops the group.
pub(in crate::game) fn spawn_group(
    group: &SpawnGroup,
    variants: &sunrise_sim::mobs::variants::VariantTables,
) -> Option<Group> {
    let index = |names: &[&str], name: &str| names.iter().position(|n| *n == name).map(|i| i as u8);
    Some(match group {
        SpawnGroup::Ageable(a) => Group::Ageable(ageable(a)),
        SpawnGroup::Zombie {
            baby,
            jockey,
            tried_camel,
        } => Group::Zombie {
            baby: *baby,
            jockey: *jockey,
            husk: *tried_camel,
        },
        SpawnGroup::Spider { effect } => Group::Spider(match effect {
            Some(id) => {
                let def = sunrise_game_data::potions::effect(&id.to_string())?;
                Some(sunrise_game_data::potions::namespaced(def.id))
            }
            None => None,
        }),
        SpawnGroup::Horse {
            ageable: a,
            variant,
        } => Group::Horse(ageable(a), index(&equine::VARIANT_NAMES, variant)?),
        SpawnGroup::Llama {
            ageable: a,
            variant,
        } => Group::Llama(ageable(a), index(&llama::VARIANTS, variant)?),
        SpawnGroup::Fox {
            ageable: a,
            variant,
        } => Group::Fox(ageable(a), index(&FOX_VARIANTS, variant)?),
        SpawnGroup::Rabbit {
            ageable: a,
            variant,
        } => Group::Rabbit(
            ageable(a),
            RABBIT_VARIANTS.iter().find(|(_, n)| n == variant)?.0,
        ),
        SpawnGroup::Axolotl {
            ageable: a,
            variants: [first, second],
        } => Group::Axolotl(
            ageable(a),
            [
                index(&sunrise_sim::entity_nbt::AXOLOTL_VARIANTS, first)?,
                index(&sunrise_sim::entity_nbt::AXOLOTL_VARIANTS, second)?,
            ],
        ),
        SpawnGroup::Wolf {
            ageable: a,
            variant,
        } => {
            let r = variants.wolf.lookup(variant.as_str())?;
            Group::Wolf(ageable(a), r)
        }
        SpawnGroup::School { leader, tropical } => Group::School(
            leader.id().get(),
            match tropical {
                Some(look) => Some((
                    index(&sunrise_sim::entity_nbt::TROPICAL_PATTERNS, &look.pattern)?,
                    index(&sunrise_level::dyes::DYE_NAMES, &look.base_color)?,
                    index(&sunrise_level::dyes::DYE_NAMES, &look.pattern_color)?,
                )),
                None => None,
            },
        ),
        _ => return None,
    })
}

/// `Fox.Variant` names, by the game's index.
const FOX_VARIANTS: [&str; 2] = ["red", "snow"];
/// `Rabbit.Variant`: the game's id and its saved name.
const RABBIT_VARIANTS: [(u8, &str); 7] = [
    (0, "brown"),
    (1, "white"),
    (2, "black"),
    (3, "white_splotched"),
    (4, "gold"),
    (5, "salt"),
    (99, "evil"),
];

fn native_ageable(a: &Ageable) -> AgeableGroup {
    let mut out = AgeableGroup::new(a.should_spawn_baby, a.baby_chance);
    out.size = a.size;
    out
}

fn ageable(a: &AgeableGroup) -> Ageable {
    Ageable {
        size: a.size,
        should_spawn_baby: a.should_spawn_baby,
        baby_chance: a.baby_chance,
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    use sunrise_gameplay_common::game::server_side::native_unspawned_mob::tests::AT;

    #[cfg(test)]
    use sunrise_gameplay_common::game::server_side::native_unspawned_mob::tests::id;

    #[cfg(test)]
    use super::*;
    use sunrise_gameplay_common::game::creatures::SpawnSite;
    use sunrise_sim::mobs::spawn_rules::Reason;

    pub fn spawn_pig(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Option<u32> {
        game.spawn_mob(
            lp,
            "minecraft:pig",
            AT,
            false,
            SpawnSite::Finalizing(Reason::Natural),
        )
    }

    #[cfg(test)]
    /// Group data crosses the boundary by the names vanilla saves its
    /// variants under, both ways, and a name the game does not know drops
    /// the group.
    #[test]
    fn group_data_crosses_by_vanilla_names() {
        let epoch = WorldEpoch::new(3);
        let ageable = Ageable::babies(true);
        let api = AgeableGroup::new(true, 0.05);
        let variants = sunrise_sim::mobs::variants::VariantTables {
            wolf: sunrise_sim::mobs::variants::VariantTable::from_entries(vec![
                (
                    ("minecraft".into(), "spotted".into()),
                    sunrise_sim::mobs::variants::WolfVariant {
                        assets: sunrise_sim::mobs::variants::WolfAssetInfo {
                            wild: "minecraft:entity/wolf/wolf_spotted".into(),
                            tame: "minecraft:entity/wolf/wolf_spotted_tame".into(),
                            angry: "minecraft:entity/wolf/wolf_spotted_angry".into(),
                        },
                        baby_assets: sunrise_sim::mobs::variants::WolfAssetInfo {
                            wild: "minecraft:entity/wolf/wolf_spotted_baby".into(),
                            tame: "minecraft:entity/wolf/wolf_spotted_tame_baby".into(),
                            angry: "minecraft:entity/wolf/wolf_spotted_angry_baby".into(),
                        },
                        spawn_conditions: Vec::new(),
                    },
                ),
                (
                    ("test".into(), "mint".into()),
                    sunrise_sim::mobs::variants::WolfVariant {
                        assets: sunrise_sim::mobs::variants::WolfAssetInfo {
                            wild: "test:entity/wolf/mint".into(),
                            tame: "test:entity/wolf/mint_tame".into(),
                            angry: "test:entity/wolf/mint_angry".into(),
                        },
                        baby_assets: sunrise_sim::mobs::variants::WolfAssetInfo {
                            wild: "test:entity/wolf/mint_baby".into(),
                            tame: "test:entity/wolf/mint_tame_baby".into(),
                            angry: "test:entity/wolf/mint_angry_baby".into(),
                        },
                        spawn_conditions: Vec::new(),
                    },
                ),
            ]),
            ..Default::default()
        };
        let spotted = variants.wolf.lookup("minecraft:spotted").unwrap();
        let mint = variants.wolf.lookup("test:mint").unwrap();
        let cases = [
            (
                Group::Horse(ageable, 1),
                SpawnGroup::Horse {
                    ageable: api,
                    variant: "creamy".into(),
                },
            ),
            (
                Group::Rabbit(ageable, 99),
                SpawnGroup::Rabbit {
                    ageable: api,
                    variant: "evil".into(),
                },
            ),
            (
                Group::Fox(ageable, 1),
                SpawnGroup::Fox {
                    ageable: api,
                    variant: "snow".into(),
                },
            ),
            (
                Group::Axolotl(ageable, [0, 4]),
                SpawnGroup::Axolotl {
                    ageable: api,
                    variants: ["lucy".into(), "blue".into()],
                },
            ),
            (
                Group::Wolf(ageable, spotted),
                SpawnGroup::Wolf {
                    ageable: api,
                    variant: id("minecraft:spotted"),
                },
            ),
            (
                Group::Wolf(ageable, mint),
                SpawnGroup::Wolf {
                    ageable: api,
                    variant: id("test:mint"),
                },
            ),
            (
                Group::Spider(Some("minecraft:speed")),
                SpawnGroup::Spider {
                    effect: Some(id("minecraft:speed")),
                },
            ),
            (
                Group::School(7, Some((0, 1, 0))),
                SpawnGroup::School {
                    leader: EntityRef::new(
                        epoch,
                        EntityId::new(7).expect("non-zero entity id"),
                        Incarnation::ENTITY,
                    ),
                    tropical: Some(TropicalVariant::new(
                        "kob".into(),
                        "orange".into(),
                        "white".into(),
                    )),
                },
            ),
            (
                Group::Zombie {
                    baby: true,
                    jockey: false,
                    husk: Some(true),
                },
                SpawnGroup::Zombie {
                    baby: true,
                    jockey: false,
                    tried_camel: Some(true),
                },
            ),
        ];
        for (game, api) in cases {
            assert_eq!(
                native_spawn_group(&game, epoch, &variants).as_ref(),
                Some(&api)
            );
            assert_eq!(spawn_group(&api, &variants), Some(game));
        }
        let unknown = SpawnGroup::Horse {
            ageable: api,
            variant: "plaid".into(),
        };
        assert_eq!(spawn_group(&unknown, &variants), None);
        let unknown_wolf = SpawnGroup::Wolf {
            ageable: api,
            variant: id("test:missing"),
        };
        assert_eq!(spawn_group(&unknown_wolf, &variants), None);
    }

    #[cfg(test)]
    fn cow() -> Mob {
        Mob::new(sunrise_sim::mobs::sensor_scan_tests::kind(), 0.0)
    }

    #[cfg(test)]
    fn base_of(mob: &Mob) -> EntityBase {
        EntityBase::new(
            EntityId::new(1).expect("non-zero entity id"),
            mob.kind.type_key,
            [0; 4],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        )
    }

    /// Writes match `Mob.setNoAi`, `Entity.setPermanentlyInvulnerable`, `setSilent`, `setBaby`, `setHealth`, `setRemainingFireTicks`.
    #[cfg(test)]
    #[test]
    fn flag_and_value_writes_land_on_the_unspawned_mob() {
        let mut mob = cow();
        let mut base = base_of(&mob);
        let mut synced = MobSyncedWork::for_mob(&mob, None);
        assert_eq!(write_mob_set_no_ai(&mut synced, true), Ok(()));
        assert_eq!(write_mob_set_invulnerable(&mut base, true), Ok(()));
        assert_eq!(write_mob_set_silent(&mut synced, true), Ok(()));
        assert_eq!(
            write_mob_set_baby(&mut mob, &mut synced, true, UnspawnedMobError::Unsupported),
            Ok(())
        );
        assert_eq!(write_mob_set_health(&mob, &mut synced, 4.5), Ok(()));
        assert_eq!(write_mob_set_fire_ticks(&mut base, 160), Ok(()));
        assert!(
            synced.no_ai()
                && base.flags.contains(BaseFlags::INVULNERABLE)
                && synced.silent()
                && mob.is_baby()
        );
        assert_eq!(synced.health(), 4.5);
        assert_eq!(base.fire_ticks, 160);
        assert!(mob.is_on_fire(&base));
        assert_eq!(write_mob_set_invulnerable(&mut base, false), Ok(()));
        assert!(!base.flags.contains(BaseFlags::INVULNERABLE));
        assert_eq!(
            write_mob_set_baby(&mut mob, &mut synced, false, UnspawnedMobError::Unsupported),
            Ok(())
        );
        assert!(!mob.is_baby());
        assert_eq!(write_mob_set_fire_ticks(&mut base, -20), Ok(()));
        assert_eq!(base.fire_ticks, -20);
        assert!(!mob.is_on_fire(&base));
    }

    /// `LivingEntity.setHealth` clamps to 0 and the max health; a non-finite health and a baby
    /// state for a mob that cannot be a baby are refused without changing the mob.
    #[cfg(test)]
    #[test]
    fn health_is_clamped_and_impossible_writes_are_refused() {
        let mob = cow();
        let mut synced = MobSyncedWork::for_mob(&mob, None);
        let max = mob.attrs.max_health;
        assert_eq!(write_mob_set_health(&mob, &mut synced, max + 50.0), Ok(()));
        assert_eq!(synced.health(), max);
        assert_eq!(write_mob_set_health(&mob, &mut synced, -3.0), Ok(()));
        assert_eq!(synced.health(), 0.0);
        assert_eq!(
            write_mob_set_health(&mob, &mut synced, f32::NAN),
            Err(UnspawnedMobError::Invalid)
        );
        assert_eq!(
            write_mob_set_health(&mob, &mut synced, f32::INFINITY),
            Err(UnspawnedMobError::Invalid)
        );
        assert_eq!(synced.health(), 0.0);
        let mut kind = (*sunrise_sim::mobs::sensor_scan_tests::kind()).clone();
        kind.species = sunrise_sim::mobs::Species::Creeper;
        let mut creeper = Mob::new(Arc::new(kind), 0.0);
        let mut creeper_synced = MobSyncedWork::for_mob(&creeper, None);
        assert_eq!(
            write_mob_set_baby(
                &mut creeper,
                &mut creeper_synced,
                true,
                UnspawnedMobError::Unsupported
            ),
            Err(UnspawnedMobError::Unsupported)
        );
        assert!(!creeper.is_baby());
        assert_eq!(
            write_mob_set_baby(
                &mut creeper,
                &mut creeper_synced,
                false,
                UnspawnedMobError::Unsupported
            ),
            Ok(())
        );
    }
}
