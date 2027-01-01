//! Pandas on the game side: the food they find on the ground and pick up
//! (`Mob.aiStep`, `Panda.pickUpItem`), the bamboo a player gives them
//! (`Panda.mobInteract`), the start a sneeze gives the grown pandas about,
//! and the crumbs and the sneeze a window draws.
use crate::game::ServerGame;
use sunrise_core::geometry::Vec3;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::{Species, panda};
use sunrise_sim::store::key::EntityKey;

impl ServerGame<'_> {
    /// `Panda.canPickUpAndEat`'s tag.
    pub(in crate::game::server_side) fn panda_eats_from_ground(&self, item: &str) -> bool {
        self.common
            .res
            .items()
            .item_tags
            .get("minecraft:panda_eats_from_ground")
            .is_some_and(|tag| tag.contains(item))
    }
    /// A panda takes what lies at its feet when its mouth is free, and
    /// looks for food within 6 and 8 blocks for `PandaSitGoal`.
    pub(in crate::game) fn tick_pandas(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let griefing = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING);
        let keys: Vec<EntityKey> = lp.common.lv.bodies.mobs.species_keys(Species::Panda);
        for key in keys {
            let lv = &lp.common.lv;
            let (Some(m), Some(base), Some(synced)) = (
                lv.bodies.mobs.get(key),
                lv.store.base(key),
                sunrise_sim::mobs::mob_synced_ref(&lv.store, key),
            ) else {
                continue;
            };
            if m.species() != Species::Panda
                || !synced.alive()
                || !lp.lv.was_ticked(&lv.bodies, key)
            {
                continue;
            }
            let id = base.id.get();
            let wants = |g: &Self, e: &sunrise_sim::entities::ItemEntity| {
                e.pickup_delay == 0 && g.panda_eats_from_ground(&e.stack.item)
            };
            // Mob.aiStep: the items within the box grown by (1, 0, 1).
            if m.can_pick_up_loot()
                && self.entity_grief(lp, id, griefing)
                && m.extra.main_hand_id().is_none()
            {
                let reach = m.bounds(base).inflate(Vec3::new(1.0, 0.0, 1.0));
                let taken = crate::mob_level::dropped_in(&lv.store, &lv.bodies.items, reach)
                    .into_iter()
                    .find(|&k| lv.bodies.items.get(k).is_some_and(|e| wants(self, e)));
                if let Some(item_key) = taken
                    && let Some(before) = lv.bodies.items.get(item_key).cloned()
                {
                    // `Panda.pickUpItem`'s `onItemPickup` comes first: the thrower's advancement.
                    self.mob_item_pickup_trigger(lp, key, &before);
                    self.server_mob_take_item(lp, item_key, &before, id);
                    if let Some(e) = self.remove_dropped(lp, item_key)
                        && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
                    {
                        panda::hold(m, &e.stack.item, e.stack.count, true);
                    }
                }
            }
            let lv = &lp.common.lv;
            let (Some(m), Some(base)) = (lv.bodies.mobs.get(key), lv.store.base(key)) else {
                continue;
            };
            let bounds = m.bounds(base);
            let area = |r: f64| bounds.inflate(Vec3::new(r, r, r));
            let (near, wide) = (area(6.0), area(8.0));
            let mut food_near = false;
            let mut food_at = None;
            for k in crate::mob_level::dropped_in(&lv.store, &lv.bodies.items, wide) {
                let (Some(e), Some(item_base)) = (lv.bodies.items.get(k), lv.store.base(k)) else {
                    continue;
                };
                if !wants(self, e) {
                    continue;
                }
                let at = item_base.position();
                food_at.get_or_insert(at.components());
                food_near |= near.intersects(e.bounds_at(at));
            }
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                panda::set_food(m, food_near, food_at);
            }
        }
    }
    /// `Panda.mobInteract` for a click with `item`; whether the click is taken.
    pub(in crate::game::server_side) fn interact_panda(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let creative = lp.common.pl.creative;
        let Some(base) = lp.common.lv.store.base(key).copied() else {
            return false;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return false;
        };
        let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key) else {
            return false;
        };
        if panda::scared(m) {
            return false;
        }
        if panda::get_up(m) {
            return true;
        }
        // Anything that is not bamboo passes; `interact_mob` answered a baby's dandelion already.
        if !m.kind.food.iter().any(|f| f == item) {
            return false;
        }
        if m.ai.target.is_some() {
            panda::got_bamboo(m);
        }
        let at = base.position().components();
        let id = base.id.get();
        let mut dropped = None;
        let mut loved = false;
        let mut age_seconds = None;
        if m.is_baby() {
            // Panda.mobInteract: a baby an age lock holds back passes.
            if !sunrise_sim::mobs::ai::can_age_up(m, synced) {
                return false;
            }
            // ageUp((int) (-getAge() / 20 * 0.1F), true).
            let seconds = ((-m.extra.age / 20) as f32 * 0.1) as i32;
            age_seconds = Some(seconds);
        } else if m.extra.age == 0 && m.extra.in_love <= 0 {
            m.extra.in_love = 600;
            m.extra.love_player = true;
            loved = true;
        } else {
            if panda::is_sitting(m)
                || base
                    .flags
                    .contains(sunrise_sim::store::base::BaseFlags::IN_WATER)
            {
                return false;
            }
            panda::try_to_sit(m, &base);
            panda::start_eating(m);
            // What it held falls, unless the player has infinite materials.
            if let Some(held) = m.extra.main_hand_id().map(str::to_owned)
                && !creative
            {
                dropped = Some(ItemStack::new(&held, panda::held_count(m)));
            }
            panda::hold(m, item, 1, false);
        }
        if let Some(seconds) = age_seconds {
            self.with_mob_turn(lp, key, |t| {
                sunrise_sim::mobs::ai::age_up(t.mob, t.base, t.synced, seconds, true)
            });
        }
        if loved {
            self.set_living_love(lp, key, Some(self.server.players.actor_conn()));
            let kind = lp
                .common
                .lv
                .bodies
                .mobs
                .get(key)
                .map(sunrise_gameplay_common::game::native_hooks::mob_kind)
                .unwrap_or_default();
            self.native_entity_enter_love_mode(lp, id, &kind, self.server.players.actor_uuid());
            // Animal.setInLove: entity event 18, the love hearts.
            self.mob_event_particles(lp, id, 18);
        }
        self.consume_held(lp);
        if let Some(stack) = dropped {
            self.spawn_item(lp, stack, at, [0.0, 0.2, 0.0], 10);
        }
        true
    }
    /// `Panda.afterSneeze`: the grown pandas within 10 blocks of a cub jump.
    pub fn panda_sneezed(&mut self, lp: &mut crate::game::server_side::ServerTurn, id: u32) {
        let Some((_, m, base)) = self.mob_and_base(lp, id) else {
            return;
        };
        let area = m.bounds(base).inflate(Vec3::new(10.0, 10.0, 10.0));
        let jumps: Vec<(EntityKey, f64)> = {
            let mob_at = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            let w = mob_at.mob_world_base(&[]);
            let lv = &lp.common.lv;
            lv.bodies
                .mobs
                .iter()
                .filter_map(|(key, m)| {
                    let base = lv.store.base(key)?;
                    let synced = sunrise_sim::mobs::mob_synced_ref(&lv.store, key)?;
                    (m.species() == Species::Panda
                        && !m.is_baby()
                        && base
                            .flags
                            .contains(sunrise_sim::store::base::BaseFlags::ON_GROUND)
                        && !base
                            .flags
                            .contains(sunrise_sim::store::base::BaseFlags::IN_WATER)
                        && panda::can_perform_action(m, panda::scared(m))
                        && area.intersects(m.bounds(base)))
                    .then(|| (key, f64::from(m.jump_power(base, synced, &w))))
                })
                .collect()
        };
        for (key, power) in jumps {
            // LivingEntity.jumpFromGround.
            if lp.common.lv.bodies.mobs.contains(key) {
                self.edit_server(lp)
                    .request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
            }
            if power > 1.0e-5 {
                self.edit_mob_velocity(lp, key, |v| Vec3::new(v.x, power.max(v.y), v.z));
            }
        }
    }
}

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
