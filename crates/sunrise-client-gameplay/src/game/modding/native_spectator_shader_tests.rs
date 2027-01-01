//! `register_entity_spectator_shaders` (#889) end to end: a mod maps an entity type to a post
//! chain at start, spectating one puts it on the screen, and the third-person view or the entity
//! leaving takes it off; vanilla's mobs keep their own chains.
use super::execution_role::ExecutionRole;
use super::native_entity_refs::tests::with_client_game;
use crate::game::client_side::native_client_session::tests::logged_client;
use mod_api::{
    EntitySpectatorShader, Hooks, ModEntry, RegisterEntitySpectatorShadersEvent,
    RegistrationContext,
};

struct Vision;

#[mod_api::__subscriptions]
impl Hooks for Vision {
    fn register_entity_spectator_shaders(
        &self,
        _: &RegistrationContext,
        event: &mut RegisterEntitySpectatorShadersEvent<'_>,
    ) {
        event.register(EntitySpectatorShader {
            entity: "minecraft:cow".into(),
            shader: "example:cow_vision".into(),
        });
        // Vanilla's creeper registered first: this one is skipped.
        event.register(EntitySpectatorShader {
            entity: "minecraft:creeper".into(),
            shader: "example:pink".into(),
        });
    }
}

/// A remote client in the overworld, with entity `id` of type `kind` added.
fn add_entity(
    game: &mut crate::game::ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    id: i32,
    kind: &str,
) {
    use sunrise_protocol::packets::play::{self, Clientbound as C};
    let kind = game
        .client
        .remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:entity_type")
        .unwrap()
        .id(kind)
        .unwrap();
    game.handle_packet(
        lp,
        C::AddEntity(play::AddEntity {
            id,
            uuid: id as u128,
            kind,
            position: [10.0, 64.0, 12.0],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }),
    )
    .unwrap();
}

#[test]
#[ignore = "daily"]
fn a_mods_entity_type_puts_its_chain_on_while_spectated() {
    use sunrise_core::geometry::Vec3;
    use sunrise_protocol::packets::play::{self, Clientbound as C};
    use sunrise_sim::motion::PlayerMotion;

    let mods: mod_api::Mods = vec![ModEntry::new("vision", Box::new(Vision))].into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::client_side::mods_client::register_entity_spectator_shaders(
            ExecutionRole::Client,
        );
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));

                add_entity(game, lp, 31, "minecraft:cow");
                game.remote_set_camera(lp, 31);
                assert_eq!(
                    game.client.spectated_post_effect,
                    Some("example:cow_vision")
                );
                // The third-person view clears it; back in first person it applies again.
                game.check_entity_post_effect(lp, false);
                assert_eq!(game.client.spectated_post_effect, None);
                game.check_entity_post_effect(lp, true);
                assert_eq!(
                    game.client.spectated_post_effect,
                    Some("example:cow_vision")
                );
                // Removing the entity retains the detached camera's chain until SetCamera replaces it.
                game.handle_packet(
                    lp,
                    C::RemoveEntities(play::RemoveEntities { ids: vec![31] }),
                )
                .unwrap();
                assert_eq!(
                    game.client.spectated_post_effect,
                    Some("example:cow_vision")
                );
                let own = game.own_entity_id(lp);
                game.remote_set_camera(lp, own);
                assert_eq!(game.client.spectated_post_effect, None);

                // A vanilla mob keeps its own chain: the mod's registration for it was skipped.
                add_entity(game, lp, 32, "minecraft:creeper");
                game.remote_set_camera(lp, 32);
                assert_eq!(game.client.spectated_post_effect, Some("minecraft:creeper"));
            });
        });
    });
}

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
