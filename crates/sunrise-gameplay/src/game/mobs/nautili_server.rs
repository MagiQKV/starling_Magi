use crate::game::ServerGame;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use crate::game::server_side::trading::mob_body;
use sunrise_core::random::RandomSource;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::{equip::equippable_in_slot, nautilus};
use sunrise_sim::store::key::EntityKey;

impl ServerGame<'_> {
    /// `AbstractNautilus.mobInteract`. Returns whether the click was used.
    pub fn interact_nautilus(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let Some((m, base)) = mob_body(lp, key) else {
            return false;
        };
        let (id, at) = (base.id.get(), base.position().components());
        if !sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
            || Some(id) == self.server_acting_vehicle_id(lp)
        {
            return false;
        }
        let taming: Vec<String> = self
            .common
            .res
            .items()
            .item_tags
            .get("minecraft:nautilus_taming_items")
            .map(|t| t.iter().cloned().collect())
            .unwrap_or_default();
        let food = nautilus::is_food(m, item, &taming);
        let sneaking = self.server_acting_sneak(lp);
        let tame = m.extra.tame;
        if m.is_baby() {
            // Animal.mobInteract: food grows a baby up by a tenth.
            if !food {
                return false;
            }
            let mut base = *base;
            let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
                return false;
            };
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                return false;
            };
            if !synced.age_locked() {
                let secs = ((-m.extra.age / 20) as f32 * 0.1) as i32;
                sunrise_sim::mobs::ai::age_up(m, &mut base, &mut synced, secs, true);
            }
            let sound = nautilus::eat_sound(m);
            self.settle_mob_row(lp, key, Some(&base), Some(&synced));
            self.use_nautilus_food(lp, item);
            self.nautilus_sound(lp, key, sound);
            return true;
        }
        // Shift + use on a tame adult opens its saddle and armour screen.
        if tame && sneaking {
            self.server_request_mount_menu(lp, key);
            return true;
        }
        if !item.is_empty() {
            if !tame && food {
                // tryToTame: one time in three.
                self.use_nautilus_food(lp, item);
                let rolled = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(key)
                    .is_some_and(|m| m.random.next_int_bound(3).unwrap_or(1) == 0);
                let acting = self.acting_player_uuid(lp);
                let (tamer, tamer_entity_id) = (self.native_acting_id(lp), self.own_entity_id(lp));
                let tamed = rolled && !self.animal_tame_cancelled(lp, key, tamer, tamer_entity_id);
                if tamed && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    m.extra.tame = true;
                    m.extra.owner = Some(acting);
                    m.persistent = true;
                    m.nav_stop();
                }
                if tamed {
                    self.write_back_mob(lp, key, None);
                    self.set_event_ai_target(lp, id, None, self.server.players.actor_conn());
                }
                let Some((m, _)) = mob_body(lp, key) else {
                    return true;
                };
                let sound = nautilus::eat_sound(m);
                // TamableAnimal.spawnTamingParticles (entity event 7 or 6).
                self.mob_event_particles(lp, id, if tamed { 7 } else { 6 });
                self.nautilus_sound(lp, key, sound);
                if tamed
                    && let Some(r) = sunrise_sim::mobs::mob_read(
                        &lp.common.lv.bodies.mobs,
                        &lp.common.lv.store,
                        key,
                    )
                {
                    let view = self.mob_entity(lp, r.mob, r.base, r.synced);
                    self.trigger_entity(lp, "minecraft:tame_animal", "entity", &view);
                    self.pet_tamed(lp, key);
                }
                return true;
            }
            let Some((m, _)) = mob_body(lp, key) else {
                return false;
            };
            if food
                && sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                    .is_some_and(|s| s.health() < m.attrs.max_health)
            {
                // feed(player, hand, stack, 2, 1).
                let sound = nautilus::eat_sound(m);
                // TamableAnimal.feed: 2 x the food's nutrition, 1 without a food component.
                let nutrition = self
                    .common
                    .res
                    .items()
                    .get(item)
                    .and_then(|i| i.food.as_ref())
                    .map(|f| f.0 as i32);
                if let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key)
                    && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
                    && let Some(base) = lp.common.lv.store.base(key)
                {
                    m.heal(
                        base,
                        &mut synced,
                        &self.common.loop_context,
                        &|| crate::game::entity_server::hit_reads_of!(lp; self),
                        nautilus::feed_heal(nutrition),
                    );
                    self.write_back_mob(lp, key, Some(&synced));
                }
                self.use_nautilus_food(lp, item);
                self.nautilus_sound(lp, key, sound);
                return true;
            }
            // Equippable.equipOnInteract: a saddle or nautilus armour on a tame adult.
            let wears_body = lp.common.pl.inventory[lp.common.pl.selected]
                .as_ref()
                .is_some_and(|stack| {
                    equippable_in_slot(
                        self.items(),
                        stack,
                        "body",
                        sunrise_sim::mobs::species::vanilla_id(m.species()),
                    )
                });
            let saddled = m.extra.saddled();
            let bodied = m.extra.body_id().is_some();
            if item == "minecraft:saddle" && tame && !saddled {
                let held = lp.common.pl.inventory[lp.common.pl.selected].clone();
                let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                    return false;
                };
                m.set_saddle(held.map(|s| ItemStack { count: 1, ..s }));
                let sound = nautilus::saddle_sound(m);
                self.nautilus_sound(lp, key, sound);
                self.consume_held(lp);
                self.mob_equip_event(lp, id, at, true);
                return true;
            }
            if wears_body && tame && !bodied {
                let held = lp.common.pl.inventory[lp.common.pl.selected].clone();
                let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                    return false;
                };
                m.extra
                    .set_body_stack(held.map(|s| ItemStack { count: 1, ..s }));
                self.nautilus_sound(lp, key, "item.armor.equip_nautilus");
                self.consume_held(lp);
                self.mob_equip_event(lp, id, at, true);
                return true;
            }
        }
        if tame && !food {
            // doPlayerRide: `startRiding` keeps the rider's view.
            if !self.native_may_board(lp, id) {
                return true;
            }
            self.break_leash(lp, id, true, false);
            lp.common.pl.mount.reset_jump();
            self.start_riding(lp, id);
            return true;
        }
        // Animal.mobInteract: a tame adult fed at full health falls in love.
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return false;
        };
        if food && m.extra.age == 0 && m.extra.in_love <= 0 {
            m.extra.in_love = 600;
            m.extra.love_player = true;
            let sound = nautilus::eat_sound(m);
            let kind = m.kind.id.clone();
            self.set_living_love(lp, key, Some(self.server.players.actor_conn()));
            self.native_entity_enter_love_mode(lp, id, &kind, self.server.players.actor_uuid());
            self.use_nautilus_food(lp, item);
            self.nautilus_sound(lp, key, sound);
            // Animal.setInLove: entity event 18.
            self.mob_event_particles(lp, id, 18);
            return true;
        }
        false
    }
    pub(in crate::game::server_side) fn item_tagged(&self, tag: &str, item: &str) -> bool {
        self.common
            .res
            .items()
            .item_tags
            .get(tag)
            .is_some_and(|t| t.contains(item))
    }
    /// `AbstractNautilus.interact`: any click on a nautilus makes it persistent first.
    pub(in crate::game::server_side) fn nautilus_clicked(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: Option<i32>,
    ) {
        let Some(id) = id.and_then(|id| u32::try_from(id).ok()) else {
            return;
        };
        let Some(m) = self.mob_object_mut(lp, id) else {
            return;
        };
        if nautilus::is_nautilus(m.species()) {
            m.persistent = true;
        }
    }
    pub(in crate::game::server_side) fn nautilus_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        sound: &str,
    ) {
        let Some((m, base)) = mob_body(lp, key) else {
            return;
        };
        let at = m.center(base).components();
        self.server_play_sound(&format!("minecraft:{sound}"), at, 1.0, 1.0);
    }
    /// `AbstractNautilus.usePlayerItem`: bucketed fish leave a water bucket.
    pub(in crate::game::server_side) fn use_nautilus_food(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        item: &str,
    ) {
        let bucket = self.item_tagged("minecraft:nautilus_bucket_food", item);
        self.consume_held(lp);
        if bucket && !lp.common.pl.creative {
            let water = ItemStack::new("minecraft:water_bucket", 1);
            if lp.common.pl.inventory[lp.common.pl.selected].is_none() {
                lp.common.pl.inventory[lp.common.pl.selected] = Some(water);
            } else if let Some(rest) = self.add_stack_to_inventory(lp, water) {
                let at = self.common.eye_position(&lp.common).unwrap_or([0.0; 3]);
                self.spawn_item(lp, rest, at, [0.0; 3], 40);
            }
        }
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

use sunrise_gameplay_common::game::tables::GameItems as _;
