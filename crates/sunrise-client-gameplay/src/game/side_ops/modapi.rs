#[cfg(feature = "client")]
#[allow(unused_variables)]
impl SideOps for crate::game::client_side::ClientState {
    type Game<'g> = crate::game::ClientGame<'g>;

    fn side_attachment_map<'__side_g>(
        lp: &mut crate::game::ClientTurn,
        game: &'__side_g mut Self::Game<'_>,
        holder: mod_api::Holder,
        access: AttachmentAccess,
    ) -> std::result::Result<&'__side_g mut mod_api::Attachments, mod_api::AttachmentError> {
        game.client_attachment_map(lp, holder, access)
    }
    fn side_attachment_codec_context(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
    ) -> sunrise_mod_runtime::attachments::SharedCodecContext {
        use std::sync::Arc;
        use sunrise_gameplay_common::game::native_registry_entries::{
            CodecNetworkRegistries, CodecRegistrySnapshot, codec_context_from_snapshot,
        };
        let Some(remote) = game.client.remote.as_ref() else {
            return sunrise_mod_runtime::attachments::SharedCodecContext::empty();
        };
        codec_context_from_snapshot(Arc::new(CodecRegistrySnapshot {
            is_client: true,
            block_registry: game.common.pack.assets.registry,
            block_registries: Arc::clone(&game.common.pack.block_registries),
            datapacks: remote.datapacks.received().cloned(),
            rules: game.common.ui.rules.registry().clone(),
            live_features: None,
            generator: None,
            network: CodecNetworkRegistries::Remote {
                builtin: Arc::clone(&remote.builtin),
                dynamic: Arc::clone(&remote.registries),
            },
        }))
    }
    fn side_entity_residence(
        lp: &crate::game::ClientTurn,
        game: &Self::Game<'_>,
        holder: mod_api::EntityRef,
    ) -> Residence {
        game.client_entity_residence(lp, holder)
    }
}
use mod_api::AttachmentAccess;
use sunrise_gameplay_common::game::side_ops::modapi::SideOps;
use sunrise_gameplay_common::game::transactions::decision::Residence;
