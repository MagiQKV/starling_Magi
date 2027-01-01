//! Llamas on the game side: `AbstractChestedHorse.mobInteract` and
//! `Llama.handleEating` (wheat and hay), chests, carpets, shearing a carpet
//! off and riding.
use crate::game::ServerGame;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use crate::game::server_side::trading::mob_body;
use sunrise_core::random::RandomSource;
use sunrise_gameplay_common::game::item_abilities::ability;
use sunrise_sim::mobs::{equine, llama, mob_synced_ref};
use sunrise_sim::store::key::EntityKey;

impl ServerGame<'_> {
    /// `Llama.handleEating`: wheat and hay heal, age up a baby, raise the temper and may put a tame adult in love.
    pub(in crate::game::server_side) fn feed_llama(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let (age_up, temper, heal) = match item {
            "minecraft:wheat" => (10, 3, 2.0),
            "minecraft:hay_block" => (90, 6, 10.0),
            _ => return false,
        };
        let Some(base) = lp.common.lv.store.base(key) else {
            return false;
        };
        let id = base.id.get();
        let Some(mut work) = lend_mob_synced(&lp.common.lv.store, key) else {
            return false;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return false;
        };
        let mut used = false;
        let mut loved = false;
        if item == "minecraft:hay_block" && m.extra.tame && m.extra.age == 0 && m.extra.in_love <= 0
        {
            m.extra.in_love = 600;
            m.extra.love_player = true;
            used = true;
            loved = true;
        }
        if work.health() < m.attrs.max_health {
            m.heal(
                base,
                &mut work,
                &self.common.loop_context,
                &|| crate::game::entity_server::hit_reads_of!(lp; self),
                heal,
            );
            used = true;
        }
        let mut happy = false;
        if m.is_baby() && !work.age_locked() {
            m.extra.age = (m.extra.age + age_up * 20).min(0);
            used = true;
            happy = true;
        }
        if (used || !m.extra.tame) && equine::temper(m) < llama::MAX_TEMPER {
            equine::modify_temper(m, temper);
            used = true;
        }
        self.write_back_mob(lp, key, Some(&work));
        if happy {
            // AbstractHorse.handleEating: one at rest about the body.
            self.common.particles_around_mob(
                id,
                "happy_villager",
                sunrise_level::particle_options::Burst::HORSE_EATING,
            );
        }
        if !used {
            return false;
        }
        // Animal.setInLove: entity event 18.
        if loved {
            self.set_living_love(lp, key, Some(self.server.players.actor_conn()));
            let kind = lp
                .common
                .lv
                .bodies
                .mobs
                .get(key)
                .map(|m| m.kind.id.clone())
                .unwrap_or_default();
            self.native_entity_enter_love_mode(lp, id, &kind, self.server.players.actor_uuid());
            self.mob_event_particles(lp, id, 18);
        }
        self.llama_sound(lp, key, "entity.llama.eat", 1.0);
        self.consume_held(lp);
        true
    }
    pub(in crate::game::server_side) fn is_led_by_trader(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
            return false;
        };
        m.species() == sunrise_sim::mobs::Species::TraderLlama
            && matches!(
                m.extra.leash,
                Some(sunrise_sim::mobs::leash::Holder::Mob(id))
                    if self.mob_object(lp, id).is_some_and(|o| {
                        o.species() == sunrise_sim::mobs::Species::WanderingTrader
                    })
            )
    }
}

impl ServerGame<'_> {
    /// `AbstractChestedHorse.mobInteract` for llamas and trader llamas; whether the click was used.
    pub fn interact_llama(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let Some((m, base)) = mob_body(lp, key) else {
            return false;
        };
        let id = base.id.get();
        if !mob_synced_ref(&lp.common.lv.store, key).is_some_and(|s| s.alive())
            || Some(id) == self.server_acting_vehicle_id(lp)
        {
            return false;
        }
        let sneaking = self.server_acting_sneak(lp);
        let vehicle = !lp
            .common
            .lv
            .store
            .riding()
            .passengers_of(sunrise_sim::store::occupant::ServerOccupant::Entity(key))
            .is_empty();
        let (baby, tamed) = (m.is_baby(), m.extra.tame);
        let open_inventory = !baby && tamed && sneaking;
        if !vehicle && !open_inventory && !item.is_empty() {
            if m.kind.food.iter().any(|f| f == item) {
                return self.feed_llama(lp, key, item);
            }
            if !tamed {
                let mut events = Vec::new();
                let lv = &mut lp.common.lv;
                if let (Some(m), Some(base), Some(synced)) = (
                    lv.bodies.mobs.get_mut(key),
                    lv.store.base(key),
                    mob_synced_ref(&lv.store, key),
                ) {
                    equine::make_mad(m, base, synced, &mut events);
                }
                let _ = self.handle_mob_events(lp, events);
                return true;
            }
            if item == "minecraft:chest"
                && mob_synced_ref(&lp.common.lv.store, key)
                    .is_some_and(|s| !s.species().and_then(|sp| sp.chested()).unwrap_or(false))
            {
                self.with_mob_synced(lp, key, |w| {
                    if let Some(species) = w.species_mut() {
                        species.set_chested(true);
                    }
                });
                self.llama_sound(lp, key, "entity.llama.chest", 1.0);
                self.consume_held(lp);
                return true;
            }
        }
        // AbstractHorse.mobInteract.
        if vehicle || baby {
            return false;
        }
        if tamed && sneaking {
            // AbstractHorse.openCustomInventoryScreen.
            self.server_request_mount_menu(lp, key);
            return true;
        }
        let Some((m, base)) = mob_body(lp, key) else {
            return false;
        };
        if !item.is_empty() {
            if self.held_shears(lp, ability::SHEARS_REMOVE_ARMOR)
                && m.extra
                    .body_id()
                    .is_some_and(|body| self.item_tagged("minecraft:wool_carpets", body))
            {
                // Equippable.canBeSheared: the carpet comes off.
                let (at, pos) = (m.center(base).components(), base.position().components());
                let carpet = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(key)
                    .and_then(|m| m.take_body_equipment())
                    .expect("the carpet was just seen");
                self.server_play_sound("minecraft:item.llama_carpet.unequip", at, 1.0, 1.0);
                self.spawn_item(lp, carpet, at, [0.0, 0.2, 0.0], 10);
                self.damage_held_tool(lp);
                self.mob_equip_event(lp, id, pos, false);
                return true;
            }
            if self.item_tagged("minecraft:wool_carpets", item) && m.extra.body_id().is_none() {
                let pos = base.position().components();
                let held =
                    lp.common.pl.inventory[lp.common.pl.selected]
                        .clone()
                        .map(|mut stack| {
                            stack.count = 1;
                            stack
                        });
                if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                    m.extra.set_body_stack(held);
                }
                self.llama_sound(lp, key, "entity.llama.swag", 1.0);
                self.consume_held(lp);
                self.mob_equip_event(lp, id, pos, true);
                return true;
            }
        }
        // TraderLlama.doPlayerRide: not while a wandering trader leads it.
        if self.is_led_by_trader(lp, key) {
            return true;
        }
        // doPlayerRide; mounting drops a lead.
        if !self.native_may_board(lp, id) {
            return true;
        }
        self.break_leash(lp, id, true, false);
        let Some(yaw) = lp.common.lv.store.base(key).map(|base| base.yaw) else {
            return true;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return true;
        };
        m.extra.flag = false;
        m.extra.counter = 0;
        lp.common.pl.yaw = yaw;
        lp.common.pl.mount.reset_jump();
        self.start_riding(lp, id);
        true
    }
    pub(in crate::game::server_side) fn llama_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        sound: &str,
        volume: f32,
    ) {
        let Some((m, base)) = mob_body(lp, key) else {
            return;
        };
        let at = m.center(base).components();
        let pitch = (lp.common.lv.world.random.get_mut().next_float()
            - lp.common.lv.world.random.get_mut().next_float())
            * 0.2
            + 1.0;
        self.server_play_sound(&format!("minecraft:{sound}"), at, volume, pitch);
    }
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
