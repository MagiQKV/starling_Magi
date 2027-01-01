//! A target listener can choose a different real guest within a mob tick.
use mod_api::{EntityId, EntityRef, Incarnation, LivingRef};
use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_sim::mobs::Mob;
use sunrise_sim::mobs::Who;
use sunrise_sim::mobs::{
    MobEvent, MobRead, MobSyncedWork, TargetChange,
    player_selection::{PlayerSelection, TickPlayer},
};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};

struct Redirect(Arc<Mutex<Option<LivingRef>>>);

#[mod_api::__subscriptions]
impl mod_api::Hooks for Redirect {
    fn living_change_target(
        &self,
        _host: &dyn mod_api::Host,
        event: &mut mod_api::LivingChangeTargetEvent<'_>,
    ) -> mod_api::Flow {
        *event.new_target = *self.0.lock().unwrap();
        mod_api::Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn redirect_to_another_guest_switches_view_and_tags_subsequent_events() {
    let redirect = Arc::new(Mutex::new(None));
    let mods = vec![mod_api::ModEntry::new(
        "redirect",
        Box::new(Redirect(redirect.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                use {
                    sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan,
                    sunrise_gameplay_common::game::server_side::native_item_places::tests::guest,
                };

                open_to_lan(game, lp);
                for conn in [12, 13] {
                    let mut placed = guest(conn);
                    placed.loaded = true;
                    placed.player = sunrise_sim::lan::PlayerSlab::allocate(
                        &mut game.server.players,
                        sunrise_sim::lan::ActorIdentity {
                            conn: placed.conn,
                            uuid: placed.uuid,
                            entity_id: placed.entity_id,
                            fake: placed.is_fake(),
                            name: placed.name.as_str().into(),
                        },
                    )
                    .unwrap();
                    let server = &mut game.server;
                    server
                        .lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .push(placed, &mut server.players);
                }
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let fake = game.fake_player(lp, level, 999, "fake").unwrap();
                let fake_target = LivingRef::new(game.player_body(lp, fake).unwrap().entity());
                let epoch = game.native_lifecycle.epoch().unwrap();
                let first_id = 31;
                let second_id = 32;
                let second = LivingRef::new(game.entity(lp, second_id).unwrap());
                let views = game.lan_guest_views(lp);
                let players = views
                    .into_iter()
                    .filter_map(|(conn, mut view)| {
                        if conn != 12 && conn != 13 {
                            return None;
                        }
                        let (_, entity_id) = game.guest_identity(conn)?;
                        view.position = Vec3::new(f64::from(conn), 64.0, 0.0);
                        Some(TickPlayer {
                            entity_id,
                            connection: Some(conn),
                            view,
                        })
                    })
                    .collect();
                let selection = PlayerSelection::new(players, Some(first_id)).unwrap();
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mut actor = Mob::new(kind, 0.0);
                let mut actor_base = EntityBase::new(
                    EntityId::new(9001).unwrap(),
                    actor.kind.type_key,
                    [0, 0, 0, 9001],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                let mut other = Mob::new(actor.kind.clone(), 0.0);
                other.ai.target = Some(Who::Player);
                let other_base = EntityBase::new(
                    EntityId::new(9002).unwrap(),
                    other.kind.type_key,
                    [0, 0, 0, 9002],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                let actor_synced = MobSyncedWork::for_mob(&actor, None);
                let other_synced = MobSyncedWork::for_mob(&other, None);
                let other_key = game.admit_new_mob(
                    lp,
                    other_base,
                    sunrise_sim::store::cold::ColdBase::new(),
                    other.clone(),
                );
                let other_base = *lp.common.lv.store.base(other_key).unwrap();
                lp.common.lv.bodies.ensure_living_mut(other_key).selected =
                    game.server.lan.as_ref().unwrap().hub.conn_incarnation(12);
                let at = sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let mut world = at.mob_world_base(&[]);
                world.goal_host = Some(&at);
                world.player_selection = Some(&selection);

                let before = world.route_player_event(MobEvent::AttackPlayer(1.0, [0.0; 3], None));
                assert!(matches!(before, MobEvent::AttackPlayer(..)));
                *redirect.lock().unwrap() = Some(second);
                assert_eq!(
                    game.native_mob_change_target_in_tick(
                        lp,
                        &mut actor,
                        &mut actor_base,
                        actor_synced.read(),
                        &world,
                        false,
                        Some(Who::Player)
                    ),
                    TargetChange::Set(Some(Who::Player))
                );
                assert_eq!(world.selected_player_identity().unwrap().1, second_id);
                assert_eq!(world.selected_player().unwrap().position.x, 13.0);
                assert_eq!(
                    sunrise_sim::mobs::part_goals::GoalHost::mob_target(
                        &at,
                        MobRead {
                            mob: &other,
                            base: &other_base,
                            synced: other_synced.read(),
                        },
                        MobRead {
                            mob: &actor,
                            base: &actor_base,
                            synced: actor_synced.read(),
                        },
                        &world
                    ),
                    Some(LivingRef::new(game.entity(lp, first_id).unwrap()))
                );
                let after = world.route_player_event(MobEvent::AttackPlayer(1.0, [0.0; 3], None));
                assert!(
                    matches!(after, MobEvent::ForPlayer { conn: Some(13), event }
                if matches!(*event, MobEvent::AttackPlayer(..)))
                );

                for invalid in [
                    fake_target,
                    LivingRef::new(EntityRef::new(
                        epoch,
                        EntityId::new(99999).unwrap(),
                        Incarnation::ENTITY,
                    )),
                ] {
                    *redirect.lock().unwrap() = Some(invalid);
                    assert_eq!(
                        game.native_mob_change_target_in_tick(
                            lp,
                            &mut actor,
                            &mut actor_base,
                            actor_synced.read(),
                            &world,
                            false,
                            Some(Who::Player)
                        ),
                        TargetChange::Keep
                    );
                    assert_eq!(world.selected_player_identity().unwrap().1, second_id);
                }
            })
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
