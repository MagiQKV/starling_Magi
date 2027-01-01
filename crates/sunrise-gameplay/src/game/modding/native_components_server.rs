use crate::game::ServerGame;
use sunrise_core::random::LegacyRandom;
use sunrise_items::items::ItemStack;

impl ServerGame<'_> {
    pub(in crate::game) fn server_item_combat_actor(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        actor: mod_api::LivingRef,
    ) -> Option<(bool, bool, f64, bool)> {
        use super::commands::Target;
        let target = self.server_living_read_target(lp, actor)?;
        Some(match target {
            Target::Player => {
                let p = lp.common.pl.player.as_ref()?;
                (true, lp.common.pl.creative, p.fall_distance, p.fall_flying)
            }
            Target::Guest(conn) => {
                let players = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                let guest = sunrise_sim::lan::GuestRead::of(self.command_guest(conn)?, &players)?;
                let p = guest.body.body.motion()?;
                (true, guest.creative(), p.fall_distance, p.fall_flying)
            }
            Target::Mob(id) => {
                let key = super::native_mob_refs::mob_key(lp, id)?;
                let base = lp.common.lv.store.base(key).filter(|b| !b.is_removed())?;
                let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)?;
                (false, false, base.fall_distance, synced.fall_flying())
            }
            Target::Stand(_) | Target::Dragon(_) => (false, false, 0.0, false),
            _ => return None,
        })
    }

    /// `ItemStack.hurtAndBreak(amount, level, player, onBreak)` on a stack nobody wears: the
    /// stack after the wear, None once it broke away. A named player is checked as the other
    /// player reads check it (`player_handle_view`) and must be in `level`, so the wear and its
    /// random draws stay in the level in place; the player is then swapped in for the wear
    /// (their infinite materials, their durability trigger) without changing levels. Refused
    /// off the server, for another level than the one in place, or for a player who is not
    /// here or is in another level.
    pub(in crate::game) fn item_stack_hurt_and_break(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        level: mod_api::LevelRef,
        amount: i32,
        player: Option<mod_api::PlayerRef>,
    ) -> Result<Option<ItemStack>, mod_api::StackWriteError> {
        use super::commands::Target;
        use super::durability::Wearer;
        use mod_api::StackWriteError::Unavailable;
        if !self.common.is_logical_server()
            || level.dimension() != lp.common.lv.dim().key()
            || self.native_level_world(lp, level).is_none()
        {
            return Err(Unavailable);
        }
        let (worn, _broken) = match player {
            None => self.damage_stack_worn(lp, stack, amount, Wearer::Nobody),
            Some(player) => {
                self.player_handle_view(lp, player).ok_or(Unavailable)?;
                let body = self.server_player_body(lp, player).ok_or(Unavailable)?;
                let target = self
                    .native_entity_target(lp, body.entity())
                    .ok_or(Unavailable)?;
                let here = match target {
                    Target::Player => self.acting_in_level_in_place(lp),
                    Target::Guest(conn) => self
                        .server
                        .lan
                        .as_ref()
                        .and_then(|lan| lan.hub.guest(conn))
                        .is_some_and(|guest| {
                            sunrise_gameplay_common::game::Dim::try_from_id(&guest.dimension)
                                == Some(lp.common.lv.dim())
                        }),
                    _ => false,
                };
                if !here {
                    return Err(Unavailable);
                }
                self.for_player(lp, target, |game, lp| {
                    game.damage_stack_worn(lp, stack, amount, Wearer::Player)
                })
                .ok_or(Unavailable)?
            }
        };
        Ok(worn)
    }

    /// Read-only `EnchantmentHelper.modifyKnockback` on copies of level and victim RNGs (refuses parked or RNG-less victims).
    pub(in crate::game) fn item_resource_modify_knockback(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        victim: mod_api::EntityRef,
        damage_type: &str,
        direct: Option<mod_api::EntityRef>,
        causing: Option<mod_api::EntityRef>,
        base: f32,
    ) -> Option<f32> {
        if !self.common.is_logical_server() {
            return None;
        }
        let items = server_world_items!(self);
        items.get(&stack.item)?;
        // Distinguish current-level, stale (absent), and parked handles so parked sources refuse the read.
        enum Reach {
            Here,
            Absent,
            Parked,
        }
        let reach = |entity: mod_api::EntityRef| -> Option<Reach> {
            let dimension = lp.common.lv.dim().key();
            match self.resolve_server_entity_in(lp, entity, dimension) {
                Err(mod_api::EntityReadError::Stale) => Some(Reach::Absent),
                Err(_) => Some(Reach::Parked),
                Ok((_, Some(resident))) => Some(if resident.dim.key() == dimension {
                    Reach::Here
                } else {
                    Reach::Parked
                }),
                Ok((_, None)) => {
                    let here = self.entity_level(lp, entity)?.dimension() == dimension;
                    Some(if here { Reach::Here } else { Reach::Parked })
                }
            }
        };
        if !matches!(reach(victim), Some(Reach::Here)) {
            return None;
        }
        self.common.health_resources.damage.id(damage_type)?;
        let resolve = |entity: Option<mod_api::EntityRef>| -> Option<Option<mod_api::EntityRef>> {
            match entity {
                None => Some(None),
                Some(entity) => match reach(entity)? {
                    Reach::Here => Some(Some(entity)),
                    Reach::Absent => Some(None),
                    Reach::Parked => None,
                },
            }
        };
        let direct = resolve(direct)?;
        let causing = resolve(causing)?.or(direct);
        // `DamageSource.isDirect`: the direct entity is the causing one.
        let is_direct = direct.map(|e| e.id()) == causing.map(|e| e.id());
        let at = sunrise_gameplay_common::game::SideGame::at_ref(self, lp);
        let this = self.entity_kind(lp, victim)?.id(&at)?;
        let kind = |entity: Option<mod_api::EntityRef>| {
            entity.and_then(|e| self.entity_kind(lp, e)?.id(&at))
        };
        let direct_kind = kind(direct);
        let causing_kind = kind(causing);
        let motion = |entity: Option<mod_api::EntityRef>| {
            let id = i32::try_from(entity?.id().get()).ok()?;
            self.enchantment_actor(lp, id)?.motion
        };
        let clocks = self.common.ui.clocks.loot_values();
        let ctx = sunrise_items::enchant::EffectContext {
            this: Some(this.as_str()),
            attacker: causing_kind.as_deref(),
            direct_attacker: direct_kind.as_deref(),
            is_direct,
            damage_type: Some(damage_type),
            items: Some(items),
            this_motion: motion(Some(victim)),
            attacker_motion: motion(causing),
            direct_motion: motion(direct),
            clocks: Some(&clocks),
            ..Default::default()
        };
        let effective = self.common.item_combat_stack(stack);
        let levels = effective.all_enchantments();
        let world_random = lp.common.lv.world.random.get();
        let mut level_random =
            LegacyRandom::from((world_random.state(), world_random.cached_gaussian()));
        // Refuse entities without a stored `Entity.random` instead of borrowing the level's.
        let mut victim_random = self.damage_victim_random_copy(lp, victim.id().get())?;
        Some(self.item_enchantments().modify_entity_value(
            &levels,
            "minecraft:knockback",
            &ctx,
            &mut level_random,
            &mut victim_random,
            base,
        ))
    }

    /// Roll through the game's enchantment registry and the active level's random source.
    pub(in crate::game) fn item_resource_enchant_randomly(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        level: mod_api::LevelRef,
        power: i32,
        pool: &mod_api::Identifier,
    ) -> Result<Option<ItemStack>, mod_api::StackWriteError> {
        if level.dimension() != lp.common.lv.dim().key()
            || self.native_level_world(lp, level).is_none()
        {
            return Ok(None);
        }
        let items = server_world_items!(self);
        let enchantments = std::sync::Arc::clone(self.item_enchantments());
        let pool = enchantments.tag(&pool.to_string());
        if pool.is_empty() {
            return Ok(None);
        }
        let value = enchantments.enchantable_of(stack);
        let picked = enchantments.select_with_value(
            items,
            lp.common.lv.world.random.get_mut(),
            &stack.item,
            power,
            pool,
            value,
        );
        Ok(sunrise_sim::stations::apply_enchantment_list(stack, picked))
    }

    /// `EnchantmentHelper.modifyDurabilityToRepairFromXp` for `stack` and `points`, by the world's
    /// enchantment definitions, drawing from the active level's random as Mending's repair does,
    /// behind `ItemResource::durability_to_repair_from_xp`. API @API:item_components@.
    pub(in crate::game) fn item_resource_durability_to_repair_from_xp(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        points: i32,
    ) -> u32 {
        let clocks = self.common.ui.clocks.loot_values();
        super::enchant_effects::repair_from_xp(
            &server_world_stations!(self).enchantments,
            Some(server_world_items!(self)),
            stack,
            points,
            lp.common.lv.world.random.get_mut(),
            &clocks,
        )
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;
