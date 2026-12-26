//! What a composite-style pass's draw provably rewrites (#6858): whether its vertex stage draws
//! exactly the viewport, and whether its fragment stage can leave a covered pixel unwritten.
//!
//! [`covers_screen`] proves one shape, the one the translator gives every composite-style
//! program: the quad [`sunrise_shaders::COMPOSITE_QUAD`], two triangles splitting the viewport
//! along its diagonal. It proves the pack's `main` passes that quad through unchanged in x and
//! y: `main` stores `gl_Position` once, unconditionally, from an expression of the quad's own
//! inputs (`gl_Vertex`, `gl_MultiTexCoord0`, `vaPosition`, `vaUV0`), literals and constants
//! only, whose value at every corner is exactly that corner of the viewport, with w 1 and z
//! within GL's -w..w. Every float operation of it must be exact, so its value is the same bits
//! however a GPU rounds or fuses them. Then no vertex is clipped, the two triangles share their
//! diagonal with identical vertices (they come from equal inputs through the same expression),
//! and together they are the viewport rectangle itself: every sample in it lies in one of them.
//! Any other program, a full-screen triangle included, keeps the frame-start copy.

use naga::{
    BinaryOperator, Binding, Block, BuiltIn, Expression, Function, GlobalVariable, Handle, Literal,
    Module, ScalarKind, ShaderStage, Statement, TypeInner, UnaryOperator,
};

/// The vertices of the quad a composite-style pass draws, a triangle list
/// (`draw(0..QUAD_VERTICES, 0..1)`): the translator's [`sunrise_shaders::COMPOSITE_QUAD`].
pub const QUAD_VERTICES: u32 = sunrise_shaders::COMPOSITE_QUAD.len() as u32;

/// Whether every pixel a pass's fragment stage runs for is written: no `discard` anywhere in the
/// module and no sample mask output.
pub fn writes_every_covered_pixel(fragment: &Module) -> bool {
    let bodies = fragment
        .functions
        .iter()
        .map(|(_, f)| f)
        .chain(fragment.entry_points.iter().map(|e| &e.function));
    let mut blocks: Vec<&Block> = bodies.map(|f| &f.body).collect();
    while let Some(block) = blocks.pop() {
        for statement in block {
            match statement {
                Statement::Kill => return false,
                Statement::Block(b) => blocks.push(b),
                Statement::If { accept, reject, .. } => blocks.extend([accept, reject]),
                Statement::Switch { cases, .. } => blocks.extend(cases.iter().map(|c| &c.body)),
                Statement::Loop {
                    body, continuing, ..
                } => blocks.extend([body, continuing]),
                _ => {}
            }
        }
    }
    !fragment.entry_points.iter().any(|e| {
        outputs(fragment, &e.function).any(|b| matches!(b, Binding::BuiltIn(BuiltIn::SampleMask)))
    })
}

/// The bindings of a function's result: its own, or its struct's members'.
fn outputs<'m>(module: &'m Module, function: &'m Function) -> impl Iterator<Item = &'m Binding> {
    let result = function.result.as_ref();
    let own = result.and_then(|r| r.binding.as_ref());
    let members = result
        .filter(|r| r.binding.is_none())
        .and_then(|r| match &module.types[r.ty].inner {
            TypeInner::Struct { members, .. } => Some(members),
            _ => None,
        })
        .into_iter()
        .flatten()
        .filter_map(|m| m.binding.as_ref());
    own.into_iter().chain(members)
}

/// Whether the vertex stage draws exactly the viewport (the module doc).
pub fn covers_screen(vertex: &Module) -> bool {
    quad_positions(vertex).is_some_and(|positions| {
        positions
            .iter()
            .zip(sunrise_shaders::COMPOSITE_QUAD)
            .all(|(p, corner)| {
                // GL's clip space, before the translator's own `VERTEX_RUN` flips y for a buffer
                // and takes z from -w..w to 0..w.
                p[0] == 2.0 * corner[0] - 1.0
                    && p[1] == 2.0 * corner[1] - 1.0
                    && p[3] == 1.0
                    && (-1.0..=1.0).contains(&p[2])
            })
    })
}

/// The position the pack's `main` leaves at each corner of the quad: its body's last store of
/// the whole position, when no other code stores to it, nothing before that store can end
/// `main`, and its value is an exact expression of the quad's inputs.
fn quad_positions(vertex: &Module) -> Option<Vec<[f32; 4]>> {
    let entry = (vertex.entry_points.iter()).find(|e| e.stage == ShaderStage::Vertex)?;
    // A clip distance can cut pixels out of the quad.
    if outputs(vertex, &entry.function).any(|b| {
        matches!(
            b,
            Binding::BuiltIn(BuiltIn::ClipDistances | BuiltIn::CullDistance)
        )
    }) {
        return None;
    }
    let position = position_global(vertex, &entry.function)?;
    let named = |name: &str| {
        let mut found = vertex
            .functions
            .iter()
            .filter(|(_, f)| f.name.as_deref() == Some(name));
        match (found.next(), found.next()) {
            (Some((h, f)), None) => Some((h, f)),
            _ => None,
        }
    };
    let (main_handle, main) = named(sunrise_shaders::PACK_MAIN)?;
    let (run_handle, _) = named(sunrise_shaders::VERTEX_RUN)?;
    let input = |g: Handle<GlobalVariable>| {
        let name = vertex.global_variables[g].name.as_deref()?;
        sunrise_shaders::composite_input(name, [0.0, 0.0]).map(|_| name)
    };
    // Who writes the position and the inputs: the position only `VERTEX_RUN` (after the pack's
    // `main`) and stores of the whole of it in `main`'s own body; the inputs only `VERTEX_RUN`.
    // No call is handed a pointer into either.
    let mut store = None;
    let bodies = (vertex.functions.iter().map(|(h, f)| (Some(h), f)))
        .chain(vertex.entry_points.iter().map(|e| (None, &e.function)));
    for (handle, function) in bodies {
        let mut blocks = vec![(&function.body, true)];
        while let Some((block, top)) = blocks.pop() {
            for (index, statement) in block.iter().enumerate() {
                let nested = |b| (b, false);
                match statement {
                    Statement::Store { pointer, value }
                    | Statement::Atomic { pointer, value, .. } => {
                        let Some(g) = global_of(function, *pointer) else {
                            continue;
                        };
                        let ours = handle == Some(run_handle);
                        if g == position && !ours {
                            let plain = matches!(statement, Statement::Store { .. });
                            if handle != Some(main_handle) || !top || !plain {
                                return None;
                            }
                            // `main`'s body in order: the last store is what it leaves.
                            store = Some((index, *pointer, *value));
                        } else if input(g).is_some() && !ours {
                            return None;
                        }
                    }
                    Statement::Call { arguments, .. } => {
                        let reaches = |&a: &Handle<Expression>| {
                            global_of(function, a)
                                .is_some_and(|g| g == position || input(g).is_some())
                        };
                        if arguments.iter().any(reaches) {
                            return None;
                        }
                    }
                    Statement::Block(b) => blocks.push(nested(b)),
                    Statement::If { accept, reject, .. } => {
                        blocks.extend([nested(accept), nested(reject)])
                    }
                    Statement::Switch { cases, .. } => {
                        blocks.extend(cases.iter().map(|c| nested(&c.body)))
                    }
                    Statement::Loop {
                        body, continuing, ..
                    } => blocks.extend([nested(body), nested(continuing)]),
                    _ => {}
                }
            }
        }
    }
    let (index, pointer, value) = store?;
    // The whole position at once, and nothing before it can end `main`.
    if !matches!(main.expressions[pointer], Expression::GlobalVariable(_))
        || main.body.iter().take(index).any(may_end)
    {
        return None;
    }
    let constants = evaluate(vertex, &vertex.global_expressions, None, &|_| None)?;
    (sunrise_shaders::COMPOSITE_QUAD.iter())
        .map(|&corner| {
            let load = |g: Handle<GlobalVariable>| {
                let name = vertex.global_variables[g].name.as_deref()?;
                sunrise_shaders::composite_input(name, corner).map(Val::of)
            };
            let values = evaluate(vertex, &main.expressions, Some((&constants, value)), &load)?;
            match values.get(value.index())? {
                Some(Val::Vector(p)) => p.as_slice().try_into().ok(),
                _ => None,
            }
        })
        .collect()
}

/// The global the entry point returns as its position: naga's GLSL reader keeps
/// `gl_Position` in a global and returns it loaded.
fn position_global(module: &Module, entry: &Function) -> Option<Handle<GlobalVariable>> {
    let result = entry.result.as_ref()?;
    let returned = entry.body.iter().find_map(|s| match s {
        Statement::Return { value: Some(v) } => Some(*v),
        _ => None,
    })?;
    let component = match (&result.binding, &module.types[result.ty].inner) {
        (Some(Binding::BuiltIn(BuiltIn::Position { .. })), _) => returned,
        (None, TypeInner::Struct { members, .. }) => {
            let at = members.iter().position(|m| {
                matches!(m.binding, Some(Binding::BuiltIn(BuiltIn::Position { .. })))
            })?;
            match &entry.expressions[returned] {
                Expression::Compose { components, .. } => *components.get(at)?,
                _ => return None,
            }
        }
        _ => return None,
    };
    match &entry.expressions[component] {
        Expression::Load { pointer } => match entry.expressions[*pointer] {
            Expression::GlobalVariable(g) => Some(g),
            _ => None,
        },
        _ => None,
    }
}

/// The global a pointer expression points into, through its accesses.
fn global_of(
    function: &Function,
    mut pointer: Handle<Expression>,
) -> Option<Handle<GlobalVariable>> {
    // Each base is an earlier expression, so the walk ends.
    loop {
        match function.expressions[pointer] {
            Expression::GlobalVariable(g) => return Some(g),
            Expression::Access { base, .. } | Expression::AccessIndex { base, .. }
                if base.index() < pointer.index() =>
            {
                pointer = base
            }
            _ => return None,
        }
    }
}

/// Whether a statement can end the function before what follows it runs.
fn may_end(statement: &Statement) -> bool {
    let mut stack = vec![statement];
    while let Some(s) = stack.pop() {
        match s {
            Statement::Return { .. } | Statement::Kill => return true,
            Statement::Block(b) => stack.extend(b.iter()),
            Statement::If { accept, reject, .. } => {
                stack.extend(accept.iter().chain(reject.iter()))
            }
            Statement::Switch { cases, .. } => {
                stack.extend(cases.iter().flat_map(|c| c.body.iter()))
            }
            Statement::Loop {
                body, continuing, ..
            } => stack.extend(body.iter().chain(continuing.iter())),
            _ => {}
        }
    }
    false
}

/// A value known exactly: a float, a vector, or a matrix's columns.
#[derive(Clone, Debug, PartialEq)]
enum Val {
    F(f32),
    Vector(Vec<f32>),
    Matrix(Vec<Vec<f32>>),
}

impl Val {
    fn of(components: Vec<f32>) -> Self {
        Val::Vector(components)
    }
}

/// The values of `arena`'s expressions that `root` reads (all of them without a root), in
/// handle order: each operand is an earlier expression, so nothing recurses. An expression
/// outside the shapes followed, or a float result that isn't exact, has none. `constants` are
/// the module's constant values, `load` a quad input's value.
fn evaluate(
    module: &Module,
    arena: &naga::Arena<Expression>,
    root: Option<(&[Option<Val>], Handle<Expression>)>,
    load: &dyn Fn(Handle<GlobalVariable>) -> Option<Val>,
) -> Option<Vec<Option<Val>>> {
    let n = arena.len();
    // What `root` reads, marked from the root down: operands come first in the arena.
    let mut wanted = vec![root.is_none(); n];
    if let Some((_, r)) = root {
        *wanted.get_mut(r.index())? = true;
        for (h, e) in arena.iter().rev() {
            if wanted[h.index()] {
                operands(e, &mut |o| {
                    if let Some(w) = wanted.get_mut(o.index()) {
                        *w = true;
                    }
                });
            }
        }
    }
    let constants = root.map(|(c, _)| c);
    let mut values: Vec<Option<Val>> = vec![None; n];
    for (h, e) in arena.iter() {
        if !wanted[h.index()] {
            continue;
        }
        let get = |o: Handle<Expression>| values.get(o.index()).and_then(Option::as_ref);
        values[h.index()] = value(module, arena, e, &get, constants, load);
    }
    Some(values)
}

/// Each expression `e` reads directly.
fn operands(e: &Expression, f: &mut dyn FnMut(Handle<Expression>)) {
    match e {
        Expression::Compose { components, .. } => components.iter().copied().for_each(f),
        Expression::Splat { value, .. } => f(*value),
        Expression::Swizzle { vector, .. } => f(*vector),
        Expression::AccessIndex { base, .. } | Expression::Load { pointer: base } => f(*base),
        Expression::Unary { expr, .. } | Expression::As { expr, .. } => f(*expr),
        Expression::Binary { left, right, .. } => {
            f(*left);
            f(*right);
        }
        _ => {}
    }
}

fn value<'v>(
    module: &Module,
    arena: &naga::Arena<Expression>,
    e: &Expression,
    get: &dyn Fn(Handle<Expression>) -> Option<&'v Val>,
    constants: Option<&[Option<Val>]>,
    load: &dyn Fn(Handle<GlobalVariable>) -> Option<Val>,
) -> Option<Val> {
    match e {
        Expression::Literal(Literal::F32(f)) => Exact::of(*f).map(|_| Val::F(*f)),
        Expression::Constant(c) => {
            let init = module.constants[*c].init;
            match constants {
                Some(values) => values.get(init.index())?.clone(),
                // Within the constants' own arena: an earlier expression.
                None => get(init).cloned(),
            }
        }
        Expression::Compose { ty, components } => {
            let parts: Vec<&Val> = components.iter().map(|&c| get(c)).collect::<Option<_>>()?;
            match &module.types[*ty].inner {
                TypeInner::Vector { size, scalar } if scalar.kind == ScalarKind::Float => {
                    let mut items = Vec::new();
                    for part in parts {
                        match part {
                            Val::F(f) => items.push(*f),
                            Val::Vector(v) => items.extend(v),
                            Val::Matrix(_) => return None,
                        }
                    }
                    (items.len() == *size as usize).then_some(Val::Vector(items))
                }
                TypeInner::Matrix { columns, .. } => {
                    let cols: Vec<Vec<f32>> = (parts.iter())
                        .map(|p| match p {
                            Val::Vector(v) => Some(v.clone()),
                            _ => None,
                        })
                        .collect::<Option<_>>()?;
                    (cols.len() == *columns as usize).then_some(Val::Matrix(cols))
                }
                _ => None,
            }
        }
        Expression::Splat { size, value } => match get(*value)? {
            Val::F(f) => Some(Val::Vector(vec![*f; *size as usize])),
            _ => None,
        },
        Expression::Swizzle {
            size,
            vector,
            pattern,
        } => match get(*vector)? {
            Val::Vector(v) => (pattern[..*size as usize].iter())
                .map(|&c| v.get(c as usize).copied())
                .collect::<Option<_>>()
                .map(Val::Vector),
            _ => None,
        },
        Expression::AccessIndex { base, index } => match &arena[*base] {
            // A pointer: what it points to is read by the `Load`.
            Expression::GlobalVariable(_) | Expression::AccessIndex { .. }
                if is_pointer(arena, *base) =>
            {
                None
            }
            _ => match get(*base)? {
                Val::Vector(v) => v.get(*index as usize).copied().map(Val::F),
                Val::Matrix(m) => m.get(*index as usize).cloned().map(Val::Vector),
                Val::F(_) => None,
            },
        },
        Expression::Load { pointer } => {
            // A quad input, or a component of one.
            let mut indices = Vec::new();
            let mut p = *pointer;
            let global = loop {
                match arena[p] {
                    Expression::GlobalVariable(g) => break g,
                    Expression::AccessIndex { base, index } if base.index() < p.index() => {
                        indices.push(index);
                        p = base;
                    }
                    _ => return None,
                }
            };
            let mut v = load(global)?;
            for &i in indices.iter().rev() {
                v = match v {
                    Val::Vector(items) => Val::F(*items.get(i as usize)?),
                    _ => return None,
                };
            }
            Some(v)
        }
        Expression::Unary {
            op: UnaryOperator::Negate,
            expr,
        } => map(get(*expr)?, &|x| Some(-x)),
        Expression::Binary { op, left, right } => binary(*op, get(*left)?, get(*right)?),
        _ => None,
    }
}

/// Whether `h` is a pointer: a global, or an access into one.
fn is_pointer(arena: &naga::Arena<Expression>, mut h: Handle<Expression>) -> bool {
    loop {
        match arena[h] {
            Expression::GlobalVariable(_) => return true,
            Expression::AccessIndex { base, .. } if base.index() < h.index() => h = base,
            _ => return false,
        }
    }
}

fn map(v: &Val, f: &dyn Fn(f32) -> Option<f32>) -> Option<Val> {
    match v {
        Val::F(x) => f(*x).map(Val::F),
        Val::Vector(items) => items
            .iter()
            .map(|&x| f(x))
            .collect::<Option<_>>()
            .map(Val::Vector),
        Val::Matrix(cols) => (cols.iter())
            .map(|c| c.iter().map(|&x| f(x)).collect::<Option<Vec<f32>>>())
            .collect::<Option<_>>()
            .map(Val::Matrix),
    }
}

fn binary(op: BinaryOperator, a: &Val, b: &Val) -> Option<Val> {
    let scalar = |x: f32, y: f32| match op {
        BinaryOperator::Add => add(x, y),
        BinaryOperator::Subtract => sub(x, y),
        BinaryOperator::Multiply => mul(x, y),
        _ => None,
    };
    let rows = |m: &[Vec<f32>]| -> Option<Vec<Vec<f32>>> {
        let n = m.first()?.len();
        (0..n)
            .map(|r| m.iter().map(|c| c.get(r).copied()).collect())
            .collect()
    };
    match (op, a, b) {
        (BinaryOperator::Multiply, Val::Matrix(m), Val::Vector(v)) => rows(m)?
            .iter()
            .map(|row| dot(row, v))
            .collect::<Option<_>>()
            .map(Val::Vector),
        (BinaryOperator::Multiply, Val::Vector(v), Val::Matrix(m)) => m
            .iter()
            .map(|col| dot(v, col))
            .collect::<Option<_>>()
            .map(Val::Vector),
        (BinaryOperator::Multiply, Val::Matrix(x), Val::Matrix(y)) => {
            let r = rows(x)?;
            (y.iter())
                .map(|col| {
                    r.iter()
                        .map(|row| dot(row, col))
                        .collect::<Option<Vec<f32>>>()
                })
                .collect::<Option<_>>()
                .map(Val::Matrix)
        }
        (_, Val::F(x), Val::F(y)) => scalar(*x, *y).map(Val::F),
        (_, Val::Vector(x), Val::Vector(y)) if x.len() == y.len() => (x.iter().zip(y))
            .map(|(&p, &q)| scalar(p, q))
            .collect::<Option<_>>()
            .map(Val::Vector),
        (_, Val::Vector(x), Val::F(y)) => map(a, &|p| scalar(p, *y)).filter(|_| !x.is_empty()),
        (_, Val::F(x), Val::Vector(_)) => map(b, &|q| scalar(*x, q)),
        (BinaryOperator::Add | BinaryOperator::Subtract, Val::Matrix(x), Val::Matrix(y))
            if x.len() == y.len() =>
        {
            (x.iter().zip(y))
                .map(|(p, q)| (p.iter().zip(q)).map(|(&s, &t)| scalar(s, t)).collect())
                .collect::<Option<_>>()
                .map(Val::Matrix)
        }
        (BinaryOperator::Multiply, Val::Matrix(_), Val::F(y)) => map(a, &|p| mul(p, *y)),
        (BinaryOperator::Multiply, Val::F(x), Val::Matrix(_)) => map(b, &|q| mul(*x, q)),
        _ => None,
    }
}

/// A dyadic rational `m × 2^e`, computed without rounding.
#[derive(Clone, Copy, Debug)]
struct Exact {
    m: i128,
    e: i32,
}

impl Exact {
    /// A finite f32 that is zero or normal; a subnormal one is left unknown.
    fn of(f: f32) -> Option<Self> {
        if f == 0.0 {
            return Some(Self { m: 0, e: 0 });
        }
        if !f.is_normal() {
            return None;
        }
        let bits = f.to_bits();
        let frac = i128::from((bits & 0x7f_ffff) | 0x80_0000);
        let exponent = i32::try_from((bits >> 23) & 0xff).ok()?;
        Some(Self {
            m: if bits >> 31 == 0 { frac } else { -frac },
            e: exponent - 150,
        })
    }

    fn add(self, other: Self) -> Option<Self> {
        let (high, low) = if self.e >= other.e {
            (self, other)
        } else {
            (other, self)
        };
        let shift = u32::try_from(high.e.checked_sub(low.e)?).ok()?;
        Some(Self {
            m: shl(high.m, shift)?.checked_add(low.m)?,
            e: low.e,
        })
    }

    fn neg(self) -> Option<Self> {
        Some(Self {
            m: self.m.checked_neg()?,
            e: self.e,
        })
    }

    fn mul(self, other: Self) -> Option<Self> {
        Some(Self {
            m: self.m.checked_mul(other.m)?,
            e: self.e.checked_add(other.e)?,
        })
    }

    /// The f32 holding this value exactly: zero or normal.
    fn to_f32(self) -> Option<f32> {
        if self.m == 0 {
            return Some(0.0);
        }
        let zeros = self.m.trailing_zeros();
        let m = self.m >> zeros;
        let e = self.e.checked_add(i32::try_from(zeros).ok()?)?;
        let bits = 128 - m.unsigned_abs().leading_zeros();
        if bits > 24 {
            return None;
        }
        let top = e.checked_add(i32::try_from(bits).ok()? - 1)?;
        if !(-126..=127).contains(&top) {
            return None;
        }
        // At most 24 bits times a power of two within f64's range: exact.
        Some((m as f64 * 2f64.powi(e)) as f32)
    }
}

/// `m << shift`, or `None` when bits or the sign would be lost.
fn shl(m: i128, shift: u32) -> Option<i128> {
    if m == 0 {
        return Some(0);
    }
    if shift >= 126 || m.unsigned_abs().leading_zeros() <= shift + 1 {
        return None;
    }
    Some(m << shift)
}

/// `a + b` when exact.
fn add(a: f32, b: f32) -> Option<f32> {
    Exact::of(a)?.add(Exact::of(b)?)?.to_f32()
}

fn sub(a: f32, b: f32) -> Option<f32> {
    Exact::of(a)?.add(Exact::of(b)?.neg()?)?.to_f32()
}

fn mul(a: f32, b: f32) -> Option<f32> {
    Exact::of(a)?.mul(Exact::of(b)?)?.to_f32()
}

/// `Σ a[i] × b[i]` when every product and every partial sum, in any order, is exact: then the
/// result is the same whatever order the terms are summed in, fused or not.
fn dot(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    let products: Vec<Exact> = (a.iter().zip(b))
        .map(|(&x, &y)| {
            let p = Exact::of(x)?.mul(Exact::of(y)?)?;
            p.to_f32().map(|_| p)
        })
        .collect::<Option<_>>()?;
    let mut total = None;
    for subset in 1..1u32 << products.len() {
        let mut sum = Exact { m: 0, e: 0 };
        for (i, p) in products.iter().enumerate() {
            if subset & 1 << i != 0 {
                sum = sum.add(*p)?;
            }
        }
        total = Some(sum.to_f32()?);
    }
    total
}

/// One program of the frame, as the frame-start swap reads it: the buffers whose other side
/// it writes (`written`) or exposes (`flip`), those it replaces whole (`rewrites`), and
/// whether some frames skip it (`setup` runs on the frames after a load or a resize;
/// `PackPost::sizes_differ` skips a program while its buffers' sizes differ).
#[derive(Clone, Copy, Debug)]
pub struct Touch {
    pub written: u16,
    pub flip: u16,
    pub rewrites: u16,
    pub sometimes: bool,
}

/// The buffers of `candidates` a frame may start on the side the last one ended on, instead
/// of copying it back (#6858): in every frame, the first program to write or expose their other
/// side replaces it whole. That side holds the picture of one write earlier, where the copy
/// would have left the current one, so it may differ until then.
pub fn swaps(touches: impl IntoIterator<Item = Touch>, candidates: u16) -> u16 {
    // Buffers still waiting for the program that settles them.
    let mut open = candidates;
    let mut proven = 0u16;
    for t in touches {
        let touched = open & (t.written | t.flip);
        // A program that writes part of the other side or flips it unwritten ends the swap.
        open &= !(touched & !t.rewrites);
        if !t.sometimes {
            proven |= touched & t.rewrites;
            open &= !touched;
        }
    }
    // Never touched, or touched only by programs that replace them whole.
    proven | open
}

#[cfg(test)]
#[path = "coverage_tests.rs"]
mod tests;
