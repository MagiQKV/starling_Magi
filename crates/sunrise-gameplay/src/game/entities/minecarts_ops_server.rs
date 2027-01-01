//! Server-side minecart operations split from common `minecarts.rs`, `minecarts/hit.rs`, and `minecarts/save_lending.rs`.
use crate::game::ServerGame;
use crate::game::deflect::with_flag;
use crate::game::minecarts_server::CartHit;
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_game_data::sound_source::BLOCKS;
use sunrise_gameplay_common::game::minecarts::{
    CART_KEY_Y, CartKind, Minecart, TNT_PRIME_EVENT, cart_is_destroyed, display_offset,
};
use sunrise_gameplay_common::game::resident_memory::{
    is_destroying_vehicle, is_preparing_vehicle_removal,
};
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_gameplay_common::game::transactions::SaveGateLease;
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
use sunrise_sim::store::{
    base::{BaseFlags, SHARED_FLAG_ON_FIRE},
    classes_generated::{
        AbstractMinecartC, EntityC, MinecartCommandBlockC, MinecartFurnaceC, VehicleEntityC,
    },
    entity_store::{FamilyBody, ServerEdit},
    key::EntityKey,
    occupant::ServerOccupant,
    riding::RideRefusal,
    synced::types::{SlotBlockState, SlotComponent},
};

/// `MinecartCommandBlock.onSyncedDataUpdated` for `DATA_ID_LAST_OUTPUT`: the synched output becomes the block's last output.
pub(crate) fn command_cart_sync_last_output(
    edit: &mut ServerEdit<'_>,
    bodies: &mut LevelBodies,
    at: ServerOccupant,
) {
    let Some(output) = at
        .entity_key()
        .and_then(|key| edit.body(key))
        .and_then(FamilyBody::minecart_output)
        .cloned()
    else {
        return;
    };
    if let Some(cart) = command_cart_mut(edit, bodies, at) {
        cart.synced_output = (output != SlotComponent::default()).then_some(output.0);
        cart.command.last_output = cart.synced_output.as_ref().map(|tag| {
            sunrise_game_data::scoreboard::comp_text(&sunrise_game_data::scoreboard::tag_to_json(
                tag,
            ))
        });
    }
}

/// `MinecartCommandBlock.onSyncedDataUpdated` for `DATA_ID_COMMAND_NAME`: the synched command becomes the block's command.
pub(crate) fn command_cart_sync_command(
    edit: &mut ServerEdit<'_>,
    bodies: &mut LevelBodies,
    at: ServerOccupant,
) {
    let Some(command) = at
        .entity_key()
        .and_then(|key| edit.body(key))
        .and_then(FamilyBody::minecart_command)
        .map(str::to_owned)
    else {
        return;
    };
    if let Some(cart) = command_cart_mut(edit, bodies, at) {
        cart.command.set_command(&command);
        cart.synced_command = command;
    }
}

fn command_cart_mut<'b>(
    edit: &ServerEdit<'_>,
    bodies: &'b mut LevelBodies,
    at: ServerOccupant,
) -> Option<&'b mut Minecart> {
    let key = at.entity_key()?;
    edit.store().base(key)?;
    bodies
        .carts
        .get_mut(key)
        .filter(|cart| cart.kind == CartKind::CommandBlock)
}

/// Writes the synced slots of the cart `key` from its row, then drains the effect latches the writes set.
fn write_cart_slots(
    edit: &mut ServerEdit<'_>,
    bodies: &mut LevelBodies,
    key: EntityKey,
    display: Option<SlotBlockState>,
) {
    let at = ServerOccupant::Entity(key);
    let Some(c) = bodies.carts.get(key) else {
        return;
    };
    let is_command = c.kind == CartKind::CommandBlock;
    let on_fire = edit
        .base(key)
        .is_some_and(|b| b.fire_ticks > 0 || b.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
    if let Some(mut synced) = edit.synced(at) {
        if let Some(mut view) = synced.view::<EntityC>() {
            let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
            let _ = view.set(
                EntityC::DATA_SHARED_FLAGS_ID,
                with_flag(shared, SHARED_FLAG_ON_FIRE as i8, on_fire),
            );
            let _ = view.set(EntityC::DATA_TICKS_FROZEN, c.ticks_frozen);
            let _ = view.set(EntityC::DATA_NO_GRAVITY, c.no_gravity);
        }
        if let Some(mut view) = synced.view::<VehicleEntityC>() {
            let _ = view.set(VehicleEntityC::DATA_ID_HURT, c.hurt_time);
            let _ = view.set(VehicleEntityC::DATA_ID_HURTDIR, c.hurt_dir);
            let _ = view.set(VehicleEntityC::DATA_ID_DAMAGE, c.damage);
        }
        if let Some(mut view) = synced.view::<AbstractMinecartC>() {
            let _ = view.set(AbstractMinecartC::DATA_ID_CUSTOM_DISPLAY_BLOCK, display);
            let _ = view.set(
                AbstractMinecartC::DATA_ID_DISPLAY_OFFSET,
                display_offset(c) as i32,
            );
        }
        if let Some(mut view) = synced.view::<MinecartFurnaceC>() {
            let _ = view.set(MinecartFurnaceC::DATA_ID_FUEL, c.fuel > 0);
        }
        if let Some(mut view) = synced.view::<MinecartCommandBlockC>() {
            let _ = view.set(
                MinecartCommandBlockC::DATA_ID_COMMAND_NAME,
                c.command.command.clone(),
            );
            let _ = view.set(
                MinecartCommandBlockC::DATA_ID_LAST_OUTPUT,
                c.synced_output
                    .clone()
                    .map_or_else(SlotComponent::default, SlotComponent),
            );
        }
    }
    if is_command {
        crate::game::server_side::creatures_server::borrowed_tick::drain_effect_latches(
            edit, bodies, at,
        );
    }
}

impl ServerGame<'_> {
    /// Mirrors the cart `key`'s row into its synced slots, the command cart's effects included; unchanged values write nothing.
    pub(in crate::game) fn sync_cart_slots(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let display = lp
            .common
            .lv
            .bodies
            .carts
            .get(key)
            .and_then(|c| c.custom_display.as_ref())
            .and_then(|tag| self.state_from_nbt(tag))
            .map(|state| SlotBlockState(state.0 as i32));
        self.edit_server_with_bodies(lp, |edit, bodies| {
            write_cart_slots(edit, bodies, key, display);
        });
    }

    /// Runs `work` on a copy of the cart `key`'s body and stores the copy back, as the tick does.
    #[inline(always)]
    fn with_cart_body<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        work: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn, &mut Minecart) -> R,
    ) -> Option<R> {
        let _save_lease = SaveGateLease::enter();
        let mut cart = lp.common.lv.bodies.carts.get(key)?.clone();
        let result = work(self, lp, &mut cart);
        self.common.store_cart_back(&mut lp.common, key, cart);
        Some(result)
    }
    /// `getDismountLocationForPassenger`: beside the cart's motion direction,
    /// else on top.
    pub(in crate::game) fn dismount_cart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some((id, position)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| (base.id.get(), base.position()))
        else {
            return;
        };
        if self.server_acting_vehicle_id(lp) == Some(id)
            && self.stop_acting_riding(lp, false) == Err(RideRefusal::Vetoed)
        {
            return;
        }
        if self.dismount_in_portal(lp, position) {
            return;
        }
        let target = self.cart_player_dismount_target(lp, key);
        let from = lp.common.pl.player.as_ref().map(|player| player.position);
        if let Some(p) = lp.common.pl.player.as_mut() {
            p.position = target;
            p.velocity = Vec3::ZERO;
        }
        super::minecarts_server::section_steps::tell_player(
            lp,
            self,
            from.map(|from| (from, target)),
        );
    }

    /// The slots of the cart `id`, for a command: `getChestVehicleItem` and
    /// `setChestVehicleItem` first unpack its loot table with no player, so
    /// no `player_generates_container_loot` fires later. While its menu is
    /// open the live slots are the placeholder copy (`open_cart_container`).
    pub fn edit_cart_slots<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        edit: impl FnOnce(&mut Vec<Option<ItemStack>>) -> R,
    ) -> Option<R> {
        let key = lp
            .common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
            .filter(|&key| lp.common.lv.bodies.carts.contains(key))?;
        self.unpack_loot(
            lp,
            sunrise_gameplay_common::game::container_loot_level::LootTarget::Cart(id),
            None,
        );
        match lp
            .common
            .lv
            .world
            .block_entities
            .get_mut(&(i32::MAX - 15, CART_KEY_Y, id as i32))
        {
            Some(BlockEntity::Chest(open)) => Some(edit(open)),
            _ => lp
                .common
                .lv
                .bodies
                .carts
                .get_mut(key)
                .map(|c| edit(&mut c.items)),
        }
    }

    /// `Containers.dropContents`: spill a vehicle's inventory from the entity
    /// position `at`: each slot (an empty one too) from a spot in its block,
    /// in pieces of 10 to 30 with the level random's scatter, no pickup
    /// delay. `AbstractChestBoat.remove` and `AbstractMinecartContainer.remove`
    /// spill this way for a destroying removal (kill or discard), and
    /// `chestVehicleDestroyed` again for the emptied container.
    pub(in crate::game) fn drop_vehicle_contents(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        items: &[Option<ItemStack>],
    ) {
        for stack in items {
            let count = stack.as_ref().map_or(0, |s| s.count);
            let pieces = sunrise_world::level::removal::drop_item_stack_at(
                lp.common.lv.world.random.get_mut(),
                at,
                count,
            );
            if let Some(stack) = stack {
                for piece in pieces {
                    let piece_stack = ItemStack {
                        count: piece.count,
                        ..stack.clone()
                    };
                    self.spawn_item(lp, piece_stack, piece.pos, piece.motion, 0);
                }
            }
        }
    }

    /// `MinecartTNT.primeFuse`: fuse 80, then `Level.broadcastEntityEvent`
    /// (`EntityEvent.TNT_PRIME`, 70) and, unless the cart is silent,
    /// `SoundEvents.TNT_PRIMED` on `SoundSource.BLOCKS`. A client that
    /// receives 70 only sets the fuse (`handleEntityEvent`).
    pub(in crate::game) fn prime_cart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        c: &mut Minecart,
    ) {
        if !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::TNT_EXPLODES)
        {
            return;
        }
        let Some((id, position)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| (base.id.get(), base.position()))
        else {
            return;
        };
        c.fuse = 80;
        let at = [position.x, position.y, position.z];
        self.lan_entity_event(lp, id as i32, TNT_PRIME_EVENT, at);
        if !self.entity_silent(lp, id) {
            self.server_play_sound_on(BLOCKS, "minecraft:entity.tnt.primed", at, 1.0, 1.0);
        }
    }

    /// `VehicleEntity.hurtServer`: shake, add the damage, break past 40 (at
    /// once for creative players); TNT minecarts prime instead when moving
    /// or hurt by fire or an explosion (`damageSourceIgnitesTnt`).
    pub fn hurt_cart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        damage: f32,
        creative: bool,
        fire: bool,
        hit: CartHit,
    ) {
        self.hurt_cart_result(lp, key, damage, creative, fire, hit);
    }

    /// `VehicleEntity.destroy(level, dropItem)`: the cart's item, carrying the
    /// vehicle's `CustomName` as `DataComponents.CUSTOM_NAME`.
    pub(in crate::game) fn cart_drop(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        kind: CartKind,
        id: u32,
    ) -> ItemStack {
        let mut stack = ItemStack::new(kind.item(), 1);
        if let Some(name) = self
            .common
            .persist_raw(&lp.common, id)
            .and_then(|raw| raw.get("CustomName"))
        {
            let text = sunrise_sim::entity_nbt::name_text(name);
            stack.data_mut().custom_name = Some(sunrise_game_data::scoreboard::component_tag(
                &text.component(),
            ));
        }
        stack
    }

    /// `chestVehicleDestroyed`'s `angerNearbyPiglins`, for a container cart
    /// (`AbstractMinecartContainer`) that the hit's direct entity, a player,
    /// broke.
    pub(in crate::game) fn cart_destroy_angers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hit: CartHit,
        kind: CartKind,
    ) {
        if hit.by_player && kind.slots() > 0 {
            self.anger_piglins(lp, true);
        }
    }

    /// Accepted damage is distinct from survival, destruction, or TNT priming.
    pub fn hurt_cart_result(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        mut damage: f32,
        creative: bool,
        fire: bool,
        hit: CartHit,
    ) -> bool {
        let Some(id) = lp.common.lv.store.base(key).map(|base| base.id.get()) else {
            return false;
        };
        let target = crate::game::commands::Target::Cart(id);
        if is_destroying_vehicle(&lp.common.lv.store, &lp.common.lv.persist, &target)
            || is_preparing_vehicle_removal(&lp.common.lv.store, &lp.common.lv.persist, &target)
        {
            return false;
        }
        let Some(kind) = lp.common.lv.bodies.carts.get(key).map(|c| c.kind) else {
            return false;
        };
        let mut cancel = false;
        self.native_vehicle_damage(lp, kind.id(), &mut damage, &mut cancel);
        if cancel {
            return false;
        }
        if !lp.common.lv.bodies.carts.contains(key)
            || lp.common.lv.persist.contains_removal(&target)
        {
            return true;
        }
        let destroyed = lp.common.lv.bodies.carts.get_mut(key).map(|c| {
            c.hurt_dir = -c.hurt_dir;
            c.hurt_time = 10;
            c.damage += damage * 10.0;
            // MinecartTNT.shouldSourceDestroy: fire and explosions ignite a TNT cart at any damage.
            cart_is_destroyed(creative, c.damage, fire && c.kind == CartKind::Tnt)
        });
        let Some(destroyed) = destroyed else {
            return true;
        };
        self.sync_cart_slots(lp, key);
        // VehicleEntity.hurtServer: `gameEvent(ENTITY_DAMAGE, source.getEntity())`.
        let Some(hurt_at) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| base.position().components())
        else {
            return true;
        };
        self.entity_event_by(lp, "minecraft:entity_damage", hurt_at, hit.by);
        // A `vanilla_game_event` hook may have removed carts: find this one again.
        if !lp.common.lv.bodies.carts.contains(key)
            || lp.common.lv.persist.contains_removal(&target)
        {
            return true;
        }
        if destroyed {
            let Some((at, velocity)) = lp
                .common
                .lv
                .store
                .base(key)
                .map(|base| (base.position().components(), base.velocity))
            else {
                return true;
            };
            let speed = velocity.x * velocity.x + velocity.z * velocity.z;
            let tnt_prime = kind == CartKind::Tnt && (fire || speed >= f64::from(0.01f32));
            if tnt_prime {
                self.with_cart_body(lp, key, |game, lp, c| {
                    // MinecartTNT.destroy: prime instead of breaking.
                    if c.fuse < 0 {
                        game.prime_cart(lp, key, c);
                        c.fuse = lp.common.lv.store.random_mut(key).map_or(0, |random| {
                            random.next_int_bound(20).unwrap_or(0)
                                + random.next_int_bound(20).unwrap_or(0)
                        });
                    }
                });
            } else {
                self.native_vehicle_destroy(lp, kind.id(), at);
                if !lp.common.lv.bodies.carts.contains(key)
                    || lp.common.lv.persist.contains_removal(&target)
                {
                    return true;
                }
                let Some(slots) = lp.common.lv.bodies.carts.get(key).map(|c| c.items.len()) else {
                    return true;
                };
                let _save_lease = SaveGateLease::enter();
                if self.kill_vehicle_object(lp, target) && !creative {
                    self.entity_killed_event(lp, at, false);
                    if self
                        .common
                        .ui
                        .rules
                        .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS)
                    {
                        self.spawn_item_own(lp, self.cart_drop(lp, kind, id), at, 10);
                        self.drop_vehicle_contents(lp, at, &vec![None; slots]);
                        // ...and angers the piglins that see the player who broke it.
                        self.cart_destroy_angers(lp, hit, kind);
                    }
                }
            }
        }
        true
    }
}

use sunrise_gameplay_common::game::minecarts::CartDismountGameExt as _;
