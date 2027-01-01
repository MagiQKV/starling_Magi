//! Server structure blocks: save/load/scan, `<world>/generated/<namespace>/structure/<path>.nbt` cache, and packets.
use crate::game::ServerGame;
use sunrise_core::position::BlockPos;
use sunrise_game_data::text::Text;
use sunrise_level::{
    containers::BlockEntity,
    structure_block::{self, SCAN_CORNER_BLOCKS_RANGE, StructureBlock, StructureMode, UpdateType},
};
use sunrise_protocol::packets::play;
use sunrise_sim::save::root::RelPath;
use {
    sunrise_core::nbt::{Compound, Tag},
    sunrise_world::{
        level::{TemplateSettings, flags},
        worldgen::structure::{BlockInfo, EntityInfo, StructureTemplate, save_nbt},
    },
};

type Pos = (i32, i32, i32);

pub(in crate::game) use sunrise_gameplay::structure_blocks::{
    TemplateEntry, encode_template, load_settings, template_file,
};
pub use sunrise_gameplay::structure_blocks::{create_seed, template_size};

impl ServerGame<'_> {
    fn structure_block_at<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> Option<&'a StructureBlock> {
        match lp.common.lv.world.block_entities.get(&pos)? {
            BlockEntity::StructureBlock(b) => Some(b),
            _ => None,
        }
    }
    fn structure_block_mut<'a>(
        &mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> Option<&'a mut StructureBlock> {
        match lp.common.lv.world.block_entities.get_mut(&pos)? {
            BlockEntity::StructureBlock(b) => Some(b),
            _ => None,
        }
    }

    /// `StructureBlock.setPlacedBy`: the placing player is the author.
    pub(in crate::game) fn structure_block_placed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        let author = self
            .server
            .players
            .actor_name()
            .map_or_else(|| self.common.options.player_name(), str::to_owned);
        if let Some(b) = self.structure_block_mut(lp, pos) {
            b.author = author;
        }
    }

    /// `StructureTemplateManager.get`: the cache (misses included), else the
    /// world's saved structures, else the game's own.
    pub fn template_entry(&mut self, name: &str) -> Option<TemplateEntry> {
        if let Some(cached) = self.server.structure_templates.get(name) {
            return cached.clone();
        }
        let loaded = self.read_template_tag(name).map(|tag| TemplateEntry {
            tag,
            author: "?".to_owned(),
        });
        self.server
            .structure_templates
            .insert(name.to_owned(), loaded.clone());
        loaded
    }

    /// `StructureTemplateManager.save`: the file under the world's
    /// `generated` folder.
    fn write_template(&self, name: &str, tag: &Tag) -> bool {
        // An empty base makes `template_file` return the path relative to the world root.
        let Some(rel) = template_file(std::path::Path::new(""), name)
            .and_then(|file| RelPath::new(file.to_str()?).ok())
        else {
            return false;
        };
        let Some(bytes) = encode_template(tag) else {
            return false;
        };
        self.server
            .session
            .root()
            .is_ok_and(|root| root.write_bytes_atomic(&rel, &bytes).is_ok())
    }

    /// `StructureTemplate.fillFromWorld` for a box at `origin`: every block
    /// but structure voids with its block entity's data, and the entities
    /// (never players) in it.
    fn template_from_world(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        origin: [i32; 3],
        size: [i32; 3],
        include_entities: bool,
        ignore_air: bool,
    ) -> Tag {
        let registry = self.common.pack.assets.registry;
        let void = registry.default_state("minecraft:structure_void");
        let air = ignore_air
            .then(|| registry.default_state("minecraft:air"))
            .flatten();
        let mut blocks = Vec::new();
        for y in 0..size[1] {
            for z in 0..size[2] {
                for x in 0..size[0] {
                    let at = (origin[0] + x, origin[1] + y, origin[2] + z);
                    let state = lp.common.lv.world.block(at.0, at.1, at.2);
                    if Some(state) == void || Some(state) == air {
                        continue;
                    }
                    let nbt = lp.common.lv.world.block_entities.get(&at).map(|entity| {
                        let name = &*self.common.res.facts().get(state).name;
                        let mut tag = self.encode_live_block_entity(
                            lp,
                            at,
                            entity,
                            name,
                            self.common.res.items(),
                        );
                        Self::write_pending_loot(&lp.common.lv.world, at, name, &mut tag);
                        let Tag::Compound(mut c) = tag else {
                            return Compound::new();
                        };
                        // `saveWithId`: the id, not the position.
                        for key in ["x", "y", "z", "keepPacked"] {
                            c.remove(&key.into());
                        }
                        c
                    });
                    blocks.push(BlockInfo {
                        pos: [x, y, z],
                        state,
                        nbt: nbt.map(Box::new),
                    });
                }
            }
        }
        let entities = if include_entities {
            self.template_entities(lp, origin, size)
        } else {
            Vec::new()
        };
        let transforms = self.state_transforms().expect("structure block table");
        save_nbt(
            registry,
            transforms,
            size,
            blocks,
            &entities,
            sunrise_core::version::DATA_VERSION,
        )
    }

    /// `StructureTemplate.fillEntityList`: the entities inside the box, at positions relative to its minimum corner.
    fn template_entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        origin: [i32; 3],
        size: [i32; 3],
    ) -> Vec<EntityInfo> {
        let min = origin.map(f64::from);
        let max = [0, 1, 2].map(|i| min[i] + f64::from(size[i]));
        crate::game::server_side::entity_io::capture_structure_entities(self, lp, min, max)
            .into_iter()
            .map(|row| EntityInfo {
                pos: row.pos,
                block_pos: row.block_pos,
                nbt: row.nbt,
            })
            .collect()
    }

    /// `StructureBlockEntity.saveStructure(boolean)`: the template under the
    /// block's name takes the area, and is written when `to_disk`.
    fn save_structure(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        to_disk: bool,
    ) -> bool {
        let Some(b) = self.structure_block_at(lp, pos).cloned() else {
            return false;
        };
        let Some(name) = b.name.clone() else {
            return false;
        };
        let origin = [pos.0 + b.pos[0], pos.1 + b.pos[1], pos.2 + b.pos[2]];
        self.save_structure_area(
            lp,
            &name,
            origin,
            b.size,
            b.ignore_entities,
            &b.author,
            to_disk,
            false,
        )
    }

    /// The static `StructureBlockEntity.saveStructure`: `getOrCreate`, then
    /// `fillFromWorld`, which leaves a template alone when a side of the area
    /// is empty; `ignore_air` is `ignoreBlocks = [AIR]`.
    #[allow(clippy::too_many_arguments)]
    pub fn save_structure_area(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        name: &str,
        origin: [i32; 3],
        size: [i32; 3],
        ignore_entities: bool,
        author: &str,
        to_disk: bool,
        ignore_air: bool,
    ) -> bool {
        let existing = self.template_entry(name);
        let tag = if size.iter().all(|s| *s >= 1) {
            self.template_from_world(lp, origin, size, !ignore_entities, ignore_air)
        } else {
            existing.map_or_else(
                || {
                    let transforms = self.state_transforms().expect("structure block table");
                    save_nbt(
                        self.common.pack.assets.registry,
                        transforms,
                        [0; 3],
                        Vec::new(),
                        &[],
                        sunrise_core::version::DATA_VERSION,
                    )
                },
                |e| e.tag,
            )
        };
        let saved = !to_disk || self.write_template(name, &tag);
        self.server.structure_templates.insert(
            name.to_owned(),
            Some(TemplateEntry {
                tag,
                author: author.to_owned(),
            }),
        );
        saved
    }

    /// `StructureBlockEntity.loadStructureInfo(template)`.
    fn load_structure_info(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        entry: &TemplateEntry,
    ) {
        let size = template_size(&entry.tag);
        if let Some(b) = self.structure_block_mut(lp, pos) {
            b.author = entry.author.clone();
            b.size = size;
        }
    }

    /// `StructureBlockEntity.placeStructure(level, template)`.
    fn place_structure(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        entry: &TemplateEntry,
    ) {
        self.load_structure_info(lp, pos, entry);
        let Some(b) = self.structure_block_at(lp, pos).cloned() else {
            return;
        };
        let at = BlockPos::new(pos.0 + b.pos[0], pos.1 + b.pos[1], pos.2 + b.pos[2]);
        let mut settings = load_settings(b.mirror, b.rotation, b.integrity, b.seed, b.strict);
        settings.ignore_entities = b.ignore_entities;
        self.place_template_entry(lp, entry, at, settings, b.mirror, b.rotation);
    }

    /// `StructureTemplate.placeInWorld` of a template at `at`: the entities
    /// it brings are spawned and the block entities it loaded sent to the
    /// clients. Returns whether it placed.
    pub fn place_template_entry(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entry: &TemplateEntry,
        at: BlockPos,
        settings: TemplateSettings,
        mirror: sunrise_world::worldgen::structure::Mirror,
        rotation: sunrise_world::worldgen::structure::Rotation,
    ) -> bool {
        let (Some(transforms), registry) =
            (self.state_transforms(), self.common.pack.assets.registry)
        else {
            return false;
        };
        let template = StructureTemplate::from_nbt(&entry.tag, registry, transforms);
        self.place_template_object(lp, &template, at, settings, mirror, rotation)
    }

    /// [`place_template_entry`](Self::place_template_entry) for a template
    /// already read, whichever way it was read: the level's own placement, the
    /// entities it brings spawned, and the block entities it loaded sent to the
    /// clients. Returns whether it placed.
    pub fn place_template_object(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        template: &StructureTemplate,
        at: BlockPos,
        settings: TemplateSettings,
        mirror: sunrise_world::worldgen::structure::Mirror,
        rotation: sunrise_world::worldgen::structure::Rotation,
    ) -> bool {
        let placed = self.with_level(lp, |behaviours, level, ticks| {
            behaviours.place_template(level, ticks, template, at, settings)
        });
        let _ = self.server_process_level_events(lp);
        let Some((placed, entities)) = placed else {
            return false;
        };
        for entity in entities {
            self.spawn_entity_from_nbt(lp, Tag::Compound(entity));
        }
        // The block entities the template loaded reach the clients.
        let area = template.bounding_box([at.x, at.y, at.z], rotation, settings.pivot, mirror);
        let keys: Vec<Pos> = lp
            .common
            .lv
            .world
            .block_entities
            .keys()
            .copied()
            .filter(|k| area.is_inside([k.0, k.1, k.2]))
            .collect();
        for key in keys {
            self.mark_block_entity_updated(lp, key);
        }
        placed
    }

    /// `StructureBlockEntity.placeStructureIfSameSize`.
    fn place_structure_if_same_size(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> bool {
        let Some(b) = self.structure_block_at(lp, pos) else {
            return false;
        };
        let (mode, name, size) = (b.mode, b.name.clone(), b.size);
        let Some(name) = name.filter(|_| mode == StructureMode::Load) else {
            return false;
        };
        let Some(entry) = self.template_entry(&name) else {
            return false;
        };
        if template_size(&entry.tag) == size {
            self.place_structure(lp, pos, &entry);
            true
        } else {
            self.load_structure_info(lp, pos, &entry);
            false
        }
    }

    /// `StructureBlockEntity.isStructureLoadable`.
    fn structure_loadable(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> bool {
        let Some(b) = self.structure_block_at(lp, pos) else {
            return false;
        };
        let (mode, name) = (b.mode, b.name.clone());
        mode == StructureMode::Load && name.is_some_and(|name| self.template_entry(&name).is_some())
    }

    /// `StructureBlockEntity.detectSize`: the box the corner blocks of this
    /// structure's name enclose.
    fn detect_structure_size(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) -> bool {
        let Some(b) = self.structure_block_at(lp, pos) else {
            return false;
        };
        if b.mode != StructureMode::Save {
            return false;
        }
        let name = b.name.clone();
        let range = SCAN_CORNER_BLOCKS_RANGE;
        let corners: Vec<[i32; 3]> = (&lp.common.lv.world.block_entities)
            .into_iter()
            .filter(|((x, _, z), _)| (x - pos.0).abs() <= range && (z - pos.2).abs() <= range)
            .filter_map(|(k, e)| match e {
                BlockEntity::StructureBlock(c)
                    if c.mode == StructureMode::Corner && c.name == name =>
                {
                    Some([k.0, k.1, k.2])
                }
                _ => None,
            })
            .collect();
        let at = [pos.0, pos.1, pos.2];
        let Some((min, max)) = StructureBlock::enclosing_box(&corners, at) else {
            return false;
        };
        let Some((offset, size)) = StructureBlock::detected(min, max, at) else {
            return false;
        };
        if let Some(b) = self.structure_block_mut(lp, pos) {
            b.pos = offset;
            b.size = size;
        }
        true
    }

    /// `StructureBlockEntity.setMode`: the entity's and the block state's.
    fn set_structure_mode(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        mode: StructureMode,
    ) {
        if let Some(b) = self.structure_block_mut(lp, pos) {
            b.mode = mode;
        }
        self.set_mode_property(lp, pos, "minecraft:structure_block", mode.serialized_name());
    }

    /// The `mode` of the block state at `pos` (if it is `block`), set with
    /// `UPDATE_CLIENTS` and the block entity kept.
    pub(in crate::game) fn set_mode_property(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
        block: &str,
        mode: &str,
    ) {
        let registry = self.common.pack.assets.registry;
        let current = registry.state(lp.common.lv.world.block(pos.0, pos.1, pos.2));
        let Some(current) = current.filter(|s| s.name == block) else {
            return;
        };
        let mut wanted = current.clone();
        wanted.properties.insert("mode".into(), mode.to_owned());
        if wanted == *current {
            return;
        }
        if let Ok(id) = registry.resolve(&wanted) {
            // The block entity stays through the state change.
            let entity = lp.common.lv.world.block_entities.take(&pos);
            let at = BlockPos::new(pos.0, pos.1, pos.2);
            self.with_level(lp, |b, level, ticks| {
                b.set_block(level, ticks, at, id, flags::UPDATE_CLIENTS)
            });
            if let Some((lease, entity)) = entity {
                lp.common.lv.world.block_entities.put(lease, entity);
            }
            let _ = self.server_process_level_events(lp);
        }
    }

    /// `StructureBlock.trigger`.
    fn trigger_structure_block(&mut self, lp: &mut crate::game::server_side::ServerTurn, pos: Pos) {
        let Some(mode) = self.structure_block_at(lp, pos).map(|b| b.mode) else {
            return;
        };
        match mode {
            StructureMode::Save => {
                self.save_structure(lp, pos, false);
            }
            StructureMode::Load => {
                if let Some(name) = self
                    .structure_block_at(lp, pos)
                    .and_then(|b| b.name.clone())
                    && let Some(entry) = self.template_entry(&name)
                {
                    self.place_structure(lp, pos, &entry);
                }
            }
            // `unloadStructure`: the manager forgets it, the next use reads the file.
            StructureMode::Corner => {
                if let Some(name) = self
                    .structure_block_at(lp, pos)
                    .and_then(|b| b.name.clone())
                {
                    self.server.structure_templates.remove(&name);
                }
            }
            StructureMode::Data => {}
        }
    }

    /// `StructureBlock.neighborChanged` (the level's neighbour hook): a rising
    /// signal triggers the block once.
    pub(in crate::game::server_side) fn structure_block_neighbor_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: Pos,
    ) {
        if self.structure_block_at(lp, pos).is_none() {
            return;
        }
        let at = BlockPos::new(pos.0, pos.1, pos.2);
        let signal = self.with_level(lp, |b, level, ticks| {
            b.has_neighbor_signal(level, ticks, at)
        });
        let powered = self.structure_block_at(lp, pos).is_some_and(|b| b.powered);
        if signal && !powered {
            if let Some(b) = self.structure_block_mut(lp, pos) {
                b.powered = true;
            }
            self.trigger_structure_block(lp, pos);
        } else if !signal
            && powered
            && let Some(b) = self.structure_block_mut(lp, pos)
        {
            b.powered = false;
        }
    }

    /// `ServerGamePacketListenerImpl.handleSetStructureBlock` for a guest:
    /// only a creative player with game master commands edits the block.
    pub(in crate::game::server_side) fn lan_set_structure_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        p: play::SetStructureBlock,
    ) {
        let Some(g) = self.command_guest_read(lp, conn) else {
            return;
        };
        let allowed = g.mode.abilities.instabuild && g.mode.permission >= 2;
        self.as_player_messaged(lp, conn, |game, lp| {
            if allowed {
                game.apply_set_structure_block(lp, &p);
            }
        });
    }

    /// What `handleSetStructureBlock` does once the player may edit blocks.
    fn apply_set_structure_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: &play::SetStructureBlock,
    ) {
        let pos = (p.pos[0], p.pos[1], p.pos[2]);
        if self.structure_block_at(lp, pos).is_none() {
            return;
        }
        let (Some(mode), Some(mirror), Some(rotation), Some(update)) = (
            StructureMode::from_ordinal(p.mode),
            structure_block::mirror_from_ordinal(p.mirror),
            structure_block::rotation_from_ordinal(p.rotation),
            UpdateType::from_ordinal(p.update_type),
        ) else {
            return;
        };
        self.set_structure_mode(lp, pos, mode);
        if let Some(b) = self.structure_block_mut(lp, pos) {
            b.set_structure_name(&p.name);
            b.pos = p.offset;
            b.size = p.size;
            b.mirror = mirror;
            b.rotation = rotation;
            b.metadata = p.data.clone();
            b.ignore_entities = p.ignore_entities;
            b.strict = p.strict;
            b.show_air = p.show_air;
            b.show_bounding_box = p.show_bounding_box;
            b.integrity = p.integrity;
            b.seed = p.seed;
        }
        let message = |key: &str, name: &str| Text::translate(key, &[Text::literal(name)]);
        match self
            .structure_block_at(lp, pos)
            .and_then(|b| b.name.clone())
        {
            Some(name) => match update {
                UpdateType::SaveArea => {
                    let saved = self
                        .structure_block_at(lp, pos)
                        .is_some_and(|b| b.mode == StructureMode::Save)
                        && self.save_structure(lp, pos, true);
                    let key = if saved {
                        "structure_block.save_success"
                    } else {
                        "structure_block.save_failure"
                    };
                    self.server_system_message(lp, message(key, &name));
                }
                UpdateType::LoadArea => {
                    let key = if !self.structure_loadable(lp, pos) {
                        "structure_block.load_not_found"
                    } else if self.place_structure_if_same_size(lp, pos) {
                        "structure_block.load_success"
                    } else {
                        "structure_block.load_prepare"
                    };
                    self.server_system_message(lp, message(key, &name));
                }
                UpdateType::ScanArea => {
                    if self.detect_structure_size(lp, pos) {
                        self.server_system_message(
                            lp,
                            message("structure_block.size_success", &name),
                        );
                    } else {
                        self.server_system_message(
                            lp,
                            Text::translate("structure_block.size_failure", &[]),
                        );
                    }
                }
                UpdateType::UpdateData => {}
            },
            None => {
                self.server_system_message(
                    lp,
                    message("structure_block.invalid_structure_name", &p.name),
                );
            }
        }
        // `setChanged` and `sendBlockUpdated`: the clients get the new data.
        self.mark_block_entity_updated(lp, pos);
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_hooks::block_entity_save_additional::BlockEntitySaveAdditionalGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::{
        prepare_entity_ticking_neighborhood, with_game, with_game_at,
    };
    use sunrise_core::position::ChunkPos;
    use sunrise_core::prepared_test_support::{SERVER_INPUTS, WORLDGEN_INPUTS};
    use sunrise_gameplay_common::game::commands_common::{entity_key_of, entity_uuid_of};
    use sunrise_level::random_source;
    use sunrise_sim::save::insecure_uuid;
    use sunrise_world::worldgen::structure::{Mirror, Rotation};

    #[test]
    #[ignore = "daily"]
    fn captured_sections_assign_placement_uuids_in_section_order() {
        const EXPECTED: [&str; 18] = [
            "-1,0,0", "-1,0,-1", "-1,1,0", "-1,1,-1", "-1,-1,0", "-1,-1,-1", "0,0,0", "0,0,-1",
            "0,1,0", "0,1,-1", "0,-1,0", "0,-1,-1", "1,0,0", "1,0,-1", "1,1,0", "1,1,-1", "1,-1,0",
            "1,-1,-1",
        ];
        let labels = |tag: &str| Tag::List(vec![Tag::String(tag.into())]);
        with_game(|game| {
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(4, 4));
                for x in ([-1, 0, 1]).into_iter().rev() {
                    for z in [-1, 1, 0] {
                        for y in [-1, 0] {
                            let tag = format!(r#"{{Tags:["{x},{z},{y}"]}}"#);
                            let position = [x * 16 + 4, y * 4 + 2, z * 16 + 4].map(f64::from);
                            assert!(
                                game.summon_with_nbt(lp, "minecraft:armor_stand", position, &tag)
                                    .unwrap()
                                    .is_some()
                            );
                        }
                    }
                }

                assert!(game.save_structure_area(
                    lp,
                    "test:sections",
                    [-16, -4, -16],
                    [48, 8, 48],
                    false,
                    "",
                    false,
                    true,
                ));
                let entry = game.template_entry("test:sections").unwrap();
                let Some(Tag::List(entities)) = entry.tag.get("entities") else {
                    panic!("captured template entities are missing");
                };
                let actual: Vec<_> = entities
                    .iter()
                    .map(|entity| entity.get("nbt").unwrap().get("Tags").unwrap())
                    .collect();
                assert_eq!(actual, EXPECTED.map(labels).each_ref());
                game.install_live_features();
                let (uuids, replay) = random_source::record_seeds(|| {
                    EXPECTED.map(|_| {
                        // ArmorStand::new draws no seed; the load path draws the constructor identity.
                        insecure_uuid(&mut random_source::entity())
                    })
                });
                let before = game.server.next_entity;
                let at = BlockPos::new(48, -4, 48);
                let settings = TemplateSettings {
                    mirror: Mirror::None,
                    rotation: Rotation::None,
                    pivot: [0; 3],
                    ignore_entities: false,
                    known_shape: true,
                    integrity: 1.0,
                    seed: 0,
                    flags: flags::UPDATE_CLIENTS,
                };
                let placed = random_source::replay_seeds(replay.clone(), || {
                    game.place_template_entry(
                        lp,
                        &entry,
                        at,
                        settings,
                        Mirror::None,
                        Rotation::None,
                    )
                });
                assert!(placed);
                assert!(replay.complete());
                assert_eq!(game.server.next_entity - before, EXPECTED.len() as u32);
                for (offset, (label, uuid)) in EXPECTED.into_iter().zip(uuids).enumerate() {
                    let id = before + offset as u32 + 1;
                    assert_eq!(
                        entity_key_of(&lp.common.lv.store, id)
                            .and_then(|key| lp.common.lv.store.raw(key))
                            .and_then(|raw| raw.get("Tags")),
                        Some(&labels(label))
                    );
                    assert_eq!(
                        entity_uuid_of(&lp.common.lv.store, id),
                        Some(uuid),
                        "{label}"
                    );
                }
            });
        });
    }

    /// A structure block saves under `generated/<ns>/structure/`, where the template reader looks.
    #[test]
    #[ignore = "daily"]
    fn a_saved_template_is_placed_from_the_worlds_structure_folder() {
        let root = crate::prepared_test_root::prepared_root(&[SERVER_INPUTS, WORLDGEN_INPUTS]);
        with_game_at(root, |game| {
            let scratch = tempfile::tempdir().unwrap();
            game.server.session.install_fixture_root(scratch.path());
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                let registry = game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                lp.common.lv.world.set(2, 2, 2, stone).unwrap();
                assert!(game.save_structure_area(
                    lp,
                    "test:saved",
                    [2, 2, 2],
                    [1, 1, 1],
                    true,
                    "",
                    true,
                    false,
                ));
                let file = scratch.path().join("generated/test/structure/saved.nbt");
                assert!(file.is_file(), "{}", file.display());
                game.server.structure_templates.clear();
                let entry = game.template_entry("test:saved").unwrap();
                game.install_live_features();
                let (mirror, rotation) = (Mirror::None, Rotation::None);
                let settings = load_settings(mirror, rotation, 1.0, 0, false);
                let at = BlockPos::new(5, 2, 2);
                let placed = game.place_template_entry(lp, &entry, at, settings, mirror, rotation);
                assert!(placed);
                assert_eq!(lp.common.lv.world.block(5, 2, 2), stone);
            });
        });
    }

    /// Reopening a current-version Sunrise world migrates `generated/<ns>/structures/*.nbt` while keeping canonical collisions.
    #[test]
    #[ignore = "daily"]
    fn a_sunrise_worlds_legacy_structures_folder_migrates_on_open() {
        let root = crate::prepared_test_root::prepared_root(&[SERVER_INPUTS, WORLDGEN_INPUTS]);
        with_game_at(root, |game| {
            let scratch = tempfile::tempdir().unwrap();
            let world = scratch.path();
            game.server.session.install_fixture_root(world);
            game.with_turn(|game, lp| {
                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                sunrise_sim::save::Level::default()
                    .write(world, game.res.items())
                    .unwrap();
                let registry = game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let dirt = registry.default_state("minecraft:dirt").unwrap();
                lp.common.lv.world.set(2, 2, 2, stone).unwrap();
                assert!(game.save_structure_area(
                    lp,
                    "test:legacy",
                    [2, 2, 2],
                    [1, 1, 1],
                    true,
                    "",
                    true,
                    false,
                ));
                let canonical_legacy = world.join("generated/test/structure/legacy.nbt");
                let plural_legacy = world.join("generated/test/structures/legacy.nbt");
                std::fs::create_dir_all(plural_legacy.parent().unwrap()).unwrap();
                std::fs::rename(&canonical_legacy, &plural_legacy).unwrap();
                assert!(game.save_structure_area(
                    lp,
                    "test:shared",
                    [2, 2, 2],
                    [1, 1, 1],
                    true,
                    "",
                    true,
                    false,
                ));
                let canonical_shared = world.join("generated/test/structure/shared.nbt");
                let plural_shared = world.join("generated/test/structures/shared.nbt");
                std::fs::copy(&canonical_shared, &plural_shared).unwrap();
                lp.common.lv.world.set(2, 2, 2, dirt).unwrap();
                assert!(game.save_structure_area(
                    lp,
                    "test:shared",
                    [2, 2, 2],
                    [1, 1, 1],
                    true,
                    "",
                    true,
                    false,
                ));

                sunrise_sim::save::migrate_sunrise_generated_structures(world).unwrap();
                assert!(!plural_legacy.exists());
                assert!(canonical_legacy.is_file());
                assert!(plural_shared.is_file());
                game.server.structure_templates.clear();
                game.install_live_features();
                let settings = load_settings(Mirror::None, Rotation::None, 1.0, 0, false);
                let legacy_entry = game.template_entry("test:legacy").unwrap();
                assert!(game.place_template_entry(
                    lp,
                    &legacy_entry,
                    BlockPos::new(5, 2, 2),
                    settings,
                    Mirror::None,
                    Rotation::None,
                ));
                assert_eq!(lp.common.lv.world.block(5, 2, 2), stone);
                let shared_entry = game.template_entry("test:shared").unwrap();
                assert!(game.place_template_entry(
                    lp,
                    &shared_entry,
                    BlockPos::new(6, 2, 2),
                    settings,
                    Mirror::None,
                    Rotation::None,
                ));
                assert_eq!(lp.common.lv.world.block(6, 2, 2), dirt);
            });
        });
    }
}
