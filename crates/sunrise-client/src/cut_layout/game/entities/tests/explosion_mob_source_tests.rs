//! `Explosion.getIndirectSourceEntity` for a blast a mob caused: a mob-owned
//! primed TNT spares vehicles without `mobGriefing`, and a mob's own blast
//! hands its kind and UUID to the TNT it primes.
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_game_data::gamerules::Value;
use sunrise_game_data::text::Text;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay::game::server_side::explosion::BlockInteraction;
use sunrise_gameplay_common::game::boats_common::Boat;
use sunrise_sim::mobs::Who;
use sunrise_sim::mobs::{Mob, MobEvent, Species};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;

fn admit_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    mob: Mob,
    at: Vec3,
) -> EntityKey {
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

/// Blasts a boat 7.7 blocks away with `owner` as the indirect source, and
/// returns what the boat took: its damage and its push.
fn blast_boat(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    owner: Option<(u32, Text)>,
    player: bool,
    mob_griefing: bool,
) -> (f32, Vec3) {
    lp.common.lv.bodies.boats = Default::default();
    let at = Vec3::new(16.2, 64.0, 8.5);
    let base = EntityBase::new(
        mod_api::EntityId::new(1).unwrap(),
        mod_api::__private::resolved_entity_type_key("minecraft:oak_boat").unwrap(),
        [0, 0, 0, 1],
        at,
        DEFAULT_MAX_AIR,
    );
    let boat = game.admit_new_boat(lp, base, ColdBase::new(), Boat::new("oak".into(), at, 0.0));
    assert!(game.ui.rules.set("mob_griefing", Value::Bool(mob_griefing)));
    lp.pl.combat.0.blast_owner = owner;
    lp.pl.combat.0.blast_owner_player = player;
    game.server_explode(lp, [8.5, 64.0, 8.5], 4.0, BlockInteraction::Destroy, false)
        .unwrap();
    assert_eq!(
        lp.common.lv.bodies.boats.iter().len(),
        1,
        "the boat survives the blast"
    );
    let damage = lp.common.lv.bodies.boats.get(boat).unwrap().damage;
    let velocity = lp.common.lv.store.base(boat).unwrap().velocity;
    (damage, velocity)
}

#[test]
#[ignore = "daily"]
fn a_mob_owned_blast_spares_vehicles_only_without_mob_griefing() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.build_registries();
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        admit_mob(
            game,
            lp,
            7,
            Mob::new(kind, 0.0),
            Vec3::new(40.0, 64.0, 40.0),
        );
        let pig = || (7, Text::translate("entity.minecraft.pig", &[]));
        let steve = (1, Text::literal("Steve"));
        // VehicleEntity.ignoreExplosion: the indirect source is a mob and
        // mobGriefing is off, so the boat is neither hurt nor pushed.
        let (damage, velocity) = blast_boat(game, lp, Some(pig()), false, false);
        assert_eq!(damage, 0.0, "a mob's blast spares the boat");
        assert_eq!(velocity, Vec3::ZERO, "and does not push it");
        // The same blast with mobGriefing on still hits it.
        let (damage, velocity) = blast_boat(game, lp, Some(pig()), false, true);
        assert!(damage > 0.0, "mobGriefing on lets the boat be hurt");
        assert_ne!(velocity, Vec3::ZERO, "and pushed");
        // A player-owned TNT is not a mob: mobGriefing off does not spare it.
        let (damage, velocity) = blast_boat(game, lp, Some(steve), true, false);
        assert!(damage > 0.0, "a player's blast still hurts the boat");
        assert_ne!(velocity, Vec3::ZERO, "and pushes it");
        // PrimedTnt.getOwner no longer resolves a removed mob.
        let pig_ref = game.entity(lp, 7).unwrap();
        assert!(game.entity_remove(lp, pig_ref, mod_api::RemovalReason::Discarded));
        game.native_removals_flush(lp);
        let (damage, _) = blast_boat(game, lp, Some(pig()), false, false);
        assert!(damage > 0.0, "a removed owner no longer spares the boat");
    });
}

#[test]
#[ignore = "daily"]
fn a_creeper_blast_primes_tnt_with_the_creeper_as_its_owner() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.build_registries();
        let creeper = 77;
        let kind = game
            .res
            .mob_types()
            .get("minecraft:creeper")
            .unwrap()
            .clone();
        admit_mob(
            game,
            lp,
            creeper,
            Mob::new(kind, 0.0),
            Vec3::new(8.5, 64.0, 8.5),
        );
        let uuid = game.uuid_for(lp, creeper);
        let tnt = game
            .pack
            .assets
            .registry
            .default_state("minecraft:tnt")
            .unwrap();
        lp.common.lv.world.set(9, 64, 8, tnt).unwrap();
        let name = Text::translate("entity.minecraft.creeper", &[]);
        game.handle_mob_events(
            lp,
            vec![
                MobEvent::ExplosionSource {
                    mob: creeper,
                    charged: false,
                    name,
                    in_water: false,
                    kind: "minecraft:creeper".into(),
                },
                MobEvent::Explode([8.5, 64.0, 8.5], 3.0, Species::Creeper, false),
            ],
        )
        .unwrap();
        assert_eq!(
            lp.common.lv.bodies.tnts.iter().len(),
            1,
            "the blast primed the TNT block"
        );
        assert_eq!(
            lp.common.lv.bodies.tnts.iter().next().unwrap().1.owner,
            Some(Who::Mob(creeper)),
            "the chain TNT remembers the creeper"
        );
        // PrimedTnt.addAdditionalSaveData writes the owner's UUID.
        let tnt = lp.common.lv.bodies.tnts.iter().next().unwrap().0;
        let saved = game.tnt_nbt(lp, tnt);
        assert_eq!(saved.get("owner"), Some(&Tag::IntArray(uuid.to_vec())));
    });
}

#[test]
#[ignore = "daily"]
fn a_projectiles_owner_primes_tnt_and_a_gone_owner_does_not() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.build_registries();
        let ghast = 91;
        let kind = game.res.mob_types().get("minecraft:ghast").unwrap().clone();
        admit_mob(
            game,
            lp,
            ghast,
            Mob::new(kind, 0.0),
            Vec3::new(40.0, 64.0, 40.0),
        );
        let uuid = game.uuid_for(lp, ghast);
        let tnt = game
            .pack
            .assets
            .registry
            .default_state("minecraft:tnt")
            .unwrap();
        // `LargeFireball.onHit` and `WitherSkull.onHit` name the projectile's owner
        // as the blast's indirect source (`Explosion.getIndirectSourceEntity`).
        lp.pl.combat.0.explosion_owner = Some(ghast);
        lp.common.lv.world.set(9, 64, 8, tnt).unwrap();
        game.server_explode(lp, [8.5, 64.0, 8.5], 3.0, BlockInteraction::Destroy, false)
            .unwrap();
        assert_eq!(
            lp.common.lv.bodies.tnts.iter().len(),
            1,
            "the blast primed the TNT block"
        );
        assert_eq!(
            lp.common.lv.bodies.tnts.iter().next().unwrap().1.owner,
            Some(Who::Mob(ghast)),
            "the chain TNT remembers the fireball's owner"
        );
        let tnt_key = lp.common.lv.bodies.tnts.iter().next().unwrap().0;
        assert_eq!(
            game.tnt_nbt(lp, tnt_key).get("owner"),
            Some(&Tag::IntArray(uuid.to_vec()))
        );
        // `Projectile.getOwner` is an `EntityReference`: a removed owner does not
        // resolve, so the TNT it primes is left without one.
        lp.common.lv.bodies.tnts = Default::default();
        let ghast_ref = game.entity(lp, ghast).unwrap();
        assert!(game.entity_remove(lp, ghast_ref, mod_api::RemovalReason::Discarded));
        game.native_removals_flush(lp);
        lp.common.lv.world.set(9, 64, 8, tnt).unwrap();
        game.server_explode(lp, [8.5, 64.0, 8.5], 3.0, BlockInteraction::Destroy, false)
            .unwrap();
        assert_eq!(
            lp.common.lv.bodies.tnts.iter().len(),
            1,
            "the blast primed the TNT block again"
        );
        assert_eq!(
            lp.common.lv.bodies.tnts.iter().next().unwrap().1.owner,
            None,
            "a gone owner primes no one"
        );
        lp.pl.combat.0.explosion_owner = None;
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
