use super::*;

/// Collect client mods that provide UI for saved extended renderer controls once at client
/// startup, before worker pool and renderer creation.
pub fn native_register_render_controls(
    context: &mod_api::RegistrationContext,
    providers: &mut Vec<Answered<()>>,
) {
    crate::game::native_hooks::fire::fire_register_render_controls(context, providers);
}
