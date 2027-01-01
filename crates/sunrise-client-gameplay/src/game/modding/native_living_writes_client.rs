use super::commands_common::Target;
use mod_api::LivingRef;
use sunrise_protocol::entity_data::Value;
use sunrise_sim::store::{
    classes_generated::{AbstractHorseC, PlayerC, TamableAnimalC},
    occupant::ClientOccupant,
    synced::write::SyncedHost as _,
};

impl crate::game::ClientGame<'_> {
    pub(in crate::game) fn client_living_read_target(
        &self,
        lp: &crate::game::ClientTurn,
        living: LivingRef,
    ) -> Option<Target> {
        match self.native_client_entity_target(lp, living.entity())? {
            target @ (Target::Player | Target::Mob(_) | Target::Stand(_) | Target::Dragon(_)) => {
                if matches!(target, Target::Stand(_) | Target::Dragon(_)) {
                    let key = self.client_entity_key(living.entity())?;
                    if self.client.replica_store.base(key)?.is_removed() {
                        return None;
                    }
                }
                Some(target)
            }
            _ => None,
        }
    }

    /// Tame state is synchronized for TamableAnimal and AbstractHorse.
    pub(in crate::game) fn living_is_tamed(
        &self,
        lp: &crate::game::ClientTurn,
        living: LivingRef,
    ) -> Option<bool> {
        let Target::Mob(id) = self.client_living_read_target(lp, living)? else {
            return None;
        };
        let key = self.client.replicas.key_by_wire_i32(id as i32)?;
        let mob = lp.common.lv.bodies.mobs.get(key)?;
        let (index, mask) = if mob.is_tamable_animal() {
            (TamableAnimalC::DATA_FLAGS_ID.index(), 4)
        } else if sunrise_sim::mobs::equine::is_equine(mob.species()) {
            (AbstractHorseC::DATA_ID_FLAGS.index(), 2)
        } else {
            return None;
        };
        let Value::Byte(flags) = self
            .client
            .replica_store
            .read_plain(ClientOccupant(key), index)?
        else {
            return None;
        };
        Some(flags & mask != 0)
    }

    pub(in crate::game) fn client_living_target_alive(&self, _id: u32) -> bool {
        false
    }

    pub(in crate::game) fn client_living_absorption(
        &self,
        lp: &crate::game::ClientTurn,
        living: LivingRef,
    ) -> Option<f32> {
        match self.client_living_read_target(lp, living)? {
            Target::Player => Some(lp.common.pl.player.as_ref()?.health.absorption()),
            Target::Mob(id) => {
                let key = self.client.replicas.key_by_wire_i32(id as i32)?;
                let mob = lp.common.lv.bodies.mobs.get(key)?;
                // Other mobs do not send their absorption amount.
                if mob.kind.id != "minecraft:player" {
                    return None;
                }
                let Value::Float(amount) = self.client.replica_store.read_plain(
                    ClientOccupant(key),
                    PlayerC::DATA_PLAYER_ABSORPTION_ID.index(),
                )?
                else {
                    return None;
                };
                Some(amount)
            }
            _ => None,
        }
    }

    pub(in crate::game) fn client_living_attribute_value(
        &self,
        lp: &crate::game::ClientTurn,
        living: LivingRef,
        id: &str,
    ) -> Option<f64> {
        if self.client_living_read_target(lp, living)? != Target::Player {
            let key = self.motion.attributes().id(id)?;
            return self.remote_attribute(living.entity().wire_id(), key);
        }
        let player = lp.common.pl.player.as_ref()?;
        let key = player.attributes.key(id)?;
        player
            .attributes
            .value(Some(key), sunrise_world::attribute_map::ValueKind::Computed)
            .ok()
    }

    pub(in crate::game) fn client_living_equipment_stack<'a>(
        &'a self,
        lp: &'a crate::game::ClientTurn,
        living: LivingRef,
        slot: mod_api::EquipmentSlot,
    ) -> Option<sunrise_sim::mobs::finalize::EquipmentRead<'a>> {
        use mod_api::EquipmentSlot;
        use sunrise_gameplay_common::game::native_living_body::{
            NativeLivingBodyGameExt1 as _, body_equipment,
        };
        let target = self.client_living_read_target(lp, living)?;
        if !matches!(target, Target::Player) {
            return body_equipment(self.native_living_body(lp, target)?, slot);
        }
        let stack = match slot {
            EquipmentSlot::MainHand => lp.common.pl.inventory.get(lp.common.pl.selected)?.as_ref(),
            EquipmentSlot::OffHand => lp.common.pl.offhand.as_ref(),
            EquipmentSlot::Head => lp.common.pl.armor[0].as_ref(),
            EquipmentSlot::Chest => lp.common.pl.armor[1].as_ref(),
            EquipmentSlot::Legs => lp.common.pl.armor[2].as_ref(),
            EquipmentSlot::Feet => lp.common.pl.armor[3].as_ref(),
            EquipmentSlot::Body | EquipmentSlot::Saddle => {
                lp.common.pl.equipment.get(slot as usize)
            }
        }?;
        Some(sunrise_sim::mobs::finalize::EquipmentRead::resident(stack))
    }

    pub(in crate::game) fn client_living_use_ticks(
        &self,
        lp: &crate::game::ClientTurn,
        living: LivingRef,
    ) -> Option<Option<u32>> {
        let Target::Player = self.client_living_read_target(lp, living)? else {
            return None;
        };
        Some(lp.common.pl.using.map(|(_, ticks)| ticks))
    }

    pub(in crate::game) fn client_living_used_item_hand(
        &self,
        lp: &crate::game::ClientTurn,
        living: LivingRef,
    ) -> Option<mod_api::Hand> {
        let Target::Player = self.client_living_read_target(lp, living)? else {
            return None;
        };
        self.common.used_hand(&lp.common)
    }

    pub(in crate::game) fn client_item_combat_actor(
        &self,
        lp: &crate::game::ClientTurn,
        actor: LivingRef,
    ) -> Option<(bool, bool, f64, bool)> {
        let Target::Player = self.client_living_read_target(lp, actor)? else {
            return None;
        };
        let p = lp.common.pl.player.as_ref()?;
        Some((true, lp.common.pl.creative, p.fall_distance, p.fall_flying))
    }
}
