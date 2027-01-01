//! Fence knot state and the pure leash decisions of leads.
use sunrise_core::nbt::Tag;
use sunrise_sim::mobs::leash::{self, Holder, Pending};
use sunrise_sim::store::{
    base::SHARED_FLAG_GLOWING, classes_generated::EntityC, entity_store::ServerEdit,
    key::EntityKey, occupant::ServerOccupant,
};

/// A leash knot: the fence is its authoritative position; its id and position live on the store's `EntityBase`.
pub struct Knot {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: sunrise_mod_runtime::attachments::AttachmentLifetime,
    pub fence: [i32; 3],
    /// `BlockAttachedEntity.checkInterval`: ticks since the last survival check.
    pub check_interval: u32,
    /// Runtime fire ticks use NBT's signed short only when persisted.
    pub fire_ticks: i32,
    pub invulnerable: bool,
    pub no_gravity: bool,
    pub silent: bool,
    pub glowing: bool,
}
sunrise_mod_runtime::impl_attachment_lifetime!(Knot);

impl Knot {
    /// Writes the knot's `no_gravity`, `silent` and glowing flag into the base slots of the entity `key`.
    pub fn write_base_slots(&self, edit: &mut ServerEdit<'_>, key: EntityKey) {
        let Some(mut synced) = edit.synced(ServerOccupant::Entity(key)) else {
            return;
        };
        let Some(mut view) = synced.view::<EntityC>() else {
            return;
        };
        let _ = view.set(EntityC::DATA_NO_GRAVITY, self.no_gravity);
        let _ = view.set(EntityC::DATA_SILENT, self.silent);
        let glow = SHARED_FLAG_GLOWING as i8;
        let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
        let shared = if self.glowing {
            shared | glow
        } else {
            shared & !glow
        };
        let _ = view.set(EntityC::DATA_SHARED_FLAGS_ID, shared);
    }
}

/// Whether a mob's lead is held by `acting` (`getLeashHolder() == player`).
pub fn held_by_acting_player(
    leash: Option<Holder>,
    leash_player: Option<[i32; 4]>,
    acting: [i32; 4],
) -> bool {
    leash == Some(Holder::Player) && leash_player.is_none_or(|p| p == acting)
}

/// Resolves a `Pending` holder in the level the leashee arrived in; `guest_here` and `owner_uuid` name only players resident in that level, else it stays pending.
pub fn resolve_pending_leash(
    pending: Pending,
    player_uuid: [i32; 4],
    owner_uuid: Option<[i32; 4]>,
    guest_here: impl FnOnce([i32; 4]) -> bool,
    mob_by_uuid: impl FnOnce([i32; 4]) -> Option<u32>,
    boat_by_uuid: impl FnOnce([i32; 4]) -> Option<u32>,
    knot_by_uuid: impl FnOnce([i32; 4]) -> Option<[i32; 3]>,
) -> Option<(Holder, Option<[i32; 4]>)> {
    match pending {
        Pending::Knot(p) => Some((Holder::Knot(p), None)),
        Pending::Uuid(u) if guest_here(u) || owner_uuid == Some(u) => {
            Some((Holder::Player, Some(u)))
        }
        // Old integrated worlds wrote offline_uuid("Player") for every holder; only that sentinel maps to the (resident) owner, best effort.
        Pending::Uuid(u)
            if u == player_uuid
                && u == sunrise_sim::lan::playerdata::uuid_ints(
                    sunrise_protocol::crypto::offline_uuid("Player"),
                )
                && owner_uuid.is_some() =>
        {
            Some((Holder::Player, owner_uuid))
        }
        // `Leashable.restoreLeashFromSave`: `ServerLevel.getEntity(uuid)`, a leash knot included.
        Pending::Uuid(u) => mob_by_uuid(u)
            .map(|id| (Holder::Mob(id), None))
            .or_else(|| boat_by_uuid(u).map(|id| (Holder::Boat(id), None)))
            .or_else(|| knot_by_uuid(u).map(|p| (Holder::Knot(p), None))),
    }
}

/// What `restoreLeashFromSave` does with a pending holder on one tick (see `boat_leads.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingLeash {
    Tie(Holder, Option<[i32; 4]>),
    Wait,
    DropLead,
}

/// Ties a found holder; one still missing once `tickCount > 100` drops the lead.
pub fn settle_pending_leash(
    resolved: Option<(Holder, Option<[i32; 4]>)>,
    tick_count: i64,
) -> PendingLeash {
    match resolved {
        Some((holder, player)) => PendingLeash::Tie(holder, player),
        None if tick_count > 100 => PendingLeash::DropLead,
        None => PendingLeash::Wait,
    }
}

/// Write a mob's `leash` NBT entry into `tag`.
pub fn write_mob_leash_tag(
    tag: &mut Tag,
    holder: Option<Holder>,
    pending: Option<Pending>,
    leash_player: Option<[i32; 4]>,
    level_player_uuid: Option<[i32; 4]>,
    mob_uuid: impl FnOnce(u32) -> [i32; 4],
) {
    let Tag::Compound(map) = tag else { return };
    map.remove(&"leash".into());
    let uuid = match (holder, pending) {
        (Some(Holder::Player), _) => leash_player.or(level_player_uuid).or(Some([0, 0, 0, 1])),
        (Some(Holder::Mob(id) | Holder::Boat(id)), _) => Some(mob_uuid(id)),
        (_, Some(Pending::Uuid(u))) => Some(u),
        _ => None,
    };
    let value = match (holder, pending) {
        (Some(h), _) => leash::to_nbt(h, uuid),
        (None, Some(Pending::Knot(p))) => leash::to_nbt(Holder::Knot(p), None),
        (None, Some(Pending::Uuid(u))) => leash::to_nbt(Holder::Player, Some(u)),
        _ => None,
    };
    if let Some(v) = value {
        map.insert("leash".into(), v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VISITOR: [i32; 4] = [7, 0, 0, 1];
    const OWNER: [i32; 4] = [9, 0, 0, 2];

    fn arrive(
        pending: Pending,
        level_player: [i32; 4],
        owner_here: bool,
        guest_here: bool,
        tick_count: i64,
    ) -> PendingLeash {
        let resolved = resolve_pending_leash(
            pending,
            level_player,
            owner_here.then_some(OWNER),
            |u| guest_here && u == VISITOR,
            |_| None,
            |_| None,
            |_| None,
        );
        settle_pending_leash(resolved, tick_count)
    }

    #[test]
    fn a_guest_in_another_dimension_leaves_the_lead_pending_until_it_drops() {
        let pending = Pending::Uuid(VISITOR);
        assert_eq!(arrive(pending, VISITOR, true, false, 0), PendingLeash::Wait);
        assert_eq!(
            arrive(pending, VISITOR, true, false, 100),
            PendingLeash::Wait
        );
        assert_eq!(
            arrive(pending, VISITOR, true, false, 101),
            PendingLeash::DropLead
        );
    }

    #[test]
    fn a_guest_resident_in_the_level_is_tied_at_once() {
        assert_eq!(
            arrive(Pending::Uuid(VISITOR), OWNER, false, true, 0),
            PendingLeash::Tie(Holder::Player, Some(VISITOR))
        );
    }

    #[test]
    fn an_owner_in_another_dimension_is_not_recovered_from_the_legacy_sentinel() {
        let sentinel = sunrise_sim::lan::playerdata::uuid_ints(
            sunrise_protocol::crypto::offline_uuid("Player"),
        );
        let pending = Pending::Uuid(sentinel);
        assert_eq!(
            arrive(pending, sentinel, false, false, 100),
            PendingLeash::Wait
        );
        assert_eq!(
            arrive(pending, sentinel, false, false, 101),
            PendingLeash::DropLead
        );
        assert_eq!(
            arrive(pending, sentinel, true, false, 0),
            PendingLeash::Tie(Holder::Player, Some(OWNER))
        );
    }

    #[test]
    fn an_owner_in_another_dimension_is_not_tied_by_their_own_uuid() {
        assert_eq!(
            arrive(Pending::Uuid(OWNER), VISITOR, false, false, 0),
            PendingLeash::Wait
        );
        assert_eq!(
            arrive(Pending::Uuid(OWNER), VISITOR, true, false, 0),
            PendingLeash::Tie(Holder::Player, Some(OWNER))
        );
    }
}
