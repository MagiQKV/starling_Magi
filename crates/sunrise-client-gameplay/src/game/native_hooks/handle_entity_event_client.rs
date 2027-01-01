use super::client_pick::ClientPickEntityAccess;
use sunrise_gameplay_common::game::api_values::TryIntoApi;

impl crate::game::ClientGame<'_> {
    /// Asks a mod thrown projectile's parts about entity event `id`; true when one took it.
    pub(in crate::game) fn ask_handle_entity_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: sunrise_sim::store::key::EntityKey,
        id: u8,
    ) -> bool {
        if !mod_api::__private::has_part_hook(mod_api::HookId::HandleEntityEvent) {
            return false;
        }
        let Some(subject) = self.client_entity_ref(key) else {
            return false;
        };
        let stack: Option<mod_api::ItemStack> = lp
            .common
            .lv
            .bodies
            .projectiles
            .get(key)
            .and_then(|pr| pr.drawn_item())
            .and_then(|stack| stack.try_into_api().ok());
        let mut handled = false;
        self.lend_client_level_random(|g, random| {
            let mut access = ClientPickEntityAccess {
                at: crate::game::client_side::ClientAt { g, lp },
                subject,
            };
            native_handle_entity_event(mod_api::__private::HandleEntityEventCall {
                subject: mod_api::EntityClientScope::new(&mut access),
                id,
                stack: stack.as_ref(),
                random,
                handled: &mut handled,
            });
        });
        handled
    }
}

pub(in crate::game) fn native_handle_entity_event(
    call: mod_api::__private::HandleEntityEventCall<'_>,
) {
    crate::game::native_hooks::fire::fire_handle_entity_event(call);
}
