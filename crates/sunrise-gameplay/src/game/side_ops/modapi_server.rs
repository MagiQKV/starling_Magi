//! Server-side implementations of `side_ops::modapi`.
use crate::game::ServerGame;
use mod_api::AttachmentAccess;
use sunrise_gameplay_common::game::transactions::decision::Residence;

impl ServerGame<'_> {
    pub(in crate::game) fn server_attachment_map<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        holder: mod_api::Holder,
        access: AttachmentAccess,
    ) -> Result<&'a mut mod_api::Attachments, mod_api::AttachmentError> {
        self.attachment_map_quiet(lp, holder, access)
    }

    pub(in crate::game) fn server_entity_residence(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        holder: mod_api::EntityRef,
    ) -> Residence {
        use mod_api::EntityResidency;
        match self.server_entity_residency(lp, holder) {
            EntityResidency::InPlace | EntityResidency::OtherLevel => Residence::Found,
            EntityResidency::Busy => Residence::Taken,
            _ => Residence::Missing,
        }
    }
}
