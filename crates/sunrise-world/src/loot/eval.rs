//! The loot evaluator core: stream selection, nested tables, function application and root completion on one stream.
#![deny(clippy::wildcard_enum_match_arm)]
use super::access::{
    BorrowedSession, LootCx, LootError, LootItems, LootLevels, LootOps, LootSession, LootStreams,
    RootModifierRefusal, apply_root_modifiers_for,
};
use super::bind::LootGeneration;
use super::conditions::test_optional;
use super::functions;
use super::pool;
use super::roll_random::RollRandom;
use super::tree::{EntryId, FunctionId, TableId};
use super::visit::VisitStack;
use sunrise_core::identifier::Identifier;
use sunrise_core::random::{LegacyRandom, SeededLootRandom};

/// Where a producer sends each candidate, with the session it must keep using.
pub(super) type Out<'o, S, I> = &'o mut dyn FnMut(
    &mut S,
    &mut VisitStack,
    <I as LootItems>::Candidate,
) -> Result<(), LootError>;

/// Names the registered rule a callback refusal came from; draw, effect and owner errors pass through unchanged.
pub(super) fn registered_failure(
    error: LootError,
    role: &str,
    kind: &Identifier,
    location: &str,
) -> LootError {
    match error {
        LootError::Registered(reason) => {
            LootError::Registered(format!("{role} {kind} at {location}: {reason}"))
        }
        other @ (LootError::Bound(_)
        | LootError::Weight { .. }
        | LootError::Effect(_)
        | LootError::Owner(_)) => other,
    }
}

/// Routes every candidate through `modifiers` (innermost first) before it reaches `out`, as `LootItemFunction.decorate` nests.
pub(super) fn chain<'i, I: LootItems + 'i, S: LootSession<'i, I>, R>(
    gen_: &LootGeneration,
    modifiers: &[FunctionId],
    out: Out<'_, S, I>,
    run: R,
) -> Result<(), LootError>
where
    R: FnOnce(Out<'_, S, I>) -> Result<(), LootError>,
{
    match modifiers.split_last() {
        None => run(out),
        Some((&outer, inner)) => chain::<I, S, R>(
            gen_,
            inner,
            &mut |session, visit, candidate| {
                let candidate = apply_function_in(gen_, outer, candidate, session, visit)?;
                out(session, visit, candidate)
            },
            run,
        ),
    }
}

/// `LootTable.getRandomItemsRaw`: pools in order, then the table modifier on each stack; a table already on the stack yields nothing.
pub(super) fn table_into<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: TableId,
    session: &mut S,
    visit: &mut VisitStack,
    out: Out<'_, S, I>,
) -> Result<(), LootError> {
    if !visit.enter_table(id) {
        return Ok(());
    }
    let node = gen_.table(id);
    let result = chain(gen_, node.modifier.as_slice(), out, |out| {
        for &pool_id in node.pools.iter() {
            pool::roll_pool(gen_, pool_id, session, visit, out)?;
        }
        Ok(())
    });
    visit.exit_table(id);
    result
}

/// A completed root roll: its stacks and every root modifier that declined, in application order.
#[derive(Debug)]
pub struct LootRoot<S> {
    pub stacks: Vec<S>,
    pub refusals: Vec<RootModifierRefusal>,
}

/// The random sequence a table names, which `LootStreams::Level` draws from instead of the level's stream.
pub fn table_sequence(gen_: &LootGeneration, id: TableId) -> Option<&Identifier> {
    gen_.table(id).random_sequence()
}

/// `LootTable.getRandomItems`: selects the roll's stream as `LootContext.Builder.create` does, rolls raw on it and completes the root.
pub fn roll_root<I: LootItems>(
    gen_: &LootGeneration,
    id: TableId,
    streams: LootStreams<'_>,
    ops: LootOps<'_, I>,
) -> Result<LootRoot<I::Stack>, LootError> {
    roll_root_with(gen_, id, streams, ops, None)
}

/// [`roll_root`], asking `levels` for every enchantment level the roll reads.
pub fn roll_root_asking<I: LootItems>(
    gen_: &LootGeneration,
    id: TableId,
    streams: LootStreams<'_>,
    ops: LootOps<'_, I>,
    levels: &mut dyn LootLevels,
) -> Result<LootRoot<I::Stack>, LootError> {
    roll_root_with(gen_, id, streams, ops, Some(levels))
}

fn roll_root_with<I: LootItems>(
    gen_: &LootGeneration,
    id: TableId,
    streams: LootStreams<'_>,
    ops: LootOps<'_, I>,
    levels: Option<&mut dyn LootLevels>,
) -> Result<LootRoot<I::Stack>, LootError> {
    let mut seeded;
    let stream: &mut dyn RollRandom = match streams {
        LootStreams::Seeded(seed) => {
            seeded = SeededLootRandom::for_loot(LegacyRandom::new(seed.get()));
            &mut seeded
        }
        LootStreams::Given(random) => random,
        LootStreams::Level { level, sequences } => match table_sequence(gen_, id) {
            Some(sequence) => sequences.sequence(sequence),
            None => level,
        },
    };
    let mut cx = LootCx { ops, stream };
    // Shortens the trait object's lifetime so the session may borrow the local stream.
    let levels = levels.map(|levels| levels as &mut dyn LootLevels);
    roll_root_in(gen_, id, &mut BorrowedSession::new(&mut cx, levels))
}

/// `LootTable.getRandomItems` on a session whose stream the owner already selected (see [`table_sequence`]).
pub fn roll_root_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: TableId,
    session: &mut S,
) -> Result<LootRoot<I::Stack>, LootError> {
    let rolled = roll_raw_in(gen_, id, session)?;
    complete_root_for_in(rolled, session, gen_.table_name(id).map(Identifier::as_str))
}

/// `LootTable.getRandomItemsRaw` on `cx.stream`: no completion and no stream reselection, as nested tables see it.
pub fn roll_raw<I: LootItems>(
    gen_: &LootGeneration,
    id: TableId,
    cx: &mut LootCx<'_, '_, I>,
) -> Result<Vec<I::Candidate>, LootError> {
    roll_raw_in(gen_, id, &mut BorrowedSession::new(cx, None))
}

/// [`roll_raw`] on a session.
pub fn roll_raw_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: TableId,
    session: &mut S,
) -> Result<Vec<I::Candidate>, LootError> {
    let mut visit = VisitStack::default();
    let mut rolled = Vec::new();
    table_into(gen_, id, session, &mut visit, &mut |_, _, candidate| {
        rolled.push(candidate);
        Ok(())
    })?;
    Ok(rolled)
}

/// Splits over-max stacks as `LootTable.createStackSplitter` does, keeping non-positive limits unsplit.
pub(super) fn split_candidates<I: LootItems>(
    rolled: Vec<I::Candidate>,
    items: &I,
) -> Vec<I::Candidate> {
    let mut generated = Vec::with_capacity(rolled.len());
    for mut rest in rolled {
        let max = items.max_stack(&rest);
        loop {
            let count = pool::stack_count(items.edit(&mut rest).as_view());
            if max <= 0 || count <= max {
                generated.push(rest);
                break;
            }
            let (head, tail) = items.split(rest, max);
            generated.push(head);
            rest = tail;
        }
    }
    generated
}

/// Root completion on `cx.stream`: `createStackSplitter` by `max_stack`, then each installed root modifier once.
pub fn complete_root<I: LootItems>(
    rolled: Vec<I::Candidate>,
    cx: &mut LootCx<'_, '_, I>,
) -> Result<LootRoot<I::Stack>, LootError> {
    complete_root_in(rolled, &mut BorrowedSession::new(cx, None))
}

/// Root completion carrying the queried table id to root modifiers.
pub fn complete_root_for<I: LootItems>(
    rolled: Vec<I::Candidate>,
    cx: &mut LootCx<'_, '_, I>,
    queried_table_id: Option<&str>,
) -> Result<LootRoot<I::Stack>, LootError> {
    complete_root_for_in(
        rolled,
        &mut BorrowedSession::new(cx, None),
        queried_table_id,
    )
}

/// [`complete_root`] on a session.
pub fn complete_root_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    rolled: Vec<I::Candidate>,
    session: &mut S,
) -> Result<LootRoot<I::Stack>, LootError> {
    complete_root_for_in(rolled, session, None)
}

/// [`complete_root_for`] on a session.
pub fn complete_root_for_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    rolled: Vec<I::Candidate>,
    session: &mut S,
    queried_table_id: Option<&str>,
) -> Result<LootRoot<I::Stack>, LootError> {
    let items = session.items();
    let mut generated = split_candidates(rolled, items);
    let refusals =
        session.with(|cx| apply_root_modifiers_for(queried_table_id, &mut generated, cx))?;
    Ok(LootRoot {
        stacks: generated
            .into_iter()
            .map(|candidate| items.into_stack(candidate))
            .collect(),
        refusals,
    })
}

/// `SetContainerContents`: expands one entry and creates every offered item in place, with no weighted choice.
pub fn expand_entry<I: LootItems>(
    gen_: &LootGeneration,
    id: EntryId,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
    out: &mut Vec<I::Candidate>,
) -> Result<(), LootError> {
    expand_entry_in(gen_, id, &mut BorrowedSession::new(cx, None), visit, out)
}

/// [`expand_entry`] on a session.
pub fn expand_entry_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: EntryId,
    session: &mut S,
    visit: &mut VisitStack,
    out: &mut Vec<I::Candidate>,
) -> Result<(), LootError> {
    let mut parents = Vec::new();
    pool::expand_into(
        gen_,
        id,
        session,
        visit,
        &mut parents,
        &mut |session, visit, offered| {
            pool::create(gen_, &offered, session, visit, &mut |_, _, candidate| {
                out.push(candidate);
                Ok(())
            })
        },
    )?;
    Ok(())
}

/// Applies one bound modifier; its condition gates it, and a modifier already on the stack leaves the stack unchanged.
pub fn apply_function<I: LootItems>(
    gen_: &LootGeneration,
    id: FunctionId,
    stack: I::Candidate,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    apply_function_in(gen_, id, stack, &mut BorrowedSession::new(cx, None), visit)
}

/// [`apply_function`] on a session.
pub fn apply_function_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: FunctionId,
    stack: I::Candidate,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    if !visit.enter_modifier(id) {
        return Ok(stack);
    }
    let result = run_function(gen_, id, stack, session, visit);
    visit.exit_modifier(id);
    result
}

fn run_function<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: FunctionId,
    stack: I::Candidate,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    let node = gen_.function(id);
    if !test_optional(gen_, node.condition, session, visit)? {
        return Ok(stack);
    }
    functions::route(gen_, &node.body, stack, session, visit)
}

/// Applies the modifiers in order, each to the previous result.
pub fn apply_functions<I: LootItems>(
    gen_: &LootGeneration,
    ids: &[FunctionId],
    stack: I::Candidate,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    apply_functions_in(gen_, ids, stack, &mut BorrowedSession::new(cx, None), visit)
}

/// [`apply_functions`] on a session.
pub fn apply_functions_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    ids: &[FunctionId],
    stack: I::Candidate,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    let mut stack = stack;
    for &id in ids {
        stack = apply_function_in(gen_, id, stack, session, visit)?;
    }
    Ok(stack)
}
