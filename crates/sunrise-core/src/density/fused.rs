use super::interpolation::CoarseGrid;
use super::*;

const MAX_PLAN_DEPTH: usize = 64;
const MAX_PLAN_NODES: usize = 1024;
const STACK_SCRATCH_COLS: usize = 8;

#[derive(Clone, Copy, Debug)]
enum PlanOp {
    Constant(f32),
    Unary {
        input: u32,
        op: UnaryOp,
    },
    Binary {
        left: u32,
        right: u32,
        op: BinaryOp,
    },
    RangeChoice {
        input: u32,
        min_inclusive: f32,
        max_exclusive: f32,
        when_in_range: u32,
        when_out_of_range: u32,
    },
    Lerp {
        alpha: u32,
        first: u32,
        second: u32,
    },
    Interpolated(u32),
    Beardifier(u32),
    Cache(u32),
}

struct InterpLeaf<'a> {
    sampler: &'a InterpolatedSampler,
    grid: CoarseGrid,
    offset: usize,
    len: usize,
}

/// A cache read whose dense values Phase A copies into the arena at its vanilla DFS point.
struct CacheLeaf<'a> {
    sampler: &'a CachingDensitySampler,
    offset: usize,
}

struct FusedPlan<'a> {
    ops: Vec<PlanOp>,
    interps: Vec<InterpLeaf<'a>>,
    beardifiers: Vec<&'a Beardifier>,
    caches: Vec<CacheLeaf<'a>>,
    has_phase_a: Vec<bool>,
    root: u32,
    scratch_cols: usize,
    arena_len: usize,
}

fn bound_index(field: WorldField) -> usize {
    match field {
        WorldField::BlendAlpha => 0,
        WorldField::BlendOffset => 1,
        WorldField::Beardifier => 2,
    }
}

struct PlanBuilder<'a, 'c> {
    bound_fields: &'a [Option<Arc<dyn DensitySampler>>; 3],
    context: &'c SamplerContext,
    volume: DensityVolume,
    ops: Vec<PlanOp>,
    interps: Vec<InterpLeaf<'a>>,
    beardifiers: Vec<&'a Beardifier>,
    caches: Vec<CacheLeaf<'a>>,
    has_phase_a: Vec<bool>,
    scratch_depth: Vec<usize>,
    min_scratch_cols: usize,
    arena_len: usize,
}

impl<'a, 'c> PlanBuilder<'a, 'c> {
    fn compile(
        root: &'a dyn DensitySampler,
        bound_fields: &'a [Option<Arc<dyn DensitySampler>>; 3],
        context: &'c SamplerContext,
        volume: DensityVolume,
    ) -> Option<FusedPlan<'a>> {
        let mut builder = Self {
            bound_fields,
            context,
            volume,
            ops: Vec::new(),
            interps: Vec::new(),
            beardifiers: Vec::new(),
            caches: Vec::new(),
            has_phase_a: Vec::new(),
            scratch_depth: Vec::new(),
            min_scratch_cols: 0,
            arena_len: 0,
        };
        let root_id = builder.lower(root, 0)?;
        if builder.interps.is_empty()
            || matches!(
                builder.ops[root_id as usize],
                PlanOp::Constant(_)
                    | PlanOp::Interpolated(_)
                    | PlanOp::Beardifier(_)
                    | PlanOp::Cache(_)
            )
        {
            return None;
        }
        let scratch_cols = builder.scratch_depth[root_id as usize].max(builder.min_scratch_cols);
        Some(FusedPlan {
            ops: builder.ops,
            interps: builder.interps,
            beardifiers: builder.beardifiers,
            caches: builder.caches,
            has_phase_a: builder.has_phase_a,
            root: root_id,
            scratch_cols,
            arena_len: builder.arena_len,
        })
    }

    fn reserve_arena(&mut self, len: usize) -> Option<usize> {
        let offset = self.arena_len;
        let total = offset.checked_add(len)?;
        if total > isize::MAX as usize / size_of::<f32>() {
            return None;
        }
        self.arena_len = total;
        Some(offset)
    }

    fn push_op(&mut self, op: PlanOp, has_phase_a: bool, scratch_depth: usize) -> Option<u32> {
        if self.ops.len() >= MAX_PLAN_NODES {
            return None;
        }
        let id = self.ops.len() as u32;
        self.ops.push(op);
        self.has_phase_a.push(has_phase_a);
        self.scratch_depth.push(scratch_depth);
        Some(id)
    }

    fn lower_value(&mut self, value: &'a DensityValue, depth: usize) -> Option<u32> {
        match value {
            DensityValue::Constant(v) => self.push_op(PlanOp::Constant(*v), false, 0),
            DensityValue::Sampler(s) => self.lower(&**s, depth),
        }
    }

    fn lower(&mut self, sampler: &'a dyn DensitySampler, depth: usize) -> Option<u32> {
        if depth > MAX_PLAN_DEPTH {
            return None;
        }
        match sampler.fused_node()? {
            FusedNode::Constant(v) => self.push_op(PlanOp::Constant(v), false, 0),
            FusedNode::Unary { input, op } => {
                let input = self.lower(&**input, depth + 1)?;
                let has_phase_a = self.has_phase_a[input as usize];
                let scratch_depth = self.scratch_depth[input as usize];
                self.push_op(PlanOp::Unary { input, op }, has_phase_a, scratch_depth)
            }
            FusedNode::Binary { left, right, op } => {
                let left = self.lower(&**left, depth + 1)?;
                let right = self.lower(&**right, depth + 1)?;
                let has_phase_a =
                    self.has_phase_a[left as usize] || self.has_phase_a[right as usize];
                let scratch_depth =
                    self.scratch_depth[left as usize].max(1 + self.scratch_depth[right as usize]);
                self.push_op(
                    PlanOp::Binary { left, right, op },
                    has_phase_a,
                    scratch_depth,
                )
            }
            FusedNode::RangeChoice {
                input,
                min_inclusive,
                max_exclusive,
                when_in_range,
                when_out_of_range,
            } => {
                let when_in_range = self.lower(&**when_in_range, depth + 1)?;
                let input = self.lower(&**input, depth + 1)?;
                let when_out_of_range = self.lower(&**when_out_of_range, depth + 1)?;
                let has_phase_a = self.has_phase_a[when_in_range as usize]
                    || self.has_phase_a[input as usize]
                    || self.has_phase_a[when_out_of_range as usize];
                let scratch_depth = (1 + self.scratch_depth[input as usize])
                    .max(1 + self.scratch_depth[when_in_range as usize])
                    .max(2 + self.scratch_depth[when_out_of_range as usize]);
                if self.has_phase_a[when_out_of_range as usize] {
                    self.min_scratch_cols = self
                        .min_scratch_cols
                        .max(1 + self.scratch_depth[input as usize]);
                }
                self.push_op(
                    PlanOp::RangeChoice {
                        input,
                        min_inclusive,
                        max_exclusive,
                        when_in_range,
                        when_out_of_range,
                    },
                    has_phase_a,
                    scratch_depth,
                )
            }
            FusedNode::Lerp {
                alpha,
                first,
                second,
            } => {
                let alpha = self.lower(&**alpha, depth + 1)?;
                let first = self.lower_value(first, depth + 1)?;
                let second = self.lower_value(second, depth + 1)?;
                let has_phase_a = self.has_phase_a[alpha as usize]
                    || self.has_phase_a[first as usize]
                    || self.has_phase_a[second as usize];
                let scratch_depth = self.scratch_depth[alpha as usize]
                    .max(1 + self.scratch_depth[first as usize])
                    .max(2 + self.scratch_depth[second as usize]);
                if self.has_phase_a[first as usize] || self.has_phase_a[second as usize] {
                    self.min_scratch_cols = self
                        .min_scratch_cols
                        .max(1 + self.scratch_depth[alpha as usize]);
                }
                self.push_op(
                    PlanOp::Lerp {
                        alpha,
                        first,
                        second,
                    },
                    has_phase_a,
                    scratch_depth,
                )
            }
            FusedNode::Interpolated(interp) => {
                let Ok(Some(grid)) = interp.fused_coarse_grid(self.context, self.volume) else {
                    return None;
                };
                let len = grid.coarse.size();
                let offset = self.reserve_arena(len)?;
                let idx = self.interps.len() as u32;
                self.interps.push(InterpLeaf {
                    sampler: interp,
                    grid,
                    offset,
                    len,
                });
                self.push_op(PlanOp::Interpolated(idx), true, 0)
            }
            FusedNode::ContextBound { field, fallback } => {
                let bound_fields = self.bound_fields;
                let target = bound_fields[bound_index(field)]
                    .as_ref()
                    .unwrap_or(fallback);
                self.lower(&**target, depth + 1)
            }
            FusedNode::Beardifier(beardifier) => {
                let idx = self.beardifiers.len() as u32;
                self.beardifiers.push(beardifier);
                self.push_op(PlanOp::Beardifier(idx), false, 0)
            }
            FusedNode::Cache(cache) => {
                self.context.caches.as_ref()?;
                let offset = self.reserve_arena(self.volume.size())?;
                let idx = self.caches.len() as u32;
                self.caches.push(CacheLeaf {
                    sampler: cache,
                    offset,
                });
                self.push_op(PlanOp::Cache(idx), true, 0)
            }
        }
    }
}

struct PhaseA<'a, 'p> {
    plan: &'a FusedPlan<'p>,
    context: &'a mut SamplerContext,
    arena: &'a mut [f32],
    volume: DensityVolume,
    scratch: &'a mut [f32],
}

impl PhaseA<'_, '_> {
    fn eval_selector_column(
        &mut self,
        node_id: u32,
        col: (usize, usize),
        col_mask: Option<&[u64]>,
    ) -> &[f32] {
        let sy = self.volume.sizes()[1];
        let (col_buf, eval_scratch) = self.scratch.split_at_mut(sy);
        let env = EvalEnv {
            plan: self.plan,
            arena: self.arena,
            volume: self.volume,
        };
        env.eval_column(node_id, col, col_mask, col_buf, eval_scratch);
        &self.scratch[..sy]
    }

    fn run(&mut self, node_id: u32, needed: Option<&[u64]>) -> Result<(), SampleError> {
        if !self.plan.has_phase_a[node_id as usize] {
            return Ok(());
        }
        match self.plan.ops[node_id as usize] {
            PlanOp::Constant(_) | PlanOp::Beardifier(_) => Ok(()),
            PlanOp::Interpolated(idx) => {
                let leaf = &self.plan.interps[idx as usize];
                leaf.sampler.sample_coarse_buffer(
                    self.context,
                    self.volume,
                    &leaf.grid,
                    needed,
                    &mut self.arena[leaf.offset..leaf.offset + leaf.len],
                )
            }
            PlanOp::Cache(idx) => {
                let leaf = &self.plan.caches[idx as usize];
                let len = self.volume.size();
                leaf.sampler.sample_volume(
                    self.context,
                    &mut self.arena[leaf.offset..leaf.offset + len],
                    self.volume,
                )
            }
            PlanOp::Unary { input, .. } => self.run(input, needed),
            PlanOp::Binary { left, right, .. } => {
                self.run(left, needed)?;
                self.run(right, needed)
            }
            PlanOp::RangeChoice {
                input,
                min_inclusive,
                max_exclusive,
                when_in_range,
                when_out_of_range,
            } => {
                // Vanilla evaluates `when_in_range` before `input` in bulk.
                self.run(when_in_range, needed)?;
                self.run(input, needed)?;
                if !self.plan.has_phase_a[when_out_of_range as usize] {
                    return Ok(());
                }
                let [sx, sy, sz] = self.volume.sizes();
                let words = mask_words(sy);
                let mut outside_needed = vec![0u64; sx * sz * words];
                for z in 0..sz {
                    for x in 0..sx {
                        let col_base = (x + z * sx) * words;
                        let col_mask = needed.map(|n| &n[col_base..col_base + words]);
                        if col_mask.is_some_and(|m| m.iter().all(|&w| w == 0)) {
                            continue;
                        }
                        let values = self.eval_selector_column(input, (x, z), col_mask);
                        for (word, chunk) in values.chunks(64).enumerate() {
                            let wanted = col_mask.map_or(u64::MAX, |m| m[word]);
                            if wanted == 0 {
                                continue;
                            }
                            let mut read = 0u64;
                            for (bit, &v) in chunk.iter().enumerate() {
                                let outside = !(v >= min_inclusive && v < max_exclusive);
                                read |= u64::from(outside) << bit;
                            }
                            outside_needed[col_base + word] = read & wanted;
                        }
                    }
                }
                self.run(when_out_of_range, Some(&outside_needed))
            }
            PlanOp::Lerp {
                alpha,
                first,
                second,
            } => {
                self.run(alpha, needed)?;
                let need_first = self.plan.has_phase_a[first as usize];
                let need_second = self.plan.has_phase_a[second as usize];
                if !need_first && !need_second {
                    return Ok(());
                }
                let [sx, sy, sz] = self.volume.sizes();
                let words = mask_words(sy);
                let mask_len = sx * sz * words;
                let mut first_needed = if need_first {
                    vec![0u64; mask_len]
                } else {
                    Vec::new()
                };
                let mut second_needed = if need_second {
                    vec![0u64; mask_len]
                } else {
                    Vec::new()
                };
                for z in 0..sz {
                    for x in 0..sx {
                        let col_base = (x + z * sx) * words;
                        let col_mask = needed.map(|n| &n[col_base..col_base + words]);
                        if col_mask.is_some_and(|m| m.iter().all(|&w| w == 0)) {
                            continue;
                        }
                        let values = self.eval_selector_column(alpha, (x, z), col_mask);
                        for (word, chunk) in values.chunks(64).enumerate() {
                            let wanted = col_mask.map_or(u64::MAX, |m| m[word]);
                            if wanted == 0 {
                                continue;
                            }
                            if need_first {
                                let mut bits = 0u64;
                                for (bit, &a) in chunk.iter().enumerate() {
                                    bits |= u64::from(a != 1.0) << bit;
                                }
                                first_needed[col_base + word] = bits & wanted;
                            }
                            if need_second {
                                let mut bits = 0u64;
                                for (bit, &a) in chunk.iter().enumerate() {
                                    bits |= u64::from(a != 0.0) << bit;
                                }
                                second_needed[col_base + word] = bits & wanted;
                            }
                        }
                    }
                }
                if need_first {
                    self.run(first, Some(&first_needed))?;
                }
                if need_second {
                    self.run(second, Some(&second_needed))?;
                }
                Ok(())
            }
        }
    }
}

struct EvalEnv<'a, 'p> {
    plan: &'a FusedPlan<'p>,
    arena: &'a [f32],
    volume: DensityVolume,
}

impl EvalEnv<'_, '_> {
    fn eval_column(
        &self,
        node_id: u32,
        col: (usize, usize),
        col_mask: Option<&[u64]>,
        out: &mut [f32],
        scratch: &mut [f32],
    ) {
        let [sx, sy, _] = self.volume.sizes();
        let (x, z) = col;
        match self.plan.ops[node_id as usize] {
            PlanOp::Constant(value) => out.fill(value),
            PlanOp::Interpolated(idx) => {
                let leaf = &self.plan.interps[idx as usize];
                let coarse = &self.arena[leaf.offset..leaf.offset + leaf.len];
                match col_mask {
                    Some(mask) => leaf.sampler.interpolate_column_masked(
                        self.volume,
                        &leaf.grid,
                        coarse,
                        x,
                        z,
                        Some(mask),
                        out,
                    ),
                    None => {
                        leaf.sampler
                            .interpolate_column(self.volume, &leaf.grid, coarse, x, z, out)
                    }
                }
            }
            PlanOp::Beardifier(idx) => {
                self.plan.beardifiers[idx as usize].sample_volume_column(self.volume, x, z, out);
            }
            PlanOp::Cache(idx) => {
                let start = self.plan.caches[idx as usize].offset + (x + z * sx) * sy;
                out.copy_from_slice(&self.arena[start..start + sy]);
            }
            PlanOp::Unary { input, op } => {
                self.eval_column(input, col, col_mask, out, scratch);
                op.apply_bulk(out);
            }
            PlanOp::Binary { left, right, op } => {
                self.eval_column(left, col, col_mask, out, scratch);
                let (tmp, rest) = scratch.split_at_mut(sy);
                self.eval_column(right, col, col_mask, tmp, rest);
                op.apply_bulk(out, tmp);
            }
            PlanOp::RangeChoice {
                input,
                min_inclusive,
                max_exclusive,
                when_in_range,
                when_out_of_range,
            } => {
                let (sel, rest) = scratch.split_at_mut(sy);
                self.eval_column(input, col, col_mask, sel, rest);
                let words = mask_words(sy);
                let mut in_mask = [0u64; MAX_MASK_WORDS];
                let mut out_mask = [0u64; MAX_MASK_WORDS];
                let mut any_in = false;
                let mut any_out = false;
                for (word, chunk) in sel.chunks(64).enumerate() {
                    let wanted = col_mask.map_or(u64::MAX, |m| m[word]);
                    if wanted == 0 {
                        continue;
                    }
                    let mut in_bits = 0u64;
                    let mut out_bits = 0u64;
                    for (bit, &v) in chunk.iter().enumerate() {
                        let is_in = v >= min_inclusive && v < max_exclusive;
                        in_bits |= u64::from(is_in) << bit;
                        out_bits |= u64::from(!is_in) << bit;
                    }
                    in_bits &= wanted;
                    out_bits &= wanted;
                    in_mask[word] = in_bits;
                    out_mask[word] = out_bits;
                    any_in |= in_bits != 0;
                    any_out |= out_bits != 0;
                }
                if !any_in && !any_out {
                    return;
                }
                if !any_out {
                    return self.eval_column(when_in_range, col, col_mask, out, rest);
                }
                if !any_in {
                    return self.eval_column(when_out_of_range, col, col_mask, out, rest);
                }
                self.eval_column(when_in_range, col, Some(&in_mask[..words]), out, rest);
                let (outside, rest2) = rest.split_at_mut(sy);
                self.eval_column(
                    when_out_of_range,
                    col,
                    Some(&out_mask[..words]),
                    outside,
                    rest2,
                );
                for ((o, &i), &out_v) in out.iter_mut().zip(sel.iter()).zip(outside.iter()) {
                    let keep = u32::from(i >= min_inclusive && i < max_exclusive).wrapping_neg();
                    *o = f32::from_bits((o.to_bits() & keep) | (out_v.to_bits() & !keep));
                }
            }
            PlanOp::Lerp {
                alpha,
                first,
                second,
            } => {
                self.eval_column(alpha, col, col_mask, out, scratch);
                let words = mask_words(sy);
                let mut first_mask = [0u64; MAX_MASK_WORDS];
                let mut second_mask = [0u64; MAX_MASK_WORDS];
                let mut any_first = false;
                let mut any_second = false;
                for (word, chunk) in out.chunks(64).enumerate() {
                    let wanted = col_mask.map_or(u64::MAX, |m| m[word]);
                    if wanted == 0 {
                        continue;
                    }
                    let mut f_bits = 0u64;
                    let mut s_bits = 0u64;
                    for (bit, &a) in chunk.iter().enumerate() {
                        f_bits |= u64::from(a != 1.0) << bit;
                        s_bits |= u64::from(a != 0.0) << bit;
                    }
                    f_bits &= wanted;
                    s_bits &= wanted;
                    first_mask[word] = f_bits;
                    second_mask[word] = s_bits;
                    any_first |= f_bits != 0;
                    any_second |= s_bits != 0;
                }
                if !any_first && !any_second {
                    return;
                }
                if !any_second {
                    return self.eval_column(first, col, col_mask, out, scratch);
                }
                if !any_first {
                    return self.eval_column(second, col, col_mask, out, scratch);
                }
                let (tmp1, rest1) = scratch.split_at_mut(sy);
                self.eval_column(first, col, Some(&first_mask[..words]), tmp1, rest1);
                let (tmp2, rest2) = rest1.split_at_mut(sy);
                self.eval_column(second, col, Some(&second_mask[..words]), tmp2, rest2);
                for ((a, &f), &s) in out.iter_mut().zip(tmp1.iter()).zip(tmp2.iter()) {
                    *a = selection::interpolate(*a, f, s);
                }
            }
        }
    }
}

#[inline(never)]
fn execute_plan(
    plan: &FusedPlan<'_>,
    context: &mut SamplerContext,
    buffer: &mut [f32],
    volume: DensityVolume,
) -> Result<(), SampleError> {
    let [sx, sy, sz] = volume.sizes();
    let scratch_len = plan.scratch_cols * sy;
    let mut empty_scratch = [];
    let mut stack_scratch;
    let mut heap_scratch;
    let scratch: &mut [f32] = if scratch_len == 0 {
        &mut empty_scratch
    } else if plan.scratch_cols <= STACK_SCRATCH_COLS {
        stack_scratch = [0.0f32; STACK_SCRATCH_COLS * MAX_MASK_Y];
        &mut stack_scratch[..scratch_len]
    } else {
        heap_scratch = vec![0.0f32; scratch_len];
        &mut heap_scratch
    };
    context.with_buffer(plan.arena_len, |context, arena| {
        PhaseA {
            plan,
            context,
            arena: &mut *arena,
            volume,
            scratch: &mut *scratch,
        }
        .run(plan.root, None)?;
        let env = EvalEnv {
            plan,
            arena,
            volume,
        };
        for z in 0..sz {
            for x in 0..sx {
                let col_offset = (x + z * sx) * sy;
                let out = &mut buffer[col_offset..col_offset + sy];
                env.eval_column(plan.root, (x, z), None, out, scratch);
            }
        }
        Ok(())
    })
}

/// Evaluates an interpolated density graph in two phases (coarse DFS then fused column streaming), returning `Ok(false)` when ineligible, decided before any cache cell is touched.
pub fn sample_volume_fused(
    root: &dyn DensitySampler,
    context: &mut SamplerContext,
    buffer: &mut [f32],
    volume: DensityVolume,
) -> Result<bool, SampleError> {
    if context.sparse
        || context.capture.is_some()
        || volume.steps() != [1; 3]
        || buffer.len() != volume.size()
        || volume.sizes()[1] > MAX_MASK_Y
    {
        return Ok(false);
    }
    let bound_fields = [
        context.field_sampler(WorldField::BlendAlpha).cloned(),
        context.field_sampler(WorldField::BlendOffset).cloned(),
        context.field_sampler(WorldField::Beardifier).cloned(),
    ];
    let Some(plan) = PlanBuilder::compile(root, &bound_fields, context, volume) else {
        return Ok(false);
    };
    execute_plan(&plan, context, buffer, volume)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{noise::PerlinNoise, random::LegacyRandom};

    fn noise(seed: i64, xz_scale: f64, y_scale: f64) -> Arc<dyn DensitySampler> {
        Arc::new(NoiseSampler {
            noise: Arc::new(PerlinNoise::new(&mut LegacyRandom::new(seed))),
            xz_scale,
            y_scale,
        })
    }

    fn interp(
        input: Arc<dyn DensitySampler>,
        cell_xz: i32,
        cell_y: i32,
    ) -> Arc<dyn DensitySampler> {
        Arc::new(InterpolatedSampler::new(input, cell_xz, cell_y).unwrap())
    }

    #[test]
    fn fused_matches_sample_volume_bit_for_bit_across_all_supported_nodes() {
        let beardifier: Arc<dyn DensitySampler> = Arc::new(Beardifier::new(
            vec![RigidPiece {
                bounds: StructureBounds::new([-12, -20, 18], [-8, -12, 22]).unwrap(),
                adjustment: TerrainAdjustment::BeardThin,
                ground_level_delta: 1,
            }],
            vec![JigsawJunction {
                source_x: -10,
                source_ground_y: -16,
                source_z: 20,
            }],
            StructureBounds::new([-32, -48, 0], [16, 16, 48]),
        ));
        let cached_leaf: Arc<dyn DensitySampler> =
            Arc::new(CachingDensitySampler::new(0, noise(101, 0.05, 0.07)).unwrap());
        let selector = interp(noise(1, 0.07, 0.09), 4, 8);
        let in_branch: Arc<dyn DensitySampler> = Arc::new(UnarySampler {
            input: interp(noise(2, 0.11, 0.13), 4, 8),
            operation: UnaryOp::Squeeze,
        });
        let alpha: Arc<dyn DensitySampler> = Arc::new(UnarySampler {
            input: Arc::new(UnarySampler {
                input: interp(noise(3, 0.08, 0.12), 4, 4),
                operation: UnaryOp::Multiply(2.5),
            }),
            operation: UnaryOp::Clamp { min: 0.0, max: 1.0 },
        });
        let lerp_node: Arc<dyn DensitySampler> = Arc::new(LerpSampler {
            alpha,
            first: DensityValue::Constant(-0.25),
            second: DensityValue::Sampler(interp(noise(4, 0.06, 0.1), 4, 8)),
        });
        let out_branch: Arc<dyn DensitySampler> = Arc::new(BinarySampler {
            left: lerp_node,
            right: Arc::new(BinarySampler {
                left: Arc::new(ContextBoundSampler::new(WorldField::Beardifier)),
                right: cached_leaf.clone(),
                operation: BinaryOp::Add,
            }),
            operation: BinaryOp::Minimum { right_min: -1.0 },
        });
        let choice: Arc<dyn DensitySampler> = Arc::new(RangeChoiceSampler {
            input: selector,
            min_inclusive: -0.15,
            max_exclusive: 0.25,
            when_in_range: in_branch,
            when_out_of_range: out_branch,
        });
        let root: Arc<dyn DensitySampler> = Arc::new(BinarySampler {
            left: Arc::new(UnarySampler {
                input: choice,
                operation: UnaryOp::Multiply(0.64),
            }),
            right: Arc::new(ContextBoundSampler::new(WorldField::BlendAlpha)),
            operation: BinaryOp::Maximum { right_max: 1.0 },
        });
        let fields = WorldFields::default().with_field(WorldField::Beardifier, beardifier);
        for volume in [
            DensityVolume::new([8, MAX_MASK_Y as i32, 8], [-16, -64, 16], [1; 3]).unwrap(),
            DensityVolume::new([5, 70, 3], [-13, -23, 17], [1; 3]).unwrap(),
        ] {
            let mut ref_ctx = SamplerContext::cached().with_world_fields(fields.clone());
            let mut fused_ctx = SamplerContext::cached().with_world_fields(fields.clone());
            let mut expected = vec![19.0; volume.size()];
            let mut actual = vec![-23.0; volume.size()];
            root.sample_volume(&mut ref_ctx, &mut expected, volume)
                .unwrap();
            let used = sample_volume_fused(&*root, &mut fused_ctx, &mut actual, volume).unwrap();
            assert!(used, "expected fused path for {volume:?}");
            assert_eq!(
                actual.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                "{volume:?}"
            );
            let sample_pos = volume.minimum();
            assert_eq!(
                cached_leaf
                    .sample_value(&mut fused_ctx, sample_pos)
                    .unwrap()
                    .to_bits(),
                cached_leaf
                    .sample_value(&mut ref_ctx, sample_pos)
                    .unwrap()
                    .to_bits()
            );
        }
    }

    #[test]
    fn fused_bails_out_cleanly_leaving_buffer_untouched() {
        let bare = interp(noise(7, 0.1, 0.1), 4, 8);
        let unary: Arc<dyn DensitySampler> = Arc::new(UnarySampler {
            input: bare.clone(),
            operation: UnaryOp::Negate,
        });
        let vol = DensityVolume::new([4, 16, 4], [0; 3], [1; 3]).unwrap();

        let mut buf = vec![19.0; vol.size()];
        assert!(
            !sample_volume_fused(&*unary, &mut SamplerContext::sparse(), &mut buf, vol).unwrap()
        );
        assert!(buf.iter().all(|&v| v == 19.0));

        let mut capture_ctx = SamplerContext::cached();
        capture_ctx.capture_lattice();
        assert!(!sample_volume_fused(&*unary, &mut capture_ctx, &mut buf, vol).unwrap());
        assert!(buf.iter().all(|&v| v == 19.0));

        let strided = DensityVolume::new([2, 4, 2], [0; 3], [2, 1, 1]).unwrap();
        let mut sbuf = vec![19.0; strided.size()];
        assert!(
            !sample_volume_fused(&*unary, &mut SamplerContext::default(), &mut sbuf, strided)
                .unwrap()
        );
        assert!(sbuf.iter().all(|&v| v == 19.0));

        let mut short = vec![19.0; vol.size() - 1];
        assert!(
            !sample_volume_fused(&*unary, &mut SamplerContext::default(), &mut short, vol).unwrap()
        );
        assert!(short.iter().all(|&v| v == 19.0));

        let mut tall_buf = vec![19.0; (MAX_MASK_Y + 1) * 4];
        let tall = DensityVolume::new([2, MAX_MASK_Y as i32 + 1, 2], [0; 3], [1; 3]).unwrap();
        assert!(
            !sample_volume_fused(&*unary, &mut SamplerContext::default(), &mut tall_buf, tall)
                .unwrap()
        );
        assert!(tall_buf.iter().all(|&v| v == 19.0));

        assert!(
            !sample_volume_fused(&*bare, &mut SamplerContext::default(), &mut buf, vol).unwrap()
        );
        assert!(buf.iter().all(|&v| v == 19.0));

        let with_cache = BinarySampler {
            left: bare.clone(),
            right: Arc::new(CachingDensitySampler::new(0, noise(9, 0.1, 0.1)).unwrap()),
            operation: BinaryOp::Add,
        };
        assert!(
            !sample_volume_fused(&with_cache, &mut SamplerContext::default(), &mut buf, vol)
                .unwrap()
        );
        assert!(buf.iter().all(|&v| v == 19.0));

        let unsupported = BinarySampler {
            left: bare,
            right: Arc::new(GradientSampler::new(
                Axis::Y,
                TilingMode::ClampToEdge,
                0,
                16,
                0.0,
                1.0,
            )),
            operation: BinaryOp::Add,
        };
        assert!(
            !sample_volume_fused(&unsupported, &mut SamplerContext::default(), &mut buf, vol)
                .unwrap()
        );
        assert!(buf.iter().all(|&v| v == 19.0));
    }

    #[test]
    fn fused_preserves_nan_signed_zero_and_range_choice_edges() {
        #[derive(Debug)]
        struct SpecialLattice;
        impl DensitySampler for SpecialLattice {
            fn sample_value(
                &self,
                _: &mut SamplerContext,
                p: [i32; 3],
            ) -> Result<f32, SampleError> {
                const VALUES: [f32; 8] = [
                    0.0,
                    -0.0,
                    1.0,
                    f32::NAN,
                    f32::INFINITY,
                    -0.5,
                    0.5,
                    f32::NEG_INFINITY,
                ];
                let idx = (p[0].wrapping_mul(3) ^ p[1].wrapping_mul(5) ^ p[2].wrapping_mul(7))
                    .rem_euclid(VALUES.len() as i32) as usize;
                Ok(VALUES[idx])
            }
        }
        let special = interp(Arc::new(SpecialLattice), 2, 2);
        let volume = DensityVolume::new([4, 16, 4], [-2, -4, -2], [1; 3]).unwrap();
        for (min, max) in [(-0.5, 0.5), (0.0, 0.0), (f32::NAN, 1.0)] {
            let root = RangeChoiceSampler {
                input: special.clone(),
                min_inclusive: min,
                max_exclusive: max,
                when_in_range: Arc::new(LerpSampler {
                    alpha: special.clone(),
                    first: DensityValue::Sampler(interp(noise(11, 0.2, 0.2), 2, 2)),
                    second: DensityValue::Constant(-0.0),
                }),
                when_out_of_range: Arc::new(BinarySampler {
                    left: special.clone(),
                    right: Arc::new(ConstantSampler(0.25)),
                    operation: BinaryOp::Multiply,
                }),
            };
            let mut expected = vec![0.0; volume.size()];
            let mut actual = vec![0.0; volume.size()];
            root.sample_volume(&mut SamplerContext::default(), &mut expected, volume)
                .unwrap();
            assert!(
                sample_volume_fused(&root, &mut SamplerContext::default(), &mut actual, volume)
                    .unwrap()
            );
            for (i, (a, b)) in actual.iter().zip(&expected).enumerate() {
                assert!(
                    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
                    "[{min}, {max}) idx={i}: got {a:?} ({:#x}) expected {b:?} ({:#x})",
                    a.to_bits(),
                    b.to_bits()
                );
            }
        }
    }

    #[test]
    fn fused_cache_reads_survive_eviction_and_leave_cells_as_the_regular_path_does() {
        #[derive(Debug)]
        struct Ramp;
        impl DensitySampler for Ramp {
            fn sample_value(
                &self,
                _: &mut SamplerContext,
                p: [i32; 3],
            ) -> Result<f32, SampleError> {
                Ok(if p[1] <= 0 { 0.1 } else { -0.1 })
            }
        }
        let shared: Arc<dyn DensitySampler> =
            Arc::new(CachingDensitySampler::new(0, interp(Arc::new(Ramp), 4, 8)).unwrap());
        let volume = DensityVolume::new([4, 16, 4], [0; 3], [1; 3]).unwrap();
        let probe = [0, 4, 0];
        let scalar = shared
            .sample_value(&mut SamplerContext::cached(), probe)
            .unwrap();
        assert_eq!(scalar.to_bits(), 0.0f32.to_bits());
        let bulk = f32::from_bits(0x3180_0000);
        // Dense read then coarse eviction leaves the coarse cell; the reverse leaves the dense one.
        for (dense_first, probed) in [(true, scalar), (false, bulk)] {
            let (left, right) = if dense_first {
                (shared.clone(), interp(shared.clone(), 4, 8))
            } else {
                (interp(shared.clone(), 4, 8), shared.clone())
            };
            let root = BinarySampler {
                left,
                right,
                operation: BinaryOp::Add,
            };
            let mut regular_ctx = SamplerContext::cached();
            let mut expected = vec![0.0; volume.size()];
            root.sample_volume(&mut regular_ctx, &mut expected, volume)
                .unwrap();
            let mut fused_ctx = SamplerContext::cached();
            let mut actual = vec![0.0; volume.size()];
            assert!(sample_volume_fused(&root, &mut fused_ctx, &mut actual, volume).unwrap());
            assert_eq!(
                actual.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
            );
            let expected_probe = shared.sample_value(&mut regular_ctx, probe).unwrap();
            let actual_probe = shared.sample_value(&mut fused_ctx, probe).unwrap();
            assert_eq!(expected_probe.to_bits(), probed.to_bits());
            assert_eq!(actual_probe.to_bits(), probed.to_bits());
        }
    }
}
