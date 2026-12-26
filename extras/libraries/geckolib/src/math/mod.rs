//! Molang mathematical expression parser and evaluator, ported from GeckoLib 26.3's `MathParser`
//! (originally based on McLib, MIT License, overhauled by Tslat for GeckoLib).
//!
//! Expressions are compiled iteratively with an explicit operator stack into a flat postfix
//! bytecode program (`Arc<[Op]>`), and evaluated iteratively with a value stack. Neither parsing,
//! evaluation, cloning, nor dropping recurses on the call stack, so arbitrarily deep or long
//! pack-supplied expressions cannot overflow the stack.

pub mod functions;
pub mod operator;
pub mod queries;

use functions::BuiltinFunction;
use mod_api::mth;
use operator::Operator;
use queries::MolangQueries;
use std::collections::{BTreeSet, HashMap};
use std::f64::consts::{E, PI};
use std::sync::Arc;

/// Error returned when parsing a Molang expression fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MolangError(pub String);

impl std::fmt::Display for MolangError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MolangError {}

/// Runtime evaluation context for Molang queries and local variables (`temp.*`, `variable.*`).
#[derive(Default)]
pub struct MolangContext<'a> {
    queries: Option<&'a HashMap<String, f64>>,
    anim_time: Option<f64>,
    life_time: Option<f64>,
    locals: HashMap<String, f64>,
}

impl<'a> MolangContext<'a> {
    /// Create an empty context with no query bindings.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Create a context backed by a pre-populated map of normalized query values (`query.*`).
    pub fn with_queries(queries: &'a HashMap<String, f64>) -> Self {
        Self {
            queries: Some(queries),
            anim_time: None,
            life_time: None,
            locals: HashMap::new(),
        }
    }

    /// Attach default `query.anim_time` and `query.life_time` values without allocating a map.
    pub fn with_time_defaults(mut self, anim_time: f64, life_time: f64) -> Self {
        self.anim_time = Some(anim_time);
        self.life_time = Some(life_time);
        self
    }

    /// Look up a normalized variable/query name.
    pub fn get(&self, name: &str) -> f64 {
        if let Some(&val) = self.locals.get(name) {
            return val;
        }
        if let Some(val) = self.queries.and_then(|q| q.get(name)).copied() {
            return val;
        }
        match name {
            "query.anim_time" => self.anim_time.unwrap_or(0.0),
            "query.life_time" => self.life_time.unwrap_or(0.0),
            "pi" => PI,
            "e" => E,
            _ => 0.0,
        }
    }

    /// Assign a local variable value during evaluation (e.g. `t.x = ...;`).
    pub fn set(&mut self, name: &str, value: f64) {
        self.locals.insert(name.to_owned(), value);
    }
}

/// One instruction in a flat postfix Molang program.
#[derive(Clone, Debug)]
pub enum Op {
    PushConst(f64),
    PushVar(Arc<str>),
    Neg,
    Not,
    Bin(Operator),
    Call {
        func: BuiltinFunction,
        argc: u8,
    },
    /// Pops value, stores under `name`, pushes `0.0` (matching GeckoLib `VariableAssignment`).
    Store(Arc<str>),
    /// Discards the top of the value stack between statements in a compound expression.
    Pop,
    /// Pops condition; if `0.0`, sets `pc = target`.
    JumpIfZero(usize),
    /// Unconditionally sets `pc = target`.
    Jump(usize),
}

/// A compiled Molang expression stored as either a folded constant or a flat postfix program.
#[derive(Clone, Debug)]
pub enum MathValue {
    /// Constant floating-point value.
    Constant(f64),
    /// Flat postfix instruction stream evaluated iteratively with a value stack.
    Program(Arc<[Op]>),
}

impl MathValue {
    /// Create a constant value.
    pub const fn constant(value: f64) -> Self {
        Self::Constant(value)
    }

    /// Whether this expression may change across evaluations (depends on variables or RNG).
    pub fn is_mutable(&self) -> bool {
        match self {
            Self::Constant(_) => false,
            Self::Program(ops) => ops.iter().any(|op| match op {
                Op::PushVar(_) | Op::Store(_) => true,
                Op::Call { func, argc } => func.is_non_deterministic(usize::from(*argc)),
                _ => false,
            }),
        }
    }

    /// Evaluate this expression iteratively in the given `MolangContext` (zero heap allocation
    /// after the thread's scratch stack has grown to the expression's peak depth).
    pub fn eval(&self, ctx: &mut MolangContext<'_>) -> f64 {
        let ops = match self {
            Self::Constant(v) => return *v,
            Self::Program(ops) => ops,
        };
        std::thread_local! {
            static EVAL_STACK: std::cell::RefCell<Vec<f64>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        EVAL_STACK.with(|cell| {
            let mut stack = cell.borrow_mut();
            stack.clear();
            let mut pc = 0usize;
            while pc < ops.len() {
                match &ops[pc] {
                    Op::PushConst(v) => stack.push(*v),
                    Op::PushVar(name) => stack.push(ctx.get(name)),
                    Op::Neg => {
                        if let Some(top) = stack.last_mut() {
                            *top = -*top;
                        }
                    }
                    Op::Not => {
                        if let Some(top) = stack.last_mut() {
                            *top = if *top == 0.0 { 1.0 } else { 0.0 };
                        }
                    }
                    Op::Bin(op) => {
                        let b = stack.pop().unwrap_or(0.0);
                        let a = stack.pop().unwrap_or(0.0);
                        stack.push(op.compute(a, b));
                    }
                    Op::Call { func, argc } => {
                        let n = usize::from(*argc);
                        let start = stack.len().saturating_sub(n);
                        let result = func.eval_values(&stack[start..]);
                        stack.truncate(start);
                        stack.push(result);
                    }
                    Op::Store(name) => {
                        let v = stack.pop().unwrap_or(0.0);
                        ctx.set(name, v);
                        stack.push(0.0);
                    }
                    Op::Pop => {
                        stack.pop();
                    }
                    Op::JumpIfZero(target) => {
                        let cond = stack.pop().unwrap_or(0.0);
                        if cond == 0.0 {
                            pc = *target;
                            continue;
                        }
                    }
                    Op::Jump(target) => {
                        pc = *target;
                        continue;
                    }
                }
                pc += 1;
            }
            stack.pop().unwrap_or(0.0)
        })
    }

    /// Collect all normalized variable/query names referenced by this expression.
    pub fn collect_variables(&self, out: &mut BTreeSet<String>) {
        if let Self::Program(ops) = self {
            for op in ops.iter() {
                if let Op::PushVar(name) = op {
                    out.insert(name.to_string());
                }
            }
        }
    }

    /// Wrap this value in a negation, constant-folding when immutable.
    pub fn negated(self) -> Self {
        match self {
            Self::Constant(v) => Self::Constant(-v),
            Self::Program(ops) => {
                let mut v = Vec::with_capacity(ops.len() + 1);
                v.extend_from_slice(&ops);
                v.push(Op::Neg);
                Self::Program(Arc::from(v))
            }
        }
    }

    /// Wrap this value in a degree-to-radian conversion (`* Mth.DEG_TO_RAD`), constant-folding when
    /// immutable.
    pub fn to_radians(self) -> Self {
        match self {
            Self::Constant(v) => Self::Constant(v * f64::from(mth::DEG_TO_RAD)),
            Self::Program(ops) => {
                let mut v = Vec::with_capacity(ops.len() + 2);
                v.extend_from_slice(&ops);
                v.push(Op::PushConst(f64::from(mth::DEG_TO_RAD)));
                v.push(Op::Bin(Operator::Mul));
                Self::Program(Arc::from(v))
            }
        }
    }

    /// Constant-fold this expression if it has no mutable sub-expressions.
    fn fold(self) -> Self {
        if !self.is_mutable() {
            let mut ctx = MolangContext::empty();
            Self::Constant(self.eval(&mut ctx))
        } else {
            self
        }
    }
}

/// Molang expression parser with optional expression deduplication.
#[derive(Default)]
pub struct MathParser {
    cache: HashMap<String, MathValue>,
}

impl MathParser {
    /// Create a new parser with expression caching/deduplication enabled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Compile a Molang string expression into a [`MathValue`].
    pub fn compile(&mut self, expression: &str) -> Result<MathValue, MolangError> {
        if expression.trim().is_empty() {
            return Ok(MathValue::Constant(0.0));
        }

        if !expression.chars().all(is_allowed_molang_char) {
            return Err(MolangError(format!(
                "Invalid characters found in Molang expression: '{expression}'"
            )));
        }

        let cleaned: String = expression
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_lowercase())
            .collect();

        if let Some(cached) = self.cache.get(&cleaned) {
            return Ok(cached.clone());
        }

        let parsed = compile_cleaned(&cleaned)?.fold();
        self.cache.insert(cleaned, parsed.clone());
        Ok(parsed)
    }
}

#[derive(Debug)]
enum Token {
    Number(f64),
    Ident(String),
    LParen,
    RParen,
    Comma,
    Question,
    Colon,
    Semicolon,
    Bang,
    Op(Operator),
}

fn lex(cleaned: &str) -> Result<Vec<Token>, MolangError> {
    let bytes = cleaned.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            b',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            b'?' => {
                tokens.push(Token::Question);
                i += 1;
            }
            b':' => {
                tokens.push(Token::Colon);
                i += 1;
            }
            b';' => {
                tokens.push(Token::Semicolon);
                i += 1;
            }
            b'{' | b'}' => {
                // Curly braces are ignored in simple Molang expressions after balance check.
                i += 1;
            }
            b'!' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token::Op(Operator::NotEqual));
                    i += 2;
                } else {
                    tokens.push(Token::Bang);
                    i += 1;
                }
            }
            b'=' | b'|' | b'&' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%' | b'^' => {
                if i + 1 < bytes.len()
                    && let Some(op) = Operator::from_symbol(&cleaned[i..i + 2])
                {
                    tokens.push(Token::Op(op));
                    i += 2;
                    continue;
                }
                if let Some(op) = Operator::from_symbol(&cleaned[i..i + 1]) {
                    tokens.push(Token::Op(op));
                    i += 1;
                } else {
                    return Err(MolangError(format!(
                        "Unexpected operator character '{}' in '{cleaned}'",
                        b as char
                    )));
                }
            }
            b'0'..=b'9' | b'.' => {
                let start = i;
                let mut seen_dot = b == b'.';
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c.is_ascii_digit() {
                        i += 1;
                    } else if c == b'.' && !seen_dot {
                        seen_dot = true;
                        i += 1;
                    } else {
                        break;
                    }
                }
                // Support scientific notation (e.g. `1e18`, `1e-5`, `1.5e+3`).
                if i < bytes.len() && bytes[i] == b'e' {
                    let exp_start = i;
                    i += 1;
                    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                        i += 1;
                    }
                    let digits_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == digits_start {
                        // Not a valid exponent; rewind to before 'e'.
                        i = exp_start;
                    }
                }
                let slice = &cleaned[start..i];
                let num: f64 = slice
                    .parse()
                    .map_err(|_| MolangError(format!("Invalid numeric literal '{slice}'")))?;
                tokens.push(Token::Number(num));
            }
            b'a'..=b'z' | b'_' => {
                let start = i;
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c.is_ascii_alphanumeric() || c == b'_' || c == b'.' {
                        i += 1;
                    } else {
                        break;
                    }
                }
                tokens.push(Token::Ident(cleaned[start..i].to_owned()));
            }
            _ => {
                return Err(MolangError(format!(
                    "Unexpected character '{}' in '{cleaned}'",
                    b as char
                )));
            }
        }
    }
    Ok(tokens)
}

#[derive(Debug)]
enum ParseOp {
    Binary(Operator),
    UnaryNeg,
    UnaryNot,
    AssignVar(Arc<str>),
    LParen,
    FuncCall {
        func: BuiltinFunction,
        argc: u8,
        saw_arg: bool,
    },
    TernaryCond {
        jz_idx: usize,
    },
    TernaryElse {
        jmp_idx: usize,
    },
}

impl ParseOp {
    fn precedence(&self) -> Option<u8> {
        match self {
            Self::Binary(op) => Some(op.precedence()),
            Self::AssignVar(_) => Some(1),
            Self::UnaryNeg | Self::UnaryNot => Some(9),
            Self::LParen
            | Self::FuncCall { .. }
            | Self::TernaryCond { .. }
            | Self::TernaryElse { .. } => None,
        }
    }

    fn is_right_assoc(&self) -> bool {
        matches!(self, Self::UnaryNeg | Self::UnaryNot | Self::AssignVar(_))
    }
}

fn emit_parse_op(pop: ParseOp, ops: &mut Vec<Op>) -> Result<(), MolangError> {
    match pop {
        ParseOp::Binary(op) => ops.push(Op::Bin(op)),
        ParseOp::UnaryNeg => ops.push(Op::Neg),
        ParseOp::UnaryNot => ops.push(Op::Not),
        ParseOp::AssignVar(name) => ops.push(Op::Store(name)),
        ParseOp::TernaryElse { jmp_idx } => {
            let target = ops.len();
            ops[jmp_idx] = Op::Jump(target);
        }
        ParseOp::TernaryCond { jz_idx } => {
            // GeckoLib accepts `a ? b` without `:` as shorthand for `a ? b : 0`.
            let jmp_idx = ops.len();
            ops.push(Op::Jump(0));
            ops[jz_idx] = Op::JumpIfZero(ops.len());
            ops.push(Op::PushConst(0.0));
            ops[jmp_idx] = Op::Jump(ops.len());
        }
        ParseOp::LParen | ParseOp::FuncCall { .. } => {
            return Err(MolangError("Unclosed parenthesis in expression".into()));
        }
    }
    Ok(())
}

fn compile_cleaned(cleaned: &str) -> Result<MathValue, MolangError> {
    check_balanced(cleaned)?;
    let mut ops: Vec<Op> = Vec::new();
    let mut stmt_count = 0usize;

    for raw in cleaned.split(';') {
        if raw.is_empty() {
            continue;
        }
        let (is_return, stmt) = match raw.strip_prefix("return") {
            Some(rest) if !rest.is_empty() => (true, rest),
            Some(_) => (true, "0"),
            None => (false, raw),
        };
        if stmt_count > 0 {
            ops.push(Op::Pop);
        }
        compile_statement(stmt, &mut ops)?;
        stmt_count += 1;
        if is_return {
            break;
        }
    }

    if stmt_count == 0 {
        return Ok(MathValue::Constant(0.0));
    }
    Ok(MathValue::Program(Arc::from(ops)))
}

fn compile_statement(stmt: &str, ops: &mut Vec<Op>) -> Result<(), MolangError> {
    let tokens = lex(stmt)?;
    if tokens.is_empty() {
        ops.push(Op::PushConst(0.0));
        return Ok(());
    }

    let mut op_stack: Vec<ParseOp> = Vec::new();
    let mut expect_value = true;
    let mut i = 0usize;

    while i < tokens.len() {
        match &tokens[i] {
            Token::Number(n) => {
                if !expect_value {
                    return Err(MolangError(format!("Unexpected number {n} in '{stmt}'")));
                }
                ops.push(Op::PushConst(*n));
                expect_value = false;
                i += 1;
            }
            Token::Ident(name) => {
                if !expect_value {
                    return Err(MolangError(format!(
                        "Unexpected identifier '{name}' in '{stmt}'"
                    )));
                }
                if matches!(tokens.get(i + 1), Some(Token::LParen)) {
                    let func = BuiltinFunction::from_name(name)
                        .ok_or_else(|| MolangError(format!("Unknown Molang function: '{name}'")))?;
                    op_stack.push(ParseOp::FuncCall {
                        func,
                        argc: 0,
                        saw_arg: false,
                    });
                    expect_value = true;
                    i += 2; // consume ident + '('
                } else {
                    match name.as_str() {
                        "true" => ops.push(Op::PushConst(1.0)),
                        "false" => ops.push(Op::PushConst(0.0)),
                        "pi" | "math.pi" => ops.push(Op::PushConst(PI)),
                        "e" => ops.push(Op::PushConst(E)),
                        _ => {
                            let norm = MolangQueries::normalize_name(name);
                            ops.push(Op::PushVar(Arc::from(norm)));
                        }
                    }
                    expect_value = false;
                    i += 1;
                }
            }
            Token::LParen => {
                if !expect_value {
                    return Err(MolangError(format!("Unexpected '(' in '{stmt}'")));
                }
                op_stack.push(ParseOp::LParen);
                i += 1;
            }
            Token::RParen => {
                while let Some(top) = op_stack.last() {
                    if matches!(top, ParseOp::LParen | ParseOp::FuncCall { .. }) {
                        break;
                    }
                    let popped = op_stack.pop().unwrap();
                    emit_parse_op(popped, ops)?;
                }
                match op_stack.pop() {
                    Some(ParseOp::LParen) => {
                        if expect_value {
                            return Err(MolangError("Found empty expression group".into()));
                        }
                        expect_value = false;
                    }
                    Some(ParseOp::FuncCall {
                        func,
                        mut argc,
                        saw_arg,
                    }) => {
                        if !expect_value {
                            argc = argc
                                .checked_add(1)
                                .ok_or_else(|| MolangError("Too many function arguments".into()))?;
                        } else if saw_arg {
                            return Err(MolangError(format!(
                                "Trailing comma in function call in '{stmt}'"
                            )));
                        }
                        if usize::from(argc) < func.min_args() {
                            return Err(MolangError(format!(
                                "Function {func:?} requires at least {} arguments, got {argc}",
                                func.min_args()
                            )));
                        }
                        ops.push(Op::Call { func, argc });
                        expect_value = false;
                    }
                    _ => return Err(MolangError(format!("Unmatched ')' in '{stmt}'"))),
                }
                i += 1;
            }
            Token::Comma => {
                if expect_value {
                    return Err(MolangError(format!("Unexpected ',' in '{stmt}'")));
                }
                while let Some(top) = op_stack.last() {
                    if matches!(top, ParseOp::FuncCall { .. } | ParseOp::LParen) {
                        break;
                    }
                    let popped = op_stack.pop().unwrap();
                    emit_parse_op(popped, ops)?;
                }
                match op_stack.last_mut() {
                    Some(ParseOp::FuncCall { argc, saw_arg, .. }) => {
                        *argc = argc
                            .checked_add(1)
                            .ok_or_else(|| MolangError("Too many function arguments".into()))?;
                        *saw_arg = true;
                        expect_value = true;
                    }
                    _ => {
                        return Err(MolangError(format!(
                            "Comma outside function call in '{stmt}'"
                        )));
                    }
                }
                i += 1;
            }
            Token::Bang => {
                if !expect_value {
                    return Err(MolangError(format!("Unexpected '!' in '{stmt}'")));
                }
                op_stack.push(ParseOp::UnaryNot);
                i += 1;
            }
            Token::Op(Operator::Sub) if expect_value => {
                op_stack.push(ParseOp::UnaryNeg);
                i += 1;
            }
            Token::Op(Operator::Add) if expect_value => {
                // Unary plus is a no-op.
                i += 1;
            }
            Token::Op(Operator::Assign) => {
                if expect_value {
                    return Err(MolangError(format!("Unexpected '=' in '{stmt}'")));
                }
                let Some(Op::PushVar(name)) = ops.pop() else {
                    return Err(MolangError(format!(
                        "Left-hand side of '=' must be a variable in '{stmt}'"
                    )));
                };
                op_stack.push(ParseOp::AssignVar(name));
                expect_value = true;
                i += 1;
            }
            Token::Op(op) => {
                if expect_value {
                    return Err(MolangError(format!(
                        "Unexpected binary operator '{}' in '{stmt}'",
                        op.symbol()
                    )));
                }
                let prec = op.precedence();
                while let Some(top) = op_stack.last() {
                    let Some(top_prec) = top.precedence() else {
                        break;
                    };
                    if top_prec > prec || (top_prec == prec && !top.is_right_assoc()) {
                        let popped = op_stack.pop().unwrap();
                        emit_parse_op(popped, ops)?;
                    } else {
                        break;
                    }
                }
                op_stack.push(ParseOp::Binary(*op));
                expect_value = true;
                i += 1;
            }
            Token::Question => {
                if expect_value {
                    return Err(MolangError(format!("Unexpected '?' in '{stmt}'")));
                }
                // Flush everything with precedence >= 2 (all arithmetic/comparison/logical ops).
                while let Some(top) = op_stack.last() {
                    let Some(top_prec) = top.precedence() else {
                        break;
                    };
                    if top_prec >= 2 {
                        let popped = op_stack.pop().unwrap();
                        emit_parse_op(popped, ops)?;
                    } else {
                        break;
                    }
                }
                let jz_idx = ops.len();
                ops.push(Op::JumpIfZero(0));
                op_stack.push(ParseOp::TernaryCond { jz_idx });
                expect_value = true;
                i += 1;
            }
            Token::Colon => {
                if expect_value {
                    return Err(MolangError(format!("Unexpected ':' in '{stmt}'")));
                }
                while let Some(top) = op_stack.last() {
                    if matches!(top, ParseOp::TernaryCond { .. }) {
                        break;
                    }
                    if matches!(top, ParseOp::LParen | ParseOp::FuncCall { .. }) {
                        return Err(MolangError(format!(
                            "Unexpected ':' without matching '?' in '{stmt}'"
                        )));
                    }
                    let popped = op_stack.pop().unwrap();
                    emit_parse_op(popped, ops)?;
                }
                let Some(ParseOp::TernaryCond { jz_idx }) = op_stack.pop() else {
                    return Err(MolangError(format!(
                        "Unexpected ':' without matching '?' in '{stmt}'"
                    )));
                };
                let jmp_idx = ops.len();
                ops.push(Op::Jump(0));
                ops[jz_idx] = Op::JumpIfZero(ops.len());
                op_stack.push(ParseOp::TernaryElse { jmp_idx });
                expect_value = true;
                i += 1;
            }
            Token::Semicolon => {
                i += 1;
            }
        }
    }

    if expect_value {
        return Err(MolangError(format!(
            "Incomplete expression (expected value) in '{stmt}'"
        )));
    }

    while let Some(popped) = op_stack.pop() {
        emit_parse_op(popped, ops)?;
    }

    Ok(())
}

fn is_allowed_molang_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || c.is_ascii_whitespace()
        || matches!(c, '_' | '.' | ';' | '(' | ')' | '{' | '}' | '?' | ':' | ',')
        || Operator::is_operative_char(c)
}

fn check_balanced(expr: &str) -> Result<(), MolangError> {
    let mut parens = 0i32;
    let mut braces = 0i32;
    for ch in expr.chars() {
        match ch {
            '(' => parens += 1,
            ')' => parens -= 1,
            '{' => braces += 1,
            '}' => braces -= 1,
            _ => {}
        }
        if parens < 0 {
            return Err(MolangError(format!(
                "Closing parenthesis before opening parenthesis in '{expr}'"
            )));
        }
        if braces < 0 {
            return Err(MolangError(format!(
                "Closing curly brace before opening curly brace in '{expr}'"
            )));
        }
    }
    if parens != 0 {
        return Err(MolangError(format!("Uneven parentheses in '{expr}'")));
    }
    if braces != 0 {
        return Err(MolangError(format!("Uneven curly braces in '{expr}'")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(expr: &str, queries: &[(&str, f64)]) -> f64 {
        let mut parser = MathParser::new();
        let val = parser.compile(expr).unwrap();
        let map: HashMap<String, f64> = queries
            .iter()
            .map(|&(k, v)| (MolangQueries::normalize_name(k), v))
            .collect();
        let mut ctx = MolangContext::with_queries(&map);
        val.eval(&mut ctx)
    }

    #[test]
    fn arithmetic_precedence_and_grouping() {
        assert!((eval("2 + 3 * 4", &[]) - 14.0).abs() < 1e-9);
        assert!((eval("(2 + 3) * 4", &[]) - 20.0).abs() < 1e-9);
        assert!((eval("2 ^ 3 + 1", &[]) - 9.0).abs() < 1e-9);
        assert!((eval("10 / 0", &[]) - 10.0).abs() < 1e-9);
        assert!((eval("-5 + 2", &[]) - -3.0).abs() < 1e-9);
        assert!((eval("-(2 + 3)", &[]) - -5.0).abs() < 1e-9);
    }

    #[test]
    fn trig_and_math_functions_match_geckolib_26_3() {
        // SinFunction / CosFunction take degrees; ATan2Function returns degrees.
        assert!((eval("math.sin(90)", &[]) - 1.0).abs() < 1e-6);
        assert!((eval("math.cos(180)", &[]) - -1.0).abs() < 1e-6);
        assert!(
            (eval("math.sin(q.anim_time * 360)", &[("query.anim_time", 0.25)]) - 1.0).abs() < 1e-6
        );
        assert!((eval("math.atan2(1, 0)", &[]) - 90.0).abs() < 1e-4);
        // ASinFunction / ACosFunction / ATanFunction return radians.
        assert!((eval("math.asin(1)", &[]) - PI / 2.0).abs() < 1e-9);
        assert!((eval("math.acos(-1)", &[]) - PI).abs() < 1e-9);
        assert!((eval("math.atan(1)", &[]) - PI / 4.0).abs() < 1e-9);
        // ModFunction returns 0 on modulus 0; SqrtFunction clamps negative to 0.
        assert_eq!(eval("math.mod(5, 0)", &[]), 0.0);
        assert_eq!(eval("math.sqrt(-4)", &[]), 0.0);
        // RoundFunction matches Java Math.round (-0.5 -> 0); TruncateFunction casts to long.
        assert_eq!(eval("math.round(-0.5)", &[]), 0.0);
        assert_eq!(eval("math.round(2.5)", &[]), 3.0);
        assert_eq!(eval("math.trunc(-2.9)", &[]), -2.0);
        // Lerp, clamp, min_angle.
        assert!((eval("math.lerp(10, 20, 0.25)", &[]) - 12.5).abs() < 1e-9);
        assert!((eval("math.clamp(5, 0, 3)", &[]) - 3.0).abs() < 1e-9);
        assert!((eval("math.min_angle(270)", &[]) - -90.0).abs() < 1e-9);
        // 1-arg and seeded 3-arg random, seeded 4-arg die_roll.
        let r1 = eval("math.random(10)", &[]);
        assert!((0.0..=10.0).contains(&r1));
        assert_eq!(
            eval("math.random(0, 10, 42)", &[]),
            eval("math.random(0, 10, 42)", &[])
        );
        assert_eq!(
            eval("math.die_roll(3, 1, 6, 42)", &[]),
            eval("math.die_roll(3, 1, 6, 42)", &[])
        );
    }

    #[test]
    fn clamp_with_nan_bounds_never_panics() {
        // Mth.clamp: `v < min ? min : Math.min(v, max)`, and Math.min with a NaN is NaN.
        let nan = [("query.nan", f64::NAN)];
        assert!(eval("math.clamp(1, q.nan, q.nan)", &nan).is_nan());
        assert!(eval("math.clamp(q.nan, 0, 10)", &nan).is_nan());
        assert_eq!(eval("math.clamp(1, q.nan, 3)", &nan), 1.0);
        assert_eq!(eval("math.clamp(-1, 0, q.nan)", &nan), 0.0);
    }

    #[test]
    fn seeded_integer_draws_match_java_random_next_int() {
        // Expected values from OpenJDK `new Random(seed).nextInt(bound)`.
        assert_eq!(eval("math.random_integer(2, 7, 42)", &[]), 4.0);
        assert_eq!(eval("math.die_roll_integer(3, 1, 6, 42)", &[]), 8.0);
        // A power-of-two bound takes the high bits: `new Random(42).nextInt(8)` is 5, then 0.
        assert_eq!(eval("math.random_integer(0, 7, 42)", &[]), 5.0);
        assert_eq!(eval("math.die_roll_integer(2, 0, 7, 42)", &[]), 5.0);
    }

    #[test]
    fn random_and_die_roll_at_extremes_never_panic_or_overflow() {
        let _ = eval("math.random_integer(-1e30, 1e30)", &[]);
        let _ = eval("math.random_integer(1e30)", &[]);
        let _ = eval("math.die_roll_integer(5, -1e30, 1e30)", &[]);
        assert_eq!(eval("math.die_roll(-1e30, 0, 1)", &[]), 0.0);
        assert_eq!(eval("math.die_roll_integer(-1e30, 0, 1)", &[]), 0.0);
        assert_eq!(
            eval("math.die_roll(q.nan, 0, 1)", &[("query.nan", f64::NAN)]),
            0.0
        );
    }

    #[test]
    fn deep_parens_and_long_sum_never_overflow_stack() {
        let depth = 100_000;
        let mut deep = String::with_capacity(depth * 2 + 4);
        for _ in 0..depth {
            deep.push('(');
        }
        deep.push_str("q.a");
        for _ in 0..depth {
            deep.push(')');
        }
        assert_eq!(eval(&deep, &[("query.a", 7.0)]), 7.0);

        let terms = 100_000;
        let mut sum = String::with_capacity(terms * 4 + 2);
        sum.push('1');
        for _ in 0..terms {
            sum.push_str("+q.a");
        }
        assert_eq!(eval(&sum, &[("query.a", 1.0)]), 100_001.0);
    }

    #[test]
    fn ternary_compound_and_variable_assignment() {
        assert_eq!(
            eval("q.is_moving ? 15 : -5", &[("query.is_moving", 1.0)]),
            15.0
        );
        assert_eq!(
            eval("q.is_moving ? 15 : -5", &[("query.is_moving", 0.0)]),
            -5.0
        );
        assert_eq!(eval("0 ? 1 : 1 ? 2 : 3", &[]), 2.0);
        // Shorthand ternary without `:` evaluates as `a ? b : 0`.
        assert_eq!(eval("q.x ? 5", &[("query.x", 1.0)]), 5.0);
        assert_eq!(eval("q.x ? 5", &[("query.x", 0.0)]), 0.0);
        assert_eq!(eval("(q.x ? 5) + 1", &[("query.x", 0.0)]), 1.0);
        assert_eq!(
            eval(
                "t.a = q.anim_time * 2; return t.a + 3;",
                &[("query.anim_time", 4.0)]
            ),
            11.0
        );
        assert_eq!(eval("!0", &[]), 1.0);
        assert_eq!(eval("!(1 == 1)", &[]), 0.0);
    }
}
