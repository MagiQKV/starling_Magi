//! An entity's saved data, tags and name for native server mods, through an
//! `EntityRef` (docs/modding/src/concepts/parts/entity-parts-and-mob-goals.md, #7387): what
//! `/data` and `/tag` read and change, its custom name, its type's category
//! and whether it is in its level. They return `None` (or `false`) for a
//! stale handle or on a client, which the server sends no saved data or tags;
//! only the name reads there.
use super::commands::{Target, body_by_id, body_by_id_mut, entity_key_of};
use mod_api::{EntityRef, EntityTags, MobCategory};
use sunrise_core::nbt::{Compound, JavaString, Tag};
use sunrise_game_data::{
    scoreboard::{component_tag, json_to_tag},
    text::Text,
};
use sunrise_sim::entity_nbt::flag;
use sunrise_sim::store::classes_generated::EntityC;
use sunrise_sim::store::occupant::ServerOccupant;
use sunrise_sim::store::synced::types::SlotComponent;

impl crate::game::ServerGame<'_> {
    /// The entity's data as `/data get entity` shows it
    /// (`Entity.saveWithoutId`): its compound without `id`. An entity with no
    /// UUID yet gets the one it will be saved with. API 386.
    pub fn entity_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<Compound> {
        if !self.common.is_logical_server() {
            return None;
        }
        let t = self.native_entity_target(lp, entity)?;
        match self.command_target_nbt(lp, t)? {
            Tag::Compound(mut c) => {
                c.remove(&"id".into());
                Some(c)
            }
            _ => None,
        }
    }
    /// Merges `nbt` into the entity's data and loads the entity from it, as `/data merge
    /// entity` does (`EntityDataAccessor.setData`): true when it changed. False for a player
    /// (vanilla refuses them too), a kind Sunrise cannot reload yet (end crystals, the dragon
    /// and its parts, cushions, ominous item spawners, area effect clouds, fishing hooks, leash
    /// knots and general entity rows), data nested too deep, or data that changes nothing. An
    /// arrow, spectral arrow or trident reloads as `AbstractArrow.readAdditionalSaveData` reads
    /// it (`life`, `inGround`, `pickup`, ...); other projectiles take only their position,
    /// motion, rotation and flags. API 386.
    pub(in crate::game) fn entity_merge_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        nbt: Compound,
    ) -> bool {
        if !self.common.is_logical_server() {
            return false;
        }
        let Some(t) = self.native_entity_target(lp, entity) else {
            return false;
        };
        let Some(old) = self.entity_nbt(lp, entity).map(Tag::Compound) else {
            return false;
        };
        let nbt = Tag::Compound(nbt);
        if sunrise_game_data::nbt_path::too_deep(&nbt, 0) {
            return false;
        }
        let merged = sunrise_sim::data_cmd::merged(&old, &nbt);
        merged != old && self.apply_entity_nbt(lp, t, merged).is_ok()
    }
    /// Borrow the entity's scoreboard tags (`Entity.entityTags()`) without the
    /// lossy conversion used by `/tag <entity> list`.
    pub(in crate::game) fn entity_tags<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<EntityTags<'a>> {
        if !self.common.is_logical_server() {
            return None;
        }
        let t = self.native_entity_target(lp, entity)?;
        self.live_tag_set(lp, t).map(EntityTags::from_set)
    }
    /// Adds tag `tag` (`Entity.addTag`): false when it has it already, holds
    /// 1024, its kind can't store tags yet, or the handle is stale. API 386.
    pub(in crate::game) fn entity_add_tag(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        tag: &str,
    ) -> bool {
        if !self.common.is_logical_server() {
            return false;
        }
        let Some(t) = self.native_entity_target(lp, entity) else {
            return false;
        };
        self.with_live_tags(lp, t, |live| live.add(JavaString::from(tag)))
            .unwrap_or(false)
    }
    /// Removes tag `tag` (`Entity.removeTag`): false when it didn't have it.
    /// API 386.
    pub(in crate::game) fn entity_remove_tag(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        tag: &str,
    ) -> bool {
        if !self.common.is_logical_server() {
            return false;
        }
        let Some(t) = self.native_entity_target(lp, entity) else {
            return false;
        };
        self.with_live_tags(lp, t, |live| live.remove(&JavaString::from(tag)))
            .unwrap_or(false)
    }
    fn write_entity_synced_name(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        write: impl FnOnce(&mut sunrise_sim::store::synced::write::ViewMut<'_, ServerOccupant, EntityC>),
    ) {
        let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
            return;
        };
        self.ensure_host_store_scope(lp);
        let pin = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
            .expect("installed level lifetime is open");
        let lv = &mut lp.common.lv;
        let mut edit = lv
            .store
            .edit_server(self.server.levels.0.directory_mut(), pin);
        let at = ServerOccupant::Entity(key);
        if let Some(mut synced) = edit.synced(at)
            && let Some(mut view) = synced.view::<EntityC>()
        {
            write(&mut view);
        }
        crate::game::server_side::creatures_server::borrowed_tick::drain_effect_latches(
            &mut edit,
            &mut lv.bodies,
            at,
        );
        edit.commit();
    }
    /// Names the entity (`Entity.setCustomName`), or takes its name away
    /// with `None`: its name, its saved `CustomName` and, for a mob or an
    /// armor stand, what the players tracking it are sent. False for a
    /// player, a kind whose name Sunrise keeps nowhere yet (projectiles, the
    /// dragon and crystals, primed TNT, falling blocks, experience orbs,
    /// ominous item spawners), a stale handle or on a client.
    pub(in crate::game) fn entity_set_custom_name(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        name: Option<Text>,
    ) -> bool {
        let Some(id) = self.name_holder(lp, entity) else {
            return false;
        };
        let saved = name.as_ref().map(|n| json_to_tag(&n.component()));
        let synced_name = name
            .as_ref()
            .map(|n| SlotComponent(component_tag(&n.component())));
        self.write_entity_synced_name(lp, id, |view| {
            let _ = view.set(EntityC::DATA_CUSTOM_NAME, synced_name);
        });
        let lv = &mut lp.common.lv;
        if let Some(a) = body_by_id_mut(&lv.store, &mut lv.bodies.armor_stands, id) {
            a.custom_name = name;
        } else if let Some(f) = body_by_id_mut(&lv.store, &mut lv.bodies.item_frames, id) {
            f.custom_name = saved.clone();
        } else if let Some(row) = body_by_id_mut(&lv.store, &mut lv.bodies.general, id) {
            // A general row's name is saved from the row, and synced as entry 2.
            row.custom_name = name;
            return true;
        }
        self.put_saved(lp, id, "CustomName", saved);
        true
    }
    /// Whether the entity's name shows over it at any distance
    /// (`Entity.isCustomNameVisible`); false for the kinds that keep no name.
    pub(in crate::game) fn entity_custom_name_visible(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        let t = self.native_entity_target(lp, entity)?;
        let Some(id) = named_id(t) else {
            return Some(false);
        };
        Some(match t {
            Target::Mob(_) => entity_key_of(&lp.common.lv.store, id)
                .and_then(|key| sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key))
                .is_some_and(|synced| synced.name_visible()),
            Target::Stand(_) => {
                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.armor_stands, id)
                    .is_some_and(|a| a.name_visible)
            }
            Target::General(_) => body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.general, id)
                .is_some_and(|row| row.custom_name_visible),
            Target::Bolt(_) => entity_key_of(&lp.common.lv.store, id)
                .and_then(|key| lp.common.lv.store.base(key))
                .is_some_and(|base| base.synced().custom_name_visible()),
            _ => self
                .common
                .persist_raw(&lp.common, id)
                .is_some_and(|r| flag(r, "CustomNameVisible")),
        })
    }
    /// Shows the entity's name at any distance, or only when looked at
    /// (`Entity.setCustomNameVisible`): saved, and sent to the players
    /// tracking a mob or an armor stand. False where `set_custom_name` is.
    pub(in crate::game) fn entity_set_custom_name_visible(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        visible: bool,
    ) -> bool {
        let Some(id) = self.name_holder(lp, entity) else {
            return false;
        };
        self.write_entity_synced_name(lp, id, |view| {
            let _ = view.set(EntityC::DATA_CUSTOM_NAME_VISIBLE, visible);
        });
        let lv = &mut lp.common.lv;
        if let Some(a) = body_by_id_mut(&lv.store, &mut lv.bodies.armor_stands, id) {
            a.name_visible = visible;
        } else if let Some(row) = body_by_id_mut(&lv.store, &mut lv.bodies.general, id) {
            row.custom_name_visible = visible;
            return true;
        }
        // `Entity.saveWithoutId` writes the flag only when set.
        let flag = visible.then_some(Tag::Byte(1));
        self.put_saved(lp, id, "CustomNameVisible", flag);
        true
    }
    /// The category of the entity's type (`EntityType.getCategory`): a mob's
    /// from its type, `Monster` for the dragon, `Misc` for every other kind.
    pub(in crate::game) fn entity_classification(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<MobCategory> {
        Some(match self.native_entity_target(lp, entity)? {
            Target::Mob(id) => mob_category(
                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.mobs, id)?.category(),
            ),
            Target::Dragon(_) => MobCategory::Monster,
            _ => MobCategory::Misc,
        })
    }
    /// `EntityType.getCategory()` of a registered type with no entity: a mob type's declared
    /// category (the mob table holds vanilla's and the mods' mob types), `Monster` for the
    /// dragon, `Misc` for every other registered type.
    pub(in crate::game) fn entity_type_category(
        &self,
        key: mod_api::EntityTypeKey,
    ) -> Option<MobCategory> {
        let name = mod_api::__private::entity_type_key_id(key)?;
        Some(match &*name {
            "minecraft:ender_dragon" => MobCategory::Monster,
            name => self
                .common
                .res
                .mob_types()
                .get(name)
                .map_or(MobCategory::Misc, |kind| mob_category(&kind.category)),
        })
    }
    /// Whether the entity is in its level: from when `entity_join_level` let
    /// it in (false while that hook runs for it and before) until it
    /// leaves or a mod removes it. Players, and the kinds that hook doesn't
    /// tell (displays, markers, interactions, evoker fangs, area effect
    /// clouds, ominous item spawners), are in it while the handle names them.
    /// False for a stale handle or on a client.
    pub(in crate::game) fn entity_added_to_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> bool {
        match self.native_entity_target(lp, entity) {
            None => false,
            Some(
                Target::Player
                | Target::Guest(_)
                | Target::Other(_)
                | Target::Fangs(_)
                | Target::Cloud(_)
                | Target::Bolt(_)
                | Target::Spawner(_),
            ) => true,
            Some(_) => lp
                .common
                .lv
                .persist
                .live
                .binary_search_by_key(&entity.id().get(), |l| l.0)
                .is_ok(),
        }
    }
    /// The id of the entity a custom-name write changes, or None for a kind
    /// that keeps no name, a stale handle or on a client.
    fn name_holder(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<u32> {
        if !self.common.is_logical_server() {
            return None;
        }
        named_id(self.native_entity_target(lp, entity)?)
    }
    /// Sets (or with `None` removes) `key` in entity `id`'s saved compound.
    pub fn put_saved(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        key: &str,
        value: Option<Tag>,
    ) {
        let Some(entity_key) = sunrise_gameplay_common::game::resident_memory::resolve_entity_key(
            &lp.common.lv.store,
            id,
        ) else {
            return;
        };
        let _ = self
            .edit_server(lp)
            .mutate_raw(entity_key, |slot| match value {
                Some(v) => {
                    let raw = slot.get_or_insert_with(|| Tag::Compound(Compound::new()));
                    if let Tag::Compound(c) = raw {
                        c.insert(key.into(), v);
                    }
                }
                None => {
                    if let Some(Tag::Compound(c)) = slot {
                        c.remove(&key.into());
                    }
                }
            });
    }
}

/// A mob's `Entity.getCustomName`: the styled name its synced slot holds.
pub(in crate::game) fn mob_custom_name(
    synced: sunrise_sim::mobs::MobSyncedRef<'_>,
) -> Option<Text> {
    synced
        .custom_name()
        .and_then(sunrise_sim::entity_nbt::decode_custom_name_text)
}

/// The id of an entity whose custom name the game keeps and saves
/// (`target_name` reads it): the struct's own for mobs, armor stands,
/// item frames and general rows, the saved compound's for the rest.
fn named_id(t: Target) -> Option<u32> {
    match t {
        Target::Mob(id)
        | Target::Stand(id)
        | Target::Frame(id)
        | Target::Item(id)
        | Target::Painting(id)
        | Target::Boat(id)
        | Target::Cart(id)
        | Target::Other(id)
        | Target::Fangs(id)
        | Target::Cloud(id)
        | Target::Bolt(id)
        | Target::General(id) => Some(id),
        _ => None,
    }
}

/// A mob type's `MobCategory` from its table name (`monster`); an unknown name is `Misc`.
fn mob_category(name: &str) -> MobCategory {
    match name {
        "monster" => MobCategory::Monster,
        "creature" => MobCategory::Creature,
        "ambient" => MobCategory::Ambient,
        "axolotls" => MobCategory::Axolotls,
        "underground_water_creature" => MobCategory::UndergroundWaterCreature,
        "water_creature" => MobCategory::WaterCreature,
        "water_ambient" => MobCategory::WaterAmbient,
        _ => MobCategory::Misc,
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
