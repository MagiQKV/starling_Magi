//! Zombie villagers in the world: zombies turning the villagers they kill
//! into zombie villagers (`Zombie.killedEntity`), the golden apple that starts
//! a cure (`ZombieVillager.mobInteract`), and the cured villager that
//! remembers who saved it (`ZombieVillager.finishConversion`).
use super::commands::Target;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use crate::game::server_side::trading::mob_body;
use sunrise_core::random::RandomSource;
use sunrise_items::items::ItemStack;
use sunrise_level::effects::EffectInstance;
use sunrise_sim::{
    advancements as adv,
    gossip::GossipType,
    lan::playerdata,
    mobs::{
        Mob, MobEvent, MobSyncedRef, MobSyncedWork, Species, doors::is_zombie, drops, finalize,
        mob_synced_ref, villager, zombie_villager,
    },
    store::{
        base::{BaseFlags, EntityBase},
        key::EntityKey,
        synced::types::SlotComponent,
    },
};
use sunrise_world::food::Difficulty;

/// Whether a zombie turns the villager it killed: always on Hard, half the
/// time on Normal (`Zombie.killedEntity`).
fn infects(difficulty: Difficulty, coin: impl FnOnce() -> bool) -> bool {
    match difficulty {
        Difficulty::Hard => true,
        Difficulty::Normal => !coin(),
        _ => false,
    }
}

impl crate::game::ServerGame<'_> {
    /// `Zombie.killedEntity`: a villager killed by a zombie may rise as a zombie villager with its trades and gossip.
    pub(in crate::game) fn zombie_killed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        killer: u32,
        victim: u32,
    ) {
        let (Some(k), Some(v)) = (
            self.mob_key_by_id(lp, killer),
            self.mob_key_by_id(lp, victim),
        ) else {
            return;
        };
        let (Some((killer_mob, _)), Some((victim_mob, victim_base))) =
            (mob_body(lp, k), mob_body(lp, v))
        else {
            return;
        };
        let Some(victim_synced) = mob_synced_ref(&lp.common.lv.store, v) else {
            return;
        };
        if !is_zombie(killer_mob.species())
            || victim_mob.species() != Species::Villager
            || victim_synced.alive()
            || victim_base.is_removed()
        {
            return;
        }
        let difficulty = self.level_data.health_rules.difficulty;
        let infected = {
            let Some(killer_mob) = lp.common.lv.bodies.mobs.get_mut(k) else {
                return;
            };
            let random = &mut killer_mob.random;
            infects(difficulty, || random.next_boolean())
        };
        if !infected {
            return;
        }
        // The villager is gone without dying: no drops, no death animation.
        let Some((victim_mob, victim_base)) = mob_body(lp, v) else {
            return;
        };
        let (old, old_base) = (victim_mob.clone(), *victim_base);
        let Some(old_synced) = lend_mob_synced(&lp.common.lv.store, v) else {
            return;
        };
        let Some(joined) = self
            .create_mob_reason(
                lp,
                "minecraft:zombie_villager",
                old_base.position().components(),
                old.persistent,
                sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                    sunrise_sim::mobs::spawn_rules::Reason::Conversion,
                ),
                None,
            )
            .and_then(|mob| self.insert_spawned_mob(lp, mob))
        else {
            return;
        };
        let id = joined.id;
        let (old, old_base, old_synced) = match self.mob_key_by_id(lp, victim) {
            Some(vkey) => {
                self.ensure_offers(lp, vkey);
                match (
                    mob_body(lp, vkey),
                    lend_mob_synced(&lp.common.lv.store, vkey),
                ) {
                    (Some((m, b)), Some(synced)) => (m.clone(), *b, synced),
                    _ => (old, old_base, old_synced),
                }
            }
            None => (old, old_base, old_synced),
        };
        let Some(zkey) = self.mob_key_by_id(lp, id) else {
            return;
        };
        let Some(mut zombie_base) = lp.common.lv.store.base(zkey).copied() else {
            return;
        };
        let Some(mut zombie_synced) = lend_mob_synced(&lp.common.lv.store, zkey) else {
            return;
        };
        let Some(zombie) = lp.common.lv.bodies.mobs.get_mut(zkey) else {
            return;
        };
        convert_to_zombie_villager(
            &old,
            &old_base,
            old_synced.read(),
            zombie,
            &mut zombie_base,
            &mut zombie_synced,
        );
        self.settle_mob_row(lp, zkey, Some(&zombie_base), Some(&zombie_synced));
        self.convert_riding(lp, old_base.id.get(), id);
        self.seat_mob(lp, id);
        self.lan_add_joined_batch(lp, &joined.keys);
        if let Some(vkey) = self.mob_key_by_id(lp, victim) {
            self.discard_converted_mob(lp, vkey);
        }
        if let Some((_, killer_base)) = mob_body(lp, k)
            && mob_synced_ref(&lp.common.lv.store, k).is_some_and(|s| !s.silent())
        {
            let at = killer_base.position();
            self.server_level_event_at(
                lp,
                1026,
                [
                    at.x.floor() as i32,
                    at.y.floor() as i32,
                    at.z.floor() as i32,
                ],
                0,
            );
        }
    }

    /// `ZombieVillager.mobInteract`: a golden apple on a weakened zombie villager starts the cure; whether the click was used.
    pub(in crate::game) fn interact_zombie_villager(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let Some((m, base)) = mob_body(lp, key) else {
            return false;
        };
        if m.species() != Species::ZombieVillager || item != "minecraft:golden_apple" {
            return false;
        }
        if !m.has_effect("minecraft:weakness") {
            return true;
        }
        let (id, at) = (base.id.get(), base.position().components());
        self.consume_held(lp);
        // `player.getUUID()`: the acting player, a server's guest included.
        let starter = Some(self.acting_player_uuid(lp));
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return true;
        };
        let time = zombie_villager::WAIT_MIN
            + m.random
                .next_int_bound(zombie_villager::WAIT_SPREAD)
                .unwrap_or(0);
        villager::ext_mut(m).cure = Some(zombie_villager::Cure { time, starter });
        self.write_back_mob(lp, key, None);
        if let Some(def) = sunrise_game_data::potions::effect("weakness") {
            self.remove_mob_effect_by_index(lp, id, def.index);
        }
        self.add_mob_effect(lp, id, EffectInstance::new("strength", time, 0), None);
        let _ = self.handle_mob_events(
            lp,
            vec![MobEvent::EntityEvent {
                mob: id,
                event: 16,
                at,
            }],
        );
        self.swing_arm(lp);
        true
    }

    /// `ZombieVillager.finishConversion`: the villager returns with its data, trades and gossip, and the curer earns trust.
    pub(in crate::game) fn cure_zombie_villager(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        let Some(key) = self.mob_key_by_id(lp, id) else {
            return;
        };
        let Some((zombie, zombie_base)) = mob_body(lp, key) else {
            return;
        };
        if zombie_base.is_removed() || zombie_villager::cure(zombie).is_none() {
            return;
        }
        let (old, old_base) = (zombie.clone(), *zombie_base);
        let Some(old_synced) = lend_mob_synced(&lp.common.lv.store, key) else {
            return;
        };
        let at = old_base.position().components();
        let Some(joined) = self
            .create_mob_reason(
                lp,
                "minecraft:villager",
                at,
                old.persistent,
                sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                    sunrise_sim::mobs::spawn_rules::Reason::Conversion,
                ),
                None,
            )
            .and_then(|mob| self.insert_spawned_mob(lp, mob))
        else {
            return;
        };
        let vid = joined.id;
        // The villager's `addEffect(CONFUSION, 200)` asks `canBeAffected` first, on the fresh villager.
        let nausea = self.can_be_affected(
            lp,
            Some(vid as i32),
            "minecraft:villager",
            "minecraft:nausea",
        );
        let Some(vkey) = self.mob_key_by_id(lp, vid) else {
            return;
        };
        let Some(mut villager_base) = lp.common.lv.store.base(vkey).copied() else {
            return;
        };
        let Some(mut villager_synced) = lend_mob_synced(&lp.common.lv.store, vkey) else {
            return;
        };
        let Some(v) = lp.common.lv.bodies.mobs.get_mut(vkey) else {
            return;
        };
        let drops = convert_to_villager(
            &old,
            &old_base,
            old_synced.read(),
            v,
            &mut villager_base,
            &mut villager_synced,
            nausea,
        );
        self.settle_mob_row(lp, vkey, Some(&villager_base), Some(&villager_synced));
        self.convert_riding(lp, old_base.id.get(), vid);
        self.seat_mob(lp, vid);
        self.lan_add_joined_batch(lp, &joined.keys);
        self.discard_converted_mob(lp, key);
        for stack in drops {
            self.spawn_item(lp, stack, at, [0.0; 3], 10);
        }
        // `level.getPlayerByUUID(conversionStarter)`: the player who fed the apple, if still here.
        let starter = zombie_villager::cure(&old).and_then(|c| c.starter);
        let curer = starter.and_then(|uuid| Some((uuid, self.player_here(lp, uuid)?)));
        // `Villager.onReputationEventFrom(ZOMBIE_VILLAGER_CURED)`.
        let Some(v) = lp.common.lv.bodies.mobs.get_mut(vkey) else {
            return;
        };
        if let Some((uuid, _)) = curer {
            let g = &mut villager::ext_mut(v).gossips;
            g.add(uuid, GossipType::MajorPositive, 20);
            g.add(uuid, GossipType::MinorPositive, 25);
        }
        let Some((cured, cured_base)) = mob_body(lp, vkey) else {
            return;
        };
        let villager_view = self.mob_entity(lp, cured, cured_base, villager_synced.read());
        let zombie_view = self.mob_entity(lp, &old, &old_base, old_synced.read());
        if let Some((_, who)) = curer {
            self.for_player(lp, who, |g, lp| {
                g.trigger_cured_zombie_villager(lp, &zombie_view, &villager_view)
            });
        }
        // The nausea comes after the advancement criterion (finishConversion).
        self.add_mob_effect(lp, vid, EffectInstance::new("nausea", 200, 0), None);
        if !old_synced.silent() {
            self.server_level_event_at(
                lp,
                1027,
                [
                    at[0].floor() as i32,
                    at[1].floor() as i32,
                    at[2].floor() as i32,
                ],
                0,
            );
        }
    }

    /// `ServerLevel.getPlayerByUUID`: the player with `uuid` in this level.
    fn player_here(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: [i32; 4],
    ) -> Option<Target> {
        match self.target_by_uuid(lp, playerdata::ints_uuid(uuid))? {
            Target::Player => Some(Target::Player),
            Target::Guest(conn) => {
                let g = self.server.lan.as_ref()?.hub.guest(conn)?;
                (g.dimension == lp.common.lv.dim().id()).then_some(Target::Guest(conn))
            }
            _ => None,
        }
    }

    /// `CuredZombieVillagerTrigger`.
    fn trigger_cured_zombie_villager(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        zombie: &adv::EntityView,
        villager: &adv::EntityView,
    ) {
        let me = self.player_entity_for(lp, "minecraft:cured_zombie_villager");
        let (zombie, villager) = (zombie.clone(), villager.clone());
        self.trigger(lp, "minecraft:cured_zombie_villager", move |c, w| {
            let origin = me.position;
            let ctx = |e| adv::Entities {
                this: Some(e),
                origin,
                tool: None,
                event_block: None,
                target: None,
                interacting: None,
            };
            adv::conditions(&c["player"], &ctx(&me), w)
                && adv::conditions(&c["zombie"], &ctx(&zombie), w)
                && adv::conditions(&c["villager"], &ctx(&villager), w)
        });
    }
}

/// `Mob.convertTo` (`ConversionType.SINGLE`): what any converted mob carries over; `to` spawned at the old position.
fn carry_over(
    from: &Mob,
    from_base: &EntityBase,
    from_synced: MobSyncedRef<'_>,
    to: &mut Mob,
    to_base: &mut EntityBase,
    to_synced: &mut MobSyncedWork,
) {
    to_base.velocity = from_base.velocity;
    to_base.yaw = from_base.yaw;
    to_base.pitch = from_base.pitch;
    to.body_yaw = from.body_yaw;
    to.head_yaw = from.head_yaw;
    to.set_server_old(sunrise_sim::mobs::OldLiving {
        pos: from_base.position(),
        yaw: from_base.yaw,
        pitch: from_base.pitch,
        head_yaw: from.head_yaw,
        body_yaw: from.body_yaw,
    });
    to_base.fall_distance = from_base.fall_distance;
    to.hurt_time = from.hurt_time;
    to_base.flags.set(
        BaseFlags::ON_GROUND,
        from_base.flags.contains(BaseFlags::ON_GROUND),
    );
    to_base.fire_ticks = from_base.fire_ticks;
    to.persistent = from.persistent;
    to_synced.set_custom_name(from_synced.custom_name().cloned().map(SlotComponent));
    to_synced.set_name_visible(from_synced.name_visible());
    to_synced.set_invisible(from_synced.invisible());
    to.extra.pick_up_loot = from.extra.pick_up_loot;
    // ConversionType.convertCommon: the flags a converted mob keeps.
    to_synced.set_left_handed(from_synced.left_handed());
    to_synced.set_no_ai(from_synced.no_ai());
    to_base.flags.set(
        BaseFlags::INVULNERABLE,
        from_base.flags.contains(BaseFlags::INVULNERABLE),
    );
    to.invulnerable_time = from.invulnerable_time;
    to_synced.set_no_gravity(from_synced.no_gravity());
    to_synced.set_silent(from_synced.silent());
    to.extra.passenger = from.extra.passenger;
    to.fluids.boat = from.fluids.boat;
    to.extra.leash = from.extra.leash;
    to.extra.leash_pending = from.extra.leash_pending;
    to.extra.leash_player = from.extra.leash_player;
    for slot in sunrise_items::equipment::MAINHAND..=sunrise_items::equipment::BODY {
        to.extra
            .set_slot_stack(slot, from.extra.slot_stack(slot).cloned());
    }
    to.extra.gear = from.extra.gear.clone();
    to.retain_effects(to_synced, |_| false);
    // `convertCommon` re-adds each effect with `addEffect`, so refused ones drop and modifiers are stored.
    for effect in &from.extra.effects {
        to.add_effect(to_synced, effect.id, effect.duration, effect.amplifier);
        if let Some(copy) = to.extra.effects.iter_mut().find(|e| e.id == effect.id) {
            copy.show_icon = effect.show_icon;
        }
    }

    // VillagerData and the trades, experience and gossip.
    to.extra.variant = from.extra.variant;
    to.extra.profession = from.extra.profession.clone();
    to.extra.villager_level = from.extra.villager_level.max(1);
    to.extra.trade = from.extra.trade.clone();
    if let Some(g) = villager::ext(from).map(|e| e.gossips.clone()) {
        villager::ext_mut(to).gossips = g;
    }
}
/// A villager rises as a zombie villager; a baby stays a baby for good.
pub(in crate::game::server_side) fn convert_to_zombie_villager(
    from: &Mob,
    from_base: &EntityBase,
    from_synced: MobSyncedRef<'_>,
    to: &mut Mob,
    to_base: &mut EntityBase,
    to_synced: &mut MobSyncedWork,
) {
    carry_over(from, from_base, from_synced, to, to_base, to_synced);
    to.extra.age = if from.is_baby() { i32::MIN / 2 } else { 0 };
}
/// A cured zombie villager becomes a villager again, queasy for 10 seconds when `nausea` allows it.
pub fn convert_to_villager(
    from: &Mob,
    from_base: &EntityBase,
    from_synced: MobSyncedRef<'_>,
    to: &mut Mob,
    to_base: &mut EntityBase,
    to_synced: &mut MobSyncedWork,
    nausea: bool,
) -> Vec<ItemStack> {
    carry_over(from, from_base, from_synced, to, to_base, to_synced);
    let mut drops_out = Vec::new();
    // `EquipmentSlot.VALUES` order: main hand, off hand, feet, legs, chest, head.
    for (slot, name) in drops::SLOTS.iter().take(6).enumerate() {
        let Some(stack) = finalize::item_stack(from, slot) else {
            continue;
        };
        drops::clear_slot(to, name);
        if stack.enchantment_level("minecraft:binding_curse") > 0 {
            // `getIndex() + 300`: hands 0..1, then feet, legs, chest, head 0..3.
            let index = if slot < 2 { slot } else { slot - 2 };
            let inventory = &mut villager::ext_mut(to).inventory;
            if index < inventory.len() {
                inventory[index] = stack;
            } else {
                inventory.push(stack);
            }
        } else if drops::drop_chance(from, name) > 1.0 {
            drops_out.push(stack);
        }
    }
    to.extra.age = if from.is_baby() { -24000 } else { 0 };
    if nausea {
        to.add_effect(to_synced, "minecraft:nausea", 200, 0);
    }
    drops_out
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;

    /// A base for `mob` at the origin, as the store would hold it.
    fn base_of(mob: &Mob) -> EntityBase {
        EntityBase::new(
            mod_api::EntityId::new(1).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, 1],
            sunrise_core::geometry::Vec3::ZERO,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        )
    }

    /// The synced slots a freshly built `mob` starts with.
    fn synced_of(mob: &Mob) -> MobSyncedWork {
        MobSyncedWork::for_mob(mob, None)
    }

    fn to_zombie_villager(
        (from, from_synced): (&Mob, &MobSyncedWork),
        (to, to_synced): (&mut Mob, &mut MobSyncedWork),
    ) {
        convert_to_zombie_villager(
            from,
            &base_of(from),
            from_synced.read(),
            to,
            &mut base_of(to),
            to_synced,
        );
    }

    fn to_villager(
        (from, from_synced): (&Mob, &MobSyncedWork),
        (to, to_synced): (&mut Mob, &mut MobSyncedWork),
        nausea: bool,
    ) -> Vec<ItemStack> {
        convert_to_villager(
            from,
            &base_of(from),
            from_synced.read(),
            to,
            &mut base_of(to),
            to_synced,
            nausea,
        )
    }

    #[test]
    #[ignore = "daily"]
    fn conversions_preserve_body_equipment() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        let types = sunrise_sim::mobs::MobTypes::load(&root).unwrap();
        let mob = |name: &str| Mob::new(std::sync::Arc::new(types.types[name].clone()), 0.0);
        let mut source = mob("minecraft:villager");
        let mut armor = sunrise_items::items::ItemStack::new("minecraft:wolf_armor", 1);
        armor.damage = 7;
        armor.data_mut().custom_name = Some(sunrise_core::nbt::Tag::String("kept".into()));
        source.extra.set_body_stack(Some(armor));
        let source_synced = synced_of(&source);
        let mut zombie = mob("minecraft:zombie_villager");
        let mut zombie_synced = synced_of(&zombie);
        to_zombie_villager((&source, &source_synced), (&mut zombie, &mut zombie_synced));
        assert_eq!(zombie.extra.body_id(), Some("minecraft:wolf_armor"));
        assert_eq!(zombie.extra.body_damage(), 7);
        assert_eq!(zombie.extra.body_stack(), source.extra.body_stack());
        let mut cured = mob("minecraft:villager");
        let mut cured_synced = synced_of(&cured);
        to_villager(
            (&zombie, &zombie_synced),
            (&mut cured, &mut cured_synced),
            true,
        );
        assert_eq!(cured.extra.body_id(), Some("minecraft:wolf_armor"));
        assert_eq!(cured.extra.body_damage(), 7);
        assert_eq!(cured.extra.body_stack(), source.extra.body_stack());
    }

    #[test]
    fn zombies_convert_by_difficulty() {
        assert!(infects(Difficulty::Hard, || unreachable!()));
        assert!(!infects(Difficulty::Easy, || false));
        assert!(!infects(Difficulty::Peaceful, || false));
        // Normal: a coin toss that spares the villager when it is true.
        assert!(infects(Difficulty::Normal, || false));
        assert!(!infects(Difficulty::Normal, || true));
    }
    #[test]
    fn every_zombie_kind_infects() {
        for s in [
            Species::Zombie,
            Species::Husk,
            Species::Drowned,
            Species::ZombieVillager,
            Species::ZombifiedPiglin,
        ] {
            assert!(is_zombie(s));
        }
        assert!(!is_zombie(Species::Skeleton) && !is_zombie(Species::Villager));
    }

    /// A villager-shaped mob of `species` with the registered `attributes`.
    fn test_mob(species: Species, name: &str, attributes: &[(&str, f64)]) -> Mob {
        use std::sync::Arc;
        use sunrise_sim::mobs::{Anim, Brain, MobType};
        let kind = MobType {
            type_key: mod_api::__private::entity_types::vanilla_key(name)
                .unwrap_or(mod_api::__private::entity_types::MARKER),
            id: name.into(),
            species,
            width: 0.6,
            height: 1.95,
            eye_height: 1.74,
            category: "monster".into(),
            max_health: 20.0,
            speed: 0.23,
            flying_speed: 0.4,
            attack_damage: 3.0,
            attack_knockback: 0.0,
            follow_range: 35.0,
            step_height: 0.6,
            armor: 0.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            attributes: Arc::new(
                attributes
                    .iter()
                    .map(|(name, v)| ((*name).to_owned(), *v))
                    .collect(),
            ),
            item_stack_limits: Arc::default(),
            attribute_bounds: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.5,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 75.0,
            ambient_interval: 80,
            flags: Default::default(),
            brain: Brain::Passive,
            anim: Anim::Humanoid { zombie_arms: true },
            sounds: ["entity.villager.ambient"; 3],
            sound_overrides: Default::default(),
            food: Arc::default(),
            tempt: Arc::default(),
            passenger_attachments: Vec::new(),
        };
        Mob::new(Arc::new(kind), 0.0)
    }

    /// #478: `convertCommon` copies each effect with `addEffect`, so the
    /// cured villager and the infected zombie villager hold each effect's
    /// attribute modifier (0.2F x 2 for Speed II), once.
    #[test]
    fn a_conversion_stores_the_copied_effects_modifiers() {
        use sunrise_sim::mobs::finalize::{Attr, modifier_amount, value};
        let speed = [("minecraft:movement_speed", 0.5)];
        let mut villager = test_mob(Species::Villager, "minecraft:villager", &speed);
        let mut villager_synced = synced_of(&villager);
        villager.add_effect(&mut villager_synced, "minecraft:speed", -1, 1);
        let mut zombie = test_mob(Species::ZombieVillager, "minecraft:zombie_villager", &speed);
        let mut zombie_synced = synced_of(&zombie);
        to_zombie_villager(
            (&villager, &villager_synced),
            (&mut zombie, &mut zombie_synced),
        );
        assert_eq!(
            modifier_amount(&zombie, Attr::MovementSpeed, "minecraft:effect.speed"),
            Some(0.400_000_005_960_464_5)
        );
        assert_eq!(value(&zombie, Attr::MovementSpeed), 0.700_000_002_980_232_2);
        let mut cured = test_mob(Species::Villager, "minecraft:villager", &speed);
        let mut cured_synced = synced_of(&cured);
        to_villager(
            (&zombie, &zombie_synced),
            (&mut cured, &mut cured_synced),
            false,
        );
        assert_eq!(
            modifier_amount(&cured, Attr::MovementSpeed, "minecraft:effect.speed"),
            Some(0.400_000_005_960_464_5)
        );
        let held = cured.extra.attributes.as_ref().unwrap();
        assert_eq!(
            held.modifiers
                .iter()
                .filter(|x| x.id == "minecraft:effect.speed")
                .count(),
            1
        );
    }

    /// #478: the copies go through `addEffect`, so a poisoned, regenerating
    /// villager's infection leaves the undead zombie villager with neither
    /// (`canBeAffected`), while its Speed comes along with the modifier and
    /// the icon flag it had.
    #[test]
    fn an_infected_villager_keeps_only_the_effects_a_zombie_villager_takes() {
        use sunrise_sim::mobs::finalize::{Attr, modifier_amount};
        let speed = [("minecraft:movement_speed", 0.5)];
        let mut villager = test_mob(Species::Villager, "minecraft:villager", &speed);
        let mut villager_synced = synced_of(&villager);
        villager.add_effect(&mut villager_synced, "minecraft:poison", 200, 0);
        villager.add_effect(&mut villager_synced, "minecraft:regeneration", 200, 0);
        villager.add_effect(&mut villager_synced, "minecraft:speed", 200, 0);
        villager.extra.effects[2].show_icon = false;
        let mut zombie = test_mob(Species::ZombieVillager, "minecraft:zombie_villager", &speed);
        let mut zombie_synced = synced_of(&zombie);
        std::sync::Arc::make_mut(&mut zombie.kind).flags.undead = true;
        to_zombie_villager(
            (&villager, &villager_synced),
            (&mut zombie, &mut zombie_synced),
        );
        let held: Vec<_> = zombie
            .extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration, e.amplifier, e.show_icon))
            .collect();
        assert_eq!(held, [("minecraft:speed", 200, 0, false)]);
        assert_eq!(
            modifier_amount(&zombie, Attr::MovementSpeed, "minecraft:effect.speed"),
            Some(0.200_000_002_980_232_24)
        );
    }

    /// `ConversionType.convertCommon` copies Silent, NoAI, LeftHanded,
    /// NoGravity and Invulnerable onto the mob that replaces the old one.
    #[test]
    fn infection_and_the_cure_keep_the_common_flags() {
        let mob = |species, name: &str| test_mob(species, name, &[]);
        let mut villager = mob(Species::Villager, "minecraft:villager");
        let mut villager_synced = synced_of(&villager);
        villager_synced.set_silent(true);
        villager_synced.set_no_ai(true);
        villager_synced.set_no_gravity(true);
        let mut villager_base = base_of(&villager);
        villager_base.flags.insert(BaseFlags::INVULNERABLE);
        villager_synced.set_left_handed(true);
        villager.extra.passenger = true;
        let mut zombie = mob(Species::ZombieVillager, "minecraft:zombie_villager");
        let mut zombie_synced = synced_of(&zombie);
        assert!(!zombie_synced.silent() && !zombie_synced.no_ai() && !zombie_synced.left_handed());
        assert!(!zombie.extra.passenger);
        let mut zombie_base = base_of(&zombie);
        convert_to_zombie_villager(
            &villager,
            &villager_base,
            villager_synced.read(),
            &mut zombie,
            &mut zombie_base,
            &mut zombie_synced,
        );
        assert!(zombie_synced.silent());
        assert!(zombie_synced.no_ai());
        assert!(zombie_synced.no_gravity());
        assert!(zombie_base.flags.contains(BaseFlags::INVULNERABLE));
        assert!(zombie_synced.left_handed());
        assert!(zombie.extra.passenger);
        let mut cured = mob(Species::Villager, "minecraft:villager");
        let mut cured_synced = synced_of(&cured);
        let mut cured_base = base_of(&cured);
        convert_to_villager(
            &zombie,
            &zombie_base,
            zombie_synced.read(),
            &mut cured,
            &mut cured_base,
            &mut cured_synced,
            true,
        );
        assert!(cured_synced.silent());
        assert!(cured_synced.no_ai());
        assert!(cured_synced.no_gravity());
        assert!(cured_base.flags.contains(BaseFlags::INVULNERABLE));
        assert!(cured_synced.left_handed());
        assert!(cured.extra.passenger);
        // The cure keeps no equipment: picked-up gear drops, cursed gear goes
        // to the inventory, the rest vanishes.
        use sunrise_sim::mobs::finalize::{
            FEET, HEAD, MAINHAND, item_stack, set_drop_chance, set_item, set_item_stack,
        };
        let mut gear = mob(Species::ZombieVillager, "minecraft:zombie_villager");
        set_item(&mut gear, MAINHAND, "minecraft:iron_sword");
        set_drop_chance(&mut gear, MAINHAND, 2.0);
        set_item(&mut gear, HEAD, "minecraft:iron_helmet");
        let mut boots = ItemStack::new("minecraft:iron_boots", 1);
        boots.set_crafting_enchantments(vec![("minecraft:binding_curse".into(), 1)]);
        set_item_stack(&mut gear, FEET, boots);
        let gear_synced = synced_of(&gear);
        let mut bare = mob(Species::Villager, "minecraft:villager");
        let mut bare_synced = synced_of(&bare);
        let drops = to_villager((&gear, &gear_synced), (&mut bare, &mut bare_synced), true);
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].item.as_ref(), "minecraft:iron_sword");
        for slot in 0..=5 {
            assert!(item_stack(&bare, slot).is_none(), "slot {slot}");
        }
        let kept = &villager::ext(&bare).unwrap().inventory;
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].item.as_ref(), "minecraft:iron_boots");
    }

    /// `finishConversion`'s `ConversionType.SINGLE`: the cured villager takes the zombie villager's vehicle and its first passenger.
    #[test]
    #[ignore = "daily"]
    fn the_cure_moves_the_vehicle_and_the_first_passenger_to_the_villager() {
        use crate::game::native_entity_refs::tests::with_resident_game;
        use crate::game::server_side::{actors::ActorRef, ride_transitions::RideCause};
        use sunrise_gameplay_common::game::creatures::SpawnSite;
        use sunrise_sim::store::occupant::ServerOccupant;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let at = [0.5, 64.0, 0.5];
                let pig = game
                    .spawn_mob(lp, "minecraft:pig", at, true, SpawnSite::Raw)
                    .unwrap();
                let zombie = game
                    .spawn_mob(lp, "minecraft:zombie_villager", at, true, SpawnSite::Raw)
                    .unwrap();
                let chicken = game
                    .spawn_mob(lp, "minecraft:chicken", at, true, SpawnSite::Raw)
                    .unwrap();
                let actor = |id: u32| ActorRef::Entity(mod_api::EntityId::new(id).unwrap());
                for (rider, vehicle) in [(zombie, pig), (chicken, zombie)] {
                    let seated = game.start_riding_actor(
                        lp,
                        actor(rider),
                        actor(vehicle),
                        true,
                        RideCause::Load,
                    );
                    assert!(seated.is_ok(), "{rider} boards {vehicle}");
                }
                let key = game.mob_key_by_id(lp, zombie).unwrap();
                villager::ext_mut(lp.common.lv.bodies.mobs.get_mut(key).unwrap()).cure =
                    Some(zombie_villager::Cure {
                        time: 0,
                        starter: None,
                    });
                game.cure_zombie_villager(lp, zombie);
                let store = &lp.common.lv.store;
                let occupant = |id: u32| -> ServerOccupant {
                    store.by_id(mod_api::EntityId::new(id).unwrap()).unwrap()
                };
                let riding = store.riding();
                let seated = riding.passengers_of(occupant(pig));
                assert_eq!(seated.len(), 1);
                let cured = seated[0];
                let cured_key = cured.entity_key().unwrap();
                assert_eq!(
                    lp.common.lv.bodies.mobs.get(cured_key).unwrap().species(),
                    Species::Villager
                );
                assert_eq!(riding.first_passenger(cured), Some(occupant(chicken)));
                assert!(!riding.is_passenger(occupant(zombie)));
                assert!(!riding.has_passengers(occupant(zombie)));
            });
        });
    }

    fn count_of(lp: &crate::game::server_side::ServerTurn, species: Species) -> usize {
        let mobs = &lp.common.lv.bodies.mobs;
        mobs.iter().filter(|(_, m)| m.species() == species).count()
    }

    /// `Mob.convertTo` discards the cured zombie villager, so its next cure step finds nothing to convert.
    #[test]
    #[ignore = "daily"]
    fn the_cure_discards_the_zombie_villager_once() {
        use crate::game::native_entity_refs::tests::with_resident_game;
        use sunrise_gameplay_common::game::creatures::SpawnSite;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let at = [0.5, 64.0, 0.5];
                let zombie = game
                    .spawn_mob(lp, "minecraft:zombie_villager", at, true, SpawnSite::Raw)
                    .unwrap();
                let key = game.mob_key_by_id(lp, zombie).unwrap();
                villager::ext_mut(lp.common.lv.bodies.mobs.get_mut(key).unwrap()).cure =
                    Some(zombie_villager::Cure {
                        time: 0,
                        starter: None,
                    });
                game.cure_zombie_villager(lp, zombie);
                assert!(game.mob_key_by_id(lp, zombie).is_none());
                assert!(!lp.common.lv.store.is_live(key));
                assert_eq!(count_of(lp, Species::ZombieVillager), 0);
                assert_eq!(count_of(lp, Species::Villager), 1);
                game.cure_zombie_villager(lp, zombie);
                assert_eq!(count_of(lp, Species::Villager), 1, "no second villager");
            });
        });
    }

    /// `Zombie.killedEntity` on Hard discards the infected villager, so a repeated kill notice finds no victim.
    #[test]
    #[ignore = "daily"]
    fn the_infection_discards_the_villager_once() {
        use crate::game::native_entity_refs::tests::with_resident_game;
        use sunrise_gameplay_common::game::creatures::SpawnSite;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.level_data.health_rules.difficulty = Difficulty::Hard;
                let at = [0.5, 64.0, 0.5];
                let killer = game
                    .spawn_mob(lp, "minecraft:zombie", at, true, SpawnSite::Raw)
                    .unwrap();
                let victim = game
                    .spawn_mob(lp, "minecraft:villager", at, true, SpawnSite::Raw)
                    .unwrap();
                let key = game.mob_key_by_id(lp, victim).unwrap();
                game.with_mob_synced(lp, key, |w| w.set_health(0.0));
                game.zombie_killed(lp, killer, victim);
                assert!(game.mob_key_by_id(lp, victim).is_none());
                assert!(!lp.common.lv.store.is_live(key));
                assert_eq!(count_of(lp, Species::Villager), 0);
                assert_eq!(count_of(lp, Species::ZombieVillager), 1);
                game.zombie_killed(lp, killer, victim);
                assert_eq!(
                    count_of(lp, Species::ZombieVillager),
                    1,
                    "no second zombie villager"
                );
            });
        });
    }
}
