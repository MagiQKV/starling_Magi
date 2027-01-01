//! Parrots on a player's shoulder: a tame parrot lands on its owner
//! (`LandOnOwnersShoulderGoal`), is kept as the player's `ShoulderEntityLeft`
//! or `ShoulderEntityRight`, and flies off again when the player is hurt,
//! falls, swims, flies or sleeps (`ServerPlayer.handleShoulderEntities`).
use crate::game::ServerGame;
use sunrise_core::nbt::Tag;
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_sim::mobs::Species;

const KEYS: [&str; 2] = ["ShoulderEntityLeft", "ShoulderEntityRight"];

/// A shoulder slot holds a parrot when its compound is not empty.
fn occupied(extra: &Tag, key: &str) -> bool {
    matches!(extra.get(key), Some(Tag::Compound(c)) if !c.is_empty())
}

/// `ServerPlayer.extractParrotVariant` for both slots: the variant of the
/// parrot kept there (`Parrot.Variant.byId` clamps the saved `Variant`, 0
/// when absent), `None` for an empty slot or another entity.
pub fn shoulder_variants(extra: Option<&Tag>) -> [Option<i32>; 2] {
    KEYS.map(|key| {
        let parrot = extra?.get(key)?;
        match parrot.get("id") {
            Some(Tag::String(id)) if id.to_string_lossy() == "minecraft:parrot" => {}
            _ => return None,
        }
        Some(match parrot.get("Variant") {
            Some(Tag::Int(v)) => (*v).clamp(0, 4),
            _ => 0,
        })
    })
}

impl ServerGame<'_> {
    /// `ServerPlayer.setEntityOnShoulder`: the parrot goes into the first free slot and leaves the world.
    pub fn parrot_to_shoulder(&mut self, lp: &mut crate::game::server_side::ServerTurn, mob: u32) {
        let Some(key) = self.mob_key_by_id(lp, mob) else {
            return;
        };
        let Some(parrot) =
            sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
        else {
            return;
        };
        if !parrot.synced.alive()
            || parrot.base.is_removed()
            || parrot.mob.species() != Species::Parrot
        {
            return;
        }
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        // The acting player must be the saved owner (`getOwner`).
        if !sunrise_sim::mobs::tame::owned_by(parrot.mob.extra.owner, self.acting_uuid(lp)) {
            return;
        }
        if self.server_acting_vehicle_id(lp).is_some()
            || !p.ground.on_ground
            || p.fluids.was_touching_water
            || p.in_powder_snow
            || p.flying
        {
            return;
        }
        let extra = lp
            .pl
            .data
            .persistent
            .get_or_insert_with(|| Tag::Compound(Default::default()));
        let Some(slot) = KEYS.into_iter().find(|k| !occupied(extra, k)) else {
            return;
        };
        let tag = self.mob_tree_nbt(lp, key);
        if let Some(Tag::Compound(map)) = lp.pl.data.persistent.as_mut() {
            map.insert(slot.into(), tag);
        }
        let (uuid, now) = (self.acting_uuid(lp), self.level_data.game_time);
        self.common.creatures.shoulder_time.insert(uuid, now);
        self.remove_mob_now(lp, mob, false);
    }

    /// `ServerPlayer.handleShoulderEntities`: the parrots leave the shoulder
    /// of a player who falls, swims, flies, sleeps, is hurt, dying, a
    /// spectator or spinning with a riptide.
    pub(in crate::game::server_side) fn handle_shoulder_entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        for key in KEYS {
            self.play_shoulder_entity_ambient_sound(lp, key);
        }
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        let any = lp
            .pl
            .data
            .persistent
            .as_ref()
            .is_some_and(|e| KEYS.iter().any(|k| occupied(e, k)));
        if any
            && (p.fall_distance > 0.5
                || p.fluids.was_touching_water
                || p.flying
                || p.spectator
                || p.in_powder_snow
                || p.auto_spin_attack_ticks > 0
                || p.health.hurt.hurt_time > 0
                || p.health.dead_or_dying()
                || lp.common.pl.sleeping.is_some())
        {
            self.remove_entities_on_shoulder(lp);
        }
    }

    /// `ServerPlayer.playShoulderEntityAmbientSound`: one tick in 200, from the level's random.
    fn play_shoulder_entity_ambient_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: &str,
    ) {
        let Some(Tag::Compound(tag)) = lp.pl.data.persistent.as_ref().and_then(|e| e.get(key))
        else {
            return;
        };
        let silent = matches!(tag.get_str("Silent"), Some(Tag::Byte(b)) if *b != 0);
        let parrot = matches!(
            tag.get_str("id"),
            Some(Tag::String(id)) if id.to_string_lossy() == "minecraft:parrot"
        );
        if tag.is_empty()
            || silent
            || lp
                .common
                .lv
                .world
                .random
                .get_mut()
                .next_int_bound(200)
                .unwrap_or(1)
                != 0
        {
            return;
        }
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        if !parrot {
            return;
        }
        let area = p.bounds().inflate(Vec3::new(20.0, 20.0, 20.0));
        let at = [p.position.x, p.position.y, p.position.z];
        let alive = !p.health.dead_or_dying();
        let nearby: Vec<_> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, _)| {
                let m = sunrise_sim::mobs::mob_read(
                    &lp.common.lv.bodies.mobs,
                    &lp.common.lv.store,
                    key,
                )?;
                (m.synced.alive() && !m.base.is_removed() && m.mob.bounds(m.base).intersects(area))
                    .then(|| (m.mob.kind.id.as_str(), m.synced.silent()))
            })
            .collect();
        let peaceful = self.common.ui.difficulty == 0;
        let maps = self.server.world_tables.0.as_ref().map_or_else(
            || sunrise_sim::neoforge_mob_maps::NeoForgeMobMaps::vanilla().as_ref(),
            |tables| tables.data_maps.mob_maps.as_ref(),
        );
        if let Some((sound, volume, pitch)) = sunrise_sim::mobs::parrot::shoulder_sound(
            maps,
            lp.common.lv.world.random.get_mut(),
            alive,
            false,
            peaceful,
            &nearby,
        ) {
            let sound = sunrise_sim::mobs::entity_sounds::full_id(sound);
            self.server_play_sound(&sound, at, volume, pitch);
        }
    }

    /// `ServerPlayer.removeEntitiesOnShoulder` (not within a second of the
    /// landing) and `respawnEntityOnShoulder`: the parrots come back at the
    /// player, still owned by them.
    pub fn remove_entities_on_shoulder(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let (uuid, now) = (self.acting_uuid(lp), self.level_data.game_time);
        if self
            .common
            .creatures
            .shoulder_time
            .get(&uuid)
            .is_some_and(|t| t + 20 >= now)
        {
            return;
        }
        let Some(p) = lp.common.pl.player.as_ref().map(|p| p.position) else {
            return;
        };
        let Some(Tag::Compound(map)) = lp.pl.data.persistent.as_mut() else {
            return;
        };
        let tags: Vec<Tag> = KEYS
            .iter()
            .filter_map(|k| map.remove(&(*k).into()))
            .collect();
        let pos = [p.x, p.y + f64::from(0.7_f32), p.z];
        for mut tag in tags {
            let Tag::Compound(c) = &mut tag else {
                continue;
            };
            if c.is_empty() {
                continue;
            }
            c.insert(
                "Pos".into(),
                Tag::List(pos.iter().map(|v| Tag::Double(v.to_bits())).collect()),
            );
            c.insert("Owner".into(), Tag::IntArray(uuid.to_vec()));
            self.load_mob(lp, tag, None);
        }
    }
}

#[cfg(test)]
mod variant_tests {
    use super::*;
    #[test]
    fn shoulder_slots_hold_parrots_by_variant() {
        let parrot = |variant: Option<i32>, id: &str| {
            let mut entries = vec![("id", Tag::String(id.into()))];
            if let Some(v) = variant {
                entries.push(("Variant", Tag::Int(v)));
            }
            Tag::compound(entries)
        };
        let extra = Tag::compound([
            ("ShoulderEntityLeft", parrot(Some(9), "minecraft:parrot")),
            ("ShoulderEntityRight", parrot(None, "minecraft:parrot")),
        ]);
        // Variant.byId clamps; a parrot saved without one is the first.
        assert_eq!(shoulder_variants(Some(&extra)), [Some(4), Some(0)]);
        let other = Tag::compound([("ShoulderEntityRight", parrot(Some(1), "minecraft:cat"))]);
        assert_eq!(shoulder_variants(Some(&other)), [None, None]);
        assert_eq!(shoulder_variants(None), [None, None]);
    }
}
