//! `ClientPacketListener.handleUpdateAttributes` for entity attributes that
//! affect the client-side nameplate.
use crate::game::ClientGame;
use sunrise_gameplay_common::game::remote::snapshot_value;
use sunrise_protocol::packets::play;
use sunrise_sim::entities::nameplate::NameplateDistances;
use sunrise_world::attributes::entity::AttributeId;

impl ClientGame<'_> {
    /// Returns a tracked remote entity's synced attribute or its vanilla type default.
    pub(in crate::game) fn remote_attribute(&self, id: i32, attribute: AttributeId) -> Option<f64> {
        let remote = self.client.remote.as_ref()?;
        let (kind, _) = self.client.tracked(id)?;
        if let Some(&value) = remote
            .synced_attributes
            .get(&id)
            .and_then(|attrs| attrs.get(&attribute))
        {
            return Some(value);
        }
        self.common
            .motion
            .attributes()
            .default_base(kind, attribute)
    }

    /// `LivingEntity.refreshDirtyAttributes`: clamp health to max health on living tick.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refresh_remote_attributes(&mut self, lp: &mut crate::game::ClientTurn) {
        for (key, m) in lp.common.lv.bodies.mobs.iter_mut() {
            if m.extra.max_health_dirty {
                m.extra.max_health_dirty = false;
                let store = &self.client.replica_store;
                let (Some(base), Some(cold), Some(body)) =
                    (store.base(key), store.cold(key), store.body(key))
                else {
                    continue;
                };
                let Some(mut work) = sunrise_sim::mobs::MobSyncedWork::lend(base, cold, body)
                else {
                    continue;
                };
                work.set_health(work.health().min(m.attrs.max_health));
                let base = *base;
                let mut edit = self.client.replica_store.edit();
                if let Some(mut synced) =
                    edit.synced(sunrise_sim::store::occupant::ClientOccupant(key))
                {
                    work.write_back(m, &base, &mut synced);
                }
            }
        }
    }

    /// Computes one synced attribute using the catalog's vanilla range.
    fn remote_attribute_value(
        &self,
        name: &str,
        values: &[play::AttributeSnapshot],
    ) -> Option<f64> {
        let attribute = self.common.motion.attributes().id(name)?;
        let snapshot = values
            .iter()
            .find(|snapshot| snapshot.attribute == attribute.registry_id())?;
        Some(
            self.common
                .motion
                .attributes()
                .attribute(attribute)
                .definition
                .sanitize(snapshot_value(snapshot)),
        )
    }

    /// The two attributes read by `LivingEntityRenderer` and
    /// `EntityRenderer.extractNameTags`.
    pub(in crate::game) fn remote_nameplate_values(
        &self,
        values: &[play::AttributeSnapshot],
    ) -> NameplateDistances {
        NameplateDistances {
            name_tag: self.remote_attribute_value("minecraft:name_tag_distance", values),
            below_name: self.remote_attribute_value("minecraft:below_name_distance", values),
        }
    }

    /// `ClientPacketListener.handleUpdateAttributes` for a mob. The same
    /// packet can target a player, mob or armor stand.
    pub(in crate::game) fn remote_mob_attributes(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        values: &[play::AttributeSnapshot],
    ) {
        if let Some(kind) = self
            .client
            .remote
            .as_ref()
            .and_then(|_| self.client.tracked(id))
            .map(|(kind, _)| kind)
        {
            let mut updates = Vec::new();
            for snapshot in values {
                if let Some((attr, reg)) = self
                    .common
                    .motion
                    .attributes()
                    .attributes()
                    .find(|(attr, _)| attr.registry_id() == snapshot.attribute)
                    && self
                        .common
                        .motion
                        .attributes()
                        .default_base(kind, attr)
                        .is_some()
                {
                    updates.push((attr, reg.definition.sanitize(snapshot_value(snapshot))));
                }
            }
            if !updates.is_empty()
                && let Some(r) = self.client.remote.as_mut()
            {
                let entry = r.synced_attributes.entry(id).or_default();
                for (attr, value) in updates {
                    entry.insert(attr, value);
                }
            }
        }
        let max_health = self.remote_attribute_value("minecraft:max_health", values);
        let armor = self.remote_attribute_value("minecraft:armor", values);
        let scale = self.remote_attribute_value("minecraft:scale", values);
        let camera_distance = self.remote_attribute_value("minecraft:camera_distance", values);
        let speed = self.remote_attribute_value("minecraft:movement_speed", values);
        let jump = self.remote_attribute_value("minecraft:jump_strength", values);
        let nameplate = self.remote_nameplate_values(values);
        let Some(key) = self.client.replicas.key_by_wire_i32(id) else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            if let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key) {
                if let Some(value) = nameplate.name_tag {
                    a.nameplate.name_tag = Some(value);
                }
                if let Some(value) = nameplate.below_name {
                    a.nameplate.below_name = Some(value);
                }
            }
            return;
        };
        if m.kind.id == "minecraft:player" {
            // A spectated RemotePlayer's FOV reads the synchronized attribute value,
            // already including any sprint modifier, not Mob::movement_speed().
            if let Some(speed) = speed {
                m.attrs.speed = speed;
            }
        } else {
            // `handleUpdateAttributes`: apply synced speed and jump (`getSpeed`, `getCustomJump`).
            if let Some(speed) = speed {
                sunrise_sim::mobs::finalize::set_base(
                    m,
                    sunrise_sim::mobs::finalize::Attr::MovementSpeed,
                    speed,
                );
            }
            if let Some(jump) = jump {
                m.extra.vector[0] = jump;
            }
        }
        if let Some(max_health) = max_health {
            sunrise_sim::mobs::finalize::set_base(
                m,
                sunrise_sim::mobs::finalize::Attr::MaxHealth,
                max_health,
            );
            m.extra.max_health_dirty = true;
        }
        if let Some(armor) = armor {
            sunrise_sim::mobs::finalize::set_base(
                m,
                sunrise_sim::mobs::finalize::Attr::Armor,
                armor,
            );
        }
        if let Some(scale) = scale {
            m.extra.model_scale = scale as f32;
        }
        if let Some(value) = camera_distance {
            m.set_camera_distance(value);
        }
        if let Some(value) = nameplate.name_tag {
            m.set_name_tag_distance(value);
        }
        if let Some(value) = nameplate.below_name {
            m.set_below_name_distance(value);
        }
        if scale.is_some() {
            self.refresh_client_replica_bounds(lp, key);
        }
    }
}
