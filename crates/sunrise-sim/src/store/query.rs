//! Route-owned entity queries: vanilla `Level.getEntities`' untyped and typed overloads, dragon parts included.
use mod_api::{EntityId, EntityTypeKey};
use sunrise_core::geometry::Aabb;

use super::{
    base::EntityBase, classes_generated::kind_spec, column::OccupantKey, entity_store::StoreView,
    family::Family, key::EntityKey,
};

/// The entity test of a typed query (vanilla `EntityTypeTest`).
pub trait KindTest {
    fn matches(&self, base: &EntityBase) -> bool;
}

impl<F: Fn(&EntityBase) -> bool> KindTest for F {
    #[inline]
    fn matches(&self, base: &EntityBase) -> bool {
        self(base)
    }
}

/// Matches one entity type (vanilla `EntityType` as a test).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExactKind(pub EntityTypeKey);

impl KindTest for ExactKind {
    #[inline]
    fn matches(&self, base: &EntityBase) -> bool {
        base.kind == self.0
    }
}

/// Matches every kind of one storage family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FamilyTest(pub Family);

impl KindTest for FamilyTest {
    #[inline]
    fn matches(&self, base: &EntityBase) -> bool {
        kind_spec(base.kind).is_some_and(|spec| spec.family == self.0)
    }
}

/// Matches every entity (vanilla `getEntitiesOfClass(Entity.class, ..)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnyKind;

impl KindTest for AnyKind {
    #[inline]
    fn matches(&self, _base: &EntityBase) -> bool {
        true
    }
}

/// One query result: a store occupant or a dragon part named by its own wire id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QueryHit<O> {
    Occupant(O),
    Part {
        dragon: EntityKey,
        dragon_id: EntityId,
        part_id: EntityId,
        part: u8,
    },
}

/// Which vanilla overload a call site uses; `max == 0` means unlimited.
pub enum QueryRoute<'a, O> {
    Untyped { except: Option<O> },
    Typed { test: &'a dyn KindTest, max: u32 },
}

/// A visitor's answer: keep going or end the query (vanilla `AbortableIterationConsumer.Continuation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryControl {
    Continue,
    Stop,
}

/// One live dragon part's box, kept in the level's part-table order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DragonPartBox {
    pub dragon: EntityKey,
    pub dragon_id: EntityId,
    pub part_id: EntityId,
    pub part: u8,
    pub bounds: Aabb,
}

/// Visits what `route` finds in `bounds`, in vanilla order; occupants without a stored box (players) are not visited.
pub fn visit_store<O: OccupantKey>(
    store: StoreView<'_, O>,
    bounds: Aabb,
    route: QueryRoute<'_, O>,
    mut visitor: impl FnMut(QueryHit<O>) -> QueryControl,
) {
    match route {
        QueryRoute::Untyped { except } => {
            let control = store.sections().visit_sections_in_aabb(bounds, |o| {
                if Some(o) == except {
                    return QueryControl::Continue;
                }
                match live_bounds(store, o) {
                    Some((_, own)) if own.intersects(bounds) => visitor(QueryHit::Occupant(o)),
                    _ => QueryControl::Continue,
                }
            });
            if control == QueryControl::Stop {
                return;
            }
            for part in store.dragon_parts() {
                if except.is_some_and(|e| e == O::from_entity_key(part.dragon))
                    || !store.is_live(part.dragon)
                    || !part.bounds.intersects(bounds)
                {
                    continue;
                }
                let hit = QueryHit::Part {
                    dragon: part.dragon,
                    dragon_id: part.dragon_id,
                    part_id: part.part_id,
                    part: part.part,
                };
                if visitor(hit) == QueryControl::Stop {
                    return;
                }
            }
        }
        QueryRoute::Typed { test, max } => {
            let mut count = 0u32;
            let mut take = |hit: QueryHit<O>| {
                count += 1;
                if visitor(hit) == QueryControl::Stop || (max > 0 && count >= max) {
                    QueryControl::Stop
                } else {
                    QueryControl::Continue
                }
            };
            store.sections().visit_sections_in_aabb(bounds, |o| {
                let Some((key, own)) = live_bounds(store, o) else {
                    return QueryControl::Continue;
                };
                let Some(base) = store.base(key) else {
                    return QueryControl::Continue;
                };
                if !own.intersects(bounds) || !test.matches(base) {
                    return QueryControl::Continue;
                }
                if take(QueryHit::Occupant(o)) == QueryControl::Stop {
                    return QueryControl::Stop;
                }
                for part in store.parts_of(key) {
                    let hit = QueryHit::Part {
                        dragon: key,
                        dragon_id: part.dragon_id,
                        part_id: part.part_id,
                        part: part.part,
                    };
                    if take(hit) == QueryControl::Stop {
                        return QueryControl::Stop;
                    }
                }
                QueryControl::Continue
            });
        }
    }
}

#[inline]
fn live_bounds<O: OccupantKey>(store: StoreView<'_, O>, o: O) -> Option<(EntityKey, Aabb)> {
    let key = o.entity_key()?;
    if !store.is_live(key) {
        return None;
    }
    Some((key, store.bounds(key)?))
}
