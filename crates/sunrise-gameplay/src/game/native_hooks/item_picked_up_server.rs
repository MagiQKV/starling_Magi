use super::*;
use crate::game::server_side::acting_state::entity_key_of;
use sunrise_sim::entities::ItemEntity;
use sunrise_sim::store::key::EntityKey;

/// Whose turn a pickup runs in: the player in place, or a guest by connection.
#[derive(Clone, Copy)]
enum PickupActor {
    Here,
    Guest(u32),
}

fn item_entity_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    entity_key_of(lp, id).filter(|&key| lp.common.lv.bodies.items.contains(key))
}

fn live_item(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> Option<&ItemEntity> {
    lp.common
        .lv
        .store
        .base(key)
        .filter(|base| !base.is_removed())?;
    lp.common.lv.bodies.items.get(key)
}

impl crate::game::ServerGame<'_> {
    /// `item_picked_up` for the acting player touching the item entity
    /// `item`: the mods' answer, `Default` when no mod listens.
    pub(in crate::game) fn native_pickup_answer(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        item: u32,
    ) -> TriState {
        let mut can_pickup = TriState::Default;
        if mod_api::__private::listened(mod_api::HookId::ItemPickedUp)
            && let Some(item) = self.native_item_handle(item)
        {
            let player = self.native_acting_id(lp);
            self.native_item_picked_up(lp, player, item, &mut can_pickup);
        }
        can_pickup
    }

    /// `Inventory.add` of the ground `stack` the acting player picks up: what
    /// did not fit. An empty stack inserts nothing (`Inventory.add(EMPTY) == false`).
    /// A player with infinite materials (creative) takes all of a non-empty stack.
    pub(in crate::game) fn native_pickup_insert(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) -> Option<ItemStack> {
        if stack.count == 0 || &*stack.item == "minecraft:air" {
            return Some(stack.clone());
        }
        let rest = self.add_stack_to_inventory(lp, stack.clone());
        rest.filter(|_| !lp.common.pl.creative)
    }

    /// `item_picked_up_post` for the acting player, who took all or part of
    /// `original` from the item entity `item`, leaving `remaining` (`None`
    /// when all of it went in): the remainder after listener edits.
    pub(in crate::game) fn native_pickup_post(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        item: u32,
        original: &ItemStack,
        mut remaining: Option<ItemStack>,
    ) -> Option<ItemStack> {
        if mod_api::__private::listened(mod_api::HookId::ItemPickedUpPost)
            && let Some(item) = self.native_item_handle(item)
        {
            let player = self.native_acting_id(lp);
            self.native_item_picked_up_post(lp, player, item, original, &mut remaining);
        }
        remaining
    }

    /// Runs `ItemEntity.playerTouch` for guest `conn` touching resident item `item_id` and records takes.
    pub(in crate::game) fn native_guest_pickup(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        item_id: u32,
        player: [i32; 4],
        taken: &mut Vec<(u32, u32)>,
    ) {
        self.native_touch_item_entity(lp, PickupActor::Guest(conn), item_id, taken, player);
    }

    /// `ItemEntity.playerTouch` now, for the player in place (the host's own, or the guest whose
    /// turn it is), on the resident item `id`: the pickup the pass runs, with its hooks, its
    /// statistic and its take animation. The count the inventory took.
    pub(in crate::game) fn native_touch_item_now(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> u32 {
        let Some(key) = item_entity_key(lp, id) else {
            return 0;
        };
        let Some(before) = lp
            .common
            .lv
            .bodies
            .items
            .get(key)
            .map(|item| item.stack.count)
        else {
            return 0;
        };
        if let Some(conn) = self.server.players.actor_conn() {
            let Some(host) = self.server.lan.as_ref() else {
                return 0;
            };
            let Some(guest) = host
                .hub
                .guests
                .connection_index(conn)
                .map(|gi| &host.hub.guests[gi])
            else {
                return 0;
            };
            let position = {
                use sunrise_sim::lan::PlayerBodies as _;
                let players = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                players
                    .body_view(guest.player)
                    .expect(crate::game::server_side::lan_crafting::NO_RECORD)
                    .body
                    .position()
            };
            let (collector, uuid) = (
                guest.entity_id,
                sunrise_sim::lan::playerdata::uuid_ints(guest.uuid),
            );
            let mut taken = Vec::new();
            self.native_guest_pickup(lp, conn, id, uuid, &mut taken);
            if let Some(host) = self.server.lan.as_ref() {
                let players = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                let level = lp.lv.hub_level();
                for &(item, count) in &taken {
                    host.hub.take_item(
                        level,
                        item as i32,
                        collector,
                        count as i32,
                        position,
                        &players,
                    );
                }
            }
            return taken.iter().map(|&(_, count)| count).sum();
        }
        if lp.common.pl.player.is_none() {
            return 0;
        }
        let own = self.common.level.ensure_player_uuid();
        self.native_touch_item_entity(lp, PickupActor::Here, id, &mut Vec::new(), own);
        let after = lp
            .common
            .lv
            .bodies
            .items
            .get(key)
            .map_or(0, |item| item.stack.count);
        before.saturating_sub(after)
    }

    fn as_pickup_actor<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        actor: PickupActor,
        run: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> Option<R> {
        match actor {
            PickupActor::Here => Some(run(self, lp)),
            PickupActor::Guest(conn) => self.as_player_here(lp, conn, run),
        }
    }

    /// Unified `ItemEntity.playerTouch` sequence shared by host-player and guest
    /// pickups (matching NeoForge `ItemEntityPickupEvent.Pre` and `Post`).
    fn native_touch_item_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        actor: PickupActor,
        id: u32,
        taken: &mut Vec<(u32, u32)>,
        player: [i32; 4],
    ) {
        let listens_pre = mod_api::__private::listened(mod_api::HookId::ItemPickedUp);
        let Some(key) = item_entity_key(lp, id) else {
            return;
        };
        let Some(item) = live_item(lp, key) else {
            return;
        };
        if !listens_pre
            && !Self::pickup_decision(item.pickup_delay, item.target, player, TriState::Default)
        {
            return;
        }
        let (captured, stack_revision) = (item.stack.clone(), item.stack_revision);

        let answer = if listens_pre {
            let Some(answer) =
                self.as_pickup_actor(lp, actor, |game, lp| game.native_pickup_answer(lp, id))
            else {
                return;
            };
            if live_item(lp, key).is_none() {
                return;
            }
            answer
        } else {
            TriState::Default
        };

        let Some(live) = live_item(lp, key) else {
            return;
        };
        if !Self::pickup_decision(live.pickup_delay, live.target, player, answer) {
            return;
        }

        let stack_replaced =
            listens_pre && (live.stack_revision != stack_revision || live.stack != captured);
        let thrower = live.thrower;
        let before = captured.count;
        let kind = captured.item.clone();
        let Some(rest) = self.as_pickup_actor(lp, actor, |game, lp| {
            game.native_pickup_insert(lp, &captured)
        }) else {
            return;
        };
        if matches!(&rest, Some(r) if r.count >= before) {
            return;
        }

        let listens_post = mod_api::__private::listened(mod_api::HookId::ItemPickedUpPost);
        let mut post_changed = false;
        let remaining = if listens_post {
            if !stack_replaced {
                let during = rest.clone().unwrap_or_else(|| {
                    let mut empty = captured.clone();
                    empty.count = 0;
                    empty
                });
                if let Some(item) = lp.common.lv.bodies.items.get_mut(key) {
                    item.stack = during;
                }
                self.sync_item_slots(lp, key, true);
            }
            let rest_before = rest.clone();
            // A refused turn heard nothing: what `Inventory.add` left stays the remainder.
            let told = self
                .as_pickup_actor(lp, actor, |game, lp| {
                    game.native_pickup_post(lp, id, &captured, rest)
                })
                .unwrap_or_else(|| rest_before.clone());
            if live_item(lp, key).is_none() {
                let left = told.as_ref().filter(|s| s.count > 0);
                let count = before.saturating_sub(left.map_or(0, |s| s.count));
                if count > 0 {
                    self.record_item_pickup(
                        lp,
                        actor,
                        &kind,
                        count,
                        left.unwrap_or(&captured),
                        thrower,
                    );
                }
                return;
            }
            post_changed = told != rest_before;
            told
        } else {
            rest
        };

        let remaining = remaining.filter(|s| s.count > 0 && &*s.item != "minecraft:air");
        let Some(rem) = remaining else {
            self.record_item_pickup(lp, actor, &kind, before, &captured, thrower);
            let keeps_replacement = live_item(lp, key).map(|item| {
                stack_replaced
                    && !post_changed
                    && item.stack.count > 0
                    && &*item.stack.item != "minecraft:air"
            });
            let mut amount = before;
            match keeps_replacement {
                Some(true) => amount = 0,
                Some(false) => {
                    self.remove_dropped(lp, key);
                }
                None => {}
            }
            taken.push((id, amount));
            return;
        };

        if (!stack_replaced && !listens_post) || post_changed {
            if let Some(item) = lp.common.lv.bodies.items.get_mut(key) {
                item.stack = rem.clone();
            }
            self.sync_item_slots(lp, key, true);
        }
        let taken_count = before.saturating_sub(rem.count);
        if taken_count > 0 {
            self.record_item_pickup(lp, actor, &kind, taken_count, &rem, thrower);
            taken.push((id, taken_count));
        }
    }

    fn record_item_pickup(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        actor: PickupActor,
        kind: &str,
        count: u32,
        picked: &ItemStack,
        thrower: Option<[i32; 4]>,
    ) {
        let _ = self.as_pickup_actor(lp, actor, |game, lp| {
            game.award_stat(lp, "picked_up", kind, count as i32);
            if let Some(thrower) = thrower {
                game.trigger_thrown_picked_up_by_player(lp, picked, thrower);
            }
        });
    }

    /// `ItemEntity.playerTouch`'s rule for `player`: exactly zero pickup delay
    /// and no target or `player` as the target. NeoForge's `Pre` can veto this
    /// touch or override both conditions, without changing the delay.
    pub(in crate::game) fn pickup_decision(
        pickup_delay: i32,
        target: Option<[i32; 4]>,
        player: [i32; 4],
        answer: TriState,
    ) -> bool {
        answer.or(pickup_delay == 0 && target.is_none_or(|t| t == player))
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;
