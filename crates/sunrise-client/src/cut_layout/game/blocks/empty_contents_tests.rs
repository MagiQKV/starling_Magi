//! `ItemPart::empty_contents` on a dispenser and a player's pour: an item with the Part is
//! emptied as a bucket, the Part placing the contents itself through the host.
use mod_api::*;
use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Direction;
use sunrise_gameplay_common::game::api_values::TryIntoApi;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;

/// The dispenser, and the block it faces, where the Part pours.
const DISPENSER: [i32; 3] = [5, 64, 5];
const TARGET: [i32; 3] = [6, 64, 5];

/// What the Part does when asked.
#[derive(Default)]
struct Plan {
    /// Its answer.
    pub answer: Option<bool>,
    /// Places a honey block at the target, as a jar of honey would, in this level.
    place: Option<LevelRef>,
    /// Also puts a stick in the dispenser's slot 1: a write the decision read.
    meddle: bool,
    /// Replaces the player's hand with a stone through the living equipment write.
    replace_hand: bool,
    /// Whether each ask named a player and a clicked block.
    asks: Vec<(bool, bool)>,
}

#[derive(Clone, Default)]
struct Jar(Arc<Mutex<Plan>>);

#[mod_api::__subscriptions]
impl Hooks for Jar {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let key = r.item_key("minecraft:stick");
        r.item_part(key, self.clone());
    }
}
#[mod_api::sunrise_part]
impl ItemPart for Jar {
    fn empty_contents(
        &self,
        host: &mut dyn ServerHost,
        event: &mut EmptyContentsEvent<'_>,
    ) -> Option<bool> {
        let mut plan = self.0.lock().unwrap();
        plan.asks
            .push((event.player.is_some(), event.hit.is_some()));
        if let Some(level) = plan.place {
            let honey = host.block_state_id("minecraft:honey_block").unwrap();
            let placed = level.set_block(host, TARGET, honey, BlockUpdateFlags::NEIGHBORS);
            assert!(placed.unwrap());
            if plan.meddle {
                let slot = ItemPlace::BlockEntity {
                    level,
                    pos: DISPENSER,
                    side: None,
                    slot: 1,
                };
                let stick = ItemResource::of(event.stack);
                let went = host.transaction(|host, tx| slot.insert(host, tx, &stick, 1));
                assert_eq!(went, Ok(1));
            }
        }
        if plan.replace_hand {
            let player = event.player.expect("a player's pour");
            let stone = ItemStack::new("minecraft:stone", 1).try_into_api().unwrap();
            assert_eq!(
                host.living(player.body(host).unwrap().entity())
                    .unwrap()
                    .set_hand_item(host, mod_api::Hand::Main, Some(stone),),
                Ok(true)
            );
        }
        plan.answer
    }
}

/// A dedicated server with a chunk at the origin and the Jar installed, running `test` with the
/// overworld.
fn with_jar(jar: &Jar, test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, LevelRef)) {
    let mods: Mods = vec![ModEntry::new("jar", Box::new(jar.clone()))].into();
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            let level = game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                game.level(lp, "minecraft:overworld").unwrap()
            });
            test(game, level);
        });
    });
}

fn dispense(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> Option<ItemStack> {
    game.dispense_item(
        lp,
        (DISPENSER[0], DISPENSER[1], DISPENSER[2]),
        Direction::East,
        ItemStack::new("minecraft:stick", 1),
    )
    .unwrap()
    .continue_value()
    .unwrap()
}

fn honey_at_target(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> bool {
    let honey = game
        .pack
        .assets
        .registry
        .default_state("minecraft:honey_block");
    Some(lp.common.lv.world.block(TARGET[0], TARGET[1], TARGET[2])) == honey
}

/// A dispenser asks the Part of an item that is no bucket: `Some(true)` leaves an empty bucket in
/// the slot, `Some(false)` and `None` (no contents vanilla knows) dispense the item itself.
#[test]
#[ignore = "daily"]
fn a_part_empties_its_item_from_a_dispenser() {
    let jar = Jar::default();
    with_jar(&jar, |game, _| {
        game.with_turn(|game, lp| {
            jar.0.lock().unwrap().answer = Some(true);
            let left = dispense(game, lp).map(|stack| stack.item.to_string());
            assert_eq!(left.as_deref(), Some("minecraft:bucket"));
            assert_eq!(lp.common.lv.bodies.items.iter().len(), 0);

            for answer in [Some(false), None] {
                jar.0.lock().unwrap().answer = answer;
                let dropped = lp.common.lv.bodies.items.iter().len();
                assert_eq!(dispense(game, lp), None);
                assert_eq!(lp.common.lv.bodies.items.iter().len(), dropped + 1);
            }
            assert_eq!(jar.0.lock().unwrap().asks, [(false, false); 3]);
        });
    });
}

/// The Part places its contents through the host: the block stands after the dispense, and the
/// slot gets the empty bucket.
#[test]
#[ignore = "daily"]
fn a_dispensed_part_places_its_contents_through_the_host() {
    let jar = Jar::default();
    with_jar(&jar, |game, level| {
        game.with_turn(|game, lp| {
            *jar.0.lock().unwrap() = Plan {
                answer: Some(true),
                place: Some(level),
                ..Plan::default()
            };
            let left = dispense(game, lp).map(|stack| stack.item.to_string());
            assert_eq!(left.as_deref(), Some("minecraft:bucket"));
            assert!(honey_at_target(game, lp));
        });
    });
}

/// A Part that writes the dispenser's slots, which the decision read, is refused: its writes are
/// undone (slot 1 empty) and the dispenser keeps the stick; direct block writes remain.
#[test]
#[ignore = "daily"]
fn a_part_that_changes_the_dispensers_slots_is_refused_and_undone() {
    let jar = Jar::default();
    with_jar(&jar, |game, level| {
        game.with_turn(|game, lp| {
            let dispenser = game
                .pack
                .assets
                .registry
                .default_state("minecraft:dispenser");
            let placed = game.level_set_block(
                lp,
                level,
                DISPENSER,
                dispenser.unwrap(),
                BlockUpdateFlags::NONE,
            );
            assert_eq!(placed, Ok(true));
            let at = (DISPENSER[0], DISPENSER[1], DISPENSER[2]);
            let slots =
                |_game: &sunrise_gameplay::game::ServerGame<'_>,
                 lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                    lp.common.lv.world.block_entities[&at].slots().to_vec()
                };
            lp.common
                .lv
                .world
                .block_entities
                .get_mut(&at)
                .unwrap()
                .slots_mut()[0] = Some(ItemStack::new("minecraft:stick", 1));
            let before = slots(game, lp);
            *jar.0.lock().unwrap() = Plan {
                answer: Some(true),
                place: Some(level),
                meddle: true,
                ..Plan::default()
            };
            let left = dispense(game, lp);
            assert_eq!(left, Some(ItemStack::new("minecraft:stick", 1)));
            // A direct block write is not journaled (see the transactions page); only journaled writes are undone.
            assert_eq!(slots(game, lp), before);
        });
    });
}

/// A stale-hand pour is refused without consuming the listener's final replacement.
#[test]
#[ignore = "daily"]
fn a_player_pour_with_a_changed_hand_is_refused() {
    let jar = Jar::default();
    with_jar(&jar, |game, level| {
        game.with_turn(|game, lp| {
            *jar.0.lock().unwrap() = Plan {
                answer: Some(true),
                place: Some(level),
                replace_hand: true,
                ..Plan::default()
            };
            sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan(game, lp);
            let mut guest =
                sunrise_gameplay_common::game::server_side::native_item_places::tests::guest(1);
            guest.player = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: guest.conn,
                    uuid: guest.uuid,
                    entity_id: guest.entity_id,
                    fake: guest.is_fake(),
                    name: guest.name.as_str().into(),
                },
            )
            .unwrap();
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .push(guest, &mut game.server.players);
            game.as_player(lp, 1, |game, lp| {
                lp.common.pl.creative = false;
                let stick = ItemStack::new("minecraft:stick", 1);
                let slot = game.held_slot(&lp.common);
                *game.held_mut(&mut lp.common) = Some(stick.clone());
                let hit = sunrise_gameplay_common::game::Hit {
                    pos: [6, 63, 5],
                    face: [0, 1, 0],
                    point: [6.5, 64.0, 5.5],
                    inside: false,
                };
                let used = game.player_empty_contents(lp, &stick, TARGET, &hit);
                assert!(matches!(
                    used,
                    Some(sunrise_sim::first_person_sim::UseResult::Fail)
                ));
                assert_eq!(lp.common.pl.inventory[slot], Some(stick));
                // The Part's equipment write is journaled and rolls back with the refused pour.
            });
        });
    });
}

/// A player's pour asks the Part with the clicked block; the Part places the contents and the hand
/// becomes an empty bucket.
#[test]
#[ignore = "daily"]
fn a_player_pours_through_the_part_and_keeps_an_empty_bucket() {
    let jar = Jar::default();
    with_jar(&jar, |game, level| {
        game.with_turn(|game, lp| {
            *jar.0.lock().unwrap() = Plan {
                answer: Some(true),
                place: Some(level),
                ..Plan::default()
            };
            lp.common.pl.creative = false;
            let stick = ItemStack::new("minecraft:stick", 1);
            let slot = game.held_slot(&lp.common);
            *game.held_mut(&mut lp.common) = Some(stick.clone());
            let hit = sunrise_gameplay_common::game::Hit {
                pos: [6, 63, 5],
                face: [0, 1, 0],
                point: [6.5, 64.0, 5.5],
                inside: false,
            };
            let used = game.player_empty_contents(lp, &stick, TARGET, &hit);
            assert!(matches!(
                used,
                Some(sunrise_sim::first_person_sim::UseResult::Success { swing: true })
            ));
            assert!(honey_at_target(game, lp));
            let held = lp.common.pl.inventory[slot]
                .as_ref()
                .map(|stack| stack.item.to_string());
            assert_eq!(held.as_deref(), Some("minecraft:bucket"));
            let asks = &jar.0.lock().unwrap().asks;
            assert_eq!(asks.len(), 1);
            assert!(asks[0].1, "a player's pour names the clicked block");
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
