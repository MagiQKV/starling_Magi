//! `PlayerList.respawn` keeps two bodies apart: the listener's teleport writes the removed old body and samples its
//! acknowledgement there, and only the return of `respawn` moves the listener to the fresh one.
use super::*;
use crate::lan::bodies::{BodyResolution, PlayerBodyId};
use crate::lan::hub::levels::HubLevelId;

fn respawn_ctx<'a>(
    level: HubLevelId,
    world: &'a mut World,
    next_entity: &'a mut u32,
    border: &'a crate::worldborder::WorldBorder,
) -> TickCtx<'a> {
    TickCtx {
        level,
        game_time: 0,
        sea_level: 63,
        world,
        next_entity,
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
        border,
        streaming: None,
        ticking: None,
    }
}

#[test]
fn a_respawn_writes_the_old_body_then_the_listener_adopts_the_fresh_one() {
    let (mut hub, _rx, mut slab) = hub_with_a_guest();
    let mut world = World::new(sunrise_world::registry::BlockStateId(0), 0);
    let mut next_entity = 2;
    let border = crate::worldborder::WorldBorder::default();
    let level = hub.register_level(sunrise_core::level_key::LevelKey::OVERWORLD);
    let ctx = respawn_ctx(level, &mut world, &mut next_entity, &border);
    let died_at = [40.5, 70.0, -12.5];
    {
        let mut body = parts_of(&hub, &mut slab, 0);
        hub.guests.update(0, |g| g.place(&mut body, died_at));
        *body.yaw = 90.0;
    }
    let conn = hub.guests[0].conn;
    let old = PlayerBodyId::of(&hub.guests[0]);
    assert_eq!(hub.guests.listener_body(conn), Some(old));

    hub.remove_player_for_respawn(0, &mut slab);
    let fresh = PlayerBodyId::of(&hub.guests[0]);
    assert_ne!(fresh, old, "a respawn makes a new body");
    assert_eq!(hub.guests.resolve_body(old), BodyResolution::Retained);
    assert_eq!(hub.guests.resolve_body(fresh), BodyResolution::Resident(0));
    assert_eq!(hub.guests.listener_body(conn), Some(old));
    assert_eq!(hub.guests.retained_pose(old).unwrap().position, died_at);

    let at = [0.5, 64.0, 0.5];
    hub.begin_respawn(0, at, Some([30.0, 5.0]), false, &ctx, &mut slab);
    assert_eq!(hub.guests.listener_body(conn), Some(old));
    let held = hub.guests.retained_pose(old).unwrap();
    assert_eq!((held.position, held.yaw, held.pitch), (at, 30.0, 5.0));
    assert_eq!(view_of(&hub, &slab, 0).body.position(), at);
    assert_eq!(
        hub.guests[0].awaiting_teleport.map(|(_, from)| from),
        Some(at)
    );
    assert_eq!(hub.guests.listener_body(conn), Some(old));

    hub.finish_respawn(0, &mut slab);
    assert_eq!(hub.guests.listener_body(conn), Some(old));

    hub.adopt_respawned_body(0);
    assert_eq!(hub.guests.listener_body(conn), Some(fresh));
    assert_eq!(hub.guests.resolve_body(old), BodyResolution::Gone);
    assert_eq!(hub.guests.body_index(old), None);
    assert_eq!(hub.guests.retained_pose(old), None);
}

#[test]
fn a_roster_rebuild_between_removal_and_adoption_leaves_the_listener_on_the_old_body() {
    let (mut hub, _rx, mut slab) = hub_with_a_guest();
    let conn = hub.guests[0].conn;
    let old = PlayerBodyId::of(&hub.guests[0]);
    hub.remove_player_for_respawn(0, &mut slab);
    hub.guests.reverse();
    hub.guests.swap(0, 0);
    assert_eq!(hub.guests.listener_body(conn), Some(old));
    assert_eq!(hub.guests.resolve_body(old), BodyResolution::Retained);
    hub.guests.remove(0, &mut slab);
    assert_eq!(hub.guests.listener_body(conn), None);
    assert_eq!(hub.guests.resolve_body(old), BodyResolution::Gone);
}
