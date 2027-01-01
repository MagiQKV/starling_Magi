//! PR-4: `DamageSourceRef<A>` over two operand types, the two-entity type rule, and reads through a published generation.
use crate::damage::DamageKind;
use crate::damage_source::{DamageSourceRef, DamageSources, MissingDamageTypes, damage_type_id};
use mod_api::EntityTypeKey;
use sunrise_core::geometry::Vec3;
use sunrise_game_data::tags::{DamageTypeTag, EntityTypeTag, TagGeneration};
use sunrise_world::rows::DamageTypeRow;

pub fn type_only(row: DamageTypeRow) -> DamageSourceRef {
    DamageSourceRef {
        row,
        direct: None,
        causing: None,
        at: None,
    }
}

pub fn with_entities(
    row: DamageTypeRow,
    direct: u64,
    causing: u64,
    at: Vec3,
) -> DamageSourceRef<u64> {
    DamageSourceRef {
        row,
        direct: Some(direct),
        causing: Some(causing),
        at: Some(at),
    }
}

/// The id a source resolves to from which operands it carries.
pub fn id_of<A>(kind: DamageKind, source: &DamageSourceRef<A>) -> &'static str {
    damage_type_id(kind, source.direct.is_some(), source.causing.is_some())
}

/// The level's sources over the generation the server load or the client tag sync published.
pub fn level_sources(published: &TagGeneration) -> Result<DamageSources<'_>, MissingDamageTypes> {
    DamageSources::bind(published)
}

/// `MobWorld::entity_has`: the key goes through the generation's own rows, so a registry order never shifts it.
pub fn entity_has(published: &TagGeneration, tag: EntityTypeTag, key: EntityTypeKey) -> bool {
    published
        .entity_row(key)
        .is_some_and(|row| published.entity_has(tag, row))
}

/// A hit's damage tag answer, resolved and read through one published generation.
pub fn hit_is<A>(
    published: &TagGeneration,
    kind: DamageKind,
    direct: Option<A>,
    causing: Option<A>,
    tag: DamageTypeTag,
) -> Result<bool, MissingDamageTypes> {
    let source = level_sources(published)?.resolve(kind, direct, causing, None)?;
    Ok(source.is(tag, published))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::identifier::Identifier;
    use sunrise_game_data::tags::{RegistrySource, TagSources};
    use sunrise_world::rows::RowRegistry;

    fn required() -> Vec<&'static str> {
        DamageKind::built_in_type_ids()
    }

    /// A generation bound over `order`, as a server syncs its damage type registry: rows are network ids.
    fn synced(order: &[&str]) -> TagGeneration {
        let id = |text: &&str| Identifier::parse(text).unwrap();
        let tags = TagSources {
            damage_type: RegistrySource {
                ids: order.iter().map(id).collect(),
                tags: vec![(
                    Identifier::parse("minecraft:is_explosion").unwrap(),
                    vec![id(&"minecraft:player_explosion")],
                )],
            },
            ..TagSources::default()
        };
        let rows = order.iter().enumerate();
        TagGeneration::bind_with_rows(
            rows.map(|(row, id)| (RowRegistry::DAMAGE_TYPE, *id, row as u32)),
            &tags,
        )
    }

    #[test]
    fn a_reordered_remote_registry_moves_rows_and_keeps_answers() {
        let order = required();
        let reversed = order.iter().rev().copied().collect::<Vec<_>>();
        let (first, second) = (synced(&order), synced(&reversed));
        let row = |generation: &TagGeneration| {
            let sources = level_sources(generation).unwrap();
            sources
                .resolve(DamageKind::Explosion, Some(1_u64), Some(2), None)
                .unwrap()
                .row
        };
        assert_ne!(row(&first), row(&second));
        for generation in [&first, &second] {
            let lit = hit_is(
                generation,
                DamageKind::Explosion,
                Some(1_u64),
                Some(2),
                DamageTypeTag::IsExplosion,
            );
            let redstone = hit_is(
                generation,
                DamageKind::Explosion,
                Some(1_u64),
                None,
                DamageTypeTag::IsExplosion,
            );
            assert_eq!((lit, redstone), (Ok(true), Ok(false)));
        }
    }

    #[test]
    fn a_generation_missing_an_eager_type_is_never_read() {
        let partial: Vec<_> = required()
            .into_iter()
            .filter(|id| *id != "minecraft:in_fire")
            .collect();
        let partial = synced(&partial);
        assert_eq!(
            level_sources(&partial).unwrap_err().0,
            ["minecraft:in_fire"]
        );
    }

    #[test]
    fn explosion_needs_both_entities_for_player_explosion() {
        let k = DamageKind::Explosion;
        assert_eq!(damage_type_id(k, true, true), "minecraft:player_explosion");
        assert_eq!(damage_type_id(k, true, false), "minecraft:explosion");
        assert_eq!(damage_type_id(k, false, true), "minecraft:explosion");
        assert_eq!(damage_type_id(k, false, false), "minecraft:explosion");
    }

    #[test]
    fn fireball_is_unattributed_without_an_owner() {
        let k = DamageKind::Fireball;
        assert_eq!(damage_type_id(k, true, true), "minecraft:fireball");
        assert_eq!(
            damage_type_id(k, true, false),
            "minecraft:unattributed_fireball"
        );
        assert_eq!(
            damage_type_id(k, false, false),
            "minecraft:unattributed_fireball"
        );
    }

    #[test]
    fn operand_type_does_not_change_the_id() {
        let unit = type_only(DamageTypeRow(3));
        let both = with_entities(DamageTypeRow(3), 1, 2, Vec3::ZERO);
        assert_eq!(id_of(DamageKind::Explosion, &unit), "minecraft:explosion");
        assert_eq!(
            id_of(DamageKind::Explosion, &both),
            "minecraft:player_explosion"
        );
    }
}
