//! #5084: damage to a general entity row, whose hurt part answers `Entity.hurtServer` after the guards.
use super::{GeneralEntityRecord, GeneralTypeEnvelope};
use crate::game::ServerGame;
use crate::game::native_entity_refs::tests::with_game;
use mod_api::{
    EntityInvulnerabilityCheckEvent, EntityPart, GeneralEntityCategory, GeneralEntityHurtEvent,
    GeneralSavePolicy, Hooks, LevelSide, Registrar,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::{
    Dim,
    chat_common::ChatCommonGameExt1 as _,
    commands_common::Target,
    creatures::projectile_targets::{NonMobHit, ProjectileHitInfo, TargetQuery},
};
use sunrise_sim::health::{BodyImmunity, HurtSource};
use sunrise_sim::mobs::Who;
use sunrise_world::damage_immunity::ImmunityTag;

/// What the fixture part answers, which hits it heard, and whether a listener vetoes.
#[derive(Default)]
struct Lever {
    /// What the part sets `accepted` to; none leaves it as the engine gave it.
    answer: Mutex<Option<bool>>,
    /// Every hit the part heard: its damage type and amount.
    asked: Mutex<Vec<(String, f32)>>,
    /// Whether `entity_invulnerability_check` makes every hit refused.
    veto: AtomicBool,
}

struct Dummy(Arc<Lever>);
#[mod_api::sunrise_part]
impl EntityPart for Dummy {
    fn general_entity_hurt(&self, event: &mut GeneralEntityHurtEvent<'_>) {
        self.0
            .asked
            .lock()
            .unwrap()
            .push((event.source.damage_type.to_owned(), event.amount));
        if let Some(answer) = *self.0.answer.lock().unwrap() {
            event.accepted = answer;
        }
    }
}

struct Declare(Arc<Lever>);
#[mod_api::__subscriptions]
impl Hooks for Declare {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        for (path, fire_immune) in [("dummy", false), ("ember", true)] {
            r.declare_general_entity(
                path,
                GeneralEntityCategory::Misc,
                0.8,
                1.9,
                None,
                GeneralSavePolicy::Save,
                true,
                true,
                fire_immune,
                None,
                8,
                3,
                1,
                &[],
            )
            .unwrap();
            r.entity_part(&format!("mymod:{path}"), Dummy(self.0.clone()));
        }
    }
    fn entity_invulnerability_check(
        &self,
        _: LevelSide<'_>,
        event: &mut EntityInvulnerabilityCheckEvent<'_>,
    ) {
        if self.0.veto.load(Ordering::Relaxed) {
            event.invulnerable = true;
        }
    }
}

/// A game with `mymod:dummy`, `mymod:ember` (fire immune) and their part, scoped per test.
fn with_dummy(
    test: impl FnOnce(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn, Arc<Lever>),
) {
    let lever = Arc::new(Lever::default());
    mod_platform::__private::initialize().expect("test registration requires the mod API runtime");
    let _phase = mod_platform::__private::RegistrationGuard::open();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "mymod",
        Box::new(Declare(lever.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.native_level_opened(lp, Dim::Overworld);
                game.build_registries();
                crate::game::native_entity_refs::tests::fixture_resident_column(
                    &mut lp.common.lv.world,
                    (0, 0),
                );
                test(game, lp, lever)
            })
        })
    });
}

/// One row of `type_key` at `[0.5, 64, 0.5]`: its id.
fn spawn(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    type_key: &str,
    uuid: [i32; 4],
) -> u32 {
    let tag = GeneralEntityRecord {
        position: [0.5, 64.0, 0.5],
        velocity: [0.0; 3],
        rotation: [0.0, 90.0],
        owner: None,
        custom_name: None,
        custom_name_visible: false,
        base: Default::default(),
        on_ground: false,
        fall_distance: 0.0,
        uuid,
        envelope: GeneralTypeEnvelope {
            type_key: type_key.to_owned(),
            payload_version: 1,
            payload_bytes: Vec::new(),
        },
        passengers: Vec::new(),
    }
    .to_tag();
    game.load_listed(lp, type_key, None, None, tag).unwrap();
    let (key, _) = lp
        .common
        .lv
        .bodies
        .general
        .iter()
        .find(|(_, row)| row.uuid == uuid)
        .unwrap();
    lp.common.lv.store.base(key).unwrap().id.get()
}

/// `EntityRef::hurt` and `/damage`'s entry, for a hit with no entities behind it.
fn hurt(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
    damage_type: &str,
    amount: f32,
) -> bool {
    game.hurt_target(
        lp,
        Target::General(id),
        amount,
        damage_type,
        None,
        None,
        None,
    )
}

fn heard(lever: &Lever) -> Vec<(String, f32)> {
    std::mem::take(&mut *lever.asked.lock().unwrap())
}

fn arrow_hit(amount: f32) -> ProjectileHitInfo {
    ProjectileHitInfo {
        direct_id: 9_000,
        owner: None,
        guest: None,
        damage_type: "minecraft:arrow",
        amount,
        velocity: Vec3::ZERO,
        position: Vec3::new(0.5, 65.0, 0.5),
        is_arrow: true,
        burning_arrow: false,
        ignite_seconds: None,
    }
}

/// Vanilla's `isInvulnerableToBase`, whole: each clause alone refuses, and none refuses nothing.
#[test]
fn the_guards_refuse_in_vanillas_clauses() {
    let refuses =
        |removed, invulnerable, creative_source, fire_immune, fall_immune, tags: &[ImmunityTag]| {
            BodyImmunity {
                removed,
                invulnerable,
                creative_source,
                fire_immune,
                fall_immune,
                source_has_tag: |tag| tags.contains(&tag),
            }
            .vanilla()
        };
    use ImmunityTag::{BypassesInvulnerability, Fall, Fire};
    assert!(!refuses(false, false, false, false, false, &[]));
    assert!(refuses(true, false, false, false, false, &[]));
    assert!(refuses(false, true, false, false, false, &[]));
    assert!(!refuses(
        false,
        true,
        false,
        false,
        false,
        &[BypassesInvulnerability]
    ));
    assert!(!refuses(false, true, true, false, false, &[]));
    assert!(refuses(false, false, false, true, false, &[Fire]));
    assert!(!refuses(false, false, false, false, false, &[Fire]));
    assert!(refuses(false, false, false, false, true, &[Fall]));
    assert!(!refuses(false, false, false, false, true, &[Fire]));
}

/// `accepted` is the hit's result, and the part hears the damage type and amount.
#[test]
#[ignore = "daily"]
fn the_parts_accepted_is_the_hits_result() {
    with_dummy(|game, lp, lever| {
        let id = spawn(game, lp, "mymod:dummy", [1, 2, 3, 4]);
        *lever.answer.lock().unwrap() = Some(true);
        assert!(hurt(game, lp, id, "minecraft:generic", 3.0));
        assert_eq!(heard(&lever), [("minecraft:generic".to_owned(), 3.0)]);
        *lever.answer.lock().unwrap() = None;
        assert!(!hurt(game, lp, id, "minecraft:generic", 3.0));
        *lever.answer.lock().unwrap() = Some(false);
        assert!(!hurt(game, lp, id, "minecraft:generic", 3.0));
        assert_eq!(heard(&lever).len(), 2, "a refusal is still asked");
        // A hit that is not finite or negative never reaches the part.
        *lever.answer.lock().unwrap() = Some(true);
        assert!(!hurt(game, lp, id, "minecraft:generic", f32::NAN));
        assert!(!hurt(game, lp, id, "minecraft:generic", -1.0));
        assert!(heard(&lever).is_empty());
    });
}

/// An `Invulnerable` row refuses ordinary sources, not `#bypasses_invulnerability` or a creative hit.
#[test]
#[ignore = "daily"]
fn an_invulnerable_row_refuses_what_vanilla_refuses() {
    with_dummy(|game, lp, lever| {
        let id = spawn(game, lp, "mymod:dummy", [1, 2, 3, 5]);
        *lever.answer.lock().unwrap() = Some(true);
        assert!(game.update_entity_base(lp, Target::General(id), |b| b.invulnerable = true));
        assert!(!hurt(game, lp, id, "minecraft:generic", 1.0));
        assert!(heard(&lever).is_empty());
        assert!(hurt(game, lp, id, "minecraft:generic_kill", 1.0));
        assert_eq!(heard(&lever).len(), 1);
        let source = HurtSource {
            damage_type: "minecraft:player_attack",
            causing: 1,
            direct: 1,
            position: None,
            direct_type: None,
        };
        assert!(!game.hurt_general_row_by(lp, id, 1.0, source, false));
        assert!(heard(&lever).is_empty());
        assert!(game.hurt_general_row_by(lp, id, 1.0, source, true));
        assert_eq!(heard(&lever).len(), 1);
    });
}

/// A fire immune type refuses `#is_fire` damage and takes the rest; a burning type takes both.
#[test]
#[ignore = "daily"]
fn a_fire_immune_row_refuses_fire_damage() {
    with_dummy(|game, lp, lever| {
        *lever.answer.lock().unwrap() = Some(true);
        let ember = spawn(game, lp, "mymod:ember", [1, 2, 3, 6]);
        let dummy = spawn(game, lp, "mymod:dummy", [1, 2, 3, 7]);
        assert!(!hurt(game, lp, ember, "minecraft:on_fire", 1.0));
        assert!(heard(&lever).is_empty());
        assert!(hurt(game, lp, ember, "minecraft:generic", 1.0));
        assert!(hurt(game, lp, dummy, "minecraft:on_fire", 1.0));
        assert_eq!(heard(&lever).len(), 2);
    });
}

/// A listener of `entity_invulnerability_check` vetoes the hit: the part is not called.
#[test]
#[ignore = "daily"]
fn an_invulnerability_check_veto_skips_the_part() {
    with_dummy(|game, lp, lever| {
        let id = spawn(game, lp, "mymod:dummy", [1, 2, 3, 8]);
        *lever.answer.lock().unwrap() = Some(true);
        lever.veto.store(true, Ordering::Relaxed);
        assert!(!hurt(game, lp, id, "minecraft:generic", 1.0));
        assert!(heard(&lever).is_empty());
        lever.veto.store(false, Ordering::Relaxed);
        assert!(hurt(game, lp, id, "minecraft:generic", 1.0));
    });
}

/// A pickable row is a projectile target, and an arrow that hits it calls the part.
#[test]
#[ignore = "daily"]
fn an_arrow_hits_a_pickable_row_and_calls_the_part() {
    with_dummy(|game, lp, lever| {
        let id = spawn(game, lp, "mymod:dummy", [1, 2, 3, 9]);
        let mut targets = Vec::new();
        game.visit_projectile_targets(lp, TargetQuery::default(), &[], |c| targets.push(c.who));
        assert!(targets.contains(&Who::Mob(id)));

        *lever.answer.lock().unwrap() = Some(true);
        assert!(matches!(
            game.projectile_hurts_non_mob(lp, &arrow_hit(6.0), id),
            NonMobHit::Hurt
        ));
        assert_eq!(heard(&lever), [("minecraft:arrow".to_owned(), 6.0)]);
        *lever.answer.lock().unwrap() = None;
        let mut flaming = arrow_hit(6.0);
        flaming.burning_arrow = true;
        flaming.ignite_seconds = Some(5.0);
        assert!(matches!(
            game.projectile_hurts_non_mob(lp, &flaming, id),
            NonMobHit::Refused
        ));
        assert_eq!(game.general_row(&lp.common, id).unwrap().base.fire_ticks, 0);
        assert_eq!(heard(&lever).len(), 1);
    });
}

/// An explosion in reach hurts the row through its part, with the explosion's damage type.
#[test]
#[ignore = "daily"]
fn an_explosion_calls_the_part() {
    with_dummy(|game, lp, lever| {
        let id = spawn(game, lp, "mymod:dummy", [1, 2, 3, 10]);
        *lever.answer.lock().unwrap() = Some(true);
        game.server_explode(
            lp,
            [0.5, 64.0, 0.5],
            3.0,
            crate::game::explosion::BlockInteraction::Keep,
            false,
        )
        .unwrap();
        let heard = heard(&lever);
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert!(heard[0].0.ends_with("explosion"), "{heard:?}");
        assert!(heard[0].1 > 0.0);
        assert!(
            game.general_row(&lp.common, id).is_some(),
            "the engine removes nothing"
        );
    });
}

/// A burning row takes fire damage every twentieth tick through its part; the fire counts down a tick.
#[test]
#[ignore = "daily"]
fn a_burning_row_takes_fire_damage_through_its_part() {
    with_dummy(|game, lp, lever| {
        *lever.answer.lock().unwrap() = Some(true);
        let id = spawn(game, lp, "mymod:dummy", [1, 2, 3, 11]);
        assert!(game.update_entity_base(lp, Target::General(id), |b| b.fire_ticks = 21));
        let tick = |game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn| {
            lp.lv.chunk_ticking.tickets.update(None);
            game.tick_entities_walk(lp, true).unwrap();
        };
        // 21 ticks left: no hurt; then 20: one hurt of 1.0.
        tick(game, lp);
        assert!(heard(&lever).is_empty());
        tick(game, lp);
        assert_eq!(heard(&lever), [("minecraft:on_fire".to_owned(), 1.0)]);
        assert_eq!(
            game.general_row(&lp.common, id).unwrap().base.fire_ticks,
            19
        );
        tick(game, lp);
        assert!(heard(&lever).is_empty());
    });
}
