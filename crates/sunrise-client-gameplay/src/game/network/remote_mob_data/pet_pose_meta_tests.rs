//! A cat's chest/bed pose is `TamableAnimal.DATA_FLAGS_ID` bit 1, which the client draws, not the order.
use super::apply;
use sunrise_protocol::entity_data::{Value, serializer as s};
use sunrise_protocol::registry::Builtin;
use sunrise_sim::mobs::{Mob, MobTypes, tame};

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/sunrise-client")
        .join(sunrise_core::VANILLA_VERSION)
}

/// A cat as a client spawns it (None without the prepared resources).
fn cat() -> Option<Mob> {
    let types = MobTypes::load(&root()).ok()?;
    let kind = std::sync::Arc::new(types.types.get("minecraft:cat")?.clone());
    let mut m = Mob::new(kind, 0.0);
    super::client_defaults(&mut m);
    Some(m)
}

#[test]
fn a_cat_on_a_chest_sits_for_the_other_players_too() {
    if cat().is_none() {
        return;
    }
    // Tamed and ordered to sit, but in water: bit 1 clear, tame in bit 2.
    let ordered: &[(u8, i32, Value)] = &[(18, s::BYTE, Value::Byte(4))];
    // The chest goal writes the pose: bit 1 and tame.
    let on_chest: &[(u8, i32, Value)] = &[(18, s::BYTE, Value::Byte(5))];
    for (sent, sits) in [(ordered, false), (on_chest, true)] {
        let mut client = cat().unwrap();
        let base = super::tests::fixture_base(&client);
        apply(&mut client, &base, sent, &Builtin::default(), 99);
        assert!(client.extra.tame, "the tame flag reached the client");
        assert_eq!(
            tame::cat_sitting(&client),
            sits,
            "the client draws the host's pose"
        );
        assert!(
            !client.extra.sitting,
            "the order stays on the host: bit 1 is the pose"
        );
    }
}
