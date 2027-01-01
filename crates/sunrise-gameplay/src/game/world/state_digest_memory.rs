use super::{
    EntityGroups, Group, hash_guest, optional_tag, player_body, portal_values, respawn, rotation,
    tag, vec_bits, vec3,
};
use crate::game::{
    ServerGame,
    lan_crafting::NO_RECORD,
    server_side::{
        nether_portal::Plan,
        players::{Member, ServerPlayersRef},
    },
};
use std::hash::{DefaultHasher, Hash};
use sunrise_core::{geometry::Vec3, nbt::Tag};
use sunrise_gameplay_common::game::end_state::GatewayJob;
use sunrise_items::items::Items;
use sunrise_sim::{
    lan::PlayerProgress as _,
    store::entity_store::{RuntimeBits, SyncBits},
};

fn ordered<K: Copy + Ord, V>(entries: impl Iterator<Item = (K, V)>) -> Vec<(K, V)> {
    let mut sorted: Vec<_> = entries.collect();
    sorted.sort_unstable_by_key(|&(key, _)| key);
    sorted
}

fn sorted<T: Ord>(entries: impl Iterator<Item = T>) -> Vec<T> {
    let mut sorted: Vec<_> = entries.collect();
    sorted.sort_unstable();
    sorted
}

pub(super) fn level(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    shared: &EntityGroups,
    out: &mut String,
) {
    saved(game, lp, shared).append(out, "entity_memory");
    let mut portals = Group::default();
    let states = &lp.lv.portal_states.entities;
    for (&id, &state) in ordered(states.iter()) {
        portal_values(state).hash(portals.row(id));
    }
    portals.append(out, "entity_portals");
}

fn merge_living_entries<T>(mut entries: Vec<(u32, bool, usize, T)>) -> Vec<(u32, T)> {
    entries.sort_unstable_by_key(|entry| (entry.0, entry.1, entry.2));
    entries.dedup_by_key(|entry| entry.0);
    entries
        .into_iter()
        .map(|(id, _, _, value)| (id, value))
        .collect()
}

fn saved(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    shared: &EntityGroups,
) -> Group {
    let p = &lp.common.lv.persist;
    let store = &lp.common.lv.store;
    let mut group = Group::default();
    let h = &mut group.hash;
    sorted(
        store
            .view()
            .iter_bases()
            .filter(|&(key, _)| {
                store
                    .runtime(key)
                    .is_some_and(|bits| bits.has_life(RuntimeBits::TRANSIENT))
            })
            .map(|(_, base)| base.id.get()),
    )
    .hash(h);
    let removals: Vec<_> = p.removals.iter().map(|(target, _)| *target).collect();
    removals.hash(h);
    sorted(p.restored.iter()).hash(h);
    sorted(
        store
            .view()
            .iter_bases()
            .filter(|&(key, _)| {
                store
                    .sync(key)
                    .is_some_and(|bits| bits.contains(SyncBits::POSITION))
            })
            .map(|(_, base)| base.id.get()),
    )
    .hash(h);
    let mut score_destroyed = sorted(
        store
            .view()
            .iter_bases()
            .filter(|&(key, _)| {
                store
                    .runtime(key)
                    .is_some_and(|bits| bits.has_life(RuntimeBits::SCORE_DESTROYED))
            })
            .map(|(_, base)| base.id.get())
            .chain(p.released_score_destroyed.iter().map(|&(_, id)| id)),
    );
    score_destroyed.dedup();
    score_destroyed.hash(h);
    p.dragon_death_canceled
        .as_ref()
        .map(|ids| sorted(ids.iter()))
        .hash(h);
    sorted(p.hidden_entity_sections.iter()).hash(h);
    (p.unreadable_entity_sections, p.entity_metadata_on_disk).hash(h);

    let raw = ordered(store.view().iter_bases().filter_map(|(key, base)| {
        let id = base.id.get();
        (!shared.visited.contains(&id))
            .then(|| store.raw(key).map(|value| (id, value)))
            .flatten()
    }));
    raw.len().hash(h);
    for (id, value) in raw {
        id.hash(h);
        tag(h, value);
    }
    let unknown = ordered(p.unknown.iter());
    unknown.len().hash(h);
    for (chunk, values) in unknown {
        chunk.hash(h);
        values.len().hash(h);
        for value in values {
            tag(h, value);
        }
    }
    let anonymous = ordered(p.anon.iter());
    anonymous.len().hash(h);
    for (key, (at, value)) in anonymous {
        key.hash(h);
        vec3(h, *at);
        tag(h, value);
    }
    let colliders = sorted(
        game.common
            .entity_attachments
            .colliders_in(lp.common.lv.dim()),
    );
    colliders.len().hash(h);
    for id in colliders {
        id.hash(h);
        let collider = game
            .common
            .entity_attachments
            .collider(id)
            .map(|c| Tag::Compound(c.to_nbt()));
        optional_tag(h, collider.as_ref());
    }
    group.count = p.unknown.len() + p.anon.len();
    group
}

pub(super) fn server(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    items: &Items,
    out: &mut String,
) {
    if !game.server.level_pass.last {
        out.push_str("server_entity_state=- server_portal_travel=- server_player_transit=- ");
        return;
    }
    cross_level_entities(game, lp).append(out, "server_entity_state");
    travel(game).append(out, "server_portal_travel");
    player_transit(game, lp, items).append(out, "server_player_transit");
}

fn cross_level_entities(game: &ServerGame<'_>, lp: &crate::game::server_side::ServerTurn) -> Group {
    let mut group = Group::default();
    let h = &mut group.hash;
    let mut credits = Vec::new();
    let mut killers = Vec::new();
    let mut loves = Vec::new();
    let mut died = Vec::new();
    let levels = std::iter::once(&*lp.common.lv).chain(
        game.server
            .levels
            .0
            .iter_home()
            .map(|(_, level)| &*level.common),
    );
    for lv in levels {
        for (key, cold) in lv.bodies.living.iter() {
            let Some(id) = lv.store.base(key).map(|base| base.id.get()) else {
                continue;
            };
            if let Some(credit) = cold.credit {
                credits.push((id, false, 0, credit));
            }
            if let Some(killer) = cold.lead_killer {
                killers.push((id, false, 0, killer));
            }
            if let Some(love) = cold.love {
                loves.push((id, false, 0, love));
            }
            if cold.died {
                died.push(id);
            }
        }
        let released = &lv.persist.released_deaths;
        for (idx, entry) in released.iter().enumerate() {
            let rev = released.len() - idx;
            if let Some(credit) = entry.credit {
                credits.push((entry.id, true, rev, credit));
            }
            if let Some(killer) = entry.lead_killer {
                killers.push((entry.id, true, rev, killer));
            }
            if let Some(love) = entry.love {
                loves.push((entry.id, true, rev, love));
            }
            if entry.died {
                died.push(entry.id);
            }
        }
    }
    let credits = merge_living_entries(credits);
    credits.len().hash(h);
    for (id, credit) in credits {
        (id, credit.0).hash(h);
    }
    let killers = merge_living_entries(killers);
    killers.len().hash(h);
    for (id, (uuid, dim)) in killers {
        (id, uuid, dim.id()).hash(h);
    }
    let loves = merge_living_entries(loves);
    loves.hash(h);
    died.sort_unstable();
    died.dedup();
    died.hash(h);
    let attachments = ordered(game.common.entity_attachments.iter());
    attachments.len().hash(h);
    group.count = attachments.len();
    for (id, data) in attachments {
        (id, data.is_empty(), data.has_live_persistence()).hash(h);
        tag(
            h,
            &Tag::Compound(
                data.try_to_nbt(game.server_attachment_codec_context(lp).as_ref())
                    .expect("staged attachments encode"),
            ),
        );
    }
    group
}

fn plan(h: &mut DefaultHasher, p: &Plan) {
    (
        p.dim.id(),
        p.approximate,
        p.entry_x_axis,
        p.width.to_bits(),
        p.height.to_bits(),
        p.end,
        p.from_end,
    )
        .hash(h);
    vec3(h, p.offset);
}

fn vec_map<'a>(h: &mut DefaultHasher, entries: impl Iterator<Item = (&'a u32, &'a Vec3)>) {
    let entries = ordered(entries);
    entries.len().hash(h);
    for (id, v) in entries {
        id.hash(h);
        vec3(h, *v);
    }
}

fn gateway_job(h: &mut DefaultHasher, job: GatewayJob) {
    std::mem::discriminant(&job).hash(h);
    match job {
        GatewayJob::Find { gateway, exact } => (gateway, exact).hash(h),
        GatewayJob::Known { exit, exact } => (exit, exact).hash(h),
    }
}

fn travel(game: &ServerGame<'_>) -> Group {
    let portals = &game.server.portals;
    let end = &game.common.end;
    let mut group = Group::default();
    let h = &mut group.hash;
    portals.pending.len().hash(h);
    for pending in &portals.pending {
        (pending.root, pending.cause.id()).hash(h);
        plan(h, &pending.plan);
    }
    sorted(portals.present.iter()).hash(h);
    portals.carrying.len().hash(h);
    for (dim, id, entry) in &portals.carrying {
        (dim.id(), id, entry).hash(h);
    }
    vec_map(h, portals.before.iter());
    vec_map(h, portals.carried_motion.iter());
    vec_map(h, portals.carried_at.iter());
    ordered(portals.carried_cooldown.iter()).hash(h);

    let travellers = ordered(end.gateways.iter());
    travellers.len().hash(h);
    for (id, traveller) in travellers {
        // Traveller's debug view exposes its scalar portal process without advancing it.
        (id, format!("{traveller:?}")).hash(h);
    }
    end.arrivals.len().hash(h);
    for arrival in &end.arrivals {
        gateway_job(h, arrival.job);
        vec3(h, arrival.target);
        arrival.traveller.hash(h);
    }
    (end.gateway_cooldown, &end.areas, &end.tickets).hash(h);

    let trips = &game.server.server_trips;
    trips.len().hash(h);
    for trip in trips {
        (
            trip.conn,
            trip.dim.id(),
            trip.source.id(),
            trip.vehicle,
            trip.world_spawn,
            trip.left.map(|dim| dim.id()),
            trip.spawn_search.as_ref().map(|s| s.waiting_for),
            trip.finder.is_some(),
        )
            .hash(h);
        vec3(h, trip.target);
        respawn(h, trip.respawn.as_ref());
    }
    let teleports = &game.server.level_teleports;
    teleports.len().hash(h);
    for teleport in teleports {
        (
            teleport.actor.key,
            teleport.actor.body,
            teleport.source.key,
            teleport.dest.key,
            vec_bits(teleport.at),
            teleport.rotation.map(rotation),
            teleport.vehicle,
        )
            .hash(h);
    }
    group.count = portals.pending.len() + end.arrivals.len() + trips.len() + teleports.len();
    group
}

fn player_transit(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    items: &Items,
) -> Group {
    let mut group = Group::default();
    let guests = game
        .server
        .lan
        .iter()
        .flat_map(|host| host.hub.guests.iter())
        .filter(|g| !g.placed)
        .map(|g| (g.conn, g));
    for (_, guest) in ordered(guests) {
        let h = group.row(guest.entity_id as u32);
        (
            &guest.dimension,
            guest.held,
            guest.released,
            guest.respawning,
            guest.awaiting_teleport.map(|(id, at)| (id, vec_bits(at))),
        )
            .hash(h);
        let players = ServerPlayersRef::new(&game.server.players, &lp.common.pl, &lp.pl);
        let progress = players.progress_view(guest.player).expect(NO_RECORD);
        optional_tag(h, progress.data.persistent.as_ref());
        hash_guest(game, lp, h, guest, items, None);
    }
    let mut suspended: Vec<_> = game.server.players.suspensions().collect();
    suspended.reverse();
    suspended.len().hash(&mut group.hash);
    for suspension in suspended {
        let Some(boxes) = game.server.players.record(suspension.member) else {
            continue;
        };
        let identity = match suspension.member {
            Member::Console => None,
            Member::Player(key) => game.server.players.identity(key),
        };
        let body = boxes.common.player.as_deref();
        let h = group.row(suspension.by_conn);
        (
            identity.map(|identity| &*identity.name),
            identity.map(|identity| identity.uuid),
            identity.is_some_and(|identity| identity.fake),
            std::mem::discriminant(&boxes.common.mode),
            suspension.level.id(),
            boxes.server.action.input.sneak,
            boxes.common.selected,
            game.suspended_vehicle_id(lp, suspension),
            rotation([boxes.common.yaw, boxes.common.pitch]),
            boxes.common.experience.level,
            boxes.common.experience.progress.to_bits(),
            boxes.common.experience.total,
        )
            .hash(h);
        boxes.common.stats.values.hash(h);
        body.is_some().hash(h);
        if let Some(body) = body {
            (
                body.entity_id,
                body.health.health().to_bits(),
                body.health.absorption().to_bits(),
                body.health.food.food,
                body.health.food.saturation.to_bits(),
            )
                .hash(h);
            vec3(h, body.position);
            vec3(h, body.velocity);
            player_body(h, body);
        }
    }
    group
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn memory_maps_are_ordered_by_the_saved_key() {
        let a = HashMap::from([(3, "hidden"), (1, "resident"), (2, "retained")]);
        let b = HashMap::from([(2, "retained"), (3, "hidden"), (1, "resident")]);
        assert_eq!(ordered(a.iter()), ordered(b.iter()));
        assert_eq!(
            ordered(a.into_iter()),
            [(1, "resident"), (2, "retained"), (3, "hidden")]
        );
    }
}
