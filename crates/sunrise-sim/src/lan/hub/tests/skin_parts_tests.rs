use super::*;
use crate::lan::entity::{TrackFixture, TrackPhase};
use sunrise_protocol::{
    entity_data::{Value, serializer},
    packets::configuration::ClientInformation,
};

/// The `Avatar.DATA_PLAYER_MODE_CUSTOMISATION` skin layers sent to `entity`.
fn skin_layers(
    rx: &std::sync::mpsc::Receiver<crate::lan::Out>,
    entity: i32,
) -> Vec<(u8, i32, Value)> {
    queued_play_packets(rx)
        .filter_map(|packet| match packet {
            C::SetEntityData(data) if data.id == entity => Some(data.values),
            _ => None,
        })
        .flatten()
        .filter(|(index, _, _)| *index == 16)
        .collect()
}

/// Clients never track themselves, so the server sends the player its own skin layers.
#[test]
fn the_player_receives_its_own_skin_layers_and_changes() {
    let (mut hub, rx, mut slab) = hub_with_a_guest();
    let level = overworld(&hub);
    let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    let mut ctx = TickCtx {
        level,
        game_time: 0,
        sea_level: 63,
        world: &mut world,
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: None,
        border: &border,
        streaming: None,
        ticking: None,
    };
    let id = hub.guests[0].entity_id;
    // ClientInformation from configuration: every part shown.
    assert_eq!(hub.guests[0].info.model_customisation, 0x7F);

    hub.sync_player_state(0, &mut slab);
    assert_eq!(
        skin_layers(&rx, id),
        [(16, serializer::BYTE, Value::Byte(0x7F))],
        "the player is told about its own skin layers"
    );

    // Unchanged layers are not sent again.
    hub.sync_player_state(0, &mut slab);
    assert_eq!(skin_layers(&rx, id), []);

    // Play-phase ClientInformation updates skin layers, including clearing back to 0.
    for bits in [1u8, 0u8] {
        hub.guests.update(0, |g| {
            let info = ClientInformation {
                model_customisation: bits,
                ..g.info.clone()
            };
            g.inbox
                .push_back(InboxItem::Packet(S::ClientInformation(info), None));
        });
        hub.process_inbox(
            0,
            &mut ctx,
            &mut Vec::new(),
            false,
            &mut false,
            &mut None,
            &mut slab,
        );
        hub.sync_player_state(0, &mut slab);
        assert_eq!(
            skin_layers(&rx, id),
            [(16, serializer::BYTE, Value::Byte(bits as i8))]
        );
    }
}

/// Turning every outer skin layer off must send 0 back to other viewers.
#[test]
fn turning_off_all_skin_layers_resets_them_for_other_players() {
    let (mut hub, viewer, mut slab) = hub_with_a_guest();
    let (mut second, _sender_rx, mut second_slab) = hub_with_a_guest();
    let mut sender = second.guests.remove(0, &mut second_slab);
    let level = overworld(&hub);
    sender.player = slab.alloc_at([0.5, 64.0, 0.5]);
    {
        let mut parts = slab.body_parts(sender.player).unwrap();
        parts.body.install(|_| {
            Box::new(crate::motion::PlayerMotion::for_test_at(
                sunrise_core::geometry::Vec3::new(0.5, 64.0, 0.5),
            ))
        });
        parts.body.settle(crate::lan::HealthApply::Always);
        if let Some(entity) = parts.body.entity_mut() {
            entity.init_client_info(sender.info.main_hand, sender.info.model_customisation);
        }
    }
    sender.conn = 2;
    sender.uuid = 2;
    sender.entity_id = 2;
    hub.guests.push(sender, &mut slab);
    hub.guests.update_all(|g| {
        g.sent_chunks.insert((0, 0));
    });
    hub.entity_types.insert("minecraft:player".into(), 0);
    let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
    let mut next_entity = 3;
    let mut ctx = TickCtx {
        level,
        game_time: 0,
        sea_level: 63,
        world: &mut world,
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: None,
        border: &crate::worldborder::WorldBorder::default(),
        streaming: None,
        ticking: None,
    };
    let mut fx = TrackFixture::new();

    hub.track_level_entities(
        ctx.level,
        TrackPhase::Scheduled,
        &fx.keys(),
        &mut fx,
        None,
        &mut slab,
    );
    assert_eq!(
        skin_layers(&viewer, 2),
        [(16, serializer::BYTE, Value::Byte(0x7F))]
    );

    // The other player turns every outer layer off.
    hub.guests.update(1, |g| {
        let info = ClientInformation {
            model_customisation: 0,
            ..g.info.clone()
        };
        g.inbox
            .push_back(InboxItem::Packet(S::ClientInformation(info), None));
    });
    hub.process_inbox(
        1,
        &mut ctx,
        &mut Vec::new(),
        false,
        &mut false,
        &mut None,
        &mut slab,
    );
    hub.track_level_entities(
        ctx.level,
        TrackPhase::Scheduled,
        &fx.keys(),
        &mut fx,
        None,
        &mut slab,
    );
    assert_eq!(
        skin_layers(&viewer, 2),
        [(16, serializer::BYTE, Value::Byte(0))],
        "the default goes out when every layer turns off"
    );
}

/// Respawn creates a fresh `LocalPlayer` at default metadata, so skin layers must be resent.
#[test]
fn respawn_resends_own_skin_layers() {
    let (mut hub, rx, mut slab) = hub_with_a_guest();
    let level = overworld(&hub);
    let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    let ctx = TickCtx {
        level,
        game_time: 0,
        sea_level: 63,
        world: &mut world,
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: "minecraft:overworld",
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: None,
        border: &border,
        streaming: None,
        ticking: None,
    };
    let id = hub.guests[0].entity_id;

    hub.sync_player_state(0, &mut slab);
    assert_eq!(
        skin_layers(&rx, id),
        [(16, serializer::BYTE, Value::Byte(0x7F))]
    );

    hub.remove_player_for_respawn(0, &mut slab);
    hub.begin_respawn(0, [0.5, 64.0, 0.5], Some([0.0; 2]), false, &ctx, &mut slab);
    hub.sync_player_state(0, &mut slab);
    assert_eq!(
        skin_layers(&rx, id),
        [(16, serializer::BYTE, Value::Byte(0x7F))],
        "the replacement player starts at the default and is told again"
    );
}

#[test]
fn omitted_configuration_client_info_defaults_skin_layers_to_zero() {
    let (mut hub, rx, mut slab) = hub_with_a_guest();
    let id = hub.guests[0].entity_id;
    hub.guests.update(0, |g| g.info.model_customisation = 0);
    hub.sync_player_state(0, &mut slab);
    assert_eq!(skin_layers(&rx, id), []);
}
