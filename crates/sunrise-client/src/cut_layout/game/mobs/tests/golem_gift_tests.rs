//! An iron golem's flower gift (`OfferFlowerGoal.stop`): the copper golem it
//! offered the poppy to wears it on its empty antenna (`setItemSlot`) as a
//! guaranteed drop (`setGuaranteedDrop`: drop chance 2.0 for that slot). The
//! gift goes through the game's own `MobEvent::Gift` handler. Other slots
//! keep their chances, and an antenna that already holds an item keeps it.
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::{Mob, MobEvent};
use sunrise_sim::store::key::EntityKey;

const EMPTY: &str = "0000609b-0000-0000-0000-000000000001";
const CHANCES: &str = "0000609b-0000-0000-0000-000000000002";
const OCCUPIED: &str = "0000609b-0000-0000-0000-000000000003";

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    fixture.game_mut().with_turn(|game, lp| {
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
        for command in [
            "forceload add 0 0",
            "fill 0 199 0 15 199 15 stone",
            "tick freeze",
            // Waxed (`next_weather_age` -2): no statue while the test runs.
            "summon copper_golem 2.5 200 2.5 {NoAI:1b,PersistenceRequired:1b,next_weather_age:-2L,UUID:[I;24731,0,0,1]}",
            "summon copper_golem 6.5 200 2.5 {NoAI:1b,PersistenceRequired:1b,next_weather_age:-2L,UUID:[I;24731,0,0,2],drop_chances:{head:0.5f,mainhand:0.25f}}",
            "summon copper_golem 10.5 200 2.5 {NoAI:1b,PersistenceRequired:1b,next_weather_age:-2L,UUID:[I;24731,0,0,3]}",
        ] {
            assert!(game.run_command(lp, command), "{command}");
        }
    });
    fixture
}

fn id(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    uuid: &str,
) -> u32 {
    match game.target_with_uuid(lp, sunrise_sim::save::uuid_from_text(uuid).unwrap()) {
        Some(sunrise_gameplay_common::game::commands_common::Target::Mob(id)) => id,
        other => panic!("{other:?}"),
    }
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn mob(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> &Mob {
    lp.common
        .lv
        .bodies
        .mobs
        .get(entity_key(lp, id).unwrap())
        .unwrap()
}

/// `OfferFlowerGoal.stop` for the golem whose UUID is `uuid`.
fn gift(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    uuid: &str,
) {
    gift_item(game, lp, uuid, "minecraft:poppy");
}

fn gift_item(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    uuid: &str,
    item: &'static str,
) {
    let target = id(game, lp, uuid);
    game.handle_mob_events(lp, vec![MobEvent::Gift { target, item }])
        .unwrap();
}

fn holds(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    uuid: &str,
    nbt: &str,
) -> bool {
    game.run_command(
        lp,
        &format!(
            "execute if entity @e[nbt={{UUID:{}}},nbt={nbt}]",
            ints(uuid)
        ),
    )
}

fn ints(uuid: &str) -> String {
    let u = sunrise_sim::save::uuid_from_text(uuid).unwrap();
    format!("[I;{},{},{},{}]", u[0], u[1], u[2], u[3])
}

#[test]
#[ignore = "daily"]
fn a_gifted_poppy_is_a_guaranteed_drop() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        assert!(
            !game.run_command(
                lp,
                &format!("execute if items entity {EMPTY} saddle minecraft:poppy")
            ),
            "the antenna starts empty"
        );
        assert!(!holds(game, lp, EMPTY, "{drop_chances:{saddle:2.0f}}"));
        gift(game, lp, EMPTY);
        assert!(
            game.run_command(
                lp,
                &format!("execute if items entity {EMPTY} saddle minecraft:poppy")
            ),
            "the poppy is on the antenna"
        );
        // The same check as the vanilla capture (tools: probes/golem-gift).
        assert!(
            holds(
                game,
                lp,
                EMPTY,
                "{equipment:{saddle:{id:\"minecraft:poppy\"}},drop_chances:{saddle:2.0f}}"
            ),
            "Mob.setGuaranteedDrop(antenna)"
        );
    });
}

#[test]
#[ignore = "daily"]
fn the_gift_keeps_the_other_slots_chances() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        assert!(holds(
            game,
            lp,
            CHANCES,
            "{drop_chances:{head:0.5f,mainhand:0.25f}}"
        ));
        gift(game, lp, CHANCES);
        assert!(holds(
            game,
            lp,
            CHANCES,
            "{equipment:{saddle:{id:\"minecraft:poppy\"}},drop_chances:{head:0.5f,mainhand:0.25f,saddle:2.0f}}"
        ));
        let chances = *mob(lp, id(&*game, lp, CHANCES))
            .extra
            .drop_chances
            .clone()
            .unwrap();
        // EquipmentSlot.VALUES: mainhand, offhand, feet, legs, chest, head, body, saddle.
        let default = sunrise_sim::mobs::drops::DEFAULT_DROP_CHANCE;
        assert_eq!(
            chances,
            [0.25, default, default, default, default, 0.5, default, 2.0]
        );
    });
}

/// The antenna is only filled by a gift here (a loaded or commanded antenna
/// item is not modelled yet), so a first gift of another item occupies it.
#[test]
#[ignore = "daily"]
fn an_antenna_that_holds_an_item_keeps_it_and_its_chance() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        gift_item(game, lp, OCCUPIED, "minecraft:dandelion");
        assert!(game.run_command(
            lp,
            &format!("execute if items entity {OCCUPIED} saddle minecraft:dandelion")
        ));
        let chances = mob(lp, id(&*game, lp, OCCUPIED)).extra.drop_chances.clone();
        gift(game, lp, OCCUPIED);
        assert!(game.run_command(
            lp,
            &format!("execute if items entity {OCCUPIED} saddle minecraft:dandelion")
        ));
        assert!(!game.run_command(
            lp,
            &format!("execute if items entity {OCCUPIED} saddle minecraft:poppy")
        ));
        assert_eq!(
            mob(lp, id(&*game, lp, OCCUPIED)).extra.drop_chances,
            chances,
            "the chances stay"
        );
    });
}

/// The effective chance of each slot (`Mob.dropChances.byEquipment`), as a
/// death drop reads it, in `EquipmentSlot.VALUES` order.
fn effective(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    uuid: &str,
) -> Vec<f32> {
    let m = mob(lp, id(game, lp, uuid));
    sunrise_sim::mobs::drops::SLOTS
        .iter()
        .map(|slot| sunrise_sim::mobs::drops::drop_chance(m, slot))
        .collect()
}

/// A golem with no chance array gets one with the defaults, and one with an
/// array keeps it: every slot but the antenna reads the chance it read
/// before the gift.
#[test]
#[ignore = "daily"]
fn every_other_slot_keeps_its_effective_chance() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        for uuid in [EMPTY, CHANCES] {
            let before = effective(&*game, lp, uuid);
            gift(game, lp, uuid);
            let after = effective(&*game, lp, uuid);
            eprintln!("{uuid}: before {before:?} after {after:?}");
            assert_eq!(after[..7], before[..7], "{uuid}: the other slots");
            assert_eq!(after[7], 2.0, "{uuid}: the antenna is a guaranteed drop");
        }
        assert!(
            mob(lp, id(&*game, lp, EMPTY)).extra.drop_chances.is_some(),
            "the gift made the array"
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
