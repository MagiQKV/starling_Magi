//! `Strider.canAddPassenger` refuses a rider while the strider's eye is in
//! lava, though `Strider.mobInteract` still consumes the click; a strider
//! standing in lava with its eye above the surface and one in water both take
//! the rider.
use crate::game::server_side::mounts::tests::server_game;
use mod_api::EntityId;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};

/// Runs the fluid scan `Entity.updateFluidInteraction` would do on the mob's
/// next tick, over the game's current world.
fn scan_fluids(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    key: EntityKey,
) {
    let mut base = *lp.common.lv.store.base(key).unwrap();
    let fluids = {
        let at = sunrise_gameplay::game::server_side::ServerAtRef {
            g: &*game,
            lp: &*lp,
        };
        let w = at.mob_world_base(&[]);
        let m = lp.common.lv.bodies.mobs.get(key).unwrap();
        w.fluids(m.bounds(&base), m.eye_y(&base))
    };
    lp.common.lv.bodies.mobs.get_mut(key).unwrap().fluids =
        sunrise_sim::mobs::MobFluids::store(fluids, &mut base.flags);
    game.commit_base(lp, key, &base);
}

#[test]
#[ignore = "daily"]
fn a_strider_with_its_eyes_in_lava_refuses_a_rider() {
    let mut resources = None;
    let Some(mut game) = server_game(&mut resources) else {
        return;
    };
    game.with_turn(|game, lp| {
        let (air, lava, water) = {
            let registry = game.pack.assets.registry;
            (
                registry.default_state("minecraft:air").unwrap(),
                registry.default_state("minecraft:lava").unwrap(),
                registry.default_state("minecraft:water").unwrap(),
            )
        };
        let kind = game
            .res
            .mob_types()
            .get("minecraft:strider")
            .unwrap()
            .clone();
        let base = EntityBase::new(
            EntityId::new(42).unwrap(),
            kind.type_key,
            [0, 0, 0, 42],
            Vec3::new(0.5, 64.0, 0.5),
            DEFAULT_MAX_AIR,
        );
        let mut strider = Mob::new(kind, 0.0);
        strider.set_saddle(Some(ItemStack::new("minecraft:saddle", 1)));
        lp.common.lv.bodies.mobs = Default::default();
        let key = game.admit_new_mob(lp, base, ColdBase::new(), strider);
        *game.held_mut(&mut lp.common) = None;

        // Lava over the strider's feet and its eye (y + 1.445, 0.85 of its 1.7).
        for y in [64, 65] {
            lp.common.lv.world.set(0, y, 0, lava).unwrap();
        }
        scan_fluids(game, lp, key);
        assert!(
            lp.common
                .lv
                .store
                .base(key)
                .unwrap()
                .flags
                .contains(sunrise_sim::store::base::BaseFlags::IN_LAVA),
            "the strider stands in lava"
        );
        assert!(
            lp.common
                .lv
                .bodies
                .mobs
                .get(key)
                .unwrap()
                .fluids
                .eye_in_lava,
            "its eye is in the lava"
        );
        assert!(
            game.interact_mount(lp, key, ""),
            "Strider.mobInteract still consumes the click"
        );
        assert_eq!(
            game.side_player_vehicle(lp),
            None,
            "Strider.canAddPassenger refuses the rider"
        );

        // Lava at its feet alone, its eye above the surface: `isEyeInFluid`, not
        // the body in lava, is what closes the seat.
        lp.common.lv.world.set(0, 65, 0, air).unwrap();
        scan_fluids(game, lp, key);
        assert!(
            lp.common
                .lv
                .store
                .base(key)
                .unwrap()
                .flags
                .contains(sunrise_sim::store::base::BaseFlags::IN_LAVA)
        );
        assert!(
            !lp.common
                .lv
                .bodies
                .mobs
                .get(key)
                .unwrap()
                .fluids
                .eye_in_lava
        );
        assert!(game.interact_mount(lp, key, ""));
        assert_eq!(game.side_player_vehicle(lp), Some(42));

        // Water in the eyes does not stop it: only lava does.
        game.stop_riding(lp);
        for y in [64, 65] {
            lp.common.lv.world.set(0, y, 0, water).unwrap();
        }
        scan_fluids(game, lp, key);
        assert!(
            lp.common
                .lv
                .bodies
                .mobs
                .get(key)
                .unwrap()
                .fluids
                .eye_in_water
        );
        assert!(
            !lp.common
                .lv
                .bodies
                .mobs
                .get(key)
                .unwrap()
                .fluids
                .eye_in_lava
        );
        assert!(game.interact_mount(lp, key, ""));
        assert_eq!(game.side_player_vehicle(lp), Some(42));
    });
}
