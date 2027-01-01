use super::*;
use crate::lan::entity::{TrackFixture, TrackPhase};
use sunrise_protocol::{
    entity_data::{Value, serializer},
    packets::configuration::ClientInformation,
};

#[test]
fn players_receive_another_players_initial_main_hand_and_changes() {
    let (mut hub, viewer, mut slab) = hub_with_a_guest();
    let (mut second, _sender_rx, mut second_slab) = hub_with_a_guest();
    let mut sender = second.guests.remove(0, &mut second_slab);
    let level = overworld(&hub);
    sender.player = slab.alloc_at([0.5, 64.0, 0.5]);
    sender.conn = 2;
    sender.uuid = 2;
    sender.entity_id = 2;
    sender.info.main_hand = 0; // Initial ClientInformation from configuration.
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
    let received = || {
        queued_play_packets(&viewer)
            .filter_map(|packet| match packet {
                C::SetEntityData(data) if data.id == 2 => Some(data.values),
                _ => None,
            })
            .flatten()
            .filter(|(index, _, _)| *index == 15)
            .collect::<Vec<_>>()
    };
    let mut fx = TrackFixture::new();

    hub.sync_player_state(1, &mut slab);
    hub.track_level_entities(
        ctx.level,
        TrackPhase::Scheduled,
        &fx.keys(),
        &mut fx,
        None,
        &mut slab,
    );
    assert_eq!(received(), [(15, serializer::HUMANOID_ARM, Value::Id(0))]);

    // Update through the play-phase ClientInformation handler. Right is the
    // default and is still sent to clients that saw the initial left arm.
    for expected in [vec![(15, serializer::HUMANOID_ARM, Value::Id(1))], vec![]] {
        hub.guests.update(1, |g| {
            let info = ClientInformation {
                main_hand: 1,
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
        hub.sync_player_state(1, &mut slab);
        hub.track_level_entities(
            ctx.level,
            TrackPhase::Scheduled,
            &fx.keys(),
            &mut fx,
            None,
            &mut slab,
        );
        assert_eq!(received(), expected);
    }
}
