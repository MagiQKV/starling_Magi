// Included in mobs.rs: the snapshot retains its canonical mobs::Seen path.
/// A snapshot of another entity mobs can see this tick.
#[derive(Clone, Debug)]
pub struct Seen {
    /// Actual registry type, retained without copying its id string.
    pub kind: Arc<MobType>,
    pub in_water: bool,
    pub playing_dead: bool,
    pub last_damage: Option<Damage>,
    pub id: u32,
    pub species: Species,
    pub position: Vec3,
    pub bounds: Aabb,
    pub eye_y: f64,
    pub alive: bool,
    /// `Mob.removed`: the mob has left the level. A removed row is the tick
    /// view's authoritative "gone", unlike `alive` — a dead body still in the
    /// level (`alive` false, `removed` false) has to keep resolving.
    pub removed: bool,
    /// `Entity.isInvulnerable` (the ability flag or the temporary window,
    /// #916), which `asValidTarget` refuses a target by (#1175): a
    /// valid-target rule the tick's view asks.
    pub invulnerable: bool,
    pub baby: bool,
    pub in_love: bool,
    pub tame: bool,
    /// `AbstractHorse.isBred`: the `Bred` flag (`followMommy` reads it).
    pub bred: bool,
    /// A tamed animal's owner (`getOwner`).
    pub owner: Option<[i32; 4]>,
    /// `instanceof Enemy` (what the golems' target predicates test).
    pub hostile: bool,
    pub target: Option<Who>,
    pub health: f32,
    /// `LivingEntity.getMaxHealth`: the current maximum, an effect's
    /// modifier included (what `AbstractHorse.canParent` compares the health
    /// with).
    pub max_health: f32,
    pub variant: u8,
    /// A slime's or magma cube's size.
    pub size: i32,
    /// Dye colour (sheep).
    pub color: u8,
    /// A villager's claimed job site and bed.
    pub job: Option<[i32; 3]>,
    pub bed: Option<[i32; 3]>,
    pub yaw: f32,
    pub velocity: Vec3,
    /// `Entity.getKnownSpeed`: what it moved in its last tick.
    pub known_speed: Vec3,
    /// Who holds this mob's lead.
    pub leash: Option<leash::Holder>,
    /// A llama's caravan head (its id plus one, 0 when not in a caravan).
    pub caravan: u32,
    /// A schooling fish's leader and how many fish follow it.
    pub school: (Option<u32>, i32),
    /// The entity-section seat the store lists this mob at (`EntitySectionStorage` order).
    pub section: crate::store::section_index::SectionSeat,
    /// A wandering trader's despawn delay.
    pub delay: i32,
    /// `getLastHurtByMob` and its timestamp.
    pub hurt_by: Option<(Who, i32)>,
    /// `Entity.isInvisible`: the flag, or the invisibility effect.
    pub invisible: bool,
    /// What decides how visible it is to a mob that looks for it.
    pub cover: visibility::Cover,
    /// `PathfinderMob.isPanicking`: a running panic goal or the brain's
    /// `IS_PANICKING` memory.
    pub panicking: bool,
    /// A raider in an active raid.
    pub active_raid: bool,
    /// A copper golem's `openedChestPos` (`ContainerUser.hasContainerOpen`).
    pub opened_chest: Option<[i32; 3]>,
    /// `isPassenger`.
    pub passenger: bool,
    /// The vehicle it rides (`getVehicle`): a mob's or a boat's id.
    pub vehicle: Option<u32>,
    /// `LivingEntity.getHitbox`: the box, cut below the seat when riding.
    pub hitbox: Aabb,
    /// `isPushable` and pushed by others (`Entity.push(Entity)` moves it).
    pub pushable: bool,
    /// Pushable when not climbing, suppressed while on a climbable block.
    pub climbable_suppressed_push: bool,
    /// Whether the mob is climbing.
    pub climbing: bool,
    /// Whether the mob is fall flying.
    pub fall_flying: bool,
    /// A sleeping villager, wandering trader or fox vetoes its own `push(Entity)`.
    pub sleeping: bool,
    /// A cold strider (`Strider.isSuffocating`).
    pub cold_strider: bool,
    /// `MobCategory` (`monster`, `creature`, ...).
    pub category: &'static str,
    /// A villager's `POTENTIAL_JOB_SITE` and `MEETING_POINT`.
    pub potential_job: Option<[i32; 3]>,
    pub meeting: Option<[i32; 3]>,
    /// A villager's vanilla profession projection, absent for unknown IDs.
    pub profession: Option<u8>,
    pub custom_profession: Option<Arc<str>>,
    /// A llama's strength or a horse's markings.
    pub secondary_variant: u8,
    /// A villager's experience.
    pub xp: i32,
    /// What other villagers read of a villager's state and brain.
    pub villager: Option<Arc<villager::Seen>>,
    /// `MAX_HEALTH`, `JUMP_STRENGTH` and `MOVEMENT_SPEED` base values (a
    /// horse's breeding stock).
    pub stats: [f64; 3],
    /// `Wolf.isInSittingPose`.
    pub sitting: bool,
    /// `Entity.isSilent`.
    pub silent: bool,
    /// `Cat.isLying` or `isRelaxStateOne`.
    pub lying: bool,
    /// Whether this mob carries a passenger or rides a vehicle.
    pub ridden: bool,
    pub is_vehicle: bool,
    /// `Attributes.KNOCKBACK_RESISTANCE`.
    pub knockback_resistance: f64,
    /// The active effects, without namespace (`slowness`, `poison`...).
    pub effects: Vec<&'static str>,
    /// A piglin's `HUNTED_RECENTLY` memory.
    pub hunted_recently: bool,
    /// A piglin's `HURT_BY` memory.
    pub hurt_recently: bool,
    /// `Hoglin.canBeHunted`: an adult hoglin without `CannotBeHunted`.
    pub huntable: bool,
    /// A happy ghast's `isOnStillTimeout` (a player on its back holds it).
    pub still: bool,
    /// Whether something rides this mob.
    pub carrying: bool,
}
impl Seen {
    /// An empty row of `kind` for `Mob::seen_into` to overwrite in full.
    fn blank(kind: Arc<MobType>) -> Self {
        let none_box = Aabb::new(Vec3::ZERO, Vec3::ZERO);
        Self {
            species: kind.species,
            kind,
            in_water: false,
            playing_dead: false,
            last_damage: None,
            id: 0,
            position: Vec3::ZERO,
            bounds: none_box,
            eye_y: 0.0,
            alive: false,
            removed: false,
            invulnerable: false,
            baby: false,
            in_love: false,
            tame: false,
            bred: false,
            owner: None,
            hostile: false,
            target: None,
            health: 0.0,
            max_health: 0.0,
            variant: 0,
            size: 0,
            color: 0,
            job: None,
            bed: None,
            yaw: 0.0,
            velocity: Vec3::ZERO,
            known_speed: Vec3::ZERO,
            leash: None,
            caravan: 0,
            school: (None, 0),
            section: crate::store::section_index::SectionSeat { section: 0, at: 0 },
            delay: 0,
            hurt_by: None,
            invisible: false,
            cover: visibility::Cover::default(),
            panicking: false,
            active_raid: false,
            opened_chest: None,
            passenger: false,
            vehicle: None,
            hitbox: none_box,
            pushable: false,
            climbable_suppressed_push: false,
            climbing: false,
            fall_flying: false,
            sleeping: false,
            cold_strider: false,
            category: "misc",
            potential_job: None,
            meeting: None,
            profession: None,
            custom_profession: None,
            secondary_variant: 0,
            xp: 0,
            villager: None,
            stats: [0.0; 3],
            sitting: false,
            silent: false,
            lying: false,
            ridden: false,
            is_vehicle: false,
            knockback_resistance: 0.0,
            effects: Vec::new(),
            hunted_recently: false,
            hurt_recently: false,
            huntable: false,
            still: false,
            carrying: false,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn assert_same_projection(&self, expected: &Self) {
        let Self {
            kind,
            in_water,
            playing_dead,
            last_damage,
            id,
            species,
            position,
            bounds,
            eye_y,
            alive,
            removed,
            invulnerable,
            baby,
            in_love,
            tame,
            bred,
            owner,
            hostile,
            target,
            health,
            max_health,
            variant,
            size,
            color,
            job,
            bed,
            yaw,
            velocity,
            known_speed,
            leash,
            caravan,
            school,
            section,
            delay,
            hurt_by,
            invisible,
            cover,
            panicking,
            active_raid,
            opened_chest,
            passenger,
            vehicle,
            hitbox,
            pushable,
            climbable_suppressed_push,
            climbing,
            fall_flying,
            sleeping,
            cold_strider,
            category,
            potential_job,
            meeting,
            profession,
            custom_profession,
            secondary_variant,
            xp,
            villager,
            stats,
            sitting,
            silent,
            lying,
            ridden,
            is_vehicle,
            knockback_resistance,
            effects,
            hunted_recently,
            hurt_recently,
            huntable,
            still,
            carrying,
        } = self;
        macro_rules! equal {
            ($($field:ident),* $(,)?) => {
                $(assert_eq!($field, &expected.$field, "{}", stringify!($field));)*
            };
        }
        macro_rules! bits {
            ($($field:ident),* $(,)?) => {
                $(assert_eq!($field.to_bits(), expected.$field.to_bits(), "{}", stringify!($field));)*
            };
        }
        equal!(
            in_water,
            playing_dead,
            id,
            species,
            alive,
            removed,
            invulnerable,
            baby,
            in_love,
            tame,
            bred,
            owner,
            hostile,
            target,
            variant,
            size,
            color,
            job,
            bed,
            leash,
            caravan,
            school,
            section,
            delay,
            hurt_by,
            invisible,
            panicking,
            active_raid,
            opened_chest,
            passenger,
            vehicle,
            pushable,
            climbable_suppressed_push,
            climbing,
            fall_flying,
            sleeping,
            cold_strider,
            category,
            potential_job,
            meeting,
            profession,
            custom_profession,
            secondary_variant,
            xp,
            sitting,
            silent,
            lying,
            ridden,
            is_vehicle,
            effects,
            hunted_recently,
            hurt_recently,
            huntable,
            still,
            carrying
        );
        bits!(eye_y, health, max_health, yaw, knockback_resistance);
        assert!(Arc::ptr_eq(kind, &expected.kind), "kind");
        assert_eq!(
            stats.map(f64::to_bits),
            expected.stats.map(f64::to_bits),
            "stats"
        );
        let vector_bits = |value: Vec3| value.components().map(f64::to_bits);
        let box_bits = |value: Aabb| {
            [
                vector_bits(value.min_position()),
                vector_bits(value.max_position()),
            ]
        };
        assert_eq!(
            vector_bits(*position),
            vector_bits(expected.position),
            "position"
        );
        assert_eq!(
            vector_bits(*velocity),
            vector_bits(expected.velocity),
            "velocity"
        );
        assert_eq!(
            vector_bits(*known_speed),
            vector_bits(expected.known_speed),
            "known speed"
        );
        assert_eq!(box_bits(*bounds), box_bits(expected.bounds), "bounds");
        assert_eq!(box_bits(*hitbox), box_bits(expected.hitbox), "hitbox");
        assert_eq!(cover.head, expected.cover.head, "cover head");
        assert_eq!(
            cover.armor.to_bits(),
            expected.cover.armor.to_bits(),
            "cover armor"
        );
        let damage_bits = |Damage {
                               kind,
                               attacker,
                               from,
                               direct,
                               direct_on_fire,
                               attacker_species,
                           }| {
            (
                kind,
                attacker,
                from.map(|from| from.map(f64::to_bits)),
                direct,
                direct_on_fire,
                attacker_species,
            )
        };
        assert_eq!(
            last_damage.map(damage_bits),
            expected.last_damage.map(damage_bits),
            "last damage"
        );
        match (villager.as_deref(), expected.villager.as_deref()) {
            (Some(actual), Some(expected)) => actual.assert_same_projection(expected),
            (None, None) => {}
            _ => panic!("villager projection presence"),
        }
    }

    /// Whether `canBeCollidedWith` can ever hold for this kind: the slots
    /// [`MobWorld::others_solid`] lists.
    pub fn may_block_mobs(&self) -> bool {
        may_block_mobs(self.species)
    }
    /// This snapshot as an obstacle for [`crate::entity_solids::Solids`].
    pub fn solid_candidate(&self) -> crate::entity_solids::Candidate {
        crate::entity_solids::Candidate {
            id: self.id,
            kind: solid_kind(self.species),
            bounds: self.bounds,
            alive: self.alive,
            removed: self.removed,
            baby: self.baby,
            still: self.still,
            carrying: self.carrying,
            pushable: self.pushable,
            mount: self.vehicle,
        }
    }
    /// `LivingEntity.hasEffect`, by id without namespace.
    pub fn has_effect(&self, effect: &str) -> bool {
        has_effect(&self.effects, effect)
    }
}
/// Whether `canBeCollidedWith` can ever hold for `species`.
fn may_block_mobs(species: Species) -> bool {
    matches!(species, Species::Shulker | Species::HappyGhast)
}
fn has_effect(effects: &[&'static str], effect: &str) -> bool {
    effects.contains(&effect)
}
/// How `canBeCollidedWith` tells a mob's species apart.
pub(crate) fn solid_kind(species: Species) -> crate::entity_solids::SolidKind {
    use crate::entity_solids::SolidKind;
    match species {
        Species::Shulker => SolidKind::Shulker,
        Species::HappyGhast => SolidKind::HappyGhast,
        _ => SolidKind::Mob,
    }
}
