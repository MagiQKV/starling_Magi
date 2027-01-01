use std::sync::{Arc, Mutex};
use sunrise_core::geometry::Direction;
use sunrise_gameplay::dispense_rules::{Slot, mob_slot_item};
use sunrise_items::items::ItemStack;
#[derive(Clone)]
struct Accept23(Arc<Mutex<Vec<u32>>>);
#[mod_api::sunrise_part]
impl mod_api::ItemPart for Accept23 {
    fn can_equip(&self, host: &dyn mod_api::Host, event: &mut mod_api::CanEquipEvent<'_>) {
        assert_eq!(event.stack.count(), 3);
        assert_eq!(event.entity.entity().position(host).unwrap()[1], 64.0);
        assert!(event.entity.entity().kind(host).is_some());
        assert!(
            event
                .entity
                .with_equipment(host, mod_api::EquipmentSlot::Head, |_| ())
                .is_none()
        );
        self.0.lock().unwrap().push(event.entity.id().get());
        event.can_equip = event.entity.id().get() == 23;
    }
}
struct Register(Accept23);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Register {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let helmet = r.item_key("minecraft:iron_helmet");
        r.item_part(helmet, self.0.clone());
    }
}
#[test]
#[ignore = "daily"]
fn crown_is_prepared_once_for_three_and_eight_dispenser_candidates() {
    for ids in [vec![21, 22, 23], vec![16, 17, 18, 19, 20, 21, 22, 23]] {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "equip_counter",
            Box::new(Register(Accept23(asked.clone()))),
        )]
        .into();
        crate::entry::install_client_hooks();
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                    let kind = game
                        .res
                        .mob_types()
                        .get("minecraft:zombie")
                        .unwrap()
                        .clone();
                    let at = sunrise_core::geometry::Vec3::new(6.5, 64.0, 5.5);
                    for id in &ids {
                        let mut mob = sunrise_sim::mobs::Mob::new(kind.clone(), 0.0);
                        mob.extra.pick_up_loot = true;
                        let base = sunrise_sim::store::base::EntityBase::new(
                            mod_api::EntityId::new(*id).unwrap(),
                            mob.kind.type_key,
                            [0, 0, 0, *id as i32],
                            at,
                            sunrise_sim::store::base::DEFAULT_MAX_AIR,
                        );
                        game.admit_new_mob(
                            lp,
                            base,
                            sunrise_sim::store::cold::ColdBase::new(),
                            mob,
                        );
                    }
                    let mut helmet = ItemStack::new("minecraft:iron_helmet", 3);
                    helmet.set_crafting_enchantments(vec![("minecraft:protection".into(), 4)]);
                    helmet.data_mut().custom_name =
                        Some(sunrise_core::nbt::Tag::String("Crown".into()));
                    sunrise_gameplay_common::game::equip_answers::take_equip_conversions();
                    assert!(game.dispense_equipment(lp, (5, 64, 5), Direction::East, &mut helmet));
                    assert_eq!(helmet.count, 2);
                    assert_eq!(*asked.lock().unwrap(), ids);
                    assert_eq!(
                        sunrise_gameplay_common::game::equip_answers::take_equip_conversions(),
                        1
                    );
                    for (key, mob) in lp.common.lv.bodies.mobs.iter() {
                        let id = lp.common.lv.store.base(key).unwrap().id.get();
                        if ids.contains(&id) {
                            assert_eq!(mob_slot_item(mob, Slot::Head).is_some(), id == 23);
                        }
                    }
                })
            });
        });
    }
}
