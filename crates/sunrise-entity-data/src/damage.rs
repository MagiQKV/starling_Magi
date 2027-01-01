//! The damage data a hit carries: its type and tags, and who caused it.
//!
//! Vanilla keeps these next to the hurt code (`DamageSource`, `DamageType`); Sunrise keeps
//! them here, below both the damage rules and the mob simulation, so neither names the
//! other for them.

use crate::damage_source::damage_type_id;
use sunrise_game_data::tags::{DamageTypeTag, TagGeneration};
use sunrise_game_data::who::Who;

/// A registered damage type's name; its tags are the level's bound generation's, never carried here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamedDamage {
    pub name: &'static str,
}
impl NamedDamage {
    pub const fn new(name: &'static str) -> Self {
        Self { name }
    }

    /// The registered damage type `name`, or None when the registry has no such type; its name is interned.
    pub fn registered(catalog: &sunrise_world::damage_source::Catalog, name: &str) -> Option<Self> {
        use std::sync::Mutex;
        use sunrise_core::fast_hash::FxHashSet;
        // LOOKUP
        static NAMES: Mutex<Option<FxHashSet<&'static str>>> = Mutex::new(None);
        catalog.id(name)?;
        let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
        // LOOKUP
        let names = names.get_or_insert_with(FxHashSet::default);
        let name = match names.get(name) {
            Some(&found) => found,
            None => {
                let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
                names.insert(leaked);
                leaked
            }
        };
        Some(Self::new(name))
    }

    /// Contact keys already own the names for the installation's lifetime.
    pub fn from_contact_key(
        catalog: &sunrise_world::damage_source::Catalog,
        key: mod_api::DamageTypeKey,
    ) -> Option<Self> {
        let name = mod_api::__private::parts_installation::damage_type_name(key)?;
        catalog.id(name)?;
        Some(Self::new(name))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DamageKind {
    /// An exact registry type and its tags, vanilla or modded.
    Named(NamedDamage),
    PlayerAttack,
    /// `mace_smash`: a mace hit after a fall (the player attack tags too).
    MaceSmash,
    /// `spear`: a stab of a spear (the player attack tags too).
    Spear,
    MobAttack,
    /// `mob_attack_no_aggro`: a goat's ram, the one type in `#no_anger`.
    MobAttackNoAggro,
    Arrow,
    Thrown,
    Fireball,
    Explosion,
    Fall,
    /// `fly_into_wall`: gliding into a horizontal collision.
    FlyIntoWall,
    FallingBlock,
    FallingStalactite,
    OnFire,
    InFire,
    /// `campfire`: standing in a lit campfire (`CampfireBlock.entityInside`).
    Campfire,
    Lava,
    Drown,
    /// `dry_out`: an axolotl out of water for too long.
    DryOut,
    Magic,
    /// `indirect_magic`: a thrown potion's hit (`DamageSources.indirectMagic`),
    /// which, unlike `magic`, knocks back.
    IndirectMagic,
    Sting,
    Cactus,
    /// `sweet_berry_bush`.
    SweetBerryBush,
    Generic,
    InWall,
    Thorns,
    SonicBoom,
    /// `freeze`: a fully frozen mob in powder snow.
    Freeze,
    /// `fell_out_of_world`: below the world's floor.
    OutOfWorld,
    /// `cramming`: crushed by the mobs around it.
    Cramming,
    /// `falling_anvil`: an anvil landing on it (it damages a helmet).
    FallingAnvil,
    /// `fireworks`: a firework rocket's burst (an explosion for Blast Protection).
    Fireworks,
    /// `generic_kill`: a kill that bypasses invulnerability.
    GenericKill,
    /// `lightning_bolt`.
    LightningBolt,
    /// `outside_border`: past the world border.
    OutsideBorder,
    /// `spit`: a llama's spit.
    Spit,
    /// `stalagmite`: a fall onto a stalagmite (a fall for Feather Falling).
    Stalagmite,
    /// `starve`: no food left.
    Starve,
    /// `hot_floor`: stepping on a magma block.
    HotFloor,
    /// `sulfur_cube_hot`: a sulfur cube's hot floor (a fire).
    SulfurCubeHot,
    /// `wind_charge`: a wind charge's burst (a projectile).
    WindCharge,
    /// `wither`: the wither effect.
    Wither,
    /// `wither_skull`: an owned wither skull's hit (`DamageSources.witherSkull`).
    WitherSkull,
}
impl DamageKind {
    /// `DamageSource.is(DamageTypes.X)`: the registered type's identity, whatever variant carries it.
    pub fn is(self, registry_id: &str) -> bool {
        // A bare kind names no entities, and a fireball stays a fireball.
        damage_type_id(self, false, self == Self::Fireball) == registry_id
    }

    /// `DamageSource.is(tag)` for a bare kind that names no entities, over the level's bound generation.
    pub fn has(self, tag: DamageTypeTag, tags: &TagGeneration) -> bool {
        has_tag(
            damage_type_id(self, false, self == Self::Fireball),
            tag,
            tags,
        )
    }
}
/// Whether the damage type `id` is in `tag`; a type the generation lacks is in none.
fn has_tag(id: &str, tag: DamageTypeTag, tags: &TagGeneration) -> bool {
    tags.damage_row_of(id)
        .is_some_and(|row| tags.damage_has(tag, row))
}
/// A damage source: its type, the attacking entity and where it came from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Damage {
    pub kind: DamageKind,
    pub attacker: Option<Who>,
    pub from: Option<[f64; 3]>,
    /// The type of `DamageSource.getDirectEntity()` when it is not the
    /// attacker: the arrow, trident, potion, spit or primed TNT that dealt
    /// the blow, whoever (if anyone) owns it. None when the attacker dealt it
    /// itself or no entity did, which `DamageSource.isDirect` reads as direct.
    pub direct: Option<&'static str>,
    /// The direct entity is an arrow-type projectile that was on fire when it hit
    /// (`SulfurCube.hurtServer` primes for one; #6475).
    pub direct_on_fire: bool,
    /// The attacker's species id (`species::vanilla_id`), when it was a mob.
    pub attacker_species: Option<&'static str>,
}
impl Damage {
    pub fn fall() -> Self {
        Self {
            kind: DamageKind::Fall,
            attacker: None,
            from: None,
            direct: None,
            direct_on_fire: false,
            attacker_species: None,
        }
    }
    pub fn of(kind: DamageKind) -> Self {
        Self {
            kind,
            attacker: None,
            from: None,
            direct: None,
            direct_on_fire: false,
            attacker_species: None,
        }
    }
    pub fn player(from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::PlayerAttack,
            attacker: Some(Who::Player),
            from: Some(from),
            direct: None,
            direct_on_fire: false,
            attacker_species: None,
        }
    }
    /// `DamageSources.mace`: a player's smash attack.
    pub fn mace(from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::MaceSmash,
            attacker: Some(Who::Player),
            from: Some(from),
            direct: None,
            direct_on_fire: false,
            attacker_species: None,
        }
    }
    /// `DamageSources.spear`: a player's stab with a spear.
    pub fn spear(from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::Spear,
            attacker: Some(Who::Player),
            from: Some(from),
            direct: None,
            direct_on_fire: false,
            attacker_species: None,
        }
    }
    /// `DamageSources.indirectMagic(potion, owner)`: `attacker` is the owner
    /// (none for a dispenser's potion), `from` the potion's position, which
    /// the knockback pushes away from.
    /// `direct` is the potion's or the cloud's entity type.
    pub fn indirect_magic(direct: &'static str, attacker: Option<Who>, from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::IndirectMagic,
            attacker,
            from: Some(from),
            direct: Some(direct),
            direct_on_fire: false,
            attacker_species: None,
        }
    }
    /// `DamageSources.fireworks(rocket, owner)`: `attacker` is the owner
    /// (none for a rocket nobody fired), `from` the rocket's position, which
    /// the knockback pushes away from (`calculateHorizontalHurtKnockbackDirection`).
    pub fn fireworks(attacker: Option<Who>, from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::Fireworks,
            attacker,
            from: Some(from),
            direct: Some("minecraft:firework_rocket"),
            direct_on_fire: false,
            attacker_species: None,
        }
    }
    pub fn mob(id: u32, from: [f64; 3]) -> Self {
        Self {
            kind: DamageKind::MobAttack,
            attacker: Some(Who::Mob(id)),
            from: Some(from),
            direct: None,
            direct_on_fire: false,
            attacker_species: None,
        }
    }
    /// The source with `kind` as its direct entity (`getDirectEntity`), an
    /// entity other than the attacker.
    pub fn with_direct(mut self, kind: &'static str) -> Self {
        self.direct = Some(kind);
        self
    }
    /// `DamageSource.is(tag)` for the type vanilla's constructors pick from the entities this hit names.
    pub fn has(&self, tag: DamageTypeTag, tags: &TagGeneration) -> bool {
        let causing = self.attacker.is_some();
        let id = damage_type_id(self.kind, causing || self.direct.is_some(), causing);
        has_tag(id, tag, tags)
    }
}

/// The one-flag id (`caused`: a blast has a causing entity); `damage_type_id` and `DamageSources::resolve` replace it.
pub fn damage_type(kind: DamageKind, caused: bool) -> &'static str {
    damage_type_id(kind, caused, caused || kind == DamageKind::Fireball)
}

/// A generation with every built-in damage type, the combat tags' vanilla members, and `extra` types with their tags.
#[cfg(any(test, feature = "test-support"))]
pub fn test_generation(extra: &[(&'static str, &[DamageTypeTag])]) -> TagGeneration {
    use DamageKind as K;
    use DamageTypeTag as T;
    use sunrise_core::identifier::Identifier;
    use sunrise_game_data::tags::{RegistrySource, TagSources};
    use sunrise_world::rows::RowRegistry;

    fn kinds(list: &[DamageKind]) -> Vec<DamageKind> {
        list.to_vec()
    }
    let not_panic = [
        K::Fall,
        K::FlyIntoWall,
        K::Drown,
        K::DryOut,
        K::Generic,
        K::InWall,
        K::SweetBerryBush,
        K::OutOfWorld,
        K::FallingBlock,
        K::FallingAnvil,
        K::Cramming,
        K::GenericKill,
        K::OutsideBorder,
        K::Spit,
        K::Stalagmite,
        K::Starve,
        K::Campfire,
        K::MobAttackNoAggro,
    ];
    let members: Vec<(DamageTypeTag, Vec<DamageKind>)> = vec![
        (T::IsExplosion, kinds(&[K::Explosion, K::Fireworks])),
        (
            T::BypassesInvulnerability,
            kinds(&[K::OutOfWorld, K::GenericKill]),
        ),
        (T::BypassesEffects, kinds(&[K::Starve])),
        (
            T::BypassesResistance,
            kinds(&[K::OutOfWorld, K::GenericKill]),
        ),
        (T::BypassesEnchantments, kinds(&[K::SonicBoom])),
        (
            T::DamagesHelmet,
            kinds(&[K::FallingBlock, K::FallingAnvil, K::FallingStalactite]),
        ),
        (T::IsFreezing, kinds(&[K::Freeze])),
        (
            T::WitchResistantTo,
            kinds(&[K::Magic, K::IndirectMagic, K::SonicBoom, K::Thorns]),
        ),
        (T::NoAnger, kinds(&[K::MobAttackNoAggro])),
        (T::IsFall, kinds(&[K::Fall, K::Stalagmite])),
        (
            T::BypassesWolfArmor,
            kinds(&[
                K::Drown,
                K::DryOut,
                K::Freeze,
                K::InWall,
                K::IndirectMagic,
                K::Magic,
                K::OutOfWorld,
                K::Cramming,
                K::GenericKill,
                K::OutsideBorder,
                K::Starve,
                K::Thorns,
                K::Wither,
            ]),
        ),
        (
            T::PanicCauses,
            DamageKind::BUILT_IN
                .into_iter()
                .filter(|kind| !not_panic.contains(kind))
                .collect(),
        ),
        (
            T::IsFire,
            kinds(&[
                K::OnFire,
                K::InFire,
                K::Campfire,
                K::HotFloor,
                K::Lava,
                K::Fireball,
                K::SulfurCubeHot,
            ]),
        ),
        (
            T::BypassesArmor,
            kinds(&[
                K::Fall,
                K::FlyIntoWall,
                K::OnFire,
                K::Drown,
                K::Magic,
                K::IndirectMagic,
                K::InWall,
                K::Generic,
                K::SonicBoom,
                K::Freeze,
                K::OutOfWorld,
                K::Cramming,
                K::GenericKill,
                K::OutsideBorder,
                K::Stalagmite,
                K::Starve,
                K::Wither,
            ]),
        ),
        (
            T::NoKnockback,
            kinds(&[
                K::Explosion,
                K::Fall,
                K::FlyIntoWall,
                K::OnFire,
                K::InFire,
                K::Campfire,
                K::HotFloor,
                K::Lava,
                K::Drown,
                K::DryOut,
                K::Magic,
                K::Cactus,
                K::SweetBerryBush,
                K::Generic,
                K::InWall,
                K::Freeze,
                K::OutOfWorld,
                K::LightningBolt,
                K::Cramming,
                K::GenericKill,
                K::OutsideBorder,
                K::Stalagmite,
                K::Starve,
                K::SulfurCubeHot,
                K::Wither,
                K::Spear,
            ]),
        ),
        (
            T::IsProjectile,
            kinds(&[
                K::Arrow,
                K::Thrown,
                K::Fireball,
                K::WindCharge,
                K::WitherSkull,
            ]),
        ),
        (
            T::PanicEnvironmentalCauses,
            kinds(&[
                K::Cactus,
                K::OnFire,
                K::InFire,
                K::Lava,
                K::LightningBolt,
                K::HotFloor,
                K::Freeze,
                K::SulfurCubeHot,
            ]),
        ),
        (
            T::SulfurCubeWithBlockImmuneTo,
            kinds(&[
                K::PlayerAttack,
                K::MaceSmash,
                K::Spear,
                K::MobAttack,
                K::MobAttackNoAggro,
                K::Arrow,
                K::Thrown,
                K::Explosion,
                K::Fireworks,
                K::Fall,
                K::Sting,
                K::Cactus,
                K::Freeze,
                K::SweetBerryBush,
                K::HotFloor,
                K::FallingAnvil,
                K::FallingBlock,
                K::FallingStalactite,
                K::DryOut,
                K::Spit,
                K::Stalagmite,
                K::SulfurCubeHot,
                K::WindCharge,
            ]),
        ),
    ];
    let mut ids = DamageKind::built_in_type_ids();
    ids.extend(extra.iter().map(|(id, _)| *id));
    let id = |text: &str| Identifier::parse(text).unwrap();
    let mut tags: Vec<(Identifier, Vec<Identifier>)> = Vec::new();
    let mut add = |tag: DamageTypeTag, type_ids: Vec<&str>| {
        tags.push((id(tag.id()), type_ids.into_iter().map(id).collect()));
    };
    for (tag, kinds) in &members {
        let mut type_ids: Vec<&str> = Vec::new();
        for kind in kinds {
            for (direct, causing) in [(false, false), (true, false), (false, true), (true, true)] {
                let name = damage_type_id(*kind, direct, causing);
                if !type_ids.contains(&name) {
                    type_ids.push(name);
                }
            }
        }
        type_ids.extend(
            extra
                .iter()
                .filter(|(_, own)| own.contains(tag))
                .map(|(name, _)| *name),
        );
        add(*tag, type_ids);
    }
    for tag in DamageTypeTag::ALL
        .into_iter()
        .filter(|tag| !members.iter().any(|(own, _)| own == tag))
    {
        let type_ids = extra
            .iter()
            .filter(|(_, own)| own.contains(&tag))
            .map(|(name, _)| *name)
            .collect();
        add(tag, type_ids);
    }
    let sources = TagSources {
        damage_type: RegistrySource {
            ids: ids.iter().map(|text| id(text)).collect(),
            tags,
        },
        ..TagSources::default()
    };
    let rows = ids.iter().enumerate();
    TagGeneration::bind_with_rows(
        rows.map(|(row, name)| (RowRegistry::DAMAGE_TYPE, *name, row as u32)),
        &sources,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_follow_the_bound_generation_for_built_in_and_named_kinds() {
        let wolf = DamageTypeTag::BypassesWolfArmor;
        let panic = DamageTypeTag::PanicCauses;
        let bound = test_generation(&[("example:hit", &[panic])]);
        assert!(DamageKind::Freeze.has(wolf, &bound) && DamageKind::DryOut.has(wolf, &bound));
        assert!(!DamageKind::Generic.has(wolf, &bound));
        assert!(Damage::of(DamageKind::Thorns).has(panic, &bound));
        let hit = Damage::of(DamageKind::Named(NamedDamage::new("example:hit")));
        assert!(hit.has(panic, &bound) && !hit.has(wolf, &bound));
        let reloaded = test_generation(&[("example:hit", &[])]);
        assert!(!hit.has(panic, &reloaded));
    }
}
