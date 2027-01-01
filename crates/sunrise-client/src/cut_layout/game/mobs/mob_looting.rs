#![cfg(test)]
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::Mob;
use sunrise_sim::mobs::finalize;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::mobs::equip::Slot;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };

    fn admit(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        name: &str,
        at: Vec3,
    ) -> EntityKey {
        let kind = game.res.mob_types().get(name).unwrap().clone();
        let mob = Mob::new(kind, 0.0);
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob)
    }

    /// What the part of an iron helmet answers to `can_equip`: yes for one entity type only,
    /// and only while that entity stands at or above y 64, read through the `Host`.
    #[derive(Clone)]
    struct OnlyFor(&'static str, Arc<Mutex<Vec<(String, u32)>>>);
    #[mod_api::sunrise_part]
    impl mod_api::ItemPart for OnlyFor {
        fn can_equip(&self, host: &dyn mod_api::Host, event: &mut mod_api::CanEquipEvent<'_>) {
            let entity = event.entity.entity();
            (self.1.lock().unwrap()).push((event.slot.to_owned(), entity.id().get()));
            let standing = entity.position(host).is_some_and(|[_, y, _]| y >= 64.0);
            event.can_equip = event.kind == self.0 && standing;
        }
    }
    struct Hatter(OnlyFor);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Hatter {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            let helmet = r.item_key("minecraft:iron_helmet");
            r.item_part(helmet, self.0.clone());
        }
    }

    /// `Mob.equipItemIfPossible` asks `isEquippableInSlot` first, and `IItemExtension.canEquip`
    /// is that answer: a part of the iron helmet that accepts only skeletons keeps it off a
    /// zombie that would take it, and puts it on a skeleton, unless the skeleton stands lower
    /// than the part allows. Items without a part follow their component.
    #[test]
    #[ignore = "daily"]
    fn a_can_equip_part_decides_which_mob_wears_a_picked_up_item() {
        let asked = Arc::default();
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "hatter",
            Box::new(Hatter(OnlyFor("minecraft:skeleton", Arc::clone(&asked)))),
        )]
        .into();
        crate::entry::install_client_hooks();
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_resident_game(|game| {
                game.with_turn(|game, lp| {
                    let [zombie, skeleton, low_skeleton] = [
                        (1u32, "minecraft:zombie", 64.0),
                        (2, "minecraft:skeleton", 64.0),
                        (3, "minecraft:skeleton", 60.0),
                    ]
                    .map(|(id, name, y)| admit(game, lp, id, name, Vec3::new(0.5, y, 0.5)));
                    let worn = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                                lp: &sunrise_gameplay::game::server_side::ServerTurn,
                                key: EntityKey,
                                slot: Slot| {
                        lp.common
                            .lv
                            .bodies
                            .mobs
                            .get(key)
                            .and_then(|mob| finalize::item(mob, slot.index()))
                            .map(|item| item.to_string())
                    };
                    let helmet = ItemStack::new("minecraft:iron_helmet", 1);
                    sunrise_gameplay_common::game::equip_answers::take_equip_conversions();
                    // The zombie is refused, and nothing it was asked about changed.
                    assert_eq!(game.equip_item_if_possible(lp, zombie, &helmet), None);
                    assert_eq!(worn(game, lp, zombie, Slot::Head), None);
                    assert_eq!(worn(game, lp, zombie, Slot::MainHand), None);
                    assert_eq!(
                        std::mem::take(&mut *asked.lock().unwrap()),
                        [("head".to_owned(), 1)]
                    );
                    // The skeleton is accepted.
                    assert_eq!(game.equip_item_if_possible(lp, skeleton, &helmet), Some(1));
                    assert_eq!(
                        worn(game, lp, skeleton, Slot::Head).as_deref(),
                        Some("minecraft:iron_helmet")
                    );
                    assert_eq!(
                        std::mem::take(&mut *asked.lock().unwrap()),
                        [("head".to_owned(), 2)]
                    );
                    // A skeleton standing below y 64 is refused: the part reads where it is.
                    assert_eq!(game.equip_item_if_possible(lp, low_skeleton, &helmet), None);
                    assert_eq!(worn(game, lp, low_skeleton, Slot::Head), None);
                    assert_eq!(
                        std::mem::take(&mut *asked.lock().unwrap()),
                        [("head".to_owned(), 3)]
                    );
                    assert_eq!(
                        sunrise_gameplay_common::game::equip_answers::take_equip_conversions(),
                        3,
                        "one preparation per mob pickup attempt"
                    );
                    // No part for a diamond helmet: the zombie takes it as vanilla.
                    let diamond = ItemStack::new("minecraft:diamond_helmet", 1);
                    assert_eq!(game.equip_item_if_possible(lp, zombie, &diamond), Some(1));
                    assert_eq!(
                        worn(game, lp, zombie, Slot::Head).as_deref(),
                        Some("minecraft:diamond_helmet")
                    );
                    assert!(asked.lock().unwrap().is_empty());
                    assert_eq!(
                        sunrise_gameplay_common::game::equip_answers::take_equip_conversions(),
                        0
                    );
                });
            });
        });
    }

    /// `getEquipmentSlotForItem` and `isEquippableInSlot` read the stack's own `equippable`, with
    /// no part installed: a zombie holds an iron helmet whose component is removed in its main
    /// hand, wears one overridden for the feet on its feet, and takes none whose
    /// `allowed_entities` leaves zombies out, an explicitly empty list included.
    #[test]
    #[ignore = "daily"]
    fn a_mob_reads_the_picked_up_stacks_own_equippable() {
        use sunrise_core::nbt::Tag;

        let helmet = |fields: Option<Vec<(&str, Tag)>>| {
            let mut helmet = ItemStack::new("minecraft:iron_helmet", 1);
            let (id, value) = match fields {
                Some(fields) => ("minecraft:equippable", Tag::compound(fields)),
                None => ("!minecraft:equippable", Tag::Compound(Default::default())),
            };
            helmet.data_mut().set_other(id, Some(value));
            helmet
        };
        let slot = |name: &str| ("slot", Tag::String(name.into()));
        let allowed = |list: Vec<Tag>| ("allowed_entities", Tag::List(list));
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let [plain, feet_mob, skeleton_mob, nobody_mob] = [1u32, 2, 3, 4].map(|id| {
                    admit(
                        game,
                        lp,
                        id,
                        "minecraft:zombie",
                        Vec3::new(0.5 + f64::from(id) * 4.0, 64.0, 0.5),
                    )
                });
                let worn = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                            lp: &sunrise_gameplay::game::server_side::ServerTurn,
                            key: EntityKey| {
                    [Slot::MainHand, Slot::Head, Slot::Feet]
                        .into_iter()
                        .find(|slot| {
                            lp.common
                                .lv
                                .bodies
                                .mobs
                                .get(key)
                                .and_then(|mob| finalize::item(mob, slot.index()))
                                .is_some()
                        })
                };
                assert_eq!(
                    game.equip_item_if_possible(lp, plain, &helmet(None)),
                    Some(1)
                );
                assert_eq!(worn(game, lp, plain), Some(Slot::MainHand));
                let feet = helmet(Some(vec![slot("feet")]));
                assert_eq!(game.equip_item_if_possible(lp, feet_mob, &feet), Some(1));
                assert_eq!(worn(game, lp, feet_mob), Some(Slot::Feet));
                let skeletons = vec![Tag::String("skeleton".into())];
                let skeletons = helmet(Some(vec![slot("head"), allowed(skeletons)]));
                assert_eq!(
                    game.equip_item_if_possible(lp, skeleton_mob, &skeletons),
                    None
                );
                assert_eq!(worn(game, lp, skeleton_mob), None);
                let nobody = helmet(Some(vec![slot("head"), allowed(Vec::new())]));
                assert_eq!(game.equip_item_if_possible(lp, nobody_mob, &nobody), None);
                assert_eq!(worn(game, lp, nobody_mob), None);
            });
        });
    }
}
