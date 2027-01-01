#![cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_sim::mobs::Species;
#[cfg(test)]
mod mod_parrot_tests {
    use super::*;
    use mod_api::EntityId;
    use std::sync::Arc;
    use sunrise_gameplay::game::shoulders::shoulder_variants;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::motion::PlayerMotion;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    /// A parrot lands on its owner's shoulder by its class, saved there as
    /// itself, so a content mod's parrot type (#4031) does too, under its own
    /// id: it comes back off through the same load as any saved mob, which
    /// `a_mod_tameable_type_saves_and_loads_its_owner` covers for mod types
    /// (this game's resources have none). Only the vanilla parrot gets a
    /// shoulder variant, as `ServerPlayer.extractParrotVariant` reads only that
    /// id: a mod draws its own parrot there.
    #[test]
    #[ignore = "daily"]
    fn a_mod_parrot_type_rides_a_shoulder_as_itself() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let owner = [1, 2, 3, 4];
                game.level.player_uuid = Some(owner);
                let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 100.0, 0.5));
                player.ground.on_ground = true;
                lp.common.pl.player.set_live(player);
                let parrot = game
                    .res
                    .mob_types()
                    .get("minecraft:parrot")
                    .cloned()
                    .unwrap();
                let mut macaw = (*parrot).clone();
                macaw.id = "ruby:macaw".into();
                for (n, (kind, variant)) in [(parrot, Some(0)), (Arc::new(macaw), None)]
                    .into_iter()
                    .enumerate()
                {
                    let id = kind.id.clone();
                    let mob = 9 + n as u32;
                    let mut bird = Mob::new(kind, 0.0);
                    bird.extra.tame = true;
                    bird.extra.owner = Some(owner);
                    let base = EntityBase::new(
                        EntityId::new(mob).unwrap(),
                        bird.kind.type_key,
                        [0, 0, 0, mob as i32],
                        Vec3::new(0.5, 100.0, 0.5),
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), bird);
                    game.parrot_to_shoulder(lp, mob);
                    let extra = lp.pl.data.persistent.as_ref();
                    let left = extra.and_then(|e| e.get("ShoulderEntityLeft"));
                    assert_eq!(
                        left.and_then(|t| t.get("id")).cloned(),
                        Some(Tag::String(id.as_str().into())),
                        "{id} is saved on the shoulder as itself"
                    );
                    assert_eq!(shoulder_variants(extra), [variant, None], "{id}");
                    game.level_data.game_time += 40;
                    game.remove_entities_on_shoulder(lp);
                    if variant.is_some() {
                        let back = lp
                            .common
                            .lv
                            .bodies
                            .mobs
                            .iter()
                            .find(|(key, m)| {
                                !lp.common.lv.store.base(*key).unwrap().is_removed()
                                    && m.kind.id == id
                            })
                            .map(|(_, m)| m)
                            .expect("it comes back off the shoulder");
                        assert_eq!(
                            (back.species(), back.extra.owner),
                            (Species::Parrot, Some(owner)),
                            "{id}"
                        );
                    }
                    lp.pl.data.persistent = None;
                    lp.common.lv.bodies.mobs = Default::default();
                }
            })
        });
    }
}
