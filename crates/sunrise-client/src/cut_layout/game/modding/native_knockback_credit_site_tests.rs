//! Pushes that no melee path starts still carry their owner as `living_knockback`'s kill
//! credit: owned evoker fangs, a harming splash potion and a harming area cloud, each heard by
//! a real listener, with the credit it received and the motion it left.
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::server_side::potions_server::PotionOwner;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::Who;
use {
    crate::game::server_side::native_knockback_tests::assert_sword_credit_reached_the_push,
    crate::game::server_side::native_knockback_tests::credit_pig,
    crate::game::server_side::native_knockback_tests::heard,
    crate::game::server_side::native_knockback_tests::sword_evoker,
};

fn credited_push(hit: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    let mut pushed = Vec3::ZERO;
    let heard = heard(|game, log| {
        game.with_turn(|game, lp| {
            log.lock().unwrap().reduce_sword_credit = true;
            credit_pig(game, lp);
            sword_evoker(game, lp);
        });
        hit(game);
        game.with_turn(|_, lp| {
            let pig = lp
                .common
                .lv
                .store
                .by_id(mod_api::EntityId::new(100).unwrap())
                .and_then(|occupant| occupant.entity_key())
                .unwrap();
            pushed = lp.common.lv.store.base(pig).unwrap().velocity;
        });
    });
    assert_sword_credit_reached_the_push(&heard, pushed);
}

#[test]
#[ignore = "daily"]
fn owned_fangs_credit_their_evoker_and_its_sword() {
    credited_push(|game| {
        game.with_turn(|game, lp| {
            // Bites on this tick, at the pig's feet.
            game.add_fangs(lp, [0.0, 0.0, 0.0], 0.0, -7, 50);
            game.tick_fangs_now(lp).unwrap();
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_harming_splash_potion_credits_its_thrower_and_its_sword() {
    credited_push(|game| {
        game.with_turn(|game, lp| {
            let mut potion = ItemStack::new("minecraft:splash_potion", 1);
            potion.data_mut().potion = Some("minecraft:harming".into());
            let owner = PotionOwner {
                attacker: Some(50),
                ..Default::default()
            };
            game.splash(
                lp,
                &potion,
                Vec3::new(0.0, 0.0, 0.0),
                None,
                None,
                0,
                0,
                &owner,
                true,
                Vec3::ZERO,
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_harming_area_cloud_credits_its_owner_and_its_sword() {
    credited_push(|game| {
        game.with_turn(|game, lp| {
            let text =
                sunrise_game_data::text::Text::translate("entity.minecraft.area_effect_cloud", &[]);
            game.cloud_affect(
                lp,
                sunrise_gameplay_common::game::potions_common::Victim::Mob(100),
                &[sunrise_level::effects::EffectInstance::new(
                    "instant_damage",
                    1,
                    0,
                )],
                1.0,
                [0.0, 0.0, 0.0],
                &text,
                (Some(Who::Mob(50)), None),
                None,
            );
        });
    });
}
