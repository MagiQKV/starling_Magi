use super::tests::isolated;
use mod_api::EntityId;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::Damage;
use sunrise_sim::mobs::DamageKind;
use sunrise_sim::mobs::Mob;
use sunrise_sim::mobs::MobSyncedRef;
use sunrise_sim::mobs::MobSyncedWork;
use sunrise_sim::mobs::Who;
use sunrise_sim::mobs::mob_synced_ref;
use sunrise_sim::projectiles::Projectile;
use sunrise_sim::projectiles::ProjectileKind;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;

pub(crate) fn fixture(
    expected: Option<ItemStack>,
    run: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    fixture_with_source(expected, None, run);
}

#[allow(unused_imports)]
pub(crate) use crate::game::server_side::creatures_server::death_weapon::review_tests::fixture_with_source;

fn entity_key(lp: &ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn mob_body(lp: &ServerTurn, id: u32) -> &Mob {
    lp.common
        .lv
        .bodies
        .mobs
        .get(entity_key(lp, id).unwrap())
        .unwrap()
}

fn mob_body_mut(lp: &mut ServerTurn, id: u32) -> &mut Mob {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.mobs.get_mut(key).unwrap()
}

fn mob_synced(lp: &ServerTurn, id: u32) -> MobSyncedRef<'_> {
    mob_synced_ref(&lp.common.lv.store, entity_key(lp, id).unwrap()).unwrap()
}

fn owned_synced(lp: &ServerTurn, id: u32) -> MobSyncedWork {
    let store = &lp.common.lv.store;
    let key = entity_key(lp, id).unwrap();
    MobSyncedWork::lend(
        store.base(key).unwrap(),
        store.cold(key).unwrap(),
        store.body(key).unwrap(),
    )
    .unwrap()
}

fn base_of(lp: &ServerTurn, id: u32) -> EntityBase {
    *lp.common
        .lv
        .store
        .base(entity_key(lp, id).unwrap())
        .unwrap()
}

fn victim_base(mob: &Mob) -> EntityBase {
    EntityBase::new(
        EntityId::new(70).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, 70],
        Vec3::new(2.0, 64.0, 0.0),
        DEFAULT_MAX_AIR,
    )
}

fn admit_victim(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    mob: Mob,
) -> EntityKey {
    let base = victim_base(&mob);
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

pub(crate) fn victim(game: &sunrise_gameplay::game::ServerGame<'_>) -> Mob {
    Mob::new(
        game.res.mob_types().get("minecraft:pig").unwrap().clone(),
        0.0,
    )
}

pub(crate) fn arrow(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    weapon: Option<ItemStack>,
) -> (u32, Projectile) {
    let mut shot = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        Vec3::ZERO,
        None,
    );
    shot.arrow.as_mut().unwrap().fired_from_weapon = weapon;
    let (key, id) = game
        .add_projectile(
            lp,
            shot,
            Vec3::ZERO,
            sunrise_sim::save::Constructed::from_random(sunrise_core::random::EntityRandom::own(
                sunrise_core::random::LegacyRandom::new(0),
            )),
        )
        .unwrap();
    (
        id,
        lp.common.lv.bodies.projectiles.get(key).unwrap().clone(),
    )
}

pub(crate) fn hit(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut ServerTurn,
    shot: u32,
    projectile: &Projectile,
    amount: f32,
) -> bool {
    let mut damage = Damage::of(DamageKind::Arrow);
    let at = base_of(lp, shot).position();
    damage.from = Some([at.x, at.y, at.z]);
    game.damage_projectile_with_weapon(lp, shot, projectile, 70, amount, damage, None)
}

#[test]
#[ignore = "daily"]
fn death_weapon_immune_crossbow_cannot_replace_accepted_crossbow() {
    sunrise_gameplay::game::native_entity_refs::tests::run_with_game_stack(|| {
        if isolated() {
            return;
        }
        let mut expected = ItemStack::new("minecraft:crossbow", 1);
        expected.enchant("minecraft:piercing", 1);
        fixture(Some(expected), |game| {
            game.with_turn(|game, lp| {
                let mut target = victim(game);
                target.kind = game
                    .res
                    .mob_types()
                    .get("minecraft:sulfur_cube")
                    .unwrap()
                    .clone();
                admit_victim(game, lp, target);
                let mut first = ItemStack::new("minecraft:crossbow", 1);
                first.enchant("minecraft:piercing", 1);
                let (shot, projectile) = arrow(game, lp, Some(first));
                assert!(hit(game, lp, shot, &projectile, 1.0));
                let target = mob_body_mut(lp, 70);
                let committed = target.last_damage.unwrap();
                target.extra.set_body(Some("minecraft:stone".into()));
                let (shot, projectile) = arrow(game, lp, Some(ItemStack::new("minecraft:bow", 1)));
                assert!(hit(game, lp, shot, &projectile, 2.0));
                let dead = mob_body(lp, 70).clone();
                assert_eq!(dead.last_damage.unwrap().1, committed.1);
                let mut dead_synced = owned_synced(lp, 70);
                dead_synced.set_health(0.0);
                let base = base_of(lp, 70);
                game.mob_die(lp, &dead, &base, dead_synced.read());
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn death_weapon_refused_crossbow_cannot_replace_accepted_longbow() {
    sunrise_gameplay::game::native_entity_refs::tests::run_with_game_stack(|| {
        if isolated() {
            return;
        }
        let mut bow = ItemStack::new("minecraft:bow", 1);
        bow.enchant("minecraft:power", 2);
        bow.data_mut()
            .set_loot_name("minecraft:custom_name", &serde_json::json!("Longbow"));
        fixture(Some(bow.clone()), |game| {
            game.with_turn(|game, lp| {
                let new_victim = victim(game);
                admit_victim(game, lp, new_victim);
                let (shot, first) = arrow(game, lp, Some(bow));
                assert!(hit(game, lp, shot, &first, 100.0));
                let victim = mob_body(lp, 70);
                assert_eq!(mob_synced(lp, 70).health(), 0.0);
                assert!(victim.invulnerable > 0);
                let committed = victim.last_damage;
                let (second_shot, second) =
                    arrow(game, lp, Some(ItemStack::new("minecraft:crossbow", 1)));
                // Damage calculation must not capture; the subsequent hit is refused.
                let mut attempted = second.clone();
                game.shot_damage(
                    lp,
                    second_shot,
                    &mut attempted,
                    Some("minecraft:pig"),
                    Who::Mob(70),
                    &mut sunrise_core::random::EntityRandom::own(
                        sunrise_core::random::LegacyRandom::new(0),
                    ),
                );
                assert!(!hit(game, lp, second_shot, &second, 1.0));
                let dead = mob_body(lp, 70);
                assert_eq!(dead.last_damage.unwrap().1, committed.unwrap().1);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn death_weapon_dispenser_arrow_without_recorded_weapon_is_none() {
    if isolated() {
        return;
    }
    fixture(None, |game| {
        game.with_turn(|game, lp| {
            let new_victim = victim(game);
            admit_victim(game, lp, new_victim);
            // First accept a recorded weapon, then accept an unrecorded arrow after cooldown.
            let (shot, projectile) = arrow(game, lp, Some(ItemStack::new("minecraft:bow", 1)));
            assert!(hit(game, lp, shot, &projectile, 1.0));
            mob_body_mut(lp, 70).invulnerable = 0;
            let victim_key = entity_key(lp, 70).unwrap();
            game.with_mob_turn(lp, victim_key, |t| t.base.tick_count += 1)
                .unwrap();
            let (shot, projectile) = arrow(game, lp, None);
            assert!(hit(game, lp, shot, &projectile, 100.0));
        });
    });
}

pub(crate) fn player(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    lp.common
        .pl
        .player
        .set_live(sunrise_sim::motion::PlayerMotion::new(
            game.motion,
            Vec3::ZERO,
        ));
    sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(game, lp, 11, 123);
}
#[test]
#[ignore = "daily"]
fn death_weapon_riptide_iii_uses_spin_trident() {
    sunrise_gameplay::game::native_entity_refs::tests::run_with_game_stack(|| {
        if isolated() {
            return;
        }
        let mut trident = ItemStack::new("minecraft:trident", 1);
        trident.enchant("minecraft:riptide", 3);
        fixture(Some(trident.clone()), |game| {
            game.with_turn(|game, lp| {
                player(game, lp);
                lp.common.pl.inventory[lp.common.pl.selected] =
                    Some(ItemStack::new("minecraft:diamond_sword", 1));
                let motion = lp.common.pl.player.as_mut().unwrap();
                motion.auto_spin_attack_ticks = 20;
                motion.auto_spin_attack_item = Some(trident);
                let mut dead = victim(game);
                dead.last_damage = Some((Damage::player([0.0; 3]), 0));
                dead.ai.last_hurt_by_player = 100;
                let mut dead_synced = MobSyncedWork::for_mob(&dead, None);
                dead_synced.set_health(0.0);
                game.remember_mob_player_credit(lp, 70);
                let base = victim_base(&dead);
                game.mob_die(lp, &dead, &base, dead_synced.read());
            });
        });
    });
}
#[test]
#[ignore = "daily"]
fn death_weapon_harming_potion_does_not_read_thrower_sword() {
    use sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases;
    if run_fresh_cases(
        "cut_layout::game::creatures::death_weapon::review_tests::death_weapon_harming_potion_does_not_read_thrower_sword",
        "SUNRISE_DEATH_WEAPON_POTION_CHILD",
        &["harming_potion"],
    ) {
        return;
    }
    fixture_with_source(None, Some(("minecraft:indirect_magic", 11)), |game| {
        game.with_turn(|game, lp| {
            player(game, lp);
            lp.common.pl.inventory[lp.common.pl.selected] =
                Some(ItemStack::new("minecraft:diamond_sword", 1));
            let target = victim(game);
            let at = victim_base(&target).position();
            let mut target_synced = MobSyncedWork::for_mob(&target, None);
            target_synced.set_health(1.0);
            game.admit_new_mob_with_synced(
                lp,
                victim_base(&target),
                ColdBase::new(),
                target,
                &target_synced,
            );
            let mut potion = ItemStack::new("minecraft:splash_potion", 1);
            potion.data_mut().potion = Some("minecraft:harming".into());
            let owner = game.potion_owner(lp, Some(Who::Player));
            game.splash(
                lp,
                &potion,
                at,
                Some(at),
                None,
                3,
                0,
                &owner,
                true,
                Vec3::ZERO,
            );
            let dead = mob_body(lp, 70);
            assert_eq!(mob_synced(lp, 70).health(), 0.0);
            assert_eq!(dead.last_direct, Some("minecraft:splash_potion"));
        });
    });
}

#[test]
#[ignore = "daily"]
fn death_weapon_different_killing_source_discards_projectile() {
    if isolated() {
        return;
    }
    fixture(None, |game| {
        game.with_turn(|game, lp| {
            let new_victim = victim(game);
            admit_victim(game, lp, new_victim);
            let (shot, projectile) = arrow(game, lp, Some(ItemStack::new("minecraft:bow", 1)));
            assert!(hit(game, lp, shot, &projectile, 1.0));
            assert!(mob_body(lp, 70).accepted_hit.is_some());
            let mut dead = mob_body(lp, 70).clone();
            dead.last_damage = Some((
                Damage::of(DamageKind::Fall),
                i64::from(base_of(lp, 70).tick_count) + 1,
            ));
            let mut dead_synced = owned_synced(lp, 70);
            dead_synced.set_health(0.0);
            let base = base_of(lp, 70);
            game.mob_die(lp, &dead, &base, dead_synced.read());
            assert!(mob_body(lp, 70).accepted_hit.is_none());
        });
    });
}

#[test]
#[ignore = "daily"]
fn death_weapon_without_subscriber_does_not_capture() {
    if isolated() {
        return;
    }
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            mod_platform::testing::with_mods(Vec::<mod_api::ModEntry>::new().into(), || {
                let new_victim = victim(game);
                admit_victim(game, lp, new_victim);
                let (shot, projectile) = arrow(game, lp, Some(ItemStack::new("minecraft:bow", 1)));
                assert!(hit(game, lp, shot, &projectile, 1.0));
                assert!(mob_body(lp, 70).accepted_hit.is_none());
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn death_weapon_removal_clears_capture_and_vehicle_transfer_keeps_its_owner() {
    if isolated() {
        return;
    }
    fixture(None, |game| {
        game.with_turn(|game, lp| {
            for transfer in [false, true] {
                if let Some(old) = game.entity(lp, 70) {
                    assert!(game.entity_remove(lp, old, mod_api::RemovalReason::Discarded));
                    game.native_removals_flush(lp);
                }
                let new_victim = victim(game);
                admit_victim(game, lp, new_victim);
                let (shot, projectile) = arrow(game, lp, Some(ItemStack::new("minecraft:bow", 1)));
                assert!(hit(game, lp, shot, &projectile, 1.0));
                assert!(mob_body(lp, 70).accepted_hit.is_some());
                if transfer {
                    let mut state = game.take_transferred_entity_state(lp, 70);
                    game.detach_entity(lp, 70);
                    assert!(
                        mob_body(lp, 70).accepted_hit.is_none(),
                        "the transfer token took ownership"
                    );
                    mob_body_mut(lp, 70).last_damage = None;
                    let synced = owned_synced(lp, 70);
                    state.restore_mob(mob_body_mut(lp, 70), &synced);
                    assert!(
                        mob_body(lp, 70)
                            .accepted_hit
                            .as_ref()
                            .unwrap()
                            .belongs_to(mob_body(lp, 70).last_damage)
                    );
                    game.adopt_transferred_entity_state(lp, 70, state);
                } else {
                    game.forget_entity(lp, 70);
                }
                assert_eq!(mob_body(lp, 70).accepted_hit.is_some(), transfer);
            }
            let dead = victim(game);
            let mut dead_synced = MobSyncedWork::for_mob(&dead, None);
            dead_synced.set_health(0.0);
            let base = victim_base(&dead);
            game.mob_die(lp, &dead, &base, dead_synced.read());
        });
    });
}

#[test]
#[ignore = "daily"]
fn death_weapon_same_tick_stronger_arrow_replaces_weapon() {
    sunrise_gameplay::game::native_entity_refs::tests::run_with_game_stack(|| {
        if isolated() {
            return;
        }
        let expected = ItemStack::new("minecraft:bow", 1);
        fixture(Some(expected.clone()), |game| {
            game.with_turn(|game, lp| {
                let new_victim = victim(game);
                admit_victim(game, lp, new_victim);
                let (shot, projectile) =
                    arrow(game, lp, Some(ItemStack::new("minecraft:crossbow", 1)));
                assert!(hit(game, lp, shot, &projectile, 1.0));
                let first = mob_body(lp, 70).last_damage;
                let (shot, projectile) = arrow(game, lp, Some(expected.clone()));
                assert!(hit(game, lp, shot, &projectile, 2.0));
                let dead = mob_body(lp, 70).clone();
                assert_eq!(
                    dead.last_damage, first,
                    "equal source values still commit a new hit"
                );
                assert_eq!(
                    dead.accepted_hit.as_ref().unwrap().weapon,
                    Some(expected.clone())
                );
                let mut dead_synced = owned_synced(lp, 70);
                dead_synced.set_health(0.0);
                let base = base_of(lp, 70);
                game.mob_die(lp, &dead, &base, dead_synced.read());
            });
        });
    });
}
