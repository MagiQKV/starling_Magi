//! The runtime visit stack: vanilla `LootContext.pushVisitedElement`, one per entry call.
use super::tree::{ConditionId, FloatId, FunctionId, IntId, TableId};

/// Ids of the tables, predicates, modifiers and providers being evaluated; re-entering one refuses.
#[derive(Default, Debug)]
pub struct VisitStack {
    tables: Vec<TableId>,
    predicates: Vec<ConditionId>,
    modifiers: Vec<FunctionId>,
    ints: Vec<IntId>,
    floats: Vec<FloatId>,
}

fn enter<T: PartialEq + Copy>(held: &mut Vec<T>, id: T) -> bool {
    if held.contains(&id) {
        return false;
    }
    held.push(id);
    true
}

fn exit<T: PartialEq + Copy>(held: &mut Vec<T>, id: T) {
    if let Some(at) = held.iter().rposition(|entry| *entry == id) {
        held.remove(at);
    }
}

impl VisitStack {
    pub fn enter_table(&mut self, id: TableId) -> bool {
        enter(&mut self.tables, id)
    }

    pub fn exit_table(&mut self, id: TableId) {
        exit(&mut self.tables, id);
    }

    pub fn enter_predicate(&mut self, id: ConditionId) -> bool {
        enter(&mut self.predicates, id)
    }

    pub fn exit_predicate(&mut self, id: ConditionId) {
        exit(&mut self.predicates, id);
    }

    pub fn enter_modifier(&mut self, id: FunctionId) -> bool {
        enter(&mut self.modifiers, id)
    }

    pub fn exit_modifier(&mut self, id: FunctionId) {
        exit(&mut self.modifiers, id);
    }

    pub fn enter_int(&mut self, id: IntId) -> bool {
        enter(&mut self.ints, id)
    }

    pub fn exit_int(&mut self, id: IntId) {
        exit(&mut self.ints, id);
    }

    pub fn enter_float(&mut self, id: FloatId) -> bool {
        enter(&mut self.floats, id)
    }

    pub fn exit_float(&mut self, id: FloatId) {
        exit(&mut self.floats, id);
    }
}
