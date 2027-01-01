//! `/compute` (ComputeCommand): context number providers over the loot engine, and the command loot helpers it shares.
use super::{Arg, Context, R, Target, err};
use crate::game::ServerGame;
use crate::game::loot_facts::{level_id_for_loan, loot_operands};
use crate::game::loot_rolls::{Subject, SubjectReads};
use crate::game::server_side::ServerTurn;
use crate::game::server_side::level_loan::LevelLoanScope;
use serde_json::Value;
use std::sync::Arc;
use sunrise_command::CommandError;
use sunrise_core::geometry::Vec3;
use sunrise_core::java_number::float_to_string;
use sunrise_core::nbt::Tag;
use sunrise_core::position::BlockPos;
use sunrise_core::random::LevelRandom;
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::container_loot_level::OwnedNbt;
use sunrise_level::world::loan::RandomLoan;
use sunrise_world::loot::LootToolAccess;
use sunrise_world::loot::access::{
    BlockFacts, LootCx, LootFacts, LootLevelReads, LootNbtRead, LootOps, LootParam, ParamSet,
};
use sunrise_world::loot::bind::{InlineKind, InlineNode, InlineRoot, LootGeneration};
use sunrise_world::loot::providers::{ProviderFailure, eval_float_unsafe, eval_int_unsafe};
use sunrise_world::loot::visit::VisitStack;

/// The loot context parameters of `LootContextSources`.
#[derive(Clone, Copy, Default)]
pub struct ComputeContext {
    /// `BLOCK_STATE` (`compute block <pos>`).
    pub block: Option<[i32; 3]>,
    /// `TARGET_ENTITY` (`compute entity <target>`).
    pub target: Option<Target>,
    /// `INTERACTING_ENTITY` (the player a composter's `addLayer` names).
    pub interacting: Option<Target>,
    /// A context with no `THIS_ENTITY` and this `ORIGIN` (`BLOCK_INTERACT`), instead of the source's entity and position.
    pub without_this: Option<[f64; 3]>,
}

/// An ArithmeticException's message.
pub(in crate::game) type Arith = String;

const NO_LOOT_TABLES: &str = "the world's loot tables are not loaded";
const STALE_SUBJECT: &str = "a loot context entity is stale or has no registry row";

/// The facts of a command's loot context: its ORIGIN, and the BLOCK_STATE and TOOL when it has them.
pub(in crate::game) fn command_facts<'a>(
    origin: [f64; 3],
    block: Option<BlockFacts<'a>>,
    tool: Option<&'a dyn LootToolAccess>,
) -> LootFacts<'a> {
    let mut set = ParamSet::default().with(LootParam::Origin);
    if block.is_some() {
        set = set.with(LootParam::BlockState);
    }
    if tool.is_some() {
        set = set.with(LootParam::Tool);
    }
    LootFacts {
        set,
        origin: Some(Vec3::new(origin[0], origin[1], origin[2])),
        this: None,
        interacting: None,
        target: None,
        attacker: None,
        direct_attacker: None,
        last_damage_player: None,
        damage: None,
        tool,
        tool_extra: None,
        explosion_radius: None,
        block,
        enchantment_level: None,
        enchantment_active: None,
        container: None,
        luck: 0.0,
    }
}

/// A loan that did not open, lend or restore ends the command; the fault is the log's.
pub(in crate::game) fn loan_failed(fault: impl std::fmt::Debug) -> CommandError {
    log::error!("a command's level random loan failed: {fault:?}");
    err("command.failed", &[])
}

/// A loot failure of a command, with the message the evaluator gave.
pub(in crate::game) fn loot_failed(message: impl Into<String>) -> CommandError {
    CommandError::new(Text::literal(message.into()))
}

/// A context provider's value, as the bound root's kind gives it.
enum Computed {
    Int(i32),
    Float(f32),
}

/// The context's entities and block entity, resolved before the roll borrows the game.
struct ComputeSubjects {
    this: Option<Subject>,
    target: Option<Subject>,
    interacting: Option<Subject>,
    block_nbt: Option<OwnedNbt>,
}

fn provider_message(failure: ProviderFailure) -> Arith {
    match failure {
        ProviderFailure::Arithmetic(arithmetic) => arithmetic.0,
        ProviderFailure::Loot(error) => error.to_string(),
    }
}

impl ServerGame<'_> {
    /// A provider argument: its registry id (None when inline) and value.
    pub(in crate::game::server_side) fn provider_arg(
        &self,
        ctx: &Context,
        registry: &str,
    ) -> R<(Option<String>, Value)> {
        let raw = match ctx.get("provider") {
            Some(Arg::Resource(s) | Arg::Str(s)) => s.clone(),
            _ => return Err(err("command.failed", &[])),
        };
        // java-string: command arg, not vanilla
        let first = raw.trim_start().chars().next().unwrap_or(' ');
        if first == '{' || first == '[' || first == '-' || first.is_ascii_digit() || first == '"' {
            let (tag, _) = sunrise_core::nbt::parse_snbt(&raw)
                .map_err(|e| err("argument.nbt.invalid", &[&e]))?;
            return Ok((None, sunrise_game_data::scoreboard::tag_to_json(&tag)));
        }
        let id = if raw.contains(':') {
            raw
        } else {
            format!("minecraft:{raw}")
        };
        let value = self
            .provider_file(registry, &id)
            .ok_or_else(|| err("argument.resource_or_id.no_such_element", &[&id, &registry]))?;
        Ok((Some(id), value))
    }
    /// The compute context the command's source literal selects.
    pub(in crate::game::server_side) fn compute_context(
        &mut self,
        lp: &mut ServerTurn,
        ctx: &Context,
    ) -> R<ComputeContext> {
        let mut c = ComputeContext::default();
        if ctx.literals.iter().any(|l| l == "block") && ctx.get("computePos").is_some() {
            c.block = Some(self.block_pos_arg(lp, ctx, "computePos")?);
        }
        if ctx.get("computeTarget").is_some() {
            let t = self.entities(lp, ctx, "computeTarget", false)?;
            if t.len() > 1 {
                return Err(err("argument.entity.toomany", &[]));
            }
            c.target = t.first().copied();
        }
        Ok(c)
    }
    /// `ComputeCommand.computeAsInt` / `computeAsFloat`.
    pub(in crate::game::server_side) fn cmd_compute(
        &mut self,
        lp: &mut ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let integer = ctx.literals.iter().any(|l| l == "integer");
        let registry = if integer {
            "minecraft:context_int_provider"
        } else {
            "minecraft:context_float_provider"
        };
        let (id, provider) = self.provider_arg(ctx, registry)?;
        let c = self.compute_context(lp, ctx)?;
        let invalid = |value: String| -> CommandError {
            match &id {
                Some(id) => CommandError::new(Text::translate(
                    "command.compute.result.named.invalid",
                    &[Text::literal(id.clone()), Text::literal(value)],
                )),
                None => CommandError::new(Text::translate(
                    "command.compute.result.unnamed.invalid",
                    &[Text::literal(value)],
                )),
            }
        };
        let exact = |result: i32| match &id {
            Some(id) => Text::translate(
                "command.compute.result.named.exact",
                &[Text::literal(id.clone()), Text::literal(result.to_string())],
            ),
            None => Text::translate(
                "command.compute.result.unnamed.exact",
                &[Text::literal(result.to_string())],
            ),
        };
        if integer {
            let result = self.provider_int(lp, &provider, &c).map_err(invalid)?;
            self.feedback(lp, exact(result));
            return Ok(result);
        }
        let scale = match ctx.get("scale") {
            Some(Arg::Float(s)) => *s,
            _ => 1.0,
        };
        let original = self.provider_float(lp, &provider, &c).map_err(invalid)?;
        if !original.is_finite() {
            return Err(invalid(float_to_string(original)));
        }
        // Mth.floor(original * scale)
        let result = (original * scale).floor() as i32;
        if result as f32 == original {
            self.feedback(lp, exact(result));
        } else {
            let original_text = Text::literal(float_to_string(original));
            let message = match &id {
                Some(id) => Text::translate(
                    "command.compute.result.named.rounded",
                    &[
                        Text::literal(id.clone()),
                        original_text,
                        Text::literal(result.to_string()),
                    ],
                ),
                None => Text::translate(
                    "command.compute.result.unnamed.rounded",
                    &[original_text, Text::literal(result.to_string())],
                ),
            };
            self.feedback(lp, message);
        }
        Ok(result)
    }

    /// The live loot generation a command binds against.
    pub(in crate::game) fn command_generation(
        &mut self,
        lp: &ServerTurn,
    ) -> Result<Arc<LootGeneration>, String> {
        let ops = loot_operands(self, lp).ok_or_else(|| NO_LOOT_TABLES.to_owned())?;
        Ok(Arc::clone(&ops.generation))
    }

    /// One command argument bound on top of the live generation: the only parser of an inline loot value.
    pub(in crate::game) fn bind_command_loot(
        &mut self,
        lp: &ServerTurn,
        kind: InlineKind,
        value: &Value,
        path: &str,
    ) -> Result<InlineNode, String> {
        let ops = loot_operands(self, lp).ok_or_else(|| NO_LOOT_TABLES.to_owned())?;
        ops.generation
            .bind_inline(kind, value, &ops.generation_sources(), path)
            .map_err(|error| error.to_string())
    }

    /// Runs `stretch` on the level random lent for it, and gives the random back.
    fn with_compute_random<T>(
        &mut self,
        lp: &mut ServerTurn,
        stretch: impl FnOnce(&mut Self, &mut ServerTurn, &mut LevelRandom) -> Result<T, Arith>,
    ) -> Result<T, Arith> {
        let id = level_id_for_loan(self, lp)
            .ok_or_else(|| "the level is not loaded: its random cannot be lent".to_owned())?;
        let mut scope = LevelLoanScope::<RandomLoan>::open(self, lp, id)
            .map_err(|error| format!("the level random cannot be lent: {error:?}"))?;
        let out = scope.run(|game, lp, loan| stretch(game, lp, &mut loan.random));
        scope
            .finish()
            .map_err(|fault| format!("the level random was not restored: {fault:?}"))?;
        out.map_err(|fault| format!("the level random is not lent: {fault:?}"))?
    }

    // ---- evaluation ---------------------------------------------------------------

    pub fn provider_int(
        &mut self,
        lp: &mut ServerTurn,
        v: &Value,
        c: &ComputeContext,
    ) -> Result<i32, Arith> {
        self.with_compute_random(lp, |game, lp, random| {
            game.provider_int_with(lp, v, c, random)
        })
    }

    pub fn provider_float(
        &mut self,
        lp: &mut ServerTurn,
        v: &Value,
        c: &ComputeContext,
    ) -> Result<f32, Arith> {
        self.with_compute_random(lp, |game, lp, random| {
            game.provider_float_with(lp, v, c, random)
        })
    }

    /// `ContextIntProvider.getIntUnsafe` of `v` in the compute context, drawing from `random`.
    pub(in crate::game) fn provider_int_with(
        &mut self,
        lp: &mut ServerTurn,
        v: &Value,
        c: &ComputeContext,
        random: &mut LevelRandom,
    ) -> Result<i32, Arith> {
        match self.provider_with(lp, v, c, random, InlineKind::IntProvider)? {
            Computed::Int(value) => Ok(value),
            Computed::Float(_) => Err("the bound provider is not an int provider".to_owned()),
        }
    }

    /// `ContextFloatProvider.getFloatUnsafe` of `v` in the compute context, drawing from `random`.
    fn provider_float_with(
        &mut self,
        lp: &mut ServerTurn,
        v: &Value,
        c: &ComputeContext,
        random: &mut LevelRandom,
    ) -> Result<f32, Arith> {
        match self.provider_with(lp, v, c, random, InlineKind::FloatProvider)? {
            Computed::Float(value) => Ok(value),
            Computed::Int(_) => Err("the bound provider is not a float provider".to_owned()),
        }
    }

    /// `LootContextSources`: the source's entity unless the context has none, and the target, interacting entity and block entity it names.
    fn compute_subjects(
        &self,
        lp: &ServerTurn,
        c: &ComputeContext,
    ) -> Result<ComputeSubjects, Arith> {
        let this = match c.without_this {
            Some(_) => None,
            None => self
                .source_entity(lp)
                .and_then(|source| self.loot_subject(lp, source)),
        };
        let target = c
            .target
            .map(|target| {
                self.loot_subject(lp, target)
                    .ok_or_else(|| STALE_SUBJECT.to_owned())
            })
            .transpose()?;
        let interacting = c
            .interacting
            .and_then(|interacting| self.loot_subject(lp, interacting));
        let block_nbt = c
            .block
            .and_then(|pos| match self.block_entity_nbt(lp, pos)? {
                Tag::Compound(compound) => Some(OwnedNbt(compound)),
                _ => None,
            });
        Ok(ComputeSubjects {
            this,
            target,
            interacting,
            block_nbt,
        })
    }

    /// One context provider of `kind` evaluated in the compute context, drawing from `random`.
    fn provider_with(
        &mut self,
        lp: &mut ServerTurn,
        v: &Value,
        c: &ComputeContext,
        random: &mut LevelRandom,
        kind: InlineKind,
    ) -> Result<Computed, Arith> {
        let origin = c.without_this.unwrap_or_else(|| self.source_position(lp));
        let subjects = self.compute_subjects(lp, c)?;
        let node = self.bind_command_loot(lp, kind, v, "provider")?;
        let capture = self.capture_roll(
            lp,
            node.read_needs(),
            [&subjects.this, &subjects.target, &subjects.interacting]
                .into_iter()
                .flatten(),
        );
        let mut ops = loot_operands(self, lp).ok_or_else(|| NO_LOOT_TABLES.to_owned())?;
        let scope = ops.entity_scope_with(&capture);
        let this = subjects.this.as_ref().and_then(|this| this.reads(scope));
        let target = subjects
            .target
            .as_ref()
            .map(|target| target.reads(scope).ok_or_else(|| STALE_SUBJECT.to_owned()))
            .transpose()?;
        let interacting = subjects
            .interacting
            .as_ref()
            .and_then(|interacting| interacting.reads(scope));
        let (reads, _pool, mut effects, caps) = ops.split();
        let block_entity = subjects
            .block_nbt
            .as_ref()
            .map(|nbt| nbt as &dyn LootNbtRead);
        let block = c.block.map(|p| BlockFacts {
            entity: block_entity,
            ..reads.block(BlockPos::new(p[0], p[1], p[2]))
        });
        let mut facts = command_facts(origin, block, None);
        facts.this = this.as_ref().map(SubjectReads::facts);
        facts.target = target.as_ref().map(SubjectReads::facts);
        facts.interacting = interacting.as_ref().map(SubjectReads::facts);
        facts.set = [
            (facts.this.is_some(), LootParam::ThisEntity),
            (facts.target.is_some(), LootParam::TargetEntity),
            (facts.interacting.is_some(), LootParam::InteractingEntity),
            (
                block.is_some() && block_entity.is_some(),
                LootParam::BlockEntity,
            ),
        ]
        .into_iter()
        .filter(|(present, _)| *present)
        .fold(facts.set, |set, (_, param)| set.with(param));
        let mut cx = LootCx {
            ops: LootOps {
                facts: &facts,
                reads: &reads,
                items: &caps,
                dynamic: None,
                effects: &mut effects,
            },
            stream: random,
        };
        let mut visit = VisitStack::default();
        match node.root {
            InlineRoot::Int(id) => eval_int_unsafe(&node.generation, id, &mut cx, &mut visit)
                .map(Computed::Int)
                .map_err(provider_message),
            InlineRoot::Float(id) => eval_float_unsafe(&node.generation, id, &mut cx, &mut visit)
                .map(Computed::Float)
                .map_err(provider_message),
            _ => Err("the bound provider is not a number provider".to_owned()),
        }
    }
}
