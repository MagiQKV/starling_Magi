//! Removing entities a server dropped (`RemoveEntities`), out of remote.rs,
//! which may not grow.
use super::replicas::{ReplicaColumn, replica_kind_name};
use crate::game::ClientGame;
use mod_api::EntityId;
use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;
use sunrise_gameplay_common::game::native_hooks::entity_leave_level::GameHooks as _;
use sunrise_sim::store::{base::RemovalReason, family::Family, occupant::ClientOccupant};

impl ClientGame<'_> {
    pub fn remove_entity(&mut self, lp: &mut crate::game::ClientTurn, id: i32) {
        self.remove_entities(lp, &[id]);
    }

    /// Retires the replica holding `wire` with its family body; a camera subject leaves its last pose behind.
    pub(in crate::game::client_side) fn retire_replica(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        wire: i32,
    ) -> bool {
        let Some(id) = EntityId::from_wire(wire) else {
            return false;
        };
        let Some(key) = self.client.replicas.key_by_wire(id) else {
            return false;
        };
        let column = self.client.replicas.column_of(key);
        self.detach_camera_if_matching(lp, |camera| camera == wire);
        self.client.replicas.retire_local(
            &mut self.client.replica_store,
            &mut self.client.endpoint_facts,
            id,
            RemovalReason::Discarded,
        );
        match column {
            Some(ReplicaColumn::Body(Family::Cloud)) => {
                lp.common.lv.bodies.remove(Family::Cloud, key);
                self.client.remote_clouds.retain(|c| c.id != wire as u32);
            }
            Some(ReplicaColumn::Body(family)) => {
                lp.common.lv.bodies.remove(family, key);
            }
            Some(ReplicaColumn::Display) => {
                self.client.display_render.0.remove(key);
            }
            Some(ReplicaColumn::Interaction) => {
                self.client.interactions.remove(&wire);
            }
            Some(ReplicaColumn::General) => {
                if let Some(r) = self.client.remote.as_mut() {
                    Self::forget_remote_general(r, wire);
                }
            }
            Some(ReplicaColumn::LocalPlayer | ReplicaColumn::BaseOnly) | None => {}
        }
        self.forget_replica_side_tables(wire);
        true
    }

    /// Drops what a retired replica's wire id kept outside the store: its pick section, interaction, general row and sound rows.
    fn forget_replica_side_tables(&mut self, wire: i32) {
        let id = wire as u32;
        self.client.client_pick.sections.get_mut().remove(id);
        self.client.interactions.remove(&wire);
        self.client.cart_sounds.remove(&id);
        self.client.bee_sounds.remove(&id);
        for ridden in [
            &mut self.client.riding_cart_sounds,
            &mut self.client.riding_sound,
        ] {
            if *ridden == Some(id) {
                *ridden = None;
            }
        }
        if let Some(r) = self.client.remote.as_mut() {
            Self::forget_remote_general(r, wire);
        }
    }

    /// `ClientboundRemoveEntitiesPacket`: a packet's ids go together, the big
    /// entity lists filtered once (#13007), each id's own cleanup in order.
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game::client_side) fn remove_entities(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        ids: &[i32],
    ) {
        // LOOKUP: membership tests only.
        let removed: sunrise_level::fast_hash::FxHashSet<u32> =
            ids.iter().map(|&id| id as u32).collect();
        // LOOKUP: membership tests only.
        let mut vehicles = sunrise_level::fast_hash::FxHashSet::default();
        let mut include = |id| {
            if removed.contains(&id) {
                vehicles.insert(id);
            }
        };
        for &id in ids {
            if self.client.replicas.key_by_wire_i32(id).is_some_and(|key| {
                self.client
                    .replica_store
                    .view()
                    .riding()
                    .has_passengers(ClientOccupant(key))
            }) {
                include(id as u32);
            }
        }
        // Passenger caches of other entities can name a vehicle the graph no longer holds.
        for id in self
            .client
            .interactions
            .values()
            .filter_map(|i| i.vehicle)
            .chain(self.local_vehicle())
        {
            include(id);
        }
        // Retain removed camera entity snapshot until SetCamera replaces it (vanilla 26.3).
        self.detach_camera_if_matching(lp, |cam_id| removed.contains(&(cam_id as u32)));
        let notify_leave = mod_api::__private::listened(mod_api::HookId::EntityLeaveLevel);
        let mut left: Vec<(u32, String)> = Vec::new();
        let mut removed_holders: Vec<u32> = Vec::new();
        let mut removed_knots: Vec<[i32; 3]> = Vec::new();
        for &id in ids {
            self.entity_section_forget(lp, id as u32);
            if let Some(knot) = self
                .client
                .replicas
                .key_by_wire_i32(id)
                .and_then(|key| lp.common.lv.bodies.knots.get(key))
            {
                removed_knots.push(knot.fence);
            }
            let was_present = self.client.replicas.key_by_wire_i32(id).is_some()
                || self
                    .client
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.level_entity_uuids.contains_key(&id));
            if was_present {
                removed_holders.push(id as u32);
            }
            self.detach_remote_tracking_entity(lp, id);
            self.client.audio.0.remove_sound_entity(id as u32);
            // Entity.setRemoved detaches every passenger, even when no empty
            // SetPassengers packet preceded the vehicle's removal. Otherwise
            // mobs and other players keep their passenger pose after it is gone.
            if vehicles.contains(&(id as u32)) {
                self.remote_clear_passengers(lp, id);
            }
            if notify_leave
                && self.client.remote.is_some()
                && let Some((kind, _)) = self.client.tracked(id)
            {
                left.push((id as u32, kind.to_owned()));
            }
            // Before the crystals go: the dragon's beam index follows them.
            self.remove_remote_dragon(lp, id);
            self.remove_remote_object(lp, id as u32);
            self.remove_remote_small_projectiles(lp, id as u32);
            if let Some(r) = self.client.remote.as_mut() {
                Self::forget_remote_general(r, id);
                if let Some(old_uuid) = r.level_entity_uuids.remove(&id)
                    && r.level_uuids.get(&old_uuid) == Some(&id)
                {
                    r.level_uuids.remove(&old_uuid);
                }
                r.glowing.remove(&id);
                r.synced_attributes.remove(&id);
            }
            self.retire_replica(lp, id);
        }
        if !removed_holders.is_empty() || !removed_knots.is_empty() {
            use sunrise_sim::mobs::leash::Holder;
            let bodies = &mut lp.common.lv.bodies;
            let (mobs, boats, knots) = (&mut bodies.mobs, &mut bodies.boats, &bodies.knots);
            let evicted = |holder: &Holder| match holder {
                Holder::Mob(id) | Holder::Boat(id) => removed_holders.contains(id),
                Holder::Knot(block) => {
                    removed_knots.contains(block) && !knots.iter().any(|(_, k)| k.fence == *block)
                }
                Holder::Player => false,
            };
            for (_, mob) in mobs.iter_mut() {
                if mob.extra.leash.as_ref().is_some_and(evicted) {
                    mob.extra.leash = None;
                }
            }
            for (_, boat) in boats.iter_mut() {
                if boat.leash.as_ref().is_some_and(evicted) {
                    boat.leash = None;
                }
            }
        }
        if !left.is_empty()
            && let Some(dimension) = self
                .client
                .remote
                .as_ref()
                .and_then(|r| r.heard_level.clone())
        {
            for (id, kind) in left {
                self.native_entity_leave_level(lp, &dimension, id, &kind);
            }
        }
    }

    /// Fire client-side `entity_leave_level` for every tracked remote replica in ascending ID order after retiring them.
    pub(in crate::game::client_side) fn notify_all_remote_entities_leave(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        dimension: &str,
    ) {
        if self.client.remote.is_none() {
            return;
        }
        let mut left: Vec<(u32, &'static str)> =
            if mod_api::__private::listened(mod_api::HookId::EntityLeaveLevel) {
                let view = self.client.replica_store.view();
                self.client
                    .replicas
                    .iter_wire()
                    .filter(|&(_, key, _)| !self.client.replicas.is_local_key(key))
                    .filter_map(|(wire, key, _)| {
                        let base = view.base(key)?;
                        Some((wire.get(), replica_kind_name(base.kind)?))
                    })
                    .collect()
            } else {
                Vec::new()
            };
        let held: Vec<u32> = self
            .client
            .replicas
            .iter_wire()
            .filter(|&(_, key, _)| !self.client.replicas.is_local_key(key))
            .map(|(wire, ..)| wire.get())
            .collect();
        for id in held {
            self.retire_replica(lp, id as i32);
        }
        left.sort_unstable_by_key(|(id, _)| *id);
        for (id, kind) in left {
            self.native_entity_leave_level(lp, dimension, id, kind);
        }
    }
}

#[cfg(test)]
mod client_entity_leave_level_tests {
    use super::ReplicaColumn;
    use crate::game::client_side::native_client_session::tests::logged_client;
    use crate::game::client_side::native_entity_refs::tests::with_client_game;
    use mod_api::{EntityLeaveLevelEvent, Hooks, HostSide, ModEntry};
    use std::sync::{Arc, Mutex};
    use sunrise_gameplay_common::game::resident_state::LevelBodies;
    use sunrise_protocol::packets::play::{self, Clientbound as C};
    use sunrise_sim::store::{family::Family, key::EntityKey};

    fn body_contains(bodies: &LevelBodies, family: Family, key: EntityKey) -> bool {
        match family {
            Family::Mob => bodies.mobs.contains(key),
            Family::Item => bodies.items.contains(key),
            Family::Orb => bodies.orbs.contains(key),
            Family::Projectile => bodies.projectiles.contains(key),
            Family::Trident => bodies.tridents.contains(key),
            Family::Rocket => bodies.rockets.contains(key),
            Family::Tnt => bodies.tnts.contains(key),
            Family::Falling => bodies.falling.contains(key),
            Family::Boat => bodies.boats.contains(key),
            Family::Cart => bodies.carts.contains(key),
            Family::ArmorStand => bodies.armor_stands.contains(key),
            Family::ItemFrame => bodies.item_frames.contains(key),
            Family::Painting => bodies.paintings.contains(key),
            Family::Cushion => bodies.cushions.contains(key),
            Family::Knot => bodies.knots.contains(key),
            Family::EyeOfEnder => bodies.eyes.contains(key),
            Family::Hook => bodies.hooks.contains(key),
            Family::Bolt => bodies.bolts.contains(key),
            Family::Crystal => bodies.crystals.contains(key),
            Family::Fangs => bodies.fangs.contains(key),
            Family::OminousSpawner => bodies.ominous_spawners.contains(key),
            Family::Cloud => bodies.clouds.contains(key),
            Family::Dragon => bodies.dragons.contains(key),
            Family::Other => bodies.others.contains(key),
            Family::General => bodies.general.contains(key),
        }
    }

    fn all_body_entries(bodies: &LevelBodies) -> Vec<(Family, EntityKey)> {
        let mut entries = Vec::new();
        for family in Family::ALL {
            match family {
                Family::Mob => entries.extend(bodies.mobs.iter().map(|(k, _)| (family, k))),
                Family::Item => entries.extend(bodies.items.iter().map(|(k, _)| (family, k))),
                Family::Orb => entries.extend(bodies.orbs.iter().map(|(k, _)| (family, k))),
                Family::Projectile => {
                    entries.extend(bodies.projectiles.iter().map(|(k, _)| (family, k)))
                }
                Family::Trident => entries.extend(bodies.tridents.iter().map(|(k, _)| (family, k))),
                Family::Rocket => entries.extend(bodies.rockets.iter().map(|(k, _)| (family, k))),
                Family::Tnt => entries.extend(bodies.tnts.iter().map(|(k, _)| (family, k))),
                Family::Falling => entries.extend(bodies.falling.iter().map(|(k, _)| (family, k))),
                Family::Boat => entries.extend(bodies.boats.iter().map(|(k, _)| (family, k))),
                Family::Cart => entries.extend(bodies.carts.iter().map(|(k, _)| (family, k))),
                Family::ArmorStand => {
                    entries.extend(bodies.armor_stands.iter().map(|(k, _)| (family, k)))
                }
                Family::ItemFrame => {
                    entries.extend(bodies.item_frames.iter().map(|(k, _)| (family, k)))
                }
                Family::Painting => {
                    entries.extend(bodies.paintings.iter().map(|(k, _)| (family, k)))
                }
                Family::Cushion => entries.extend(bodies.cushions.iter().map(|(k, _)| (family, k))),
                Family::Knot => entries.extend(bodies.knots.iter().map(|(k, _)| (family, k))),
                Family::EyeOfEnder => entries.extend(bodies.eyes.iter().map(|(k, _)| (family, k))),
                Family::Hook => entries.extend(bodies.hooks.iter().map(|(k, _)| (family, k))),
                Family::Bolt => entries.extend(bodies.bolts.iter().map(|(k, _)| (family, k))),
                Family::Crystal => entries.extend(bodies.crystals.iter().map(|(k, _)| (family, k))),
                Family::Fangs => entries.extend(bodies.fangs.iter().map(|(k, _)| (family, k))),
                Family::OminousSpawner => {
                    entries.extend(bodies.ominous_spawners.iter().map(|(k, _)| (family, k)))
                }
                Family::Cloud => entries.extend(bodies.clouds.iter().map(|(k, _)| (family, k))),
                Family::Dragon => entries.extend(bodies.dragons.iter().map(|(k, _)| (family, k))),
                Family::Other => entries.extend(bodies.others.iter().map(|(k, _)| (family, k))),
                Family::General => entries.extend(bodies.general.iter().map(|(k, _)| (family, k))),
            }
        }
        entries
    }

    fn assert_placement_bijection(
        game: &crate::game::ClientGame<'_>,
        lp: &crate::game::ClientTurn,
    ) {
        let bodies = &lp.common.lv.bodies;
        let display_render = &game.client.display_render.0;
        let interactions = &game.client.interactions;
        let remote_clouds = &game.client.remote_clouds;
        let mut live_count = 0usize;
        for (wire, key, _) in game.client.replicas.iter_wire() {
            live_count += 1;
            let col = game
                .client
                .replicas
                .column_of(key)
                .expect("every live placed replica has a column tag");
            let wire_u32 = wire.get();
            let wire_i32 = wire_u32 as i32;
            let body_hits = Family::ALL
                .iter()
                .filter(|&&family| body_contains(bodies, family, key))
                .count();
            let in_display = display_render.contains(key);
            let in_interaction = interactions.contains_key(&wire_i32);
            let cloud_count = remote_clouds.iter().filter(|c| c.id == wire_u32).count();
            match col {
                ReplicaColumn::Body(Family::Cloud) => {
                    let cloud_hits = usize::from(body_contains(bodies, Family::Cloud, key));
                    assert_eq!(
                        body_hits, cloud_hits,
                        "cloud {wire_u32} in wrong body column"
                    );
                    assert_eq!(
                        cloud_count, 1,
                        "cloud {wire_u32} expected 1 remote_clouds row, got {cloud_count}"
                    );
                    assert!(!in_display, "cloud {wire_u32} leaked into display_render");
                    assert!(!in_interaction, "cloud {wire_u32} leaked into interactions");
                }
                ReplicaColumn::Body(family) => {
                    assert!(
                        body_contains(bodies, family, key),
                        "replica {wire_u32} missing from {family:?} body column"
                    );
                    assert_eq!(
                        body_hits, 1,
                        "replica {wire_u32} ({family:?}) occupies {body_hits} body columns"
                    );
                    assert!(!in_display, "replica {wire_u32} leaked into display_render");
                    assert!(
                        !in_interaction,
                        "replica {wire_u32} leaked into interactions"
                    );
                    assert_eq!(
                        cloud_count, 0,
                        "replica {wire_u32} leaked into remote_clouds"
                    );
                }
                ReplicaColumn::Display => {
                    assert!(in_display, "display {wire_u32} missing from display_render");
                    assert_eq!(body_hits, 0, "display {wire_u32} leaked into LevelBodies");
                    assert!(
                        !in_interaction,
                        "display {wire_u32} leaked into interactions"
                    );
                    assert_eq!(
                        cloud_count, 0,
                        "display {wire_u32} leaked into remote_clouds"
                    );
                }
                ReplicaColumn::Interaction => {
                    assert!(
                        in_interaction,
                        "interaction {wire_u32} missing from interactions"
                    );
                    assert_eq!(
                        body_hits, 0,
                        "interaction {wire_u32} leaked into LevelBodies"
                    );
                    assert!(
                        !in_display,
                        "interaction {wire_u32} leaked into display_render"
                    );
                    assert_eq!(
                        cloud_count, 0,
                        "interaction {wire_u32} leaked into remote_clouds"
                    );
                }
                ReplicaColumn::LocalPlayer => {
                    assert!(
                        game.client.replicas.is_local_key(key),
                        "LocalPlayer {wire_u32} is not the local key"
                    );
                    assert_eq!(
                        body_hits, 0,
                        "LocalPlayer {wire_u32} leaked into LevelBodies"
                    );
                    assert!(
                        !in_display,
                        "LocalPlayer {wire_u32} leaked into display_render"
                    );
                    assert!(
                        !in_interaction,
                        "LocalPlayer {wire_u32} leaked into interactions"
                    );
                    assert_eq!(
                        cloud_count, 0,
                        "LocalPlayer {wire_u32} leaked into remote_clouds"
                    );
                }
                ReplicaColumn::BaseOnly => {
                    assert_eq!(body_hits, 0, "BaseOnly {wire_u32} leaked into LevelBodies");
                    assert!(
                        !in_display,
                        "BaseOnly {wire_u32} leaked into display_render"
                    );
                    assert!(
                        !in_interaction,
                        "BaseOnly {wire_u32} leaked into interactions"
                    );
                    assert_eq!(
                        cloud_count, 0,
                        "BaseOnly {wire_u32} leaked into remote_clouds"
                    );
                }
                ReplicaColumn::General => {
                    assert!(
                        game.client
                            .remote
                            .as_ref()
                            .is_some_and(|r| r.general.rows.contains_key(&wire_i32)),
                        "General {wire_u32} missing from remote general rows"
                    );
                    assert_eq!(body_hits, 0, "General {wire_u32} leaked into LevelBodies");
                    assert!(!in_display, "General {wire_u32} leaked into display_render");
                    assert!(
                        !in_interaction,
                        "General {wire_u32} leaked into interactions"
                    );
                    assert_eq!(
                        cloud_count, 0,
                        "General {wire_u32} leaked into remote_clouds"
                    );
                }
            }
        }
        assert_eq!(
            game.client.replicas.placed_len(),
            live_count,
            "placed column tags must match live bound replicas"
        );
        for (family, key) in all_body_entries(bodies) {
            assert_eq!(
                game.client.replicas.column_of(key),
                Some(ReplicaColumn::Body(family)),
                "body in {family:?} column missing matching replica tag"
            );
        }
        for (key, _) in display_render.iter() {
            assert_eq!(
                game.client.replicas.column_of(key),
                Some(ReplicaColumn::Display),
                "display_render row missing ReplicaColumn::Display tag"
            );
        }
        for &wire_i32 in interactions.keys() {
            let key = game
                .client
                .replicas
                .key_by_wire_i32(wire_i32)
                .expect("interaction row must have a live replica");
            assert_eq!(
                game.client.replicas.column_of(key),
                Some(ReplicaColumn::Interaction),
                "interaction {wire_i32} missing ReplicaColumn::Interaction tag"
            );
        }
        for cloud in remote_clouds {
            let key = game
                .client
                .replicas
                .key_by_wire_i32(cloud.id as i32)
                .expect("remote_cloud row must have a live replica");
            assert_eq!(
                game.client.replicas.column_of(key),
                Some(ReplicaColumn::Body(Family::Cloud)),
                "remote_cloud {} missing ReplicaColumn::Body(Family::Cloud) tag",
                cloud.id
            );
        }
    }

    struct LeaveRecorder(Arc<Mutex<Vec<(bool, String, u32, String)>>>);

    #[mod_api::__subscriptions]
    impl Hooks for LeaveRecorder {
        fn entity_leave_level(&self, host: HostSide<'_>, event: &mut EntityLeaveLevelEvent<'_>) {
            let is_client = matches!(host, HostSide::Client(_));
            self.0.lock().unwrap().push((
                is_client,
                event.dimension.to_owned(),
                event.entity,
                event.kind.to_owned(),
            ));
        }
    }

    #[test]
    #[ignore = "daily"]
    fn client_remove_entities_and_level_unload_fire_entity_leave_level_on_client_side() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "leave_recorder",
            Box::new(LeaveRecorder(Arc::clone(&log))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let _server = logged_client(game, lp);
                    game.client.remote.as_mut().unwrap().heard_level =
                        Some("minecraft:overworld".to_owned());
                    let entity_type_id = |game: &crate::game::ClientGame<'_>, name: &str| {
                        game.client
                            .remote
                            .as_ref()
                            .unwrap()
                            .builtin
                            .get("minecraft:entity_type")
                            .and_then(|t| t.id(name))
                            .unwrap()
                    };
                    let add_with_data = |game: &mut crate::game::ClientGame<'_>,
                                         lp: &mut crate::game::ClientTurn,
                                         id: i32,
                                         kind_name: &str,
                                         data: i32| {
                        let kind_id = entity_type_id(game, kind_name);
                        game.handle_packet(
                            lp,
                            C::AddEntity(play::AddEntity {
                                id,
                                uuid: id as u128,
                                kind: kind_id,
                                position: [0.0, 64.0, 0.0],
                                velocity: [0.0; 3],
                                pitch: 0,
                                yaw: 0,
                                head_yaw: 0,
                                data,
                            }),
                        )
                        .unwrap();
                    };
                    let add = |game: &mut crate::game::ClientGame<'_>,
                               lp: &mut crate::game::ClientTurn,
                               id: i32,
                               kind_name: &str| {
                        add_with_data(game, lp, id, kind_name, 0);
                    };

                    // 1. RemoveEntities fires client-side entity_leave_level for mobs, items, and
                    //    projectiles after removing them from the client level.
                    add(game, lp, 41, "minecraft:zombie");
                    add(game, lp, 42, "minecraft:item");
                    add(game, lp, 43, "minecraft:arrow");
                    assert_placement_bijection(game, lp);
                    game.handle_packet(
                        lp,
                        C::RemoveEntities(play::RemoveEntities {
                            ids: vec![41, 42, 43],
                        }),
                    )
                    .unwrap();
                    assert!(!game.client.has_remote_replica(41));
                    assert!(!game.client.has_remote_replica(42));
                    assert!(!game.client.has_remote_replica(43));
                    assert_placement_bijection(game, lp);
                    assert_eq!(
                        *log.lock().unwrap(),
                        vec![
                            (
                                true,
                                "minecraft:overworld".to_owned(),
                                41,
                                "minecraft:zombie".to_owned()
                            ),
                            (
                                true,
                                "minecraft:overworld".to_owned(),
                                42,
                                "minecraft:item".to_owned()
                            ),
                            (
                                true,
                                "minecraft:overworld".to_owned(),
                                43,
                                "minecraft:arrow".to_owned()
                            ),
                        ]
                    );

                    add(game, lp, 50, "minecraft:ender_dragon");
                    add(game, lp, 51, "minecraft:oak_boat");
                    add(game, lp, 52, "minecraft:text_display");
                    add(game, lp, 53, "minecraft:interaction");
                    add(game, lp, 54, "minecraft:area_effect_cloud");
                    add(game, lp, 55, "minecraft:marker");
                    add(game, lp, 56, "minecraft:lightning_bolt");
                    let dragon_key = game.client.replicas.key_by_wire_i32(50).unwrap();
                    let boat_key = game.client.replicas.key_by_wire_i32(51).unwrap();
                    assert_eq!(
                        game.client.replicas.column_of(dragon_key),
                        Some(ReplicaColumn::Body(Family::Dragon))
                    );
                    assert!(lp.common.lv.bodies.dragons.contains(dragon_key));
                    assert!(!lp.common.lv.bodies.mobs.contains(dragon_key));
                    assert_eq!(
                        game.client.replicas.column_of(boat_key),
                        Some(ReplicaColumn::Body(Family::Boat))
                    );
                    assert_eq!(
                        game.client
                            .replicas
                            .column_of(game.client.replicas.key_by_wire_i32(52).unwrap()),
                        Some(ReplicaColumn::Display)
                    );
                    assert_eq!(
                        game.client
                            .replicas
                            .column_of(game.client.replicas.key_by_wire_i32(53).unwrap()),
                        Some(ReplicaColumn::Interaction)
                    );
                    assert_eq!(
                        game.client
                            .replicas
                            .column_of(game.client.replicas.key_by_wire_i32(54).unwrap()),
                        Some(ReplicaColumn::Body(Family::Cloud))
                    );
                    assert_eq!(
                        game.client
                            .replicas
                            .column_of(game.client.replicas.key_by_wire_i32(55).unwrap()),
                        Some(ReplicaColumn::BaseOnly)
                    );
                    assert_eq!(
                        game.client
                            .replicas
                            .column_of(game.client.replicas.key_by_wire_i32(56).unwrap()),
                        Some(ReplicaColumn::Body(Family::Bolt))
                    );
                    assert_placement_bijection(game, lp);

                    add_with_data(game, lp, 57, "minecraft:fishing_bobber", 9999);
                    assert_eq!(game.client.replicas.key_by_wire_i32(57), None);
                    assert!(!game.client.has_remote_replica(57));
                    assert!(lp.common.lv.bodies.hooks.is_empty());
                    let remote = game.client.remote.as_ref().unwrap();
                    assert!(!remote.level_entity_uuids.contains_key(&57_i32));
                    assert!(!remote.level_uuids.contains_key(&57_u128));
                    assert_placement_bijection(game, lp);

                    assert!(game.spawn_remote_object(
                        lp,
                        51,
                        "minecraft:text_display",
                        [1.0, 64.0, 1.0],
                        [0.0; 3],
                        0,
                    ));
                    assert!(!lp.common.lv.bodies.boats.contains(boat_key));
                    let display_51 = game.client.replicas.key_by_wire_i32(51).unwrap();
                    assert_eq!(
                        game.client.replicas.column_of(display_51),
                        Some(ReplicaColumn::Display)
                    );
                    assert!(game.client.display_render.0.contains(display_51));
                    assert_placement_bijection(game, lp);

                    assert!(!game.spawn_remote_object(
                        lp,
                        51,
                        "minecraft:zombie",
                        [2.0, 64.0, 2.0],
                        [0.0; 3],
                        0,
                    ));
                    assert!(game.client.display_render.0.contains(display_51));
                    assert_eq!(
                        game.client.replicas.column_of(display_51),
                        Some(ReplicaColumn::Display)
                    );
                    game.spawn_remote_dragon(lp, 51, [2.0, 64.0, 2.0], 0.0);
                    assert!(!lp.common.lv.bodies.dragons.contains(display_51));
                    assert_placement_bijection(game, lp);

                    game.spawn_entity(lp, 58, "minecraft:text_display", [3.0, 64.0, 3.0], [0.0; 3]);
                    let constructing_58 = game
                        .client
                        .replicas
                        .mint_by_wire(mod_api::EntityId::from_wire(58).unwrap())
                        .unwrap();
                    assert!(game.spawn_remote_object(
                        lp,
                        58,
                        "minecraft:text_display",
                        [3.0, 64.0, 3.0],
                        [0.0; 3],
                        0,
                    ));
                    assert_eq!(
                        game.client
                            .replicas
                            .mint_by_wire(mod_api::EntityId::from_wire(58).unwrap()),
                        Some(constructing_58)
                    );
                    assert_placement_bijection(game, lp);

                    assert!(game.spawn_remote_object(
                        lp,
                        51,
                        "minecraft:interaction",
                        [2.0, 64.0, 2.0],
                        [0.0; 3],
                        0,
                    ));
                    assert!(!game.client.display_render.0.contains(display_51));
                    let interaction_51 = game.client.replicas.key_by_wire_i32(51).unwrap();
                    assert_eq!(
                        game.client.replicas.column_of(interaction_51),
                        Some(ReplicaColumn::Interaction)
                    );
                    assert!(game.client.interactions.contains_key(&51_i32));
                    game.admit_display(
                        interaction_51,
                        crate::game::client_side::text_displays::Shows::Text,
                    );
                    assert!(!game.client.display_render.0.contains(interaction_51));
                    assert_placement_bijection(game, lp);

                    game.handle_packet(
                        lp,
                        C::RemoveEntities(play::RemoveEntities {
                            ids: vec![50, 51, 52, 53, 54, 55, 56, 58],
                        }),
                    )
                    .unwrap();
                    for id in 50..=58 {
                        assert!(!game.client.has_remote_replica(id));
                    }
                    assert_placement_bijection(game, lp);
                    assert!(all_body_entries(&lp.common.lv.bodies).is_empty());
                    assert!(game.client.display_render.0.is_empty());
                    assert!(game.client.interactions.is_empty());
                    assert!(game.client.remote_clouds.is_empty());

                    // 2. Real level-change path (C::Respawn -> session_client.rs) fires client-side
                    //    entity_leave_level for entities left behind in the old dimension.
                    log.lock().unwrap().clear();
                    add(game, lp, 44, "minecraft:cow");
                    game.handle_packet(
                        lp,
                        C::Respawn(play::Respawn {
                            spawn: play::SpawnInfo {
                                dimension_type: 0,
                                dimension: "minecraft:the_nether".into(),
                                seed: 0,
                                game_type: 0,
                                previous_game_type: None,
                                debug: false,
                                flat: false,
                                last_death: None,
                                portal_cooldown: 0,
                                sea_level: 63,
                            },
                            keep: 0,
                        }),
                    )
                    .unwrap();
                    assert_eq!(
                        *log.lock().unwrap(),
                        vec![(
                            true,
                            "minecraft:overworld".to_owned(),
                            44,
                            "minecraft:cow".to_owned()
                        )]
                    );

                    // 3. Real disconnect path (finish_leave_server -> session_client.rs) fires
                    //    client-side entity_leave_level for remaining tracked entities.
                    log.lock().unwrap().clear();
                    add(game, lp, 45, "minecraft:pig");
                    game.finish_leave_server(lp, None).unwrap();
                    assert_eq!(
                        *log.lock().unwrap(),
                        vec![(
                            true,
                            "minecraft:the_nether".to_owned(),
                            45,
                            "minecraft:pig".to_owned()
                        )]
                    );
                });
            });
        });
    }
}
