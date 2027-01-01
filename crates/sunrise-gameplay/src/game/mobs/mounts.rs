//! Riding horses, donkeys and mules: feeding (`handleEating`), saddles, armour and chests, mounting, the rider's control and jump bar (`LocalPlayer.aiStep`'s riding jump), positioning, dismounting, and the mount's health and jump bar on the HUD.
use crate::game::ServerGame;
use crate::game::server_side::actors::{ActorRef, Actors};
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use crate::game::server_side::ride_transitions::RideCause;
use crate::game::server_side::server_facts::ServerFacts;
use crate::game::server_side::trading::mob_body;
use mod_api::EntityId;
use sunrise_core::{
    geometry::{Aabb, Vec3, VoxelShape},
    random::RandomSource,
};
use sunrise_gameplay_common::game::{item_abilities::ability, mounts_common::steering_item};
use sunrise_sim::lan::{PlayerBodies, PlayerRecords};
use sunrise_sim::store::{
    base::EntityBase, key::EntityKey, occupant::ServerOccupant, riding::RidingGraph,
};
use sunrise_world::living_air::escape_vector;
use {
    sunrise_items::blocks::Fluid, sunrise_items::items::EntityTypeTags,
    sunrise_items::items::ItemStack, sunrise_sim::first_person_sim::Hand, sunrise_sim::mobs::Mob,
    sunrise_sim::mobs::MobEvent, sunrise_sim::mobs::Species, sunrise_sim::mobs::Who,
    sunrise_sim::mobs::equine, sunrise_sim::mobs::mob_synced_ref, sunrise_sim::motion::MotionWorld,
    sunrise_sim::motion::PlayerMotion, sunrise_sim::pose::Dimensions, sunrise_sim::pose::Pose,
    sunrise_sim::sprint::Keys,
};

/// `AbstractHorse.isFood` and `handleEating`: what a mount eats, and what that mouthful does — `(heal, age up seconds, temper, falls in love)`.
pub(in crate::game::server_side) fn eating(
    species: Species,
    item: &str,
) -> Option<(f32, i32, u8, bool)> {
    let camel = species == Species::Camel;
    // CamelHusk.isFood: rabbit's feet (and it never falls in love).
    if species == Species::CamelHusk && item != "minecraft:rabbit_foot" {
        return None;
    }
    if species != Species::CamelHusk && camel != (item == "minecraft:cactus") {
        return None;
    }
    let food = match species {
        Species::ZombieHorse => item == "minecraft:red_mushroom",
        Species::Horse | Species::Donkey | Species::Mule | Species::SkeletonHorse => {
            item != "minecraft:red_mushroom"
        }
        // Camels and llamas answer their own tags above or in the table.
        _ => true,
    };
    if !food {
        return None;
    }
    Some(match item {
        "minecraft:rabbit_foot" if species == Species::CamelHusk => (2.0, 10, 0, false),
        // Camel.handleEating.
        "minecraft:cactus" => (2.0, 10, 0, true),
        "minecraft:wheat" => (2.0, 20, 3, false),
        "minecraft:sugar" => (1.0, 30, 3, false),
        "minecraft:hay_block" => (20.0, 180, 0, false),
        "minecraft:apple" => (3.0, 60, 3, false),
        "minecraft:red_mushroom" => (3.0, 0, 3, false),
        "minecraft:carrot" => (3.0, 60, 3, false),
        "minecraft:golden_carrot" => (4.0, 60, 5, true),
        "minecraft:golden_apple" | "minecraft:enchanted_golden_apple" => (10.0, 240, 10, true),
        _ => return None,
    })
}
/// `EntityTypeTags.DISMOUNTS_UNDERWATER` (`Entity.dismountsUnderwater`): the mounts that throw their riders off when the rider's eyes are in water.
pub fn dismounts_underwater(tags: &EntityTypeTags, mount: &Mob) -> bool {
    tags.has_bit(
        mount.kind.flags.entity_tag_slot,
        EntityTypeTags::DISMOUNTS_UNDERWATER,
    )
}

/// `AbstractHorse.onPlayerJump`: the pending scale a jump bar of `power` (0 to 100) stands for.
pub(in crate::game) fn jump_scale(power: u8) -> f32 {
    if power >= 90 {
        1.0
    } else {
        0.4 + 0.4 * f32::from(power) / 90.0
    }
}

/// The jump bar power whose `jump_scale` is `scale`.
fn jump_power(scale: f32) -> u8 {
    if scale >= 1.0 {
        100
    } else {
        ((scale - 0.4) / 0.4 * 90.0).round().clamp(1.0, 89.0) as u8
    }
}

impl ServerGame<'_> {
    /// Runs `f` over this level's riding graph with `ServerFacts` bound to its live store, actors and control facts.
    pub(in crate::game) fn with_ride_facts<R>(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        f: impl FnOnce(&ServerFacts<'_>, &RidingGraph<ServerOccupant>) -> R,
    ) -> R {
        let ext = self.server_control_facts(lp);
        let actors = self.server_actors(lp);
        let facts = ServerFacts::with_ext(lp.common.lv.store.view(), &actors, &ext);
        f(&facts, lp.common.lv.store.riding())
    }

    /// The exact handle of the non-part entity `id` in this level; a wire id is looked up only here.
    pub(in crate::game) fn level_actor(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<ActorRef> {
        let actors = self.server_actors(lp);
        let actor = actors.mint_by_wire(EntityId::from_wire(id as i32)?)?;
        let located = actors.resolve_exact(actor).ok()?;
        (located.level == lp.common.lv.store.instance() && located.part.is_none()).then_some(actor)
    }

    /// The wire id of a live entity occupant of this level.
    pub(in crate::game) fn entity_wire_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        o: ServerOccupant,
    ) -> Option<u32> {
        let base = lp.common.lv.store.base(o.entity_key()?)?;
        (!base.is_removed()).then(|| base.id.get())
    }

    /// The acting player's exact handle.
    pub(in crate::game) fn acting_player_actor(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<ActorRef> {
        Some(ActorRef::Player(self.acting_player_occupant(lp)?.player()?))
    }

    /// The vehicle the acting player sits on, controlled or not.
    pub(in crate::game) fn acting_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<ServerOccupant> {
        lp.common
            .lv
            .store
            .riding()
            .vehicle_of(self.acting_player_occupant(lp)?)
    }

    /// Whether the acting player sits directly on the entity `id`.
    pub(in crate::game) fn acting_rides(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        self.acting_vehicle(lp)
            .and_then(|v| self.entity_wire_id(lp, v))
            == Some(id)
    }

    /// Whether a live, undying mob sits on the entity `id` (`Mob.isVehicle` for a mob rider).
    fn has_mob_passenger(&self, lp: &crate::game::server_side::ServerTurn, id: u32) -> bool {
        let Some(vehicle) = self.level_occupant(lp, id) else {
            return false;
        };
        let store = &lp.common.lv.store;
        store.riding().passengers_of(vehicle).iter().any(|p| {
            p.entity_key().is_some_and(|key| {
                store.base(key).is_some_and(|b| !b.is_removed())
                    && store.body(key).is_some_and(|b| !b.is_dead_or_dying())
            })
        })
    }

    /// The acting player stops riding its vehicle; true when it left.
    pub(in crate::game) fn leave_acting(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        let Some(rider) = self.acting_player_actor(lp) else {
            return false;
        };
        self.stop_riding_actor(lp, rider, false) == Ok(true)
    }

    /// The key of the mob the acting player directly controls (`Player.getControlledVehicle`).
    fn controlled_mob_key(&self, lp: &crate::game::server_side::ServerTurn) -> Option<EntityKey> {
        let me = self.acting_player_occupant(lp)?;
        let vehicle = self.with_ride_facts(lp, |facts, graph| {
            graph.direct_controlled_vehicle(me, facts)
        })?;
        let id = self.entity_wire_id(lp, vehicle)?;
        self.mob_key_by_id(lp, id)
    }

    /// `START_RIDING_JUMP` of the acting player: latches `power` on the mount it directly controls.
    pub(in crate::game) fn latch_riding_jump(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        power: u8,
    ) -> bool {
        let Some(vehicle) = self
            .acting_vehicle(lp)
            .and_then(|v| self.entity_wire_id(lp, v))
            .and_then(|id| self.level_actor(lp, id))
        else {
            return false;
        };
        let Some(rider) = self.acting_player_actor(lp) else {
            return false;
        };
        self.latch_riding_jump_actor(lp, rider, vehicle, power)
    }

    fn build_rider(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: u32,
        host_keys: Keys,
        consume_jump: bool,
    ) -> Option<equine::Rider> {
        let key = self.mob_key_by_id(lp, vehicle)?;
        if !mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive()) {
            return None;
        }
        let body = lp
            .common
            .lv
            .store
            .riding()
            .passengers_of(ServerOccupant::Entity(key))
            .first()
            .copied()
            .and_then(ServerOccupant::player)?;
        let species = lp.common.lv.bodies.mobs.get(key)?.species();
        let guest = self.server.lan.as_ref().and_then(|h| {
            h.hub
                .guests
                .iter()
                .find(|g| g.player == body.key)
                .map(|g| (g.input, g.player))
        });
        let (keys, yaw, pitch, sprint, steer, client) = {
            let players = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            match guest {
                Some((input, player_key)) => {
                    let view = players.body_view(player_key)?;
                    let keys = crate::game::lan_vehicles::input_keys(input);
                    let (main, off) = players
                        .view(player_key)
                        .map(|p| {
                            (
                                p.main_hand().map(|s| s.item.as_ref()),
                                p.items.offhand.as_ref().map(|s| s.item.as_ref()),
                            )
                        })
                        .unwrap_or((None, None));
                    let steer = steering_item(species, main, off);
                    (
                        keys,
                        view.yaw,
                        view.pitch,
                        keys.sprint || view.body.sprinting(),
                        steer,
                        true,
                    )
                }
                None => {
                    let (main, off) = players
                        .view(body.key)
                        .map(|p| {
                            (
                                p.main_hand().map(|s| s.item.as_ref()),
                                p.items.offhand.as_ref().map(|s| s.item.as_ref()),
                            )
                        })
                        .unwrap_or_else(|| {
                            (
                                self.common.held(&lp.common).map(|s| s.item.as_ref()),
                                lp.common.pl.offhand.as_ref().map(|s| s.item.as_ref()),
                            )
                        });
                    let (yaw, pitch, sprinting) = players
                        .body_view(body.key)
                        .map(|view| (view.yaw, view.pitch, view.body.sprinting()))
                        .unwrap_or_else(|| {
                            (
                                lp.common.pl.yaw,
                                lp.common.pl.pitch,
                                self.server_acting_sprint(lp),
                            )
                        });
                    let steer = steering_item(species, main, off);
                    (
                        host_keys,
                        yaw,
                        pitch,
                        host_keys.sprint || sprinting,
                        steer,
                        false,
                    )
                }
            }
        };
        let jump = if consume_jump {
            self.level_actor(lp, vehicle)
                .and_then(|v| self.take_riding_jump_actor(lp, v))
                .map_or(0.0, jump_scale)
        } else {
            0.0
        };
        let [strafe, forward] = keys.analog.unwrap_or_else(|| {
            [
                f32::from(u8::from(keys.left)) - f32::from(u8::from(keys.right)),
                f32::from(u8::from(keys.forward)) - f32::from(u8::from(keys.backward)),
            ]
        });
        Some(equine::Rider {
            strafe,
            forward,
            yaw,
            pitch,
            jump,
            steer,
            sprint,
            jumping: keys.jump,
            sneak: keys.shift,
            client,
        })
    }

    /// The input of the player riding mount `vehicle`, read live for the mount's own turn.
    pub(in crate::game) fn controller_rider(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: u32,
        host_keys: Keys,
    ) -> Option<equine::Rider> {
        self.build_rider(lp, vehicle, host_keys, true)
    }

    /// Refreshes `Mob::rider` for `key` without consuming any latched riding jump.
    pub(in crate::game) fn refresh_mob_rider(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        host_keys: Keys,
    ) {
        let rider = lp
            .common
            .lv
            .store
            .base(key)
            .filter(|b| !b.is_removed())
            .map(|b| b.id.get())
            .and_then(|id| self.build_rider(lp, id, host_keys, false));
        if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
            m.rider = rider;
        }
    }

    /// `FoodOnAStickItem.use` while riding: boost the mount, wear the stick.
    pub fn use_steering_stick(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        item: &str,
    ) -> bool {
        let (species, wear) = match item {
            "minecraft:carrot_on_a_stick" => (Species::Pig, 7),
            "minecraft:warped_fungus_on_a_stick" => (Species::Strider, 1),
            _ => return false,
        };
        let Some(key) = self.controlled_mob_key(lp) else {
            return false;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return false;
        };
        if m.species() != species || !equine::boost(m) {
            return false;
        }
        let slot = self.common.held_slot(&lp.common);
        let hand = self.common.hand;
        if let Some(stack) = self.common.stack_in(&lp.common, slot).cloned() {
            let (updated, broken) = self.damage_stack(lp, &stack, wear, true);
            if self.common.stack_in(&lp.common, slot) == Some(&stack) {
                *self.common.stack_in_mut(&mut lp.common, slot) = updated;
                if let Some(broken) = broken {
                    use sunrise_core::equipment_slot::EquipmentSlot;
                    let equipment = match hand {
                        Hand::Main => EquipmentSlot::MainHand,
                        Hand::Off => EquipmentSlot::OffHand,
                    };
                    self.player_equipment_broke(lp, equipment, &broken);
                    self.award_stat(lp, "broken", &broken.item, 1);
                    self.player_item_destroyed(lp, &stack, Some(hand));
                    // hurtAndConvertOnBreak keeps the broken stick's components.
                    if self.common.stack_in(&lp.common, slot).is_none() {
                        let mut rod = stack.transmute("minecraft:fishing_rod", 1);
                        rod.damage = 0;
                        *self.common.stack_in_mut(&mut lp.common, slot) = Some(rod);
                    }
                }
            }
        }
        self.swing_arm(lp);
        true
    }
    /// `AbstractHorse.mobInteract`. Returns whether the click was used.
    pub fn interact_mount(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let held = self.common.held(&lp.common).cloned();
        let Some((m, base)) = mob_body(lp, key) else {
            return false;
        };
        let species = m.species();
        let id = base.id.get();
        // Pigs and striders check occupancy only for boarding, not for saddling.
        if matches!(species, Species::Pig | Species::Strider) {
            return self.interact_steerable(lp, key, item);
        }
        // A server player rides it already (`isVehicle`: no seat, no feeding).
        if self.ridden_by_guest(lp, id) {
            return false;
        }
        if sunrise_sim::mobs::llama::is_llama(species) {
            return self.interact_llama(lp, key, item);
        }
        if species == Species::HappyGhast {
            return self.interact_happy_ghast(lp, key, item);
        }
        if sunrise_sim::mobs::nautilus::is_nautilus(species) {
            return self.interact_nautilus(lp, key, item);
        }
        if !equine::is_equine(species)
            || !mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
            || self.acting_rides(lp, id)
        {
            return false;
        }
        // AbstractHorse.mobInteract: a horse a mob rides has no seat, inventory or feeding; camels check their own.
        if !matches!(species, Species::Camel | Species::CamelHusk) && self.has_mob_passenger(lp, id)
        {
            return false;
        }
        // SkeletonHorse.mobInteract: nothing for an untamed one.
        if species == Species::SkeletonHorse && !m.extra.tame {
            return false;
        }
        let sneaking = self.server_acting_sneak(lp);
        // Horse / ZombieHorse.mobInteract: food is fed, and anything else in hand makes an untamed one mad instead of seating the player.
        let dandelion = [self.common.held(&lp.common), lp.common.pl.offhand.as_ref()]
            .into_iter()
            .flatten()
            .any(|s| &*s.item == "minecraft:golden_dandelion");
        let mut events = Vec::new();
        let lv = &mut lp.common.lv;
        let (Some(m), Some(base), Some(synced)) = (
            lv.bodies.mobs.get_mut(key),
            lv.store.base(key),
            mob_synced_ref(&lv.store, key),
        ) else {
            return false;
        };
        match equine::held_item(m, base, synced, item, sneaking, dandelion, &mut events) {
            Some(equine::HeldItem::Feed) => return self.feed_mount(lp, key, item),
            Some(equine::HeldItem::Refused) => {
                let _ = self.handle_mob_events(lp, events);
                return true;
            }
            None => {}
        }
        let Some((m, _)) = mob_body(lp, key) else {
            return false;
        };
        // AbstractHorse.mobInteract: shift + use opens a tamed adult's inventory.
        if !m.is_baby() && m.extra.tame && sneaking {
            self.server_request_mount_menu(lp, key);
            return true;
        }
        if self.feed_mount(lp, key, item) {
            return true;
        }
        let wears_body = held.as_ref().is_some_and(|stack| {
            sunrise_sim::mobs::equip::equippable_in_slot(
                self.items(),
                stack,
                "body",
                sunrise_sim::mobs::species::vanilla_id(species),
            )
        });
        let lv = &mut lp.common.lv;
        let (Some(m), Some(base), Some(synced)) = (
            lv.bodies.mobs.get_mut(key),
            lv.store.base(key),
            mob_synced_ref(&lv.store, key),
        ) else {
            return false;
        };
        if m.is_baby() {
            return false;
        }
        let at = m.center(base).components();
        let feet = base.position().components();
        let tamed = m.extra.tame;
        let chested = synced
            .species()
            .and_then(|species| species.chested())
            .unwrap_or(false);
        let silent = synced.silent();
        let mut chest_placed = false;
        let sound = if item == "minecraft:saddle" && tamed && !m.extra.saddled() {
            m.set_saddle(held.map(|s| ItemStack { count: 1, ..s }));
            // Camel.getSaddleSound (the equip sound of a camel's saddle).
            Some(match species {
                Species::Camel => "minecraft:entity.camel.saddle",
                Species::CamelHusk => "minecraft:entity.camel_husk.saddle",
                _ => "minecraft:entity.horse.saddle",
            })
        } else if wears_body && tamed && m.extra.body_id().is_none() {
            m.extra
                .set_body_stack(held.map(|s| ItemStack { count: 1, ..s }));
            Some("minecraft:entity.horse.armor")
        } else if item == "minecraft:chest"
            && matches!(species, Species::Donkey | Species::Mule)
            && tamed
            && !chested
        {
            chest_placed = true;
            // AbstractChestedHorse.playChestEquipsSound, which Mule overrides with its own chest sound.
            Some(match species {
                Species::Mule => "minecraft:entity.mule.chest",
                _ => "minecraft:entity.donkey.chest",
            })
        } else {
            None
        };
        if chest_placed {
            self.with_mob_synced(lp, key, |w| {
                if let Some(species) = w.species_mut() {
                    species.set_chested(true);
                }
            });
        }
        if let Some(sound) = sound {
            let chest = item == "minecraft:chest";
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                return false;
            };
            // `LivingEntity.onEquipItem`: a saddle's or armour's equip sound plays at the mount's feet at pitch `1.0F`, seeded with the mount's own random's `nextLong`.
            let pitch = if chest {
                (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0
            } else {
                1.0
            };
            let seed = if chest || silent {
                None
            } else {
                Some(m.random.next_long())
            };
            if !silent {
                match seed {
                    Some(seed) => self.server_play_sound_seeded(sound, feet, 1.0, pitch, seed),
                    None => self.server_play_sound(sound, feet, 1.0, pitch),
                }
            }
            self.consume_held(lp);
            if !chest {
                self.mob_equip_event(lp, id, feet, true);
            }
            lp.common
                .lv
                .world
                .modified
                .insert((at[0].floor() as i32 >> 4, at[2].floor() as i32 >> 4));
            return true;
        }
        // doPlayerRide: `AbstractHorse.doPlayerRide` turns the rider to the horse's yaw before it seats them.
        let Some(yaw) = lp.common.lv.store.base(key).map(|base| base.yaw) else {
            return false;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return false;
        };
        m.extra.flag = false;
        m.extra.counter = 0;
        lp.common.pl.yaw = yaw;
        lp.common.pl.mount.jump_ticks = 0;
        lp.common.pl.mount.jump_scale = 0.0;
        self.start_riding(lp, id);
        true
    }
    /// `Pig.mobInteract` / `Strider.mobInteract`: saddle an adult, or ride a saddled mount with no passenger.
    pub(in crate::game::server_side) fn interact_steerable(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let held = lp.common.pl.inventory[lp.common.pl.selected].clone();
        let sneaking = self.server_acting_sneak(lp);
        let Some((m, base)) = mob_body(lp, key) else {
            return false;
        };
        let id = base.id.get();
        if m.is_baby()
            || !mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
            || self.acting_rides(lp, id)
        {
            return false;
        }
        let at = m.center(base).components();
        if item == "minecraft:saddle" && !m.extra.saddled() {
            let sound = if m.species() == Species::Strider {
                "minecraft:entity.strider.saddle"
            } else {
                "minecraft:entity.pig.saddle"
            };
            let pos = base.position().components();
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                m.set_saddle(held.map(|s| ItemStack { count: 1, ..s }));
            }
            self.server_play_sound(sound, at, 1.0, 1.0);
            self.consume_held(lp);
            self.mob_equip_event(lp, id, pos, true);
            lp.common
                .lv
                .world
                .modified
                .insert((at[0].floor() as i32 >> 4, at[2].floor() as i32 >> 4));
            return true;
        }
        // Pig.mobInteract: held food goes to Animal.mobInteract, not a ride.
        let food = m.kind.food.iter().any(|f| f.as_str() == item);
        if !m.extra.saddled() || food || sneaking || self.has_seated_passengers(lp, id) {
            return false;
        }
        // `Strider.canAddPassenger`: a strider whose eyes are in lava has no seat, though the click still counts as used.
        if m.species() == Species::Strider && m.fluids.eye_in_lava {
            return true;
        }
        self.start_riding(lp, id);
        true
    }
    /// `Entity.interact` / `Mob.canShearEquipment` / `Mob.attemptToShearEquipment` / `Mob.shearItem`: the saddle of a `#can_equip_saddle` mob comes off before its mobInteract can ride it, with the saddle's shearing sound.
    pub(in crate::game) fn shear_saddle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<bool> {
        let (m, base) = mob_body(lp, key)?;
        let synced = mob_synced_ref(&lp.common.lv.store, key)?;
        // tag: minecraft:can_equip_saddle
        let saddleable = matches!(
            m.species(),
            Species::Horse
                | Species::SkeletonHorse
                | Species::ZombieHorse
                | Species::Donkey
                | Species::Mule
                | Species::Pig
                | Species::Strider
                | Species::Camel
                | Species::CamelHusk
                | Species::Nautilus
                | Species::ZombieNautilus
        );
        if !self.held_shears(lp, ability::SHEARS_REMOVE_ARMOR)
            || !saddleable
            || m.is_baby()
            || !synced.alive()
        {
            return None;
        }
        let id = base.id.get();
        if self.has_seated_passengers(lp, id) || equine::is_vehicle(m, id, &self.mob_rides(lp)) {
            // !canShearEquipment (isVehicle): the click goes on to mobInteract.
            return matches!(m.species(), Species::Pig | Species::Strider).then_some(false);
        }
        if self.server_acting_sneak(lp) {
            return None;
        }
        // attemptToShearEquipment takes the body slot before the saddle: horse and nautilus armor come off first (not modelled here).
        if m.extra.body_stack().is_some_and(|body| {
            sunrise_sim::mobs::equip::equippable_in_slot(
                self.items(),
                body,
                "body",
                sunrise_sim::mobs::species::vanilla_id(m.species()),
            )
        }) {
            return None;
        }
        let saddle = m.saddle_item()?;
        if &*saddle.item != "minecraft:saddle" {
            return None;
        }
        let silent = synced.silent();
        let at = base.position();
        let offset = sunrise_sim::mobs::riders::passenger_attachment(m, base)[1];
        self.damage_held_tool(lp);
        lp.common.lv.bodies.mobs.get_mut(key)?.set_saddle(None);
        let context = self.who_context(lp, Some(Who::Player), None);
        self.post_game_event(lp, "minecraft:shear", [at.x, at.y, at.z], context);
        self.mob_equip_event(lp, id, [at.x, at.y, at.z], false);
        self.spawn_at_location(lp, at, offset, saddle.clone());
        let r = sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)?;
        let target = self.mob_entity(lp, r.mob, r.base, r.synced);
        self.trigger_item_entity(lp, "minecraft:player_sheared_equipment", &saddle, &target);
        // attemptToShearEquipment: playSound(equippable.shearingSound()).
        if !silent {
            self.server_play_sound(
                "minecraft:item.saddle.unequip",
                [at.x, at.y, at.z],
                1.0,
                1.0,
            );
        }
        Some(true)
    }
    /// `AbstractHorse.handleEating`.
    pub(in crate::game::server_side) fn feed_mount(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let Some(species) = lp.common.lv.bodies.mobs.get(key).map(|m| m.species()) else {
            return false;
        };
        let Some((heal, age_up, temper, love)) = eating(species, item) else {
            return false;
        };
        let Some(mut work) = lend_mob_synced(&lp.common.lv.store, key) else {
            return false;
        };
        let lv = &mut lp.common.lv;
        let (Some(m), Some(base)) = (lv.bodies.mobs.get_mut(key), lv.store.base(key)) else {
            return false;
        };
        let (id, at) = (base.id.get(), base.position().components());
        let mut used = false;
        let mut loved = false;
        if love && m.extra.tame && m.extra.age == 0 && m.extra.in_love <= 0 {
            m.extra.in_love = 600;
            m.extra.love_player = true;
            used = true;
            loved = true;
        }
        if work.health() < m.attrs.max_health && heal > 0.0 {
            m.heal(
                base,
                &mut work,
                &self.common.loop_context,
                &|| crate::game::entity_server::hit_reads_of!(lp; self),
                heal,
            );
            used = true;
        }
        if m.is_baby() && age_up > 0 && !work.age_locked() {
            // AbstractHorse.handleEating (Camel's too): the HAPPY_VILLAGER's `getRandomX(1.0)`, `getRandomY() + 0.5` and `getRandomZ(1.0)` each draw a double from the mount's own random before it ages up.
            let (width, height) = (f64::from(m.width()), f64::from(m.height()));
            sunrise_level::particle_options::around_self(
                &mut m.random,
                at,
                width,
                height,
                sunrise_level::particle_options::Burst::HORSE_EATING,
                |_, _| {},
            );
            m.extra.age = (m.extra.age + age_up * 20).min(0);
            used = true;
        }
        if temper > 0 && (used || !m.extra.tame) && equine::temper(m) < 100 {
            equine::modify_temper(m, i32::from(temper));
            used = true;
        }
        if !used {
            return false;
        }
        // eating(): the mouth opens and, unless the mount is silent, it eats at its feet, its own random drawing `1.0F + (nextFloat() - nextFloat()) * 0.2F` for the pitch.
        m.anim.v[2] = 1.0;
        if !work.silent() {
            let sound = match m.species() {
                Species::Camel => "minecraft:entity.camel.eat",
                Species::CamelHusk => "minecraft:entity.camel_husk.eat",
                Species::Donkey => "minecraft:entity.donkey.eat",
                Species::Mule => "minecraft:entity.mule.eat",
                Species::Horse if m.is_baby() => "minecraft:entity.baby_horse.eat",
                // ZombieHorse.getEatingSound.
                Species::ZombieHorse => "minecraft:entity.zombie_horse.eat",
                _ => "minecraft:entity.horse.eat",
            };
            let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
            self.server_play_sound(sound, at, 1.0, pitch);
        }
        self.write_back_mob(lp, key, Some(&work));
        // gameEvent(GameEvent.EAT): at the mount, from the mount.
        let ctx = self.who_context(lp, Some(Who::Mob(id)), None);
        self.post_game_event(lp, "minecraft:eat", at, ctx);
        // Animal.setInLove: entity event 18.
        if loved {
            self.set_living_love(lp, key, Some(self.server.players.actor_conn()));
            if let Some(kind) = lp.common.lv.bodies.mobs.get(key).map(|m| m.kind.id.clone()) {
                self.native_entity_enter_love_mode(lp, id, &kind, self.server.players.actor_uuid());
            }
            self.mob_event_particles(lp, id, 18);
        }
        self.consume_held(lp);
        true
    }
    /// Whether the rider's eyes are in water (`Entity.updateFluidOnEyes` then `isEyeInFluid(WATER)`), and not in a bubble column, as `LivingEntity.baseTick` asks before it lets a rider stay.
    pub fn rider_eyes_in_water(&self, lp: &crate::game::server_side::ServerTurn) -> bool {
        let Some([x, y, z]) = self.common.eye_position(&lp.common) else {
            return false;
        };
        let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        if &*self
            .common
            .res
            .facts()
            .get(lp.common.lv.world.block(bx, by, bz))
            .name
            == "minecraft:bubble_column"
        {
            return false;
        }
        self.common
            .fluid_height_of(&lp.common, bx, by, bz, Some(Fluid::Water))
            .is_some_and(|(height, _)| f64::from(by) + f64::from(height) > y)
    }
    /// The rider's input for this tick; returns false when not on a mount.
    pub fn tick_mount_riding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: Keys,
    ) -> bool {
        let Some((me, direct)) = self
            .acting_player_occupant(lp)
            .and_then(|me| Some((me, lp.common.lv.store.riding().vehicle_of(me)?)))
        else {
            return false;
        };
        let Some(id) = self.entity_wire_id(lp, direct) else {
            return false;
        };
        let Some(key) = self.mob_key_by_id(lp, id) else {
            return false;
        };
        let mount_alive = |lp: &crate::game::server_side::ServerTurn| {
            mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
        };
        // `Player.rideTick` lets a sneaking rider off, `LivingEntity.baseTick` one whose eyes are in water on a `dismounts_underwater` mount.
        if keys.shift
            || !mount_alive(&*lp)
            || (lp
                .common
                .lv
                .bodies
                .mobs
                .get(key)
                .is_some_and(|m| dismounts_underwater(&self.items().entity_type_tags, m))
                && self.rider_eyes_in_water(lp))
        {
            self.dismount_mount(lp);
            if !mount_alive(&*lp) {
                if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    m.rider = None;
                }
                return true;
            }
            if lp.common.lv.store.riding().vehicle_of(me) != Some(direct) {
                return true;
            }
        }
        let controls = self.with_ride_facts(lp, |facts, graph| {
            facts.controlling_occupant(graph, direct) == Some(me)
        });
        if controls && self.server.players.actor_conn().is_none() {
            // LocalPlayer.aiStep: the riding jump charges while space is held, and the mount spends it on its own turn.
            let saddled_jumpable = lp.common.lv.bodies.mobs.get(key).is_some_and(|m| {
                m.extra.saddled()
                    && sunrise_gameplay_common::game::mounts_common::jumps(m.species())
            });
            let jump = sunrise_gameplay_common::game::mounts_common::charge_mount_jump_state(
                &mut lp.common.pl.mount,
                saddled_jumpable,
                keys,
            );
            if jump > 0.0
                && let Some(rider) = self.acting_player_actor(lp)
                && let Some(vehicle) = self.level_actor(lp, id)
            {
                self.latch_riding_jump_actor(lp, rider, vehicle, jump_power(jump));
            }
        }
        if lp.common.lv.store.riding().passengers_of(direct).first() == Some(&me) {
            self.refresh_mob_rider(lp, key, keys);
        }
        true
    }
    /// `LivingEntity.baseTick` for the mobs that ride a mount of the `dismounts_underwater` tag (a baby zombie on a chicken): with their eyes in water they get off it.
    pub fn dismount_underwater_mob_riders(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let tags = &self.items().entity_type_tags;
        let lv = &lp.common.lv;
        let store = &lv.store;
        let swimmers: Vec<ActorRef> = store
            .iter_live_keys()
            .filter_map(|key| {
                let vehicle = store.riding().vehicle_of(ServerOccupant::Entity(key))?;
                let rider = store.base(key)?.id;
                let r = lv.bodies.mobs.get(key)?;
                let rider_alive = mob_synced_ref(store, key)?.alive();
                let under_key = vehicle
                    .entity_key()
                    .filter(|&k| store.base(k).is_some_and(|b| !b.is_removed()))?;
                let under = lv.bodies.mobs.get(under_key)?;
                (rider_alive && r.fluids.eye_in_water && dismounts_underwater(tags, under))
                    .then_some(ActorRef::Entity(rider))
            })
            .collect();
        for rider in swimmers {
            let _ = self.stop_riding_actor(lp, rider, false);
        }
    }
    /// This player's index in `vehicle`'s `getPassengers`, 0 when it is not listed.
    pub(in crate::game::server_side) fn own_passenger_index(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) -> usize {
        let own = self
            .acting_player_occupant(lp)
            .and_then(|o| self.occupant_wire(lp, o));
        self.seated_passengers(lp, vehicle)
            .iter()
            .position(|&(_, id, player)| player && Some(id) == own)
            .unwrap_or(0)
    }
    pub(in crate::game) fn server_own_passenger_index(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
    ) -> usize {
        self.own_passenger_index(lp, vehicle)
    }
    /// `removePassenger` + `getDismountLocationForPassenger`: where the mount lets the rider out.
    pub(in crate::game::server_side) fn dismount_mount(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(id) = self
            .acting_vehicle(lp)
            .and_then(|v| self.entity_wire_id(lp, v))
        else {
            return;
        };
        let Some((m, base)) = self.mob_key_by_id(lp, id).and_then(|key| mob_body(lp, key)) else {
            return;
        };
        let (ghast, mount) = (m.species() == Species::HappyGhast, Mount::of(m, base));
        if !self.leave_acting(lp) {
            return;
        }
        if ghast {
            self.dismount_happy_ghast(lp, id);
            return;
        }
        if self.dismount_in_portal(lp, mount.position) {
            return;
        }
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        let (spot, pose) = self.mount_player_dismount(lp, &mount, lp.common.pl.yaw, p);
        if let Some(p) = lp.common.pl.player.as_mut() {
            p.position = spot;
            p.velocity = Vec3::ZERO;
            // LivingEntity.setPose: the dismount pose that fit.
            if let Some(pose) = pose
                && let Err(e) = p.set_pose(pose)
            {
                log::warn!("dismount pose: {e}");
            }
        }
    }
    /// Where `mount` lets a player in `p` facing `yaw` off, and the pose they take there.
    pub(in crate::game::server_side) fn mount_player_dismount(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mount: &Mount,
        yaw: f32,
        p: &PlayerMotion,
    ) -> (Vec3, Option<Pose>) {
        let rider = Rider {
            yaw,
            width: p.dimensions.width,
            poses: rider_poses(p),
            main_arm_left: self.server.settings.main_hand_left,
        };
        dismount_location(mount, &rider, &GameDismountWorld(self, lp))
    }

    /// The same player search when the mount is lent out during a mob tick.
    pub(in crate::game::server_side) fn player_dismount_from_lent_mob(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mount: &Mob,
        base: &EntityBase,
        yaw: f32,
        player: &PlayerMotion,
    ) -> Vec3 {
        if mount.species() == Species::HappyGhast {
            on_top(mount, base)
        } else {
            self.mount_player_dismount(lp, &Mount::of(mount, base), yaw, player)
                .0
        }
    }
    /// Where `stop_riding` sets a player in `p` facing `yaw` down off `vehicle`: None when `vehicle` is no boat, cart or mob.
    pub(in crate::game::server_side) fn player_dismount_point(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        vehicle: u32,
        yaw: f32,
        p: &PlayerMotion,
    ) -> Option<Vec3> {
        let lv = &lp.common.lv;
        let key = lv.store.by_id(EntityId::new(vehicle)?)?.entity_key()?;
        if lv.bodies.boats.contains(key) {
            return Some(self.boat_player_dismount_target(lp, key, yaw));
        }
        if lv.bodies.carts.contains(key) {
            return Some(self.cart_player_dismount_target(lp, key));
        }
        let (mount, base) = mob_body(lp, key)?;
        if mount.species() == Species::HappyGhast {
            return Some(on_top(mount, base));
        }
        Some(
            self.mount_player_dismount(lp, &Mount::of(mount, base), yaw, p)
                .0,
        )
    }
    /// `AbstractHorse.tameWithName`: the acting player owns `mob`, then gets the `tame_animal` trigger.
    pub(in crate::game::server_side) fn tame_mount(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: u32,
    ) {
        // RunAroundLikeCrazyGoal.tick: tameWithName by the player on its back, unless AnimalTameEvent is cancelled.
        let key = self.mob_key_by_id(lp, mob);
        if let Some(key) = key {
            let (tamer, tamer_entity_id) = (self.native_acting_id(lp), self.own_entity_id(lp));
            if self.animal_tame_cancelled(lp, key, tamer, tamer_entity_id) {
                let mut events = Vec::new();
                let lv = &mut lp.common.lv;
                if let (Some(m), Some(base), Some(synced)) = (
                    lv.bodies.mobs.get_mut(key),
                    lv.store.base(key),
                    mob_synced_ref(&lv.store, key),
                ) {
                    sunrise_sim::mobs::equine::refuse_rider(m, base, synced, &mut events);
                }
                if let Err(e) = self.handle_mob_events(lp, events) {
                    log::warn!("failed horse taming: {e}");
                }
                return;
            }
        }
        let owner = self.acting_player_uuid(lp);
        if let Some(key) = key
            && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
        {
            // `asks_animal_tame` left the flag for this handler to set.
            m.extra.tame = true;
            m.extra.owner = Some(owner);
            m.persistent = true;
            // AbstractHorse.tameWithName: entity event 7, spawnTamingParticles(true).
            self.mob_event_particles(lp, mob, 7);
        }
        if let Some(r) = key.and_then(|key| {
            sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
        }) {
            let view = self.mob_entity(lp, r.mob, r.base, r.synced);
            self.trigger_entity(lp, "minecraft:tame_animal", "entity", &view);
        }
        if let Some(kind) = key
            .and_then(|key| lp.common.lv.bodies.mobs.get(key))
            .map(|m| m.kind.id.clone())
        {
            let owner = sunrise_sim::lan::playerdata::ints_uuid(owner);
            self.native_entity_tame(lp, mob, &kind, Some(owner));
        }
    }
    pub(in crate::game::server_side) fn mount_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        e: &MobEvent,
    ) {
        match *e {
            MobEvent::Tamed { mob } => {
                // tameWithName(player): the rider, a server's player in its turn.
                if let Some(&conn) = self.guest_riders(lp, mob).first() {
                    self.as_player(lp, conn, |g, lp| g.tame_mount(lp, mob));
                } else {
                    self.tame_mount(lp, mob);
                }
            }
            MobEvent::Buck { mob } => {
                if self.acting_rides(lp, mob) {
                    self.dismount_mount(lp);
                } else {
                    // ejectPassengers: a server's player gets off too, and the put-back at the end of `guest_turn` tells their client.
                    for conn in self.guest_riders(lp, mob) {
                        self.as_player(lp, conn, |g, lp| g.dismount_mount(lp));
                    }
                }
                // RunAroundLikeCrazyGoal.tick: entity event 6, smoke.
                self.mob_event_particles(lp, mob, 6);
            }
            // `Entity.ejectPassengers` before the mob moved off `from`: each rider's `dismountVehicle` reads the vehicle where it stood.
            MobEvent::EjectPassengers { mob, from } => {
                let Some(key) = self.mob_key_by_id(lp, mob) else {
                    return;
                };
                let lv = &mut lp.common.lv;
                let (Some(m), Some(base)) = (lv.bodies.mobs.get_mut(key), lv.store.base(key))
                else {
                    return;
                };
                let moved = (base.position(), m.server_old().pos);
                m.set_server_old_pos(from);
                let _ = self
                    .edit_server(lp)
                    .set_position(ServerOccupant::Entity(key), from);
                if self.acting_rides(lp, mob) {
                    self.leave_acting(lp);
                }
                for conn in self.guest_riders(lp, mob) {
                    self.as_player(lp, conn, |g, lp| g.leave_acting(lp));
                }
                let riders: Vec<ActorRef> = self
                    .level_occupant(lp, mob)
                    .map(|v| {
                        let store = &lp.common.lv.store;
                        store
                            .riding()
                            .passengers_of(v)
                            .iter()
                            .filter_map(|p| Some(ActorRef::Entity(store.base(p.entity_key()?)?.id)))
                            .collect()
                    })
                    .unwrap_or_default();
                for rider in riders {
                    let _ = self.stop_riding_actor(lp, rider, false);
                }
                if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    m.set_server_old_pos(moved.1);
                    let _ = self
                        .edit_server(lp)
                        .set_position(ServerOccupant::Entity(key), moved.0);
                }
            }
            // `LivingEntity.stabAttack`: `target.stopRiding()`.
            MobEvent::StabDismount { target } => match target {
                Who::Player => {
                    self.leave_acting(lp);
                }
                Who::Mob(id) => {
                    if let Some(rider) = self.level_actor(lp, id) {
                        let _ = self.stop_riding_actor(lp, rider, false);
                    }
                }
            },
            // A brain's own dismount: `removePassenger`'s boarding cooldown, then `dismountTo(at)`.
            MobEvent::StopRiding { mob, at } => {
                let Some(rider) = self.level_actor(lp, mob) else {
                    return;
                };
                if self.stop_riding_actor(lp, rider, false) != Ok(true) {
                    return;
                }
                let Some(key) = self.mob_key_by_id(lp, mob) else {
                    return;
                };
                if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    m.extra.boarding_cooldown =
                        crate::game::server_side::boat_passengers::BOARDING_COOLDOWN;
                    m.extra.passenger = false;
                }
                if let Some(at) = at {
                    self.place_riders(lp, &[(ServerOccupant::Entity(key), at)]);
                    self.snap_mob_passengers(lp, mob);
                }
            }
            _ => {}
        }
    }
    /// `Piglin.startRiding` from a brain (`Mount.create`): whether `rider` boarded, onto the top of up to three piglins stacked on a hoglin for a baby piglin.
    pub(in crate::game::server_side) fn mob_goal_start_riding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rider: u32,
        vehicle: u32,
    ) -> bool {
        let Some(rider_key) = self.mob_key_by_id(lp, rider) else {
            return false;
        };
        let Some(r) = lp.common.lv.bodies.mobs.get_mut(rider_key) else {
            return false;
        };
        // `Shulker.startRiding` puts its attach face back before the ride is decided.
        sunrise_sim::mobs::shulker::on_start_riding(r);
        let (baby_piglin, cooldown) = (
            r.species() == Species::Piglin && r.is_baby(),
            r.extra.boarding_cooldown,
        );
        let Some(mut vehicle_at) = self.level_occupant(lp, vehicle) else {
            return false;
        };
        let on_hoglin = vehicle_at
            .entity_key()
            .and_then(|key| lp.common.lv.bodies.mobs.get(key))
            .is_some_and(|m| m.species() == Species::Hoglin);
        if baby_piglin && on_hoglin {
            let riding = lp.common.lv.store.riding();
            for _ in 1..sunrise_sim::mobs::riders::MAX_PASSENGERS_ON_ONE_HOGLIN {
                let Some(next) = riding.first_passenger(vehicle_at) else {
                    break;
                };
                vehicle_at = next;
            }
        }
        // The boarding cooldown is the caller's half of the ride check.
        if cooldown > 0 {
            return false;
        }
        let (Some(rider_actor), Some(vehicle_actor)) = (
            self.level_actor(lp, rider),
            self.occupant_wire(lp, vehicle_at)
                .and_then(|wire| self.level_actor(lp, wire)),
        ) else {
            return false;
        };
        if self
            .start_riding_actor(lp, rider_actor, vehicle_actor, false, RideCause::MobGoal)
            .is_err()
        {
            return false;
        }
        if let Some(m) = lp.common.lv.bodies.mobs.get_mut(rider_key) {
            m.extra.passenger = true;
        }
        true
    }
    /// The connections of the server's players seated directly on the entity `vehicle`.
    fn guest_riders(&self, lp: &crate::game::server_side::ServerTurn, vehicle: u32) -> Vec<u32> {
        let (Some(v), Some(host)) = (self.level_occupant(lp, vehicle), self.server.lan.as_ref())
        else {
            return Vec::new();
        };
        lp.common
            .lv
            .store
            .riding()
            .passengers_of(v)
            .iter()
            .filter_map(|p| {
                let key = p.player()?.key;
                host.hub
                    .guests
                    .iter()
                    .find(|g| g.player == key)
                    .map(|g| g.conn)
            })
            .collect()
    }
    /// `Entity.propagateFallToPassengers`: whoever rides the mob `mob` takes `causeFallDamage` of its fall, as the mount's own damage does.
    pub(in crate::game::server_side) fn fall_to_passengers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: u32,
        distance: f64,
        modifier: f32,
    ) {
        let seats = self.seated_passengers(lp, mob);
        for (_, id, player) in seats {
            if player {
                if self.acting_rides(lp, mob)
                    && lp
                        .common
                        .pl
                        .player
                        .as_ref()
                        .is_some_and(|p| p.entity_id as u32 == id)
                {
                    self.rider_fall_damage(lp, distance, modifier);
                } else if let Some(conn) = self.guest_riders(lp, mob).into_iter().find(|&conn| {
                    self.server
                        .lan
                        .as_ref()
                        .and_then(|h| h.hub.guest(conn))
                        .is_some_and(|g| g.entity_id as u32 == id)
                }) {
                    self.guest_hit_by(lp, conn, |g, lp| {
                        g.rider_fall_damage(lp, distance, modifier)
                    });
                }
                continue;
            }
            let Some(key) = self.mob_key_by_id(lp, id) else {
                continue;
            };
            let fall = sunrise_sim::mobs::living::PassengerFall { distance, modifier };
            let mut resume = None;
            let mut events = Vec::new();
            let hit_dim = lp.common.lv.dim();
            while let Some(mut base) = lp.common.lv.store.base(key).copied() {
                let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
                    break;
                };
                let seated = resume.is_some()
                    || self
                        .level_occupant(lp, id)
                        .and_then(|o| lp.common.lv.store.riding().vehicle_of(o))
                        .is_some_and(|v| self.entity_wire_id(lp, v) == Some(mob));
                let Some(rider) = lp.common.lv.bodies.mobs.get_mut(key) else {
                    break;
                };
                if base.is_removed() || !seated {
                    break;
                }
                crate::game::entity_server::damage_level_at!(hit_dim; lp;
                    self,
                    &sunrise_sim::health::NO_ATTACK,
                    no_push,
                    None => level
                );
                let pause = match resume.take() {
                    None => rider.passenger_fall_until_pause(
                        &mut base,
                        &mut synced,
                        &self.common.loop_context,
                        level,
                        &mut events,
                        fall,
                    ),
                    Some(pause) => rider.resume_passenger_fall(
                        &mut base,
                        &mut synced,
                        level,
                        &mut events,
                        pause,
                    ),
                };
                self.settle_mob_row(lp, key, Some(&base), Some(&synced));
                let Some(pause) = pause else {
                    break;
                };
                if let Some(passengers) = pause.passengers() {
                    self.fall_to_passengers(lp, id, passengers.distance, passengers.modifier);
                } else {
                    self.finish_mob_damage_at(lp, key);
                }
                resume = Some(pause);
            }
            let _ = self.handle_mob_events(lp, events);
        }
    }
    /// The player this game runs (the local one, or the server player it acts as) takes the fall of the mount under it.
    pub(in crate::game::server_side) fn rider_fall_damage(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        distance: f64,
        modifier: f32,
    ) {
        let Some(player) = lp.common.pl.player.as_mut() else {
            return;
        };
        let side = server_game_side!(lp; self);
        let _ = MotionWorld {
            side: &side,
            entities: &[],
            player,
            scene: &mut lp.common.lv.world,
            assets: &self.common.pack.assets,
            collision_binding: self.common.collision,
            resources: self.common.motion,
            game_time: self.common.level_data.game_time,
            health_rules: self.common.level_data.health_rules,
            health: &self.common.health_resources,
            loop_context: &self.common.loop_context,
            damage_hooks: &self.common.damage_hooks,
            tag_items: Some(server_world_items!(self)),
            damage_tags: server_damage_tags!(self),
            block_registries: Some(&self.common.pack.block_registries),
        }
        .cause_mount_fall(distance, modifier);
        if self.server.players.actor_conn().is_some() {
            self.finish_guest_damage(lp);
        }
    }
}

/// The mount a rider gets off: its kind, where it stands, its box, `getBbWidth` and body yaw.
pub struct Mount {
    pub species: Species,
    pub position: Vec3,
    pub bounds: Aabb,
    pub width: f32,
    pub yaw: f32,
}
impl Mount {
    pub(in crate::game::server_side) fn of(m: &Mob, base: &EntityBase) -> Self {
        Self {
            species: m.species(),
            position: base.position(),
            bounds: m.bounds(base),
            width: m.width(),
            yaw: base.yaw,
        }
    }
}
/// On top of `m`, where it lets off a rider it has no other rule for.
pub(in crate::game) fn on_top(m: &Mob, base: &EntityBase) -> Vec3 {
    let at = base.position();
    Vec3::new(at.x, at.y + f64::from(m.height()), at.z)
}
/// The rider getting off: `getYRot`, `getBbWidth`, and `getLocalBoundsForPose` for each of `Player.getDismountPoses`.
pub struct Rider {
    pub yaw: f32,
    pub width: f32,
    pub poses: Vec<(Pose, Dimensions)>,
    pub main_arm_left: bool,
}
/// `Player.getDismountPoses`: standing, crouching, then crawling.
pub const DISMOUNT_POSES: [Pose; 3] = [Pose::Standing, Pose::Crouching, Pose::Swimming];
/// The rider's box in each dismount pose, at their `minecraft:scale`.
pub(in crate::game::server_side) fn rider_poses(p: &PlayerMotion) -> Vec<(Pose, Dimensions)> {
    // EntityDimensions.scale: every player pose scales alike, so the standing width gives the scale without a mutable attribute lookup.
    let scale = p.dimensions.width / Pose::Standing.dimensions(1.0).width;
    DISMOUNT_POSES
        .iter()
        .map(|&pose| (pose, pose.dimensions(scale)))
        .collect()
}
/// The level queries a dismount makes.
pub trait DismountWorld {
    /// `getFluidState(pos).is(FluidTags.LAVA)`.
    fn lava(&self, p: [i32; 3]) -> bool;
    /// `BlockGetter.getBlockFloorHeight(pos)`.
    fn floor_height(&self, p: [i32; 3]) -> f64;
    /// `DismountHelper.canDismountTo(level, passenger, box)`.
    fn can_dismount_to(&self, bounds: Aabb) -> bool;
}
pub(in crate::game) struct GameDismountWorld<'a, 'g>(
    pub(in crate::game) &'a crate::game::ServerGame<'g>,
    pub(in crate::game) &'a crate::game::server_side::ServerTurn,
);
impl DismountWorld for GameDismountWorld<'_, '_> {
    fn lava(&self, p: [i32; 3]) -> bool {
        let g = self.0;
        g.res
            .facts()
            .get(self.1.common.lv.world.block(p[0], p[1], p[2]))
            .fluid
            == Fluid::Lava
    }
    fn floor_height(&self, p: [i32; 3]) -> f64 {
        let shape = self.0.block_collision_shape(self.1, p);
        let below = std::cell::OnceCell::<VoxelShape>::new();
        sunrise_core::geometry::block_floor_height(&shape, || {
            below.get_or_init(|| self.0.block_collision_shape(self.1, [p[0], p[1] - 1, p[2]]))
        })
    }
    fn can_dismount_to(&self, bounds: Aabb) -> bool {
        self.0.can_dismount_to(self.1, bounds)
    }
}
/// `getDismountLocationForPassenger`, and the pose the rider takes there: each vehicle class's own rule, and `Entity`'s on top of the mount for the rest.
pub fn dismount_location(
    mount: &Mount,
    rider: &Rider,
    world: &impl DismountWorld,
) -> (Vec3, Option<Pose>) {
    if mount.species == Species::Strider {
        return strider_dismount_location(mount, rider, world);
    }
    // `Camel` is an `AbstractHorse`, so the horse rule comes first.
    if equine::is_equine(mount.species) {
        return horse_dismount_location(mount, rider, world);
    }
    if sunrise_sim::mobs::drops::is_animal(mount.species) {
        return animal_dismount_location(mount, rider, world);
    }
    // Entity.getDismountLocationForPassenger: on top of the vehicle's box.
    (
        Vec3::new(
            mount.position.x,
            mount.bounds.max_position().y,
            mount.position.z,
        ),
        None,
    )
}
/// `AbstractHorse.getDismountLocationForPassenger`: out of the horse's box to the main hand's side first, then the other, then its own position.
pub(in crate::game::server_side) fn horse_dismount_location(
    mount: &Mount,
    rider: &Rider,
    world: &impl DismountWorld,
) -> (Vec3, Option<Pose>) {
    // HumanoidArm: the main hand is the right one unless the player set it.
    let main = if rider.main_arm_left { -90.0 } else { 90.0 };
    for turn in [main, -main] {
        let direction = escape_vector(
            f64::from(mount.width),
            f64::from(rider.width),
            mount.yaw + turn,
        );
        if let Some(found) = horse_side(mount, rider, world, direction) {
            return found;
        }
    }
    (mount.position, None)
}
/// `AbstractHorse.getDismountLocationInDirection`: from the horse's feet up to 0.75 above its box, in each of the rider's dismount poses.
pub(in crate::game::server_side) fn horse_side(
    mount: &Mount,
    rider: &Rider,
    world: &impl DismountWorld,
    direction: Vec3,
) -> Option<(Vec3, Option<Pose>)> {
    let (x, z) = (
        mount.position.x + direction.x,
        mount.position.z + direction.z,
    );
    let bottom = mount.bounds.min_position().y.floor() as i32;
    let limit = mount.bounds.max_position().y + 0.75;
    for (pose, dimensions) in &rider.poses {
        let mut y = bottom;
        loop {
            let floor = world.floor_height([x.floor() as i32, y, z.floor() as i32]);
            if f64::from(y) + floor > limit {
                break;
            }
            // DismountHelper.isBlockFloorValid.
            if !floor.is_infinite() && floor < 1.0 {
                let at = Vec3::new(x, f64::from(y) + floor, z);
                if world.can_dismount_to(dimensions.bounds(at)) {
                    return Some((at, Some(*pose)));
                }
            }
            y += 1;
            if f64::from(y) >= limit {
                break;
            }
        }
    }
    None
}
/// `Animal.getDismountLocationForPassenger`: the eight blocks around the mount, its own facing's right side first, at the mount's own height.
pub(in crate::game::server_side) fn animal_dismount_location(
    mount: &Mount,
    rider: &Rider,
    world: &impl DismountWorld,
) -> (Vec3, Option<Pose>) {
    // Entity.getMotionDirection: Direction.fromYRot, in doubles.
    let turn = (f64::from(mount.yaw) / 90.0 + 0.5).floor() as i32;
    let (fx, fz) = [(0, 1), (-1, 0), (0, -1), (1, 0)][(turn & 3) as usize];
    // Direction.getClockWise.
    let (rx, rz) = (-fz, fx);
    // DismountHelper.offsetsForDirection.
    let offsets = [
        (rx, rz),
        (-rx, -rz),
        (rx - fx, rz - fz),
        (-rx - fx, -rz - fz),
        (fx + rx, fz + rz),
        (fx - rx, fz - rz),
        (-fx, -fz),
        (fx, fz),
    ];
    let (bx, by, bz) = (
        mount.position.x.floor() as i32,
        mount.position.y.floor() as i32,
        mount.position.z.floor() as i32,
    );
    for (pose, dimensions) in &rider.poses {
        for (dx, dz) in offsets {
            let p = [bx + dx, by, bz + dz];
            let floor = world.floor_height(p);
            if floor.is_infinite() || floor >= 1.0 {
                continue;
            }
            // Vec3.upFromBottomCenterOf.
            let at = Vec3::new(
                f64::from(p[0]) + 0.5,
                f64::from(p[1]) + floor,
                f64::from(p[2]) + 0.5,
            );
            if world.can_dismount_to(dimensions.bounds(at)) {
                return (at, Some(*pose));
            }
        }
    }
    // `super.getDismountLocationForPassenger`.
    (
        Vec3::new(
            mount.position.x,
            mount.bounds.max_position().y,
            mount.position.z,
        ),
        None,
    )
}
/// `Strider.getDismountLocationForPassenger`: the columns along the rider's facing and 22.5 and 45 degrees either side of it, each from the top of the strider's box down to half a block below its feet.
pub(in crate::game::server_side) fn strider_dismount_location(
    strider: &Mount,
    rider: &Rider,
    world: &impl DismountWorld,
) -> (Vec3, Option<Pose>) {
    let (vehicle, passenger) = (f64::from(strider.width), f64::from(rider.width));
    let top = strider.bounds.max_position().y;
    let bottom = strider.bounds.min_position().y - 0.5;
    // A LinkedHashSet: each block once, in the order first reached.
    let mut blocks: Vec<[i32; 3]> = Vec::new();
    for turn in [0.0, -22.5, 22.5, -45.0, 45.0] {
        let offset = escape_vector(vehicle, passenger, rider.yaw + turn);
        let (x, z) = (
            (strider.position.x + offset.x).floor() as i32,
            (strider.position.z + offset.z).floor() as i32,
        );
        let mut y = top;
        let mut block_y = top.floor() as i32;
        while y > bottom {
            if !blocks.contains(&[x, block_y, z]) {
                blocks.push([x, block_y, z]);
            }
            block_y -= 1;
            y -= 1.0;
        }
    }
    for p in blocks {
        if world.lava(p) {
            continue;
        }
        // DismountHelper.isBlockFloorValid.
        let floor = world.floor_height(p);
        if floor.is_infinite() || floor >= 1.0 {
            continue;
        }
        // Vec3.upFromBottomCenterOf.
        let at = Vec3::new(
            f64::from(p[0]) + 0.5,
            f64::from(p[1]) + floor,
            f64::from(p[2]) + 0.5,
        );
        for (pose, dimensions) in &rider.poses {
            if world.can_dismount_to(dimensions.bounds(at)) {
                return (at, Some(*pose));
            }
        }
    }
    (Vec3::new(strider.position.x, top, strider.position.z), None)
}

/// `ServerGamePacketListenerImpl.handlePlayerCommand` START_RIDING_JUMP on the vehicle `m` (`PlayerRideableJumping`): `canJump()`, a scale above zero and then the vehicle's own `handleStartJump`.
pub(in crate::game) fn start_riding_jump(
    m: &mut sunrise_sim::mobs::Mob,
    base: &EntityBase,
    data: i32,
) -> Option<(&'static str, f32)> {
    // PlayerRideableJumping.canJump: AbstractHorse.isSaddled, and a camel that is not refusing to move keeps its own gate.
    if data <= 0 || !m.extra.saddled() {
        return None;
    }
    if sunrise_sim::mobs::camel::is_camel(m.species()) {
        if sunrise_sim::mobs::camel::refuse_to_move(m, base) {
            return None;
        }
        // Camel.handleStartJump: the dash sound, the entity action and DASH.
        sunrise_sim::mobs::camel::set_dashing(m, base, true);
        Some((sunrise_sim::mobs::camel::voice(m, 3), 1.0))
    } else if sunrise_sim::mobs::nautilus::is_nautilus(m.species()) {
        // AbstractNautilus.handleStartJump: DASH, and the dash sound it makes itself when the dash runs.
        sunrise_sim::mobs::nautilus::on_player_jump(m, data);
        None
    } else if equine::is_equine(m.species()) {
        // AbstractHorse.handleStartJump, which is onPlayerJump for the slide and the rear, then playJumpSound.
        equine::on_player_jump(m);
        Some((equine::jump_sound(m, base), 0.4))
    } else {
        None
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {

    #[cfg(test)]
    /// A lava sea up to y 30 with full blocks placed in it; air above.
    pub(in crate::game) struct Sea {
        pub(in crate::game) blocks: HashMap<[i32; 3], ()>,
    }
    #[cfg(test)]
    impl Sea {
        pub(in crate::game::server_side) fn with(blocks: &[[i32; 3]]) -> Self {
            Self {
                blocks: blocks.iter().map(|&b| (b, ())).collect(),
            }
        }
        pub(in crate::game::server_side) fn solid(&self, p: [i32; 3]) -> bool {
            self.blocks.contains_key(&p)
        }
    }
    #[cfg(test)]
    impl DismountWorld for Sea {
        fn lava(&self, p: [i32; 3]) -> bool {
            p[1] <= 30 && !self.solid(p)
        }
        fn floor_height(&self, p: [i32; 3]) -> f64 {
            if self.solid(p) {
                1.0
            } else if self.solid([p[0], p[1] - 1, p[2]]) {
                0.0
            } else {
                f64::NEG_INFINITY
            }
        }
        fn can_dismount_to(&self, bounds: Aabb) -> bool {
            let (lo, hi) = (bounds.min_position(), bounds.max_position());
            let cells = |a: f64, b: f64| a.floor() as i32..=(b - 1.0e-7).floor() as i32;
            !cells(lo.x, hi.x).any(|x| {
                cells(lo.y, hi.y).any(|y| cells(lo.z, hi.z).any(|z| self.solid([x, y, z])))
            })
        }
    }
    /// The top of a lava source at y 30 (`FlowingFluid.getOwnHeight`, 8/9).
    pub const SURFACE: f64 = 30.0 + 8.0 / 9.0;
    pub fn rider(yaw: f32) -> Rider {
        Rider {
            yaw,
            width: 0.6,
            poses: DISMOUNT_POSES
                .iter()
                .map(|&pose| (pose, pose.dimensions(1.0)))
                .collect(),
            main_arm_left: false,
        }
    }
    /// What one feeding made the level show.
    #[derive(Debug)]
    pub struct Shown {
        pub sounds: Vec<(String, [f64; 3], f32, f32)>,
        pub events: Vec<(&'static str, [f64; 3], Option<Who>)>,
    }

    #[cfg(test)]
    use sunrise_gameplay_common::game::server_side::mounts::tests::block_of;

    #[cfg(test)]
    use sunrise_gameplay_common::game::server_side::mounts::tests::mob;

    #[cfg(test)]
    fn jump_base(m: &sunrise_sim::mobs::Mob) -> EntityBase {
        EntityBase::new(
            EntityId::new(1).unwrap(),
            m.kind.type_key,
            [0; 4],
            Vec3::new(0.0, 0.0, 0.0),
            DEFAULT_MAX_AIR,
        )
    }

    use super::*;
    #[cfg(test)]
    use std::collections::HashMap;
    #[cfg(test)]
    use sunrise_sim::store::base::BaseFlags;
    use sunrise_sim::store::{base::DEFAULT_MAX_AIR, cold::ColdBase};

    #[cfg(test)]
    /// `ZombieHorse.isFood` is `#minecraft:zombie_horse_food`, which holds only the red mushroom, and `AbstractHorse.isFood` is `#minecraft:horse_food`, which holds none (#8593).
    #[test]
    fn only_a_zombie_horse_eats_a_red_mushroom() {
        assert_eq!(
            eating(Species::ZombieHorse, "minecraft:red_mushroom"),
            Some((3.0, 0, 3, false)),
            "a zombie horse takes the red mushroom"
        );
        for item in ["minecraft:wheat", "minecraft:apple", "minecraft:hay_block"] {
            assert_eq!(eating(Species::ZombieHorse, item), None, "{item}");
        }
        for species in [
            Species::Horse,
            Species::Donkey,
            Species::Mule,
            Species::SkeletonHorse,
        ] {
            assert_eq!(
                eating(species, "minecraft:red_mushroom"),
                None,
                "{species:?}: horse food has no red mushrooms"
            );
            assert_eq!(
                eating(species, "minecraft:wheat"),
                Some((2.0, 20, 3, false)),
                "{species:?}: wheat is horse food"
            );
        }
        assert_eq!(
            eating(Species::Camel, "minecraft:cactus"),
            Some((2.0, 10, 0, true))
        );
        assert_eq!(
            eating(Species::CamelHusk, "minecraft:rabbit_foot"),
            Some((2.0, 10, 0, false))
        );
    }

    #[cfg(test)]
    /// `handlePlayerCommand` START_RIDING_JUMP reaches the ridden vehicle's `handleStartJump`: a saddled horse rears, slides on the rider's keys and its jump sound is played at 0.4; a donkey and a mule have their own sound; a camel dashes with its dash sound at 1.0.
    #[test]
    fn a_released_jump_bar_starts_the_mounts_own_jump() {
        let Some(mut horse) = mob("minecraft:horse") else {
            return;
        };
        let base = jump_base(&horse);
        // Unsaddled: AbstractHorse.canJump is isSaddled.
        assert_eq!(start_riding_jump(&mut horse, &base, 100), None);
        assert_eq!(horse.extra.counter, 0, "no rear without a jump");
        assert!(!horse.extra.stand_sliding);
        horse.set_saddle(Some(sunrise_items::items::ItemStack::new(
            "minecraft:saddle",
            1,
        )));
        // A scale of zero is not a jump (`data > 0`).
        assert_eq!(start_riding_jump(&mut horse, &base, 0), None);
        assert_eq!(horse.extra.counter, 0);
        assert_eq!(
            start_riding_jump(&mut horse, &base, 100),
            Some(("entity.horse.jump", 0.4))
        );
        assert_eq!(
            horse.extra.counter, 20,
            "standIfPossible rears for 20 ticks"
        );
        assert!(horse.extra.stand_sliding, "onPlayerJump slides on the keys");
        for (kind, sound) in [
            ("minecraft:donkey", "entity.donkey.jump"),
            ("minecraft:mule", "entity.mule.jump"),
        ] {
            let Some(mut m) = mob(kind) else {
                continue;
            };
            m.set_saddle(Some(sunrise_items::items::ItemStack::new(
                "minecraft:saddle",
                1,
            )));
            let base = jump_base(&m);
            assert_eq!(
                start_riding_jump(&mut m, &base, 55),
                Some((sound, 0.4)),
                "{kind}"
            );
        }
        // A skeleton horse in water splashes instead.
        let Some(mut skeleton) = mob("minecraft:skeleton_horse") else {
            return;
        };
        skeleton.set_saddle(Some(sunrise_items::items::ItemStack::new(
            "minecraft:saddle",
            1,
        )));
        let mut base = jump_base(&skeleton);
        base.flags.set(BaseFlags::IN_WATER, true);
        assert_eq!(
            start_riding_jump(&mut skeleton, &base, 100),
            Some(("entity.skeleton_horse.jump_water", 0.4))
        );
    }

    #[cfg(test)]
    /// `Camel.handleStartJump`: the dash sound, then DASH, which starts the cooldown; a sitting camel refuses to move and cannot jump (`Camel.canJump`).
    #[test]
    fn a_released_jump_bar_starts_a_camels_dash() {
        let Some(mut camel) = mob("minecraft:camel") else {
            return;
        };
        let base = jump_base(&camel);
        assert_eq!(start_riding_jump(&mut camel, &base, 100), None, "no saddle");
        camel.set_saddle(Some(sunrise_items::items::ItemStack::new(
            "minecraft:saddle",
            1,
        )));
        assert_eq!(
            start_riding_jump(&mut camel, &base, 100),
            Some(("entity.camel.dash", 1.0))
        );
        assert!(camel.extra.flag2, "Camel.setDashing(true)");
        assert_eq!(
            camel.extra.anim_ticks, 0,
            "an age-0 camel starts no cooldown"
        );
        // Sitting out the ride: refuseToMove keeps the dash from starting.
        camel.extra.camel_sitting = true;
        camel.extra.flag2 = false;
        assert_eq!(start_riding_jump(&mut camel, &base, 100), None);
        assert!(!camel.extra.flag2);
    }

    #[cfg(test)]
    /// `AbstractNautilus.onPlayerJump` through `handlePlayerCommand` START_RIDING_JUMP: the scale the rider's own bar charged reaches the mount, and its next travel dashes with it.
    #[test]
    fn a_released_jump_bar_arms_the_nautilus_without_a_sound() {
        let Some(mut m) = mob("minecraft:nautilus") else {
            return;
        };
        m.set_saddle(Some(sunrise_items::items::ItemStack::new(
            "minecraft:saddle",
            1,
        )));
        let base = jump_base(&m);
        assert_eq!(start_riding_jump(&mut m, &base, 75), None);
        assert_eq!(start_riding_jump(&mut m, &base, 100), None);
        // An unsaddled nautilus cannot jump at all (`AbstractNautilus.canJump`).
        m.extra.set_saddled(false);
        assert_eq!(start_riding_jump(&mut m, &base, 100), None);
    }

    #[cfg(test)]
    /// `AbstractHorse.onPlayerJump`: 0.4 + 0.4 * power / 90 below a power of 90, a full scale from it.
    #[test]
    fn a_jump_bar_power_gives_vanillas_pending_scale() {
        assert!((jump_scale(75) - 0.733_333_3).abs() < 1.0e-6);
        assert_eq!(jump_scale(90), 1.0);
        assert_eq!(jump_scale(100), 1.0);
        assert!((jump_scale(1) - 0.404_444_45).abs() < 1.0e-6);
        for power in [1, 30, 55, 75, 89, 100] {
            assert_eq!(jump_power(jump_scale(power)), power, "{power}");
        }
    }

    #[cfg(test)]
    #[test]
    fn steering_accepts_the_correct_item_in_either_hand() {
        let carrot = "minecraft:carrot_on_a_stick";
        let fungus = "minecraft:warped_fungus_on_a_stick";
        assert!(steering_item(Species::Pig, Some(carrot), None));
        assert!(steering_item(Species::Pig, None, Some(carrot)));
        assert!(steering_item(Species::Strider, None, Some(fungus)));
        assert!(!steering_item(Species::Pig, Some(fungus), None));
        assert!(!steering_item(Species::Horse, Some(carrot), Some(fungus)));
    }

    #[cfg(test)]
    /// A strider (0.9 by 1.7) standing on the lava at x, z, facing south.
    pub(in crate::game::server_side) fn strider_at(x: f64, z: f64) -> Mount {
        Mount {
            species: Species::Strider,
            position: Vec3::new(x, SURFACE, z),
            bounds: Aabb::new(
                Vec3::new(x - 0.45, SURFACE, z - 0.45),
                Vec3::new(x + 0.45, SURFACE + 1.7, z + 0.45),
            ),
            width: 0.9,
            yaw: 0.0,
        }
    }

    #[cfg(test)]
    #[test]
    fn a_strider_in_open_lava_puts_its_rider_on_its_back() {
        // #3513: getting off in a lava sea used to put the player beside the strider, in the lava; with no floor in reach vanilla puts the rider on top of the strider instead.
        let sea = Sea::with(&[]);
        let (at, pose) = dismount_location(&strider_at(0.5, 0.5), &rider(0.0), &sea);
        assert!(!sea.lava(block_of(at)), "dismounted into lava at {at:?}");
        assert_eq!(at, Vec3::new(0.5, SURFACE + 1.7, 0.5));
        assert_eq!(pose, None);
    }

    #[cfg(test)]
    #[test]
    fn a_strider_by_the_shore_puts_its_rider_on_the_shore() {
        // Netherrack 45 degrees to the right of a rider facing south (+z); the straight-ahead and 22.5 degree columns are lava.
        let sea = Sea::with(&[[-1, 30, 1]]);
        let (at, pose) = dismount_location(&strider_at(0.5, 0.5), &rider(0.0), &sea);
        assert_eq!(at, Vec3::new(-0.5, 31.0, 1.5));
        assert_eq!(pose, Some(Pose::Standing));
    }

    #[cfg(test)]
    #[test]
    fn a_low_ceiling_on_the_shore_makes_the_rider_crawl_off() {
        let sea = Sea::with(&[[0, 30, 1], [0, 32, 1]]);
        let (at, pose) = dismount_location(&strider_at(0.5, 0.5), &rider(0.0), &sea);
        assert_eq!(at, Vec3::new(0.5, 31.0, 1.5));
        assert_eq!(pose, Some(Pose::Swimming));
    }

    /// The key of the mount `mount` placed last.
    fn newest_mount(lp: &crate::game::server_side::ServerTurn) -> EntityKey {
        lp.common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| key)
            .last()
            .expect("a mount was placed")
    }

    /// Feeds `item` to the newest mount and collects the sounds and the `minecraft:eat` game events it made.
    pub fn feed(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        item: &str,
    ) -> (bool, Shown) {
        lp.common.pl.inventory[lp.common.pl.selected] = Some(ItemStack::new(item, 2));
        game.start_audio_capture();
        crate::game::sculk_server::TEST_POSTED_EVENTS
            .with(|events| *events.borrow_mut() = Some(Vec::new()));
        let used = game.interact_mount(lp, newest_mount(lp), item);
        let sounds = std::mem::take(&mut game.server.pending_sounds)
            .into_iter()
            .map(|s| (s.event, s.position, s.volume, s.pitch))
            .collect();
        game.stop_audio_capture();
        let events = crate::game::sculk_server::TEST_POSTED_EVENTS.with(|events| {
            events
                .borrow_mut()
                .take()
                .unwrap_or_default()
                .into_iter()
                .filter(|(event, _, _)| *event == "minecraft:eat")
                .collect()
        });
        (used, Shown { sounds, events })
    }

    /// A whole, tamed mount of `kind` standing at `at` with `seed` for its own random, replacing the mobs `game` held.
    pub fn mount(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        id: u32,
        at: [f64; 3],
        seed: i64,
    ) {
        let kind = game.res.mob_types().get(kind).unwrap().clone();
        let placed: Vec<u32> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, _)| Some(lp.common.lv.store.base(key)?.id.get()))
            .collect();
        for placed in placed {
            game.remove_mob_now(lp, placed, false);
        }
        let base = EntityBase::new(
            EntityId::new(id).expect("a mount id is never zero"),
            kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::new(at[0], at[1], at[2]),
            DEFAULT_MAX_AIR,
        );
        let mut m = sunrise_sim::mobs::Mob::new(kind, 0.0);
        m.extra.tame = true;
        sunrise_core::random::RandomSource::set_seed(&mut m.random, seed);
        game.admit_new_mob(lp, base, ColdBase::new(), m);
    }

    /// Equips `item` on the newest mount and collects the sounds and the `minecraft:equip` game events it made.
    pub fn equip(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        item: &str,
    ) -> (bool, Shown) {
        lp.common.pl.inventory[lp.common.pl.selected] = Some(ItemStack::new(item, 2));
        game.start_audio_capture();
        crate::game::sculk_server::TEST_POSTED_EVENTS
            .with(|events| *events.borrow_mut() = Some(Vec::new()));
        let used = game.interact_mount(lp, newest_mount(lp), item);
        let sounds = std::mem::take(&mut game.server.pending_sounds)
            .into_iter()
            .map(|s| (s.event, s.position, s.volume, s.pitch))
            .collect();
        game.stop_audio_capture();
        let events = crate::game::sculk_server::TEST_POSTED_EVENTS.with(|events| {
            events
                .borrow_mut()
                .take()
                .unwrap_or_default()
                .into_iter()
                .filter(|(event, _, _)| *event == "minecraft:equip")
                .collect()
        });
        (used, Shown { sounds, events })
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

use sunrise_gameplay_common::game::minecarts::CartDismountGameExt as _;
