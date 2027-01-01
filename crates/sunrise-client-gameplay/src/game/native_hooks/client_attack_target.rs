use mod_api::EntityRef;

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    pub(in crate::game) fn native_client_attack_target(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        targets: &mut Vec<EntityRef>,
        canceled: &mut bool,
    ) {
        self.fire_client_attack_target(lp, targets, canceled);
    }
}
