//! The `handle_entity_event` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The client's `Entity.handleEntityEvent(id)` of a content mod's thrown projectile: the
    /// server broadcast entity event `id` (`entity_broadcast_event`, or the game's own 3 where the
    /// projectile broke) for one this client holds. Only parts attached to that thrown type are
    /// asked, in dependency order; other entity types hear nothing. `event.id` is the event byte.
    /// `event.stack` is the item it is drawn as (`ThrowableItemProjectile.getItem`), `None` when
    /// empty. `event.random` is the level's random (`ClientLevel.random`), lent as
    /// `animate_tick`'s. `event.subject` is an
    /// [`EntityClientScope`](mod_api::EntityClientScope): `with_view` lends the live
    /// [`EntityClientView`](mod_api::EntityClientView) (its position), and `host()` borrows
    /// `&mut dyn ClientHost` sequentially: take item crumbs from `item_particle_options` and
    /// spawn each with `add_particle`. An event no part takes runs the game's own handling,
    /// for 3 the eight crumbs of the thrown type's item. Client-side.
    #[hook(
        target = "sunrise_client_gameplay::game::native_hooks::handle_entity_event::native_handle_entity_event",
        receiver = "associated",
        dispatch = "api_carrier",
        side = "client",
        contract = "cancel",
        out = "handled",
        scope = "entity",
        key = "subject",
        neoforge = "none (vanilla Entity.handleEntityEvent, overridden on the mod's own entity class)"
    )]
    fn handle_entity_event(
        subject: mod_api::EntityClientScope<'_>,
        id: u8,
        stack: Option<&ItemStack>,
        random: &mut dyn RandomSource,
        handled: &mut bool,
    );
}
