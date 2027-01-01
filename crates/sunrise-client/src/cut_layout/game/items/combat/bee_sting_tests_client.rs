use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::server_side::combat::bee_sting_tests::spawn;
use sunrise_gameplay::game::server_side::combat::bee_sting_tests::sting;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::{Who, bee};
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::key::EntityKey;
use sunrise_world::food::Difficulty;

/// The live mob `id` names in this level.
fn mob_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> EntityKey {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id).unwrap())
        .and_then(|occupant| occupant.entity_key())
        .unwrap()
}

fn discard_mobs(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    let ids: Vec<u32> = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .filter_map(|(key, _)| lp.common.lv.store.base(key))
        .filter(|base| !base.is_removed())
        .map(|base| base.id.get())
        .collect();
    for id in ids {
        let entity = game.entity(lp, id).unwrap();
        assert!(game.entity_discard(lp, entity));
    }
    game.native_removals_flush(lp);
}

/// A sting that lands sets the flag, calms the bee, plays the sound at its
/// position and poisons the victim on normal and hard.
#[test]
#[ignore = "daily"]
fn a_landed_sting_sets_the_stinger_and_poisons_on_normal_and_hard() {
    let mut resources = None;
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        for (difficulty, poison_ticks) in [(Difficulty::Normal, 200), (Difficulty::Hard, 360)] {
            discard_mobs(game, lp);
            game.level_data.health_rules.difficulty = difficulty;
            game.start_audio_capture();
            let bee = spawn(game, lp, 41, "minecraft:bee", Vec3::new(1.5, 64.0, 0.5));
            let pig = spawn(game, lp, 42, "minecraft:pig", Vec3::new(0.5, 64.0, 0.5));
            let bee_key = mob_key(lp, bee);
            let bee_mob = lp.common.lv.bodies.mobs.get_mut(bee_key).unwrap();
            let b = bee_mob.extra.bee.get_or_insert_with(Default::default);
            b.angry_at = Some(Who::Mob(pig));
            b.anger_end = 400;
            sting(game, lp, bee, Who::Mob(pig));
            let bee_mob = lp.common.lv.bodies.mobs.get(bee_key).unwrap();
            assert!(bee::has_stung(bee_mob), "{difficulty:?}");
            assert_eq!(bee::get(bee_mob).unwrap().angry_at, None, "{difficulty:?}");
            let pig_key = mob_key(lp, pig);
            let pig_mob = lp.common.lv.bodies.mobs.get(pig_key).unwrap();
            let pig_health = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, pig_key)
                .unwrap()
                .health();
            assert!(pig_health < 10.0, "{difficulty:?}");
            let poison = pig_mob
                .extra
                .effects
                .iter()
                .find(|effect| effect.id == "minecraft:poison");
            assert_eq!(
                poison.map(|effect| (effect.duration, effect.amplifier)),
                Some((poison_ticks, 0)),
                "{difficulty:?}"
            );
            assert_eq!(
                sting_sounds(game),
                [(1.0, [1.5, 64.0, 0.5])],
                "{difficulty:?}"
            );
        }
    })
}

/// An angry bee that stings a victim which refuses the hit keeps its stinger,
/// its anger and its sound.
#[test]
#[ignore = "daily"]
fn a_refused_sting_leaves_the_bee_alone() {
    let mut resources = None;
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.level_data.health_rules.difficulty = Difficulty::Normal;
        // `Invulnerable:1b`: `hurtServer` reports no hurt.
        game.start_audio_capture();
        let bee = spawn(game, lp, 41, "minecraft:bee", Vec3::new(1.5, 64.0, 0.5));
        let pig = spawn(game, lp, 42, "minecraft:pig", Vec3::new(0.5, 64.0, 0.5));
        let pig_key = mob_key(lp, pig);
        game.with_mob_turn(lp, pig_key, |t| {
            t.base
                .flags
                .set(sunrise_sim::store::base::BaseFlags::INVULNERABLE, true)
        })
        .unwrap();
        let bee_key = mob_key(lp, bee);
        let bee_mob = lp.common.lv.bodies.mobs.get_mut(bee_key).unwrap();
        let b = bee_mob.extra.bee.get_or_insert_with(Default::default);
        b.angry_at = Some(Who::Mob(pig));
        b.anger_end = 400;
        sting(game, lp, bee, Who::Mob(pig));
        let bee_mob = lp.common.lv.bodies.mobs.get(bee_key).unwrap();
        assert!(!bee::has_stung(bee_mob), "invulnerable mob");
        assert_eq!(bee::get(bee_mob).unwrap().angry_at, Some(Who::Mob(pig)));
        assert!(sting_sounds(game).is_empty());

        discard_mobs(game, lp);
        game.start_audio_capture();
        lp.common.pl.creative = true;
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
        lp.common.pl.player.as_mut().unwrap().invulnerable = true;
        let bee = spawn(game, lp, 43, "minecraft:bee", Vec3::new(1.5, 64.0, 0.5));
        sting(game, lp, bee, Who::Player);
        let bee_mob = lp.common.lv.bodies.mobs.get(mob_key(lp, bee)).unwrap();
        assert!(!bee::has_stung(bee_mob));
        assert!(sting_sounds(game).is_empty());

        discard_mobs(game, lp);
        game.start_audio_capture();
        lp.common.pl.creative = false;
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
        lp.common.pl.yaw = 0.0;
        lp.common.pl.offhand = Some(ItemStack::new("minecraft:shield", 1));
        // `BlocksAttacks.blockDelayTicks` of the shield: 0.25s.
        lp.common.pl.using = Some((sunrise_gameplay::game::server_side::shield::OFFHAND_SLOT, 5));
        let bee = spawn(game, lp, 44, "minecraft:bee", Vec3::new(0.5, 64.0, 2.5));
        sting(game, lp, bee, Who::Player);
        let bee_mob = lp.common.lv.bodies.mobs.get(mob_key(lp, bee)).unwrap();
        assert!(!bee::has_stung(bee_mob));
        assert!(sting_sounds(game).is_empty());
    });
}

pub(crate) fn sting_sounds(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
) -> Vec<(f32, [f64; 3])> {
    std::mem::take(&mut game.server.pending_sounds)
        .into_iter()
        .filter(|s| s.event == "minecraft:entity.bee.sting")
        .map(|s| (s.pitch, s.position))
        .collect()
}
