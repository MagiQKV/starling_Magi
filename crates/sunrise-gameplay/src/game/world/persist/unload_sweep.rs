//! The chunk-unload sweep: rows leave with their chunks independently
//! of whether they wrote records to the world snapshot.
use super::*;

impl crate::game::ServerGame<'_> {
    /// Remove entities with the chunks in `keys`, except for a family's
    /// normal exceptions (such as a boat the player is riding).
    pub(super) fn unload_removed_entities(&mut self, keys: &HashSet<(i32, i32)>) {
        let gone = |p: Vec3| keys.contains(&chunk_of(p));
        // Clear just the opt-out for rows that don't use `forget_entity` here.
        let keep_row = |id, at, transient: &mut HashSet<u32>| {
            if gone(at) {
                transient.remove(&id);
                false
            } else {
                true
            }
        };
        let mut removed: Vec<u32> = Vec::new();
        let riding = self.common.riding;
        let ridden_roots: HashSet<_> = self
            .server
            .lan
            .iter()
            .flat_map(|host| host.hub.guests.iter())
            .filter(|guest| guest.placed && guest.dimension == self.common.dim.id())
            .filter_map(|guest| guest.vehicle)
            .chain(riding)
            .filter_map(|vehicle| self.riding_root(vehicle))
            .collect();
        // Resolve every passenger before any family is removed, so the real
        // root's chunk controls the whole tree even across storage families.
        let leaves = |id, at, mount: Option<u32>| {
            let Some(root) = mount.and_then(|vehicle| self.riding_root(vehicle)) else {
                return !ridden_roots.contains(&id) && gone(at);
            };
            !ridden_roots.contains(&root) && gone(self.saved_vehicle_position(root).unwrap_or(at))
        };
        let leaving: HashSet<u32> = self
            .mob_objects()
            .filter(|m| leaves(m.core.id, m.core.position, m.extra.mount))
            .map(|m| m.core.id)
            .chain(
                self.common
                    .entities
                    .general
                    .rows
                    .iter()
                    .filter(|r| leaves(r.core.id, r.core.position, r.mount))
                    .map(|r| r.core.id),
            )
            .collect();
        #[cfg(feature = "state-digest")]
        let dim = self.common.dim;
        self.common.entities.boats.retain(|b| {
            let keep = !gone(b.core.position) || ridden_roots.contains(&b.core.id);
            if !keep {
                crate::game::record_departure!(
                    dim,
                    b.core.id,
                    sunrise_gameplay_common::game::entity::Entity::native_type(b).as_ref(),
                    Some("unloaded_to_chunk")
                );
                removed.push(b.core.id);
            }
            keep
        });
        #[cfg(feature = "state-digest")]
        if crate::game::state_transcript::is_recording() {
            for c in self.common.entities.crystals.iter() {
                if gone(c.position) {
                    crate::game::state_transcript::record_departure(
                        dim,
                        c.id,
                        "minecraft:end_crystal",
                        Some("unloaded_to_chunk"),
                    );
                }
            }
        }
        self.common
            .entities
            .crystals
            .retain(|c| keep_row(c.id, c.position, &mut self.common.persist.transient));
        self.common.entities.ominous_spawners.retain(|s| {
            let keep = !gone(Vec3::new(s.position[0], s.position[1], s.position[2]));
            if !keep {
                crate::game::record_departure!(
                    dim,
                    s.id,
                    "minecraft:ominous_item_spawner",
                    Some("unloaded_to_chunk")
                );
                removed.push(s.id);
            }
            keep
        });
        if self
            .common
            .entities
            .dragon
            .as_ref()
            .is_some_and(|d| gone(d.position))
        {
            #[cfg(feature = "state-digest")]
            if let Some(d) = self.common.entities.dragon.as_ref() {
                crate::game::record_departure!(
                    dim,
                    d.id,
                    "minecraft:ender_dragon",
                    Some("unloaded_to_chunk")
                );
            }
            self.discard_resident_dragon();
        }
        self.common.entities.carts.retain(|c| {
            let keep = !gone(c.core.position) || ridden_roots.contains(&c.core.id);
            if !keep {
                crate::game::record_departure!(
                    dim,
                    c.core.id,
                    c.kind.id(),
                    Some("unloaded_to_chunk")
                );
                removed.push(c.core.id);
            }
            keep
        });
        self.common.entities.fangs.list.retain(|f| {
            let keep = !gone(Vec3::new(f.pos[0], f.pos[1], f.pos[2]));
            if !keep {
                crate::game::record_departure!(
                    dim,
                    f.id,
                    "minecraft:evoker_fangs",
                    Some("unloaded_to_chunk")
                );
                removed.push(f.id);
            }
            keep
        });
        self.server.others.0.retain(|o| {
            let keep = !gone(o.position) || ridden_roots.contains(&o.id);
            if !keep {
                crate::game::record_departure!(
                    dim,
                    o.id,
                    o.kind.as_str(),
                    Some("unloaded_to_chunk")
                );
                removed.push(o.id);
            }
            keep
        });
        self.common.entities.armor_stands.retain(|a| {
            let keep = !gone(a.core.position) || ridden_roots.contains(&a.core.id);
            if !keep {
                crate::game::record_departure!(
                    dim,
                    a.core.id,
                    "minecraft:armor_stand",
                    Some("unloaded_to_chunk")
                );
                removed.push(a.core.id);
            }
            keep
        });
        self.common.entities.item_frames.retain(|f| {
            let (lo, hi) = f.bounds();
            let keep = !gone(Vec3::new(
                (lo[0] + hi[0]) / 2.0,
                (lo[1] + hi[1]) / 2.0,
                (lo[2] + hi[2]) / 2.0,
            ));
            if !keep {
                crate::game::record_departure!(
                    dim,
                    f.id,
                    if f.glow {
                        "minecraft:glow_item_frame"
                    } else {
                        "minecraft:item_frame"
                    },
                    Some("unloaded_to_chunk")
                );
                removed.push(f.id);
            }
            keep
        });
        self.common.entities.paintings.retain(|p| {
            let keep = !gone(painting_center(p));
            if !keep {
                crate::game::record_departure!(
                    dim,
                    p.id,
                    "minecraft:painting",
                    Some("unloaded_to_chunk")
                );
                removed.push(p.id);
            }
            keep
        });
        self.common.entities.cushions.retain(|c| {
            let keep = !gone(c.position);
            if !keep {
                crate::game::record_departure!(
                    dim,
                    c.id,
                    "minecraft:cushion",
                    Some("unloaded_to_chunk")
                );
                removed.push(c.id);
            }
            keep
        });
        // The potion clouds written above leave with their chunk; a
        // dragon's breath (no potion) was not written and stays.
        self.common.entities.breath_clouds.retain(|c| {
            let keep = c.potion.is_none() || !gone(Vec3::new(c.at[0], c.at[1], c.at[2]));
            if !keep {
                crate::game::record_departure!(
                    dim,
                    c.id,
                    "minecraft:area_effect_cloud",
                    Some("unloaded_to_chunk")
                );
                removed.push(c.id);
            }
            keep
        });
        // Lightning bolts never save (`EntityType.noSave()`); drop them when their chunk unloads.
        self.common.entities.bolts.retain(|b| {
            let keep = !gone(Vec3::new(b.at[0], b.at[1], b.at[2]));
            if !keep {
                crate::game::record_departure!(
                    dim,
                    b.id,
                    "minecraft:lightning_bolt",
                    Some("unloaded_to_chunk")
                );
                removed.push(b.id);
            }
            keep
        });
        self.common.entities.mobs.retain(|m| {
            let keep = !leaving.contains(&m.core.id);
            if !keep {
                crate::game::record_departure!(
                    dim,
                    m.core.id,
                    crate::game::native_hooks::mob_kind(m),
                    Some("unloaded_to_chunk")
                );
                removed.push(m.core.id);
            }
            keep
        });
        self.evict_refused_admission_objects(&leaving, &ridden_roots, &mut removed);
        self.common.entities.dropped.retain(|e| {
            let keep = !gone(e.core.position);
            if !keep {
                crate::game::record_departure!(
                    dim,
                    e.core.id,
                    "minecraft:item",
                    Some("unloaded_to_chunk")
                );
                removed.push(e.core.id);
            }
            keep
        });
        #[cfg(feature = "state-digest")]
        if crate::game::state_transcript::is_recording() {
            for o in self.common.entities.orbs.iter() {
                if gone(o.core.position) {
                    crate::game::state_transcript::record_departure(
                        dim,
                        o.core.id,
                        "minecraft:experience_orb",
                        Some("unloaded_to_chunk"),
                    );
                }
            }
        }
        self.common.entities.orbs.retain(|o| {
            keep_row(
                o.core.id,
                o.core.position,
                &mut self.common.persist.transient,
            )
        });
        // Unloaded with their chunk: PersistentEntitySectionManager.stopTracking.
        self.native_leaves_flush();
        // the ones saved with the chunk go with it (a trident too, unsaved).
        self.common.entities.projectiles.retain(|p| {
            let leaves = entity_nbt::saved_with_chunk(p) || p.arrow.is_some();
            let keep = !leaves || !gone(p.core.position);
            if !keep {
                crate::game::record_departure!(
                    dim,
                    p.core.id,
                    p.entity_type(),
                    Some("unloaded_to_chunk")
                );
                removed.push(p.core.id);
            }
            keep
        });
        #[cfg(feature = "state-digest")]
        if crate::game::state_transcript::is_recording() {
            for f in self.common.entities.falling.iter() {
                if gone(f.core.position) {
                    crate::game::state_transcript::record_departure(
                        dim,
                        f.core.id,
                        "minecraft:falling_block",
                        Some("unloaded_to_chunk"),
                    );
                }
            }
        }
        self.common.entities.falling.retain(|f| {
            keep_row(
                f.core.id,
                f.core.position,
                &mut self.common.persist.transient,
            )
        });
        #[cfg(feature = "state-digest")]
        if crate::game::state_transcript::is_recording() {
            for r in self.common.entities.rockets.iter() {
                if gone(r.core.position) {
                    crate::game::state_transcript::record_departure(
                        dim,
                        r.core.id,
                        "minecraft:firework_rocket",
                        Some("unloaded_to_chunk"),
                    );
                }
            }
        }
        self.common.entities.rockets.retain(|r| {
            keep_row(
                r.core.id,
                r.core.position,
                &mut self.common.persist.transient,
            )
        });
        #[cfg(feature = "state-digest")]
        if crate::game::state_transcript::is_recording() {
            for t in self.common.entities.tridents.iter() {
                if gone(t.core.position) {
                    crate::game::state_transcript::record_departure(
                        dim,
                        t.core.id,
                        "minecraft:trident",
                        Some("unloaded_to_chunk"),
                    );
                }
            }
        }
        self.common.entities.tridents.retain(|t| {
            keep_row(
                t.core.id,
                t.core.position,
                &mut self.common.persist.transient,
            )
        });
        #[cfg(feature = "state-digest")]
        if crate::game::state_transcript::is_recording() {
            for t in self.common.entities.tnts.iter() {
                if gone(t.core.position) {
                    crate::game::state_transcript::record_departure(
                        dim,
                        t.core.id,
                        "minecraft:tnt",
                        Some("unloaded_to_chunk"),
                    );
                }
            }
        }
        self.common.entities.tnts.retain(|t| {
            keep_row(
                t.core.id,
                t.core.position,
                &mut self.common.persist.transient,
            )
        });
        self.common.entities.general.rows.retain(|row| {
            let keep = !leaving.contains(&row.core.id);
            if !keep {
                crate::game::record_departure!(
                    dim,
                    row.core.id,
                    sunrise_gameplay_common::game::entity::Entity::native_type(row).as_ref(),
                    Some("unloaded_to_chunk")
                );
                removed.push(row.core.id);
            }
            keep
        });
        self.common
            .persist
            .anon
            .retain(|_, (at, _)| !keys.contains(&chunk_of(*at)));
        for id in removed {
            self.forget_entity(id);
        }
    }

    #[inline(always)]
    fn evict_refused_admission_objects(
        &mut self,
        leaving: &HashSet<u32>,
        ridden_roots: &HashSet<u32>,
        removed: &mut Vec<u32>,
    ) {
        self.common.persist.retain_off_level_payloads(|id, _| {
            let keep = !leaving.contains(id);
            if !keep {
                removed.push(*id);
            }
            keep
        });
        if !self.common.persist.off_level.is_empty() {
            // Rejected boats and carts have no section and survive only while ridden.
            let ridden: HashSet<u32> = self
                .mob_objects()
                .filter_map(|m| m.extra.mount)
                .chain(
                    self.common
                        .entities
                        .general
                        .rows
                        .iter()
                        .filter(|row| !leaving.contains(&row.core.id))
                        .filter_map(|row| row.mount),
                )
                .chain(ridden_roots.iter().copied())
                .collect();
            self.common.persist.retain_off_level_payloads(|id, object| {
                let keep = object.as_mob().is_some() || ridden.contains(id);
                if !keep {
                    removed.push(*id);
                }
                keep
            });
        }
    }
}

#[cfg(test)]
mod departure_order_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_resident_game;
    use sunrise_gameplay_common::game::boats_common::Boat;

    #[test]
    #[ignore = "daily"]
    fn refused_vehicle_eviction_uses_only_surviving_riders() {
        with_resident_game(|game| {
            let mob_type = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut setup = |x| {
                let at = Vec3::new(x, 64.0, 0.5);
                let boat = game.take_entity_id();
                let rider = game.take_entity_id();
                game.retain_refused_admission(
                    boat,
                    OffLevel::Boat(Boat::new(boat, "oak".into(), at, 0.0)),
                );
                let mut mob = Mob::new(rider, mob_type.clone(), at, 0.0);
                mob.extra.mount = Some(boat);
                game.common.entities.mobs.push(mob);
                (boat, rider)
            };
            let (leaving, leaving_rider) = setup(0.5);
            let (staying, staying_rider) = setup(32.5);
            let orphan = game.take_entity_id();
            game.retain_refused_admission(
                orphan,
                OffLevel::Boat(Boat::new(orphan, "oak".into(), Vec3::ZERO, 0.0)),
            );
            game.common
                .persist
                .unknown
                .insert((0, 0), vec![Tag::Int(1)]);
            game.common
                .persist
                .unknown
                .insert((2, 0), vec![Tag::Int(2)]);
            for id in [leaving, leaving_rider, staying, orphan] {
                game.common.persist.uuids.insert(id, [0, 0, 0, id as i32]);
            }

            game.remove_unloading_entities(&HashSet::from([(0, 0)]));

            assert_eq!(
                game.common
                    .entities
                    .mobs
                    .iter()
                    .map(|mob| mob.core.id)
                    .collect::<Vec<_>>(),
                [staying_rider]
            );
            assert_eq!(
                game.common
                    .persist
                    .off_level
                    .keys()
                    .copied()
                    .collect::<Vec<_>>(),
                [staying]
            );
            for id in [leaving, leaving_rider, orphan] {
                assert!(!game.common.persist.uuids.contains_key(&id));
            }
            assert!(game.common.persist.uuids.contains_key(&staying));
            assert_eq!(
                game.common.persist.unknown,
                HashMap::from([((2, 0), vec![Tag::Int(2)])])
            );
        });
    }
}
