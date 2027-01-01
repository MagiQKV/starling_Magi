use crate::game::server_side::dragon::thorns_tests::thorny;
use crate::game::server_side::dragon::{dragon_body, dragon_body_mut};
use mod_api::EntityId;
use sunrise_gameplay_common::game::dragon_common::Dragon;
#[cfg(test)]
use sunrise_gameplay_common::game::{
    Instant, Options, PathBuf, PlayerMotion, Progress, Vec3, World,
};
use sunrise_sim::mobs::{Damage, DamageKind, Mob, MobSyncedWork, Who, finalize as f};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    entity_store::SyncBits,
};
use {crate::game::*, sunrise_gameplay_common::game::execution_role};
use {
    sunrise_gameplay_common::game::dragon_common::FightWho,
    sunrise_gameplay_common::game::dragon_common::SPECIAL,
};

fn entity_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

pub(crate) fn mob(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &Mob {
    lp.common
        .lv
        .bodies
        .mobs
        .get(entity_key(lp, id).unwrap())
        .unwrap()
}

pub(crate) fn mob_mut(
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> &mut Mob {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.bodies.mobs.get_mut(key).unwrap()
}

pub(crate) fn mob_base(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> &EntityBase {
    lp.common
        .lv
        .store
        .base(entity_key(lp, id).unwrap())
        .unwrap()
}

fn synced_health(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> f32 {
    let key = entity_key(lp, id).unwrap();
    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
        .unwrap()
        .health()
}

pub(crate) fn check_answer(
    g: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    slot: usize,
    answers: bool,
) {
    let health = synced_health(lp, 41);
    assert_eq!(health < 100.0, answers, "attacker health: {health}");
    assert_eq!(
        f::item_stack(mob(lp, 42), slot).unwrap().damage,
        if answers { 2 } else { 0 }
    );
    assert_eq!(f::item_stack(mob(lp, 41), f::MAINHAND).unwrap().damage, 0);
    let sounds: Vec<_> = g
        .server
        .pending_sounds
        .iter()
        .filter(|s| s.event == "minecraft:enchant.thorns.hit")
        .collect();
    assert_eq!(sounds.len(), usize::from(answers));
    if answers {
        assert!((95.0..=99.0).contains(&health));
        let source = mob(lp, 41).last_damage.unwrap().0;
        assert_eq!(source.kind, DamageKind::Thorns);
        assert_eq!(source.attacker, Some(Who::Mob(42)));
        let center = mob(lp, 41).center(mob_base(lp, 41));
        assert_eq!(sounds[0].position, [center.x, center.y, center.z]);
    }
}

#[test]
#[ignore = "daily"]
fn dragon_takes_player_thorns_through_its_body() {
    with_game(|g| {
        g.with_turn(|g, lp| {
            for wing in [false, true] {
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(g.motion, Vec3::new(30.0, 64.0, 0.5)));
                lp.common.pl.player.as_mut().unwrap().entity_id = 77;
                lp.common.pl.armor[1] = Some(thorny());
                let mut d = Dragon::new(
                    Vec3::new(0.0, 70.0, 0.0),
                    0.0,
                    sunrise_core::random::EntityRandom::own(
                        sunrise_core::random::LegacyRandom::new(1),
                    ),
                );
                d.id = SPECIAL;
                g.replace_resident_dragon(lp, d);
                g.server.pending_sounds.clear();
                if wing {
                    g.dragon_wing_knock_back(lp, Vec3::ZERO, false);
                } else {
                    g.dragon_hurts_player(lp, "minecraft:mob_attack", 10.0);
                }
                let d = dragon_body(lp).unwrap();
                // DamageEntity rolls [1,5); the body's cut is damage/4 + min(damage,1).
                assert_eq!(d.health, 198.019_12);
                assert_eq!(
                    d.last_source,
                    Some(("minecraft:thorns", Some(77), Some(77)))
                );
                assert_eq!(d.hurt_by_player, Some((FightWho::Host, 0)));
                // Player.hurtArmor adds floor(max(1, damage / 4)) before
                // Thorns' two durability: 10-point head hit = 4, 5-point wing = 3.
                assert_eq!(
                    lp.common.pl.armor[1].as_ref().unwrap().damage,
                    if wing { 3 } else { 4 }
                );
                assert_eq!(
                    g.server
                        .pending_sounds
                        .iter()
                        .filter(|s| s.event == "minecraft:enchant.thorns.hit")
                        .count(),
                    1
                );
            }
            // Head contacts run effects through a refused player hit; breath does not.
            dragon_body_mut(lp).unwrap().invulnerable = 0;
            lp.common.pl.player.as_mut().unwrap().health.advance_clock();
            let health = lp.common.pl.player.as_ref().unwrap().health.health();
            g.dragon_hurts_player(lp, "minecraft:mob_attack", 1.0);
            assert_eq!(
                lp.common.pl.player.as_ref().unwrap().health.health(),
                health
            );
            // The refused head hit adds only Thorns wear to the wing's 3;
            // the refused breath hit adds neither ordinary armor wear nor Thorns.
            assert_eq!(lp.common.pl.armor[1].as_ref().unwrap().damage, 5);
            let before = dragon_body(lp).unwrap().health;
            g.dragon_hurts_player(lp, "minecraft:indirect_magic", 1.0);
            assert_eq!(dragon_body(lp).unwrap().health, before);
            assert_eq!(lp.common.pl.armor[1].as_ref().unwrap().damage, 5);

            // Move past knockBack's two-tick recent-attacker exclusion, but stay
            // inside the ten-tick damage cooldown so this is an actual refused hurt.
            for _ in 0..3 {
                lp.common.pl.player.as_mut().unwrap().health.advance_clock();
                g.level_data.game_time += 1;
            }
            // A refused wing still retaliates, but neither wears ordinary armor
            // nor retains its nonzero push or a new velocity-sync marker.
            let d = dragon_body_mut(lp).unwrap();
            d.invulnerable = 0;
            d.last_source = None;
            let before = d.health;
            g.server.pending_sounds.clear();
            let p = lp.common.pl.player.as_mut().unwrap();
            p.health.ack_sync(SyncBits::VELOCITY);
            let velocity = Vec3::new(0.25, -0.125, 0.75);
            p.velocity = velocity;
            g.dragon_wing_knock_back(lp, Vec3::new(0.5, 0.2, -0.25), false);
            let p = lp.common.pl.player.as_ref().unwrap();
            assert_eq!(p.health.health(), health);
            assert_eq!(p.velocity, velocity);
            assert!(!p.health.sync_velocity_pending());
            assert_eq!(lp.common.pl.armor[1].as_ref().unwrap().damage, 7);
            let d = dragon_body(lp).unwrap();
            assert!(d.health < before);
            assert_eq!(
                d.last_source,
                Some(("minecraft:thorns", Some(77), Some(77)))
            );
            // Attribution stores the dragon's age, not the world's game time.
            assert_eq!(d.hurt_by_player, Some((FightWho::Host, 0)));
            assert_eq!(
                g.server
                    .pending_sounds
                    .iter()
                    .filter(|s| s.event == "minecraft:enchant.thorns.hit")
                    .count(),
                1
            );
        });
    });
}

pub(crate) fn pair(
    g: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    slot: usize,
) -> Damage {
    lp.common.lv.bodies.mobs = Default::default();
    g.server.pending_sounds.clear();
    let kind = g.res.mob_types().get("minecraft:husk").unwrap().clone();
    for (id, x) in [(41, 10.5), (42, 0.5)] {
        let m = Mob::new(kind.clone(), 0.0);
        let mut synced = MobSyncedWork::for_mob(&m, None);
        synced.set_health(100.0);
        let base = EntityBase::new(
            EntityId::new(id).unwrap(),
            kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::new(x, 64.0, 0.5),
            DEFAULT_MAX_AIR,
        );
        g.admit_new_mob_with_synced(lp, base, ColdBase::new(), m, &synced);
    }
    mob_mut(lp, 41).random.set_seed(1);
    f::set_item_stack(mob_mut(lp, 41), f::MAINHAND, thorny()); // Retaliation must not recurse.
    f::set_item_stack(mob_mut(lp, 42), slot, thorny());
    Damage::mob(41, [10.5, 64.0, 0.5])
}

pub(crate) fn with_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    let root = PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let mut g = sunrise_gameplay::game::ServerGame::new(
        &loaded.resources,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    g.with_turn(|g, lp| {
        g.options.dedicated = Some(Vec::new());
        g.replace_world_for_test(lp, World::new(g.res.facts().air, 1));
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(g.motion, Vec3::new(30.0, 64.0, 0.5)));
        lp.common.pl.player.as_mut().unwrap().entity_id = 77;
        g.start_audio_capture();
    });
    test(&mut g);
}
