#[cfg(test)]
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay::game::server_side::ServerTurn;
#[cfg(test)]
use sunrise_sim::mobs::Damage;
use sunrise_sim::mobs::Who;
use sunrise_sim::store::key::EntityKey;

#[test]
#[ignore = "daily"]
fn live_damage_and_blast_warden_reactions_follow_source_entities_and_cooldown() {
    use mod_api::{ExplosionInteraction, ExplosionSettings};
    use sunrise_core::{geometry::Vec3, nbt::Tag, position::BlockPos};
    use sunrise_sim::{mobs::ai, projectiles::ProjectileKind};
    use {
        crate::game::server_side::native_goal_ticks::live_read_tests::read_borrowed_target,
        crate::game::server_side::native_living_flags::tests::guest,
        crate::game::server_side::native_living_flags::tests::guest_server,
        sunrise_gameplay::game::commands::data::DataRef,
        sunrise_gameplay_common::game::commands_common::Target,
    };

    if sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases(
        "cut_layout::game::server_side::commands_server::world_cmds::registered_damage_tests::live_damage_and_blast_warden_reactions_follow_source_entities_and_cooldown",
        "SUNRISE_WARDEN_LIVE_DAMAGE_CHILD",
        &["live-damage"],
    ) {
        return;
    }
    with_game(|game| {
        game.with_turn(|game, lp| {
        setup_live_damage_world(game, lp);
        assert!(game.run_command(lp, "summon warden 4.5 64 4.5 {UUID:[I;84,0,0,1],NoGravity:1b}"));
        let warden_key = newest_key(lp, lp.common.lv.bodies.mobs.iter().map(|(key, _)| key));
        let warden_id = wire_id(lp, warden_key);
        assert!(
            game.run_command(lp, "summon pig 14.5 64 4.5 {UUID:[I;84,0,0,2],NoAI:1b,NoGravity:1b}")
        );
        let pig_key = newest_key(lp, lp.common.lv.bodies.mobs.iter().map(|(key, _)| key));
        let pig_id = wire_id(lp, pig_key);
        assert!(
            game.run_command(lp, "summon armor_stand 14.5 64 4.5 {UUID:[I;84,0,0,3],NoGravity:1b}")
        );
        let stand_id = wire_id(
            lp,
            newest_key(lp, lp.common.lv.bodies.armor_stands.iter().map(|(key, _)| key)),
        );
        let _arrow_id = spawn_test_projectile(
            game,
            lp, ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            Vec3::new(5.5, 64.0, 4.5),
            Some(Who::Mob(pig_id)),
            [84, 0, 0, 4],
        );

        let reset_warden = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
            game.with_mob_synced(lp, warden_key, |w| w.set_health(500.0));
            let base = lp.common.lv.store.base(warden_key).unwrap();
            let w = lp.common.lv.bodies.mobs.get_mut(warden_key).unwrap();
            w.invulnerable = 0;
            w.last_hurt = 0.0;
            w.extra.warden.as_mut().unwrap().anger = Default::default();
            assert!(ai::set_brain_target(w, base, None, None));
        };
        let warden_state = |_game: &sunrise_gameplay::game::ServerGame<'_>, lp: &sunrise_gameplay::game::server_side::ServerTurn| {
            let st = lp.common.lv.bodies.mobs.get(warden_key).unwrap().extra.warden.as_ref().unwrap();
            (st.target(), st.anger.active_anger(None))
        };

        // Vary damage type with a fixed direct mob attacker at 10 blocks: every type stays direct.
        for ty in [
            "minecraft:mob_projectile",
            "minecraft:arrow",
            "minecraft:mob_attack",
            "minecraft:generic",
        ] {
            reset_warden(game, lp);
            assert!(
                game.run_command(lp, &format!(
                    "damage 00000054-0000-0000-0000-000000000001 1 {ty} by 00000054-0000-0000-0000-000000000002"
                )),
                "{ty}"
            );
            let (target, anger) = warden_state(game, lp);
            assert_eq!(target, Some(Who::Mob(pig_id)), "{ty}");
            assert_eq!(anger, 100, "{ty}");
        }

        // A direct ArmorStand sets attack_target (any LivingEntity) while canTargetEntity skips anger.
        reset_warden(game, lp);
        assert!(game.run_command(
            lp, "damage 00000054-0000-0000-0000-000000000001 1 minecraft:arrow by 00000054-0000-0000-0000-000000000003"
        ));
        assert_eq!(warden_state(game, lp), (Some(Who::Mob(stand_id)), 0));

        // Vary entities with fixed minecraft:mob_attack: indirect arrow beyond 5 blocks angers Pig
        // without targeting, and skips ArmorStand completely.
        reset_warden(game, lp);
        assert!(game.run_command(
            lp, "damage 00000054-0000-0000-0000-000000000001 1 minecraft:mob_attack by 00000054-0000-0000-0000-000000000004 from 00000054-0000-0000-0000-000000000002"
        ));
        let (target, anger) = warden_state(game, lp);
        assert_eq!(target, None);
        assert_eq!(anger, 100);

        reset_warden(game, lp);
        assert!(game.run_command(
            lp, "damage 00000054-0000-0000-0000-000000000001 1 minecraft:mob_attack by 00000054-0000-0000-0000-000000000004 from 00000054-0000-0000-0000-000000000003"
        ));
        assert_eq!(warden_state(game, lp), (None, 0));

        // Moving Pig within 5 blocks lets the same indirect hit set attack_target.
        crate::game::minecarts::set_position(game, lp, pig_key, Vec3::new(7.5, 64.0, 4.5));
        reset_warden(game, lp);
        assert!(game.run_command(
            lp, "damage 00000054-0000-0000-0000-000000000001 1 minecraft:mob_attack by 00000054-0000-0000-0000-000000000004 from 00000054-0000-0000-0000-000000000002"
        ));
        let (target, anger) = warden_state(game, lp);
        assert_eq!(target, Some(Who::Mob(pig_id)));
        assert_eq!(anger, 100);

        // Smaller hit during hurt cooldown returns false, yet still updates anger and target.
        reset_warden(game, lp);
        assert!(
            game.run_command(lp, "damage 00000054-0000-0000-0000-000000000001 5 minecraft:generic")
        );
        let health_after_first = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, warden_key).unwrap().health();
        assert!(!game.run_command(
            lp, "damage 00000054-0000-0000-0000-000000000001 1 minecraft:generic by 00000054-0000-0000-0000-000000000002"
        ));
        assert_eq!(
            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, warden_key).unwrap().health(),
            health_after_first
        );
        let (target, anger) = warden_state(game, lp);
        assert_eq!(target, Some(Who::Mob(pig_id)));
        assert_eq!(anger, 100);

        // A refused player melee hit also updates anger and target before any tick.
        reset_warden(game, lp);
        assert!(
            game.run_command(lp, "damage 00000054-0000-0000-0000-000000000001 5 minecraft:generic")
        );
        let health_after_first = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, warden_key).unwrap().health();
        let from = game.target_position(lp, Target::Player).unwrap();
        assert!(!game.hurt_by_player(lp, warden_key, 1.0, Damage::player(from)).0);
        assert_eq!(sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, warden_key).unwrap().health(), health_after_first);
        assert_eq!(warden_state(game, lp), (Some(Who::Player), 100));

        // Live blasts: direct mob blast at 10 blocks targets the mob; unowned TNT stays sourceless.
        crate::game::minecarts::set_position(game, lp, pig_key, Vec3::new(14.5, 64.0, 4.5));
        reset_warden(game, lp);
        game.native_explode(
            lp, Some((pig_id, Target::Mob(pig_id))),
            [4.5, 64.0, 4.5],
            3.0,
            false,
            ExplosionInteraction::None,
            ExplosionSettings::default(),
        )
        .unwrap();
        let (target, anger) = warden_state(game, lp);
        assert_eq!(target, Some(Who::Mob(pig_id)));
        assert_eq!(anger, 100);

        reset_warden(game, lp);
        game.add_primed_tnt(lp, BlockPos::new(4, 64, 4), 0.0, 80, None, None);
        let tnt_id = wire_id(lp, newest_key(lp, lp.common.lv.bodies.tnts.iter().map(|(key, _)| key)));
        game.native_explode(
            lp, Some((tnt_id, Target::Tnt(tnt_id))),
            [4.5, 64.0, 4.5],
            3.0,
            false,
            ExplosionInteraction::None,
            ExplosionSettings::default(),
        )
        .unwrap();
        assert_eq!(warden_state(game, lp), (None, 0));

        const WARDEN: &str = "00000054-0000-0000-0000-000000000001";
        const DRAGON: &str = "00000054-0000-0000-0000-000000000007";
        let warden = game.mob(lp, game.entity(lp, warden_id).unwrap()).unwrap();
        let check_target = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                            expected: Option<mod_api::LivingRef>| {
            assert_eq!(warden.target(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }), expected);
            // Keep guest 23 selected in the tick even when the stored target is 22.
            assert_eq!(read_borrowed_target(game, lp, warden, pig_id, 23), expected);
            let selector = match expected.map(|living| living.entity().id().get()) {
                Some(22) => "@s[name=guest22]",
                Some(23) => "@s[name=guest23]",
                Some(id) if id == pig_id => "@s[type=minecraft:pig]",
                Some(_) => "@s[type=minecraft:ender_dragon]",
                None => "@s",
            };
            game.server.cmds.0.results = Some(Vec::new());
            assert!(game.run_command(lp, &format!(
                "execute as {WARDEN} on target if entity {selector}"
            )));
            let results = game.server.cmds.0.results.take().unwrap();
            if expected.is_some() {
                assert_eq!(results, [(true, 1)], "{selector}");
            } else {
                assert!(
                    results.is_empty(),
                    "the target fork should produce no source"
                );
            }
        };
        guest_server(game, lp, true, false);
        let (first, _first_out) = guest(game, lp, 22);
        let (second, _second_out) = guest(game, lp, 23);
        // DamageCommand defaults the cause to the direct entity, which the warden uses for attribution.
        let hurt = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn, amount, direct| {
            game.hurt_target(
                lp, Target::Mob(warden_id),
                amount,
                "minecraft:generic",
                direct,
                direct,
                None,
            )
        };
        reset_warden(game, lp);
        assert!(hurt(game, lp, 1.0, Some(Target::Guest(22))));
        assert!(hurt(game, lp, 5.0, Some(Target::Guest(23))));
        let selected = lp.common.lv.bodies.living(warden_key).and_then(|cold| cold.selected);
        assert_eq!(
            selected
                .and_then(|inc| game.server.lan.as_ref().unwrap().hub.guests.by_incarnation(inc))
                .map(|guest| guest.conn),
            Some(23)
        );
        check_target(game, lp, Some(first));

        reset_warden(game, lp);
        assert!(hurt(game, lp, 5.0, None));
        assert!(!hurt(game, lp, 1.0, Some(Target::Guest(23))));
        check_target(game, lp, Some(second));
        assert!(game.entity_set_invulnerable_time(lp, second.entity(), 7));
        check_target(game, lp, None);
        assert!(game.entity_set_invulnerable_time(lp, second.entity(), 0));
        check_target(game, lp, Some(second));

        // A read after every live edit: absence and the two unreadable shapes
        // keep the brain; a correctly typed empty map replaces it.
        let cooldown = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
            game.data_of(lp, &DataRef::Entity(Target::Mob(warden_id)))
                .unwrap()
                .get("Brain")
                .and_then(|tag| tag.get("memories"))
                .and_then(|tag| tag.get("minecraft:sonic_boom_cooldown"))
                .and_then(|tag| tag.get("ttl"))
                .cloned()
        };
        assert_eq!(cooldown(game, lp), Some(Tag::Long(200)));
        for edit in [
            format!("data remove entity {WARDEN} Brain"),
            format!("data modify entity {WARDEN} Brain set value 1"),
            format!("data modify entity {WARDEN} Brain.memories set value 1"),
        ] {
            assert!(game.run_command(lp, &edit), "{edit}");
            assert_eq!(cooldown(game, lp), Some(Tag::Long(200)), "{edit}");
            check_target(game, lp, Some(second));
        }
        assert!(game.run_command(lp, &format!(
            "data modify entity {WARDEN} Brain.memories set value {{}}"
        )));
        assert_eq!(cooldown(game, lp), None);
        check_target(game, lp, None);

        let pig = game.living(lp, game.entity(lp, pig_id).unwrap()).unwrap();
        reset_warden(game, lp);
        assert!(hurt(game, lp, 1.0, Some(Target::Mob(pig_id))));
        lp.common.lv.bodies.mobs.get_mut(pig_key).unwrap().invulnerable = 20;
        check_target(game, lp, Some(pig)); // Damage cooldown is not entity immunity.
        assert!(game.entity_set_invulnerable_time(lp, pig.entity(), 5));
        check_target(game, lp, None);
        assert!(game.entity_set_invulnerable_time(lp, pig.entity(), 0));
        check_target(game, lp, Some(pig));

        assert!(game.run_command(lp, "summon ender_dragon 8.5 64 8.5 {UUID:[I;84,0,0,7]}"));
        let (dragon_id, _) = game.dragon_target(lp).unwrap();
        let dragon = game.living(lp, game.entity(lp, dragon_id).unwrap()).unwrap();
        reset_warden(game, lp);
        assert!(game.run_command(lp, &format!("damage {WARDEN} 1 minecraft:generic by {DRAGON}")));
        check_target(game, lp, Some(dragon));
        assert!(game.entity_set_invulnerable_time(lp, dragon.entity(), 10));
        check_target(game, lp, None);
        assert!(game.entity_set_invulnerable_time(lp, dragon.entity(), 0));
        check_target(game, lp, Some(dragon));
        assert!(game.entity_set_invulnerable(lp, dragon.entity(), true));
        check_target(game, lp, None);
    });
    });
}

fn newest_key(lp: &ServerTurn, keys: impl Iterator<Item = EntityKey>) -> EntityKey {
    keys.max_by_key(|&key| wire_id(lp, key)).unwrap()
}

fn wire_id(lp: &ServerTurn, key: EntityKey) -> u32 {
    lp.common.lv.store.base(key).unwrap().id.get()
}

pub(crate) fn setup_live_damage_world(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    use std::sync::Arc;
    use sunrise_core::{geometry::Vec3, position::ChunkPos};
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::motion::PlayerMotion;
    game.build_registries();
    game.set_allow_commands(true);
    game.options.dedicated = Some(Vec::new());
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    lp.common
        .lv
        .block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    game.hold_console_body(
        lp,
        Box::new(PlayerMotion::new(game.motion, Vec3::new(14.5, 64.0, 14.5))),
    );
    sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(game, lp, 1, 99);
    game.set_mode_id(lp, 0);
    game.server.next_entity = 100;
}

pub(crate) fn spawn_test_projectile(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    kind: sunrise_sim::projectiles::ProjectileKind,
    at: sunrise_core::geometry::Vec3,
    owner: Option<Who>,
    uuid: [i32; 4],
) -> u32 {
    use sunrise_sim::projectiles::Projectile;
    use sunrise_sim::store::{base::DEFAULT_MAX_AIR, cold::ColdBase, entity_store::FamilyBody};
    game.server.next_entity += 1;
    let id = game.server.next_entity;
    let mut shot = Projectile::new(kind, at, owner);
    shot.previous = at;
    let base = sunrise_sim::store::base::EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        shot.kind.type_key(),
        uuid,
        at,
        DEFAULT_MAX_AIR,
    );
    let bounds = shot.bounds_at(at);
    let family = FamilyBody::for_kind(base.kind);
    sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        family,
        &[],
        true,
        move |bodies, key| {
            bodies.projectiles.insert(key, shot);
        },
    )
    .unwrap();
    id
}

#[cfg(test)]
use sunrise_gameplay_common::game::creatures::world_view::WorldViewExt as _;

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

#[cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6 as _;
