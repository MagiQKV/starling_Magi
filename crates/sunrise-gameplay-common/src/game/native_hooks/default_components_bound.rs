use super::*;

#[inline(always)]
pub(in crate::game) fn native_default_components_bound(
    context: &dyn mod_api::ReloadContext,
    cause: mod_api::TagsUpdateCause,
) {
    crate::game::native_hooks::fire::fire_default_components_bound(context, cause);
}

pub trait GameHooks<'__sg>: crate::game::SideGame<'__sg> {
    /// Items' default components are bound on this side (NeoForge's
    /// `DefaultDataComponentsBoundEvent`), right before `native_tags_updated`.
    fn native_default_components_bound(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        cause: mod_api::TagsUpdateCause,
    ) {
        native_default_components_bound(
            crate::game::SideAtRef::as_reload_context(&self.at_ref(lp)),
            cause,
        );
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> GameHooks<'__sg> for G {}
