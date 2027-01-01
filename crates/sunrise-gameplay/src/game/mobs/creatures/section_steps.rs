use sunrise_core::geometry::Vec3;
use sunrise_sim::store::base::EntityBase;

#[allow(dead_code)]
pub(in crate::game) struct Steps {
    enabled: bool,
    seen: Vec<u32>,
}

#[allow(dead_code)]
pub(in crate::game) fn begin(
    lp: &mut crate::game::server_side::ServerTurn,
    game: &mut crate::game::ServerGame<'_>,
) -> Steps {
    Steps {
        enabled: game.entity_section_scope(lp).is_some(),
        seen: std::mem::take(&mut game.native_lifecycle.entity_sections.projectile_ids),
    }
}

#[allow(dead_code)]
pub(in crate::game) fn record(
    lp: &mut crate::game::server_side::ServerTurn,
    game: &mut crate::game::ServerGame<'_>,
    steps: &mut Steps,
    projectile: Option<&EntityBase>,
    from: Vec3,
    keep: bool,
) -> bool {
    if let Some(p) = projectile
        && p.position() != from
        && keep
    {
        let (id, to) = (p.id.get(), p.position());
        let (from, to) = ([from.x, from.y, from.z], [to.x, to.y, to.z]);
        if steps.enabled {
            steps.seen.push(id);
            return game.entity_section_step_visible(lp, id, from, to);
        }
        game.entity_section_moved(lp, id, Some(from), to);
    }
    true
}

#[allow(dead_code)]
pub(in crate::game) fn finish(
    lp: &mut crate::game::server_side::ServerTurn,
    game: &mut crate::game::ServerGame<'_>,
    mut steps: Steps,
) {
    if steps.enabled {
        {
            let live = &mut game.common.native_lifecycle.entity_sections.projectile_live;
            live.clear();
            let lv = &lp.common.lv;
            live.extend(
                lv.bodies
                    .projectiles
                    .iter()
                    .filter_map(|(key, _)| lv.store.base(key))
                    .map(|base| base.id.get()),
            );
        }
        for id in steps.seen.drain(..) {
            if !game
                .native_lifecycle
                .entity_sections
                .projectile_live
                .contains(&id)
            {
                game.entity_section_forget(lp, id);
            }
        }
    } else {
        steps.seen.clear();
    }
    steps.seen.extend(std::mem::take(
        &mut game.native_lifecycle.entity_sections.projectile_ids,
    ));
    game.native_lifecycle.entity_sections.projectile_ids = steps.seen;
}

pub(in crate::game) fn teleport_player(
    lp: &mut crate::game::server_side::ServerTurn,
    game: &mut crate::game::ServerGame<'_>,
    to: Vec3,
) {
    game.stop_riding(lp);
    let from = lp.common.pl.player.as_ref().map(|player| player.position);
    if let Some(player) = lp.common.pl.player.as_mut() {
        player.position = to;
        player.velocity = Vec3::ZERO;
        player.fall_distance = 0.0;
        player.impulse.reset();
        player.queue_teleport([false; 3]);
    }
    game.previous_position = to;
    if let (Some(from), Ok(id)) = (from, u32::try_from(game.own_entity_id(lp))) {
        game.entity_section_step(lp, id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
    }
}

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
