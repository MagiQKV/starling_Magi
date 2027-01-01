//! A drinking witch shows her drink on her own flag, with her living flags 0 (no item use).
use crate::game::client_side::remote_mob_data::tests::{fixture_base, fixture_mob};
use sunrise_protocol::entity_data::{Value, serializer as s};
use sunrise_protocol::registry::Builtin;
use sunrise_sim::mobs::Mob;

fn apply_to(m: &mut Mob, values: &[(u8, i32, Value)]) {
    let base = fixture_base(m);
    super::apply(m, &base, values, &Builtin::default(), 99);
}

#[test]
fn a_drinking_witch_shows_her_own_flag_and_no_item_use() {
    let mut witch = fixture_mob("minecraft:witch");
    apply_to(
        &mut witch,
        &[
            (8, s::BYTE, Value::Byte(0)),
            (17, s::BOOLEAN, Value::Bool(true)),
        ],
    );
    assert!(witch.extra.flag, "the drink shows from her own flag");
    assert_eq!(witch.extra.using_item, 0, "living flags stay 0");

    apply_to(&mut witch, &[(17, s::BOOLEAN, Value::Bool(false))]);
    assert!(!witch.extra.flag, "the drink is done");

    apply_to(&mut witch, &[(8, s::BYTE, Value::Byte(1))]);
    assert_eq!(
        witch.extra.using_item, 1,
        "a use she starts is a living flag"
    );
}
