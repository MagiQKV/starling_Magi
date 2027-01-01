//! Respawned player consume and death-protection effects resolve the live body incarnation.
#![cfg(test)]

use mod_api::{ConsumeEffectEvent, Hooks, ModEntry, ServerHost};
use std::sync::{Arc, Mutex};
use sunrise_core::nbt::Tag;
use sunrise_gameplay::game::server_side::native_guest_turn_tests::with_guests;
use sunrise_gameplay_common::game::{
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _, tables::GameItems as _,
};
use sunrise_items::items::{ItemStack, parse_consumable};

#[derive(Debug, Default, PartialEq)]
struct Rebodied {
    kind: String,
    living: bool,
    before: Option<(bool, bool)>,
    removed: Option<bool>,
    after: Option<(bool, bool)>,
}

struct RemovesPoison(Arc<Mutex<Vec<Rebodied>>>);
#[mod_api::__subscriptions]
impl Hooks for RemovesPoison {
    fn consume_effect(&self, host: &mut dyn ServerHost, event: &mut ConsumeEffectEvent<'_>) {
        use std::ops::ControlFlow;
        let poison = host.effect_key("minecraft:poison").unwrap();
        let speed = host.effect_key("minecraft:speed").unwrap();
        let mut seen = Rebodied {
            kind: event.kind.to_owned(),
            ..Rebodied::default()
        };
        if let Some(living) = host.living(event.user) {
            let held = |host: &mut dyn ServerHost| {
                let (mut has_poison, mut has_speed) = (false, false);
                living
                    .visit_effects(host, &mut |effect| {
                        has_poison |= effect.id == poison;
                        has_speed |= effect.id == speed;
                        ControlFlow::Continue(())
                    })
                    .ok()
                    .map(|_| (has_poison, has_speed))
            };
            seen.living = true;
            seen.before = held(host);
            seen.removed = Some(living.remove_effect(host, poison));
            seen.after = held(host);
        }
        self.0.lock().unwrap().push(seen);
    }
}

#[test]
#[ignore = "daily"]
fn a_respawned_players_consume_and_totem_effects_reach_their_live_body() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new(
        "rebody_meal",
        Box::new(RemovesPoison(heard.clone())),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_guests(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                game.server
                    .session
                    .install_fixture_root(lp.lv.save.0.root.clone());
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update_all(|guest| guest.placed = false);
                game.lan_guest_joined(lp, 12, [0.5, 64.0, 0.5], None);
                let first = game.entity(lp, 12).unwrap();
                let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                game.server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .body_parts()
                    .death
                    .dead = true;
                game.guest_respawn(lp, 12);
                let user = game.entity(lp, 12).unwrap();
                assert_ne!(user, first, "the respawn must have replaced the body");
                assert_ne!(user.incarnation(), mod_api::Incarnation::ENTITY);
                // A body still loading its first chunks takes no damage.
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update_all(|guest| guest.load_timeout = 0);

                let mut totem = ItemStack::new("minecraft:stick", 1);
                totem.data_mut().set_other(
                    "minecraft:death_protection",
                    Some(Tag::compound([(
                        "death_effects",
                        Tag::List(vec![Tag::compound([(
                            "type",
                            Tag::String("rebody_meal:totem".into()),
                        )])]),
                    )])),
                );
                let apple = ItemStack::new("minecraft:apple", 1);
                let info = game.items().get(&apple.item).unwrap().clone();
                let consumable = parse_consumable(&serde_json::json!({
                    "on_consume_effects": [{"type": "rebody_meal:finish"}]
                }))
                .unwrap();
                let afflict = |lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                    for id in ["poison", "speed"] {
                        lp.common
                            .pl
                            .potion_effects
                            .add(sunrise_level::effects::EffectInstance::new(id, 600, 0));
                    }
                };

                game.as_player(lp, 12, |game, lp| {
                    afflict(lp);
                    lp.common.pl.creative = false;
                    lp.common.pl.inventory[lp.common.pl.selected] = Some(apple.clone());
                    game.finish_consuming(lp, &info, &consumable, &apple);
                })
                .unwrap();
                game.guest_struck_by(lp, 12, |game, lp| {
                    afflict(lp);
                    lp.common.pl.inventory[lp.common.pl.selected] = Some(totem.clone());
                    assert!(game.hurt_player_from(
                        lp,
                        100.0,
                        None,
                        "minecraft:generic",
                        sunrise_gameplay_common::game::creatures::KnownCause::None,
                        false
                    ));
                })
                .unwrap();
            });
        });
    });
    let expected = |kind: &str| Rebodied {
        kind: kind.to_owned(),
        living: true,
        before: Some((true, true)),
        removed: Some(true),
        after: Some((false, true)),
    };
    assert_eq!(
        *heard.lock().unwrap(),
        [
            expected("rebody_meal:finish"),
            expected("rebody_meal:totem")
        ]
    );
}
