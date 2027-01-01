//! Beehives and bee nests in the game (`crate::beehive` holds their logic):
//! their server tick, bees going in, and the bees let out, angry, when a
//! player breaks the hive or fire reaches it.
use super::item_abilities::ability;
use crate::game::server_side::creatures_server::borrowed_tick::{mob_read, mob_synced_ref};
use sunrise_core::{
    geometry::{Aabb, Vec3},
    random::RandomSource,
};
use sunrise_game_data::Result;
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
use sunrise_sim::{
    beehive::{self, Beehive, BeehiveExt, Release},
    mobs::{Who, bee},
};
#[allow(unused_imports)]
use {sunrise_core::nbt::Tag, sunrise_world::registry::BlockStateId};

pub(in crate::game) struct GameHive<'g, 'a> {
    pub(in crate::game) game: &'g mut crate::game::ServerGame<'a>,
    /// `bees_stay_in_hive`, once asked: the time and weather it reads hold
    /// for the hive's turn, and every occupant whose time is up asks.
    pub(in crate::game) stay: std::cell::Cell<Option<bool>>,
    pub lp: &'g mut crate::game::server_side::ServerTurn,
}
impl<'g, 'a> GameHive<'g, 'a> {
    pub(in crate::game::server_side) fn new(
        lp: &'g mut crate::game::server_side::ServerTurn,
        game: &'g mut crate::game::ServerGame<'a>,
    ) -> Self {
        Self {
            game,
            stay: Default::default(),
            lp: &mut *lp,
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// Route a target assigned outside the mob tick through the same listener
    /// as AI, before changing the player's binding or the mob's state.
    pub(in crate::game) fn set_event_ai_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        target: Option<Who>,
        player: Option<u32>,
    ) -> bool {
        if matches!(target, Some(Who::Player))
            && (self.server.players.actor_fake()
                || player.is_some_and(|conn| {
                    self.server
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .is_some_and(|guest| guest.is_fake())
                }))
        {
            return false;
        }
        let is_brain = self
            .mob_key_by_id(lp, id)
            .and_then(|key| {
                let base = lp.common.lv.store.base(key)?;
                sunrise_sim::mobs::ai::brain_target(lp.common.lv.bodies.mobs.get(key)?, base)
            })
            .is_some();
        let mut chosen = target;
        let mut player_id = (target == Some(Who::Player))
            .then(|| self.player_entity_id_by_connection(lp, player))
            .flatten()
            .and_then(|id| u32::try_from(id).ok());
        let mut redirected = false;
        if self.native_authoritative()
            && mod_api::__private::listened(mod_api::HookId::LivingChangeTarget)
        {
            let Some(epoch) = self.common.native_lifecycle.epoch() else {
                return false;
            };
            let Some(entity) = mod_api::EntityId::new(id) else {
                return false;
            };
            let mob = mod_api::MobRef::new(mod_api::EntityRef::new(
                epoch,
                entity,
                mod_api::Incarnation::ENTITY,
            ));
            let original = match target {
                None => None,
                Some(Who::Mob(target)) => {
                    let Some(target) = mod_api::EntityId::new(target) else {
                        return false;
                    };
                    Some(mod_api::LivingRef::new(mod_api::EntityRef::new(
                        epoch,
                        target,
                        mod_api::Incarnation::ENTITY,
                    )))
                }
                Some(Who::Player) => {
                    let Some(target) = player_id.and_then(mod_api::EntityId::new) else {
                        return false;
                    };
                    Some(mod_api::LivingRef::new(mod_api::EntityRef::new(
                        epoch,
                        target,
                        mod_api::Incarnation::ENTITY,
                    )))
                }
            };
            let Some(result) = self.native_mob_target_event(lp, mob, original, is_brain) else {
                return false;
            };
            if result != original {
                let Some(bound) = self.native_mob_bind_target(lp, id, result) else {
                    return false;
                };
                chosen = bound;
                player_id = result.map(|t| t.entity().id().get());
                redirected = true;
            }
        }
        let key = self.mob_key_by_id(lp, id);
        if !redirected
            && chosen == Some(Who::Player)
            && let (Some(key), Some(host)) = (key, self.server.lan.as_ref())
        {
            let selected = player.and_then(|conn| host.hub.conn_incarnation(conn));
            self.edit_living(lp, key, |c| c.selected = selected);
        }
        let Some(key) = key else {
            return false;
        };
        let lv = &mut lp.common.lv;
        let (Some(base), Some(mob), Some(synced)) = (
            lv.store.base(key),
            lv.bodies.mobs.get_mut(key),
            mob_synced_ref(&lv.store, key),
        ) else {
            return false;
        };
        if !is_brain || !sunrise_sim::mobs::ai::set_brain_target(mob, base, chosen, player_id) {
            mob.set_target(base, synced, chosen);
        }
        true
    }
    /// The ids of the bees `released` that stand within 4 blocks of `p`.
    fn released_within_reach(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        released: &[u32],
        p: Vec3,
    ) -> Vec<u32> {
        let lv = &lp.common.lv;
        lv.bodies
            .mobs
            .iter()
            .filter_map(|(key, m)| {
                let base = lv.store.base(key)?;
                let id = base.id.get();
                (released.contains(&id) && m.distance_sqr(base, p) <= 16.0).then_some(id)
            })
            .collect()
    }
    pub(in crate::game) fn hive_with_honey(
        &self,
        state: BlockStateId,
        level: i32,
    ) -> Option<BlockStateId> {
        let registry = self.common.pack.assets.registry;
        let mut s = registry.state(state)?.clone();
        s.properties
            .insert("honey_level".to_owned(), level.to_string());
        registry.resolve(&s).ok()
    }
    /// `BeehiveBlockEntity.serverTick` of the hive at `key`, after an
    /// emergency exit if fire is beside it (`BeehiveBlock.updateShape`).
    pub fn tick_beehive(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
    ) {
        let at = [key.0, key.1, key.2];
        let Some((honey, facing)) = self.common.hive_state(&lp.common, at) else {
            return;
        };
        let Some((lease, BlockEntity::Beehive(mut hive))) =
            lp.common.lv.world.block_entities.take(&key)
        else {
            return;
        };
        let fire = [
            [1, 0, 0],
            [-1, 0, 0],
            [0, 1, 0],
            [0, -1, 0],
            [0, 0, 1],
            [0, 0, -1],
        ]
        .iter()
        .any(|d| {
            let state = lp
                .common
                .lv
                .world
                .block(at[0] + d[0], at[1] + d[1], at[2] + d[2]);
            &*self.common.res.facts().get(state).name == "minecraft:fire"
        });
        let mut host = GameHive::new(lp, self);
        if fire && !hive.bees.is_empty() {
            hive.release_all(at, facing, honey, Release::Emergency, &mut host);
        }
        hive.server_tick(at, facing, honey, &mut host);
        lp.common
            .lv
            .world
            .block_entities
            .put(lease, BlockEntity::Beehive(hive));
    }
    /// `BeehiveBlockEntity.addOccupant` for a bee its `BeeEnterHiveGoal`
    /// sent in: off its lead, its tag stored, the bee gone.
    pub fn bee_enter_hive(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: u32,
        at: [i32; 3],
    ) {
        let key = (at[0], at[1], at[2]);
        let live_bee = |game: &Self, lp: &crate::game::server_side::ServerTurn| {
            game.mob_key_by_id(lp, mob)
                .filter(|&k| lp.common.lv.store.base(k).is_some_and(|b| !b.is_removed()))
        };
        if !live_bee(self, lp).is_some_and(|k| {
            mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, k)
                .is_some_and(|r| r.synced.alive())
        }) {
            return;
        };
        if !matches!(lp.common.lv.world.block_entities.get(&key), Some(BlockEntity::Beehive(h)) if !h.full())
        {
            return;
        }
        // The hive stops the bee riding and ejects its passengers before
        // storing one occupant. Any vetoed edge is asked again at discard.
        self.dismount_mob(lp, mob);
        if let Some(entity) = self.entity(lp, mob) {
            self.entity_eject_passengers(lp, entity);
        }
        self.break_leash(lp, mob, true, false);
        let Some(bee_key) = live_bee(self, lp) else {
            return;
        };
        let tag = self.mob_own_nbt(lp, bee_key);
        let Some(body) = lp.common.lv.bodies.mobs.get(bee_key) else {
            return;
        };
        let flower = bee::get(body).and_then(|b| b.flower);
        let kind = body.kind.id.clone();
        let Some((lease, BlockEntity::Beehive(mut hive))) =
            lp.common.lv.world.block_entities.take(&key)
        else {
            return;
        };
        let stored = hive.add_occupant(at, tag, flower, &mut GameHive::new(lp, self));
        lp.common
            .lv
            .world
            .block_entities
            .put(lease, BlockEntity::Beehive(hive));
        if stored {
            let state = lp.common.lv.world.block(at[0], at[1], at[2]);
            self.post_block_game_event(
                lp,
                "minecraft:block_change",
                at,
                Some(Who::Mob(mob)),
                Some(state),
            );
            let block = self
                .common
                .res
                .facts()
                .get(lp.common.lv.world.block(at[0], at[1], at[2]))
                .name
                .clone();
            self.remove_mob_now(lp, mob, false);
            self.native_entity_enter_block(lp, mob, &kind, at, &block);
        }
    }
    /// `BeehiveBlockEntity.emptyAllLivingFromHive` with no player about.
    pub(in crate::game::server_side) fn empty_hive(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [i32; 3],
        facing: [i32; 2],
        status: Release,
    ) {
        let key = (at[0], at[1], at[2]);
        let Some((lease, BlockEntity::Beehive(mut hive))) =
            lp.common.lv.world.block_entities.take(&key)
        else {
            return;
        };
        hive.release_all(at, facing, None, status, &mut GameHive::new(lp, self));
        lp.common
            .lv
            .world
            .block_entities
            .put(lease, BlockEntity::Beehive(hive));
    }
    /// `BeehiveBlock.playerDestroy` without silk touch: the bees come out
    /// angry at the player unless smoke calms them, then
    /// `angerNearbyBees`.
    pub(in crate::game::server_side) fn hive_broken_by_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [i32; 3],
        mut hive: Beehive,
        honey: Option<i32>,
        facing: [i32; 2],
    ) {
        let released = hive.release_all(
            at,
            facing,
            honey,
            Release::Emergency,
            &mut GameHive::new(lp, self),
        );
        let sedated = {
            let view = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            beehive::smokey(&view.mob_world_base(&[]), at)
        };
        if let Some(p) = self.player_view(lp).map(|p| p.position) {
            let ids = self.released_within_reach(lp, &released, p);
            for id in ids {
                if sedated {
                    if let Some(m) = self.mob_object_mut(lp, id) {
                        bee::set_stay_out_of_hive_countdown(m);
                    }
                } else {
                    self.set_event_ai_target(
                        lp,
                        id,
                        Some(Who::Player),
                        self.server.players.actor_conn(),
                    );
                }
            }
        }
        self.anger_nearby_bees(lp, at);
    }
    /// `BeehiveBlock.useItemOn` with `held` in the acting hand: shears take
    /// the honeycombs and a glass bottle a honey bottle from a full hive
    /// (honey level 5), then the honey level resets and, unless a campfire
    /// smokes the hive, the bees come out angry. True when it took the click.
    pub fn use_beehive(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        held: Option<&ItemStack>,
    ) -> Result<bool> {
        let Some(held) = held else { return Ok(false) };
        let shears = self.stack_shears(lp, held, ability::SHEARS_HARVEST);
        if !shears && &*held.item != "minecraft:glass_bottle" {
            return Ok(false);
        }
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        if !matches!(
            &*self.res.facts().get(state).name,
            "minecraft:beehive" | "minecraft:bee_nest"
        ) {
            return Ok(false);
        }
        let prop = |key: &str| {
            self.common
                .pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get(key).cloned())
        };
        if prop("honey_level").and_then(|v| v.parse::<i32>().ok()) != Some(5) {
            return Ok(false);
        }
        let facing = beehive::facing_step(prop("facing").as_deref());
        let at = lp
            .common
            .pl
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        if shears {
            // dropHoneycomb (harvest/beehive), the shear sound, hurtAndBreak.
            let actor = self.acting_loot_facts(lp);
            for stack in self.interact_loot_at(
                lp,
                "minecraft:harvest/beehive",
                pos,
                state,
                actor,
                Some(held),
            ) {
                self.pop_resource(lp, pos, stack);
            }
            if let Some(at) = at {
                self.server_play_sound("minecraft:block.beehive.shear", at, 1.0, 1.0);
            };
            self.damage_held(lp, 1);
            self.post_block_game_event(lp, "minecraft:shear", pos, self.sculk_actor(), None);
        } else {
            // shrink(1), then the honey bottle in the hand, the inventory or
            // on the ground.
            if let Some(at) = at {
                self.server_play_sound("minecraft:item.bottle.fill", at, 1.0, 1.0);
            };
            self.consume_player_slot(lp, self.common.held_slot(&lp.common), 1);
            let bottle = ItemStack::new("minecraft:honey_bottle", 1);
            if self.common.held(&lp.common).is_none() {
                *self.common.held_mut(&mut lp.common) = Some(bottle);
            } else if let Some(rest) = self.add_stack_to_inventory(lp, bottle)
                && let Some(eye) = self.common.eye_position(&lp.common)
            {
                // `player.drop(stack, false, PREDICTED)`: thrown from below
                // the eyes along the view, with no thrower.
                self.throw_from_eyes(lp, rest, eye, false, false);
            }
            self.post_block_game_event(lp, "minecraft:fluid_pickup", pos, self.sculk_actor(), None);
        }
        self.award_stat(lp, "used", &held.item, 1);
        let smokey = {
            let view = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            beehive::smokey(&view.mob_world_base(&[]), pos)
        };
        let key = (pos[0], pos[1], pos[2]);
        if !smokey
            && matches!(lp.common.lv.world.block_entities.get(&key), Some(BlockEntity::Beehive(h)) if !h.bees.is_empty())
        {
            self.anger_nearby_bees(lp, pos);
        }
        // resetHoneyLevel.
        if let Some(reset) = self.common.with_props(state, &[("honey_level", "0")]) {
            self.level_set(lp, pos, reset)?;
        }
        if !smokey
            && let Some((lease, BlockEntity::Beehive(mut hive))) =
                lp.common.lv.world.block_entities.take(&key)
        {
            // emptyAllLivingFromHive: the bees within 4 blocks of the player
            // go for them.
            let released = hive.release_all(
                pos,
                facing,
                None,
                Release::Emergency,
                &mut GameHive::new(lp, self),
            );
            lp.common
                .lv
                .world
                .block_entities
                .put(lease, BlockEntity::Beehive(hive));
            if let Some(p) = self.player_view(lp).map(|p| p.position) {
                let ids = self.released_within_reach(lp, &released, p);
                for id in ids {
                    self.set_event_ai_target(
                        lp,
                        id,
                        Some(Who::Player),
                        self.server.players.actor_conn(),
                    );
                }
            }
        }
        // ServerPlayerGameMode.useItemOn: the action was consumed.
        self.trigger_block(lp, "minecraft:item_used_on_block", pos, held);
        Ok(true)
    }
    /// `BeehiveBlock.angerNearbyBees`: bees within 8 blocks (6 up and down)
    /// without a target go for a random player in the same box, the window's
    /// own or a guest (`None` is the window's player).
    pub(in crate::game::server_side) fn anger_nearby_bees(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [i32; 3],
    ) {
        let min = Vec3::new(
            f64::from(at[0]) - 8.0,
            f64::from(at[1]) - 6.0,
            f64::from(at[2]) - 8.0,
        );
        let area = Aabb::new(min, Vec3::new(min.x + 17.0, min.y + 13.0, min.z + 17.0));
        let mut players: Vec<Option<u32>> = Vec::new();
        if self
            .player_view(lp)
            .is_some_and(|p| p.bounds.intersects(area))
        {
            players.push(None);
        }
        if let Some(host) = self.server.lan.as_ref() {
            let level = lp.lv.hub_level();
            let records = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            players.extend(
                host.hub
                    .guests
                    .iter()
                    .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
                    .filter(|g| {
                        host.hub.here(level, g) && g.loaded && !g.body.death.dead && !g.is_fake()
                    })
                    .filter(|g| g.bounds().intersects(area))
                    .map(|g| Some(g.conn)),
            );
        }
        if players.is_empty() {
            return;
        }
        let lv = &lp.common.lv;
        let bees: Vec<u32> = lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, m)| {
                let base = lv.store.base(key)?;
                (m.species() == sunrise_sim::mobs::Species::Bee
                    && !base.is_removed()
                    && m.bounds(base).intersects(area)
                    && m.ai.target.is_none())
                .then(|| base.id.get())
            })
            .collect();
        for id in bees {
            // Util.getRandom over the players.
            let pick = lp
                .common
                .lv
                .world
                .random
                .get_mut()
                .next_int_bound(players.len() as i32)
                .unwrap_or(0) as usize;
            self.set_event_ai_target(lp, id, Some(Who::Player), players[pick]);
        }
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_abilities::ItemAbilitiesGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
