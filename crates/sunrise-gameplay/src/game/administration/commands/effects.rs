//! `/effect` (EffectCommands) and `/enchant` (EnchantCommand).
use super::{Arg, Context, R, Target, err, texts};
use mod_api::EquipmentSlot;
use sunrise_game_data::text::{self, Style, Text};
use sunrise_gameplay_common::game::{
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    player_identity::PlayerIdentityGameExt1 as _,
};
use sunrise_items::equipment::MAINHAND;
use sunrise_level::{
    brewing::{self, namespaced},
    effects::EffectInstance,
};

/// `CommandResponseTracker` over targets: elements with a non-zero result.
#[derive(Default)]
pub(in crate::game) struct Tracker {
    pub(in crate::game) total: i32,
    pub(in crate::game) changed: Vec<Target>,
}
impl Tracker {
    pub(in crate::game) fn track(&mut self, t: Target, changed: bool) {
        if changed {
            self.total += 1;
            self.changed.push(t);
        }
    }
}
pub(in crate::game) fn effect_name(id: &str) -> Text {
    Text::translate(&brewing::description_id(id), &[])
}
impl crate::game::ServerGame<'_> {
    pub(in crate::game::server_side) fn effect_arg(
        ctx: &Context,
    ) -> R<&'static brewing::EffectDef> {
        let Some(Arg::Resource(id)) = ctx.get("effect") else {
            return Err(err("argument.resource.invalid_type", &[]));
        };
        brewing::effect(id).ok_or_else(|| {
            err(
                "argument.resource.not_found",
                &[id, &"minecraft:mob_effect"],
            )
        })
    }
    /// The executing entity for argument-less forms (the player).
    pub(in crate::game::server_side) fn living_targets(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<Vec<Target>> {
        if ctx.get("targets").is_some() {
            self.entities(lp, ctx, "targets", false)
        } else {
            Ok(vec![self.implied_player(lp)])
        }
    }
    /// `EffectCommands.clearEffects` / `clearEffect`.
    pub(in crate::game::server_side) fn cmd_effect_clear(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let effect = if ctx.get("effect").is_some() {
            Some(Self::effect_arg(ctx)?)
        } else {
            None
        };
        let mut tracker = Tracker::default();
        for t in self.living_targets(lp, ctx)? {
            let changed = match (t, effect) {
                (Target::Player | Target::Guest(_), None) => self
                    .for_player(lp, t, |g, lp| g.remove_player_effects(lp, None))
                    .unwrap_or(false),
                (Target::Player | Target::Guest(_), Some(e)) => self
                    .for_player(lp, t, |g, lp| g.remove_player_effects(lp, Some(e.index)))
                    .unwrap_or(false),
                (Target::Mob(id), e) => super::entity_key_of(&lp.common.lv.store, id)
                    .and_then(|key| {
                        self.with_mob_turn(lp, key, |t| {
                            t.mob.retain_effects(t.synced, |x| {
                                e.is_some_and(|e| x.id != namespaced(e.id))
                            })
                        })
                    })
                    .unwrap_or(false),
                _ => continue,
            };
            tracker.track(t, changed);
        }
        let message = match (tracker.changed.as_slice(), effect) {
            ([], None) => return Err(err("commands.effect.clear.everything.failed", &[])),
            ([], Some(_)) => return Err(err("commands.effect.clear.specific.failed", &[])),
            ([one], None) => Text::translate(
                "commands.effect.clear.everything.success.single",
                &[self.target_name(lp, *one)],
            ),
            (many, None) => Text::translate(
                "commands.effect.clear.everything.success.multiple",
                &[Text::literal(many.len().to_string())],
            ),
            ([one], Some(e)) => Text::translate(
                "commands.effect.clear.specific.success.single",
                &[effect_name(e.id), self.target_name(lp, *one)],
            ),
            (many, Some(e)) => Text::translate(
                "commands.effect.clear.specific.success.multiple",
                &texts(&[effect_name(e.id), Text::literal(many.len().to_string())]),
            ),
        };
        self.feedback(lp, message);
        Ok(tracker.total)
    }
    /// `EnchantCommand.enchant`: enchant each living target's main-hand stack.
    pub(in crate::game::server_side) fn cmd_enchant(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let Some(Arg::Resource(id)) = ctx.get("enchantment") else {
            return Ok(0);
        };
        let level = Self::int(ctx, "level").unwrap_or(1);
        let Some(def) = self.stations().enchantments.get(id) else {
            return Err(err(
                "argument.resource.not_found",
                &[id, &"minecraft:enchantment"],
            ));
        };
        let max = def.max_level as i32;
        let targets = self.entities(lp, ctx, "targets", false)?;
        if level > max {
            return Err(err("commands.enchant.failed.level", &[&level, &max]));
        }
        let level = level as u32; // The command's integer argument starts at zero.
        let single = targets.len() == 1;
        let mut tracker = Tracker::default();
        for t in targets {
            let changed = match t {
                Target::Player | Target::Guest(_) => self.for_player(lp, t, |g, lp| {
                    g.enchant_main_hand(lp, Target::Player, id, level, single)
                }),
                Target::Mob(_) | Target::Stand(_) | Target::Dragon(_) => {
                    self.in_target_level(lp, t, |g, lp| {
                        g.enchant_main_hand(lp, t, id, level, single)
                    })
                }
                _ if single => {
                    let name = self
                        .in_target_level(lp, t, |g, lp| g.target_name(lp, t))
                        .unwrap_or_else(|| self.target_name(lp, t));
                    return Err(err("commands.enchant.failed.entity", &[&name.plain()]));
                }
                _ => None,
            };
            tracker.track(t, changed.transpose()?.unwrap_or(false));
        }
        let (name, curse) = self.stations().enchantments.full_name(id, level);
        let style = Style {
            color: Some(if curse { text::RED } else { text::GRAY }),
            ..Style::default()
        };
        let full = Text::styled(name, style);
        let message = match tracker.changed.as_slice() {
            [] => return Err(err("commands.enchant.failed", &[])),
            [one] => {
                let target = if one.is_player() {
                    self.target_name(lp, *one)
                } else {
                    self.in_target_level(lp, *one, |g, lp| g.target_name(lp, *one))
                        .unwrap_or_else(|| self.target_name(lp, *one))
                };
                Text::translate("commands.enchant.success.single", &[full, target])
            }
            many => Text::translate(
                "commands.enchant.success.multiple",
                &texts(&[full, Text::literal(many.len().to_string())]),
            ),
        };
        self.feedback(lp, message);
        Ok(tracker.total)
    }

    /// Change components in the hand itself, without an equip event. The next
    /// inventory and equipment syncs publish the updated stack as usual.
    pub(in crate::game::server_side) fn enchant_main_hand(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        id: &str,
        level: u32,
        single: bool,
    ) -> R<bool> {
        let stack = match t {
            // Include enchantments kept in the mob's gear as well as in the stack.
            Target::Mob(id) => {
                super::body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.mobs, id)
                    .and_then(|m| sunrise_sim::mobs::finalize::item_stack(m, MAINHAND))
            }
            _ => self
                .equipment_stack_for(lp, t, EquipmentSlot::MainHand)
                .map(|stack| stack.project().into_owned()),
        };
        let Some(mut stack) = stack.filter(|s| s.count != 0 && &*s.item != "minecraft:air") else {
            return if single {
                Err(err(
                    "commands.enchant.failed.itemless",
                    &[&self.target_name(lp, t).plain()],
                ))
            } else {
                Ok(false)
            };
        };
        let enchantments = &self.stations().enchantments;
        if !enchantments.can_enchant(self.items(), id, &stack.item)
            || !stack
                .crafting_enchantments()
                .iter()
                .all(|(other, _)| enchantments.compatible(other, id))
        {
            return if single {
                Err(err(
                    "commands.enchant.failed.incompatible",
                    &[&self.common.stack_hover_name(&stack)],
                ))
            } else {
                Ok(false)
            };
        }
        stack.enchant(id, level);
        match t {
            Target::Player => lp.common.pl.inventory[lp.common.pl.selected] = Some(stack),
            Target::Mob(id) => {
                let lv = &mut lp.common.lv;
                let Some(mob) = super::body_by_id_mut(&lv.store, &mut lv.bodies.mobs, id) else {
                    return Ok(false);
                };
                mob.set_equipment_stack(MAINHAND, Some(stack));
            }
            Target::Stand(id) => {
                let lv = &mut lp.common.lv;
                let Some(stand) = super::body_by_id_mut(&lv.store, &mut lv.bodies.armor_stands, id)
                else {
                    return Ok(false);
                };
                stand.equipment[MAINHAND] = Some(stack);
            }
            Target::Dragon(id) => {
                let lv = &mut lp.common.lv;
                let Some(dragon) = super::body_by_id_mut(&lv.store, &mut lv.bodies.dragons, id)
                else {
                    return Ok(false);
                };
                dragon.equipment[MAINHAND] = Some(stack);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// `EffectCommands.giveEffect`.
    pub(in crate::game::server_side) fn cmd_effect_give(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let effect = Self::effect_arg(ctx)?;
        let seconds = if ctx.has("infinite") {
            Some(-1)
        } else {
            Self::int(ctx, "seconds")
        };
        let amplifier = Self::int(ctx, "amplifier").unwrap_or(0);
        let particles = !matches!(ctx.get("hideParticles"), Some(Arg::Bool(true)));
        // computeDurationInTicks
        let duration = match seconds {
            Some(s) if effect.instant => s,
            Some(-1) => -1,
            Some(s) => s * 20,
            None if effect.instant => 1,
            None => 600,
        };
        let source = self.source_entity(lp).and_then(|t| {
            let id = match t {
                Target::Player => self.own_entity_id(lp) as u32,
                other => self.network_entity_id(lp, other)? as u32,
            };
            self.entity(lp, id)
        });
        let mut tracker = Tracker::default();
        for t in self.living_targets(lp, ctx)? {
            let changed = match t {
                Target::Player | Target::Guest(_) => {
                    // `new MobEffectInstance(effect, duration, amplifier, false, particles)`.
                    let instance = EffectInstance::new(effect.id, duration, amplifier)
                        .with_flags(false, particles);
                    self.for_player(lp, t, |g, lp| {
                        g.add_player_effect_from(lp, instance, source)
                    })
                    .unwrap_or(false)
                }
                Target::Mob(id) => {
                    // `new MobEffectInstance(effect, duration, amplifier, false, particles)`.
                    let instance = EffectInstance::new(effect.id, duration, amplifier)
                        .with_flags(false, particles);
                    self.add_mob_effect(lp, id, instance, source)
                }
                _ => continue,
            };
            tracker.track(t, changed);
        }
        let message = match tracker.changed.as_slice() {
            [] => return Err(err("commands.effect.give.failed", &[])),
            [one] => Text::translate(
                "commands.effect.give.success.single",
                &[
                    effect_name(effect.id),
                    self.target_name(lp, *one),
                    Text::literal((duration / 20).to_string()),
                ],
            ),
            many => Text::translate(
                "commands.effect.give.success.multiple",
                &texts(&[
                    effect_name(effect.id),
                    Text::literal(many.len().to_string()),
                    Text::literal((duration / 20).to_string()),
                ]),
            ),
        };
        self.feedback(lp, message);
        Ok(tracker.total)
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
