#[allow(unused_variables)]
impl SideOps for crate::game::server_side::ServerState {
    type Game<'g> = crate::game::ServerGame<'g>;

    fn side_attachment_map<'__side_g>(
        lp: &'__side_g mut crate::game::server_side::ServerTurn,
        game: &'__side_g mut Self::Game<'_>,
        holder: mod_api::Holder,
        access: AttachmentAccess,
    ) -> std::result::Result<&'__side_g mut mod_api::Attachments, mod_api::AttachmentError> {
        game.server_attachment_map(lp, holder, access)
    }
    fn side_attachment_codec_context(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
    ) -> sunrise_mod_runtime::attachments::SharedCodecContext {
        game.server_attachment_codec_context(lp)
    }
    fn side_entity_residence(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        holder: mod_api::EntityRef,
    ) -> Residence {
        game.server_entity_residence(lp, holder)
    }
}
use mod_api::AttachmentAccess;
use sunrise_gameplay_common::game::side_ops::modapi::SideOps;
use sunrise_gameplay_common::game::transactions::decision::Residence;
