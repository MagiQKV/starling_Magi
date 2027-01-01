use super::*;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;

impl crate::game::ServerGame<'_> {
    pub fn projectile_attack(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        shot: u32,
        p: &Projectile,
    ) -> Attack {
        let mut attack = match p.owner {
            Some(Who::Player) => self
                .player_entity_id_by_connection(lp, p.guest)
                .or(lp.pl.combat.0.enchantment_projectile_attacker)
                .map_or_else(Attack::default, |entity| self.attack_of(lp, entity)),
            Some(Who::Mob(entity)) => self.attack_of(lp, entity as i32),
            None => Attack::default(),
        };
        self.set_projectile_attack(&mut attack, shot, p);
        attack
    }

    pub(in crate::game) fn set_projectile_attack(
        &self,
        attack: &mut Attack,
        shot: u32,
        p: &Projectile,
    ) {
        sunrise_gameplay_common::game::CommonGame::set_projectile_source(attack, shot, p);
        let weapon = p
            .arrow
            .as_ref()
            .and_then(|arrow| arrow.fired_from_weapon.as_ref());
        self.set_projectile_weapon(attack, weapon);
    }
    pub(in crate::game) fn set_projectile_weapon(
        &self,
        attack: &mut Attack,
        weapon: Option<&ItemStack>,
    ) {
        if mod_api::__private::listened(mod_api::HookId::LivingIncomingDamage)
            || mod_api::__private::listened(mod_api::HookId::LivingDeath)
            || mod_api::__private::listened(mod_api::HookId::LootDrops)
            || weapon.is_some_and(|stack| {
                server_world_stations!(self)
                    .enchantments
                    .has_component(stack, "minecraft:armor_effectiveness")
            })
        {
            attack.projectile_weapon = weapon.cloned();
        }
    }
    /// A shot's velocity from the store, which still holds it while `tick_projectile_turn` has its body extracted.
    fn shot_velocity(lp: &crate::game::server_side::ServerTurn, shot: u32) -> Option<Vec3> {
        let key = lp
            .common
            .lv
            .store
            .by_id(mod_api::EntityId::new(shot)?)?
            .entity_key()?;
        lp.common.lv.store.base(key).map(|base| base.velocity)
    }
    pub fn shot_damage(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        shot: u32,
        p: &mut Projectile,
        victim: Option<&str>,
        who: Who,
        random: &mut sunrise_core::random::EntityRandom,
    ) -> f32 {
        let base = self.shot_damage_base(lp, shot, p, victim, who);
        let velocity = Self::shot_velocity(lp, shot).unwrap_or(Vec3::ZERO);
        p.arrow_damage_with_base(velocity, random, base) + p.bonus.damage
    }
    pub fn drop_death_loot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        m: &mut Mob,
        player_uuid: Option<u128>,
        player_killed: bool,
        killer: Option<crate::game::commands::Target>,
        consumed: bool,
        pos: [f64; 3],
        source: Option<(&'static str, u32)>,
    ) {
        let orbs = self.drop_death_loot_items(
            lp,
            key,
            m,
            player_uuid,
            player_killed,
            killer,
            consumed,
            pos,
            source,
        );
        if let Some(amount) = orbs {
            self.spawn_orbs(lp, pos, amount as u32);
        }
    }

    /// `EnchantmentHelper.processMobExperience`: the killer's equipment, the killed mob's random.
    pub(super) fn mob_kill_experience(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        killed: &mut Mob,
        amount: i32,
    ) -> i32 {
        let killer = self.mob_damage_source(lp, id, killed).1;
        let key = self.mob_key_by_id(lp, id);
        let fall_flying = key
            .and_then(|key| sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key))
            .is_some_and(|synced| synced.fall_flying());
        let fall_distance = key
            .and_then(|key| lp.common.lv.store.base(key))
            .map_or(0.0, |base| base.fall_distance);
        let clocks = self.common.ui.clocks.loot_values();
        let ctx = sunrise_items::enchant::EffectContext {
            this: Some(&killed.kind.id),
            this_motion: Some((fall_distance, fall_flying)),
            clocks: Some(&clocks),
            ..Default::default()
        };
        self.kill_experience(lp, killer, ctx, &mut killed.random, amount)
    }

    pub(in crate::game) fn kill_experience(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        killer: u32,
        ctx: sunrise_items::enchant::EffectContext<'_>,
        killed_random: &mut impl sunrise_core::random::RandomSource,
        amount: i32,
    ) -> i32 {
        self.killer_enchanted_value(
            lp,
            killer,
            "minecraft:mob_experience",
            ctx,
            killed_random,
            amount as f32,
        ) as i32
    }

    /// `value` after the `component` value effects of the killer's equipment (`EnchantmentHelper.runIterationOnEquipment`), drawing on the killed entity's random.
    fn killer_enchanted_value(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        killer: u32,
        component: &str,
        ctx: sunrise_items::enchant::EffectContext<'_>,
        killed_random: &mut impl sunrise_core::random::RandomSource,
        value: f32,
    ) -> f32 {
        use crate::game::server_side::players::Member;
        use crate::game::{commands::Target, server_side::lan_actions_server::CombatPlayer};
        use sunrise_sim::mobs::finalize::EquipmentRead;

        if killer == 0 {
            return value;
        }
        let (target, displaced) = match self.combat_player(lp, killer) {
            Some(CombatPlayer::Actor) => (Some(Target::Player), None),
            Some(CombatPlayer::Home { row: None, .. }) => (None, Some(Member::Console)),
            Some(CombatPlayer::Home {
                row: Some(guest), ..
            }) => match self.server.players.suspension_of_conn(guest.conn) {
                Some(suspension) => (None, Some(suspension.member)),
                None => (Some(Target::Guest(guest.conn)), None),
            },
            None => (self.level_entity(lp, killer as i32), None),
        };
        if target.is_none() && displaced.is_none() {
            return value;
        }
        let enchantments = self.stations().enchantments.clone();
        let mut value = value;
        for slot in mod_api::EquipmentSlot::ALL {
            let stack = if let Some(member) = displaced {
                self.server.players.record(member).and_then(|boxes| {
                    crate::game::native_living_refs::player_slot(
                        &boxes.common.inventory,
                        boxes.common.selected,
                        &boxes.common.armor,
                        &boxes.common.offhand,
                        &boxes.common.equipment,
                        slot,
                    )
                    .map(EquipmentRead::resident)
                })
            } else {
                target.and_then(|target| self.equipment_stack_for(lp, target, slot))
            };
            let Some(stack) = stack else { continue };
            let stack = stack.project();
            let slot = sunrise_items::equipment::SLOT_NAMES[slot as usize];
            let mut levels = stack.all_enchantments().into_owned();
            levels.retain(|(id, _)| {
                enchantments.get(id).is_some_and(|enchantment| {
                    enchantment.effects.get(component).is_some() && enchantment.matches_slot(slot)
                })
            });
            if levels.is_empty() {
                continue;
            }
            value = enchantments.modify_entity_value(
                &levels,
                component,
                &ctx,
                lp.common.lv.world.random.get_mut(),
                killed_random,
                value,
            );
        }
        value
    }
    pub(in crate::game) fn death_experience(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        m: &mut Mob,
        player_uuid: Option<u128>,
        player_killed: bool,
        consumed: bool,
    ) -> Option<i32> {
        let mob_drops = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_DROPS);
        let experience = sunrise_sim::mobs::drops::experience_reward(m, player_killed, mob_drops);
        let reward = experience.filter(|_| !consumed)?;
        let reward = self.mob_kill_experience(lp, id, m, reward);
        let kind = sunrise_gameplay_common::game::native_hooks::mob_kind(m);
        Some(self.living_experience_drop(lp, id, &kind, player_uuid, reward))
    }
    /// Hurt and settle a living target before the projectile resumes its on-hit work.
    /// The weapon is committed only when hurtServer accepts this projectile's source.
    pub fn damage_projectile_with_weapon(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        shot: u32,
        p: &Projectile,
        id: u32,
        amount: f32,
        source: Damage,
        aim: Option<sunrise_sim::mobs::Aim>,
    ) -> bool {
        if lp.pl.combat.0.attack().projectile != Some(shot as i32) {
            let attack = self.projectile_attack(lp, shot, p);
            return self.with_attack(lp, attack, |game, lp| {
                game.damage_projectile_with_weapon(lp, shot, p, id, amount, source, aim)
            });
        }
        let Some(velocity) = Self::shot_velocity(lp, shot) else {
            return false;
        };
        let Some(key) = self.mob_key_by_id(lp, id).filter(|&key| {
            lp.common.lv.bodies.mobs.contains(key)
                && lp
                    .common
                    .lv
                    .store
                    .base(key)
                    .is_some_and(|b| !b.is_removed())
        }) else {
            return false;
        };
        let Some(mut base) = lp.common.lv.store.base(key).copied() else {
            return false;
        };
        let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
            return false;
        };
        let plan =
            self.prepare_knockback_credit(lp, id as i32, source.attacker, lp.pl.combat.0.attack());
        // The projectile's shooter, the hit's causing entity.
        let shooter = lp.pl.combat.0.attack().attacker;
        let decision = crate::game::server_side::entity_server::causer_decision!(lp; self, shooter);
        let hit_dim = lp.common.lv.dim();
        let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
        crate::game::server_side::entity_server::victim_and_causer!(lp;
            self, key, shooter, decision => victim, lend
        );
        let hurt = victim.damage_projectile(
            &mut base,
            &mut synced,
            crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                self,
                lp.pl.combat.0.attack(),
                &mut credit,
                lend
            ),
            amount,
            source,
            aim,
            [velocity.x, velocity.z],
        );
        self.settle_mob_row(lp, key, Some(&base), Some(&synced));
        let Some((key, hurt)) = self.complete_mob_hurt(lp, key, hurt) else {
            return false;
        };
        self.finish_mob_damage_at(lp, key);
        self.settle_creaking_hurt(lp, id);
        hurt
    }
    /// One death roll of `roll.table`, its empty stacks dropped; a missing table rolls nothing.
    fn roll_death_table(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        roll: &crate::game::loot_rolls::EntityRoll<'_>,
    ) -> Vec<ItemStack> {
        use crate::game::loot_rolls::{RollFailure, kept};
        match self.roll_entity_loot(lp, roll) {
            Ok(mut stacks) => {
                stacks.retain(kept);
                stacks
            }
            Err(RollFailure::UnknownTable) => Vec::new(),
            Err(error) => {
                log::error!("death loot {}: {error}", roll.table);
                Vec::new()
            }
        }
    }
    /// The snapshot-dependent item half of a death. As NeoForge's
    /// `dropAllDeathLoot`, the experience is heard (`death_experience`) after
    /// the loot rolls and before the mods hear the item list
    /// (`living_drops`); the item entities still join the level before the
    /// orbs, which the caller spawns from the returned amount.
    pub(in crate::game) fn drop_death_loot_items(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        m: &mut Mob,
        player_uuid: Option<u128>,
        player_killed: bool,
        killer: Option<crate::game::commands::Target>,
        consumed: bool,
        pos: [f64; 3],
        source: Option<(&'static str, u32)>,
    ) -> Option<i32> {
        use crate::game::commands::Target;
        use crate::game::loot_rolls::{DamageRoll, EntityAsk, EntityRoll};
        use sunrise_sim::mobs::{Who, drops};
        let Some(base) = lp.common.lv.store.base(key).copied() else {
            log::error!("death loot of {key:?}: the mob has no store base");
            return None;
        };
        let (id, origin) = (base.id.get(), base.position().components());
        let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
            log::error!("death loot of {key:?}: the mob has no synced slots");
            return None;
        };
        let accepted = m
            .accepted_hit
            .take()
            .filter(|hit| hit.belongs_to(m.last_damage));
        if let Some(body) = lp.common.lv.bodies.mobs.get_mut(key) {
            body.accepted_hit = None;
        }
        let weapon = accepted.as_ref().and_then(|hit| hit.weapon.as_ref());
        let weapon = weapon.and_then(|stack| stack.try_into_api().ok());
        if self.server.server_loot.0.get().is_none() {
            return self.death_experience(lp, id, m, player_uuid, player_killed, consumed);
        }
        let mob_drops = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_DROPS);
        let damage = m.last_damage.map(|(d, _)| d);
        let hurt = accepted.as_ref().map(|hit| hit.source()).or_else(|| {
            source.map(|(damage_type, causing)| {
                let mut hit = death_hurt_source(damage_type, causing);
                hit.position = damage.and_then(|damage| damage.from);
                hit
            })
        });
        // An arrow, a thrown trident or a fireball with no owner is its own causing entity, so the blow is direct.
        let own_cause = damage.is_some_and(|d| {
            d.attacker.is_none() && d.direct.is_some_and(|kind| OWN_CAUSE.contains(&kind))
        });
        let projectile = damage
            .and_then(|d| d.direct)
            .and(hurt.map(|hit| hit.direct))
            .filter(|&direct| direct != 0)
            .and_then(|direct| self.level_entity(lp, direct));
        let attacker_target = match damage.and_then(|d| d.attacker) {
            Some(Who::Player) => killer,
            Some(Who::Mob(attacker)) => Some(Target::Mob(attacker)),
            None => projectile.filter(|_| own_cause),
        };
        let direct_target = projectile.or(attacker_target);
        // Creeper.killedEntity: a charged creeper's victim drops its head, also after the creeper left the level.
        let charged = mob_drops
            && match damage.and_then(|d| d.attacker) {
                Some(Who::Mob(creeper)) => match self.mob_object(lp, creeper) {
                    Some(c) => c.species() == Species::Creeper && c.extra.charged,
                    None => lp.pl.combat.0.charged_exploders.contains(&creeper),
                },
                _ => false,
            };
        let this = self.loot_subject(lp, Target::Mob(id));
        let attacker = attacker_target.and_then(|t| self.loot_subject(lp, t));
        let direct = direct_target.and_then(|t| self.loot_subject(lp, t));
        let credited = killer
            .filter(|_| player_killed && player_uuid.is_some())
            .and_then(|t| self.loot_subject(lp, t));
        let damage_roll = || {
            damage.map(|d| DamageRoll {
                kind: source_damage_type(d),
                source_pos: d.from.map(|[x, y, z]| Vec3::new(x, y, z)),
            })
        };
        let ask_entity = self.server_mint_entity(lp, id).map(mod_api::LivingRef::new);
        let ask_attacker = attacker_target
            .and_then(|t| self.network_entity_id(lp, t))
            .and_then(|entity| u32::try_from(entity).ok())
            .and_then(|wire| self.server_mint_entity(lp, wire));
        let ask = || {
            Some(EntityAsk {
                entity: ask_entity?,
                source: hurt.as_ref()?,
                attacker: ask_attacker,
            })
        };
        let mut prelude = drops::death_prelude(m);
        let mut out = Vec::new();
        let mut skulls = false;
        if charged {
            let items = self.roll_death_table(
                lp,
                &EntityRoll {
                    table: "minecraft:charged_creeper/root",
                    origin: Some(origin),
                    this: this.as_ref(),
                    attacker: attacker.as_ref(),
                    direct_attacker: direct.as_ref(),
                    damage: damage_roll(),
                    ask: ask(),
                    ..EntityRoll::default()
                },
            );
            skulls = !items.is_empty();
            out.extend(items.into_iter().map(drops::Drop::Item));
        }
        out.append(&mut prelude.drops);
        let table = drops::death_loot_table(m, mob_drops);
        if let Some(table) = table.as_deref() {
            let items = self.roll_death_table(
                lp,
                &EntityRoll {
                    table,
                    origin: Some(origin),
                    this: this.as_ref(),
                    attacker: attacker.as_ref(),
                    direct_attacker: direct.as_ref(),
                    credited: credited.as_ref().map(|player| (player, 0.0)),
                    damage: damage_roll(),
                    seed: std::num::NonZeroI64::new(m.extra.death_table_seed),
                    ask: ask(),
                    ..EntityRoll::default()
                },
            );
            out.extend(items.into_iter().map(drops::Drop::Item));
        }
        let kind = sunrise_gameplay_common::game::native_hooks::mob_kind(m);
        let raider = sunrise_sim::mobs::raider::is_raider(m.species());
        let living_attacker = damage.is_some_and(|d| d.attacker.is_some());
        let killer_id = attacker_target
            .filter(|_| living_attacker)
            .and_then(|t| self.network_entity_id(lp, t))
            .map_or(0, |entity| entity as u32);
        let victim = std::sync::Arc::clone(&m.kind);
        let items = {
            let mut equipment = DeathEquipmentAt {
                game: &mut *self,
                lp: &mut *lp,
                killer: killer_id,
                victim: &victim.id,
                damage_type: hurt.map(|hit| hit.damage_type),
                entity: id,
                kind: &kind,
                source: hurt,
                recently_hit: player_killed,
                raider,
            };
            drops::finish_death(
                m,
                &mut synced,
                prelude,
                out,
                table.is_some(),
                player_killed,
                living_attacker,
                &mut equipment,
            )
        };
        self.write_back_mob(lp, key, Some(&synced));
        if skulls && let Some(Who::Mob(creeper)) = damage.and_then(|d| d.attacker) {
            // Creeper.droppedSkulls: one head per charged explosion.
            lp.pl.combat.0.charged_exploders.retain(|c| *c != creeper);
            if let Some(creeper) = self.mob_object_mut(lp, creeper) {
                creeper.extra.charged = false;
            }
        }
        // The item drops come before the carried block and the orbs, so the
        // mods get them all at once and they still spawn in that order.
        let mut stacks = Vec::new();
        let mut rest = Vec::new();
        for d in items {
            match d {
                drops::Drop::Item(stack) => stacks.push(raider_stack(raider, stack)),
                other => rest.push(other),
            }
        }
        let table = table.filter(|t| server_world_items!(self).has_loot_table(t));
        let context = LootDrops::from(mod_api::__private::built::LootDrops {
            damage_source: hurt,
            weapon: weapon.as_ref(),
            table: table.as_deref().unwrap_or_default(),
            dimension: lp.common.lv.dim().id(),
            origin,
            block: None,
            entity: Some((id, &kind)),
            player: player_uuid,
            tool: None,
            explosion: None,
            used: false,
        });
        self.native_loot_drops(lp, &context, &mut stacks);

        // Stack-only modifiers may replace or reorder table results. Custom
        // item-entity state stays on complete records outside that list.
        let mut stacks: Vec<(ItemStack, [f64; 3], i32)> = stacks
            .into_iter()
            .filter(|stack| stack.count > 0 && &*stack.item != "minecraft:air")
            .map(|stack| (stack, pos, 0))
            .collect();
        for d in rest {
            match d {
                drops::Drop::CarriedBlock(state) => {
                    use sunrise_sim::mobs::enderman;
                    let special = self.local_difficulty(&lp.common, origin).special();
                    let tool = enderman::carried_block_tool(
                        &server_world_stations!(self).enchantments,
                        server_world_items!(self),
                        &mut m.random,
                        special,
                    );
                    let drops = self.roll_block_loot(
                        lp,
                        origin.map(|c| c.floor() as i32),
                        state,
                        Some(id),
                        enderman::carried_block_roll(&tool),
                    );
                    stacks.extend(
                        drops
                            .into_iter()
                            .filter(enderman::carried_block_drop_kept)
                            .filter(|stack| stack.count > 0 && &*stack.item != "minecraft:air")
                            .map(|stack| (stack, pos, 0)),
                    );
                }
                drops::Drop::Aged(stack, age) => {
                    let stack = raider_stack(raider, stack);
                    if stack.count > 0 && &*stack.item != "minecraft:air" {
                        stacks.push((stack, pos, age));
                    }
                }
                drops::Drop::Item(_) | drops::Drop::Experience(_) => {}
            }
        }
        if m.species() == Species::CopperGolem {
            // CopperGolem.dropEquipment: the preserved equipment is part of
            // dropAllDeathLoot, so the mods hear it with the rest. It is
            // `spawnAtLocation` with no offset: at the golem's feet.
            stacks.extend(
                sunrise_gameplay_common::game::golem_preserved_equipment(m)
                    .into_iter()
                    .map(|stack| (stack, origin, 0)),
            );
        }
        // Every death drop is its own ItemEntity, and the drop entity's own
        // random (not the level's) gives it the constructor's horizontal push
        // (its motion otherwise stays [0, 0.2, 0] and the drops land stacked
        // at the mob's centre, without disturbing the level random that the
        // orbs' merge ids and block ticks read next).
        let dying = DyingDrops {
            entity: id,
            kind: &kind,
            player: None,
            source: hurt,
            recently_hit: player_killed,
        };
        let orbs = self.death_experience(lp, id, m, player_uuid, player_killed, consumed);
        self.drop_death_items(lp, &dying, stacks, 10, |_, _lp| None);
        orbs
    }
    /// Evaluate weapon `minecraft:damage` modifier for `shot` without drawing crit RNG.
    pub(in crate::game) fn shot_damage_base(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        shot: u32,
        p: &Projectile,
        victim: Option<&str>,
        who: Who,
    ) -> f64 {
        let base_f64 = match p.kind {
            ProjectileKind::Arrow { base_damage, .. }
            | ProjectileKind::SpectralArrow { base_damage, .. } => base_damage,
            _ => 8.0,
        };
        let weapon = p.arrow.as_ref().and_then(|a| a.fired_from_weapon.as_ref());
        let Some(weapon) = weapon else {
            return base_f64;
        };
        let player = self.own_entity_id(lp) as u32;
        let attack = self.projectile_attack(lp, shot, p);
        let causing = if attack.attacker != 0 {
            attack.attacker
        } else {
            shot as i32
        };
        let source = attack.player_source("minecraft:arrow", causing);
        let mut ctx = attack.enchantment_context(source, victim.unwrap_or(""));
        ctx.this = victim;
        let victim = match who {
            Who::Player => player,
            Who::Mob(id) => id,
        };
        let victim = if victim >= sunrise_gameplay_common::game::dragon_common::SPECIAL {
            let lv = &lp.common.lv;
            lv.bodies
                .dragons
                .iter()
                .find_map(|(key, _)| lv.store.base(key))
                .map_or(victim, |dragon| dragon.id.get())
        } else {
            victim
        };
        f64::from(self.evaluate_weapon_damage(lp, weapon, Some(victim), ctx, base_f64 as f32))
    }
}

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

const OWN_CAUSE: [&str; 5] = [
    "minecraft:arrow",
    "minecraft:spectral_arrow",
    "minecraft:trident",
    "minecraft:fireball",
    "minecraft:small_fireball",
];

fn raider_stack(raider: bool, stack: ItemStack) -> ItemStack {
    if raider && &*stack.item == sunrise_sim::mobs::raider::BANNER {
        sunrise_sim::mobs::raider::ominous_banner()
    } else {
        stack
    }
}

/// The game's answers a death's equipment drops ask for, with the dying mob lent to `drops::finish_death`.
struct DeathEquipmentAt<'a, 'g> {
    game: &'a mut crate::game::ServerGame<'g>,
    lp: &'a mut crate::game::server_side::ServerTurn,
    killer: u32,
    victim: &'a str,
    damage_type: Option<&'a str>,
    entity: u32,
    kind: &'a str,
    source: Option<mod_api::entity::health::HurtSource<'a>>,
    recently_hit: bool,
    raider: bool,
}

impl sunrise_sim::mobs::drops::DeathEquipment for DeathEquipmentAt<'_, '_> {
    fn prevents_drop(&self, stack: &ItemStack) -> bool {
        server_world_stations!(self.game)
            .enchantments
            .has_component(stack, "minecraft:prevent_equipment_drop")
    }

    fn max_damage(&self, stack: &ItemStack) -> i32 {
        sunrise_sim::stations::max_damage(server_world_items!(self.game), stack)
    }

    fn enchanted_chance(
        &mut self,
        chance: f32,
        victim_random: &mut sunrise_core::random::LegacyRandom,
    ) -> f32 {
        let clocks = self.game.common.ui.clocks.loot_values();
        let ctx = sunrise_items::enchant::EffectContext {
            this: Some(self.victim),
            damage_type: self.damage_type,
            clocks: Some(&clocks),
            ..Default::default()
        };
        self.game.killer_enchanted_value(
            self.lp,
            self.killer,
            "minecraft:equipment_drops",
            ctx,
            victim_random,
            chance,
        )
    }

    fn choose(&mut self, choice: sunrise_sim::mobs::drops::EquipmentChoice<'_>) -> f32 {
        use sunrise_sim::mobs::drops::Drop;
        let (Some(source), Drop::Item(stack)) = (self.source, choice.stack) else {
            return choice.chance;
        };
        let mut chance = choice.chance;
        let Ok(stack) = raider_stack(self.raider, stack.clone()).try_into_api() else {
            return chance;
        };
        self.game.native_get_equipment_drop_chance(
            self.lp,
            mod_api::__private::GetEquipmentDropChanceCall {
                entity: self.entity,
                kind: self.kind,
                slot: EquipmentSlot::ALL[choice.slot],
                source: &source,
                recently_hit: self.recently_hit,
                stack: &stack,
                original_chance: choice.original,
                preserved: choice.preserved,
                chance: &mut chance,
            },
        );
        chance
    }
}

#[cfg(test)]
#[path = "death_loot_direct_tests.rs"]
mod direct_tests;
