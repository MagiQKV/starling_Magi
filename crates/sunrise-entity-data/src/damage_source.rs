//! A resolved damage source: its registry row and the entities it names, over the caller's own operand.
use crate::damage::{DamageKind, NamedDamage};
use std::fmt;
use sunrise_core::geometry::Vec3;
use sunrise_game_data::tags::{DamageTypeTag, TagGeneration};
use sunrise_world::rows::DamageTypeRow;

/// `A` is the caller's entity operand (`()` where only the type matters); it never changes the row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamageSourceRef<A = ()> {
    pub row: DamageTypeRow,
    pub direct: Option<A>,
    pub causing: Option<A>,
    pub at: Option<Vec3>,
}

/// The damage type id vanilla's `DamageSources` constructors pick from which entities are present.
pub fn damage_type_id(kind: DamageKind, has_direct: bool, has_causing: bool) -> &'static str {
    use DamageKind as K;
    match kind {
        K::Named(named) => named.name,
        K::PlayerAttack => "minecraft:player_attack",
        K::MaceSmash => "minecraft:mace_smash",
        K::Spear => "minecraft:spear",
        K::MobAttack => "minecraft:mob_attack",
        K::MobAttackNoAggro => "minecraft:mob_attack_no_aggro",
        K::Arrow => "minecraft:arrow",
        K::Thrown => "minecraft:thrown",
        K::Fireball if has_causing => "minecraft:fireball",
        K::Fireball => "minecraft:unattributed_fireball",
        K::Explosion if has_direct && has_causing => "minecraft:player_explosion",
        K::Explosion => "minecraft:explosion",
        K::Fall => "minecraft:fall",
        K::FlyIntoWall => "minecraft:fly_into_wall",
        K::FallingBlock => "minecraft:falling_block",
        K::FallingStalactite => "minecraft:falling_stalactite",
        K::OnFire => "minecraft:on_fire",
        K::InFire => "minecraft:in_fire",
        K::Campfire => "minecraft:campfire",
        K::Lava => "minecraft:lava",
        K::Drown => "minecraft:drown",
        K::DryOut => "minecraft:dry_out",
        K::Magic => "minecraft:magic",
        K::IndirectMagic => "minecraft:indirect_magic",
        K::Sting => "minecraft:sting",
        K::Cactus => "minecraft:cactus",
        K::SweetBerryBush => "minecraft:sweet_berry_bush",
        K::Generic => "minecraft:generic",
        K::InWall => "minecraft:in_wall",
        K::Thorns => "minecraft:thorns",
        K::SonicBoom => "minecraft:sonic_boom",
        K::Freeze => "minecraft:freeze",
        K::OutOfWorld => "minecraft:out_of_world",
        K::Cramming => "minecraft:cramming",
        K::FallingAnvil => "minecraft:falling_anvil",
        K::Fireworks => "minecraft:fireworks",
        K::GenericKill => "minecraft:generic_kill",
        K::LightningBolt => "minecraft:lightning_bolt",
        K::OutsideBorder => "minecraft:outside_border",
        K::Spit => "minecraft:spit",
        K::Stalagmite => "minecraft:stalagmite",
        K::Starve => "minecraft:starve",
        K::HotFloor => "minecraft:hot_floor",
        K::SulfurCubeHot => "minecraft:sulfur_cube_hot",
        K::WindCharge => "minecraft:wind_charge",
        K::Wither => "minecraft:wither",
        K::WitherSkull => "minecraft:wither_skull",
    }
}

impl DamageKind {
    /// Every kind whose type a `DamageSources` constructor picks; a `Named` kind carries its own id.
    pub const BUILT_IN: [DamageKind; 44] = {
        use DamageKind as K;
        [
            K::PlayerAttack,
            K::MaceSmash,
            K::Spear,
            K::MobAttack,
            K::MobAttackNoAggro,
            K::Arrow,
            K::Thrown,
            K::Fireball,
            K::Explosion,
            K::Fall,
            K::FlyIntoWall,
            K::FallingBlock,
            K::FallingStalactite,
            K::OnFire,
            K::InFire,
            K::Campfire,
            K::Lava,
            K::Drown,
            K::DryOut,
            K::Magic,
            K::IndirectMagic,
            K::Sting,
            K::Cactus,
            K::SweetBerryBush,
            K::Generic,
            K::InWall,
            K::Thorns,
            K::SonicBoom,
            K::Freeze,
            K::OutOfWorld,
            K::Cramming,
            K::FallingAnvil,
            K::Fireworks,
            K::GenericKill,
            K::LightningBolt,
            K::OutsideBorder,
            K::Spit,
            K::Stalagmite,
            K::Starve,
            K::HotFloor,
            K::SulfurCubeHot,
            K::WindCharge,
            K::Wither,
            K::WitherSkull,
        ]
    };

    /// The sources `new DamageSources(registries)` caches, in its order: the only types it looks up eagerly.
    pub const EAGER: [DamageKind; 25] = {
        use DamageKind as K;
        [
            K::InFire,
            K::Campfire,
            K::LightningBolt,
            K::OnFire,
            K::Lava,
            K::HotFloor,
            K::InWall,
            K::Cramming,
            K::Drown,
            K::Starve,
            K::Cactus,
            K::Fall,
            K::Named(NamedDamage::new("minecraft:ender_pearl")),
            K::FlyIntoWall,
            K::OutOfWorld,
            K::Generic,
            K::Magic,
            K::Wither,
            K::Named(NamedDamage::new("minecraft:dragon_breath")),
            K::DryOut,
            K::SweetBerryBush,
            K::Freeze,
            K::Stalagmite,
            K::OutsideBorder,
            K::GenericKill,
        ]
    };

    /// Every type a built-in kind can pick, then the eager types no kind picks, each once.
    pub fn built_in_type_ids() -> Vec<&'static str> {
        let mut ids = Vec::new();
        for kind in Self::BUILT_IN.into_iter().chain(Self::EAGER) {
            for (direct, causing) in [(false, false), (true, false), (false, true), (true, true)] {
                let id = damage_type_id(kind, direct, causing);
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        ids
    }

    /// Refuses a generation lacking a type `new DamageSources` looks up eagerly; the rest resolve on demand.
    pub fn require_rows(tags: &TagGeneration) -> Result<(), MissingDamageTypes> {
        let missing: Vec<&'static str> = Self::EAGER
            .into_iter()
            .map(|kind| damage_type_id(kind, false, false))
            .filter(|id| tags.damage_row_of(id).is_none())
            .collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(MissingDamageTypes(missing))
        }
    }
}

/// The damage types a bound registry lacks (vanilla's `Registry.getOrThrow` throws on the first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingDamageTypes(pub Vec<&'static str>);

impl fmt::Display for MissingDamageTypes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the damage type registry lacks built-in types: {}",
            self.0.join(", ")
        )
    }
}

impl std::error::Error for MissingDamageTypes {}

impl<A> DamageSourceRef<A> {
    /// Whether the source's damage type is in `tag` under the level's bound generation.
    pub fn is(&self, tag: DamageTypeTag, tags: &TagGeneration) -> bool {
        tags.damage_has(tag, self.row)
    }

    /// Projects the operands into the caller's own entity type; the row and position stay.
    pub fn map<B>(self, mut f: impl FnMut(A) -> B) -> DamageSourceRef<B> {
        DamageSourceRef {
            row: self.row,
            direct: self.direct.map(&mut f),
            causing: self.causing.map(&mut f),
            at: self.at,
        }
    }
}

/// The level's damage sources (vanilla `level.damageSources()`), over its bound tag generation.
#[derive(Clone, Copy, Debug)]
pub struct DamageSources<'g> {
    tags: &'g TagGeneration,
}

impl<'g> DamageSources<'g> {
    /// The level's sources over `tags` (`Level`'s `new DamageSources`), refused unless every eager type has its row.
    pub fn bind(tags: &'g TagGeneration) -> Result<Self, MissingDamageTypes> {
        DamageKind::require_rows(tags)?;
        Ok(Self { tags })
    }

    pub fn tags(&self) -> &'g TagGeneration {
        self.tags
    }
}

impl DamageSources<'_> {
    /// Builds a source the way vanilla's constructors do: the type follows which entities are present, and a lazily looked-up type the registry lacks is refused (`getOrThrow`).
    pub fn resolve<A>(
        &self,
        kind: DamageKind,
        direct: Option<A>,
        causing: Option<A>,
        at: Option<Vec3>,
    ) -> Result<DamageSourceRef<A>, MissingDamageTypes> {
        let id = damage_type_id(kind, direct.is_some(), causing.is_some());
        let row = self
            .tags
            .damage_row_of(id)
            .ok_or_else(|| MissingDamageTypes(vec![id]))?;
        Ok(DamageSourceRef {
            row,
            direct,
            causing,
            at,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::identifier::Identifier;
    use sunrise_game_data::tags::{RegistrySource, TagSources};
    use sunrise_world::rows::RowRegistry;

    /// Every built-in id once, `explosion` and `player_explosion` first, then `extra`.
    fn types(extra: &[&'static str]) -> Vec<&'static str> {
        let mut ids = vec!["minecraft:explosion", "minecraft:player_explosion"];
        for id in DamageKind::built_in_type_ids() {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids.extend_from_slice(extra);
        ids
    }

    fn generation(ids: &[&str], explosions: &[&str]) -> TagGeneration {
        let id = |text: &&str| Identifier::parse(text).unwrap();
        let tags = TagSources {
            damage_type: RegistrySource {
                ids: ids.iter().map(id).collect(),
                tags: vec![(
                    Identifier::parse("minecraft:is_explosion").unwrap(),
                    explosions.iter().map(id).collect(),
                )],
            },
            ..TagSources::default()
        };
        let rows = ids.iter().enumerate();
        TagGeneration::bind_with_rows(
            rows.map(|(row, id)| (RowRegistry::DAMAGE_TYPE, *id, row as u32)),
            &tags,
        )
    }

    #[test]
    fn resolve_picks_the_row_from_presence_and_tags_follow_the_generation() {
        let ids = types(&[]);
        let blasts = generation(&ids, &["minecraft:explosion", "minecraft:player_explosion"]);
        let sources = DamageSources::bind(&blasts).unwrap();
        let kind = DamageKind::Explosion;
        let lit = sources.resolve(kind, Some(1_u8), Some(2), None).unwrap();
        let redstone = sources.resolve(kind, Some(1_u8), None, None).unwrap();
        assert_eq!(lit.row, DamageTypeRow(1));
        assert_eq!(redstone.row, DamageTypeRow(0));
        assert!(lit.is(DamageTypeTag::IsExplosion, &blasts));
        let reloaded = generation(&ids, &[]);
        assert!(!lit.is(DamageTypeTag::IsExplosion, &reloaded));
        let mapped = lit.map(|n| u32::from(n) * 10);
        assert_eq!((mapped.direct, mapped.causing), (Some(10), Some(20)));
    }

    #[test]
    fn a_registry_without_a_lazily_looked_up_type_binds_and_refuses_only_that_lookup() {
        let lazy = [
            "minecraft:spit",
            "minecraft:sulfur_cube_hot",
            "minecraft:wind_charge",
            "minecraft:arrow",
            "minecraft:unattributed_fireball",
        ];
        let ids = types(&["test:shock"]);
        let without = ids
            .iter()
            .copied()
            .filter(|id| !lazy.contains(id))
            .collect::<Vec<_>>();
        let bound = generation(&without, &[]);
        let sources = DamageSources::bind(&bound).unwrap();
        let spit = sources.resolve(DamageKind::Spit, Some(1_u8), Some(2), None);
        assert_eq!(spit.unwrap_err().0, ["minecraft:spit"]);
        let unowned = sources.resolve(DamageKind::Fireball, Some(1_u8), None, None);
        assert_eq!(unowned.unwrap_err().0, ["minecraft:unattributed_fireball"]);
        assert!(
            sources
                .resolve(DamageKind::Fireball, Some(1_u8), Some(2), None)
                .is_ok()
        );
    }

    #[test]
    fn a_registry_without_an_eager_type_is_refused_with_each_missing_id() {
        let ids = types(&["test:shock"]);
        let eager = ["minecraft:generic", "minecraft:ender_pearl"];
        let without = ids
            .iter()
            .copied()
            .filter(|id| !eager.contains(id))
            .collect::<Vec<_>>();
        let refused = DamageSources::bind(&generation(&without, &[])).unwrap_err();
        assert_eq!(refused.0, ["minecraft:ender_pearl", "minecraft:generic"]);
        assert_eq!(
            refused.to_string(),
            "the damage type registry lacks built-in types: minecraft:ender_pearl, minecraft:generic"
        );
    }
}
