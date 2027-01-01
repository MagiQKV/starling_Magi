//! `WitherBoss.hurtServer` and `Shulker.hurtServer` inspect the direct AbstractArrow,
//! not the damage type: ThrownTrident extends AbstractArrow but /damage does not.
use mod_api::{
    EntityId, Flow, HitHost, Hooks, HurtSource, LivingDeathEvent, LivingIncomingDamageEvent,
    ModEntry, ServerHost,
};
use std::sync::{Arc, Mutex};
use sunrise_core::{
    geometry::Vec3,
    nbt::Tag,
    random::{EntityRandom, LegacyRandom},
};
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay::game::server_side::ServerAt;
use sunrise_gameplay_common::game::api_values::TryIntoApi;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    mobs::Mob,
    projectiles::{Projectile, ProjectileKind},
    store::{
        base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    },
};

#[derive(Clone, Debug, PartialEq)]
pub(in crate::game) struct Hit {
    pub(in crate::game) entity: u32,
    pub(in crate::game) damage_type: String,
    pub(in crate::game) causing: i32,
    pub(in crate::game) direct: i32,
    pub(in crate::game) position: Option<[f64; 3]>,
    pub(in crate::game) weapon: Option<mod_api::ItemStack>,
}
impl Hit {
    pub(crate) fn new(
        entity: u32,
        source: &HurtSource<'_>,
        weapon: Option<&mod_api::ItemStack>,
    ) -> Self {
        Self {
            entity,
            damage_type: source.damage_type.into(),
            causing: source.causing,
            direct: source.direct,
            position: source.position,
            weapon: weapon.cloned(),
        }
    }
}
#[derive(Default)]
pub(crate) struct Seen {
    pub(in crate::game) incoming: Vec<Hit>,
    pub(in crate::game) deaths: Vec<Hit>,
}
pub(crate) struct Probe(pub(crate) Arc<Mutex<Seen>>);
#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn living_incoming_damage(
        &self,
        _: &mut dyn HitHost,
        event: &mut LivingIncomingDamageEvent<'_>,
    ) -> Flow {
        self.0.lock().unwrap().incoming.push(Hit::new(
            event.entity as u32,
            event.source,
            event
                .weapon
                .and_then(mod_api::ItemStackView::project)
                .as_ref(),
        ));
        Flow::Continue
    }
    fn living_death(&self, _: &mut dyn ServerHost, event: &mut LivingDeathEvent<'_>) -> Flow {
        self.0
            .lock()
            .unwrap()
            .deaths
            .push(Hit::new(event.entity, event.source, event.weapon));
        Flow::Continue
    }
}
#[allow(unused_imports)]
pub(crate) use crate::game::server_side::native_hooks_server::trident_family_tests::fixture;

/// The live entity `id` names in this level.
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(EntityId::new(id)?)
        .and_then(|occupant| occupant.entity_key())
}

fn live_health(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> f32 {
    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, id).unwrap())
        .unwrap()
        .health()
}

pub(crate) fn victim(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    name: &str,
) -> f32 {
    let kind = game.res.mob_types().get(name).unwrap().clone();
    let mut mob = Mob::new(kind, 0.0);
    mob.persistent = true;
    mob.extra.counter = 0;
    let health = if name == "minecraft:wither" {
        mob.attrs.max_health / 2.0
    } else {
        mob.attrs.max_health
    };
    let mut base = EntityBase::new(
        EntityId::new(41).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, 41],
        Vec3::new(6.0, 80.0, 4.5),
        DEFAULT_MAX_AIR,
    );
    base.flags.set(BaseFlags::ON_GROUND, true);
    let key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
    game.with_mob_synced(lp, key, |w| {
        w.set_no_ai(true);
        w.set_health(health);
    });
    health
}
pub(crate) fn weapon() -> ItemStack {
    let mut stack = ItemStack::new("minecraft:trident", 1);
    stack.damage = 7;
    stack.data_mut().set_other(
        "minecraft:custom_data",
        Some(Tag::compound([("trident_family_marker", Tag::Int(3414))])),
    );
    stack.data_mut().set_other(
        "minecraft:custom_name",
        Some(Tag::String("Thrown weapon".into())),
    );
    stack
}
pub(crate) fn throw_player(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> (u32, ItemStack) {
    let selected = lp.common.pl.selected;
    lp.common.pl.inventory[selected] = Some(weapon());
    game.release_trident(lp, 10);
    assert_eq!(
        lp.common.lv.bodies.tridents.iter().len(),
        1,
        "TridentItem.releaseUsing spawned the projectile"
    );
    let key = lp
        .common
        .lv
        .bodies
        .tridents
        .iter()
        .next()
        .map(|(key, _)| key)
        .unwrap();
    pose(
        game,
        lp,
        key,
        Vec3::new(4.5, 80.5, 4.5),
        Vec3::new(4.0, 0.0, 0.0),
    );
    let shot = lp.common.lv.bodies.tridents.get_mut(key).unwrap();
    shot.previous = Vec3::new(4.5, 80.5, 4.5);
    let stack = shot.stack.clone();
    (lp.common.lv.store.base(key).unwrap().id.get(), stack)
}

/// Puts the entity `key` at `at`, moving at `velocity`.
fn pose(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    key: EntityKey,
    at: Vec3,
    velocity: Vec3,
) {
    let id = lp.common.lv.store.base(key).unwrap().id.get();
    let entity = game.entity(lp, id).unwrap();
    entity
        .set_pos(
            &mut ServerAt {
                g: &mut *game,
                lp: &mut *lp,
            },
            [at.x, at.y, at.z],
        )
        .unwrap();
    entity
        .set_delta_movement(
            &mut ServerAt {
                g: &mut *game,
                lp: &mut *lp,
            },
            [velocity.x, velocity.y, velocity.z],
        )
        .unwrap();
}
pub(crate) fn throw_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> (u32, ItemStack) {
    // A non-undead owner ensures WitherBoss's separate WITHER_FRIENDS filter
    // cannot hide a missing direct-projectile immunity.
    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
    let mut owner = Mob::new(kind, 0.0);
    owner.persistent = true;
    let base = EntityBase::new(
        EntityId::new(42).unwrap(),
        owner.kind.type_key,
        [0, 0, 0, 42],
        Vec3::new(1.0, 80.0, 1.0),
        DEFAULT_MAX_AIR,
    );
    let owner_key = game.admit_new_mob(lp, base, ColdBase::new(), owner);
    game.with_mob_synced(lp, owner_key, |w| w.set_no_ai(true));
    let stack = weapon();
    let at = Vec3::new(4.5, 80.5, 4.5);
    let mut own =
        sunrise_sim::save::Constructed::from_random(EntityRandom::own(LegacyRandom::new(0)));
    let (mut base, mut shot) = game.new_trident(lp, at, stack.clone(), &mut own);
    shot.set_owner_uuid(Some([0, 0, 0, 42]));
    shot.previous = at;
    base.velocity = Vec3::new(4.0, 0.0, 0.0);
    let id = base.id.get();
    game.spawn_trident(lp, base, shot, own.random).unwrap();
    (id, stack)
}
pub(crate) fn step(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    let keys: Vec<EntityKey> = lp
        .common
        .lv
        .bodies
        .tridents
        .iter()
        .map(|(key, _)| key)
        .collect();
    for key in keys {
        game.tick_trident_body(lp, key).unwrap();
    }
}

#[test]
#[ignore = "daily"]
fn player_thrown_trident_is_refused_by_powered_wither_and_closed_shulker() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::trident_family_tests::player_thrown_trident_is_refused_by_powered_wither_and_closed_shulker",
        || {
            for kind in ["minecraft:wither", "minecraft:shulker"] {
                fixture(|game, seen| {
                    game.with_turn(|game, lp| {
                        let health = victim(game, lp, kind);
                        let (trident, _) = throw_player(game, lp);
                        step(game, lp);
                        assert_eq!(live_health(lp, 41), health, "{kind}");
                        assert!(
                            lp.common
                                .lv
                                .store
                                .base(entity_key(lp, trident).unwrap())
                                .unwrap()
                                .velocity
                                .x
                                < 0.0,
                            "a real collision bounced the trident"
                        );
                        let seen = seen.lock().unwrap();
                        assert!(
                            seen.incoming.is_empty(),
                            "species immunity precedes incoming damage"
                        );
                        assert!(seen.deaths.is_empty());
                    });
                });
            }
        },
    );
}

#[test]
#[ignore = "daily"]
fn mob_thrown_trident_is_refused_by_powered_wither_and_closed_shulker() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::trident_family_tests::mob_thrown_trident_is_refused_by_powered_wither_and_closed_shulker",
        || {
            for kind in ["minecraft:wither", "minecraft:shulker"] {
                fixture(|game, seen| {
                    game.with_turn(|game, lp| {
                        let health = victim(game, lp, kind);
                        let (projectile, _) = throw_mob(game, lp);
                        step(game, lp);
                        assert_eq!(live_health(lp, 41), health, "{kind}");
                        assert!(
                            lp.common
                                .lv
                                .store
                                .base(entity_key(lp, projectile).unwrap())
                                .unwrap()
                                .velocity
                                .x
                                < 0.0,
                            "a real collision bounced the trident"
                        );
                        let seen = seen.lock().unwrap();
                        assert!(seen.incoming.is_empty());
                        assert!(seen.deaths.is_empty());
                    });
                });
            }
        },
    );
}

#[test]
#[ignore = "daily"]
fn accepted_player_and_mob_tridents_keep_type_entities_position_and_full_weapon() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::trident_family_tests::accepted_player_and_mob_tridents_keep_type_entities_position_and_full_weapon",
        || {
            for player in [true, false] {
                fixture(|game, seen| {
                    game.with_turn(|game, lp| {
                        victim(game, lp, "minecraft:cow");
                        game.with_mob_synced(lp, entity_key(lp, 41).unwrap(), |w| {
                            w.set_health(1.0)
                        });
                        let (id, stack) = if player {
                            throw_player(game, lp)
                        } else {
                            throw_mob(game, lp)
                        };
                        let expected = stack.try_into_api().unwrap();
                        let selected = lp.common.pl.selected;
                        lp.common.pl.inventory[selected] =
                            Some(ItemStack::new("minecraft:stick", 1));
                        step(game, lp);
                        assert!(live_health(lp, 41) <= 0.0);
                        game.tick_creature_entities(lp).unwrap();
                        let seen = seen.lock().unwrap();
                        assert_eq!(seen.incoming.len(), 1);
                        assert_eq!(seen.deaths, seen.incoming);
                        let hit = &seen.deaths[0];
                        assert_eq!(hit.entity, 41);
                        assert_eq!(hit.damage_type, "minecraft:trident");
                        assert_eq!(hit.causing, if player { 11 } else { 42 });
                        assert_eq!(hit.direct, id as i32);
                        assert!(hit.position.is_some());
                        assert_eq!(hit.weapon.as_ref(), Some(&expected));
                        assert!(expected.components().is_some());
                    });
                });
            }
        },
    );
}

#[test]
#[ignore = "daily"]
fn type_only_damage_trident_and_arrow_are_not_direct_abstract_arrows() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::trident_family_tests::type_only_damage_trident_and_arrow_are_not_direct_abstract_arrows",
        || {
            for kind in ["minecraft:wither", "minecraft:shulker"] {
                for source in ["minecraft:trident", "minecraft:arrow"] {
                    fixture(|game, seen| {
                        game.with_turn(|game, lp| {
                            let health = victim(game, lp, kind);
                            assert!(game.run_command(
                                lp,
                                &format!("damage @e[type={kind},limit=1] 2 {source}")
                            ));
                            assert!(
                                live_health(lp, 41) < health,
                                "{kind} accepts type-only {source}"
                            );
                            let seen = seen.lock().unwrap();
                            assert_eq!(seen.incoming.len(), 1);
                            let hit = &seen.incoming[0];
                            assert_eq!(hit.damage_type, source);
                            assert_eq!((hit.causing, hit.direct), (0, 0));
                            assert_eq!(hit.position, None);
                            assert_eq!(hit.weapon, None);
                        });
                    });
                }
            }
        },
    );
}

#[test]
#[ignore = "daily"]
fn actual_arrows_still_bounce_off_powered_wither_and_closed_shulker() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::trident_family_tests::actual_arrows_still_bounce_off_powered_wither_and_closed_shulker",
        || {
            for kind in ["minecraft:wither", "minecraft:shulker"] {
                fixture(|game, seen| {
                    game.with_turn(|game, lp| {
                        let health = victim(game, lp, kind);
                        let bow = ItemStack::new("minecraft:bow", 1);
                        let selected = lp.common.pl.selected;
                        lp.common.pl.inventory[selected] = Some(bow.clone());
                        lp.common.pl.inventory[9] = Some(ItemStack::new("minecraft:arrow", 8));
                        game.release_bow(lp, &bow, 20);
                        let arrow = lp
                            .common
                            .lv
                            .bodies
                            .projectiles
                            .iter()
                            .next()
                            .map(|(key, _)| key)
                            .unwrap();
                        pose(
                            game,
                            lp,
                            arrow,
                            Vec3::new(4.5, 80.5, 4.5),
                            Vec3::new(4.0, 0.0, 0.0),
                        );
                        lp.common
                            .lv
                            .bodies
                            .projectiles
                            .get_mut(arrow)
                            .unwrap()
                            .previous = Vec3::new(4.5, 80.5, 4.5);
                        game.tick_projectiles(lp).unwrap();
                        assert_eq!(live_health(lp, 41), health, "{kind}");
                        assert!(
                            lp.common
                                .lv
                                .store
                                .base(lp.common.lv.bodies.projectiles.iter().next().unwrap().0)
                                .unwrap()
                                .velocity
                                .x
                                < 0.0,
                            "the actual arrow bounced"
                        );
                        assert!(seen.lock().unwrap().incoming.is_empty());
                    });
                });
            }
        },
    );
}

#[test]
#[ignore = "daily"]
fn unlistened_projectile_factory_keeps_family_without_copying_weapon() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::trident_family_tests::unlistened_projectile_factory_keeps_family_without_copying_weapon",
        || {
            mod_platform::testing::with_mods(Vec::<ModEntry>::new().into(), || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        game.build_registries();
                        for kind in [
                            ProjectileKind::Arrow {
                                base_damage: 2.0,
                                critical: false,
                                effect: None,
                            },
                            ProjectileKind::Snowball,
                        ] {
                            let is_arrow = matches!(kind, ProjectileKind::Arrow { .. });
                            let mut shot = Projectile::new(kind, Vec3::ZERO, None);
                            if let Some(arrow) = shot.arrow.as_mut() {
                                arrow.pickup_item = weapon();
                                arrow.fired_from_weapon = Some(ItemStack::new("minecraft:bow", 1));
                            }
                            let attack = game.projectile_attack(lp, 71, &shot);
                            assert_eq!(attack.projectile, Some(71));
                            assert_eq!(attack.projectile_kind.is_arrow(), is_arrow);
                            assert!(attack.projectile_weapon.is_none());
                            assert!(attack.held.iter().all(Option::is_none));
                            assert_eq!(
                                attack.direct_is_arrow(&sunrise_sim::mobs::Damage::of(
                                    game.projectile_damage_kind(&shot),
                                )),
                                is_arrow
                            );
                        }
                    })
                })
            })
        },
    );
}

#[test]
#[ignore = "daily"]
fn explicit_damage_by_actual_arrow_family_is_refused_even_with_generic_type() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::trident_family_tests::explicit_damage_by_actual_arrow_family_is_refused_even_with_generic_type",
        || {
            for kind in ["minecraft:wither", "minecraft:shulker"] {
                for trident in [true, false] {
                    fixture(|game, seen| {
                        game.with_turn(|game, lp| {
                            let health = victim(game, lp, kind);
                            let direct = if trident {
                                throw_player(game, lp);
                                "minecraft:trident"
                            } else {
                                let bow = ItemStack::new("minecraft:bow", 1);
                                let selected = lp.common.pl.selected;
                                lp.common.pl.inventory[selected] = Some(bow.clone());
                                lp.common.pl.inventory[9] =
                                    Some(ItemStack::new("minecraft:arrow", 8));
                                game.release_bow(lp, &bow, 20);
                                "minecraft:arrow"
                            };
                            assert!(!game.run_command(lp, &format!(
                                "damage @e[type={kind},limit=1] 2 minecraft:generic by @e[type={direct},limit=1] from @p",
                            )));
                            assert_eq!(live_health(lp, 41), health);
                            assert!(seen.lock().unwrap().incoming.is_empty());
                        });
                    });
                }
            }
        },
    );
}

#[test]
#[ignore = "daily"]
fn explicit_damage_by_trident_retains_its_weapon_with_independent_causing_entity() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_hooks::trident_family_tests::explicit_damage_by_trident_retains_its_weapon_with_independent_causing_entity",
        || {
            fixture(|game, seen| {
                game.with_turn(|game, lp| {
                    victim(game, lp, "minecraft:cow");
                    game.with_mob_synced(lp, entity_key(lp, 41).unwrap(), |w| {
                        w.set_health(1.0)
                    });
                    let (id, stack) = throw_player(game, lp);
                    let expected = stack.try_into_api().unwrap();
                    let selected = lp.common.pl.selected;
                    lp.common.pl.inventory[selected] = Some(ItemStack::new("minecraft:stick", 1));
                    assert!(game.run_command(
                        lp,
                        "damage @e[type=cow,limit=1] 2 minecraft:generic by @e[type=trident,limit=1] from @p",
                    ));
                    game.tick_creature_entities(lp).unwrap();
                    let seen = seen.lock().unwrap();
                    assert_eq!(seen.incoming.len(), 1);
                    assert_eq!(seen.deaths, seen.incoming);
                    let hit = &seen.deaths[0];
                    assert_eq!(hit.damage_type, "minecraft:generic");
                    assert_eq!((hit.causing, hit.direct), (11, id as i32));
                    assert!(hit.position.is_some());
                    assert_eq!(hit.weapon.as_ref(), Some(&expected));
                });
            })
        },
    );
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
