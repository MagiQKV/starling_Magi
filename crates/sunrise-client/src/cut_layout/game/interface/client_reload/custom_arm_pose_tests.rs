use crate::game::server_side::native_entity_refs::tests::with_client_game;
use mod_api::{ArmPose, ClientHost, CustomArmPose, Hooks, ModEntry};
use std::{collections::HashMap, sync::OnceLock};
use sunrise_client_gameplay::game::{ClientGame, ClientTurn};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
use sunrise_items::equipment::MAINHAND;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::{
    Mob, MobSyncedRef, MobSyncedWork, OldLiving,
    anim::{self, Poses},
    mob_synced_ref,
};
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;

struct Skillet(OnceLock<CustomArmPose>);
#[mod_api::__subscriptions]
impl Hooks for Skillet {
    fn register(&self, registrar: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        self.0
            .set(registrar.register_arm_pose("skillet:flip", false, false))
            .unwrap();
    }
    fn get_arm_pose(
        &self,
        _: &dyn ClientHost,
        _: &mut mod_api::GetArmPoseEvent<'_>,
    ) -> Option<ArmPose> {
        Some(ArmPose::Custom(*self.0.get().unwrap()))
    }
    fn arm_pose_transform(
        &self,
        _: &dyn ClientHost,
        event: &mut mod_api::ArmPoseTransformEvent<'_>,
    ) {
        assert_eq!(event.pose, *self.0.get().unwrap());
        assert!(event.humanoid.main_hand.is_some());
        if event.right_arm {
            event.angles.right = [-0.71, 0.42, 0.63];
        } else {
            event.angles.left = [-0.71, 0.42, 0.63];
        }
    }
}
fn arms(
    mob: &Mob,
    base: &EntityBase,
    old: OldLiving,
    synced: MobSyncedRef<'_>,
    models: &sunrise_client::mobs_render::ClientMobModels,
) -> [[f32; 9]; 2] {
    let mut poses = Poses::new(models.model(&mob.kind.id).unwrap());
    anim::setup(
        mob,
        base,
        synced,
        &anim::state(mob, base, synced, None, false, 0.0, old),
        &mut poses,
        &HashMap::new(),
    );
    [*poses.get("right_arm"), *poses.get("left_arm")]
}

fn admit(
    game: &mut ClientGame<'_>,
    lp: &mut ClientTurn,
    id: u32,
    mob: Mob,
    synced: &MobSyncedWork,
) -> EntityKey {
    let bounds = mob.bounds_at(Vec3::ZERO);
    let key = game.admit_object_replica(lp, id, mob.kind.type_key, Vec3::ZERO, [0.0, 0.0], bounds);
    let base = base_of(game, key);
    let mut edit = game.client.replica_store.edit();
    if let Some(mut slots) = edit.synced(ClientOccupant(key)) {
        synced.write_back(&mob, &base, &mut slots);
    }
    edit.commit();
    lp.common.lv.bodies.mobs.insert(key, mob);
    key
}

fn base_of(game: &ClientGame<'_>, key: EntityKey) -> EntityBase {
    *game.client.replica_store.view().base(key).unwrap()
}

fn model_base(mob: &Mob) -> EntityBase {
    EntityBase::new(
        mod_api::EntityId::new(1).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, 1],
        Vec3::ZERO,
        DEFAULT_MAX_AIR,
    )
}

fn arms_of(game: &ClientGame<'_>, lp: &ClientTurn, key: EntityKey) -> [[f32; 9]; 2] {
    arms(
        lp.common.lv.bodies.mobs.get(key).unwrap(),
        &base_of(game, key),
        game.client.replicas.old_living(key).unwrap(),
        mob_synced_ref(&game.client.replica_store, key).unwrap(),
        game.client_res().client_mob_models(),
    )
}

#[test]
#[ignore = "daily"]
fn registered_angles_reach_local_remote_and_humanoid_before_species_animation() {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
            lp.common.pl.inventory[lp.common.pl.selected] =
                Some(ItemStack::new("minecraft:stick", 1));
            game.tick_player_model(lp);
            let mut keys = Vec::new();
            for (id, kind) in [
                (60, game.client_res().player_type().clone().unwrap()),
                (
                    61,
                    game.res
                        .mob_types()
                        .get("minecraft:skeleton")
                        .unwrap()
                        .clone(),
                ),
                (
                    62,
                    game.res
                        .mob_types()
                        .get("minecraft:zombie")
                        .unwrap()
                        .clone(),
                ),
            ] {
                let mut mob = Mob::new(kind, 0.0);
                let mut synced = MobSyncedWork::for_mob(&mob, None);
                synced.set_aggressive(false);
                synced.set_main_hand_left(false);
                synced.set_left_handed(false);
                mob.extra
                    .set_slot_stack(MAINHAND, Some(ItemStack::new("minecraft:stick", 1)));
                keys.push(admit(game, lp, id, mob, &synced));
            }
            let baseline: Vec<_> = keys.iter().map(|&k| arms_of(game, lp, k)).collect();
            mod_platform::testing::with_mods(
                vec![ModEntry::new("skillet", Box::new(Skillet(OnceLock::new())))].into(),
                || {
                    game.extract_remote_arm_poses(lp);
                    game.extract_player_arm_pose(lp);
                    let models = game.client_res().client_mob_models();
                    let model = game.client.player_model.as_ref().unwrap();
                    let model_synced = game.client.player_model_synced.as_ref().unwrap().read();
                    for (mob, base, old, synced) in [
                        (
                            model,
                            model_base(model),
                            game.client.player_model_old.unwrap(),
                            model_synced,
                        ),
                        (
                            lp.common.lv.bodies.mobs.get(keys[0]).unwrap(),
                            base_of(game, keys[0]),
                            game.client.replicas.old_living(keys[0]).unwrap(),
                            mob_synced_ref(&game.client.replica_store, keys[0]).unwrap(),
                        ),
                        (
                            lp.common.lv.bodies.mobs.get(keys[1]).unwrap(),
                            base_of(game, keys[1]),
                            game.client.replicas.old_living(keys[1]).unwrap(),
                            mob_synced_ref(&game.client.replica_store, keys[1]).unwrap(),
                        ),
                    ] {
                        let posed = arms(mob, &base, old, synced, models);
                        let age = anim::state(mob, &base, synced, None, false, 0.0, old).age;
                        // Vanilla's arm bobbing follows the custom pose at the model's age.
                        // Mth's 65536-entry trig table differs from sin/cos by at most
                        // one sample; after the 0.05 scale that is below 0.000005.
                        let bob_x = (age * 0.067).sin() * 0.05;
                        let bob_z = (age * 0.09).cos() * 0.05 + 0.05;
                        assert!(
                            (posed[0][3] - (-0.71 + bob_x)).abs() < 0.000005,
                            "id {} main left {} age {age} poses {:?} arms {:?}",
                            base.id.get(),
                            synced.main_arm_left(),
                            mob.extra.held_arm_pose,
                            posed
                        );
                        assert!((posed[0][4] - 0.42).abs() < 1e-6);
                        assert!((posed[0][5] - (0.63 + bob_z)).abs() < 0.000005);
                    }
                    // Zombie animation is later than the base pose and overrides its arms.
                    assert_eq!(arms_of(game, lp, keys[2]), baseline[2]);
                },
            );
            game.extract_remote_arm_poses(lp);
            assert_eq!(
                keys.iter()
                    .map(|&k| arms_of(game, lp, k))
                    .collect::<Vec<_>>(),
                baseline
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn suppressed_custom_offhand_never_calls_its_transformer() {
    use std::sync::{Arc, Mutex};
    struct PosesMod {
        main: OnceLock<CustomArmPose>,
        off: OnceLock<CustomArmPose>,
        calls: Arc<Mutex<Vec<bool>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for PosesMod {
        fn register(
            &self,
            registrar: &mut dyn mod_api::Registrar,
            _: &mod_api::RegistrationContext,
        ) {
            self.main
                .set(registrar.register_arm_pose("skillet:main", false, true))
                .unwrap();
            self.off
                .set(registrar.register_arm_pose("skillet:off", false, false))
                .unwrap();
        }
        fn get_arm_pose(
            &self,
            _: &dyn ClientHost,
            event: &mut mod_api::GetArmPoseEvent<'_>,
        ) -> Option<ArmPose> {
            Some(ArmPose::Custom(
                *if event.hand == mod_api::Hand::Main {
                    self.main.get()
                } else {
                    self.off.get()
                }
                .unwrap(),
            ))
        }
        fn arm_pose_transform(
            &self,
            _: &dyn ClientHost,
            event: &mut mod_api::ArmPoseTransformEvent<'_>,
        ) {
            assert_eq!(event.pose, *self.main.get().unwrap());
            assert_eq!(event.humanoid.main_arm_pose, ArmPose::Custom(event.pose));
            assert_eq!(event.humanoid.off_arm_pose, ArmPose::Empty);
            self.calls.lock().unwrap().push(event.right_arm);
        }
    }
    with_client_game(|game| {
        game.with_here(|game, lp| {
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
            lp.common.pl.inventory[lp.common.pl.selected] =
                Some(ItemStack::new("minecraft:stick", 1));
            lp.common.pl.offhand = Some(ItemStack::new("minecraft:stick", 1));
            let calls = Arc::new(Mutex::new(Vec::new()));
            mod_platform::testing::with_mods(
                vec![ModEntry::new(
                    "skillet",
                    Box::new(PosesMod {
                        main: OnceLock::new(),
                        off: OnceLock::new(),
                        calls: calls.clone(),
                    }),
                )]
                .into(),
                || {
                    game.tick_player_model(lp);
                    game.extract_player_arm_pose(lp);
                    assert_eq!(*calls.lock().unwrap(), [true]);
                },
            );
        });
    });
}

/// `AvatarRenderer.extractRenderState` selects held poses on every draw, so the swing a
/// `get_arm_pose` listener reads is `LivingEntity.isSwinging` at that draw: for the local
/// player, a remote player and a skeleton, in both hands.
#[test]
#[ignore = "daily"]
fn held_arm_pose_reads_the_active_swing_on_every_draw() {
    use mod_api::Hand;
    use std::sync::{Arc, Mutex};
    use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;
    use sunrise_items::equipment::OFFHAND;
    use sunrise_sim::first_person_sim::{Hand as SwingHand, SwingAnimation};

    struct Watcher(Arc<Mutex<Vec<(u32, Hand, bool)>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Watcher {
        fn get_arm_pose(
            &self,
            _: &dyn ClientHost,
            event: &mut mod_api::GetArmPoseEvent<'_>,
        ) -> Option<ArmPose> {
            self.0
                .lock()
                .unwrap()
                .push((event.entity_id, event.hand, event.humanoid.is_swinging));
            None
        }
    }
    with_client_game(|game| {
        game.with_here(|game, lp| {
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
            lp.common.pl.inventory[lp.common.pl.selected] =
                Some(ItemStack::new("minecraft:stick", 1));
            lp.common.pl.offhand = Some(ItemStack::new("minecraft:stick", 1));
            game.tick_player_model(lp);
            let mut keys = Vec::new();
            for (id, kind) in [
                (60, game.client_res().player_type().clone().unwrap()),
                (
                    61,
                    game.res
                        .mob_types()
                        .get("minecraft:skeleton")
                        .unwrap()
                        .clone(),
                ),
            ] {
                let mut mob = Mob::new(kind, 0.0);
                for slot in [MAINHAND, OFFHAND] {
                    mob.extra
                        .set_slot_stack(slot, Some(ItemStack::new("minecraft:stick", 1)));
                }
                let synced = MobSyncedWork::for_mob(&mob, None);
                keys.push(admit(game, lp, id, mob, &synced));
            }
            let own = game.own_entity_id(lp) as u32;
            let seen = Arc::new(Mutex::new(Vec::new()));
            mod_platform::testing::with_mods(
                vec![ModEntry::new("watcher", Box::new(Watcher(seen.clone())))].into(),
                || {
                    let swings = |expected: bool| {
                        let mut seen = seen.lock().unwrap();
                        let mut rows: Vec<_> = seen.drain(..).collect();
                        rows.sort_by_key(|(id, hand, _)| (*id, *hand == Hand::Off));
                        let want: Vec<_> = [own, 60, 61]
                            .into_iter()
                            .flat_map(|id| {
                                [Hand::Main, Hand::Off].map(move |hand| (id, hand, expected))
                            })
                            .collect();
                        assert_eq!(rows, want);
                    };
                    game.extract_arm_poses(lp);
                    swings(false);
                    // A swing started between ticks is already seen by the next draw's extraction.
                    game.swing_hand(lp, SwingHand::Main, SwingAnimation::DEFAULT);
                    game.tick_player_model(lp);
                    let s0 = mob_synced_ref(&game.client.replica_store, keys[0]).unwrap();
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(keys[0])
                        .unwrap()
                        .swing_hand(s0, false, 6);
                    let s1 = mob_synced_ref(&game.client.replica_store, keys[1]).unwrap();
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(keys[1])
                        .unwrap()
                        .swing_hand(s1, true, 6);
                    game.extract_arm_poses(lp);
                    swings(true);
                    for (_, mob) in lp.common.lv.bodies.mobs.iter_mut() {
                        mob.ai.swinging = false;
                        mob.extra.swing_right_arm = None;
                    }
                    game.extract_remote_arm_poses(lp);
                    let mut rows = seen.lock().unwrap();
                    assert_eq!(rows.len(), 4);
                    assert!(rows.drain(..).all(|(_, _, swinging)| !swinging));
                },
            );
        });
    });
}
