//! A conversion is `Mob.convertTo`: `ConversionType.convertCommon` carries the
//! old mob's name, silence, no-AI flag and effects to the new one, and the
//! caller's `AfterConversion` step runs on it (`Pig.thunderHit`,
//! `MushroomCow.shear`).
use std::sync::Arc;
use sunrise_core::{geometry::Vec3, position::ChunkPos, random::RandomSource};
use sunrise_gameplay_common::game::InteractTarget;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::{MobEvent, Species};
use sunrise_sim::motion::PlayerMotion;

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    {
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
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
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
            lp.common.pl.selected = 0;
            game.set_mode_id(lp, 0);
        });
    }
    fixture
}

/// `Pig.thunderHit`: the pig becomes a zombified piglin that keeps its name,
/// silence, no-AI flag and baby age (#7510), holds the golden sword or spear
/// the conversion rolls off the pig's own random, and is made persistent. It
/// is not nauseous: only `AbstractPiglin.finishConversion` and
/// `Hoglin.finishConversion` add that.
#[test]
#[ignore = "daily"]
fn a_struck_pig_leaves_a_zombified_piglin_that_keeps_its_state() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    // Easy: `Pig.thunderHit` converts outside peaceful, and the strike itself
    // only starts fires on normal and hard.
    game.with_turn(|game, lp| {
        game.ui.difficulty = 1;
        assert!(game.run_command(
            lp,
            "summon minecraft:pig 8.5 64 8.5 {CustomName:{text:\"Bolt\"},NoAI:1b,Silent:1b}"
        ));
        // A baby pig stays a baby through the conversion (#7510).
        let (key, _) = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(_, m)| m.species() == Species::Pig)
            .expect("the pig was summoned");
        lp.common.lv.bodies.mobs.get_mut(key).unwrap().extra.age = -24000;
        let pig = lp.common.lv.bodies.mobs.get(key).unwrap().clone();
        assert!(pig.is_baby(), "the summoned pig is a baby");
        assert!(!pig.persistent, "a summoned pig is not persistent");
        // `Pig.thunderHit` hands `ZombifiedPiglin.populateDefaultEquipmentSlots`
        // the pig's own random (`this.getRandom()`): one `nextInt(20)`, a golden
        // spear on 0 and a golden sword otherwise.
        let mut random = pig.random.clone();
        let expected = if random.next_int_bound(20).unwrap_or(1) == 0 {
            "minecraft:golden_spear"
        } else {
            "minecraft:golden_sword"
        };

        game.spawn_bolt(lp, [8.5, 64.0, 8.5], false);
        let bolts: Vec<_> = lp
            .common
            .lv
            .bodies
            .bolts
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in bolts {
            game.tick_bolt_body(lp, key).unwrap();
        }

        assert!(
            lp.common
                .lv
                .bodies
                .mobs
                .iter()
                .all(|(key, m)| m.species() != Species::Pig
                    || lp.common.lv.store.base(key).is_none_or(|b| b.is_removed())),
            "the pig is gone"
        );
        let (zombified_key, zombified) = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(_, m)| m.species() == Species::ZombifiedPiglin)
            .expect("the pig became a zombified piglin");
        let zombified_synced =
            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, zombified_key).unwrap();
        assert_eq!(
            zombified_synced
                .custom_name()
                .map(|name| sunrise_protocol::text::plain(name, &Default::default()))
                .as_deref(),
            Some("Bolt")
        );
        assert!(zombified.is_baby(), "the baby pig stays a baby (#7510)");
        assert!(zombified_synced.silent(), "the silence is carried over");
        assert!(zombified_synced.no_ai(), "the no-AI flag is carried over");
        assert_eq!(
            zombified
                .extra
                .equipment
                .get(sunrise_items::equipment::MAINHAND)
                .map(|stack| stack.item.as_ref()),
            Some(expected),
            "the gear the conversion rolls"
        );
        assert!(zombified.persistent, "Pig.thunderHit makes it persistent");
        assert!(
            !zombified
                .extra
                .effects
                .iter()
                .any(|e| e.id == "minecraft:nausea"),
            "a pig struck by lightning is not nauseous"
        );
    });
}

/// `MushroomCow.shear`: the cow that takes the mooshroom's place keeps its
/// name, silence, no-AI flag and effects, and keeps its persistence as
/// `convertCommon` copies it (a summoned mooshroom leaves a cow that is not
/// persistent).
#[test]
#[ignore = "daily"]
fn a_sheared_mooshroom_leaves_a_cow_that_keeps_its_state() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        assert!(game.run_command(
            lp,
            "summon minecraft:mooshroom 2.5 64 2.5 {CustomName:{text:\"Bessie\"},NoAI:1b,Silent:1b}"
        ));
        let (mooshroom_key, _) = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(_, m)| m.species() == Species::Mooshroom)
            .expect("the mooshroom was summoned");
        let mooshroom = lp.common.lv.store.base(mooshroom_key).unwrap().id.get();
        lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:shears", 1));
        assert!(
            game.interact_mob(
                lp,
                Some(InteractTarget {
                    id: mooshroom as i32,
                    location: [0.0, 0.0, 0.0],
                })
            )
            .unwrap(),
            "the shears are used"
        );
        let (cow_key, cow) = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(_, m)| m.species() == Species::Cow)
            .expect("the mooshroom became a cow");
        let cow_synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, cow_key).unwrap();
        assert_eq!(
            cow_synced
                .custom_name()
                .map(|name| sunrise_protocol::text::plain(name, &Default::default()))
                .as_deref(),
            Some("Bessie")
        );
        assert!(cow_synced.silent(), "the silence is carried over");
        assert!(cow_synced.no_ai(), "the no-AI flag is carried over");
        assert!(!cow.persistent, "the summoned mooshroom was not persistent");
        assert_eq!(
            lp.common.lv.store.base(cow_key).unwrap().position(),
            Vec3::new(2.5, 64.0, 2.5),
            "in its place"
        );
    });
}

/// `Villager.thunderHit`: `single(this, false, false)`, then
/// `finalizeSpawn(CONVERSION)` and `setPersistenceRequired`, so the witch keeps
/// the villager's name and silence.
#[test]
#[ignore = "daily"]
fn a_struck_villager_leaves_a_witch_that_keeps_its_state() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.ui.difficulty = 1;
        assert!(game.run_command(
            lp,
            "summon minecraft:villager 2.5 64 2.5 {CustomName:{text:\"Elder\"},Silent:1b}"
        ));
        game.spawn_bolt(lp, [2.5, 64.0, 2.5], false);
        let bolts: Vec<_> = lp
            .common
            .lv
            .bodies
            .bolts
            .iter()
            .map(|(key, _)| key)
            .collect();
        for key in bolts {
            game.tick_bolt_body(lp, key).unwrap();
        }
        let (witch_key, witch) = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(_, m)| m.species() == Species::Witch)
            .expect("the villager became a witch");
        let witch_synced =
            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, witch_key).unwrap();
        assert_eq!(
            witch_synced
                .custom_name()
                .map(|name| sunrise_protocol::text::plain(name, &Default::default()))
                .as_deref(),
            Some("Elder")
        );
        assert!(witch_synced.silent(), "the silence is carried over");
        assert!(witch.persistent, "Villager.thunderHit makes it persistent");
        // `Raider.finalizeSpawn`: a witch made by a conversion can join a raid.
        assert!(
            sunrise_sim::mobs::raider::state(witch).is_some_and(|r| r.can_join_raid),
            "the conversion's finalizeSpawn lets it join a raid"
        );
    });
}

/// `AbstractPiglin.finishConversion`: a piglin that zombifies leaves a
/// zombified piglin nauseous for 10 seconds, the step its conversion event
/// carries (a pig struck by lightning gets none).
#[test]
#[ignore = "daily"]
fn a_zombifying_piglin_leaves_a_nauseous_zombified_piglin() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        assert!(game.run_command(lp, "summon minecraft:piglin 2.5 64 2.5 {}"));
        let (key, _) = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(_, m)| m.species() == Species::Piglin)
            .expect("the piglin was summoned");
        let from = lp.common.lv.bodies.mobs.get(key).unwrap().clone();
        let from_base = Box::new(*lp.common.lv.store.base(key).unwrap());
        let mut from_synced = Box::new(
            sunrise_sim::mobs::MobSyncedWork::lend(
                lp.common.lv.store.base(key).unwrap(),
                lp.common.lv.store.cold(key).unwrap(),
                lp.common.lv.store.body(key).unwrap(),
            )
            .unwrap(),
        );
        from_synced.mark_removed(sunrise_sim::store::base::RemovalReason::Discarded);
        game.handle_mob_events(
            lp,
            vec![MobEvent::Convert {
                key,
                from: Box::new(from),
                from_base,
                from_synced,
                kind: "minecraft:zombified_piglin",
                params: sunrise_sim::mobs::conversion::Params::KEEP_ALL,
                after: sunrise_sim::mobs::conversion::After::Nausea,
                before_travel: true,
            }],
        )
        .unwrap();
        let zombified = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(_, m)| m)
            .find(|m| m.species() == Species::ZombifiedPiglin)
            .expect("the piglin became a zombified piglin");
        let nausea = zombified
            .extra
            .effects
            .iter()
            .find(|e| e.id == "minecraft:nausea");
        assert_eq!(
            nausea.map(|e| e.duration),
            Some(200),
            "nauseous for 200 ticks, as `MobEffectInstance(NAUSEA, 200, 0)`"
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
