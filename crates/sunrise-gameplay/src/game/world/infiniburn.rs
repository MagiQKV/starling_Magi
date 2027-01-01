//! Fire sources are resolved when a World receives its dimension facts or new tags.
use super::*;
use sunrise_sim::turn_changes::{ChangeDomain, ChangeReason};

fn block_set_eq(
    old: Option<&sunrise_world::level::data::BlockSet>,
    new: &sunrise_world::level::data::BlockSet,
    block_count: usize,
) -> bool {
    let Some(old) = old else {
        return false;
    };
    (0..block_count).all(|id| {
        let block = sunrise_world::level::states::BlockId(id as u16);
        old.contains(block) == new.contains(block)
    })
}

impl crate::game::ServerGame<'_> {
    pub fn refresh_infiniburn(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        assert!(
            self.common.transactions.is_empty(),
            "refresh_infiniburn must run at a settled boundary",
        );
        let block_count = self.res.behaviours().table.block_count();
        let golem_heads = self.resolve_golem_heads();
        let active_infiniburn = self.resolve_level_infiniburn(self.dimension_type(lp));
        let active_changed = !block_set_eq(
            lp.common.lv.world.golem_heads.as_deref(),
            &golem_heads,
            block_count,
        ) || !block_set_eq(
            lp.common.lv.world.infiniburn.as_deref(),
            &active_infiniburn,
            block_count,
        );
        lp.common.lv.world.golem_heads = Some(golem_heads.clone());
        lp.common.lv.world.infiniburn = Some(active_infiniburn);
        if active_changed {
            lp.common
                .lv
                .store
                .note_change(ChangeDomain::World, ChangeReason::Replace, None);
        }
        let home: Vec<_> = self
            .server
            .levels
            .0
            .iter_home()
            .map(|(d, _)| d)
            .map(|dim| {
                (
                    dim,
                    self.resolve_level_infiniburn(self.common.dimension_type_of(dim)),
                )
            })
            .collect();
        for (dim, set) in home {
            let common = &mut self.server.levels.0.home_mut(dim).unwrap().common;
            let changed = !block_set_eq(common.world.infiniburn.as_deref(), &set, block_count)
                || !block_set_eq(
                    common.world.golem_heads.as_deref(),
                    &golem_heads,
                    block_count,
                );
            common.world.infiniburn = Some(set);
            common.world.golem_heads = Some(golem_heads.clone());
            if changed {
                common
                    .store
                    .note_change(ChangeDomain::World, ChangeReason::Replace, None);
            }
        }
    }

    /// Whether the turn is the registry's own and its level can start a new lifetime as `dim`.
    pub(in crate::game) fn check_world_adoption(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> Result<()> {
        if !self.server.levels.0.holds_turn(lp) {
            return Err("the turn adopting a world is not the level registry's".into());
        }
        self.server.levels.0.check_adoption(lp.common.lv.dim(), dim)
    }

    /// Adopts a replacement world under a fresh identity and updates turn-slot ownership before returning the old world to drop; a refused clock or hub row leaves the live level and its row untouched.
    pub(in crate::game::server_side) fn adopt_world(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
        world: sunrise_level::world::World,
    ) -> Result<sunrise_level::world::World> {
        self.check_world_adoption(lp, dim)?;
        debug_assert!(self.common.transactions.is_empty());
        let clock = self.try_clock_of_dim(dim)?;
        let prepared = match self.server.lan.as_mut() {
            Some(host) => Some(Self::hub_prepare_level(
                &mut host.hub,
                &self.common,
                dim,
                clock,
            )?),
            None => None,
        };
        let old_dim = lp.common.lv.dim();
        let old_instance = lp.common.lv.instance_id();
        let old = sunrise_gameplay_common::game::CommonLevel::replace_lifetime(
            &mut lp.common.lv,
            dim,
            clock,
            world,
            &self.common.transactions,
        );
        self.server
            .levels
            .0
            .adopt_turn(dim, lp.common.lv.instance_id());
        let instance = lp.common.lv.store.instance();
        lp.common.lv.store.turn_changes_mut().ensure_level(instance);
        if let (Some(host), Some(prepared)) = (self.server.lan.as_mut(), prepared) {
            let hub = &mut host.hub;
            let old_row = hub.level_of(old_dim.id()).filter(|&row| {
                hub.level(row)
                    .and_then(|level| level.instance())
                    .is_some_and(|instance| instance.get() == old_instance)
            });
            if let Some(row) = old_row {
                hub.retire_row(row);
            }
            let instance = Self::hub_level_instance(dim, lp.common.lv.instance_id())
                .expect("a replaced lifetime mints a level instance");
            lp.lv
                .set_hub_level(Some(hub.commit_prepared_row(prepared, instance)));
        }
        Ok(old)
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Settles abandoned transactions, then gives the level in place `world` as a new storage lifetime and returns the old world.
    pub fn replace_world_for_test(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        world: sunrise_level::world::World,
    ) -> sunrise_level::world::World {
        self.abort_abandoned_transactions(lp, 0);
        let dim = lp.common.lv.dim();
        let clock = self
            .try_clock_of_dim(dim)
            .expect("test fixture dimension must declare a known clock");
        let old = sunrise_gameplay_common::game::CommonLevel::replace_lifetime(
            &mut lp.common.lv,
            dim,
            clock,
            world,
            &self.common.transactions,
        );
        self.server
            .levels
            .0
            .adopt_turn(dim, lp.common.lv.instance_id());
        let instance = lp.common.lv.store.instance();
        lp.common.lv.store.turn_changes_mut().ensure_level(instance);
        if let Some(host) = self.server.lan.as_mut() {
            let id =
                Self::hub_register_fixture_level(&mut host.hub, &self.common.ui.clocks, dim, clock);
            lp.lv.set_hub_level(Some(id));
        }
        old
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Re-tags a test fixture's active level as `dim` through the same slot-ownership checks as `adopt_world`.
    pub fn adopt_level_dim(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
    ) -> Result<()> {
        self.check_world_adoption(lp, dim)?;
        let clock = self.try_clock_of_dim(dim)?;
        sunrise_gameplay_common::game::CommonLevel::replace_lifetime_for_test(
            &mut lp.common.lv,
            dim,
            clock,
        );
        self.server
            .levels
            .0
            .adopt_turn(dim, lp.common.lv.instance_id());
        let instance = lp.common.lv.store.instance();
        lp.common.lv.store.turn_changes_mut().ensure_level(instance);
        if let Some(host) = self.server.lan.as_mut() {
            let id =
                Self::hub_register_fixture_level(&mut host.hub, &self.common.ui.clocks, dim, clock);
            lp.lv.set_hub_level(Some(id));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    use crate::game::server_side::lan_entities::commit_next_entity_id;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::boats_common::Boat;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };
    use sunrise_sim::turn_changes::{ChangeDomain, ConsumerId};

    #[test]
    #[ignore = "daily"]
    fn refresh_infiniburn_stamps_world_domain_on_active_and_parked_levels_when_changed() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                game.server_items = Some(Arc::new(game.items().clone()));
                game.refresh_infiniburn(lp);

                lp.common
                    .lv
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::WorldInputs);
                game.server
                    .levels
                    .0
                    .home_mut(Dim::Nether)
                    .unwrap()
                    .common
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::WorldInputs);

                game.refresh_infiniburn(lp);
                assert!(
                    !lp.common
                        .lv
                        .store
                        .turn_changes()
                        .is_consumer_dirty(ConsumerId::WorldInputs, ChangeDomain::World)
                );
                assert!(
                    !game
                        .server
                        .levels
                        .0
                        .home(Dim::Nether)
                        .unwrap()
                        .common
                        .store
                        .turn_changes()
                        .is_consumer_dirty(ConsumerId::WorldInputs, ChangeDomain::World)
                );

                Arc::make_mut(game.server_items.as_mut().unwrap())
                    .block_tags
                    .insert(
                        "sunrise:golem_heads".into(),
                        ["minecraft:stone".to_owned()].into_iter().collect(),
                    );
                game.refresh_infiniburn(lp);

                assert!(
                    lp.common
                        .lv
                        .store
                        .turn_changes()
                        .is_consumer_dirty(ConsumerId::WorldInputs, ChangeDomain::World)
                );
                assert!(
                    game.server
                        .levels
                        .0
                        .home(Dim::Nether)
                        .unwrap()
                        .common
                        .store
                        .turn_changes()
                        .is_consumer_dirty(ConsumerId::WorldInputs, ChangeDomain::World)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn refresh_infiniburn_panics_inside_active_storage_scope_without_mutating_state() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::Nether).unwrap();
                game.set_root_dim(lp, Dim::Overworld).unwrap();
                game.server_items = Some(Arc::new(game.items().clone()));
                game.refresh_infiniburn(lp);

                lp.common
                    .lv
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::WorldInputs);
                game.server
                    .levels
                    .0
                    .home_mut(Dim::Nether)
                    .unwrap()
                    .common
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::WorldInputs);

                Arc::make_mut(game.server_items.as_mut().unwrap())
                    .block_tags
                    .insert(
                        "sunrise:golem_heads".into(),
                        ["minecraft:stone".to_owned()].into_iter().collect(),
                    );

                let active_infiniburn_before = lp.common.lv.world.infiniburn.clone().unwrap();
                let active_golem_heads_before = lp.common.lv.world.golem_heads.clone().unwrap();
                let active_world_stamp_before = lp
                    .common
                    .lv
                    .store
                    .turn_changes()
                    .revisions()
                    .stamp(ChangeDomain::World);
                let active_events_before = lp
                    .common
                    .lv
                    .store
                    .turn_changes()
                    .changes()
                    .events()
                    .to_vec();

                let parked_common = &game.server.levels.0.home(Dim::Nether).unwrap().common;
                let parked_infiniburn_before = parked_common.world.infiniburn.clone().unwrap();
                let parked_golem_heads_before = parked_common.world.golem_heads.clone().unwrap();
                let parked_world_stamp_before = parked_common
                    .store
                    .turn_changes()
                    .revisions()
                    .stamp(ChangeDomain::World);
                let parked_events_before = parked_common
                    .store
                    .turn_changes()
                    .changes()
                    .events()
                    .to_vec();

                let assert_unchanged =
                    |game: &crate::game::ServerGame<'_>,
                     lp: &crate::game::server_side::ServerTurn| {
                        assert!(Arc::ptr_eq(
                            lp.common.lv.world.infiniburn.as_ref().unwrap(),
                            &active_infiniburn_before,
                        ));
                        assert!(Arc::ptr_eq(
                            lp.common.lv.world.golem_heads.as_ref().unwrap(),
                            &active_golem_heads_before,
                        ));
                        let active_changes = lp.common.lv.store.turn_changes();
                        assert_eq!(
                            active_changes.revisions().stamp(ChangeDomain::World),
                            active_world_stamp_before,
                        );
                        assert_eq!(
                            active_changes.changes().events(),
                            active_events_before.as_slice(),
                        );
                        assert!(
                            !active_changes
                                .is_consumer_dirty(ConsumerId::WorldInputs, ChangeDomain::World)
                        );

                        let parked = &game.server.levels.0.home(Dim::Nether).unwrap().common;
                        assert!(Arc::ptr_eq(
                            parked.world.infiniburn.as_ref().unwrap(),
                            &parked_infiniburn_before,
                        ));
                        assert!(Arc::ptr_eq(
                            parked.world.golem_heads.as_ref().unwrap(),
                            &parked_golem_heads_before,
                        ));
                        let parked_changes = parked.store.turn_changes();
                        assert_eq!(
                            parked_changes.revisions().stamp(ChangeDomain::World),
                            parked_world_stamp_before,
                        );
                        assert_eq!(
                            parked_changes.changes().events(),
                            parked_events_before.as_slice(),
                        );
                        assert!(
                            !parked_changes
                                .is_consumer_dirty(ConsumerId::WorldInputs, ChangeDomain::World)
                        );
                    };

                game.storage_scope(lp, |game, lp, _| {
                    assert!(!game.common.transactions.is_empty());
                    let payload = catch_unwind(AssertUnwindSafe(|| {
                        game.refresh_infiniburn(lp);
                    }))
                    .expect_err("refresh_infiniburn must panic inside an active storage_scope");
                    let message = payload
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                        .unwrap_or("");
                    assert!(
                        message.contains("refresh_infiniburn must run at a settled boundary"),
                        "unexpected panic payload: {message:?}",
                    );
                    let reload_payload = catch_unwind(AssertUnwindSafe(|| {
                        let _ = game.reload_datapacks(lp, true, &[]);
                    }))
                    .expect_err("reload_datapacks must panic inside an active storage_scope");
                    let reload_message = reload_payload
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| reload_payload.downcast_ref::<String>().map(String::as_str))
                        .unwrap_or("");
                    assert!(
                        reload_message.contains("load_datapacks must run at a settled boundary"),
                        "unexpected reload panic payload: {reload_message:?}",
                    );
                    let pack_payload = catch_unwind(AssertUnwindSafe(|| {
                        let _ = game.apply_pack_change(lp, &[], true);
                    }))
                    .expect_err("apply_pack_change must panic inside an active storage_scope");
                    let pack_message = pack_payload
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| pack_payload.downcast_ref::<String>().map(String::as_str))
                        .unwrap_or("");
                    assert!(
                        pack_message.contains("apply_pack_change must run at a settled boundary"),
                        "unexpected pack-change panic payload: {pack_message:?}",
                    );
                    assert_unchanged(game, lp);
                    ((), false)
                });

                assert!(game.common.transactions.is_empty());
                assert_unchanged(game, lp);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn boat_and_store_writes_share_one_turn_changes_feed() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::Seen);
                let at = Vec3::new(0.5, 64.0, 0.5);
                let boat = Boat::new("oak".into(), at, 0.0);
                let id = commit_next_entity_id(&mut game.server.next_entity);
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    boat.kind(),
                    [0, 0, 0, id as i32],
                    at,
                    DEFAULT_MAX_AIR,
                );
                let key = game.admit_new_boat(lp, base, ColdBase::new(), boat);
                let feed = lp.common.lv.store.turn_changes();
                assert!(feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::StoreMembership));
                assert!(feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::Boat));
                assert!(feed.pending_for(ConsumerId::Seen).iter().any(|change| {
                    change.occupant == sunrise_sim::store::occupant::ServerOccupant::Entity(key)
                        && change.new_domain == ChangeDomain::Boat
                }));
            });
        });
    }
}
