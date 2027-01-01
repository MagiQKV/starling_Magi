use super::super::{Result, replicas::PendingLocalAttributes};
use super::respawn_attributes_state::RespawnAttributes;
use sunrise_protocol::packets::play::AttributeSnapshot;
use sunrise_sim::{lan::attributes::apply, motion::PlayerMotion};

impl crate::game::ClientGame<'_> {
    /// `ClientPacketListener.handleUpdateAttributes` of the player's own entity.
    pub(in crate::game::client_side) fn apply_own_attributes(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        values: Vec<AttributeSnapshot>,
    ) {
        if let Some(player) = lp.common.pl.player.as_mut() {
            apply(&mut player.attributes, &values);
            return;
        }
        let local = self.client.replicas.local_id();
        if let Some((bound, pending)) = self.client.replicas.pending_local_attributes_mut()
            && Some(bound) == local
        {
            pending.early.push(values);
        }
    }
    /// The old player goes (`handleRespawn`, `handleLogin`): a respawn keeps its attributes, a login none.
    pub fn drop_remote_player(&mut self, lp: &mut crate::game::ClientTurn) {
        let keep_modifiers = self.client.respawn_attributes.keep_modifiers.take();
        let replicas = &mut self.client.replicas;
        if let Some(local) = replicas.local_id() {
            match (keep_modifiers, lp.common.pl.player.as_ref()) {
                (Some(keep_modifiers), Some(old)) => replicas.set_pending_local_attributes(
                    local,
                    PendingLocalAttributes {
                        keep_modifiers,
                        modifiers_lost: !keep_modifiers,
                        instances: old
                            .attributes
                            .instances()
                            .map(|(_, key, instance)| (key.name().to_owned(), instance.clone()))
                            .collect(),
                        early: Vec::new(),
                    },
                ),
                // A second respawn before the position: it trims the carry the first one left.
                (Some(keep_modifiers), None) => {
                    if replicas
                        .pending_local_attributes()
                        .is_some_and(|(bound, _)| bound != local)
                    {
                        replicas.clear_pending_local_attributes();
                    }
                    if let Some((_, carried)) = replicas.pending_local_attributes_mut() {
                        carried.modifiers_lost |= !keep_modifiers;
                        carried.keep_modifiers = keep_modifiers && !carried.modifiers_lost;
                        if !keep_modifiers {
                            for snapshot in carried.early.iter_mut().flatten() {
                                snapshot.modifiers.clear();
                            }
                        }
                    }
                }
                (None, _) => {
                    replicas.set_pending_local_attributes(local, PendingLocalAttributes::default());
                }
            }
        }
        lp.common.pl.equipment = Default::default();
        self.remove_local_player_body(lp);
    }
    /// The new player of a respawn takes the old one's attributes, then what the server sent.
    pub(in crate::game::client_side) fn take_carried_attributes(
        &mut self,
        player: &mut PlayerMotion,
    ) -> Result<()> {
        let replicas = &mut self.client.replicas;
        let Some(carried) = replicas
            .local_id()
            .and_then(|local| replicas.take_pending_local_attributes(local))
        else {
            return Ok(());
        };
        for (name, old) in &carried.instances {
            let Some(key) = player.attributes.key(name) else {
                continue;
            };
            let Some(handle) = player
                .attributes
                .get_instance(Some(key))
                .map_err(|e| format!("movement attribute: {e:?}"))?
            else {
                continue;
            };
            player
                .attributes
                .edit(&handle, |value, observer| {
                    if carried.keep_modifiers {
                        // `AttributeInstance.replaceFrom`: the base and every modifier.
                        value.replace_from(old, observer)
                    } else {
                        value.set_base_value(old.base_value(), observer)
                    }
                })
                .map_err(|e| format!("movement attribute: {e:?}"))?;
        }
        for values in &carried.early {
            apply(&mut player.attributes, values);
        }
        Ok(())
    }
}

impl RespawnAttributes {
    /// `KEEP_ATTRIBUTE_MODIFIERS` of the respawn packet being handled.
    pub(in crate::game) fn respawn(&mut self, keep_modifiers: bool) {
        self.keep_modifiers = Some(keep_modifiers);
    }
}
