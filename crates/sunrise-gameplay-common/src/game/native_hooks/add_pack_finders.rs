use super::*;

#[doc(hidden)]
#[macro_export]
macro_rules! impl_pack_discovery_context {
    ($game:ty) => {
        impl mod_api::PackDiscoveryContext for $game {
            fn live_host(&mut self) -> Option<mod_api::HostSide<'_>> {
                Some($crate::game::SideAt::host_side(&mut self.at(lp)))
            }

            fn client_text(&self) -> Option<&dyn mod_api::prelude::ClientTextClientHost> {
                $crate::game::SideAtRef::as_client_text_host(&self.at_ref(lp))
            }
        }
    };
}

pub use crate::impl_pack_discovery_context;

#[inline(always)]
pub(in crate::game) fn native_add_pack_finders(
    context: &mut dyn mod_api::PackDiscoveryContext,
    register: impl FnMut(&mut dyn FnMut(&mut dyn mod_api::PackFinders) -> bool),
    enabled: impl FnMut(&str) -> bool,
) {
    crate::game::native_hooks::fire::fire_add_pack_finders(context, register, enabled);
}

pub trait GameHooks<'__sg>: crate::game::SideGame<'__sg> {
    /// Register sources when a resource or data pack repository is discovered.
    fn native_add_pack_finders(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        packs: &mut crate::game::pack_discovery::Registry,
    ) {
        let mods = self.mods.clone();
        native_add_pack_finders(
            crate::game::SideAt::as_pack_discovery_context_mut(&mut self.at(lp)),
            |listen| packs.register_listener(listen),
            |id| mods.code_owner_enabled(id),
        );
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> GameHooks<'__sg> for G {}
