use crate::game::server_side::commands::data::eye_item_tests::load_witness;
use crate::game::server_side::commands::data::eye_item_tests::parse_exact_snbt;
use crate::game::server_side::commands::data::eye_item_tests::saved_item;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

fn entity_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn discard_eye(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) {
    let entity = game.entity(lp, id).unwrap();
    assert!(game.entity_discard(lp, entity));
    game.native_removals_flush(lp);
}

pub(crate) fn run_a_summoned_eye_saves_its_normalised_item_live_and_after_a_reload() {
    let witness = load_witness();
    assert!(
        witness.contains("# minecraft_version\t26.3"),
        "witness must be tagged with 26.3"
    );
    with_game(|game| {
        game.with_turn(|game, lp| {
            let mut checked = 0usize;
            for line in witness.lines() {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let mut cols = line.split('\t');
                let case = cols.next().expect("case column");
                let nbt = cols.next().expect("summon_nbt column");
                let live_expected = parse_exact_snbt(cols.next().expect("live_item_snbt column"));
                let reloaded_expected =
                    parse_exact_snbt(cols.next().expect("reloaded_item_snbt column"));
                assert_eq!(cols.next(), None, "unexpected extra column in {case}");

                let Some(Target::Eye(eye)) = game
                    .summon_with_nbt(lp, "minecraft:eye_of_ender", [5.5, 64.0, 5.5], nbt)
                    .unwrap()
                else {
                    panic!("the eye summon admits an eye of ender")
                };
                assert_eq!(
                    saved_item(game, lp, eye),
                    live_expected,
                    "26.3 live, {case}: {nbt}"
                );

                let key = entity_key(lp, eye).unwrap();
                assert!(lp.common.lv.bodies.eyes.get(key).is_some());
                let saved = game.eye_to_nbt(lp, key, true).unwrap();
                discard_eye(game, lp, eye);
                let reloaded = game.load_eye(lp, saved).unwrap();
                assert_eq!(
                    saved_item(game, lp, reloaded),
                    reloaded_expected,
                    "26.3 reloaded, {case}: {nbt}"
                );
                discard_eye(game, lp, reloaded);
                checked += 1;
            }
            assert!(checked > 0, "expected at least one 26.3 witness row");
        });
    });
}
