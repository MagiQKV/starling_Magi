//! Per-kind presentation effects of a placed replica: its blob shadow (`extractShadow`, see `shadows.rs`) and flames (`displayFireAnimation`).
use mod_api::__private::entity_types as t;
use mod_api::EntityTypeKey;
use sunrise_core::geometry::Vec3;
use sunrise_sim::mobs::{Mob, MobSyncedRef, OldLiving, Species};
use sunrise_sim::store::base::{EntityBase, EntityPose, SHARED_FLAG_INVISIBLE};
use sunrise_sim::store::classes_generated::{KINDS, kind_spec};
use sunrise_sim::store::column::SlotColumn;
use sunrise_sim::store::family::Family;
use sunrise_sim::store::key::EntityKey;

/// One render observation of a replica, resolved once and read by [`shadow_style`] and [`display_fire_animation`].
#[derive(Clone, Copy, Debug)]
pub struct VisualState {
    /// The ticked position.
    pub position: Vec3,
    /// The previous tick's pose the frame interpolates from.
    pub old: OldLiving,
    /// `LivingEntity.getScale`; 1 for anything not living.
    pub scale: f32,
    /// `isBaby` of an ageable mob.
    pub baby: bool,
    /// `isSpectator` of a player.
    pub spectator: bool,
    /// `Entity.isInvisible` (shared flag 5 or the Invisibility effect).
    pub invisible: bool,
    /// A cube mob's size or a pufferfish's puff state.
    pub size: i32,
    /// The vanilla kind whose renderer draws the body: a mob's own, or a content type's template.
    pub template: Option<EntityTypeKey>,
    /// `getRenderOffset` (see `game_client.rs`) this frame: it moves the flames, and the shadow unless the body is an avatar.
    pub render_offset: Vec3,
    /// `Blaze.isCharged` (synced flag 1 of the blaze).
    pub blaze_charged: bool,
    /// `Creaking.isHeartBound`.
    pub heart_bound: bool,
    /// Fire immunity of a custom type or a live grant, beyond vanilla's registry entries.
    pub fire_immune: bool,
    /// Shared flag 0 as the server last sent it.
    pub shared_on_fire: bool,
    /// The client-local `remainingFireTicks`.
    pub fire_ticks: i32,
    /// For a dropped item, whether its stack can be hurt by `minecraft:in_fire` (`fireImmune` in `item_draw.rs`, inverted).
    pub stack_burns: bool,
    /// A client cart's local lava fire timer, filled from the client cart's `fire_ticks`.
    pub cart_fire_ticks: i32,
    /// A display's interpolated shadow radius and strength (`getShadowRadius`/`getShadowStrength` in `text_displays.rs`).
    pub display_shadow: Option<(f32, f32)>,
    /// A content renderer's shadow radius and strength, present only for custom entity types.
    pub renderer_shadow: Option<(f32, f32)>,
}

impl VisualState {
    /// A body with no store base, unscaled, visible, cold and with nothing synced.
    pub fn detached(position: Vec3, old: OldLiving) -> Self {
        Self {
            position,
            old,
            scale: 1.0,
            baby: false,
            spectator: false,
            invisible: false,
            size: 0,
            template: None,
            render_offset: Vec3::ZERO,
            blaze_charged: false,
            heart_bound: false,
            fire_immune: false,
            shared_on_fire: false,
            fire_ticks: 0,
            stack_burns: true,
            cart_fire_ticks: 0,
            display_shadow: None,
            renderer_shadow: None,
        }
    }

    /// A non-living replica: unit scale, invisibility from its synced shared flags, fire from its base.
    pub fn object(base: &EntityBase, old: OldLiving, shared_on_fire: bool) -> Self {
        Self {
            invisible: base.synced().shared_flags & SHARED_FLAG_INVISIBLE != 0,
            shared_on_fire,
            fire_ticks: base.fire_ticks,
            ..Self::detached(base.position(), old)
        }
    }

    /// A mob or remote avatar body with its synced values and its content renderer's shadow, if any.
    pub fn mob(
        base: &EntityBase,
        old: OldLiving,
        mob: &Mob,
        synced: MobSyncedRef<'_>,
        renderer_shadow: Option<(f32, f32)>,
        shared_on_fire: bool,
    ) -> Self {
        let kind = mob.kind.type_key;
        let scale = mob.model_scale();
        let crouching = base.synced().pose == EntityPose::Crouching;
        Self {
            scale,
            template: species_kind(mob.species()),
            render_offset: avatar_offset(kind, scale, crouching),
            baby: mob.is_baby(),
            spectator: kind == t::PLAYER && mob.extra.spectator,
            invisible: synced.invisible(),
            size: mob.extra.size,
            blaze_charged: kind == t::BLAZE && mob.extra.flag,
            heart_bound: sunrise_sim::mobs::creaking::heart_bound(mob),
            fire_immune: mob.fire_immune(),
            renderer_shadow,
            ..Self::object(base, old, shared_on_fire)
        }
    }

    /// The frame position between the previous and current tick, before any renderer offset.
    pub fn at(&self, alpha: f64) -> Vec3 {
        self.old.pos.lerp(self.position, alpha)
    }

    /// Where the flames go: the frame position moved by the renderer offset.
    pub fn flame_at(&self, alpha: f64) -> Vec3 {
        self.at(alpha).add_vector(self.render_offset)
    }
}

/// `getRenderOffset` (see `perspective.rs`): a crouching avatar sinks by `scale * -2 / 16`; nothing for other kinds.
pub fn avatar_offset(kind: EntityTypeKey, scale: f32, crouching: bool) -> Vec3 {
    if crouching && is_avatar(kind) {
        Vec3::new(0.0, f64::from(scale * -2.0 / 16.0), 0.0)
    } else {
        Vec3::ZERO
    }
}

/// `submit` (see `mobs/render.rs`): an avatar's shadow drops the renderer offset again, any other keeps it.
pub fn shadow_offset(kind: EntityTypeKey, state: &VisualState) -> Vec3 {
    if is_avatar(kind) {
        Vec3::ZERO
    } else {
        state.render_offset
    }
}

fn is_avatar(kind: EntityTypeKey) -> bool {
    matches!(kind, t::PLAYER | t::MANNEQUIN)
}

/// The vanilla entity type a species' renderer belongs to, resolved once for every species.
fn species_kind(species: Species) -> Option<EntityTypeKey> {
    static KIND_OF: std::sync::LazyLock<Vec<Option<EntityTypeKey>>> =
        std::sync::LazyLock::new(|| {
            let mut table = Vec::new();
            for def in sunrise_sim::mobs::species::ALL {
                let slot = def.species as usize;
                if table.len() <= slot {
                    table.resize(slot + 1, None);
                }
                if table[slot].is_none() {
                    table[slot] = KINDS
                        .iter()
                        .find(|spec| spec.id.strip_prefix("minecraft:") == Some(def.name))
                        .map(|spec| spec.kind);
                }
            }
            table
        });
    KIND_OF.get(species as usize).copied().flatten()
}

/// A per-frame value of `key`, sampled by `sample` on first use and returned unchanged to every later reader.
pub fn sampled_once<T: Copy>(
    frame: &mut SlotColumn<T>,
    key: EntityKey,
    sample: impl FnOnce() -> T,
) -> T {
    if let Some(&value) = frame.get(key) {
        return value;
    }
    let value = sample();
    frame.insert(key, value);
    value
}

/// `extractShadow`'s radius and strength for `kind` before the distance fade; `None` when it casts none.
pub fn shadow_style(kind: EntityTypeKey, state: &VisualState) -> Option<(f32, f32)> {
    if state.invisible {
        return None;
    }
    let renderer = state.template.unwrap_or(kind);
    let (radius, strength) = match kind {
        t::BLOCK_DISPLAY | t::ITEM_DISPLAY | t::TEXT_DISPLAY => state.display_shadow?,
        _ if matches!(renderer, t::SLIME | t::MAGMA_CUBE | t::SULFUR_CUBE) => {
            (0.25 * state.size as f32, 1.0)
        }
        _ if renderer == t::PUFFERFISH => (0.1 + 0.1 * state.size as f32, 1.0),
        t::PLAYER | t::MANNEQUIN => {
            let (radius, strength) = sunrise_client::shadows::renderer_shadow(kind)?;
            (radius * state.scale, strength)
        }
        _ if kind_spec(kind).is_some_and(|spec| spec.family != Family::Mob) => {
            sunrise_client::shadows::renderer_shadow(kind)?
        }
        _ => {
            let (radius, strength) = state
                .renderer_shadow
                .or_else(|| sunrise_client::shadows::renderer_shadow(kind))?;
            (
                mob_age_radius(renderer, radius * state.scale, state.baby),
                strength,
            )
        }
    };
    (radius > 0.0).then_some((radius, strength))
}

/// `MobRenderer.getShadowRadius`: a baby's `getAgeScale`, then the villager's, strider's and turtle's renderer factors.
fn mob_age_radius(kind: EntityTypeKey, radius: f32, baby: bool) -> f32 {
    if !baby {
        return radius;
    }
    let age = match kind {
        t::ARMADILLO | t::CAMEL | t::CAMEL_HUSK => 0.6,
        t::DOLPHIN => 0.65,
        t::GOAT => 0.55,
        t::HAPPY_GHAST => 0.2375,
        t::TURTLE => 0.3,
        _ => 0.5,
    };
    let radius = radius * age;
    match kind {
        t::VILLAGER | t::STRIDER => radius * 0.5,
        t::TURTLE => radius * 0.83,
        _ => radius,
    }
}

/// `fireImmune()` (see `general.rs`) entries of vanilla's registry.
fn registry_fire_immune(kind: EntityTypeKey) -> bool {
    matches!(
        kind,
        t::AREA_EFFECT_CLOUD
            | t::BLAZE
            | t::ENDER_DRAGON
            | t::END_CRYSTAL
            | t::GHAST
            | t::MAGMA_CUBE
            | t::SHULKER
            | t::STRIDER
            | t::TNT
            | t::VEX
            | t::WARDEN
            | t::WITHER
            | t::WITHER_SKELETON
            | t::ZOGLIN
            | t::ZOMBIFIED_PIGLIN
    )
}

/// `Entity.displayFireAnimation` with each kind's override, read from live client state only.
pub fn display_fire_animation(kind: EntityTypeKey, state: &VisualState) -> bool {
    if state.spectator {
        return false;
    }
    match kind {
        t::FALLING_BLOCK
        | t::ITEM_FRAME
        | t::GLOW_ITEM_FRAME
        | t::PAINTING
        | t::LEASH_KNOT
        | t::CUSHION
        | t::BLOCK_DISPLAY
        | t::ITEM_DISPLAY
        | t::TEXT_DISPLAY
        | t::INTERACTION
        | t::MARKER => return false,
        t::BLAZE => return state.blaze_charged,
        t::MAGMA_CUBE | t::STRIDER | t::SHULKER_BULLET | t::WITHER_SKULL => return false,
        _ => {}
    }
    if registry_fire_immune(kind)
        || state.fire_immune
        || (kind == t::CREAKING && state.heart_bound)
        || (kind == t::ITEM && !state.stack_burns)
    {
        return false;
    }
    if kind_spec(kind).is_some_and(|spec| spec.family == Family::Cart) {
        return state.cart_fire_ticks > 0;
    }
    state.fire_ticks > 0 || state.shared_on_fire
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_sim::store::base::DEFAULT_MAX_AIR;
    use sunrise_sim::store::classes_generated::KINDS;

    fn base(kind: EntityTypeKey) -> EntityBase {
        let id = mod_api::EntityId::new(1).expect("a test entity's id is not zero");
        EntityBase::new(id, kind, [0; 4], Vec3::ZERO, DEFAULT_MAX_AIR)
    }

    fn old() -> OldLiving {
        OldLiving {
            pos: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            head_yaw: 0.0,
            body_yaw: 0.0,
        }
    }

    const EXPECTED_SHADOWS: [(&str, Option<(f32, f32)>); 161] = [
        ("acacia_boat", Some((0.8, 1.0))),
        ("acacia_chest_boat", Some((0.8, 1.0))),
        ("allay", Some((0.4, 1.0))),
        ("area_effect_cloud", None),
        ("armadillo", Some((0.4, 1.0))),
        ("armor_stand", None),
        ("arrow", None),
        ("axolotl", Some((0.5, 1.0))),
        ("bamboo_chest_raft", Some((0.8, 1.0))),
        ("bamboo_raft", Some((0.8, 1.0))),
        ("bat", Some((0.25, 1.0))),
        ("bee", Some((0.4, 1.0))),
        ("birch_boat", Some((0.8, 1.0))),
        ("birch_chest_boat", Some((0.8, 1.0))),
        ("blaze", Some((0.5, 1.0))),
        ("block_display", None),
        ("bogged", Some((0.5, 1.0))),
        ("breeze", Some((0.5, 1.0))),
        ("breeze_wind_charge", None),
        ("camel", Some((0.7, 1.0))),
        ("camel_husk", Some((0.7, 1.0))),
        ("cat", Some((0.4, 1.0))),
        ("cave_spider", Some((0.56, 1.0))),
        ("cherry_boat", Some((0.8, 1.0))),
        ("cherry_chest_boat", Some((0.8, 1.0))),
        ("chest_minecart", Some((0.7, 1.0))),
        ("chicken", Some((0.3, 1.0))),
        ("cod", Some((0.3, 1.0))),
        ("copper_golem", Some((0.5, 1.0))),
        ("command_block_minecart", Some((0.7, 1.0))),
        ("cow", Some((0.7, 1.0))),
        ("creaking", Some((0.6, 1.0))),
        ("creeper", Some((0.5, 1.0))),
        ("cushion", None),
        ("dark_oak_boat", Some((0.8, 1.0))),
        ("dark_oak_chest_boat", Some((0.8, 1.0))),
        ("dolphin", Some((0.7, 1.0))),
        ("donkey", Some((0.75, 1.0))),
        ("dragon_fireball", None),
        ("drowned", Some((0.5, 1.0))),
        ("egg", None),
        ("elder_guardian", Some((1.2, 1.0))),
        ("enderman", Some((0.5, 1.0))),
        ("endermite", Some((0.3, 1.0))),
        ("ender_dragon", Some((0.5, 1.0))),
        ("ender_pearl", None),
        ("end_crystal", Some((0.5, 1.0))),
        ("evoker", Some((0.5, 1.0))),
        ("evoker_fangs", None),
        ("experience_bottle", None),
        ("experience_orb", Some((0.15, 0.75))),
        ("eye_of_ender", None),
        ("falling_block", Some((0.5, 1.0))),
        ("fireball", None),
        ("firework_rocket", None),
        ("fox", Some((0.4, 1.0))),
        ("frog", Some((0.3, 1.0))),
        ("furnace_minecart", Some((0.7, 1.0))),
        ("ghast", Some((1.5, 1.0))),
        ("happy_ghast", Some((2.0, 1.0))),
        ("giant", Some((3.0, 1.0))),
        ("glow_item_frame", None),
        ("glow_squid", Some((0.7, 1.0))),
        ("goat", Some((0.7, 1.0))),
        ("guardian", Some((0.5, 1.0))),
        ("hoglin", Some((0.7, 1.0))),
        ("hopper_minecart", Some((0.7, 1.0))),
        ("horse", Some((0.75, 1.0))),
        ("husk", Some((0.5, 1.0))),
        ("illusioner", Some((0.5, 1.0))),
        ("interaction", None),
        ("iron_golem", Some((0.7, 1.0))),
        ("item", Some((0.15, 0.75))),
        ("item_display", None),
        ("item_frame", None),
        ("jungle_boat", Some((0.8, 1.0))),
        ("jungle_chest_boat", Some((0.8, 1.0))),
        ("leash_knot", None),
        ("lightning_bolt", None),
        ("llama", Some((0.7, 1.0))),
        ("llama_spit", None),
        ("magma_cube", Some((0.5, 1.0))),
        ("mangrove_boat", Some((0.8, 1.0))),
        ("mangrove_chest_boat", Some((0.8, 1.0))),
        ("mannequin", Some((0.5, 1.0))),
        ("marker", None),
        ("minecart", Some((0.7, 1.0))),
        ("mooshroom", Some((0.7, 1.0))),
        ("mule", Some((0.75, 1.0))),
        ("nautilus", Some((0.7, 1.0))),
        ("oak_boat", Some((0.8, 1.0))),
        ("oak_chest_boat", Some((0.8, 1.0))),
        ("ocelot", Some((0.4, 1.0))),
        ("ominous_item_spawner", None),
        ("painting", None),
        ("pale_oak_boat", Some((0.8, 1.0))),
        ("pale_oak_chest_boat", Some((0.8, 1.0))),
        ("panda", Some((0.9, 1.0))),
        ("parched", Some((0.5, 1.0))),
        ("parrot", Some((0.3, 1.0))),
        ("phantom", Some((0.75, 1.0))),
        ("pig", Some((0.7, 1.0))),
        ("piglin", Some((0.5, 1.0))),
        ("piglin_brute", Some((0.5, 1.0))),
        ("pillager", Some((0.5, 1.0))),
        ("polar_bear", Some((0.9, 1.0))),
        ("poplar_boat", Some((0.8, 1.0))),
        ("poplar_chest_boat", Some((0.8, 1.0))),
        ("splash_potion", None),
        ("lingering_potion", None),
        ("pufferfish", Some((0.3, 1.0))),
        ("rabbit", Some((0.3, 1.0))),
        ("ravager", Some((1.1, 1.0))),
        ("salmon", Some((0.4, 1.0))),
        ("sheep", Some((0.7, 1.0))),
        ("shulker", None),
        ("shulker_bullet", None),
        ("silverfish", Some((0.3, 1.0))),
        ("skeleton", Some((0.5, 1.0))),
        ("skeleton_horse", Some((0.75, 1.0))),
        ("slime", Some((0.5, 1.0))),
        ("small_fireball", None),
        ("sniffer", Some((1.1, 1.0))),
        ("snowball", None),
        ("snow_golem", Some((0.5, 1.0))),
        ("spawner_minecart", Some((0.7, 1.0))),
        ("spectral_arrow", None),
        ("spider", Some((0.8, 1.0))),
        ("spruce_boat", Some((0.8, 1.0))),
        ("spruce_chest_boat", Some((0.8, 1.0))),
        ("squid", Some((0.7, 1.0))),
        ("stray", Some((0.5, 1.0))),
        ("strider", Some((0.5, 1.0))),
        ("sulfur_cube", Some((0.5, 1.0))),
        ("tadpole", Some((0.14, 1.0))),
        ("text_display", None),
        ("tnt", Some((0.5, 1.0))),
        ("tnt_minecart", Some((0.7, 1.0))),
        ("trader_llama", Some((0.7, 1.0))),
        ("trident", None),
        ("tropical_fish", Some((0.15, 1.0))),
        ("turtle", Some((0.7, 1.0))),
        ("vex", Some((0.3, 1.0))),
        ("villager", Some((0.5, 1.0))),
        ("vindicator", Some((0.5, 1.0))),
        ("wandering_trader", Some((0.5, 1.0))),
        ("warden", Some((0.9, 1.0))),
        ("wind_charge", None),
        ("witch", Some((0.5, 1.0))),
        ("wither", Some((1.0, 1.0))),
        ("wither_skeleton", Some((0.5, 1.0))),
        ("wither_skull", None),
        ("wolf", Some((0.5, 1.0))),
        ("zoglin", Some((0.7, 1.0))),
        ("zombie", Some((0.5, 1.0))),
        ("zombie_horse", Some((0.75, 1.0))),
        ("zombie_nautilus", Some((0.7, 1.0))),
        ("zombie_villager", Some((0.5, 1.0))),
        ("zombified_piglin", Some((0.5, 1.0))),
        ("player", Some((0.5, 1.0))),
        ("fishing_bobber", None),
    ];

    #[test]
    fn all_161_effects_match_renderer() {
        assert_eq!(KINDS.len(), EXPECTED_SHADOWS.len());
        for spec in &KINDS {
            let path = spec.id.strip_prefix("minecraft:").unwrap();
            let expected = EXPECTED_SHADOWS
                .iter()
                .find(|(id, _)| *id == path)
                .unwrap_or_else(|| panic!("{path} has no expected shadow"))
                .1;
            let base = base(spec.kind);
            // Size 2: a cube casts 0.25 * 2 and a pufferfish 0.1 + 0.1 * 2.
            let state = VisualState {
                size: 2,
                ..VisualState::object(&base, old(), false)
            };
            assert_eq!(shadow_style(spec.kind, &state), expected, "{path}");
        }
        for kind in [
            t::FALLING_BLOCK,
            t::ITEM_FRAME,
            t::GLOW_ITEM_FRAME,
            t::PAINTING,
            t::LEASH_KNOT,
            t::CUSHION,
            t::BLOCK_DISPLAY,
            t::ITEM_DISPLAY,
            t::TEXT_DISPLAY,
            t::INTERACTION,
            t::MARKER,
            t::MAGMA_CUBE,
            t::STRIDER,
            t::SHULKER_BULLET,
            t::WITHER_SKULL,
            t::AREA_EFFECT_CLOUD,
            t::TNT,
            t::END_CRYSTAL,
            t::ENDER_DRAGON,
            t::GHAST,
            t::WARDEN,
            t::ZOMBIFIED_PIGLIN,
        ] {
            let base = base(kind);
            let state = VisualState {
                fire_ticks: 100,
                ..VisualState::object(&base, old(), true)
            };
            assert!(!display_fire_animation(kind, &state), "{kind:?} burns");
        }
        for kind in [
            t::ZOMBIE,
            t::PLAYER,
            t::ARMOR_STAND,
            t::OAK_BOAT,
            t::BAMBOO_CHEST_RAFT,
            t::ARROW,
            t::TRIDENT,
            t::DRAGON_FIREBALL,
            t::WIND_CHARGE,
            t::EXPERIENCE_ORB,
            t::FIREWORK_ROCKET,
            t::EYE_OF_ENDER,
            t::FISHING_BOBBER,
            t::FIREBALL,
            t::SMALL_FIREBALL,
        ] {
            let base = base(kind);
            let shared = VisualState::object(&base, old(), true);
            assert!(
                display_fire_animation(kind, &shared),
                "{kind:?} shared fire"
            );
            let local = VisualState {
                fire_ticks: 1,
                ..VisualState::object(&base, old(), false)
            };
            assert!(display_fire_animation(kind, &local), "{kind:?} local fire");
            let cold = VisualState::object(&base, old(), false);
            assert!(!display_fire_animation(kind, &cold), "{kind:?} no fire");
        }
    }

    #[test]
    fn blaze_flames_follow_its_charge_alone() {
        let base = base(t::BLAZE);
        let lit = VisualState::object(&base, old(), true);
        assert!(!display_fire_animation(t::BLAZE, &lit));
        let charged = VisualState {
            blaze_charged: true,
            ..VisualState::object(&base, old(), false)
        };
        assert!(display_fire_animation(t::BLAZE, &charged));
    }

    #[test]
    fn a_heart_bound_creaking_is_fire_immune() {
        let base = base(t::CREAKING);
        let free = VisualState::object(&base, old(), true);
        assert!(display_fire_animation(t::CREAKING, &free));
        let bound = VisualState {
            heart_bound: true,
            ..free
        };
        assert!(!display_fire_animation(t::CREAKING, &bound));
    }

    #[test]
    fn carts_burn_only_on_their_local_lava_timer() {
        for kind in [
            t::MINECART,
            t::CHEST_MINECART,
            t::COMMAND_BLOCK_MINECART,
            t::FURNACE_MINECART,
            t::HOPPER_MINECART,
            t::SPAWNER_MINECART,
            t::TNT_MINECART,
        ] {
            let base = base(kind);
            let flagged = VisualState {
                fire_ticks: 40,
                ..VisualState::object(&base, old(), true)
            };
            assert!(!display_fire_animation(kind, &flagged), "{kind:?}");
            let lava = VisualState {
                cart_fire_ticks: 300,
                ..VisualState::object(&base, old(), false)
            };
            assert!(display_fire_animation(kind, &lava), "{kind:?}");
        }
    }

    #[test]
    fn spectators_and_fire_proof_stacks_show_no_flames() {
        let player = base(t::PLAYER);
        let spectator = VisualState {
            spectator: true,
            fire_ticks: 20,
            ..VisualState::object(&player, old(), true)
        };
        assert!(!display_fire_animation(t::PLAYER, &spectator));
        let item = base(t::ITEM);
        let netherite = VisualState {
            stack_burns: false,
            ..VisualState::object(&item, old(), true)
        };
        assert!(!display_fire_animation(t::ITEM, &netherite));
        let paper = VisualState {
            stack_burns: true,
            ..netherite
        };
        assert!(display_fire_animation(t::ITEM, &paper));
    }

    #[test]
    fn invisible_mobs_cast_no_shadow() {
        use sunrise_sim::mobs::MobSyncedWork;
        let mut test_level = sunrise_sim::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let kind = sunrise_sim::mobs::sensor_scan_tests::kind();
        let shadow = |m: &Mob, base: &EntityBase, synced: &MobSyncedWork| {
            let state = VisualState::mob(base, old(), m, synced.read(), None, false);
            shadow_style(m.kind.type_key, &state)
        };
        let seen = Mob::new(kind.clone(), 0.0);
        let seen_base = base(seen.kind.type_key);
        let seen_synced = MobSyncedWork::for_mob(&seen, None);
        assert_eq!(shadow(&seen, &seen_base, &seen_synced), Some((0.7, 1.0)));
        // A server's invisible mob: shared flag 0x20.
        let flagged = Mob::new(kind.clone(), 0.0);
        let mut flagged_synced = MobSyncedWork::for_mob(&flagged, None);
        flagged_synced.set_invisible(true);
        assert_eq!(shadow(&flagged, &seen_base, &flagged_synced), None);
        // One ticked here with the Invisibility effect.
        let mut potion = Mob::new(kind, 0.0);
        let mut potion_base = base(potion.kind.type_key);
        let mut potion_synced = MobSyncedWork::for_mob(&potion, None);
        potion.add_effect(&mut potion_synced, "minecraft:invisibility", 600, 0);
        sunrise_sim::mobs::ai::tick_effects(
            &mut potion,
            &mut potion_base,
            &mut potion_synced,
            sunrise_sim::test_resources::server_loop_context(),
            level,
            None,
        );
        // `Entity.isInvisible` reads flag 5 only; `updateDirtyEffects` writes it server-side before the sync.
        assert_eq!(
            shadow(&potion, &potion_base, &potion_synced),
            Some((0.7, 1.0))
        );
        potion_synced.set_invisible(potion.has_effect("minecraft:invisibility"));
        assert_eq!(shadow(&potion, &potion_base, &potion_synced), None);
    }

    #[test]
    fn the_renderer_offset_is_sampled_once_per_frame() {
        let mut frame = SlotColumn::default();
        let key = EntityKey::from_parts(3, 1);
        let samples = std::cell::Cell::new(0);
        let sample = || {
            samples.set(samples.get() + 1);
            Vec3::new(0.01 * f64::from(samples.get()), 0.0, -0.02)
        };
        let model = sampled_once(&mut frame, key, sample);
        let flames = sampled_once(&mut frame, key, sample);
        let shadow = sampled_once(&mut frame, key, sample);
        assert_eq!((flames, shadow), (model, model));
        assert_eq!(samples.get(), 1);
        frame.clear();
        assert_ne!(sampled_once(&mut frame, key, sample), model);
        assert_eq!(samples.get(), 2);
    }

    #[test]
    fn a_creepy_endermans_one_offset_moves_its_model_shadow_and_flames() {
        use sunrise_client::mobs::render::{origin_transform, sample_render_offset};
        let mut kind = (*sunrise_sim::mobs::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:enderman".into();
        kind.species = Species::Enderman;
        let mut m = Mob::new(std::sync::Arc::new(kind), 0.0);
        m.extra.flag = true;
        m.extra.model_scale = 1.0;
        let base = base(t::ENDERMAN);
        let (key, alpha) = (base.key(), 0.25_f32);
        let mut frame = SlotColumn::default();
        let samples = std::cell::Cell::new(0);
        let mut sample = || {
            sampled_once(&mut frame, key, || {
                samples.set(samples.get() + 1);
                sample_render_offset(&m, &base, alpha)
            })
        };
        let model = sample();
        let (shadow, flames) = (sample(), sample());
        assert_eq!(samples.get(), 1);
        assert!(model.x != 0.0 && model.z != 0.0, "{model:?}");
        let origin = origin_transform(&base, old(), alpha, glam::DVec3::ZERO, model).w_axis;
        assert_eq!(origin.truncate(), model.as_vec3());
        let state = VisualState {
            render_offset: Vec3::new(shadow.x, shadow.y, shadow.z),
            ..VisualState::object(&base, old(), false)
        };
        let lit = Vec3::new(flames.x, flames.y, flames.z);
        assert_eq!(shadow_offset(t::ENDERMAN, &state), lit);
        assert_eq!(state.flame_at(f64::from(alpha)), lit);
    }

    #[test]
    fn runtime_fire_burns_until_the_local_timer_runs_out() {
        let mut zombie = base(t::ZOMBIE);
        assert!(!display_fire_animation(
            t::ZOMBIE,
            &VisualState::object(&zombie, old(), false)
        ));
        zombie.fire_ticks = 1;
        assert!(display_fire_animation(
            t::ZOMBIE,
            &VisualState::object(&zombie, old(), false)
        ));
        zombie.fire_ticks = 0;
        assert!(!display_fire_animation(
            t::ZOMBIE,
            &VisualState::object(&zombie, old(), false)
        ));
        assert!(display_fire_animation(
            t::ZOMBIE,
            &VisualState::object(&zombie, old(), true)
        ));
    }

    #[test]
    fn a_synced_invisible_mob_burns_without_a_shadow() {
        use sunrise_sim::mobs::MobSyncedWork;
        let m = Mob::new(sunrise_sim::mobs::sensor_scan_tests::kind(), 0.0);
        let body = base(m.kind.type_key);
        let mut synced = MobSyncedWork::for_mob(&m, None);
        synced.set_invisible(true);
        let state = VisualState::mob(&body, old(), &m, synced.read(), None, true);
        assert!(display_fire_animation(m.kind.type_key, &state));
        assert_eq!(shadow_style(m.kind.type_key, &state), None);
        synced.set_invisible(false);
        let state = VisualState::mob(&body, old(), &m, synced.read(), None, true);
        assert!(shadow_style(m.kind.type_key, &state).is_some());
    }

    #[test]
    fn a_cart_lit_by_its_lava_tick_shows_flames() {
        use crate::game::client_side::minecarts_client::ignite_in_lava;
        use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart};
        let mut cart = Minecart::new(CartKind::Rideable, Vec3::ZERO);
        cart.first_tick = false;
        let body = base(t::MINECART);
        let state = |cart: &Minecart| VisualState {
            cart_fire_ticks: cart.fire_ticks,
            ..VisualState::object(&body, old(), false)
        };
        ignite_in_lava(&mut cart, 0.0);
        assert!(!display_fire_animation(t::MINECART, &state(&cart)));
        ignite_in_lava(&mut cart, 0.5);
        assert!(display_fire_animation(t::MINECART, &state(&cart)));
    }

    #[test]
    fn babies_cast_their_age_scaled_shadow() {
        let baby = |kind| {
            let base = base(kind);
            let state = VisualState {
                baby: true,
                ..VisualState::object(&base, old(), false)
            };
            shadow_style(kind, &state).map(|(radius, _)| radius)
        };
        assert_eq!(baby(t::COW), Some(0.7 * 0.5));
        assert_eq!(baby(t::VILLAGER), Some(0.5 * 0.5 * 0.5));
        assert_eq!(baby(t::STRIDER), Some(0.5 * 0.5 * 0.5));
        assert_eq!(baby(t::GOAT), Some(0.7 * 0.55));
        assert_eq!(baby(t::CAMEL_HUSK), Some(0.7 * 0.6));
        assert_eq!(baby(t::DOLPHIN), Some(0.7 * 0.65));
        assert_eq!(baby(t::HAPPY_GHAST), Some(2.0 * 0.2375));
        assert_eq!(baby(t::TURTLE), Some(0.7 * 0.3 * 0.83));
    }

    #[test]
    fn scaled_players_cast_a_scaled_shadow() {
        let scaled = |kind, scale| {
            let base = base(kind);
            let state = VisualState {
                scale,
                baby: true,
                ..VisualState::object(&base, old(), false)
            };
            shadow_style(kind, &state).map(|(radius, _)| radius)
        };
        assert_eq!(scaled(t::PLAYER, 2.0), Some(1.0));
        assert_eq!(scaled(t::MANNEQUIN, 0.25), Some(0.125));
        assert_eq!(scaled(t::ZOMBIE, 2.0), Some(0.5));
    }

    #[test]
    fn content_renderers_scale_their_own_shadow() {
        let base = base(t::ZOMBIE);
        let custom = VisualState {
            renderer_shadow: Some((0.4, 0.6)),
            scale: 2.0,
            ..VisualState::object(&base, old(), false)
        };
        assert_eq!(shadow_style(t::ZOMBIE, &custom), Some((0.8, 0.6)));
        let zero = VisualState {
            renderer_shadow: Some((0.0, 1.0)),
            ..custom
        };
        assert_eq!(shadow_style(t::ZOMBIE, &zero), None);
        let cube = VisualState {
            template: Some(t::SLIME),
            size: 4,
            ..custom
        };
        assert_eq!(shadow_style(t::ZOMBIE, &cube), Some((1.0, 1.0)));
        let puffer = VisualState {
            template: Some(t::PUFFERFISH),
            size: 2,
            ..custom
        };
        assert_eq!(shadow_style(t::ZOMBIE, &puffer), Some((0.3, 1.0)));
        let baby = |template| {
            let state = VisualState {
                template: Some(template),
                baby: true,
                scale: 1.0,
                ..custom
            };
            shadow_style(t::ZOMBIE, &state)
        };
        assert_eq!(baby(t::CAMEL), Some((0.4 * 0.6, 0.6)));
        assert_eq!(baby(t::TURTLE), Some((0.4 * 0.3 * 0.83, 0.6)));
        assert_eq!(baby(t::STRIDER), Some((0.4 * 0.5 * 0.5, 0.6)));
        assert_eq!(species_kind(Species::Camel), Some(t::CAMEL));
        assert_eq!(species_kind(Species::Pufferfish), Some(t::PUFFERFISH));
    }

    #[test]
    fn a_crouching_avatars_offset_moves_its_flames_not_its_shadow() {
        let player = base(t::PLAYER);
        let state = VisualState {
            render_offset: avatar_offset(t::PLAYER, 2.0, true),
            ..VisualState::object(&player, old(), false)
        };
        assert_eq!(state.flame_at(1.0), Vec3::new(0.0, -0.25, 0.0));
        assert_eq!(shadow_offset(t::PLAYER, &state), Vec3::ZERO);
        assert_eq!(avatar_offset(t::ZOMBIE, 2.0, true), Vec3::ZERO);
        let cart = base(t::MINECART);
        let moved = VisualState {
            render_offset: Vec3::new(0.5, 0.0, 0.0),
            ..VisualState::object(&cart, old(), false)
        };
        assert_eq!(shadow_offset(t::MINECART, &moved), Vec3::new(0.5, 0.0, 0.0));
    }
}
