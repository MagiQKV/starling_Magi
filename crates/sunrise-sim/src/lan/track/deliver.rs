use super::lifecycle::{ConnIncarnation, DataEntry, TrackOutput, ViewerCaps, project_data_entries};
use smallvec::SmallVec;
use sunrise_protocol::packets::play::{
    self, Clientbound, RemoveEntities, SetEntityData, SetEntityLink, SetEquipment, SetPassengers,
    UpdateAttributes,
};

// Encodes one committed tracker output in vanilla packet order for a single viewer capability class.
pub fn encode_output_for_caps(output: &TrackOutput, caps: ViewerCaps) -> SmallVec<[Vec<u8>; 8]> {
    let mut packets = SmallVec::new();
    match output {
        TrackOutput::Pair { id, inputs, .. } => {
            packets.push(Clientbound::AddEntity(inputs.add.clone()).encode());
            let values = inputs.data.project(caps);
            if !values.is_empty() {
                packets.push(
                    Clientbound::SetEntityData(SetEntityData {
                        id: *id as i32,
                        values,
                    })
                    .encode(),
                );
            }
            if !inputs.attributes.is_empty() {
                packets.push(
                    Clientbound::UpdateAttributes(UpdateAttributes {
                        id: *id as i32,
                        values: inputs.attributes.clone(),
                    })
                    .encode(),
                );
            }
            if !inputs.equipment.is_empty() {
                packets.push(
                    Clientbound::SetEquipment(SetEquipment {
                        id: *id as i32,
                        slots: inputs.equipment.to_vec(),
                    })
                    .encode(),
                );
            }
            if !inputs.passengers.is_empty() {
                packets.push(
                    Clientbound::SetPassengers(SetPassengers {
                        vehicle: *id as i32,
                        passengers: inputs.passengers.to_vec(),
                    })
                    .encode(),
                );
            }
            if let Some((vehicle, passengers)) = &inputs.vehicle {
                packets.push(
                    Clientbound::SetPassengers(SetPassengers {
                        vehicle: *vehicle,
                        passengers: passengers.to_vec(),
                    })
                    .encode(),
                );
            }
            if let Some(holder) = inputs.leash_holder {
                packets.push(
                    Clientbound::SetEntityLink(SetEntityLink {
                        source: *id as i32,
                        dest: holder,
                    })
                    .encode(),
                );
            }
        }
        TrackOutput::Unpair { id, .. } => {
            packets.push(
                Clientbound::RemoveEntities(RemoveEntities {
                    ids: vec![*id as i32],
                })
                .encode(),
            );
        }
        TrackOutput::DirtyData { id, entries, .. } => {
            let values = project_data_entries(entries, caps);
            if !values.is_empty() {
                packets.push(
                    Clientbound::SetEntityData(SetEntityData {
                        id: *id as i32,
                        values,
                    })
                    .encode(),
                );
            }
        }
        TrackOutput::DirtyAttributes { id, attributes, .. } => {
            if !attributes.is_empty() {
                packets.push(
                    Clientbound::UpdateAttributes(UpdateAttributes {
                        id: *id as i32,
                        values: attributes.clone(),
                    })
                    .encode(),
                );
            }
        }
        TrackOutput::Equipment { id, slots, .. } => {
            if !slots.is_empty() {
                packets.push(
                    Clientbound::SetEquipment(SetEquipment {
                        id: *id as i32,
                        slots: slots.to_vec(),
                    })
                    .encode(),
                );
            }
        }
        TrackOutput::Passengers {
            vehicle,
            passengers,
            ..
        } => {
            packets.push(
                Clientbound::SetPassengers(SetPassengers {
                    vehicle: *vehicle as i32,
                    passengers: passengers.to_vec(),
                })
                .encode(),
            );
        }
        TrackOutput::Link { source, dest, .. } => {
            packets.push(
                Clientbound::SetEntityLink(SetEntityLink {
                    source: *source as i32,
                    dest: *dest,
                })
                .encode(),
            );
        }
        TrackOutput::Broadcast { packet, .. } => match packet {
            Clientbound::SetEntityData(data) if !caps.sunrise_mod_particles => {
                let entries: Vec<DataEntry> = data
                    .values
                    .iter()
                    .map(|(index, serializer, value)| DataEntry {
                        index: *index,
                        serializer: *serializer,
                        value: value.clone(),
                    })
                    .collect();
                let values = project_data_entries(&entries, caps);
                if !values.is_empty() {
                    packets.push(
                        Clientbound::SetEntityData(play::SetEntityData {
                            id: data.id,
                            values,
                        })
                        .encode(),
                    );
                }
            }
            _ => packets.push(packet.encode()),
        },
    }
    packets
}

// Encodes once per capability class present in the audience and delivers to exact connection incarnations.
pub fn deliver_output(output: &TrackOutput, mut send_to: impl FnMut(ConnIncarnation, &[Vec<u8>])) {
    let audience = output.audience();
    if audience.is_empty() {
        return;
    }
    if !output.needs_capability_split() || !audience.has_mixed_caps() {
        let caps = audience
            .iter()
            .next()
            .map_or(ViewerCaps::VANILLA, |&(_, caps)| caps);
        let encoded = encode_output_for_caps(output, caps);
        if encoded.is_empty() {
            return;
        }
        for &(conn, _) in audience.iter() {
            send_to(conn, &encoded);
        }
        return;
    }
    let sunrise = encode_output_for_caps(output, ViewerCaps::SUNRISE);
    let vanilla = encode_output_for_caps(output, ViewerCaps::VANILLA);
    for &(conn, caps) in audience.iter() {
        let encoded = if caps.sunrise_mod_particles {
            &sunrise
        } else {
            &vanilla
        };
        if !encoded.is_empty() {
            send_to(conn, encoded);
        }
    }
}
