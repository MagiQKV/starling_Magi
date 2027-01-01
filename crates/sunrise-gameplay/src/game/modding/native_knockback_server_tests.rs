//! Server-side `living_knockback` tests that construct a server-private `damage_level_of!`
//! damage level directly against `ServerGame` (`with_game`).
use super::native_entity_refs::tests::{bind_local_player, run_fresh_cases, with_game};
use crate::game::ServerGame;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use crate::game::server_side::entity_server::{damage_level_at, damage_level_of};
use mod_api::{self, Hooks, LevelRandomHost, LivingKnockbackEvent};
use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Vec3;
use sunrise_items::items::ItemStack;
use sunrise_sim::health::NO_ATTACK;
use sunrise_sim::mobs::{Mob, MobEvent, MobSyncedWork, Who};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

type Held = (i32, Option<String>, Option<String>);

#[derive(Default)]
struct Heard {
    knocks: Vec<Held>,
    credits: Vec<(i32, Option<String>)>,
    projections: Vec<(Option<bool>, Option<bool>, Option<bool>)>,
    cancel: bool,
    record_projections: bool,
}

struct Probe(Arc<Mutex<Heard>>);

#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn living_knockback(
        &self,
        _: &mut dyn LevelRandomHost,
        event: &mut LivingKnockbackEvent<'_>,
    ) -> mod_api::Flow {
        let mut heard = self.0.lock().unwrap();
        let id = |s: Option<&mod_api::ItemStackView<'_>>| {
            s.and_then(|s| mod_api::__private::item_key_id(s.item()).map(str::to_owned))
        };
        heard.knocks.push((
            event.attacker,
            id(event.attacker_main.as_ref()),
            id(event.attacker_off.as_ref()),
        ));
        heard
            .credits
            .push((event.kill_credit, id(event.kill_credit_main.as_ref())));
        if heard.record_projections {
            heard.projections.push((
                event.attacker_main.as_ref().map(|s| s.project().is_some()),
                event.attacker_off.as_ref().map(|s| s.project().is_some()),
                event
                    .kill_credit_main
                    .as_ref()
                    .map(|s| s.project().is_some()),
            ));
        }
        event.strength *= 2.0;
        event.x = -event.x;
        if heard.cancel {
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }
}

fn heard(
    test: impl FnOnce(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn, &Mutex<Heard>),
) -> Heard {
    let log = Arc::new(Mutex::new(Heard::default()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "probe",
        Box::new(Probe(log.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| game.with_turn(|game, lp| test(game, lp, &log)))
    });
    std::mem::take(&mut *log.lock().unwrap())
}

fn player_with_sword(game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn) {
    use sunrise_sim::motion::PlayerMotion;
    let mut player = PlayerMotion::new(game.motion, Vec3::ZERO);
    player.entity_id = 7;
    game.hold_console_body(lp, Box::new(player));
    lp.common.pl.inventory[lp.common.pl.selected] = Some(ItemStack::new("minecraft:iron_sword", 1));
}

fn zombie_at(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    id: u32,
    at: Vec3,
) -> EntityKey {
    let kind = game
        .res
        .mob_types()
        .get("minecraft:zombie")
        .unwrap()
        .clone();
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind.type_key,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), Mob::new(kind, 0.0))
}

fn with_detached_credit<R>(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    victim: i32,
    push: impl FnOnce(&mut sunrise_sim::health::DamageLevel<'_>) -> R,
) -> R {
    let key = u32::try_from(victim)
        .ok()
        .and_then(|id| {
            sunrise_gameplay_common::game::resident_memory::resolve_entity_key(
                &lp.common.lv.store,
                id,
            )
        })
        .unwrap_or_else(|| sunrise_sim::store::key::EntityKey::from_parts(0, 0));
    let plan = game.prepare_knockback_credit(lp, victim, None, &NO_ATTACK);
    let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
    push(damage_level_of!(lp; game, &NO_ATTACK, &mut credit, None))
}

#[test]
#[ignore = "daily"]
fn a_loaded_sulfur_cube_launch_does_not_reach_the_living_listener() {
    if run_fresh_cases(
        "game::server_side::native_knockback_server_tests::a_loaded_sulfur_cube_launch_does_not_reach_the_living_listener",
        "SUNRISE_SULFUR_CUBE_KNOCKBACK_CHILD",
        &["vanilla_archetypes"],
    ) {
        return;
    }

    let sounds = |m: &Mob| {
        m.outbox
            .iter()
            .filter_map(|e| match e {
                MobEvent::Sound(name, at, volume, pitch) => Some((*name, *at, *volume, *pitch)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let heard = heard(|game, lp, log| {
        let fixture_dir = game.options.game_dir.clone().unwrap();
        game.server.session.install_fixture_root(fixture_dir);
        game.open_world_datapacks(lp, &[], None).unwrap();
        log.lock().unwrap().cancel = true;
        let kind = game
            .res
            .mob_types()
            .get("minecraft:sulfur_cube")
            .unwrap()
            .clone();
        let hit = sunrise_sim::mobs::Damage::player([1.0, 2.0, 0.0]);
        for (body, resistance_attr, expected_speed, expected_sound) in [
            (
                "minecraft:tnt",
                0.0_f64,
                0.66_f32,
                "entity.sulfur_cube.explosive.hit",
            ),
            (
                "minecraft:iron_sword",
                0.0_f64,
                0.33_f32 * 2.0 * 0.4,
                "entity.sulfur_cube.regular.hit",
            ),
            (
                "minecraft:iron_sword",
                0.9_f64,
                0.33_f32 * 2.0 * ((1.0_f64 - 0.9_f64) as f32) * 0.4,
                "entity.sulfur_cube.regular.hit",
            ),
        ] {
            let mut mob = Mob::new(kind.clone(), 0.0);
            let mut base = EntityBase::new(
                mod_api::EntityId::new(42).unwrap(),
                kind.type_key,
                [0, 0, 0, 42],
                Vec3::new(0.0, 2.0, 0.0),
                DEFAULT_MAX_AIR,
            );
            mob.extra.set_body(Some(body.into()));
            mob.attrs.knockback_resistance = resistance_attr;
            let aim = sunrise_sim::mobs::Aim {
                eye: [1.0, mob.center(&base).y, 0.0],
                look: [-1.0, 0.0, 0.0],
                feet: [1.0, 2.0, 0.0],
            };
            let mut synced = MobSyncedWork::for_mob(&mob, None);
            with_detached_credit(game, lp, 42, |level| {
                mob.attacker_aim = Some(aim);
                mob.knockback(&mut base, &mut synced, level, 0.4, 1.0, 0.0, &hit, 4.0);
                assert_eq!(
                    base.velocity.x,
                    -f64::from(expected_speed),
                    "{body} (r={resistance_attr})"
                );

                base.velocity = Vec3::ZERO;
                mob.attacker_aim = Some(aim);
                mob.knockback_full(
                    &mut base,
                    &mut synced,
                    level,
                    1.0,
                    1.0,
                    0.0,
                    &hit,
                    4.0,
                    true,
                );
                assert_eq!(
                    base.velocity.x,
                    -f64::from(expected_speed) / 4.0,
                    "{body} (r={resistance_attr})"
                );
                assert_eq!(
                    sounds(&mob),
                    [
                        (expected_sound, [0.0, 2.0, 0.0], 1.0, 1.0),
                        (expected_sound, [0.0, 2.0, 0.0], 1.0, 1.0),
                    ],
                    "{body} (r={resistance_attr})"
                );

                mob.outbox.clear();
                synced.set_silent(true);
                mob.attacker_aim = Some(aim);
                mob.knockback(&mut base, &mut synced, level, 0.4, 1.0, 0.0, &hit, 4.0);
                assert!(
                    mob.outbox.is_empty(),
                    "silent cube emitted sound for {body}"
                );
            });
        }
    });
    assert!(heard.knocks.is_empty(), "heard {:?}", heard.knocks);
}

#[test]
#[ignore = "daily"]
fn knockback_fires_and_lends_views_when_stacks_have_unprojectable_components_or_unknown_items() {
    let heard = heard(|game, lp, log| {
        log.lock().unwrap().record_projections = true;
        player_with_sword(game, lp);
        bind_local_player(game, lp, 7, 777);
        let zombie = zombie_at(game, lp, 42, Vec3::ZERO);
        lp.common
            .lv
            .bodies
            .mobs
            .get_mut(zombie)
            .unwrap()
            .ai
            .last_hurt_by_player = 100;
        game.remember_mob_player_credit(lp, 42);

        let by_player = sunrise_sim::mobs::Damage {
            direct: None,
            attacker: Some(Who::Player),
            ..sunrise_sim::mobs::Damage::of(sunrise_sim::mobs::DamageKind::Generic)
        };
        let push = |game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn| {
            let attack = game.attack_of(lp, 7);
            let plan = game.prepare_knockback_credit(lp, 42, None, &attack);
            let hit_dim = lp.common.lv.dim();
            let mut credit = plan.lend(zombie, &mut lp.common.lv.bodies.living);
            let mut base = *lp.common.lv.store.base(zombie).unwrap();
            base.velocity = Vec3::ZERO;
            base.flags
                .remove(sunrise_sim::store::base::BaseFlags::ON_GROUND);
            let mut synced = lend_mob_synced(&lp.common.lv.store, zombie).unwrap();
            let mob = lp.common.lv.bodies.mobs.get_mut(zombie).unwrap();
            mob.knockback(
                &mut base,
                &mut synced,
                damage_level_at!(hit_dim; lp; game, &attack, &mut credit, None),
                0.4,
                1.0,
                0.0,
                &by_player,
                0.0,
            );
            game.write_back_mob(lp, zombie, Some(&synced));
            base.velocity
        };

        let doubled_push_velocity = Vec3::new(f64::from(0.8_f32), 0.0, 0.0);
        let mut broken_sword = ItemStack::new("minecraft:iron_sword", 1);
        broken_sword
            .data_mut()
            .set_other("minecraft:damage", Some(sunrise_core::nbt::Tag::Int(-1)));
        assert!(
            sunrise_gameplay_common::game::api_values::TryIntoApi::try_into_api(&broken_sword)
                .is_err()
        );
        lp.common.pl.inventory[lp.common.pl.selected] = Some(broken_sword);
        lp.common.pl.offhand = Some(ItemStack::new("minecraft:shield", 1));
        assert_eq!(push(game, lp), doubled_push_velocity);

        log.lock().unwrap().cancel = true;
        assert_eq!(push(game, lp), Vec3::ZERO);
        log.lock().unwrap().cancel = false;

        lp.common.pl.inventory[lp.common.pl.selected] =
            Some(ItemStack::new("unknown:missing_blade", 1));
        lp.common.pl.offhand = Some(ItemStack::new("minecraft:shield", 1));
        assert_eq!(push(game, lp), doubled_push_velocity);

        lp.common.pl.inventory[lp.common.pl.selected] =
            Some(ItemStack::new("minecraft:iron_sword", 0));
        lp.common.pl.offhand = Some(ItemStack::new("minecraft:air", 1));
        assert_eq!(push(game, lp), doubled_push_velocity);
    });

    let sword = Some("minecraft:iron_sword".to_string());
    let shield = Some("minecraft:shield".to_string());
    assert_eq!(
        heard.knocks,
        [
            (7, sword.clone(), shield.clone()),
            (7, sword.clone(), shield.clone()),
            (7, None, shield),
            (7, None, None),
        ]
    );
    assert_eq!(
        heard.credits,
        [(7, sword.clone()), (7, sword), (7, None), (7, None),]
    );
    assert_eq!(
        heard.projections,
        [
            (Some(false), Some(true), Some(false)),
            (Some(false), Some(true), Some(false)),
            (None, Some(true), None),
            (None, None, None),
        ]
    );
}
