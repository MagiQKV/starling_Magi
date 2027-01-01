use mod_api::__private::game::*;
use mod_api::*;

#[cfg(feature = "client")]
impl Host for crate::game::client_side::ClientAt<'_, '_> {
    fn backend(&self) -> Option<BackendRef<'_>> {
        Some(BackendRef::of(self))
    }
}
impl Host for crate::game::client_side::ClientAtRef<'_, '_> {
    fn backend(&self) -> Option<BackendRef<'_>> {
        Some(BackendRef::of(self))
    }
    fn is_client_side(&self) -> bool {
        // This game is the client's: it renders and never simulates a world.
        true
    }
}

#[cfg(feature = "client")]
impl ClientHost for crate::game::client_side::ClientAt<'_, '_> {
    fn client_backend_mut(&mut self) -> Option<ClientBackendMutRef<'_>> {
        Some(ClientBackendMutRef::of(self))
    }
}
#[cfg(feature = "client")]
impl ClientHost for crate::game::client_side::ClientAtRef<'_, '_> {}
#[cfg(feature = "client")]
impl Backend for crate::game::client_side::ClientAt<'_, '_> {}
impl Backend for crate::game::client_side::ClientAtRef<'_, '_> {}
#[cfg(feature = "client")]
impl ClientBackendMut for crate::game::client_side::ClientAt<'_, '_> {}
#[cfg(feature = "client")]
sunrise_gameplay_common::game::native_tags::impl_tags!(
    crate::game::client_side::ClientAt<'_, '_>,
    view,
    sunrise_gameplay_common::game::tables::WorldTablesExt::native_tag_items(&*view.g),
    sunrise_gameplay_common::game::tables::WorldTablesExt::loaded_biome_keys(&*view.g),
    sunrise_gameplay_common::game::side_ops::modapi_modding::ModapiModdingSideGameExt::side_custom_tag_source(&*view.g),
    |registry, tag| view.g.client_registry_tag(registry, tag),
    |registry| view.g.client_registry_tag_names(registry)
);

#[cfg(feature = "client")]
sunrise_gameplay_common::game::native_tags::impl_tags!(
    crate::game::client_side::ClientAtRef<'_, '_>,
    view,
    sunrise_gameplay_common::game::tables::WorldTablesExt::native_tag_items(view.g),
    sunrise_gameplay_common::game::tables::WorldTablesExt::loaded_biome_keys(view.g),
    sunrise_gameplay_common::game::side_ops::modapi_modding::ModapiModdingSideGameExt::side_custom_tag_source(view.g),
    |registry, tag| view.g.client_registry_tag(registry, tag),
    |registry| view.g.client_registry_tag_names(registry)
);

include!(concat!(env!("OUT_DIR"), "/game_host_generated.rs"));

pub(crate) mod services;

pub(in crate::game) mod phase_contexts;

pub mod draw;
