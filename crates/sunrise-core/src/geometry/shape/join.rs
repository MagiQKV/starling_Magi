use super::{ShapeError, VoxelShape, volume};
use crate::geometry::{Aabb, Axis, COLLISION_EPSILON, Vec3};

const STACK_MERGE_CAP: usize = 64;

/// Vanilla's `BooleanOp` as a 4-bit truth table indexed by `(first << 1) | second`; unbounded ops (`apply(false, false)`) fail on join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeOp(u8);
impl ShapeOp {
    /// Neither shape's cells: an empty result.
    pub const FALSE: Self = Self(0);
    /// Both shapes' cells: the intersection.
    pub const AND: Self = Self(8);
    /// Either shape's cells: the union.
    pub const OR: Self = Self(14);
    /// Exactly one shape's cells: the symmetric difference.
    pub const XOR: Self = Self(6);
    /// The first shape's cells alone: the difference, first minus second.
    pub const ONLY_FIRST: Self = Self(4);
    /// The second shape's cells alone: the difference, second minus first.
    pub const ONLY_SECOND: Self = Self(2);
    /// Construct a `BooleanOp` from its four truth-table bits, `(first << 1) | second`.
    pub const fn from_truth_table(bits: u8) -> Self {
        Self(bits & 15)
    }
    /// Evaluate the operation for a cell with occupancy `(first, second)`.
    pub const fn apply(self, first: bool, second: bool) -> bool {
        self.0 & (1 << ((first as u8) * 2 + second as u8)) != 0
    }
    fn validate(self) -> Result<(), ShapeError> {
        if self.apply(false, false) {
            Err(ShapeError::UnboundedBoolean)
        } else {
            Ok(())
        }
    }
}

struct Merger {
    coords: Vec<f64>,
    first: Vec<i32>,
    second: Vec<i32>,
    cube_range: bool,
    discrete_cube: bool,
}

impl VoxelShape {
    /// Shapes.joinUnoptimized, preserving merged coordinates and cube metadata.
    pub fn join_unoptimized(&self, other: &Self, operation: ShapeOp) -> Result<Self, ShapeError> {
        operation.validate()?;
        if self.same_identity(other) {
            return Ok(if operation.apply(true, true) {
                self.clone()
            } else {
                Self::empty()
            });
        }
        let only_first = operation.apply(true, false);
        let only_second = operation.apply(false, true);
        if self.is_empty() {
            return Ok(if only_second {
                other.clone()
            } else {
                Self::empty()
            });
        }
        if other.is_empty() {
            return Ok(if only_first {
                self.clone()
            } else {
                Self::empty()
            });
        }
        let mergers = self.mergers(other, only_first, only_second)?;
        let sizes = std::array::from_fn(|i| mergers[i].coords.len() - 1);
        let count = volume(sizes)?;
        let mut occupied = Vec::with_capacity(count);
        for x in 0..sizes[0] {
            for y in 0..sizes[1] {
                for z in 0..sizes[2] {
                    let a = self.is_full(
                        mergers[0].first[x],
                        mergers[1].first[y],
                        mergers[2].first[z],
                    );
                    let b = other.is_full(
                        mergers[0].second[x],
                        mergers[1].second[y],
                        mergers[2].second[z],
                    );
                    occupied.push(operation.apply(a, b));
                }
            }
        }
        let [x, y, z] = mergers;
        let coordinate_cubes = [x.cube_range, y.cube_range, z.cube_range];
        let cube = x.discrete_cube && y.discrete_cube && z.discrete_cube;
        let shape = Self::build(
            [x.coords, y.coords, z.coords],
            &occupied,
            cube,
            coordinate_cubes,
        )?;
        if shape.is_empty() {
            shape.with_discrete_bounds([i32::MAX; 3], [i32::MIN + 1; 3])
        } else {
            Ok(shape)
        }
    }
    /// Shapes.joinIsNotEmpty without allocating the result occupancy or boxes.
    pub fn join_is_not_empty(&self, other: &Self, operation: ShapeOp) -> Result<bool, ShapeError> {
        self.join_is_not_empty_with(other, operation, true)
    }
    pub(super) fn join_is_not_empty_allocating(
        &self,
        other: &Self,
        operation: ShapeOp,
    ) -> Result<bool, ShapeError> {
        self.join_is_not_empty_with(other, operation, false)
    }
    fn join_is_not_empty_with(
        &self,
        other: &Self,
        operation: ShapeOp,
        allow_stack: bool,
    ) -> Result<bool, ShapeError> {
        operation.validate()?;
        let a_empty = self.is_empty();
        let b_empty = other.is_empty();
        if a_empty || b_empty {
            return Ok(operation.apply(!a_empty, !b_empty));
        }
        if self.same_identity(other) {
            return Ok(operation.apply(true, true));
        }
        let only_first = operation.apply(true, false);
        let only_second = operation.apply(false, true);
        for axis in Axis::ALL {
            if self.max(axis) < other.min(axis) - COLLISION_EPSILON
                || other.max(axis) < self.min(axis) - COLLISION_EPSILON
            {
                return Ok(only_first || only_second);
            }
        }
        if allow_stack
            && self.all_coords_finite()
            && other.all_coords_finite()
            && let Some(hit) =
                self.try_join_is_not_empty_stack(other, operation, only_first, only_second)?
        {
            return Ok(hit);
        }
        let mergers = self.mergers(other, only_first, only_second)?;
        let sizes = std::array::from_fn(|i| mergers[i].coords.len() - 1);
        volume(sizes)?;
        for x in 0..sizes[0] {
            for y in 0..sizes[1] {
                for z in 0..sizes[2] {
                    if operation.apply(
                        self.is_full(
                            mergers[0].first[x],
                            mergers[1].first[y],
                            mergers[2].first[z],
                        ),
                        other.is_full(
                            mergers[0].second[x],
                            mergers[1].second[y],
                            mergers[2].second[z],
                        ),
                    ) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
    fn all_coords_finite(&self) -> bool {
        Axis::ALL
            .into_iter()
            .all(|axis| self.coordinates(axis).iter().all(|c| c.is_finite()))
    }
    pub(super) fn intersects_aabb_with_offset(
        &self,
        offset: Option<Vec3>,
        aabb: Aabb,
    ) -> Result<bool, ShapeError> {
        let reference = || {
            let entity = Self::from_box(aabb)?;
            match offset {
                Some(off) => self
                    .moved(off)
                    .join_is_not_empty_allocating(&entity, ShapeOp::AND),
                None => self.join_is_not_empty_allocating(&entity, ShapeOp::AND),
            }
        };
        if offset.is_some_and(|off| !off.is_finite())
            || !aabb.min_position().is_finite()
            || !aabb.max_position().is_finite()
        {
            return reference();
        }
        if self.is_empty()
            || Axis::ALL
                .into_iter()
                .any(|axis| aabb.max(axis) - aabb.min(axis) < COLLISION_EPSILON)
        {
            return Ok(false);
        }
        for axis in Axis::ALL {
            let coords = self.coordinates(axis);
            if !coords.iter().all(|c| c.is_finite()) {
                return reference();
            }
            if let Some(off) = offset {
                let delta = off.component(axis);
                if !(coords[0] + delta).is_finite()
                    || !(coords[coords.len() - 1] + delta).is_finite()
                {
                    return reference();
                }
            }
        }
        let Some(box_grid) = BoxGrid::from_finite_non_thin(aabb) else {
            return Ok(false);
        };
        for axis in Axis::ALL {
            let i = axis as usize;
            let (a_min, a_max) = match offset {
                Some(off) => {
                    let delta = off.component(axis);
                    (self.min(axis) + delta, self.max(axis) + delta)
                }
                None => (self.min(axis), self.max(axis)),
            };
            if a_max < box_grid.min(i) - COLLISION_EPSILON
                || box_grid.max(i) < a_min - COLLISION_EPSILON
            {
                return Ok(false);
            }
        }
        let axis_slice = |axis: Axis| match offset {
            Some(off) => CoordSlice::shifted(&self.coords[axis as usize], off.component(axis)),
            None => CoordSlice::plain(&self.coords[axis as usize]),
        };
        let a_cube = |i: usize| {
            if offset.is_some() {
                false
            } else {
                self.coordinate_cubes[i]
            }
        };
        let Some(x) = collect_axis_stack(AxisMergeIter::new(
            1,
            axis_slice(Axis::X),
            CoordSlice::plain(box_grid.coords(0)),
            a_cube(0),
            box_grid.cube_axes[0],
            false,
            false,
        )?) else {
            return reference();
        };
        let Some(y) = collect_axis_stack(AxisMergeIter::new(
            x.len,
            axis_slice(Axis::Y),
            CoordSlice::plain(box_grid.coords(1)),
            a_cube(1),
            box_grid.cube_axes[1],
            false,
            false,
        )?) else {
            return reference();
        };
        let multiplier = x.len.checked_mul(y.len).ok_or(ShapeError::TooLarge)?;
        let Some(z) = collect_axis_stack(AxisMergeIter::new(
            multiplier,
            axis_slice(Axis::Z),
            CoordSlice::plain(box_grid.coords(2)),
            a_cube(2),
            box_grid.cube_axes[2],
            false,
            false,
        )?) else {
            return reference();
        };
        volume([x.len, y.len, z.len])?;
        for ix in 0..x.len {
            if !box_grid.in_axis(0, x.second[ix]) {
                continue;
            }
            let ax = x.first[ix];
            for iy in 0..y.len {
                if !box_grid.in_axis(1, y.second[iy]) {
                    continue;
                }
                let ay = y.first[iy];
                for iz in 0..z.len {
                    if box_grid.in_axis(2, z.second[iz]) && self.is_full(ax, ay, z.first[iz]) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
    fn try_join_is_not_empty_stack(
        &self,
        other: &Self,
        operation: ShapeOp,
        only_first: bool,
        only_second: bool,
    ) -> Result<Option<bool>, ShapeError> {
        let Some(x) = collect_axis_stack(AxisMergeIter::new(
            1,
            CoordSlice::plain(&self.coords[0]),
            CoordSlice::plain(&other.coords[0]),
            self.coordinate_cubes[0],
            other.coordinate_cubes[0],
            only_first,
            only_second,
        )?) else {
            return Ok(None);
        };
        let Some(y) = collect_axis_stack(AxisMergeIter::new(
            x.len,
            CoordSlice::plain(&self.coords[1]),
            CoordSlice::plain(&other.coords[1]),
            self.coordinate_cubes[1],
            other.coordinate_cubes[1],
            only_first,
            only_second,
        )?) else {
            return Ok(None);
        };
        let multiplier = x.len.checked_mul(y.len).ok_or(ShapeError::TooLarge)?;
        let Some(z) = collect_axis_stack(AxisMergeIter::new(
            multiplier,
            CoordSlice::plain(&self.coords[2]),
            CoordSlice::plain(&other.coords[2]),
            self.coordinate_cubes[2],
            other.coordinate_cubes[2],
            only_first,
            only_second,
        )?) else {
            return Ok(None);
        };
        volume([x.len, y.len, z.len])?;
        for ix in 0..x.len {
            for iy in 0..y.len {
                for iz in 0..z.len {
                    if operation.apply(
                        self.is_full(x.first[ix], y.first[iy], z.first[iz]),
                        other.is_full(x.second[ix], y.second[iy], z.second[iz]),
                    ) {
                        return Ok(Some(true));
                    }
                }
            }
        }
        Ok(Some(false))
    }
    fn mergers(
        &self,
        other: &Self,
        only_first: bool,
        only_second: bool,
    ) -> Result<[Merger; 3], ShapeError> {
        let x = merge(
            1,
            &self.coords[0],
            &other.coords[0],
            self.coordinate_cubes[0],
            other.coordinate_cubes[0],
            only_first,
            only_second,
        )?;
        let y = merge(
            x.coords.len() - 1,
            &self.coords[1],
            &other.coords[1],
            self.coordinate_cubes[1],
            other.coordinate_cubes[1],
            only_first,
            only_second,
        )?;
        let multiplier = (x.coords.len() - 1)
            .checked_mul(y.coords.len() - 1)
            .ok_or(ShapeError::TooLarge)?;
        let z = merge(
            multiplier,
            &self.coords[2],
            &other.coords[2],
            self.coordinate_cubes[2],
            other.coordinate_cubes[2],
            only_first,
            only_second,
        )?;
        Ok([x, y, z])
    }
}

#[derive(Clone, Copy)]
struct CoordSlice<'a> {
    coords: &'a [f64],
    offset: Option<f64>,
}

impl<'a> CoordSlice<'a> {
    #[inline]
    fn plain(coords: &'a [f64]) -> Self {
        Self {
            coords,
            offset: None,
        }
    }
    #[inline]
    fn shifted(coords: &'a [f64], offset: f64) -> Self {
        Self {
            coords,
            offset: Some(offset),
        }
    }
    #[inline]
    fn len(&self) -> usize {
        self.coords.len()
    }
    #[inline]
    fn get(&self, index: usize) -> f64 {
        match self.offset {
            Some(offset) => self.coords[index] + offset,
            None => self.coords[index],
        }
    }
}

struct StackAxis {
    first: [i32; STACK_MERGE_CAP],
    second: [i32; STACK_MERGE_CAP],
    len: usize,
}

fn collect_axis_stack(iter: AxisMergeIter<'_>) -> Option<StackAxis> {
    let mut first = [0i32; STACK_MERGE_CAP];
    let mut second = [0i32; STACK_MERGE_CAP];
    let mut len = 0usize;
    for (_, ai, bj) in iter {
        if len == STACK_MERGE_CAP {
            return None;
        }
        first[len] = ai;
        second[len] = bj;
        len += 1;
    }
    Some(StackAxis { first, second, len })
}

enum AxisMergeIter<'a> {
    Cube {
        lcm: usize,
        div_a: usize,
        div_b: usize,
        idx: usize,
    },
    Disjoint {
        lower: CoordSlice<'a>,
        upper: CoordSlice<'a>,
        swap: bool,
        idx: usize,
    },
    Identical {
        a: CoordSlice<'a>,
        a_cube: bool,
        idx: usize,
    },
    Indirect {
        a: CoordSlice<'a>,
        b: CoordSlice<'a>,
        only_first: bool,
        only_second: bool,
        i: usize,
        j: usize,
        last: f64,
        pending: Option<(f64, i32, i32)>,
        emitted_any: bool,
    },
}

impl<'a> AxisMergeIter<'a> {
    #[allow(clippy::too_many_arguments)] // Mirrors the coordinate-merger selection inputs.
    fn new(
        multiplier: usize,
        a: CoordSlice<'a>,
        b: CoordSlice<'a>,
        a_cube: bool,
        b_cube: bool,
        only_first: bool,
        only_second: bool,
    ) -> Result<Self, ShapeError> {
        let na = a.len() - 1;
        let nb = b.len() - 1;
        if a_cube && b_cube {
            let g = gcd(na, nb);
            let lcm = (na / g).checked_mul(nb).ok_or(ShapeError::TooLarge)?;
            if multiplier
                .checked_mul(lcm)
                .is_some_and(|volume| volume <= 256)
            {
                return Ok(Self::Cube {
                    lcm,
                    div_a: nb / g,
                    div_b: na / g,
                    idx: 0,
                });
            }
        }
        if a.get(na) < b.get(0) - COLLISION_EPSILON {
            return Ok(Self::Disjoint {
                lower: a,
                upper: b,
                swap: false,
                idx: 0,
            });
        }
        if b.get(nb) < a.get(0) - COLLISION_EPSILON {
            return Ok(Self::Disjoint {
                lower: b,
                upper: a,
                swap: true,
                idx: 0,
            });
        }
        // Primitive DoubleArrayList equality treats the two signed zeros equally.
        if a.len() == b.len() && (0..a.len()).all(|k| a.get(k) == b.get(k)) {
            return Ok(Self::Identical { a, a_cube, idx: 0 });
        }
        Ok(Self::Indirect {
            a,
            b,
            only_first,
            only_second,
            i: 0,
            j: 0,
            last: f64::NAN,
            pending: None,
            emitted_any: false,
        })
    }
    fn cube_range(&self) -> bool {
        match self {
            Self::Cube { .. } => true,
            Self::Identical { a_cube, .. } => *a_cube,
            Self::Disjoint { .. } | Self::Indirect { .. } => false,
        }
    }
    fn discrete_cube(&self) -> bool {
        matches!(self, Self::Cube { .. })
    }
    fn end_coord(&self) -> Option<f64> {
        match self {
            Self::Cube { .. } => Some(1.0),
            Self::Disjoint { upper, .. } => Some(upper.get(upper.len() - 1)),
            Self::Identical { a, .. } => Some(a.get(a.len() - 1)),
            Self::Indirect {
                pending,
                emitted_any,
                ..
            } => {
                if *emitted_any {
                    pending.map(|(coord, _, _)| coord)
                } else {
                    None
                }
            }
        }
    }
}

impl Iterator for AxisMergeIter<'_> {
    type Item = (f64, i32, i32);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Cube {
                lcm,
                div_a,
                div_b,
                idx,
            } => {
                if *idx >= *lcm {
                    return None;
                }
                let k = *idx;
                *idx += 1;
                Some((
                    k as f64 / *lcm as f64,
                    (k / *div_a) as i32,
                    (k / *div_b) as i32,
                ))
            }
            Self::Disjoint {
                lower,
                upper,
                swap,
                idx,
            } => {
                let nl = lower.len();
                let nu = upper.len();
                if *idx >= nl + nu - 1 {
                    return None;
                }
                let k = *idx;
                *idx += 1;
                let (coord, f, s) = if k < nl {
                    (lower.get(k), k as i32, -1)
                } else {
                    let u = k - nl;
                    (upper.get(u), nl as i32 - 1, u as i32)
                };
                Some(if *swap { (coord, s, f) } else { (coord, f, s) })
            }
            Self::Identical { a, idx, .. } => {
                if *idx + 1 >= a.len() {
                    return None;
                }
                let k = *idx;
                *idx += 1;
                Some((a.get(k), k as i32, k as i32))
            }
            Self::Indirect {
                a,
                b,
                only_first,
                only_second,
                i,
                j,
                last,
                pending,
                emitted_any,
            } => {
                while *i < a.len() || *j < b.len() {
                    let a_end = *i == a.len();
                    let b_end = *j == b.len();
                    let choose_a = !a_end && (b_end || a.get(*i) < b.get(*j) + COLLISION_EPSILON);
                    if choose_a {
                        *i += 1;
                        if !*only_first && (*j == 0 || b_end) {
                            continue;
                        }
                    } else {
                        *j += 1;
                        if !*only_second && (*i == 0 || a_end) {
                            continue;
                        }
                    }
                    let ai = *i as i32 - 1;
                    let bj = *j as i32 - 1;
                    let value = if choose_a {
                        a.get(*i - 1)
                    } else {
                        b.get(*j - 1)
                    };
                    if !matches!(
                        (*last).partial_cmp(&(value - COLLISION_EPSILON)),
                        Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                    ) {
                        let finished = pending.replace((value, ai, bj));
                        *last = value;
                        if let Some(item) = finished {
                            *emitted_any = true;
                            return Some(item);
                        }
                    } else if let Some(slot) = pending.as_mut() {
                        slot.1 = ai;
                        slot.2 = bj;
                    }
                }
                None
            }
        }
    }
}

#[allow(clippy::too_many_arguments)] // Mirrors the coordinate-merger selection inputs.
fn merge(
    multiplier: usize,
    a: &[f64],
    b: &[f64],
    a_cube: bool,
    b_cube: bool,
    only_first: bool,
    only_second: bool,
) -> Result<Merger, ShapeError> {
    let mut iter = AxisMergeIter::new(
        multiplier,
        CoordSlice::plain(a),
        CoordSlice::plain(b),
        a_cube,
        b_cube,
        only_first,
        only_second,
    )?;
    let cube_range = iter.cube_range();
    let discrete_cube = iter.discrete_cube();
    let cap = a.len() + b.len();
    let mut coords = Vec::with_capacity(cap);
    let mut first = Vec::with_capacity(cap);
    let mut second = Vec::with_capacity(cap);
    for (coord, ai, bj) in &mut iter {
        coords.push(coord);
        first.push(ai);
        second.push(bj);
    }
    if let Some(end_coord) = iter.end_coord() {
        coords.push(end_coord);
    } else {
        coords.push(0.0);
    }
    Ok(Merger {
        coords,
        first,
        second,
        cube_range,
        discrete_cube,
    })
}

struct BoxGrid {
    coords: [[f64; 9]; 3],
    lens: [usize; 3],
    lo: [i32; 3],
    hi: [i32; 3],
    cube_axes: [bool; 3],
}

impl BoxGrid {
    fn from_finite_non_thin(aabb: Aabb) -> Option<Self> {
        let bits = Axis::ALL.map(|axis| box_find_bits(aabb.min(axis), aabb.max(axis)));
        if bits.iter().any(Option::is_none) {
            let mut coords = [[0.0; 9]; 3];
            for (i, axis) in Axis::ALL.into_iter().enumerate() {
                coords[i][0] = aabb.min(axis);
                coords[i][1] = aabb.max(axis);
            }
            return Some(Self {
                coords,
                lens: [2; 3],
                lo: [0; 3],
                hi: [1; 3],
                cube_axes: [false; 3],
            });
        }
        let bits = bits.map(Option::unwrap);
        if bits == [0, 0, 0] {
            let mut coords = [[0.0; 9]; 3];
            for axis in &mut coords {
                axis[0] = 0.0;
                axis[1] = 1.0;
            }
            return Some(Self {
                coords,
                lens: [2; 3],
                lo: [0; 3],
                hi: [1; 3],
                cube_axes: [true; 3],
            });
        }
        let sizes = bits.map(|b| 1usize << b);
        let lo = std::array::from_fn::<_, 3, _>(|i| {
            box_round_small(aabb.min(Axis::ALL[i]) * sizes[i] as f64) as i32
        });
        let hi = std::array::from_fn::<_, 3, _>(|i| {
            box_round_small(aabb.max(Axis::ALL[i]) * sizes[i] as f64) as i32
        });
        if (0..3).any(|i| lo[i] >= hi[i]) {
            return None;
        }
        let mut coords = [[0.0; 9]; 3];
        let mut lens = [0usize; 3];
        for i in 0..3 {
            let size = sizes[i];
            lens[i] = size + 1;
            for k in 0..=size {
                coords[i][k] = k as f64 / size as f64;
            }
        }
        Some(Self {
            coords,
            lens,
            lo,
            hi,
            cube_axes: [true; 3],
        })
    }
    #[inline]
    fn coords(&self, axis: usize) -> &[f64] {
        &self.coords[axis][..self.lens[axis]]
    }
    #[inline]
    fn min(&self, axis: usize) -> f64 {
        self.coords[axis][self.lo[axis] as usize]
    }
    #[inline]
    fn max(&self, axis: usize) -> f64 {
        self.coords[axis][self.hi[axis] as usize]
    }
    #[inline]
    fn in_axis(&self, axis: usize, idx: i32) -> bool {
        idx >= self.lo[axis] && idx < self.hi[axis]
    }
}

fn box_find_bits(min: f64, max: f64) -> Option<u32> {
    if min < -COLLISION_EPSILON || max > 1.0000001 {
        return None;
    }
    for bits in 0..=3 {
        let size = (1usize << bits) as f64;
        let lo = min * size;
        let hi = max * size;
        if (lo - box_round_small(lo) as f64).abs() < COLLISION_EPSILON * size
            && (hi - box_round_small(hi) as f64).abs() < COLLISION_EPSILON * size
        {
            return Some(bits);
        }
    }
    None
}

fn box_round_small(value: f64) -> i64 {
    let lower = value.floor();
    (if value - lower >= 0.5 {
        lower + 1.0
    } else {
        lower
    }) as i64
}
fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Vec3;
    #[test]
    fn signed_zero_list_equality_preserves_first_coordinates() {
        let a = VoxelShape::from_grid([vec![0.0, 1.0], vec![0.0, 1.0], vec![0.0, 1.0]], &[true])
            .unwrap();
        let b = VoxelShape::from_grid([vec![-0.0, 1.0], vec![0.0, 1.0], vec![0.0, 1.0]], &[true])
            .unwrap();
        let joined = a.join_unoptimized(&b, ShapeOp::FALSE).unwrap();
        assert!(joined.is_empty());
        assert_eq!(joined.coordinates(Axis::X)[0].to_bits(), 0.0f64.to_bits());
        assert_eq!(joined.coordinates(Axis::X).len(), 2);
    }
    #[test]
    fn returned_shapes_preserve_alias_identity() {
        let a = VoxelShape::block().moved(Vec3::new(2.0, 0.0, 0.0));
        let alias = VoxelShape::empty()
            .join_unoptimized(&a, ShapeOp::OR)
            .unwrap();
        assert!(a.same_identity(&alias));
        let result = a.join_unoptimized(&alias, ShapeOp::FALSE).unwrap();
        assert!(result.same_identity(&VoxelShape::empty()));
        assert_eq!(result.coordinates(Axis::X), &[0.0]);
        assert!(!a.same_identity(&a.moved(Vec3::ZERO)));
    }
    #[test]
    fn unions_intersections_difference_and_rejection() {
        let a = VoxelShape::block();
        let b = a.moved(Vec3::new(0.5, 0.0, 0.0));
        let union = a.join_unoptimized(&b, ShapeOp::OR).unwrap();
        assert_eq!(union.max(Axis::X), 1.5);
        let intersection = a.join_unoptimized(&b, ShapeOp::AND).unwrap();
        assert_eq!(intersection.min(Axis::X), 0.5);
        assert_eq!(intersection.max(Axis::X), 1.0);
        let difference = a.join_unoptimized(&b, ShapeOp::ONLY_FIRST).unwrap();
        assert_eq!(difference.max(Axis::X), 0.5);
        assert!(!a.join_is_not_empty(&a, ShapeOp::XOR).unwrap());
        assert!(
            a.join_unoptimized(&b, ShapeOp::from_truth_table(1))
                .is_err()
        );
    }
}
