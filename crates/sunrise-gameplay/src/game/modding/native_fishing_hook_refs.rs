//! Fishing-hook handles for native server mods. A cast hook lives with the
//! player who cast it, not in a level list, so a handle finds it through them.
use super::commands::Target;
use mod_api::{EntityRef, FishingHookRef};

impl crate::game::ServerGame<'_> {
    /// Narrows an entity to a cast fishing hook. None for another kind, a
    /// stale handle, a client, or a hook taken out for its tick.
    pub fn fishing_hook(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<FishingHookRef> {
        matches!(self.native_entity_target(lp, entity)?, Target::Hook(_))
            .then(|| FishingHookRef::new(entity))
    }

    /// `FishingHook.getPlayerOwner`: the player who cast it. None for a stale
    /// handle.
    pub(in crate::game) fn fishing_hook_player_owner(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        hook: FishingHookRef,
    ) -> Option<EntityRef> {
        self.fishing_hook(lp, hook.entity())?;
        let (_, _, owner) = self.fishing_hook_by_id(lp, hook.entity().id().get())?;
        let owner = self.target_by_uuid(lp, owner)?;
        let id = match owner {
            // The one whose turn it is: their handle is the acting entity.
            Target::Player => self.server.players.actor_entity()?,
            guest => sunrise_gameplay_common::game::entity_ids::entity_id_bits(
                self.network_entity_id(lp, guest)?,
            ),
        };
        self.entity(lp, id)
    }

    /// `FishingHook.getHookedIn`: what it holds. None when it holds nothing,
    /// what it holds is gone, or for a stale handle.
    pub(in crate::game) fn fishing_hook_hooked_in(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        hook: FishingHookRef,
    ) -> Option<EntityRef> {
        self.fishing_hook(lp, hook.entity())?;
        let (_, found, _) = self.fishing_hook_by_id(lp, hook.entity().id().get())?;
        self.entity(lp, found.hooked_in()?)
    }

    /// `FishingHook.isOpenWaterFishing`, which the `fishing` loot's
    /// `in_open_water` predicate reads. None for a stale handle.
    pub(in crate::game) fn fishing_hook_open_water(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        hook: FishingHookRef,
    ) -> Option<bool> {
        self.fishing_hook(lp, hook.entity())?;
        let (_, found, _) = self.fishing_hook_by_id(lp, hook.entity().id().get())?;
        Some(found.open_water())
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
