//! Initial block-survival rules over version-bound definitions and world queries.
//! Unsupported definitions remain explicit; survival is not inferred from shape.
use crate::{
    block_collision::{BlockCollisionRegistry, CollisionQueryError, DynamicCollisionWorld},
    block_properties::{BlockPropertiesRegistry, BlockProperty, BoundBlockProperty},
    block_support::{BlockSupportRegistry, SupportQueryError, SupportType},
    compression::invalid,
    fluid::{FluidKind, FluidState},
    native_survival_hooks::SurvivalAnswer,
    registry::{BlockRegistry, BlockStateId},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
};
use sunrise_core::geometry::Direction;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SurvivalRule {
    Fire,
    Cactus,
    Path,
    Mushroom,
    Multiface,
    Vine,
    HangingMoss,
    SnowLayer,
    SeaPickle,
    Bell,
    GrowingPlant,
    MangrovePropagule,
    Speleothem,
    Scaffolding,
    PistonHead,
    ChorusPlant,
    ChorusFlower,
    PitcherCrop,
    SugarCane,
    LilyPad,
    Frogspawn,
    SporeBlossom,
    SmallDripleaf,
    TallSeagrass,
    BigDripleaf,
    BigDripleafStem,
    Farmland,
    Cocoa,
    Crop,
    DoublePlant,
    Door,
    TagBelow(String),
    CactusFlower,
    Seagrass,
    BubbleColumn,
    RedstoneWire,
    Always,
    SolidBelow,
    SolidBehind,
    NonAirBelow,
    MossCarpet,
    CenterBelow,
    Lantern,
    FullAbove,
    FullBehind,
    RigidOrCenterBelow,
    RigidBelow,
    FullBelow,
    CenterAbove,
    FaceAttached,
    SupportsBamboo,
}
/// Version-specific definition inputs, independent of evaluated survival results.
#[derive(Clone, Debug, Default)]
pub struct SurvivalDefinitions {
    pub rules: BTreeMap<String, SurvivalRule>, // LOOKUP
    pub ignition_odds: BTreeMap<String, i32>,  // LOOKUP
    pub fence_gates: BTreeSet<String>,         // LOOKUP
    /// Blocks of `VegetationBlock`'s class: a `TagBelow` rule of theirs is a `mayPlaceOn`.
    pub vegetation: BTreeSet<String>, // LOOKUP
    /// Mod blocks declaring vegetation rules whatever their template: `VegetationBlock`'s rule replaces the one in `rules`.
    pub declared_vegetation: BTreeSet<String>, // LOOKUP
}
#[derive(Clone, Copy)]
enum Rule {
    Fire,
    Cactus,
    Path,
    Mushroom,
    Multiface(u8),
    Vine(u8),
    HangingMoss,
    SnowLayer,
    SeaPickle,
    GrowingPlant {
        head: BlockStateId,
        body: BlockStateId,
        direction: Direction,
        kelp: bool,
    },
    MangrovePropagule(bool),
    Speleothem(Direction),
    Scaffolding,
    PistonHead {
        direction: Direction,
        sticky: bool,
    },
    ChorusPlant,
    ChorusFlower,
    PitcherCrop(bool),
    SugarCane,
    LilyPad,
    Frogspawn,
    SporeBlossom,
    SmallDripleaf(bool),
    TallSeagrass(bool),
    BigDripleaf,
    BigDripleafStem,
    Farmland,
    Cocoa(Direction),
    Crop,
    DoublePlant(bool),
    Door(bool),
    TagBelow {
        tag: usize,
        /// Whether the tag is a plant's `mayPlaceOn`, which its soil and its Parts answer first.
        plant: bool,
    },
    CactusFlower,
    Seagrass,
    BubbleColumn,
    RedstoneWire,
    Always,
    Solid(Direction),
    NonAirBelow,
    MossCarpet(bool),
    Support {
        face: Direction,
        kind: SupportType,
        center_restriction: bool,
    },
    RigidOrCenterBelow,
    SupportsBamboo,
}
pub trait SurvivalWorld: DynamicCollisionWorld {
    fn fluid_state(&mut self, position: [i32; 3]) -> Result<FluidState, Self::Error>;
    fn raw_brightness(&mut self, position: [i32; 3], sky_darken: i32) -> Result<i32, Self::Error>;
    fn block_state(&mut self, position: [i32; 3]) -> Result<BlockStateId, Self::Error>;
    /// Whether a mod's Part may answer a survival question here; if not (the default), none of the questions below is asked.
    #[inline]
    fn asks_parts(&mut self) -> bool {
        false
    }
    /// Whether a mod's Part may answer `can_sustain_plant` here; when false, soil-only ground reads are skipped.
    #[inline]
    fn asks_can_sustain_plant(&mut self) -> bool {
        self.asks_parts()
    }
    /// `BlockState.canSurvive` of the candidate `state` at `position`, before its own rule.
    fn part_can_survive(&mut self, _state: BlockStateId, _position: [i32; 3]) -> SurvivalAnswer {
        SurvivalAnswer::Unanswered
    }
    /// `IBlockExtension.canSustainPlant` of `ground` at `ground_position` for `state` on `ground`'s `facing` side.
    fn part_can_sustain_plant(
        &mut self,
        _state: BlockStateId,
        _ground: BlockStateId,
        _ground_position: [i32; 3],
        _facing: Direction,
    ) -> SurvivalAnswer {
        SurvivalAnswer::Unanswered
    }
    /// `VegetationBlock.mayPlaceOn` of the plant `state`, once its soil left it the decision.
    fn part_may_place_on(
        &mut self,
        _state: BlockStateId,
        _ground: BlockStateId,
        _ground_position: [i32; 3],
    ) -> SurvivalAnswer {
        SurvivalAnswer::Unanswered
    }
}
#[derive(Debug)]
pub enum SurvivalError<E> {
    World(E),
    Support(SupportQueryError<E>),
    Collision(CollisionQueryError<E>),
    Registry(io::Error),
    Unsupported(BlockStateId),
}
impl<E: std::fmt::Display> std::fmt::Display for SurvivalError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::World(e) => e.fmt(f),
            Self::Support(e) => e.fmt(f),
            Self::Collision(e) => e.fmt(f),
            Self::Registry(e) => e.fmt(f),
            Self::Unsupported(id) => write!(f, "unsupported block survival state {}", id.0),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for SurvivalError<E> {}
/// A content mod's block whose states can't take the rule its template gave
/// it (a growing-plant family vanilla doesn't have, a property it lacks) gets
/// no rule, named once in the log, as a condition vanilla doesn't know: one
/// block doesn't stop every world from starting (#12428). Vanilla's own rules
/// stay strict.
fn rule_or_skip(
    name: &str,
    built: io::Result<Rule>,
    skipped: &mut BTreeSet<String>, // LOOKUP
) -> io::Result<Option<Rule>> {
    match built {
        Ok(rule) => Ok(Some(rule)),
        Err(e) if !name.starts_with("minecraft:") => {
            if skipped.insert(name.to_owned()) {
                log::warn!("{name} has no block survival rule: {e}");
            }
            Ok(None)
        }
        Err(e) => Err(e),
    }
}
pub struct BlockSurvivalRegistry<'r> {
    registry: &'r BlockRegistry,
    support: Arc<BlockSupportRegistry<'r>>,
    collision: Arc<BlockCollisionRegistry<'r>>,
    solid: BoundBlockProperty,
    liquid: BoundBlockProperty,
    solid_render: BoundBlockProperty,
    flammable: BTreeSet<BlockStateId>,               // LOOKUP
    fence_gates: BTreeSet<BlockStateId>,             // LOOKUP
    cactus_support: BTreeSet<BlockStateId>,          // LOOKUP
    mushroom_light_override: BTreeSet<BlockStateId>, // LOOKUP
    rules: Vec<Option<Rule>>,
    unstable_bottom_center: BTreeSet<BlockStateId>, // LOOKUP
    supports_bamboo: BTreeSet<BlockStateId>,        // LOOKUP
    bound_tags: Vec<BTreeSet<BlockStateId>>,        // LOOKUP
    cactus_flower: BTreeSet<BlockStateId>,          // LOOKUP
    no_seagrass: BTreeSet<BlockStateId>,            // LOOKUP
    vegetation: BTreeSet<BlockStateId>,             // LOOKUP
    dripleaf: BTreeSet<BlockStateId>,               // LOOKUP
    maintains_farmland: BTreeSet<BlockStateId>,     // LOOKUP
    cocoa: BTreeSet<BlockStateId>,                  // LOOKUP
    crops: BTreeSet<BlockStateId>,                  // LOOKUP
    no_snow: BTreeSet<BlockStateId>,                // LOOKUP
    snow_override: BTreeSet<BlockStateId>,          // LOOKUP
    mangrove: BTreeSet<BlockStateId>,               // LOOKUP
    hanging_mangrove: BTreeSet<BlockStateId>,       // LOOKUP
    no_kelp: BTreeSet<BlockStateId>,                // LOOKUP
    chorus_plant: BTreeSet<BlockStateId>,           // LOOKUP
    chorus_flower: BTreeSet<BlockStateId>,          // LOOKUP
    lily_pad: BTreeSet<BlockStateId>,               // LOOKUP
    frogspawn: BTreeSet<BlockStateId>,              // LOOKUP
    small_dripleaf: BTreeSet<BlockStateId>,         // LOOKUP
    sugar_cane: BTreeSet<BlockStateId>,             // LOOKUP
    sugar_cane_adjacent: BTreeSet<BlockStateId>,    // LOOKUP
    fluid_tags: [crate::fluid::FluidSet; 5],
    bubble_up: BTreeSet<BlockStateId>,   // LOOKUP
    bubble_down: BTreeSet<BlockStateId>, // LOOKUP
}
impl<'r> BlockSurvivalRegistry<'r> {
    pub fn new(
        registry: &'r BlockRegistry,
        properties: &BlockPropertiesRegistry<'r>,
        support: Arc<BlockSupportRegistry<'r>>,
        collision: Arc<BlockCollisionRegistry<'r>>,
        definitions: &SurvivalDefinitions,
        tags: &BTreeMap<String, Vec<String>>,       // LOOKUP
        fluid_tags: &BTreeMap<String, Vec<String>>, // LOOKUP
    ) -> io::Result<Self> {
        if !std::ptr::eq(registry, properties.registry())
            || !std::ptr::eq(registry, support.registry())
            || !std::ptr::eq(registry, collision.registry())
        {
            return Err(invalid("survival inputs use different registries"));
        }
        for name in definitions
            .rules
            .keys()
            .chain(definitions.ignition_odds.keys()) // ORDER-FREE: sorted keys
            // ORDER-FREE: any unknown name gives the same error
            .chain(definitions.fence_gates.iter())
        {
            if registry.default_state(name).is_none() {
                return Err(invalid("unknown block survival definition"));
            }
        }
        let mut rules = Vec::with_capacity(registry.len());
        let mut skipped = BTreeSet::new(); // LOOKUP
        let mut tag_names = Vec::<String>::new();
        let mut tag_indices = BTreeMap::<String, usize>::new(); // LOOKUP
        for id in 0..registry.len() {
            let state = registry.state(BlockStateId(id as u32)).unwrap();
            let mut bind_tag = |name: &str| {
                *tag_indices.entry(name.to_owned()).or_insert_with(|| {
                    tag_names.push(name.to_owned());
                    tag_names.len() - 1
                })
            };
            if definitions.declared_vegetation.contains(&state.name) {
                rules.push(Some(Rule::TagBelow {
                    tag: bind_tag("minecraft:supports_vegetation"),
                    plant: true,
                }));
                continue;
            }
            let Some(rule) = definitions.rules.get(&state.name) else {
                rules.push(None);
                continue;
            };
            let property = |name: &str| {
                state
                    .properties
                    .get(name)
                    .map(String::as_str)
                    .ok_or_else(|| invalid("missing survival property"))
            };
            let facing = || -> io::Result<Direction> {
                match property("facing")? {
                    "down" => Ok(Direction::Down),
                    "up" => Ok(Direction::Up),
                    "north" => Ok(Direction::North),
                    "south" => Ok(Direction::South),
                    "west" => Ok(Direction::West),
                    "east" => Ok(Direction::East),
                    _ => Err(invalid("invalid survival facing")),
                }
            };
            let boolean = |name: &str| -> io::Result<bool> {
                match property(name)? {
                    "true" => Ok(true),
                    "false" => Ok(false),
                    _ => Err(invalid("invalid survival boolean")),
                }
            };
            let upper_half = || -> io::Result<bool> {
                match property("half")? {
                    "upper" => Ok(true),
                    "lower" => Ok(false),
                    _ => Err(invalid("invalid survival half")),
                }
            };
            let full = |face| Rule::Support {
                face,
                kind: SupportType::Full,
                center_restriction: false,
            };
            let faces = || -> io::Result<u8> {
                let mut mask = 0;
                for direction in Direction::ALL {
                    if state.properties.contains_key(direction_name(direction))
                        && boolean(direction_name(direction))?
                    {
                        mask |= 1 << direction as u8;
                    }
                }
                Ok(mask)
            };
            let built = (|| -> io::Result<Rule> {
                Ok(match rule {
                    SurvivalRule::Fire => Rule::Fire,
                    SurvivalRule::Cactus => Rule::Cactus,
                    SurvivalRule::Path => Rule::Path,
                    SurvivalRule::Mushroom => Rule::Mushroom,
                    SurvivalRule::Multiface => Rule::Multiface(faces()?),
                    SurvivalRule::Vine => Rule::Vine(faces()?),
                    SurvivalRule::HangingMoss => Rule::HangingMoss,
                    SurvivalRule::SnowLayer => Rule::SnowLayer,
                    SurvivalRule::SeaPickle => Rule::SeaPickle,
                    SurvivalRule::Bell => {
                        let (face, kind, center_restriction) = match property("attachment")? {
                            "floor" => (Direction::Up, SupportType::Full, false),
                            "ceiling" => (Direction::Down, SupportType::Center, true),
                            "single_wall" | "double_wall" => {
                                (facing()?.opposite(), SupportType::Full, false)
                            }
                            _ => return Err(invalid("invalid bell attachment")),
                        };
                        Rule::Support {
                            face,
                            kind,
                            center_restriction,
                        }
                    }
                    SurvivalRule::GrowingPlant => {
                        let (head, body, direction, kelp) = match state.name.as_str() {
                            "minecraft:kelp" | "minecraft:kelp_plant" => (
                                "minecraft:kelp",
                                "minecraft:kelp_plant",
                                Direction::Up,
                                true,
                            ),
                            "minecraft:cave_vines" | "minecraft:cave_vines_plant" => (
                                "minecraft:cave_vines",
                                "minecraft:cave_vines_plant",
                                Direction::Down,
                                false,
                            ),
                            "minecraft:twisting_vines" | "minecraft:twisting_vines_plant" => (
                                "minecraft:twisting_vines",
                                "minecraft:twisting_vines_plant",
                                Direction::Up,
                                false,
                            ),
                            "minecraft:weeping_vines" | "minecraft:weeping_vines_plant" => (
                                "minecraft:weeping_vines",
                                "minecraft:weeping_vines_plant",
                                Direction::Down,
                                false,
                            ),
                            _ => return Err(invalid("unknown growing plant family")),
                        };
                        Rule::GrowingPlant {
                            head: registry
                                .default_state(head)
                                .ok_or_else(|| invalid("missing growing plant head"))?,
                            body: registry
                                .default_state(body)
                                .ok_or_else(|| invalid("missing growing plant body"))?,
                            direction,
                            kelp,
                        }
                    }
                    SurvivalRule::MangrovePropagule => Rule::MangrovePropagule(boolean("hanging")?),
                    SurvivalRule::Speleothem => {
                        Rule::Speleothem(match property("vertical_direction")? {
                            "up" => Direction::Up,
                            "down" => Direction::Down,
                            _ => return Err(invalid("invalid speleothem direction")),
                        })
                    }
                    SurvivalRule::Scaffolding => Rule::Scaffolding,
                    SurvivalRule::PistonHead => Rule::PistonHead {
                        direction: facing()?,
                        sticky: match property("type")? {
                            "normal" => false,
                            "sticky" => true,
                            _ => return Err(invalid("invalid piston head type")),
                        },
                    },
                    SurvivalRule::ChorusPlant => Rule::ChorusPlant,
                    SurvivalRule::ChorusFlower => Rule::ChorusFlower,
                    SurvivalRule::PitcherCrop => Rule::PitcherCrop(upper_half()?),
                    SurvivalRule::SugarCane => Rule::SugarCane,
                    SurvivalRule::LilyPad => Rule::LilyPad,
                    SurvivalRule::Frogspawn => Rule::Frogspawn,
                    SurvivalRule::SporeBlossom => Rule::SporeBlossom,
                    SurvivalRule::SmallDripleaf => Rule::SmallDripleaf(upper_half()?),
                    SurvivalRule::TallSeagrass => Rule::TallSeagrass(upper_half()?),
                    SurvivalRule::BigDripleaf => Rule::BigDripleaf,
                    SurvivalRule::BigDripleafStem => Rule::BigDripleafStem,
                    SurvivalRule::Farmland => Rule::Farmland,
                    SurvivalRule::Cocoa => Rule::Cocoa(facing()?),
                    SurvivalRule::Crop => Rule::Crop,
                    SurvivalRule::DoublePlant => Rule::DoublePlant(upper_half()?),
                    SurvivalRule::Door => Rule::Door(upper_half()?),
                    SurvivalRule::TagBelow(name) => Rule::TagBelow {
                        tag: bind_tag(name),
                        plant: definitions.vegetation.contains(&state.name),
                    },
                    SurvivalRule::CactusFlower => Rule::CactusFlower,
                    SurvivalRule::Seagrass => Rule::Seagrass,
                    SurvivalRule::BubbleColumn => Rule::BubbleColumn,
                    SurvivalRule::RedstoneWire => Rule::RedstoneWire,
                    SurvivalRule::Always => Rule::Always,
                    SurvivalRule::SolidBelow => Rule::Solid(Direction::Down),
                    SurvivalRule::SolidBehind => Rule::Solid(facing()?.opposite()),
                    SurvivalRule::NonAirBelow => Rule::NonAirBelow,
                    SurvivalRule::MossCarpet => Rule::MossCarpet(boolean("bottom")?),
                    SurvivalRule::CenterBelow => Rule::Support {
                        face: Direction::Up,
                        kind: SupportType::Center,
                        center_restriction: true,
                    },
                    SurvivalRule::Lantern => Rule::Support {
                        face: if boolean("hanging")? {
                            Direction::Down
                        } else {
                            Direction::Up
                        },
                        kind: SupportType::Center,
                        center_restriction: true,
                    },
                    SurvivalRule::FullAbove => full(Direction::Down),
                    SurvivalRule::FullBehind => full(facing()?),
                    SurvivalRule::RigidOrCenterBelow => Rule::RigidOrCenterBelow,
                    SurvivalRule::RigidBelow => Rule::Support {
                        face: Direction::Up,
                        kind: SupportType::Rigid,
                        center_restriction: false,
                    },
                    SurvivalRule::FullBelow => full(Direction::Up),
                    SurvivalRule::CenterAbove => Rule::Support {
                        face: Direction::Down,
                        kind: SupportType::Center,
                        center_restriction: false,
                    },
                    SurvivalRule::FaceAttached => full(match property("face")? {
                        "floor" => Direction::Up,
                        "ceiling" => Direction::Down,
                        "wall" => facing()?,
                        _ => return Err(invalid("invalid attachment face")),
                    }),
                    SurvivalRule::SupportsBamboo => Rule::SupportsBamboo,
                })
            })();
            rules.push(rule_or_skip(&state.name, built, &mut skipped)?);
        }
        let tag_states = |name: &str| -> io::Result<BTreeSet<BlockStateId>> {
            let names = tags
                .get(name)
                .into_iter()
                .flatten()
                .collect::<BTreeSet<_>>();
            for name in &names {
                if registry.default_state(name).is_none() {
                    return Err(invalid("unknown survival tag member"));
                }
            }
            Ok((0..registry.len())
                .map(|i| BlockStateId(i as u32))
                .filter(|id| names.contains(&registry.state(*id).unwrap().name))
                .collect())
        };
        let fluid_tag = |name: &str| -> io::Result<crate::fluid::FluidSet> {
            fluid_tags
                .get(name)
                .into_iter()
                .flatten()
                .map(|name| {
                    FluidKind::from_name(name)
                        .ok_or_else(|| invalid("unknown survival fluid tag member"))
                })
                .collect()
        };
        Ok(Self {
            registry,
            support,
            collision,
            solid: properties.bind(BlockProperty::Solid),
            liquid: properties.bind(BlockProperty::Liquid),
            solid_render: properties.bind(BlockProperty::SolidRender),
            flammable: (0..registry.len())
                .map(|i| BlockStateId(i as u32))
                .filter(|id| {
                    let state = registry.state(*id).unwrap();
                    definitions
                        .ignition_odds
                        .get(&state.name)
                        .is_some_and(|value| *value > 0)
                        && state
                            .properties
                            .get("waterlogged")
                            .is_none_or(|value| value != "true")
                })
                .collect(),
            fence_gates: (0..registry.len())
                .map(|i| BlockStateId(i as u32))
                .filter(|id| {
                    definitions
                        .fence_gates
                        .contains(&registry.state(*id).unwrap().name)
                })
                .collect(),
            cactus_support: tag_states("minecraft:supports_cactus")?,
            mushroom_light_override: tag_states("minecraft:overrides_mushroom_light_requirement")?,
            rules,
            unstable_bottom_center: tag_states("minecraft:unstable_bottom_center")?,
            supports_bamboo: tag_states("minecraft:supports_bamboo")?,
            bound_tags: tag_names
                .iter()
                .map(|name| tag_states(name))
                .collect::<io::Result<_>>()?,
            cactus_flower: tag_states("minecraft:support_override_cactus_flower")?,
            no_seagrass: tag_states("minecraft:cannot_support_seagrass")?,
            vegetation: tag_states("minecraft:supports_vegetation")?,
            dripleaf: tag_states("minecraft:supports_big_dripleaf")?,
            maintains_farmland: tag_states("minecraft:maintains_farmland")?,
            cocoa: tag_states("minecraft:supports_cocoa")?,
            crops: tag_states("minecraft:supports_crops")?,
            no_snow: tag_states("minecraft:cannot_support_snow_layer")?,
            snow_override: tag_states("minecraft:support_override_snow_layer")?,
            mangrove: tag_states("minecraft:supports_mangrove_propagule")?,
            hanging_mangrove: tag_states("minecraft:supports_hanging_mangrove_propagule")?,
            no_kelp: tag_states("minecraft:cannot_support_kelp")?,
            chorus_plant: tag_states("minecraft:supports_chorus_plant")?,
            chorus_flower: tag_states("minecraft:supports_chorus_flower")?,
            lily_pad: tag_states("minecraft:supports_lily_pad")?,
            frogspawn: tag_states("minecraft:supports_frogspawn")?,
            small_dripleaf: tag_states("minecraft:supports_small_dripleaf")?,
            sugar_cane: tag_states("minecraft:supports_sugar_cane")?,
            sugar_cane_adjacent: tag_states("minecraft:supports_sugar_cane_adjacently")?,
            fluid_tags: [
                fluid_tag("minecraft:water")?,
                fluid_tag("minecraft:supports_lily_pad")?,
                fluid_tag("minecraft:supports_frogspawn")?,
                fluid_tag("minecraft:supports_sugar_cane_adjacently")?,
                fluid_tag("minecraft:lava")?,
            ],
            bubble_up: tag_states("minecraft:enables_bubble_column_push_up")?,
            bubble_down: tag_states("minecraft:enables_bubble_column_drag_down")?,
        })
    }
    fn read<W: SurvivalWorld>(
        &self,
        world: &mut W,
        position: [i32; 3],
    ) -> Result<BlockStateId, SurvivalError<W::Error>> {
        let state = world.block_state(position).map_err(SurvivalError::World)?;
        if self.registry.state(state).is_none() {
            return Err(SurvivalError::Registry(invalid(
                "world survival state outside registry",
            )));
        }
        Ok(state)
    }
    fn support<W: SurvivalWorld>(
        &self,
        world: &mut W,
        position: [i32; 3],
        face: Direction,
        kind: SupportType,
        center_restriction: bool,
    ) -> Result<bool, SurvivalError<W::Error>> {
        let state = self.read(world, position)?;
        if center_restriction
            && face == Direction::Down
            && self.unstable_bottom_center.contains(&state)
        {
            return Ok(false);
        }
        self.support
            .is_face_sturdy(world, state, position, face, kind)
            .map_err(SurvivalError::Support)
    }
    /// `SeagrassBlock.mayPlaceOn`, which tall seagrass shares.
    fn supports_seagrass<W: SurvivalWorld>(
        &self,
        world: &mut W,
        ground: BlockStateId,
        at: [i32; 3],
    ) -> Result<bool, SurvivalError<W::Error>> {
        Ok(self
            .support
            .is_face_sturdy(world, ground, at, Direction::Up, SupportType::Full)
            .map_err(SurvivalError::Support)?
            && !self.no_seagrass.contains(&ground))
    }
    fn is_air(&self, state: BlockStateId) -> bool {
        matches!(
            self.registry.state(state).unwrap().name.as_str(),
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        )
    }
    fn face_property(&self, state: BlockStateId, direction: Direction) -> bool {
        self.registry
            .state(state)
            .unwrap()
            .properties
            .get(direction_name(direction))
            .is_some_and(|value| value == "true")
    }
    /// Native multiface attachment at a candidate position, testing support
    /// first and then empty-context collision on the neighbor's opposite face.
    pub fn can_attach_to<W: SurvivalWorld>(
        &self,
        world: &mut W,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, SurvivalError<W::Error>> {
        let step = direction.normal();
        let at = std::array::from_fn(|i| position[i].wrapping_add(step[i]));
        let neighbor = self.read(world, at)?;
        self.can_attach(world, neighbor, at, direction)
    }
    fn can_attach<W: SurvivalWorld>(
        &self,
        world: &mut W,
        neighbor: BlockStateId,
        at: [i32; 3],
        direction: Direction,
    ) -> Result<bool, SurvivalError<W::Error>> {
        let face = direction.opposite();
        if self
            .support
            .is_face_sturdy(world, neighbor, at, face, SupportType::Full)
            .map_err(SurvivalError::Support)?
        {
            return Ok(true);
        }
        let shape = self
            .collision
            .collision_shape(world, neighbor, at)
            .map_err(SurvivalError::Collision)?;
        SupportType::Full
            .is_supporting(&shape, face)
            .map_err(|error| SurvivalError::Registry(invalid(error.to_string())))
    }
    fn is_named(&self, state: BlockStateId, name: &str) -> bool {
        self.registry.state(state).unwrap().name == name
    }
    fn same_block(&self, first: BlockStateId, second: BlockStateId) -> bool {
        self.registry.state(first).unwrap().name == self.registry.state(second).unwrap().name
    }
    fn scaffold_distance(&self, state: BlockStateId) -> io::Result<Option<i32>> {
        if !self.is_named(state, "minecraft:scaffolding") {
            return Ok(None);
        }
        self.registry
            .state(state)
            .unwrap()
            .properties
            .get("distance")
            .and_then(|v| v.parse::<i32>().ok())
            .filter(|v| (0..=7).contains(v))
            .map(Some)
            .ok_or_else(|| invalid("invalid scaffolding distance"))
    }
    fn is_lower_half(&self, below: BlockStateId, candidate: BlockStateId) -> bool {
        let neighbor = self.registry.state(below).unwrap();
        neighbor.name == self.registry.state(candidate).unwrap().name
            && neighbor
                .properties
                .get("half")
                .is_some_and(|v| v == "lower")
    }
    fn fluid_matches(&self, tag: usize, fluid: FluidState) -> bool {
        self.fluid_tags[tag].contains(fluid.kind())
    }
    /// `BlockState.canSurvive`: the block's Part first (even for a state with no rule here), then the rule.
    pub fn can_survive<W: SurvivalWorld>(
        &self,
        world: &mut W,
        state: BlockStateId,
        position: [i32; 3],
    ) -> Result<bool, SurvivalError<W::Error>> {
        if world.asks_parts() && self.registry.state(state).is_some() {
            match world.part_can_survive(state, position) {
                SurvivalAnswer::Unanswered => {}
                SurvivalAnswer::Answer(survives) => return Ok(survives),
                SurvivalAnswer::Inert => return self.retains_block(world, state, position),
            }
        }
        let rule = self
            .rules
            .get(state.0 as usize)
            .ok_or_else(|| SurvivalError::Registry(invalid("survival candidate outside registry")))?
            .ok_or(SurvivalError::Unsupported(state))?;
        match rule {
            Rule::Fire => {
                let below = relative(position, Direction::Down);
                let neighbor = self.read(world, below)?;
                if self
                    .support
                    .is_face_sturdy(world, neighbor, below, Direction::Up, SupportType::Full)
                    .map_err(SurvivalError::Support)?
                {
                    return Ok(true);
                }
                for direction in Direction::ALL {
                    let neighbor = self.read(world, relative(position, direction))?;
                    if self.flammable.contains(&neighbor) {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Rule::Cactus => {
                for direction in [
                    Direction::North,
                    Direction::East,
                    Direction::South,
                    Direction::West,
                ] {
                    let at = relative(position, direction);
                    let neighbor = self.read(world, at)?;
                    if self.solid.contains(neighbor)
                        || self
                            .fluid_matches(4, world.fluid_state(at).map_err(SurvivalError::World)?)
                    {
                        return Ok(false);
                    }
                }
                let below_pos = relative(position, Direction::Down);
                let neighbor = self.read(world, below_pos)?;
                if let Some(s) = self.soil_below(world, state, position, neighbor, below_pos)? {
                    return Ok(s);
                }
                if !self.same_block(neighbor, state) && !self.cactus_support.contains(&neighbor) {
                    return Ok(false);
                }
                let above = self.read(world, relative(position, Direction::Up))?;
                Ok(!self.liquid.contains(above))
            }
            Rule::Path => {
                let above = self.read(world, relative(position, Direction::Up))?;
                Ok(!self.solid.contains(above) || self.fence_gates.contains(&above))
            }
            Rule::Mushroom => {
                let at = relative(position, Direction::Down);
                let below = self.read(world, at)?;
                let sustains = self.soil_below(world, state, position, below, at)?;
                if self.mushroom_light_override.contains(&below) {
                    return Ok(true);
                }
                if let Some(sustains) = sustains {
                    return Ok(sustains);
                }
                Ok(world
                    .raw_brightness(position, 0)
                    .map_err(SurvivalError::World)?
                    < 13
                    && self.plant_may_place_on(world, state, below, at, |_| {
                        Ok(self.solid_render.contains(below))
                    })?)
            }
            Rule::Multiface(faces) => {
                for direction in Direction::ALL {
                    if faces & (1 << direction as u8) != 0 {
                        let at = relative(position, direction);
                        let neighbor = self.read(world, at)?;
                        if !self.can_attach(world, neighbor, at, direction)? {
                            return Ok(false);
                        }
                    }
                }
                Ok(faces != 0)
            }
            Rule::HangingMoss => {
                let at = relative(position, Direction::Up);
                let neighbor = self.read(world, at)?;
                Ok(self.can_attach(world, neighbor, at, Direction::Up)?
                    || self.same_block(neighbor, state))
            }
            Rule::Vine(faces) => {
                let above = relative(position, Direction::Up);
                let mut any = false;
                let mut cached_above = None;
                if faces & (1 << Direction::Up as u8) != 0 {
                    let neighbor = self.read(world, above)?;
                    // getUpdatedState passes DOWN here, unlike canSupportAtFace.
                    any = self.can_attach(world, neighbor, above, Direction::Down)?;
                }
                for direction in [
                    Direction::North,
                    Direction::East,
                    Direction::South,
                    Direction::West,
                ] {
                    if faces & (1 << direction as u8) == 0 {
                        continue;
                    }
                    let at = relative(position, direction);
                    let neighbor = self.read(world, at)?;
                    let mut valid = self.can_attach(world, neighbor, at, direction)?;
                    if !valid {
                        let neighbor = self.read(world, above)?;
                        valid = self.same_block(neighbor, state)
                            && self.face_property(neighbor, direction);
                    }
                    if !valid {
                        let neighbor = match cached_above {
                            Some(neighbor) => neighbor,
                            None => {
                                let neighbor = self.read(world, above)?;
                                cached_above = Some(neighbor);
                                neighbor
                            }
                        };
                        valid = self.same_block(neighbor, state)
                            && self.face_property(neighbor, direction);
                    }
                    any |= valid;
                }
                Ok(any)
            }
            Rule::SnowLayer => {
                let at = relative(position, Direction::Down);
                let neighbor = self.read(world, at)?;
                if self.no_snow.contains(&neighbor) {
                    return Ok(false);
                }
                if self.snow_override.contains(&neighbor) {
                    return Ok(true);
                }
                let shape = self
                    .collision
                    .collision_shape(world, neighbor, at)
                    .map_err(SurvivalError::Collision)?;
                Ok(SupportType::Full
                    .is_supporting(&shape, Direction::Up)
                    .map_err(|error| SurvivalError::Registry(invalid(error.to_string())))?
                    || (self.same_block(neighbor, state)
                        && self
                            .registry
                            .state(neighbor)
                            .unwrap()
                            .properties
                            .get("layers")
                            .is_some_and(|value| value == "8")))
            }
            Rule::SeaPickle => {
                let at = relative(position, Direction::Down);
                let neighbor = self.read(world, at)?;
                self.plant_may_place_on(world, state, neighbor, at, |world| {
                    let shape = self
                        .collision
                        .collision_shape(world, neighbor, at)
                        .map_err(SurvivalError::Collision)?;
                    Ok(!shape
                        .face_shape(Direction::Up)
                        .map_err(|error| SurvivalError::Registry(invalid(error.to_string())))?
                        .is_empty()
                        || self
                            .support
                            .is_face_sturdy(world, neighbor, at, Direction::Up, SupportType::Full)
                            .map_err(SurvivalError::Support)?)
                })
            }
            Rule::GrowingPlant {
                head,
                body,
                direction,
                kelp,
            } => {
                let at = relative(position, direction.opposite());
                let neighbor = self.read(world, at)?;
                if kelp && self.no_kelp.contains(&neighbor) {
                    return Ok(false);
                }
                Ok(self.same_block(neighbor, head)
                    || self.same_block(neighbor, body)
                    || self
                        .support
                        .is_face_sturdy(world, neighbor, at, direction, SupportType::Full)
                        .map_err(SurvivalError::Support)?)
            }
            Rule::MangrovePropagule(true) => {
                self.soil_or(world, state, position, Direction::Up, |above| {
                    self.hanging_mangrove.contains(&above)
                })
            }
            Rule::MangrovePropagule(false) => {
                let at = relative(position, Direction::Down);
                let neighbor = self.read(world, at)?;
                self.may_place_on(world, state, neighbor, at, |_| {
                    Ok(self.mangrove.contains(&neighbor))
                })
            }
            Rule::Speleothem(direction) => {
                let at = relative(position, direction.opposite());
                let neighbor = self.read(world, at)?;
                Ok(self
                    .support
                    .is_face_sturdy(world, neighbor, at, direction, SupportType::Full)
                    .map_err(SurvivalError::Support)?
                    || (self.same_block(neighbor, state)
                        && self
                            .registry
                            .state(neighbor)
                            .unwrap()
                            .properties
                            .get("vertical_direction")
                            == self
                                .registry
                                .state(state)
                                .unwrap()
                                .properties
                                .get("vertical_direction")))
            }
            Rule::Scaffolding => {
                let below = relative(position, Direction::Down);
                let neighbor = self.read(world, below)?;
                let mut distance = if let Some(distance) = self
                    .scaffold_distance(neighbor)
                    .map_err(SurvivalError::Registry)?
                {
                    distance
                } else {
                    if self
                        .support
                        .is_face_sturdy(world, neighbor, below, Direction::Up, SupportType::Full)
                        .map_err(SurvivalError::Support)?
                    {
                        return Ok(true);
                    }
                    7
                };
                for direction in [
                    Direction::North,
                    Direction::East,
                    Direction::South,
                    Direction::West,
                ] {
                    let neighbor = self.read(world, relative(position, direction))?;
                    if let Some(adjacent) = self
                        .scaffold_distance(neighbor)
                        .map_err(SurvivalError::Registry)?
                    {
                        distance = distance.min(adjacent + 1);
                        if distance == 1 {
                            break;
                        }
                    }
                }
                Ok(distance < 7)
            }
            Rule::PistonHead { direction, sticky } => {
                let neighbor = self.read(world, relative(position, direction.opposite()))?;
                let definition = self.registry.state(neighbor).unwrap();
                let base = if sticky {
                    "minecraft:sticky_piston"
                } else {
                    "minecraft:piston"
                };
                Ok(((definition.name == base
                    && definition
                        .properties
                        .get("extended")
                        .is_some_and(|v| v == "true"))
                    || definition.name == "minecraft:moving_piston")
                    && definition.properties.get("facing")
                        == self.registry.state(state).unwrap().properties.get("facing"))
            }
            Rule::ChorusPlant => {
                let below_pos = relative(position, Direction::Down);
                let below = self.read(world, below_pos)?;
                let above = self.read(world, relative(position, Direction::Up))?;
                let crowded = !self.is_air(above) && !self.is_air(below);
                for direction in [
                    Direction::North,
                    Direction::East,
                    Direction::South,
                    Direction::West,
                ] {
                    let at = relative(position, direction);
                    let neighbor = self.read(world, at)?;
                    if self.same_block(neighbor, state) {
                        if crowded {
                            return Ok(false);
                        }
                        let support = self.read(world, relative(at, Direction::Down))?;
                        if self.same_block(support, state) || self.chorus_plant.contains(&support) {
                            return Ok(true);
                        }
                    }
                }
                Ok(self
                    .soil_below(world, state, position, below, below_pos)?
                    .unwrap_or_else(|| {
                        self.same_block(below, state) || self.chorus_plant.contains(&below)
                    }))
            }
            Rule::ChorusFlower => {
                let below_pos = relative(position, Direction::Down);
                let below = self.read(world, below_pos)?;
                if let Some(s) = self.soil_below(world, state, position, below, below_pos)? {
                    return Ok(s);
                }
                if self.is_named(below, "minecraft:chorus_plant")
                    || self.chorus_flower.contains(&below)
                {
                    return Ok(true);
                }
                if !self.is_air(below) {
                    return Ok(false);
                }
                let mut found = false;
                for direction in [
                    Direction::North,
                    Direction::East,
                    Direction::South,
                    Direction::West,
                ] {
                    let neighbor = self.read(world, relative(position, direction))?;
                    if self.is_named(neighbor, "minecraft:chorus_plant") {
                        if found {
                            return Ok(false);
                        }
                        found = true;
                    } else if !self.is_air(neighbor) {
                        return Ok(false);
                    }
                }
                Ok(found)
            }
            Rule::PitcherCrop(upper) => {
                let sustains = self.crop_soil_decision(world, state, position)?;
                if !upper
                    && world
                        .raw_brightness(position, 0)
                        .map_err(SurvivalError::World)?
                        < 8
                {
                    return Ok(sustains == Some(true));
                }
                let at = relative(position, Direction::Down);
                let below = self.read(world, at)?;
                if upper {
                    return Ok(self.is_lower_half(below, state));
                }
                self.may_place_on(world, state, below, at, |_| Ok(self.crops.contains(&below)))
            }
            Rule::SugarCane => {
                let below = relative(position, Direction::Down);
                let neighbor = self.read(world, below)?;
                if self.same_block(neighbor, state) {
                    return Ok(true);
                }
                if let Some(s) = self.soil_below(world, state, position, neighbor, below)? {
                    return Ok(s);
                }
                if !self.sugar_cane.contains(&neighbor) {
                    return Ok(false);
                }
                for direction in [
                    Direction::North,
                    Direction::East,
                    Direction::South,
                    Direction::West,
                ] {
                    let at = relative(below, direction);
                    let adjacent = self.read(world, at)?;
                    let fluid = world.fluid_state(at).map_err(SurvivalError::World)?;
                    if self.fluid_matches(3, fluid) || self.sugar_cane_adjacent.contains(&adjacent)
                    {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Rule::LilyPad => {
                let below = relative(position, Direction::Down);
                let neighbor = self.read(world, below)?;
                self.may_place_on(world, state, neighbor, below, |world| {
                    let fluid_below = world.fluid_state(below).map_err(SurvivalError::World)?;
                    let fluid_here = world.fluid_state(position).map_err(SurvivalError::World)?;
                    Ok(
                        (self.fluid_matches(1, fluid_below) || self.lily_pad.contains(&neighbor))
                            && fluid_here.kind() == FluidKind::Empty,
                    )
                })
            }
            Rule::Frogspawn => {
                let below = relative(position, Direction::Down);
                let fluid_below = world.fluid_state(below).map_err(SurvivalError::World)?;
                let fluid_here = world.fluid_state(position).map_err(SurvivalError::World)?;
                Ok((self.fluid_matches(2, fluid_below)
                    || self.frogspawn.contains(&self.read(world, below)?))
                    && fluid_here.kind() == FluidKind::Empty)
            }
            Rule::SporeBlossom => Ok(self.support(
                world,
                relative(position, Direction::Up),
                Direction::Down,
                SupportType::Center,
                true,
            )? && !self.fluid_matches(
                0,
                world.fluid_state(position).map_err(SurvivalError::World)?,
            )),
            Rule::SmallDripleaf(upper) => {
                let at = relative(position, Direction::Down);
                let neighbor = self.read(world, at)?;
                if upper {
                    return Ok(self.is_lower_half(neighbor, state));
                }
                self.may_place_on(world, state, neighbor, at, |world| {
                    Ok(self.small_dripleaf.contains(&neighbor)
                        || (world
                            .fluid_state(position)
                            .map_err(SurvivalError::World)?
                            .kind()
                            == FluidKind::Water
                            && self.vegetation.contains(&neighbor)))
                })
            }
            Rule::TallSeagrass(upper) => {
                let below = relative(position, Direction::Down);
                if upper {
                    return Ok(self.is_lower_half(self.read(world, below)?, state));
                }
                let fluid = world.fluid_state(position).map_err(SurvivalError::World)?;
                let neighbor = self.read(world, below)?;
                Ok(self.may_place_on(world, state, neighbor, below, |world| {
                    self.supports_seagrass(world, neighbor, below)
                })? && self.fluid_matches(0, fluid)
                    && fluid.is_full())
            }
            Rule::BigDripleaf => self.soil_or(world, state, position, Direction::Down, |below| {
                matches!(
                    self.registry.state(below).unwrap().name.as_str(),
                    "minecraft:big_dripleaf" | "minecraft:big_dripleaf_stem"
                ) || self.dripleaf.contains(&below)
            }),
            Rule::BigDripleafStem => {
                let below = self.read(world, relative(position, Direction::Down))?;
                let above = self.read(world, relative(position, Direction::Up))?;
                Ok(
                    (self.registry.state(below).unwrap().name == "minecraft:big_dripleaf_stem"
                        || self.dripleaf.contains(&below))
                        && matches!(
                            self.registry.state(above).unwrap().name.as_str(),
                            "minecraft:big_dripleaf" | "minecraft:big_dripleaf_stem"
                        ),
                )
            }
            Rule::Farmland => {
                let above = relative(position, Direction::Up);
                Ok(!self.solid.contains(self.read(world, above)?)
                    || self.maintains_farmland.contains(&self.read(world, above)?))
            }
            Rule::Cocoa(direction) => self.soil_or(world, state, position, direction, |log| {
                self.cocoa.contains(&log)
            }),
            Rule::Crop => {
                if let Some(sustains) = self.crop_soil_decision(world, state, position)? {
                    return Ok(sustains);
                }
                if world
                    .raw_brightness(position, 0)
                    .map_err(SurvivalError::World)?
                    < 8
                {
                    return Ok(false);
                }
                let at = relative(position, Direction::Down);
                let below = self.read(world, at)?;
                self.may_place_on(world, state, below, at, |_| Ok(self.crops.contains(&below)))
            }
            Rule::DoublePlant(upper) => {
                let at = relative(position, Direction::Down);
                let below = self.read(world, at)?;
                if !upper {
                    return self.may_place_on(world, state, below, at, |_| {
                        Ok(self.vegetation.contains(&below))
                    });
                }
                let neighbor = self.registry.state(below).unwrap();
                Ok(neighbor.name == self.registry.state(state).unwrap().name
                    && neighbor
                        .properties
                        .get("half")
                        .is_some_and(|v| v == "lower"))
            }
            Rule::Door(upper) => {
                let below = relative(position, Direction::Down);
                let neighbor = self.read(world, below)?;
                if upper {
                    return Ok(self.registry.state(neighbor).unwrap().name
                        == self.registry.state(state).unwrap().name);
                }
                self.support
                    .is_face_sturdy(world, neighbor, below, Direction::Up, SupportType::Full)
                    .map_err(SurvivalError::Support)
            }
            Rule::TagBelow { tag, plant } => {
                let at = relative(position, Direction::Down);
                let below = self.read(world, at)?;
                let supports = self.bound_tags[tag].contains(&below);
                if !plant {
                    return Ok(supports);
                }
                self.may_place_on(world, state, below, at, |_| Ok(supports))
            }
            Rule::CactusFlower => {
                let below = relative(position, Direction::Down);
                let ground = self.read(world, below)?;
                self.may_place_on(world, state, ground, below, |world| {
                    let neighbor = self.read(world, below)?;
                    Ok(self.cactus_flower.contains(&neighbor)
                        || self
                            .support
                            .is_face_sturdy(
                                world,
                                neighbor,
                                below,
                                Direction::Up,
                                SupportType::Center,
                            )
                            .map_err(SurvivalError::Support)?)
                })
            }
            Rule::Seagrass => {
                let below = relative(position, Direction::Down);
                let neighbor = self.read(world, below)?;
                self.may_place_on(world, state, neighbor, below, |world| {
                    self.supports_seagrass(world, neighbor, below)
                })
            }
            Rule::BubbleColumn => {
                let below = self.read(world, relative(position, Direction::Down))?;
                Ok(self.registry.state(below).unwrap().name
                    == self.registry.state(state).unwrap().name
                    || self.bubble_up.contains(&below)
                    || self.bubble_down.contains(&below))
            }
            Rule::RedstoneWire => {
                let below = relative(position, Direction::Down);
                let neighbor = self.read(world, below)?;
                Ok(self
                    .support
                    .is_face_sturdy(world, neighbor, below, Direction::Up, SupportType::Full)
                    .map_err(SurvivalError::Support)?
                    || self.registry.state(neighbor).unwrap().name == "minecraft:hopper")
            }
            Rule::Always => Ok(true),
            Rule::Solid(direction) => Ok(self
                .solid
                .contains(self.read(world, relative(position, direction))?)),
            Rule::NonAirBelow => {
                Ok(!self.is_air(self.read(world, relative(position, Direction::Down))?))
            }
            Rule::MossCarpet(base) => {
                let below = self.read(world, relative(position, Direction::Down))?;
                if base {
                    return Ok(!self.is_air(below));
                }
                let below = self.registry.state(below).unwrap();
                Ok(below.name == self.registry.state(state).unwrap().name
                    && below.properties.get("bottom").is_some_and(|v| v == "true"))
            }
            Rule::Support {
                face,
                kind,
                center_restriction,
            } => self.support(
                world,
                relative(position, face.opposite()),
                face,
                kind,
                center_restriction,
            ),
            Rule::RigidOrCenterBelow => {
                let below = relative(position, Direction::Down);
                Ok(
                    self.support(world, below, Direction::Up, SupportType::Rigid, false)?
                        || self.support(world, below, Direction::Up, SupportType::Center, true)?,
                )
            }
            Rule::SupportsBamboo => {
                self.soil_or(world, state, position, Direction::Down, |below| {
                    self.supports_bamboo.contains(&below)
                })
            }
        }
    }
}
fn relative(position: [i32; 3], direction: Direction) -> [i32; 3] {
    let normal = direction.normal();
    std::array::from_fn(|i| position[i].wrapping_add(normal[i]))
}

fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Down => "down",
        Direction::Up => "up",
        Direction::North => "north",
        Direction::South => "south",
        Direction::West => "west",
        Direction::East => "east",
    }
}

mod soil;

#[cfg(test)]
pub(crate) mod part_tests;
#[cfg(test)]
mod soil_part_tests;

#[cfg(test)]
mod rule_or_skip_tests {
    use super::{Rule, invalid, rule_or_skip};
    use std::collections::BTreeSet;

    /// A content block's unusable rule leaves it without one, counted once
    /// for all its states; a vanilla block's still fails the load.
    #[test]
    fn only_a_content_blocks_bad_rule_is_skipped() {
        let mut skipped = BTreeSet::new();
        let bad = || Err(invalid("unknown growing plant family"));
        for _ in 0..3 {
            let rule = rule_or_skip("biomesoplenty:spanish_moss", bad(), &mut skipped);
            assert!(rule.unwrap().is_none());
        }
        assert_eq!(skipped.len(), 1);
        assert!(rule_or_skip("minecraft:kelp", bad(), &mut skipped).is_err());
        let good = rule_or_skip("biomesoplenty:high_grass", Ok(Rule::Always), &mut skipped);
        assert!(matches!(good.unwrap(), Some(Rule::Always)));
    }

    #[test]
    fn sugar_cane_survives_beside_a_mod_fluid_in_supports_sugar_cane_adjacently() {
        use super::{
            BlockCollisionRegistry, BlockPropertiesRegistry, BlockRegistry, BlockStateId,
            BlockSupportRegistry, BlockSurvivalRegistry, DynamicCollisionWorld, FluidKind,
            FluidState, SurvivalDefinitions, SurvivalRule, SurvivalWorld,
        };
        use crate::block_collision::ShulkerCollisionState;
        use crate::collision::CachedCollisionRegistry;
        use crate::dynamic_support::DynamicSupportWorld;
        use crate::fluid::FluidStateTable;
        use std::collections::BTreeMap;
        use std::sync::Arc;
        use sunrise_core::nbt::Tag;

        let mod_fluid = crate::fluid::register_mod_fluid(crate::fluid::ModFluidType {
            id: "test:cane_fluid_7383".into(),
            flowing_id: "test:flowing_cane_fluid_7383".into(),
            block_id: "test:cane_fluid_7383".into(),
            bucket: None,
            rules: crate::fluid::ModFluidRules {
                tick_delay: 5,
                drop_off: 1,
                slope_find_distance: 4,
                converts_to_source: false,
            },
        })
        .unwrap();

        let names = ["minecraft:air", "minecraft:dirt", "minecraft:sugar_cane"];
        let mut nbt_states: Vec<Tag> = names.iter().map(|&n| Tag::String(n.into())).collect();
        let mut defaults: sunrise_core::nbt::Compound = names
            .iter()
            .enumerate()
            .map(|(i, &n)| (n.into(), Tag::Int(i as i32)))
            .collect();
        defaults.insert(
            "test:cane_fluid_7383".into(),
            Tag::Int(nbt_states.len() as i32),
        );
        nbt_states.push(Tag::compound([
            ("id", Tag::String("test:cane_fluid_7383".into())),
            (
                "properties",
                Tag::compound([("level", Tag::String("0".into()))]),
            ),
        ]));
        let flowing_id = BlockStateId(nbt_states.len() as u32);
        nbt_states.push(Tag::compound([
            ("id", Tag::String("test:cane_fluid_7383".into())),
            (
                "properties",
                Tag::compound([("level", Tag::String("1".into()))]),
            ),
        ]));
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(nbt_states.clone())),
            ("defaults", Tag::Compound(defaults)),
        ]))
        .unwrap();
        let empty = Tag::compound([
            ("x", Tag::LongArray(vec![0])),
            ("y", Tag::LongArray(vec![0])),
            ("z", Tag::LongArray(vec![0])),
            ("occupied", Tag::ByteArray(vec![])),
            ("cube", Tag::Byte(0)),
            ("cube_axes", Tag::Byte(0)),
            ("discrete_min", Tag::IntArray(vec![0; 3])),
            ("discrete_max", Tag::IntArray(vec![0; 3])),
        ]);
        let collision_tag = Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(nbt_states.clone())),
            ("shapes", Tag::List(vec![empty.clone()])),
            ("cached_shapes", Tag::IntArray(vec![0; nbt_states.len()])),
        ]);
        let support_tag = Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("Kind", Tag::String("block_support".into())),
            ("states", Tag::List(nbt_states.clone())),
            ("shapes", Tag::List(vec![empty])),
            ("cached_shapes", Tag::IntArray(vec![0; nbt_states.len()])),
        ]);
        let collisions = CachedCollisionRegistry::from_nbt(&collision_tag, &registry).unwrap();
        let support = Arc::new(BlockSupportRegistry::from_nbt(&support_tag, &registry).unwrap());
        let blocks = names
            .iter()
            .copied()
            .chain(["test:cane_fluid_7383"])
            .map(|name| (name.into(), Tag::Byte(0)))
            .collect();
        let properties = BlockPropertiesRegistry::from_nbt(
            &Tag::compound([
                ("DataVersion", Tag::Int(crate::DATA_VERSION)),
                ("states", Tag::List(nbt_states)),
                ("blocks", Tag::Compound(blocks)),
                ("occlusion", collision_tag),
            ]),
            &collisions,
        )
        .unwrap();
        let collision = Arc::new(BlockCollisionRegistry::new(Arc::new(collisions)).unwrap());
        let definitions = SurvivalDefinitions {
            rules: BTreeMap::from([("minecraft:sugar_cane".into(), SurvivalRule::SugarCane)]),
            ..Default::default()
        };
        let block_tags = BTreeMap::from([(
            "minecraft:supports_sugar_cane".into(),
            vec!["minecraft:dirt".into()],
        )]);
        let fluid_tags = BTreeMap::from([(
            "minecraft:supports_sugar_cane_adjacently".into(),
            vec!["minecraft:water".into(), "test:cane_fluid_7383".into()],
        )]);
        let survival = BlockSurvivalRegistry::new(
            &registry,
            &properties,
            support,
            collision,
            &definitions,
            &block_tags,
            &fluid_tags,
        )
        .unwrap();
        let fluid_table = FluidStateTable::new(&registry).unwrap();
        let air = registry.default_state("minecraft:air").unwrap();
        let dirt = registry.default_state("minecraft:dirt").unwrap();
        let cane = registry.default_state("minecraft:sugar_cane").unwrap();
        let mod_source = registry.default_state("test:cane_fluid_7383").unwrap();
        assert_eq!(
            fluid_table.get(mod_source).unwrap().kind(),
            FluidKind::Mod(mod_fluid)
        );
        assert_eq!(
            fluid_table.get(flowing_id).unwrap().kind(),
            FluidKind::ModFlowing(mod_fluid)
        );

        struct MapWorld<'a> {
            blocks: BTreeMap<[i32; 3], BlockStateId>,
            default: BlockStateId,
            fluids: &'a FluidStateTable,
        }
        impl DynamicSupportWorld for MapWorld<'_> {
            type Error = std::convert::Infallible;
            fn shulker_is_closed(&mut self, _: [i32; 3]) -> Result<Option<bool>, Self::Error> {
                Ok(None)
            }
            fn moving_piston_shape(
                &mut self,
                _: [i32; 3],
            ) -> Result<Option<sunrise_core::geometry::VoxelShape>, Self::Error> {
                Ok(None)
            }
        }
        impl DynamicCollisionWorld for MapWorld<'_> {
            fn shulker_collision_state(
                &mut self,
                _: [i32; 3],
            ) -> Result<Option<ShulkerCollisionState>, Self::Error> {
                Ok(None)
            }
        }
        impl SurvivalWorld for MapWorld<'_> {
            fn fluid_state(&mut self, pos: [i32; 3]) -> Result<FluidState, Self::Error> {
                let state = self.blocks.get(&pos).copied().unwrap_or(self.default);
                Ok(self.fluids.get(state).unwrap_or(FluidState::EMPTY))
            }
            fn raw_brightness(&mut self, _: [i32; 3], _: i32) -> Result<i32, Self::Error> {
                Ok(15)
            }
            fn block_state(&mut self, pos: [i32; 3]) -> Result<BlockStateId, Self::Error> {
                Ok(self.blocks.get(&pos).copied().unwrap_or(self.default))
            }
        }

        let mut world = MapWorld {
            blocks: BTreeMap::from([([0, 0, 0], dirt), ([1, 0, 0], mod_source)]),
            default: air,
            fluids: &fluid_table,
        };
        assert!(survival.can_survive(&mut world, cane, [0, 1, 0]).unwrap());
        world.blocks.insert([1, 0, 0], flowing_id);
        assert!(!survival.can_survive(&mut world, cane, [0, 1, 0]).unwrap());
    }
}
