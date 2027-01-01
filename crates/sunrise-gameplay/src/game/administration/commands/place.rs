//! `/place template` (PlaceCommand): a saved structure template placed with
//! rotation, mirroring and integrity.
use super::{Arg, Context, R, err};
use crate::game::structure_blocks::{load_settings, template_size};
use std::sync::OnceLock;
use sunrise_core::position::BlockPos;
use sunrise_game_data::text::Text;
use {
    sunrise_core::{
        nbt,
        nbt::{Limits, Tag},
    },
    sunrise_world::{
        compression::Compression,
        worldgen::structure::{Mirror, Rotation, StateTransforms, StructureTemplate},
    },
};

pub(in crate::game) fn num(n: impl std::fmt::Display) -> Text {
    Text::literal(n.to_string())
}

/// Decodes a template NBT from the world's saved file first, else the selected data-pack view.
pub fn read_template_data(
    saved: &std::path::Path,
    resource: Option<sunrise_assets::resource_source::Resource>,
) -> Option<Tag> {
    let saved = std::iter::once_with(|| std::fs::read(saved).ok());
    let resources = std::iter::once_with(|| resource.and_then(|resource| resource.read().ok()));
    for bytes in saved.chain(resources).flatten() {
        let Ok(raw) = Compression::Gzip.decode(&bytes, 1 << 28) else {
            continue;
        };
        if let Ok((mut named, _)) = nbt::read_named(&raw, Limits::templates())
            && StructureTemplate::upgrade_nbt(&mut named.tag).is_ok()
        {
            return Some(named.tag);
        }
    }
    None
}

/// Resolves `data/<ns>/structure/<path>.nbt` from the selected, filtered `DataPacks` view.
pub fn template_resource(
    data: &sunrise_level::datapack::DataPacks,
    ns: &str,
    path: &str,
) -> Option<sunrise_assets::resource_source::Resource> {
    let id = sunrise_core::identifier::Identifier::from_parts(ns, &format!("structure/{path}.nbt"))
        .ok()?;
    data.stack(&id).pop().map(|(_, resource)| resource)
}

impl crate::game::ServerGame<'_> {
    pub fn state_transforms(&self) -> Option<&'static StateTransforms> {
        static TRANSFORMS: OnceLock<Option<StateTransforms>> = OnceLock::new();
        TRANSFORMS
            .get_or_init(|| {
                let json = std::fs::read_to_string(
                    self.common
                        .options
                        .resources
                        .join("worldgen/blocks/structure-blocks.json"),
                )
                .ok()?;
                StateTransforms::from_json(&json, self.common.pack.assets.registry.len()).ok()
            })
            .as_ref()
    }
    /// `BlockPosArgument.getLoadedBlockPos(pos)`, or the source's block.
    pub(in crate::game::server_side) fn place_pos(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        ctx: &Context,
        name: &str,
    ) -> R<[i32; 3]> {
        if ctx.get(name).is_some() {
            return self.block_pos_arg(lp, ctx, name);
        }
        Ok(self.source_position(lp).map(|v| v.floor() as i32))
    }
    /// `PlaceCommand.placeFeature`, `placeJigsaw` and `placeStructure`.
    pub(in crate::game::server_side) fn cmd_place_generated(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        ctx: &Context,
    ) -> R<i32> {
        match id {
            "place.feature" => {
                let raw = match ctx.get("feature") {
                    Some(Arg::Resource(s) | Arg::Str(s)) => s.clone(),
                    _ => return Ok(0),
                };
                let pos = self.place_pos(lp, ctx, "pos")?;
                let (cx, cz) = (pos[0] >> 4, pos[2] >> 4);
                self.place_check_loaded(lp, [cx - 1, cz - 1], [cx + 1, cz + 1])?;
                // ResourceOrHolderArgument: an inline feature value goes
                // through the same codec and `Feature.place`; a value that
                // does not decode keeps the plain failure.
                if raw.starts_with('{') {
                    let (tag, _) = sunrise_core::nbt::parse_snbt(&raw)
                        .map_err(|_| err("command.failed", &[]))?;
                    let json = sunrise_game_data::scoreboard::tag_to_json(&tag).to_string();
                    let at = sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
                    let placed = self
                        .with_level(lp, |b, level, ticks| {
                            b.place_inline_feature(level, ticks, &json, at)
                        })
                        .ok_or_else(|| err("command.failed", &[]))?;
                    self.server_process_level_events(lp)
                        .map_err(|_| err("command.failed", &[]))?;
                    if !placed {
                        return Err(err("commands.place.feature.failed", &[]));
                    }
                    self.feedback(
                        lp,
                        Text::translate(
                            "commands.place.feature.success.inline",
                            &[num(pos[0]), num(pos[1]), num(pos[2])],
                        ),
                    );
                    return Ok(1);
                }
                let name = if raw.contains(':') {
                    raw
                } else {
                    format!("minecraft:{raw}")
                };
                let at = sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
                let placed = self
                    .with_level(lp, |b, level, ticks| {
                        b.place_feature(level, ticks, &name, at)
                    })
                    .ok_or_else(|| err("command.failed", &[]))?;
                self.server_process_level_events(lp)
                    .map_err(|_| err("command.failed", &[]))?;
                if !placed {
                    return Err(err("commands.place.feature.failed", &[]));
                }
                self.feedback(
                    lp,
                    Text::translate(
                        "commands.place.feature.success",
                        &[Text::literal(name), num(pos[0]), num(pos[1]), num(pos[2])],
                    ),
                );
                Ok(1)
            }
            "place.jigsaw" => {
                let Some(Arg::Resource(pool)) = ctx.get("pool").cloned() else {
                    return Ok(0);
                };
                if !self
                    .common
                    .ui
                    .registries
                    .ids("minecraft:worldgen/template_pool")
                    .contains(&pool)
                {
                    return Err(err("commands.place.jigsaw.invalid", &[&pool]));
                }
                let target = match ctx.get("target") {
                    Some(Arg::Resource(s) | Arg::Str(s)) => s.clone(),
                    _ => return Ok(0),
                };
                let max_depth = match ctx.get("max_depth") {
                    Some(Arg::Int(n)) => *n,
                    _ => return Ok(0),
                };
                let pos = self.place_pos(lp, ctx, "position")?;
                self.place_check_loaded(
                    lp,
                    [pos[0] >> 4, pos[2] >> 4],
                    [pos[0] >> 4, pos[2] >> 4],
                )?;
                let terrain = lp
                    .common
                    .lv
                    .end
                    .locator()
                    .ok_or_else(|| err("command.failed", &[]))?;
                let query = sunrise_world::worldgen::generator::JigsawQuery {
                    pool: &pool,
                    target: &target,
                    max_depth,
                    position: pos,
                };
                let (placed, entities) = self.with_level(lp, |b, level, ticks| {
                    b.place_jigsaw(level, ticks, pos, false, || terrain.jigsaw_pieces(&query))
                });
                for entity in entities {
                    self.spawn_entity_from_nbt(lp, Tag::Compound(entity));
                }
                self.server_process_level_events(lp)
                    .map_err(|_| err("command.failed", &[]))?;
                if !placed {
                    return Err(err("commands.place.jigsaw.failed", &[]));
                }
                self.feedback(
                    lp,
                    Text::translate(
                        "commands.place.jigsaw.success",
                        &[num(pos[0]), num(pos[1]), num(pos[2])],
                    ),
                );
                Ok(1)
            }
            _ => {
                let Some(Arg::Resource(structure)) = ctx.get("structure").cloned() else {
                    return Ok(0);
                };
                if !self
                    .common
                    .ui
                    .registries
                    .ids("minecraft:worldgen/structure")
                    .contains(&structure)
                {
                    return Err(err("commands.place.structure.invalid", &[&structure]));
                }
                let pos = self.place_pos(lp, ctx, "pos")?;
                // PlaceCommand.placeStructure: Structure.generate for the
                // position's chunk with its `biome -> true` predicate, then
                // placeInChunk for every chunk of the start's box.
                let terrain = lp
                    .common
                    .lv
                    .end
                    .locator()
                    .ok_or_else(|| err("command.failed", &[]))?;
                let start = terrain
                    .structure_start(&structure, pos[0] >> 4, pos[2] >> 4)
                    .ok_or_else(|| err("commands.place.structure.failed", &[]))?;
                let (min, max) = (start.bounding_box.min, start.bounding_box.max);
                self.place_check_loaded(
                    lp,
                    [min[0] >> 4, min[2] >> 4],
                    [max[0] >> 4, max[2] >> 4],
                )?;
                let (placed, entities) = self.with_level(lp, |b, level, ticks| {
                    b.place_structure(level, ticks, &start)
                });
                for entity in entities {
                    self.spawn_entity_from_nbt(lp, Tag::Compound(entity));
                }
                if !placed {
                    return Err(err("commands.place.structure.failed", &[]));
                }
                self.feedback(
                    lp,
                    Text::translate(
                        "commands.place.structure.success",
                        &[
                            Text::literal(structure),
                            num(pos[0]),
                            num(pos[1]),
                            num(pos[2]),
                        ],
                    ),
                );
                Ok(1)
            }
        }
    }
    pub(in crate::game::server_side) fn cmd_place(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let Some(Arg::Resource(id)) = ctx.get("template").cloned() else {
            return Ok(0);
        };
        let pos = self.place_pos(lp, ctx, "pos")?;
        let rotation = match ctx.get("rotation") {
            Some(Arg::Str(r)) => Rotation::from_name(r).unwrap_or(Rotation::None),
            _ => Rotation::None,
        };
        let mirror = match ctx.get("mirror") {
            Some(Arg::Str(m)) => match m.as_str() {
                "left_right" => Mirror::LeftRight,
                "front_back" => Mirror::FrontBack,
                _ => Mirror::None,
            },
            _ => Mirror::None,
        };
        let integrity = match ctx.get("integrity") {
            Some(Arg::Float(f)) => *f,
            _ => 1.0,
        };
        let seed = match ctx.get("seed") {
            Some(Arg::Int(s)) => *s,
            _ => 0,
        };
        let strict = ctx.has("strict");
        let entry = self
            .template_entry(&id)
            .ok_or_else(|| err("commands.place.template.invalid", &[&id]))?;
        let size = template_size(&entry.tag);
        let end = [pos[0] + size[0], pos[2] + size[2]];
        self.place_check_loaded(lp, [pos[0] >> 4, pos[2] >> 4], [end[0] >> 4, end[1] >> 4])?;
        // `placeInWorld(level, pos, pos, settings, createRandom(seed), flags)`.
        let settings = load_settings(mirror, rotation, integrity, i64::from(seed), strict);
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        if !self.place_template_entry(lp, &entry, at, settings, mirror, rotation) {
            return Err(err("commands.place.template.failed", &[]));
        }
        self.feedback(
            lp,
            Text::translate(
                "commands.place.template.success",
                &[Text::literal(id), num(pos[0]), num(pos[1]), num(pos[2])],
            ),
        );
        Ok(1)
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use sunrise_assets::resource_source::{Resource, ResourceSource};
    use sunrise_level::{
        datapack::{DataPack, DataPacks},
        pack_meta::filter_of,
    };

    fn template_bytes(marker: &str) -> Vec<u8> {
        let named = nbt::NamedTag {
            name: "".into(),
            tag: Tag::compound([("marker", Tag::String(marker.into()))]),
        };
        Compression::Gzip
            .encode(&nbt::write_named(&named, Limits::templates()).unwrap())
            .unwrap()
    }

    fn pack(id: &str, files: &[(&str, &str)]) -> DataPack {
        let files = files
            .iter()
            .map(|(name, marker)| ((*name).to_owned(), Resource::bytes(template_bytes(marker))))
            .collect::<BTreeMap<_, _>>();
        DataPack::from_source(id.to_owned(), ResourceSource::indexed(files))
    }

    /// Empty pack carrying a single `pack.mcmeta` `filter.block` rule above lower templates.
    fn blocker(namespace: &str, path: &str) -> DataPack {
        let meta = serde_json::json!({
            "filter": {"block": [{"namespace": namespace, "path": path}]}
        });
        DataPack::from_source("file/blocker".to_owned(), ResourceSource::default())
            .with_filter(filter_of(&meta))
    }

    fn marker(data: &DataPacks, ns: &str, path: &str) -> Option<Tag> {
        let saved = std::path::Path::new("sunrise-template-tests/missing.nbt");
        read_template_data(saved, template_resource(data, ns, path))?
            .get("marker")
            .cloned()
    }

    #[test]
    fn a_filter_hides_a_lower_packs_template() {
        let low = pack("file/low", &[("data/example/structure/hut.nbt", "low")]);
        let data = DataPacks::new(&[&low, &blocker("^example$", "^structure/hut[.]nbt$")]);
        assert_eq!(template_resource(&data, "example", "hut"), None);
    }

    #[test]
    fn a_filter_hides_the_builtin_vanilla_template_too() {
        let vanilla = pack(
            "vanilla",
            &[("data/minecraft/structure/igloo/bottom.nbt", "vanilla")],
        );
        let data = DataPacks::new(&[
            &vanilla,
            &blocker("^minecraft$", "^structure/igloo/bottom[.]nbt$"),
        ]);
        assert_eq!(template_resource(&data, "minecraft", "igloo/bottom"), None);
    }

    #[test]
    fn an_unfiltered_template_resolves_from_the_selected_view() {
        let low = pack("file/low", &[("data/example/structure/hut.nbt", "low")]);
        let data = DataPacks::new(&[&low]);
        assert_eq!(
            marker(&data, "example", "hut"),
            Some(Tag::String("low".into()))
        );
    }

    #[test]
    fn a_disabled_layer_provides_no_template() {
        // A world with `vanilla` disabled selects no `minecraft` layer at all.
        assert_eq!(
            template_resource(&DataPacks::new(&[]), "minecraft", "igloo/bottom"),
            None
        );
    }

    #[test]
    fn a_saved_template_wins_over_the_selected_view() {
        let low = pack("file/low", &[("data/example/structure/hut.nbt", "packed")]);
        let data = DataPacks::new(&[&low]);
        let root =
            std::env::temp_dir().join(format!("sunrise-template-saved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let saved = root.join("generated/example/structure/hut.nbt");
        std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
        std::fs::write(&saved, template_bytes("saved")).unwrap();
        let tag = read_template_data(&saved, template_resource(&data, "example", "hut")).unwrap();
        assert_eq!(tag.get("marker"), Some(&Tag::String("saved".into())));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `TemplateSource.readStructure`: a template older than the game goes through the fixers.
    #[test]
    fn an_older_template_is_upgraded_as_it_is_read() {
        let block = |id: &str| {
            let nbt = Tag::compound([("id", Tag::String(id.into()))]);
            Tag::compound([("state", Tag::Int(0)), ("nbt", nbt)])
        };
        let named = nbt::NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(4884)),
                ("blocks", Tag::List(vec![block("minecraft:bed")])),
            ]),
        };
        let raw = nbt::write_named(&named, Limits::templates()).unwrap();
        let bytes = Compression::Gzip.encode(&raw).unwrap();
        let saved = std::path::Path::new("sunrise-template-tests/missing.nbt");
        let tag = read_template_data(saved, Some(Resource::bytes(bytes))).unwrap();
        // 4885 drops a bed's block entity data from the template's block.
        let plain = Tag::compound([("state", Tag::Int(0))]);
        assert_eq!(tag.get("blocks"), Some(&Tag::List(vec![plain])));
    }

    /// Unavailable legacy tables fail a legacy source without panicking so the next source is tried.
    #[test]
    #[ignore = "daily"]
    fn missing_legacy_tables_falls_back_to_next_template_source() {
        const CHILD: &str = "SUNRISE_TEMPLATE_PLACE_MISSING_TABLES_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "game::server_side::commands::place::tests::missing_legacy_tables_falls_back_to_next_template_source",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let report = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                out.status.success()
                    && report
                        .lines()
                        .any(|line| line.starts_with("test result: ok. 1 passed;")),
                "missing-tables fallback child failed:\n{report}"
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        sunrise_world::datafix::set_resources(dir.path());
        let legacy = nbt::NamedTag {
            name: "".into(),
            tag: Tag::compound([(
                "blocks",
                Tag::List(vec![Tag::compound([
                    ("state", Tag::Int(0)),
                    ("nbt", Tag::compound([("id", Tag::String("Chest".into()))])),
                ])]),
            )]),
        };
        let legacy_raw = nbt::write_named(&legacy, Limits::templates()).unwrap();
        let legacy_gz = Compression::Gzip.encode(&legacy_raw).unwrap();
        let current = nbt::NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(sunrise_core::version::DATA_VERSION)),
                ("marker", Tag::String("pack".into())),
            ]),
        };
        let current_raw = nbt::write_named(&current, Limits::templates()).unwrap();
        let current_gz = Compression::Gzip.encode(&current_raw).unwrap();
        let saved = dir.path().join("legacy.nbt");
        std::fs::write(&saved, &legacy_gz).unwrap();
        let tag = read_template_data(&saved, Some(Resource::bytes(current_gz))).unwrap();
        assert_eq!(tag.get("marker"), Some(&Tag::String("pack".into())));
        assert_eq!(read_template_data(&saved, None), None);
    }
}
