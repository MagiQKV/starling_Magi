use crate::game::client_side::native_render_state_modifiers::ModifierRegistration;

/// Collects entity render-state modifiers once at client startup (NeoForge's
/// `RegisterRenderStateModifiersEvent`).
pub(in crate::game) fn native_register_render_state_modifiers(
    context: &mod_api::RegistrationContext,
    modifiers: &mut ModifierRegistration,
) {
    crate::game::native_hooks::fire::fire_register_render_state_modifiers(context, |listen| {
        modifiers.register_listener(listen)
    });
}
