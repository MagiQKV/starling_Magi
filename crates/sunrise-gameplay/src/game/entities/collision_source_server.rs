//! Server-side entity solid-collision helpers split from common `collision_source.rs`.
use super::{
    collision_source::{Mover, boat, cart, player},
    commands_common::Target,
};
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;
use sunrise_sim::{
    entity_solids::{Candidate, Mover as Rule, Side, SolidKind, Solids},
    lan::player_record::PlayerBody,
    store::key::EntityKey,
};

impl crate::game::ServerGame<'_> {
    /// Fills `out` with the entities `Entity.canBeCollidedWith` makes solid to a player, once per tick; empty when no guest is connected.
    pub(in crate::game) fn fill_move_solids(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        out: &mut Vec<Candidate>,
        guests: bool,
    ) {
        out.clear();
        if !guests {
            return;
        }
        let rule = Solids::new(
            Rule::Player {
                feet_y: 0.0,
                riding: None,
                side: Side::Server,
            },
            None,
        );
        let bodies = &lp.common.lv.bodies;
        let store = &lp.common.lv.store;
        let rides = self.mob_rides(lp);
        out.extend(bodies.mobs.iter().filter_map(|(key, m)| {
            let base = store.base(key)?;
            let synced = sunrise_sim::mobs::mob_synced_ref(store, key)?;
            rule.takes(m.solid_kind())
                .then(|| m.solid_candidate(base, synced, &rides))
        }));
        out.extend(bodies.boats.iter().filter_map(|(key, b)| {
            let base = store.base(key)?;
            Some(boat(
                |id, p, bounds| self.client_copy_box(lp, id, p, bounds),
                base,
                b,
            ))
        }));
    }

    /// [`Self::entity_collisions`] for an armor stand: each mob's box comes with its root vehicle, so the stand leaves its own riders out.
    pub(in crate::game) fn stand_entity_collisions(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> sunrise_sim::entities::ObstacleGrid {
        let mut boxes = Vec::new();
        let mut roots = Vec::new();
        self.each_solid(lp, Mover::Passive, |c, mob| {
            boxes.push(c.bounds);
            roots.push(mob.and_then(|key| c.mount.and_then(|_| self.mob_root_vehicle(lp, key))));
        });
        sunrise_sim::entities::ObstacleGrid::with_roots(boxes, roots)
    }

    pub(in crate::game) fn server_boat_collision_root(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: Target,
    ) -> Option<u32> {
        self.native_root_vehicle_id(lp, target)
    }

    pub(in crate::game) fn server_vehicle_solids(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mover: Mover,
        solids: &Solids,
        each: &mut dyn FnMut(&Candidate, Option<EntityKey>),
    ) {
        let bodies = &lp.common.lv.bodies;
        let store = &lp.common.lv.store;
        let rides = self.mob_rides(lp);
        match mover {
            Mover::Cart { id, area } => {
                for o in bodies
                    .carts
                    .iter()
                    .filter_map(|(key, c)| {
                        let base = store.base(key)?;
                        (base.id.get() != id).then(|| {
                            cart(
                                |id, p, bounds| self.client_copy_box(lp, id, p, bounds),
                                base,
                                c,
                            )
                        })
                    })
                    .chain(bodies.boats.iter().filter_map(|(key, b)| {
                        let base = store.base(key)?;
                        Some(boat(
                            |id, p, bounds| self.client_copy_box(lp, id, p, bounds),
                            base,
                            b,
                        ))
                    }))
                {
                    if solids.accepts(&o, || None) {
                        each(&o, None);
                    }
                }
                self.mobs_meeting(lp, area, |key, m, base, synced, _| {
                    let c = m.solid_candidate(base, synced, &rides);
                    if solids.accepts(&c, || None) {
                        each(&c, Some(key));
                    }
                });
                if self.server_acting_vehicle_id(lp) != Some(id)
                    && let Some(p) = lp.common.pl.player.as_ref()
                    && !self.common.spectator(&lp.common)
                {
                    let p = player(p.bounds());
                    if solids.accepts(&p, || None) {
                        each(&p, None);
                    }
                }
                if let Some(host) = self.server.lan.as_ref() {
                    let records = crate::game::server_side::players::ServerPlayersRef::new(
                        &self.server.players,
                        &lp.common.pl,
                        &lp.pl,
                    );
                    let level = lp.lv.hub_level();
                    for g in host
                        .hub
                        .guests
                        .iter()
                        .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
                        .filter(|g| {
                            host.hub.here(level, g)
                                && g.loaded
                                && !g.body.death.dead
                                && !g.spectator()
                                && g.body.body.current_guard().and_then(|guard| {
                                    self.server_vehicle_id_of(
                                        lp,
                                        PlayerBody {
                                            key: g.row.player,
                                            guard,
                                        },
                                    )
                                }) != Some(id)
                        })
                    {
                        let p = player(g.bounds());
                        if solids.accepts(&p, || None) {
                            each(&p, None);
                        }
                    }
                }
            }
            Mover::Boat { id, area } => {
                self.mobs_meeting(lp, area, |key, m, base, synced, _| {
                    let c = m.solid_candidate(base, synced, &rides);
                    let target = Target::Mob(base.id.get());
                    if solids.accepts(&c, || self.server_boat_collision_root(lp, target))
                        && !self.target_removed(lp, &target)
                    {
                        each(&c, Some(key));
                    }
                });
                for (c, target) in bodies
                    .boats
                    .iter()
                    .filter_map(|(key, b)| {
                        let base = store.base(key)?;
                        Some((
                            boat(
                                |id, p, bounds| self.client_copy_box(lp, id, p, bounds),
                                base,
                                b,
                            ),
                            Target::Boat(base.id.get()),
                        ))
                    })
                    .chain(bodies.carts.iter().filter_map(|(key, c)| {
                        let base = store.base(key)?;
                        Some((
                            cart(
                                |id, p, bounds| self.client_copy_box(lp, id, p, bounds),
                                base,
                                c,
                            ),
                            Target::Cart(base.id.get()),
                        ))
                    }))
                    .chain(
                        self.players_outside(lp, id)
                            .into_iter()
                            .map(|(bb, target, id)| {
                                (Candidate::fixed(SolidKind::Player, id, bb), target)
                            }),
                    )
                {
                    if solids.accepts(&c, || self.server_boat_collision_root(lp, target))
                        && !self.target_removed(lp, &target)
                    {
                        each(&c, None);
                    }
                }
            }
            Mover::Player | Mover::PlayerAt { .. } | Mover::Passive => {}
        }
    }
}

use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
