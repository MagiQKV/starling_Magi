//! Pandas on the game side: the food they find on the ground and pick up
//! (`Mob.aiStep`, `Panda.pickUpItem`), the bamboo a player gives them
//! (`Panda.mobInteract`), the start a sneeze gives the grown pandas about,
//! and the crumbs and the sneeze a window draws.
use crate::game::ServerGame;
use sunrise_core::geometry::Vec3;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::{Species, panda};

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
    pub(in crate::game) fn tick_pandas(&mut self) {
        let griefing = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING);
        for i in 0..self.common.entities.mobs.len() {
            let m = &self.common.entities.mobs[i];
            if m.species() != Species::Panda
                || !m.alive()
                || !self.common.creatures.ticked.contains(&m.core.id)
            {
                continue;
            }
            let id = m.core.id;
            let wants = |g: &Self, e: &sunrise_sim::entities::ItemEntity| {
                e.pickup_delay == 0 && g.panda_eats_from_ground(&e.stack.item)
            };
            // Mob.aiStep: the items within the box grown by (1, 0, 1).
            if m.can_pick_up_loot()
                && self.entity_grief(m.core.id, griefing)
                && m.extra.main_hand_id().is_none()
            {
                let reach = m.bounds().inflate(Vec3::new(1.0, 0.0, 1.0));
                let taken = self
                    .common
                    .entities
                    .dropped
                    .iter()
                    .position(|e| wants(self, e) && reach.intersects(e.bounds()));
                if let Some(j) = taken {
                    let before = self.common.entities.dropped[j].clone();
                    // `Panda.pickUpItem`'s `onItemPickup` comes first: the
                    // advancement of whoever threw it.
                    self.mob_item_pickup_trigger(i, &before);
                    let e = self.remove_dropped(j);
                    self.server_mob_take_item(&e, id);
                    panda::hold(
                        &mut self.common.entities.mobs[i],
                        &e.stack.item,
                        e.stack.count,
                        true,
                    );
                }
            }
            let m = &self.common.entities.mobs[i];
            let area = |r: f64| m.bounds().inflate(Vec3::new(r, r, r));
            let (near, wide) = (area(6.0), area(8.0));
            let food_near = self
                .common
                .entities
                .dropped
                .iter()
                .any(|e| wants(self, e) && near.intersects(e.bounds()));
            let food_at = self
                .common
                .entities
                .dropped
                .iter()
                .find(|e| wants(self, e) && wide.intersects(e.bounds()))
                .map(|e| [e.core.position.x, e.core.position.y, e.core.position.z]);
            panda::set_food(&mut self.common.entities.mobs[i], food_near, food_at);
        }
    }
    /// `Panda.mobInteract` for a click with `item`; whether the click is taken.
    pub(in crate::game::server_side) fn interact_panda(
        &mut self,
        index: usize,
        item: &str,
    ) -> bool {
        let creative = self.common.creative;
        let m = &mut self.common.entities.mobs[index];
        if panda::scared(m) {
            return false;
        }
        if panda::get_up(m) {
            return true;
        }
        // A baby holding a golden_dandelion goes on to `AgeableMob.mobInteract`,
        // which `interact_mob` answered before this; anything else that is not
        // bamboo passes.
        if !m.kind.food.iter().any(|f| f == item) {
            return false;
        }
        if m.ai.target.is_some() {
            panda::got_bamboo(m);
        }
        let at = [m.core.position.x, m.core.position.y, m.core.position.z];
        let id = m.core.id;
        let mut dropped = None;
        let mut loved = false;
        if m.is_baby() {
            // Panda.mobInteract: a baby an age lock holds back passes.
            if !sunrise_sim::mobs::ai::can_age_up(m) {
                return false;
            }
            // ageUp((int) (-getAge() / 20 * 0.1F), true).
            let seconds = ((-m.extra.age / 20) as f32 * 0.1) as i32;
            sunrise_sim::mobs::ai::age_up(m, seconds, true);
        } else if m.extra.age == 0 && m.extra.in_love <= 0 {
            m.extra.in_love = 600;
            m.extra.love_player = true;
            loved = true;
        } else {
            if panda::is_sitting(m) || m.fluids.in_water {
                return false;
            }
            panda::try_to_sit(m);
            panda::start_eating(m);
            // What it held falls, unless the player has infinite materials.
            if let Some(held) = m.extra.main_hand_id().map(str::to_owned)
                && !creative
            {
                dropped = Some(ItemStack::new(&held, panda::held_count(m)));
            }
            panda::hold(m, item, 1, false);
        }
        if loved {
            self.server.love_cause.insert(id, self.server.lan_acting);
            let kind = self
                .common
                .entities
                .mobs
                .iter()
                .find(|m| m.core.id == id)
                .map(sunrise_gameplay_common::game::native_hooks::mob_kind)
                .unwrap_or_default();
            self.native_entity_enter_love_mode(id, &kind, self.server.lan_acting_uuid);
            // Animal.setInLove: entity event 18, the love hearts.
            self.mob_event_particles(id, 18);
        }
        self.consume_held();
        if let Some(stack) = dropped {
            self.spawn_item(stack, at, [0.0, 0.2, 0.0], 10);
        }
        true
    }
    /// `Panda.afterSneeze`: the grown pandas within 10 blocks of a cub jump.
    pub fn panda_sneezed(&mut self, id: u32) {
        let Some(area) = self
            .common
            .entities
            .mobs
            .iter()
            .find(|m| m.core.id == id)
            .map(|m| m.bounds().inflate(Vec3::new(10.0, 10.0, 10.0)))
        else {
            return;
        };
        self.with_lifted_mobs(
            sunrise_sim::join_seq::RestoreOrder::SurvivorsFirst,
            |game, mobs| {
                #[cfg(any(test, feature = "test-support"))]
                crate::game::server_side::entity_server::taken_pass_tests::after_take(game);
                let w = game.mob_world_base(&[]);
                for m in mobs.iter_mut() {
                    if m.species() == Species::Panda
                        && !m.is_baby()
                        && m.ground.on_ground
                        && !m.fluids.in_water
                        && panda::can_perform_action(m, panda::scared(m))
                        && area.intersects(m.bounds())
                    {
                        // LivingEntity.jumpFromGround.
                        m.needs_sync = true;
                        let power = f64::from(m.jump_power(&w));
                        if power > 1.0e-5 {
                            m.core.velocity.y = power.max(m.core.velocity.y);
                        }
                    }
                }
            },
        );
    }
}

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
