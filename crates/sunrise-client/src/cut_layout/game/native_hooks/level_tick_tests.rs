#![cfg(test)]

#[cfg(test)]
mod tests {
    use mod_api::{Hooks, HostSide, LevelTickPreEvent, ModEntry};
    #[cfg(feature = "client")]
    use mod_api::{LevelRef, LevelTickPostEvent};
    use std::sync::{Arc, Mutex};
    #[cfg(feature = "client")]
    use sunrise_client::level_loading::Reason;
    #[cfg(feature = "client")]
    use sunrise_client_gameplay::game::client_side::remote_client::session_state::RemoteDimensionEntry;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_hooks::base::GameHooks;
    #[cfg(feature = "client")]
    use sunrise_protocol::{connection::Pipe, packets::play::SpawnInfo};
    #[cfg(feature = "client")]
    use {
        crate::game::server_side::native_entity_refs::tests::with_client_game,
        sunrise_gameplay_common::game::native_lifecycle_common::NativeLifecycle,
    };

    #[test]
    #[ignore = "daily"]
    fn server_hook_resolves_uuid_only_while_the_entity_is_in_its_active_level() {
        use mod_api::{EntityId, EntityUuid};
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::mobs::Mob;
        use sunrise_sim::store::{
            base::{DEFAULT_MAX_AIR, EntityBase},
            cold::ColdBase,
        };
        use {
            sunrise_gameplay::game::native_entity_refs::tests::with_resident_game,
            sunrise_gameplay_common::game::Dim,
        };

        const UUID: EntityUuid = EntityUuid(0x0123_4567_89ab_cdef_1020_3040_ffff_ffff);

        type Hit = Option<(u32, [f64; 3])>;

        struct Lookup(Arc<Mutex<Vec<Hit>>>);

        #[mod_api::__subscriptions]
        impl Hooks for Lookup {
            fn level_tick_pre(&self, host: HostSide, event: &mut LevelTickPreEvent) {
                let HostSide::Server(host) = host else {
                    return;
                };
                let level = event.level;
                assert_eq!(level.entity_by_uuid(host, EntityUuid(u128::MAX)), None);
                let hit = level
                    .entity_by_uuid(host, UUID)
                    .map(|entity| (entity.id().get(), entity.position(host).unwrap()));
                self.0.lock().unwrap().push(hit);
            }
        }

        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "uuid_lookup",
            Box::new(Lookup(heard.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                    for (id, uuid, pos) in [
                        (
                            91,
                            [0x0123_4567, 0x89ab_cdefu32 as i32, 0x1020_3040, -1],
                            Vec3::new(3.5, 70.0, 5.5),
                        ),
                        (92, [0, 0, 0, 92], Vec3::ZERO),
                    ] {
                        let mob = Mob::new(kind.clone(), 0.0);
                        let base = EntityBase::new(
                            EntityId::new(id).unwrap(),
                            mob.kind.type_key,
                            uuid,
                            pos,
                            DEFAULT_MAX_AIR,
                        );
                        game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    }
                    let home = game.level(lp, "minecraft:overworld").unwrap();

                    let live_before = lp.common.lv.store.live_count();
                    game.native_level_tick_pre(lp, home);
                    assert_eq!(lp.common.lv.store.live_count(), live_before);

                    game.set_root_dim(lp, Dim::Nether).unwrap();
                    let nether = game.level(lp, "minecraft:the_nether").unwrap();
                    let live_before = lp.common.lv.store.live_count();
                    game.native_level_tick_pre(lp, nether);
                    assert_eq!(lp.common.lv.dim(), Dim::Nether);
                    assert_eq!(lp.common.lv.store.live_count(), live_before);

                    game.set_root_dim(lp, Dim::Overworld).unwrap();
                    let key = lp
                        .common
                        .lv
                        .store
                        .by_id(EntityId::new(91).unwrap())
                        .unwrap()
                        .entity_key()
                        .unwrap();
                    let taken = lp.common.lv.bodies.mobs.remove(key).unwrap();
                    game.native_level_tick_pre(lp, home);
                    lp.common.lv.bodies.mobs.insert(key, taken);
                    game.native_level_tick_pre(lp, home);
                    lp.common.lv.bodies.mobs.remove(key);
                    let live_before = lp.common.lv.store.live_count();
                    game.native_level_tick_pre(lp, home);
                    assert_eq!(lp.common.lv.store.live_count(), live_before);

                    assert_eq!(
                        *heard.lock().unwrap(),
                        [
                            Some((91, [3.5, 70.0, 5.5])),
                            None,
                            None,
                            Some((91, [3.5, 70.0, 5.5])),
                            None,
                        ]
                    );
                });
            });
        });
    }

    #[cfg(feature = "client")]
    struct Moments(Arc<Mutex<Vec<(&'static str, LevelRef, Option<i64>)>>>);
    #[cfg(feature = "client")]
    #[mod_api::__subscriptions]
    impl Hooks for Moments {
        fn level_tick_pre(&self, host: HostSide, event: &mut LevelTickPreEvent) {
            let time = match host {
                HostSide::Client(h) => event.level.game_time(h),
                HostSide::Server(h) => event.level.game_time(h),
            };
            self.0.lock().unwrap().push(("pre", event.level, time));
        }
        fn level_tick_post(&self, host: HostSide, event: &mut LevelTickPostEvent) {
            let time = match host {
                HostSide::Client(h) => event.level.game_time(h),
                HostSide::Server(h) => event.level.game_time(h),
            };
            self.0.lock().unwrap().push(("post", event.level, time));
        }
    }

    /// One pre then one post for each client level tick, naming the level in
    /// place, and nothing before a tick or for a client with no level.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn client_level_tick_fires_pre_then_post_around_each_tick() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("moments", Box::new(Moments(heard.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    game.native_lifecycle = NativeLifecycle::default();
                    let (client, _server) = Pipe::pair();
                    game.connect_local(lp, client, "LevelTickTest").unwrap();
                    game.tick_remote_level(lp).unwrap();
                    assert!(heard.lock().unwrap().is_empty(), "no level means no event");
                    let spawn = SpawnInfo {
                        dimension_type: 0,
                        dimension: "minecraft:overworld".into(),
                        seed: 0,
                        game_type: 1,
                        previous_game_type: None,
                        debug: false,
                        flat: true,
                        last_death: None,
                        portal_cooldown: 0,
                        sea_level: 63,
                    };
                    game.enter_remote_dimension(
                        lp,
                        &spawn,
                        RemoteDimensionEntry::Login,
                        Reason::Other,
                    );
                    game.client.remote.as_mut().unwrap().logged_in = true;
                    let level = game.level(lp, "minecraft:overworld").unwrap();

                    // Login alone is no tick, and neither is a level with no tick.
                    assert!(heard.lock().unwrap().is_empty());

                    let before = game.level_data.game_time;
                    game.tick_remote_level(lp).unwrap();
                    let after = game.level_data.game_time;
                    assert_eq!(after, before + 1, "the tick advanced the world's time");
                    assert_eq!(
                        *heard.lock().unwrap(),
                        [("pre", level, Some(before)), ("post", level, Some(after))],
                        "the level's own work ran between them"
                    );

                    heard.lock().unwrap().clear();
                    game.tick_remote_level(lp).unwrap();
                    assert_eq!(
                        *heard.lock().unwrap(),
                        [
                            ("pre", level, Some(after)),
                            ("post", level, Some(after + 1))
                        ]
                    );
                    heard.lock().unwrap().clear();
                    let failed =
                        game.tick_remote_level_with(lp, |_, _lp| Err("failed tick body".into()));
                    assert!(failed.is_err());
                    assert_eq!(
                        *heard.lock().unwrap(),
                        [("pre", level, Some(after + 1))],
                        "failed ticks have no post event"
                    );
                    heard.lock().unwrap().clear();
                    let mut second = spawn.clone();
                    second.dimension = "minecraft:the_nether".into();
                    game.enter_remote_dimension(
                        lp,
                        &second,
                        RemoteDimensionEntry::Login,
                        Reason::Other,
                    );
                    let other = game.level(lp, "minecraft:the_nether").unwrap();
                    assert_ne!(level, other);
                    game.tick_remote_level(lp).unwrap();
                    let moments = heard.lock().unwrap();
                    assert_eq!(moments.len(), 2);
                    assert_eq!((moments[0].1, moments[1].1), (other, other));
                });
            });
        });
    }
}
