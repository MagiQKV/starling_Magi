//! Compiled material rule composition, sharing the condition worker's context.
use super::{
    CachedNoise, Compiled, Context, Facts, MaterialCondition, MaterialConditions,
    MaterialSurfaceQueries, PossibleBiomes,
    density::{DensityBufferPool, MaterialDensitySources},
};
use crate::{registry::BlockStateId, worldgen::DecodeError};
use std::sync::Arc;
use sunrise_core::{
    density::{DensitySampler, SamplerContext},
    noise::Noise,
    position::BlockPos,
    random::{PositionalRandom, RandomSource},
};

#[derive(Clone, Debug)]
pub enum MaterialRule {
    Block(BlockStateId),
    Reference(Arc<MaterialRule>),
    /// Density roots must be compiled for the same world and sampler context.
    OreVein {
        ore: BlockStateId,
        raw_ore: BlockStateId,
        filler: BlockStateId,
        raw_ore_chance: f32,
        density: Arc<dyn DensitySampler>,
        richness: Arc<dyn DensitySampler>,
        filler_gap: Arc<dyn DensitySampler>,
        /// Inclusive y bounds outside which `density` is never positive, so
        /// the vein places nothing there (`DensityGraph::positive_y_bounds`);
        /// `[i32::MIN, i32::MAX]` when unknown.
        positive_y: [i32; 2],
    },
    Sequence(Vec<MaterialRule>),
    Condition {
        if_true: MaterialCondition,
        then_run: Box<MaterialRule>,
    },
    /// Vanilla calls this rule "bandlands"; it queries terracotta bands.
    Bandlands,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialRuleError {
    UnknownRule,
    UnknownCondition,
    MissingBiomeProvider,
    BiomeQueryFailed,
    MissingBiome,
    CachedConditionUnavailable,
    MissingBandProvider,
    MissingDensityProvider,
    Density(sunrise_core::density::SampleError),
    InvalidBandIndex,
}
impl std::fmt::Display for MaterialRuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Self::Density(error) = self {
            return error.fmt(f);
        }
        f.write_str(match self {
            Self::Density(_) => unreachable!(),
            Self::MissingDensityProvider => "missing material density provider",
            Self::UnknownRule => "unknown material rule",
            Self::UnknownCondition => "unknown material condition",
            Self::MissingBiomeProvider => "missing material biome provider",
            Self::BiomeQueryFailed => "material biome lookup failed",
            Self::MissingBiome => "material position has no biome",
            Self::CachedConditionUnavailable => "condition was updated without a cached result",
            Self::MissingBandProvider => "missing material band provider",
            Self::InvalidBandIndex => "negative material band index",
        })
    }
}
impl std::error::Error for MaterialRuleError {}
impl From<sunrise_core::density::SampleError> for MaterialRuleError {
    fn from(error: sunrise_core::density::SampleError) -> Self {
        Self::Density(error)
    }
}

pub(super) enum CompiledRule<R: RandomSource> {
    Empty,
    Block(BlockStateId),
    OreVein {
        blocks: [BlockStateId; 3],
        raw_ore_chance: f32,
        densities: [usize; 3],
        random: R::Positional,
        positive_y: [i32; 2],
    },
    Sequence(Vec<Self>),
    Condition {
        condition: Compiled<R>,
        rule: Box<Self>,
    },
    Bandlands,
}
impl<R: RandomSource> CompiledRule<R> {
    fn compile<S: MaterialSurfaceQueries>(
        rule: MaterialRule,
        root: &R::Positional,
        context: &mut Context<S>,
        depth: usize,
        nodes: &mut usize,
    ) -> Result<Self, DecodeError> {
        *nodes += 1;
        if depth >= 256 || *nodes > 65536 {
            return Err(DecodeError::Field("material rule size"));
        }
        Ok(match rule {
            MaterialRule::Block(block) => Self::Block(block),
            MaterialRule::Reference(value) => {
                return Self::compile((*value).clone(), root, context, depth + 1, nodes);
            }
            MaterialRule::OreVein {
                ore,
                raw_ore,
                filler,
                raw_ore_chance,
                density,
                richness,
                filler_gap,
                positive_y,
            } => {
                let surface = &mut context.surface;
                let density = surface.bind_density_rows(density, true, positive_y)?;
                let richness = surface.bind_density_rows(richness, true, positive_y)?;
                let gap = surface.bind_density_rows(filler_gap, false, positive_y)?;
                let random = root.from_hash_of("minecraft:ore").fork_positional();
                Self::OreVein {
                    blocks: [ore, raw_ore, filler],
                    raw_ore_chance,
                    densities: [density, richness, gap],
                    random,
                    positive_y,
                }
            }
            MaterialRule::Bandlands => Self::Bandlands,
            MaterialRule::Condition { if_true, then_run } => {
                // Compile the predicate before the nested rule, regardless of
                // whether the predicate will match any subsequent position.
                let condition = Compiled::compile(if_true, root, context, depth + 1)?;
                let rule = Box::new(Self::compile(*then_run, root, context, depth + 1, nodes)?);
                // Compile both sides first: binding and errors must retain their order.
                match condition.constant_result() {
                    Some(false) => Self::Empty,
                    Some(true) => *rule,
                    None => Self::Condition { condition, rule },
                }
            }
            MaterialRule::Sequence(mut children) => {
                if children.len() == 1 {
                    return Self::compile(children.pop().unwrap(), root, context, depth + 1, nodes);
                }
                let mut result = Vec::with_capacity(children.len());
                for child in children {
                    let child = Self::compile(child, root, context, depth + 1, nodes)?;
                    if !matches!(child, Self::Empty) {
                        result.push(child);
                    }
                }
                match result.len() {
                    0 => Self::Empty,
                    1 => result.pop().unwrap(),
                    _ => Self::Sequence(result),
                }
            }
        })
    }
    fn apply<S: MaterialSurfaceQueries>(
        &mut self,
        position: BlockPos,
        context: &mut Context<S>,
    ) -> Result<Option<BlockStateId>, MaterialRuleError> {
        match self {
            Self::Empty => Ok(None),
            Self::Block(block) => Ok(Some(*block)),
            Self::OreVein {
                blocks,
                raw_ore_chance,
                densities,
                random,
                positive_y: [low, high],
            } => {
                // Outside `positive_y`, `density` is non-positive and returns before any random draw or density read.
                if low > high || context.position.y < *low || context.position.y > *high {
                    return Ok(None);
                }
                // Densities use the context; randomness uses application coordinates.
                let density = context.surface.density(densities[0], context.position)?;
                if density <= 0.0 {
                    return Ok(None);
                }
                let mut random = random.at(position);
                if random.next_float() > density {
                    return Ok(None);
                }
                let richness = context.surface.density(densities[1], context.position)?;
                if random.next_float() < richness
                    && context.surface.density(densities[2], context.position)? < 0.0
                {
                    Ok(Some(if random.next_float() < *raw_ore_chance {
                        blocks[1]
                    } else {
                        blocks[0]
                    }))
                } else {
                    Ok(Some(blocks[2]))
                }
            }
            Self::Bandlands => context.surface.band(position).map(Some),
            Self::Condition { condition, rule } => {
                if condition.test(context)? {
                    rule.apply(position, context)
                } else {
                    Ok(None)
                }
            }
            Self::Sequence(children) => {
                for child in children {
                    // A condition's test, in the loop: most children are one
                    // condition, so this saves a call and a dispatch each.
                    let child = match child {
                        Self::Condition { condition, rule } => {
                            if !condition.test(context)? {
                                continue;
                            }
                            &mut **rule
                        }
                        child => child,
                    };
                    if let Some(block) = child.apply(position, context)? {
                        return Ok(Some(block));
                    }
                }
                Ok(None)
            }
        }
    }
    /// Forget every condition's cached result: the rule then applies as one `fold_biomes` copied for a fresh worker.
    pub(super) fn reset_for_chunk(&mut self) {
        match self {
            Self::Condition { condition, rule } => {
                condition.reset_for_chunk();
                rule.reset_for_chunk();
            }
            Self::Sequence(children) => children.iter_mut().for_each(Self::reset_for_chunk),
            Self::Empty | Self::Block(_) | Self::OreVein { .. } | Self::Bandlands => {}
        }
    }
}
impl<R: RandomSource> CompiledRule<R>
where
    R::Positional: Clone,
{
    /// This rule where `facts` hold: conditions they decide are folded away,
    /// with what can no longer produce a block, and a sequence stops at its
    /// first child that always produces one. For every position the facts
    /// cover it gives the block the whole rule gives.
    fn specialize(&self, facts: Facts) -> Self {
        match self {
            Self::Empty => Self::Empty,
            Self::Block(block) => Self::Block(*block),
            Self::Bandlands => Self::Bandlands,
            Self::OreVein {
                blocks,
                raw_ore_chance,
                densities,
                random,
                positive_y: [low, high],
            } => {
                // A non-positive density returns before the vein's
                // positional random is drawn: nothing else is consumed.
                if low > high || facts.high < *low || facts.low > *high {
                    return Self::Empty;
                }
                Self::OreVein {
                    blocks: *blocks,
                    raw_ore_chance: *raw_ore_chance,
                    densities: *densities,
                    random: random.clone(),
                    positive_y: [*low, *high],
                }
            }
            Self::Condition { condition, rule } => match condition.decided(facts) {
                Some(false) => Self::Empty,
                Some(true) => rule.specialize(facts),
                None => match rule.specialize(facts) {
                    Self::Empty => Self::Empty,
                    rule => Self::Condition {
                        condition: condition.clone(),
                        rule: Box::new(rule),
                    },
                },
            },
            Self::Sequence(children) => {
                let mut result = Vec::new();
                for child in children {
                    let child = child.specialize(facts);
                    if matches!(child, Self::Empty) {
                        continue;
                    }
                    let last = child.always_produces();
                    result.push(child);
                    if last {
                        break;
                    }
                }
                match result.len() {
                    0 => Self::Empty,
                    1 => result.pop().unwrap(),
                    _ => Self::Sequence(result),
                }
            }
        }
    }
    /// This rule as `compile` makes it for a chunk with `possible` biomes
    /// (a copy without them): the biome conditions they decide are constant,
    /// and folded away as `compile` folds them.
    fn fold_biomes(&self, possible: Option<&PossibleBiomes>) -> Self {
        match self {
            Self::Empty => Self::Empty,
            Self::Block(block) => Self::Block(*block),
            Self::Bandlands => Self::Bandlands,
            Self::OreVein {
                blocks,
                raw_ore_chance,
                densities,
                random,
                positive_y,
            } => Self::OreVein {
                blocks: *blocks,
                raw_ore_chance: *raw_ore_chance,
                densities: *densities,
                random: random.clone(),
                positive_y: *positive_y,
            },
            Self::Condition { condition, rule } => {
                let condition = match possible {
                    Some(possible) => condition.fold_biomes(possible),
                    None => condition.clone(),
                };
                let rule = rule.fold_biomes(possible);
                match condition.constant_result() {
                    Some(false) => Self::Empty,
                    Some(true) => rule,
                    None => Self::Condition {
                        condition,
                        rule: Box::new(rule),
                    },
                }
            }
            Self::Sequence(children) => {
                let mut result: Vec<_> = children
                    .iter()
                    .map(|child| child.fold_biomes(possible))
                    .filter(|child| !matches!(child, Self::Empty))
                    .collect();
                match result.len() {
                    0 => Self::Empty,
                    1 => result.pop().unwrap(),
                    _ => Self::Sequence(result),
                }
            }
        }
    }
    /// `Some` when applying this rule gives `block` at every position where
    /// none of its ore veins places one: the rule is that block alone, or ore
    /// veins and then it. Each vein begins with its first density, and a
    /// density that is not positive returns `None` before any random is drawn
    /// or another density is read, so a position every vein misses there gives
    /// exactly `block`.
    fn fill(&self) -> Option<SurfaceFill> {
        let (block, veins) = match self {
            Self::Block(block) => (*block, &[][..]),
            Self::Sequence(children) => {
                let (last, veins) = children.split_last()?;
                match last {
                    Self::Block(block) => (*block, veins),
                    _ => return None,
                }
            }
            _ => return None,
        };
        if veins.len() > SurfaceFill::MAX_VEINS {
            return None;
        }
        let mut fill = SurfaceFill {
            block,
            veins: [0; SurfaceFill::MAX_VEINS],
            vein_count: veins.len(),
        };
        for (slot, vein) in fill.veins.iter_mut().zip(veins) {
            let Self::OreVein { densities, .. } = vein else {
                return None;
            };
            *slot = densities[0];
        }
        Some(fill)
    }
    /// Whether applying this rule never gives `None` (only an error).
    fn always_produces(&self) -> bool {
        match self {
            Self::Block(_) | Self::Bandlands => true,
            Self::Sequence(children) => children.iter().any(Self::always_produces),
            Self::Empty | Self::OreVein { .. } | Self::Condition { .. } => false,
        }
    }
    /// The first y of each band in which this rule specialises differently
    /// from the band below, unordered, and whether the preliminary surface is
    /// asked for.
    fn inputs(&self, starts: &mut Vec<i32>, surface: &mut bool) {
        match self {
            Self::Condition { condition, rule } => {
                condition.inputs(starts, surface);
                rule.inputs(starts, surface);
            }
            Self::Sequence(children) => {
                for child in children {
                    child.inputs(starts, surface);
                }
            }
            Self::OreVein {
                positive_y: [low, high],
                ..
            } if low <= high => {
                if *low != i32::MIN {
                    starts.push(*low);
                }
                if *high != i32::MAX {
                    starts.push(high + 1);
                }
            }
            _ => {}
        }
    }
}
impl MaterialRule {
    /// The highest y at which an ore vein of this rule can place a block
    /// (`MaterialRule::OreVein::positive_y`), `i32::MIN` without veins.
    pub fn ore_vein_top(&self) -> i32 {
        self.ore_vein_top_within(0, &mut 0)
    }
    fn ore_vein_top_within(&self, depth: usize, nodes: &mut usize) -> i32 {
        *nodes += 1;
        // Larger rules fail to compile (`CompiledRule::compile`); do not
        // bound them.
        if depth >= 256 || *nodes > 65536 {
            return i32::MAX;
        }
        match self {
            Self::Block(_) | Self::Bandlands => i32::MIN,
            Self::Reference(rule) => rule.ore_vein_top_within(depth + 1, nodes),
            Self::OreVein {
                positive_y: [low, high],
                ..
            } => {
                if low > high {
                    i32::MIN
                } else {
                    *high
                }
            }
            Self::Sequence(children) => {
                let mut top = i32::MIN;
                for child in children {
                    top = top.max(child.ore_vein_top_within(depth + 1, nodes));
                }
                top
            }
            Self::Condition { then_run, .. } => then_run.ore_vein_top_within(depth + 1, nodes),
        }
    }
    /// Static upper bound on `stone_below` read by any `StoneDepth { ceiling: true }` condition.
    pub fn ceiling_depth_bound(&self) -> CeilingDepthBound {
        let mut nodes = 0usize;
        let mut has_ceiling = false;
        let mut max_fixed = i32::MIN;
        let mut max_with_depth: Option<i32> = None;
        if !self.collect_ceiling_bound(
            0,
            &mut nodes,
            &mut has_ceiling,
            &mut max_fixed,
            &mut max_with_depth,
        ) {
            return CeilingDepthBound::Unbounded;
        }
        if !has_ceiling {
            CeilingDepthBound::None
        } else {
            CeilingDepthBound::Bounded {
                max_fixed,
                max_with_depth,
            }
        }
    }
    fn collect_ceiling_bound(
        &self,
        depth: usize,
        nodes: &mut usize,
        has_ceiling: &mut bool,
        max_fixed: &mut i32,
        max_with_depth: &mut Option<i32>,
    ) -> bool {
        *nodes += 1;
        if depth >= 256 || *nodes > 65536 {
            return false;
        }
        match self {
            Self::Block(_) | Self::Bandlands | Self::OreVein { .. } => true,
            Self::Reference(rule) => {
                rule.collect_ceiling_bound(depth + 1, nodes, has_ceiling, max_fixed, max_with_depth)
            }
            Self::Sequence(children) => children.iter().all(|child| {
                child.collect_ceiling_bound(
                    depth + 1,
                    nodes,
                    has_ceiling,
                    max_fixed,
                    max_with_depth,
                )
            }),
            Self::Condition { if_true, then_run } => {
                collect_condition_ceiling_bound(
                    if_true,
                    depth + 1,
                    has_ceiling,
                    max_fixed,
                    max_with_depth,
                ) && then_run.collect_ceiling_bound(
                    depth + 1,
                    nodes,
                    has_ceiling,
                    max_fixed,
                    max_with_depth,
                )
            }
        }
    }
}
fn collect_condition_ceiling_bound(
    condition: &MaterialCondition,
    depth: usize,
    has_ceiling: &mut bool,
    max_fixed: &mut i32,
    max_with_depth: &mut Option<i32>,
) -> bool {
    if depth >= 256 {
        return false;
    }
    match condition {
        MaterialCondition::Reference(reference) => collect_condition_ceiling_bound(
            reference.value(),
            depth + 1,
            has_ceiling,
            max_fixed,
            max_with_depth,
        ),
        MaterialCondition::Not(child) => collect_condition_ceiling_bound(
            child,
            depth + 1,
            has_ceiling,
            max_fixed,
            max_with_depth,
        ),
        MaterialCondition::StoneDepth {
            offset,
            add_surface_depth,
            secondary_depth_range,
            ceiling: true,
        } => {
            if *secondary_depth_range != 0 {
                return false;
            }
            let Some(base) = 1i32.checked_add(*offset) else {
                return false;
            };
            *has_ceiling = true;
            if *add_surface_depth {
                *max_with_depth = Some(max_with_depth.map_or(base, |prev| prev.max(base)));
            } else {
                *max_fixed = (*max_fixed).max(base);
            }
            true
        }
        _ => true,
    }
}

/// Static upper bound on `stone_below` read by any `StoneDepth { ceiling: true }` condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CeilingDepthBound {
    /// No ceiling stone-depth condition exists: `stone_below` is never read.
    None,
    /// Every ceiling check tests `stone_below <= max_fixed` or `<= max_with_depth + surface_depth(x, z)`.
    Bounded {
        max_fixed: i32,
        max_with_depth: Option<i32>,
    },
    /// Contains a ceiling check with secondary noise or unanalysable bounds.
    Unbounded,
}
impl CeilingDepthBound {
    /// Minimum `stone_below` count above which every ceiling condition is guaranteed false (`None` if unbounded).
    pub fn stop_below(self, surface_depth: impl FnOnce() -> i32) -> Option<i32> {
        match self {
            Self::None => Some(1),
            Self::Bounded {
                max_fixed,
                max_with_depth,
            } => {
                let limit = match max_with_depth {
                    Some(base) => max_fixed.max(base.checked_add(surface_depth())?),
                    None => max_fixed,
                };
                limit.max(0).checked_add(1)
            }
            Self::Unbounded => None,
        }
    }
}
/// A rule specialised (`CompiledRule::specialize`) for each band of y between
/// its vertical gradients' bounds and its ore veins' `positive_y` bounds, and
/// below and at or above the preliminary surface when the rule asks for it:
/// most blocks of a column, deep stone, then evaluate only the few rules that
/// can apply there. Each variant is made when first asked for.
pub struct SurfaceVariants {
    /// The rule the variants specialise.
    base: usize,
    /// The first y of each band after the first, ascending.
    starts: Vec<i32>,
    /// Per band (two per band, below then above the surface, when
    /// `surface`): the variant once made, `Some(None)` when it gives no block.
    rules: Vec<Option<Option<BandRule>>>,
    /// The run fills the variants' `BandRule::Fill` refer to.
    fills: Vec<SurfaceFill>,
    pub surface: bool,
}
/// One band's specialised rule, as `build_surface_shared` applies it.
#[derive(Clone, Copy, Debug)]
pub enum BandRule {
    /// Apply this rule at each position.
    Rule(usize),
    /// Apply this rule at each position, except that a whole run of blocks it
    /// gives one block wherever none of its ore veins places one may be
    /// written at once (`MaterialConditions::veins_miss`).
    Fill(usize, usize),
}
impl BandRule {
    /// The rule to apply at one position.
    pub fn rule(self) -> usize {
        match self {
            Self::Rule(rule) | Self::Fill(rule, _) => rule,
        }
    }
}
/// A rule that gives one block wherever none of its ore veins places one, and
/// the veins that can stop it: `BandRule::Fill`'s run fill, tested through
/// `MaterialConditions::veins_miss`.
#[derive(Clone, Copy, Debug)]
pub struct SurfaceFill {
    /// The block of every position no vein places one at.
    pub block: BlockStateId,
    /// The veins' first density bindings, in application order.
    pub veins: [usize; Self::MAX_VEINS],
    pub vein_count: usize,
}
impl SurfaceFill {
    /// Most veins one run fill tests.
    pub const MAX_VEINS: usize = 4;
    /// The veins' density bindings.
    #[inline]
    pub fn veins(&self) -> &[usize] {
        &self.veins[..self.vein_count]
    }
}
impl SurfaceVariants {
    /// The band holding `y`.
    #[inline]
    pub fn band(&self, y: i32) -> usize {
        self.starts.partition_point(|&start| start <= y)
    }
    /// The run fill `BandRule::Fill` index refers to.
    pub fn fill(&self, index: usize) -> &SurfaceFill {
        &self.fills[index]
    }
    /// The inclusive y bounds of `band`.
    pub fn band_bounds(&self, band: usize) -> [i32; 2] {
        let low = if band == 0 {
            i32::MIN
        } else {
            self.starts[band - 1]
        };
        let high = self.starts.get(band).map_or(i32::MAX, |&next| next - 1);
        [low, high]
    }
}
impl<R: RandomSource, S: MaterialSurfaceQueries> MaterialConditions<R, S>
where
    R::Positional: Clone,
{
    /// The bands of the specialised variants of rule `index`
    /// (`SurfaceVariants`); `surface_variant` makes each.
    pub fn surface_variants(&mut self, index: usize) -> Result<SurfaceVariants, MaterialRuleError> {
        let rule = self
            .rules
            .get(index)
            .ok_or(MaterialRuleError::UnknownRule)?;
        let (mut starts, mut surface) = (Vec::new(), false);
        rule.inputs(&mut starts, &mut surface);
        starts.sort_unstable();
        starts.dedup();
        let sides = if surface { 2 } else { 1 };
        Ok(SurfaceVariants {
            base: index,
            rules: vec![None; (starts.len() + 1) * sides],
            fills: Vec::new(),
            starts,
            surface,
        })
    }
    /// The variant for `band`, `above` the preliminary surface (ignored unless
    /// `variants.surface`), or `None` when it gives no block at any position
    /// of the band.
    #[inline]
    pub fn surface_variant(
        &mut self,
        variants: &mut SurfaceVariants,
        band: usize,
        above: bool,
    ) -> Option<BandRule> {
        let slot = if variants.surface {
            band * 2 + usize::from(above)
        } else {
            band
        };
        if let Some(rule) = variants.rules[slot] {
            return rule;
        }
        self.make_surface_variant(variants, band, above, slot)
    }
    #[cold]
    fn make_surface_variant(
        &mut self,
        variants: &mut SurfaceVariants,
        band: usize,
        above: bool,
        slot: usize,
    ) -> Option<BandRule> {
        let [low, high] = variants.band_bounds(band);
        let facts = Facts {
            low,
            high,
            above_surface: variants.surface.then_some(above),
        };
        let rule = match self.rules[variants.base].specialize(facts) {
            CompiledRule::Empty => None,
            rule => {
                let index = self.rules.len();
                let fill = rule.fill().map(|fill| {
                    variants.fills.push(fill);
                    variants.fills.len() - 1
                });
                self.rules.push(rule);
                Some(match fill {
                    Some(fill) => BandRule::Fill(index, fill),
                    None => BandRule::Rule(index),
                })
            }
        };
        variants.rules[slot] = Some(rule);
        rule
    }
    /// Whether every ore vein of `fill` places nothing at `position`: each
    /// begins with a density test, and a density that is not positive returns
    /// `None` before any random is drawn or another density is read.
    pub fn veins_miss(
        &mut self,
        fill: &SurfaceFill,
        position: BlockPos,
    ) -> Result<bool, MaterialRuleError> {
        for &index in fill.veins() {
            if self.context.surface.density(index, position)? > 0.0 {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
/// A world's surface rule compiled once for every chunk of a generator
/// worker: the rule before any chunk's possible biomes fold it, the noises it
/// bound, and the densities (ore veins) it binds to each chunk's volume, in
/// the order it bound them.
pub struct CompiledSurfaceRule<R: RandomSource> {
    rule: CompiledRule<R>,
    noises: Vec<((String, bool), Arc<dyn Noise>)>,
    densities: Vec<DensityBinding>,
    /// `rule` as a worker without possible biomes applies it, lent to one at a time and reset before each.
    unfolded: Option<CompiledRule<R>>,
    /// Density storage finished workers gave back (`MaterialConditions::finish_shared`).
    buffers: DensityBufferPool,
}
impl<R: RandomSource> CompiledSurfaceRule<R> {
    /// Free the density storage kept for later chunks; they allocate it again, with the same results.
    pub fn release_buffers(&mut self) {
        self.buffers = DensityBufferPool::default();
    }
}
/// A density a rule binds: its root, whether it is sampled over the volume,
/// and the rows it is read at.
type DensityBinding = (Arc<dyn DensitySampler>, bool, [i32; 2]);
/// The densities `CompiledRule::compile` binds for `rule`, in its order,
/// with whether it samples each over the volume and the rows it reads.
fn density_bindings(rule: &MaterialRule, out: &mut Vec<DensityBinding>) {
    match rule {
        MaterialRule::Reference(value) => density_bindings(value, out),
        MaterialRule::OreVein {
            density,
            richness,
            filler_gap,
            positive_y,
            ..
        } => out.extend([
            (Arc::clone(density), true, *positive_y),
            (Arc::clone(richness), true, *positive_y),
            (Arc::clone(filler_gap), false, *positive_y),
        ]),
        MaterialRule::Condition { then_run, .. } => density_bindings(then_run, out),
        MaterialRule::Sequence(children) => {
            for child in children {
                density_bindings(child, out);
            }
        }
        MaterialRule::Block(_) | MaterialRule::Bandlands => {}
    }
}
impl<R: RandomSource, S: MaterialSurfaceQueries> MaterialConditions<R, S>
where
    R::Positional: Clone,
{
    /// `add_rule`, compiling `rule` only the first time `shared` is used:
    /// later workers take the compiled rule and its noises, bind its densities
    /// to their own volume in the same order, and fold it with their own
    /// possible biomes as `compile` does. A worker that already holds rules or
    /// noises, or a possible biome the surface doesn't number, compiles as
    /// `add_rule` does.
    pub fn add_shared_rule(
        &mut self,
        rule: &MaterialRule,
        shared: &mut Option<CompiledSurfaceRule<R>>,
    ) -> Result<usize, DecodeError> {
        let fresh = self.rules.is_empty() && self.context.noises.is_empty();
        if !fresh || self.rules.len() >= 8192 {
            return self.add_rule(rule.clone());
        }
        let mut ids = Vec::new();
        if let Some(names) = &self.context.possible_biomes {
            for name in names {
                let Some(Some(id)) = self.context.surface.biome_index(name) else {
                    return self.add_rule(rule.clone());
                };
                let word = id as usize / 64;
                if ids.len() <= word {
                    ids.resize(word + 1, 0);
                }
                ids[word] |= 1 << (id % 64);
            }
        }
        match shared {
            Some(shared) => {
                for (key, sampler) in &shared.noises {
                    let is_3d = key.1;
                    let index = self.context.noises.len();
                    self.context.noises.push(CachedNoise {
                        sampler: Arc::clone(sampler),
                        is_3d,
                        revision: if is_3d {
                            self.context.block_revision
                        } else {
                            self.context.column_revision
                        }
                        .wrapping_sub(1),
                        value: 0.0,
                    });
                    self.context.noise_indices.insert(key.clone(), index);
                }
                for (sampler, eager, rows) in &shared.densities {
                    self.context
                        .surface
                        .bind_density_rows(Arc::clone(sampler), *eager, *rows)?;
                }
            }
            None => {
                let possible = self.context.possible_biomes.take();
                let compiled =
                    CompiledRule::compile(rule.clone(), &self.root, &mut self.context, 0, &mut 0);
                self.context.possible_biomes = possible;
                let compiled = compiled?;
                let mut noises: Vec<_> = self
                    .context
                    .noise_indices
                    .iter()
                    .map(|(key, &index)| (index, key.clone()))
                    .collect();
                noises.sort_unstable_by_key(|(index, _)| *index);
                let noises = noises
                    .into_iter()
                    .map(|(index, key)| (key, Arc::clone(&self.context.noises[index].sampler)))
                    .collect();
                let mut densities = Vec::new();
                density_bindings(rule, &mut densities);
                *shared = Some(CompiledSurfaceRule {
                    rule: compiled,
                    noises,
                    densities,
                    unfolded: None,
                    buffers: DensityBufferPool::default(),
                });
            }
        }
        let shared = shared.as_mut().expect("compiled above");
        let index = self.rules.len();
        let rule = match &self.context.possible_biomes {
            Some(names) => shared
                .rule
                .fold_biomes(Some(&PossibleBiomes { names, ids })),
            // Folding without biomes only copies: reuse the copy a returned worker left.
            None => {
                let mut rule = match shared.unfolded.take() {
                    Some(rule) => rule,
                    None => shared.rule.fold_biomes(None),
                };
                rule.reset_for_chunk();
                self.lent = Some(index);
                rule
            }
        };
        self.rules.push(rule);
        Ok(index)
    }
}
impl<R: RandomSource, S: MaterialSurfaceQueries> MaterialConditions<R, S> {
    /// Give the rule `add_shared_rule` lent this worker back to `shared`; it no longer applies here.
    fn return_shared_rule(&mut self, shared: &mut Option<CompiledSurfaceRule<R>>) {
        if let (Some(index), Some(shared)) = (self.lent.take(), shared.as_mut()) {
            shared.unfolded = Some(std::mem::replace(
                &mut self.rules[index],
                CompiledRule::Empty,
            ));
        }
    }
}
impl<R: RandomSource, T: MaterialSurfaceQueries> MaterialConditions<R, MaterialDensitySources<T>> {
    /// Sample the densities `add_shared_rule` binds next into storage earlier chunks gave back to `shared`.
    pub fn adopt_shared_buffers(&mut self, shared: &mut Option<CompiledSurfaceRule<R>>) {
        if let Some(shared) = shared {
            self.context.surface.adopt_buffers(&mut shared.buffers);
        }
    }
    /// End this worker: `shared` keeps the rule it lent and the density storage for the next chunk; returns the surface and sampler context.
    pub fn finish_shared(
        mut self,
        shared: &mut Option<CompiledSurfaceRule<R>>,
    ) -> (T, SamplerContext) {
        self.return_shared_rule(shared);
        let sources = self.into_surface();
        match shared {
            Some(shared) => sources.release_into(&mut shared.buffers),
            None => sources.into_parts(),
        }
    }
    /// Re-target the per-cell density bindings for a reused worker.
    pub fn retarget_surface_densities(&mut self, position: [i32; 3]) -> Result<(), DecodeError> {
        self.context.surface.retarget(position)
    }
    /// Re-target lazy per-cell density bindings and the shared preliminary-surface plane.
    pub fn retarget_surface_densities_lazy(
        &mut self,
        position: [i32; 3],
        plane: sunrise_core::noise::DensityVolume,
    ) -> Result<(), DecodeError> {
        self.context.surface.retarget_lazy(position, plane)
    }
}
impl<R: RandomSource, S: MaterialSurfaceQueries> MaterialConditions<R, S> {
    /// Compile all children in order, even after an unconditional block rule.
    /// Failed compilation never adds a partial rule to this worker.
    pub fn add_rule(&mut self, rule: MaterialRule) -> Result<usize, DecodeError> {
        if self.rules.len() >= 8192 {
            return Err(DecodeError::Field("material rule count"));
        }
        let compiled = CompiledRule::compile(rule, &self.root, &mut self.context, 0, &mut 0)?;
        let index = self.rules.len();
        self.rules.push(compiled);
        Ok(index)
    }
    /// Predicates read the worker's updated context. Position arguments are
    /// forwarded to block-producing rules independently, as in vanilla.
    pub fn try_apply(
        &mut self,
        index: usize,
        position: BlockPos,
    ) -> Result<Option<BlockStateId>, MaterialRuleError> {
        self.rules
            .get_mut(index)
            .ok_or(MaterialRuleError::UnknownRule)?
            .apply(position, &mut self.context)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{FIRST_REVISION, Kind};
    use super::*;
    use crate::worldgen::anchor::{VerticalAnchor, WorldGenerationContext};
    use sunrise_core::{
        density::{SampleError, SamplerContext},
        noise::NanRange,
        random::XoroshiroRandom,
    };

    const BIOMES: [&str; 4] = ["test:a", "test:b", "test:c", "test:d"];

    /// 0..100 from a position and a salt, for answers that vary block to block.
    fn hash(salt: i32, p: BlockPos) -> usize {
        (p.x.wrapping_mul(73_856_093)
            ^ p.y.wrapping_mul(19_349_663)
            ^ p.z.wrapping_mul(83_492_791)
            ^ salt.wrapping_mul(2_654_435))
        .rem_euclid(100) as usize
    }

    /// Answers every query a rule asks from the position alone.
    struct Queries {
        densities: usize,
    }
    impl MaterialSurfaceQueries for Queries {
        fn bind_density(
            &mut self,
            _: Arc<dyn DensitySampler>,
            _: bool,
        ) -> Result<usize, DecodeError> {
            self.densities += 1;
            Ok(self.densities - 1)
        }
        fn density(&mut self, index: usize, p: BlockPos) -> Result<f32, MaterialRuleError> {
            Ok(hash(index as i32, p) as f32 / 50.0 - 1.0)
        }
        fn preliminary_surface(&mut self, p: BlockPos) -> Result<f32, MaterialRuleError> {
            Ok((p.x * 3 - p.z * 5).rem_euclid(40) as f32 + 0.5)
        }
        fn biome(&mut self, p: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
            Ok(Some(Arc::from(BIOMES[hash(7, p) % 4])))
        }
        fn biome_id(&mut self, p: BlockPos) -> Result<Option<u32>, MaterialRuleError> {
            Ok(Some((hash(7, p) % 4) as u32))
        }
        fn biome_index(&self, name: &str) -> Option<Option<u32>> {
            if name.starts_with("test:unnumbered") {
                return None;
            }
            Some(BIOMES.iter().position(|b| *b == name).map(|i| i as u32))
        }
        fn cold_enough_to_snow(
            &mut self,
            biome: &str,
            p: BlockPos,
            sea: i32,
        ) -> Result<bool, MaterialRuleError> {
            Ok((p.y + biome.len() as i32 + sea).rem_euclid(3) == 0)
        }
        fn bind_noise(&mut self, name: &str) -> Result<Arc<dyn Noise>, DecodeError> {
            Ok(Arc::new(Ramp(name.len() as f64)))
        }
        fn surface_depth(&mut self, x: i32, z: i32) -> i32 {
            (x * 7 + z * 13).rem_euclid(9) - 2
        }
        fn surface_secondary(&mut self, x: i32, z: i32) -> f64 {
            (x * 31 + z * 17).rem_euclid(200) as f64 / 100.0 - 1.0
        }
        fn band(&mut self, p: BlockPos) -> Result<BlockStateId, MaterialRuleError> {
            Ok(BlockStateId(100 + p.y.rem_euclid(5) as u32))
        }
    }
    #[derive(Debug)]
    struct Ramp(f64);
    impl Noise for Ramp {
        fn range(&self) -> Result<[f32; 2], NanRange> {
            Ok([-3.0, 1.0])
        }
        fn get2(&self, x: f64, z: f64) -> f32 {
            self.get3(x, 0.0, z)
        }
        fn get3(&self, x: f64, y: f64, z: f64) -> f32 {
            (((x * 7.0 + y * 3.0 + z * 5.0 + self.0) % 20.0) / 10.0 - 1.0) as f32
        }
    }
    #[derive(Debug)]
    struct Unread;
    impl DensitySampler for Unread {
        fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
            Ok(0.0)
        }
    }

    fn when(if_true: MaterialCondition, then_run: MaterialRule) -> MaterialRule {
        MaterialRule::Condition {
            if_true,
            then_run: Box::new(then_run),
        }
    }
    fn names(names: &[&str]) -> MaterialCondition {
        MaterialCondition::Biome(names.iter().map(|n| (*n).to_owned()).collect())
    }
    fn block(id: u32) -> MaterialRule {
        MaterialRule::Block(BlockStateId(id))
    }
    /// A rule with every condition kind, cached ones tested twice, and an ore vein.
    fn rule() -> MaterialRule {
        use MaterialCondition as C;
        let not = |condition| C::Not(Box::new(condition));
        let water = || C::Water {
            offset: -1,
            surface_depth_multiplier: 0,
            add_stone_depth: true,
        };
        MaterialRule::Sequence(vec![
            when(not(C::Hole), when(C::Steep, block(1))),
            when(
                names(&["test:a", "test:b"]),
                when(
                    C::YAbove {
                        anchor: VerticalAnchor::Absolute(10),
                        surface_depth_multiplier: 1,
                        add_stone_depth: true,
                    },
                    block(2),
                ),
            ),
            when(
                names(&["test:unnumbered_x", "test:c"]),
                when(not(water()), block(3)),
            ),
            when(C::Temperature, when(water(), block(4))),
            when(
                C::AbovePreliminarySurface,
                when(
                    C::StoneDepth {
                        offset: 0,
                        add_surface_depth: true,
                        secondary_depth_range: 6,
                        ceiling: false,
                    },
                    block(5),
                ),
            ),
            when(
                C::NoiseThreshold {
                    noise: "test:n".into(),
                    min: -0.2,
                    max: 0.3,
                    is_3d: false,
                },
                block(6),
            ),
            when(
                C::NoiseThreshold {
                    noise: "test:mm".into(),
                    min: 0.0,
                    max: 1.0,
                    is_3d: true,
                },
                when(
                    C::StoneDepth {
                        offset: 2,
                        add_surface_depth: false,
                        secondary_depth_range: 0,
                        ceiling: true,
                    },
                    block(7),
                ),
            ),
            when(
                C::VerticalGradient {
                    random_name: "test:g".into(),
                    true_at_and_below: VerticalAnchor::Absolute(0),
                    false_at_and_above: VerticalAnchor::Absolute(20),
                },
                when(not(C::Steep), block(8)),
            ),
            MaterialRule::OreVein {
                ore: BlockStateId(20),
                raw_ore: BlockStateId(21),
                filler: BlockStateId(22),
                raw_ore_chance: 0.3,
                density: Arc::new(Unread),
                richness: Arc::new(Unread),
                filler_gap: Arc::new(Unread),
                positive_y: [-30, 40],
            },
            when(not(C::Hole), MaterialRule::Bandlands),
            block(9),
        ])
    }
    fn worker() -> MaterialConditions<XoroshiroRandom, Queries> {
        MaterialConditions::with_possible_biomes(
            WorldGenerationContext::new(-64, 384, 63),
            XoroshiroRandom::new(11).fork_positional(),
            Queries { densities: 0 },
            None,
        )
    }
    type Applied = Result<Option<BlockStateId>, MaterialRuleError>;
    /// Rule `index` applied down columns of `chunk` as the surface walk does, at most `steps` times.
    fn run(
        worker: &mut MaterialConditions<XoroshiroRandom, Queries>,
        index: usize,
        chunk: [i32; 2],
        steps: usize,
    ) -> Vec<Applied> {
        let mut out = Vec::new();
        for (i, (lx, lz)) in [(0, 0), (3, 7), (15, 15), (8, 1), (11, 12)]
            .into_iter()
            .enumerate()
        {
            let (x, z) = (chunk[0] * 16 + lx, chunk[1] * 16 + lz);
            worker.update_xz(x, z, (lx - 4) * (i as i32 % 3), lz - 8);
            for y in (-40..60).rev().step_by(3) {
                let water = if y % 4 == 0 { i32::MIN } else { y + 2 };
                worker.update_y((60 - y) % 7, (y + 40) % 5 + 1, water, y);
                let position = BlockPos::new(x, y, z);
                out.push(worker.try_apply(index, position));
                // Again at the same revisions: every condition answers from its cache.
                if y % 2 == 0 {
                    out.push(worker.try_apply(index, position));
                }
                if out.len() >= steps {
                    return out;
                }
            }
        }
        out
    }
    /// Leave every condition a cache the next fresh worker's first block would read.
    fn poison(rule: &mut CompiledRule<XoroshiroRandom>) {
        fn condition(c: &mut Compiled<XoroshiroRandom>) {
            let column = matches!(
                c.kind,
                Kind::Simple(MaterialCondition::Hole | MaterialCondition::Steep)
            );
            c.revision = FIRST_REVISION + (if column { 1 } else { 2 });
            c.result = None;
            if let Kind::Not(child) = &mut c.kind {
                condition(child);
            }
        }
        match rule {
            CompiledRule::Condition { condition: c, rule } => {
                condition(c);
                poison(rule);
            }
            CompiledRule::Sequence(children) => children.iter_mut().for_each(poison),
            _ => {}
        }
    }

    #[test]
    fn a_lent_rule_reset_for_each_chunk_applies_as_a_fresh_compile() {
        let rule = rule();
        let (mut lending, mut folding) = (None, None);
        let chunks = [
            ([0, 0], usize::MAX),
            ([-3, 5], 40),
            ([7, -2], usize::MAX),
            ([-1, -1], 9),
            ([2, 2], usize::MAX),
            ([-9, 4], usize::MAX),
        ];
        for (i, (chunk, steps)) in chunks.into_iter().enumerate() {
            let mut compiling = worker();
            let compiled = compiling.add_rule(rule.clone()).unwrap();
            let expected = run(&mut compiling, compiled, chunk, steps);
            // Never returned, so each chunk folds `shared.rule` again, as before reuse.
            let mut folded = worker();
            let index = folded.add_shared_rule(&rule, &mut folding).unwrap();
            assert_eq!(run(&mut folded, index, chunk, steps), expected, "{chunk:?}");
            let mut lent = worker();
            let index = lent.add_shared_rule(&rule, &mut lending).unwrap();
            assert_eq!(lent.lent, Some(index));
            assert_eq!(run(&mut lent, index, chunk, steps), expected, "{chunk:?}");
            // A chunk cut short leaves its caches; some leave ones the next chunk would hit.
            if i % 2 == 1 {
                poison(&mut lent.rules[index]);
            }
            lent.return_shared_rule(&mut lending);
            assert!(lending.as_ref().unwrap().unfolded.is_some());
        }
    }

    #[test]
    fn a_rule_reused_without_a_reset_reads_the_last_chunks_caches() {
        let rule = rule();
        let mut shared = None;
        let mut control = worker();
        let index = control.add_shared_rule(&rule, &mut shared).unwrap();
        let mut stale = control.rules[index].fold_biomes(None);
        poison(&mut stale);
        control.rules[index] = stale;
        assert_eq!(
            run(&mut control, index, [0, 0], 1),
            [Err(MaterialRuleError::CachedConditionUnavailable)]
        );
        let mut compiling = worker();
        let compiled = compiling.add_rule(rule).unwrap();
        let expected = run(&mut compiling, compiled, [0, 0], 1);
        assert_ne!(
            expected,
            [Err(MaterialRuleError::CachedConditionUnavailable)]
        );
    }
}
