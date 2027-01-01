//! Proof witness verifying generated vanilla tag enums and annotated tag lists.
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use sunrise_game_data::tags::{BlockTag, DamageTypeTag, EntityTypeTag, GeneratedTag, ItemTag};
use zip::ZipArchive;

fn assert_generated_tag_table<T: GeneratedTag + Eq + std::fmt::Debug>(name: &str) {
    assert!(!T::ALL.is_empty(), "{name}: empty tag table");
    let mut seen = HashSet::with_capacity(T::ALL.len());
    for (idx, &tag) in T::ALL.iter().enumerate() {
        let id = tag.id();
        assert!(
            id.starts_with("minecraft:") && id.len() > "minecraft:".len(),
            "{name}: invalid tag id {id:?}"
        );
        assert!(seen.insert(id), "{name}: duplicate tag id {id:?}");
        assert_eq!(
            T::from_id(id),
            Some(tag),
            "{name}: round-trip failed for {id:?}"
        );
        assert_eq!(tag.index(), idx, "{name}: index mismatch for {id:?}");
    }
}

fn collect_dir_tags(root: &Path, dir: &Path, out: &mut HashSet<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_dir_tags(root, &path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("json")
            && let Ok(rel) = path.strip_prefix(root)
        {
            let stem = rel.with_extension("");
            let normalized = stem.to_string_lossy().replace('\\', "/");
            out.insert(format!("minecraft:{normalized}"));
        }
    }
}

fn collect_annotated_tags(dir: &Path, out: &mut Vec<(PathBuf, usize, String)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().and_then(|n| n.to_str()) != Some("target") {
                collect_annotated_tags(&path, out);
            }
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for (line_idx, line) in text.lines().enumerate() {
            let Some((_, comment)) = line.split_once("//") else {
                continue;
            };
            let trimmed = comment.trim_start();
            let Some(after_tag) = trimmed.strip_prefix("tag:") else {
                continue;
            };
            let rest = after_tag.trim_start();
            if !rest.starts_with("minecraft:") {
                continue;
            }
            let token: String = rest
                .chars()
                .take_while(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '/' | '.' | '-')
                })
                .collect();
            if token.len() > "minecraft:".len() {
                out.push((path.clone(), line_idx + 1, token));
            }
        }
    }
}

fn is_known_vanilla_tag(id: &str) -> bool {
    EntityTypeTag::from_id(id).is_some()
        || DamageTypeTag::from_id(id).is_some()
        || ItemTag::from_id(id).is_some()
        || BlockTag::from_id(id).is_some()
}

#[test]
fn annotated_lists_match_vanilla() {
    assert_generated_tag_table::<EntityTypeTag>("EntityTypeTag");
    assert_generated_tag_table::<DamageTypeTag>("DamageTypeTag");
    assert_generated_tag_table::<ItemTag>("ItemTag");
    assert_generated_tag_table::<BlockTag>("BlockTag");

    assert_eq!(
        DamageTypeTag::from_id("minecraft:bypasses_wolf_armor"),
        Some(DamageTypeTag::BypassesWolfArmor)
    );
    assert_eq!(
        DamageTypeTag::from_id("minecraft:panic_causes"),
        Some(DamageTypeTag::PanicCauses)
    );
    assert_eq!(
        EntityTypeTag::from_id("minecraft:wither_friends"),
        Some(EntityTypeTag::WitherFriends)
    );
    assert_eq!(
        EntityTypeTag::from_id("minecraft:can_wear_horse_armor"),
        Some(EntityTypeTag::CanWearHorseArmor)
    );
    assert_eq!(
        EntityTypeTag::from_id("minecraft:can_equip_saddle"),
        Some(EntityTypeTag::CanEquipSaddle)
    );
    assert_eq!(
        EntityTypeTag::from_id("minecraft:illager"),
        Some(EntityTypeTag::Illager)
    );

    let Some(workspace_root) = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
    else {
        return;
    };

    let mut annotated = Vec::new();
    collect_annotated_tags(&workspace_root.join("crates"), &mut annotated);
    for (path, line, tag_id) in &annotated {
        assert!(
            is_known_vanilla_tag(tag_id),
            "{}:{line}: annotated tag {tag_id:?} is not in generated vanilla tag tables",
            path.display()
        );
    }

    let expected_sets: [(&str, HashSet<String>); 4] = [
        (
            "entity_type",
            EntityTypeTag::ALL
                .iter()
                .map(|t| t.id().to_owned())
                .collect(),
        ),
        (
            "damage_type",
            DamageTypeTag::ALL
                .iter()
                .map(|t| t.id().to_owned())
                .collect(),
        ),
        (
            "item",
            ItemTag::ALL.iter().map(|t| t.id().to_owned()).collect(),
        ),
        (
            "block",
            BlockTag::ALL.iter().map(|t| t.id().to_owned()).collect(),
        ),
    ];

    let jar_path = workspace_root.join(".local/minecraft/26.3/jars/server-game.jar");
    if jar_path.is_file() {
        let file = fs::File::open(&jar_path).expect("open server-game.jar");
        let zip = ZipArchive::new(file).expect("read server-game.jar");
        let names: Vec<String> = zip
            .file_names()
            .map(|name| name.expect("valid zip entry name").into_owned())
            .collect();
        for (registry, sunrise_set) in &expected_sets {
            let prefix = format!("data/minecraft/tags/{registry}/");
            let vanilla_set: HashSet<String> = names
                .iter()
                .filter_map(|name| {
                    let rest = name.strip_prefix(&prefix)?;
                    let stem = rest.strip_suffix(".json")?;
                    Some(format!("minecraft:{stem}"))
                })
                .collect();
            assert_eq!(
                sunrise_set, &vanilla_set,
                "{registry}: generated tag enum diverges from server-game.jar"
            );
        }
    }

    let unpacked_tags = workspace_root.join(".local/minecraft/26.3/data/minecraft/tags");
    if unpacked_tags.is_dir() {
        for (registry, sunrise_set) in &expected_sets {
            let reg_dir = unpacked_tags.join(registry);
            if !reg_dir.is_dir() {
                continue;
            }
            let mut vanilla_set = HashSet::new();
            collect_dir_tags(&reg_dir, &reg_dir, &mut vanilla_set);
            assert_eq!(
                sunrise_set, &vanilla_set,
                "{registry}: generated tag enum diverges from unpacked vanilla tags"
            );
        }
    }
}
