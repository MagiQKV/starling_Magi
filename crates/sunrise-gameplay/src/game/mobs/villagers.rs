//! What villagers do with each other and with the player: gossip and
//! reputation, sharing food and wares, picking up dropped items, making
//! babies, calling iron golems and the prices they ask.
use crate::game::ServerGame;
use crate::game::server_side::lan_entities::candidate_entity_id;
use crate::game::server_side::natural_spawning::NewMob;
use crate::game::server_side::trading::mob_body;
use sunrise_core::{geometry::Vec3, position::BlockPos};
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    gossip::{self, GossipType},
    merchant::TradeFeedback,
    mobs::{Mob, Species, entity_sounds::full_id, spawning, villager, villager_brain},
    store::{base::EntityBase, key::EntityKey},
};

pub(in crate::game::server_side) fn block_of(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}
impl villager_brain::TradingPlayers for crate::game::server_side::ServerAtRef<'_, '_> {
    fn trading_player(&self, villager: u32) -> Option<villager_brain::TradingPlayer> {
        if let Some(station) = &self.lp.common.pl.station
            && station
                .merchant
                .as_ref()
                .is_some_and(|merchant| merchant.mob == Some(villager))
        {
            return Some(villager_brain::TradingPlayer {
                uuid: self.g.common.level.player_uuid,
                hero: self.g.hero_amplifier(self.lp),
                paying: station.inputs.iter().any(Option::is_some),
            });
        }
        let host = self.g.server.lan.as_ref()?;
        let (conn, screen) = self.g.lan_trade_screen(self.lp, villager)?;
        let guest = host.hub.guest(conn)?;
        let read = self.g.command_guest_read(self.lp, conn)?;
        Some(villager_brain::TradingPlayer {
            uuid: Some(sunrise_sim::lan::playerdata::uuid_ints(guest.uuid)),
            hero: read.progress.effects.amplifier("hero_of_the_village"),
            paying: screen.slots[..2].iter().any(Option::is_some),
        })
    }
}

impl ServerGame<'_> {
    pub(in crate::game::server_side) fn villager_key(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        let key = self.mob_key_by_id(lp, id)?;
        (lp.common.lv.bodies.mobs.get(key)?.species() == Species::Villager).then_some(key)
    }
    pub(in crate::game::server_side) fn item_max_stack(&self, item: &str) -> u32 {
        self.items().get(item).map_or(64, |i| i.max_stack)
    }
    /// `UseBonemeal.tick`'s `BoneMealItem.growCrop` for villager `id` on `pos`, with level event 1505.
    pub(in crate::game::server_side) fn villager_bonemeal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        pos: BlockPos,
    ) {
        let Some(key) = self.villager_key(lp, id) else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let inventory = &villager::ext_mut(m).inventory;
        let Some(slot) = inventory
            .iter()
            .position(|s| s.count > 0 && &*s.item == "minecraft:bone_meal")
        else {
            return;
        };
        let mut stack = inventory[slot].clone();
        let ask = self.bonemeal(lp, pos, false, &mut stack);
        let grown = ask.crop.unwrap_or_else(|| {
            self.with_level(lp, |b, level, ticks| {
                b.grow_crop(level, ticks, pos, ask.check)
            })
        });
        // A canceled `BonemealEvent` that succeeded uses none of the meal.
        if grown && ask.crop != Some(true) {
            stack.count = stack.count.saturating_sub(1);
        }
        // The event's host may have removed the villager.
        let Some(key) = self.villager_key(lp, id) else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let inventory = &mut villager::ext_mut(m).inventory;
        if slot < inventory.len() {
            if stack.count == 0 {
                inventory.remove(slot);
            } else {
                inventory[slot] = stack;
            }
        }
        if grown {
            villager_brain::bonemeal_grown(m, self.level_data.game_time);
            lp.common
                .lv
                .level_events
                .push(sunrise_world::level::LevelEvent::LevelEvent {
                    id: 1505,
                    pos,
                    data: 15,
                    source: None,
                });
            let _ = self.server_process_level_events(lp);
        }
    }
    /// `WorkAtComposter.useWorkstation`: the farmer makes bread, then composts seeds.
    pub(in crate::game::server_side) fn villager_work_at_composter(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        pos: [i32; 3],
    ) {
        if self.composter_level(lp, pos).is_none() {
            return;
        }
        self.villager_make_bread(lp, key);
        self.villager_compost_items(lp, key, pos);
    }
    /// `WorkAtComposter.makeBread`: up to three loaves from nine wheat; what does not fit drops.
    pub(in crate::game::server_side) fn villager_make_bread(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let max_stack = self.item_max_stack("minecraft:bread");
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let e = villager::ext_mut(m);
        if e.count_item("minecraft:bread") > 36 {
            return;
        }
        let loaves = (e.count_item("minecraft:wheat") / 3).min(3);
        if loaves == 0 {
            return;
        }
        e.remove_item("minecraft:wheat", loaves * 3);
        let left = e.add_item(ItemStack::new("minecraft:bread", loaves), max_stack);
        if let Some(rest) = left
            && let Some(p) = lp.common.lv.store.base(key).map(|b| b.position())
        {
            // spawnAtLocation(level, stack, 0.5F)
            self.spawn_item(lp, rest, [p.x, p.y + 0.5, p.z], [0.0, 0.2, 0.0], 10);
        }
    }
    /// `BehaviorUtils.throwItem`: toss a stack from a villager's hand toward
    /// a point.
    pub(in crate::game::server_side) fn villager_throw(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        from: Vec3,
        eye: f64,
        to: Vec3,
        stack: ItemStack,
    ) {
        // The hand drop and the velocity are the float 0.3F, widened.
        let k = f64::from(0.3_f32);
        let at = [from.x, eye - k, from.z];
        let d = Vec3::new(to.x - from.x, to.y - from.y, to.z - from.z).normalize();
        self.spawn_item(lp, stack, at, [d.x * k, d.y * k, d.z * k], 10);
    }

    /// `TradeWithVillager.tick` for one pair: gossip, then surplus food and wanted wares tossed over.
    pub(in crate::game::server_side) fn villager_meet(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        a: u32,
        b: u32,
    ) {
        let (Some(ka), Some(kb)) = (self.villager_key(lp, a), self.villager_key(lp, b)) else {
            return;
        };
        let now = self.level_data.game_time;
        let professions = self.stations().professions.clone();
        let Some(meeting) = self.with_lent_mobs(lp, |g, _, rows| {
            villager::meet(rows, ka, kb, now, server_world_items!(g), &professions)
        }) else {
            return;
        };
        for stack in meeting.thrown {
            self.villager_throw(lp, meeting.from, meeting.eye, meeting.to, stack);
        }
        if meeting.gossiped {
            self.villager_golem_check(lp, a, 5);
        }
    }

    /// `Villager.spawnGolemIfNeeded`: enough villagers nearby that slept recently and saw no golem summon one.
    pub(in crate::game::server_side) fn villager_golem_check(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        needed: usize,
    ) {
        let Some(key) = self.villager_key(lp, id) else {
            return;
        };
        let now = self.level_data.game_time;
        let Some(near) = self.with_lent_mobs(lp, |_, _, rows| {
            villager::golem_summoners(&*rows, key, now, needed)
        }) else {
            return;
        };
        let Some(at) = mob_body(lp, key).map(|(_, base)| block_of(base.position())) else {
            return;
        };
        if self.try_spawn_iron_golem(lp, at) {
            for k in near {
                if let Some(m) = lp.common.lv.bodies.mobs.get_mut(k) {
                    villager_brain::golem_detected(m, now);
                }
            }
        }
    }
    /// `SpawnUtil.trySpawnMob(IRON_GOLEM, ...)`: a golem near `start`, with its ambient sound.
    pub(in crate::game::server_side) fn try_spawn_iron_golem(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        start: [i32; 3],
    ) -> bool {
        let Some(kind) = self
            .common
            .res
            .mob_types()
            .get("minecraft:iron_golem")
            .cloned()
        else {
            return false;
        };
        let id = candidate_entity_id(self.server.next_entity);
        let mut random = lp.common.lv.world.random.get().clone();
        let (own, uuid) = sunrise_sim::mobs::living_random();
        let golem = villager::summon_golem(
            &crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            }
            .mob_world_base(&[]),
            start,
            &mut random,
            |random, at, yaw| {
                let m = Mob::with_random(kind.clone(), yaw, own.clone());
                let mut new = Self::unadmitted_mob(id, uuid, at, m)?;
                villager::finalize_summoned_golem(&mut new.mob, &mut new.synced, random);
                Some(new)
            },
        );
        *lp.common.lv.world.random.get_mut() = random;
        let Some(Some(new)) = golem else {
            return false;
        };
        self.server.next_entity = id;
        let sound = new.mob.kind.sounds[0];
        if !sound.is_empty() {
            let at = new.mob.center(&new.base).components();
            self.server_play_sound(&format!("minecraft:{sound}"), at, 1.0, 1.0);
        }
        let NewMob {
            base,
            cold,
            mob,
            synced,
            rides,
            ..
        } = new;
        let key = self.admit_new_mob_with_synced(lp, base, cold, mob, &synced);
        self.seat_pending_rides(lp, &rides);
        if self.announce_fresh_join(lp, key, id) {
            self.lan_add_joined(lp, key);
        }
        true
    }

    /// `VillagerMakeLove.tryToGiveBirth`: both eat, a free bed within 48 blocks is taken for the baby child.
    pub(in crate::game::server_side) fn villager_birth(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        parent: u32,
        partner: u32,
        child: Option<([i32; 3], Option<u8>)>,
    ) {
        let (Some(ka), Some(kb)) = (
            self.villager_key(lp, parent),
            self.villager_key(lp, partner),
        ) else {
            return;
        };
        if let Some(m) = lp.common.lv.bodies.mobs.get_mut(kb) {
            villager::ext_mut(m).eat_and_digest(server_world_items!(self));
        }
        let Some(from) = lp.common.lv.store.base(ka).map(|b| b.position()) else {
            return;
        };
        let Some((bed, variant)) = child else {
            // VillagerMakeLove: entity event 13 for the partner, then the parent.
            for id in [partner, parent] {
                self.mob_event_particles(lp, id, 13);
            }
            return;
        };
        let variant = variant.unwrap_or_else(|| {
            let facts = self.common.biome_facts(
                &lp.common,
                lp.lv.streaming.biome_zoom,
                from.x.floor() as i32,
                from.y.floor() as i32,
                from.z.floor() as i32,
            );
            spawning::villager_type(&facts)
        });
        if let Some(m) = lp.common.lv.bodies.mobs.get_mut(kb) {
            m.extra.age = 6000;
        }
        // A failed join leaves no child to own the bed and keeps both parents' breeding ages.
        let Some(id) = self.spawn_mob_raw(lp, "minecraft:villager", [from.x, from.y, from.z], true)
        else {
            return;
        };
        if let Some(child) = self.mob_object_mut(lp, id) {
            child.extra.variant = variant;
            child.extra.profession = Default::default();
            child.extra.age = -24000;
            child.extra.bed = Some(bed);
        }
        if let Some(key) = self.mob_key_by_id(lp, id) {
            self.lan_add_joined(lp, key);
        }
        // VillagerMakeLove.giveBirth: entity event 12 for the child.
        self.mob_event_particles(lp, id, 12);
    }
    /// `Level.broadcastEntityEvent` of an event whose `handleEntityEvent` draws particles about the mob.
    pub(in crate::game) fn mob_event_particles(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        event: i8,
    ) {
        let Some(at) = self
            .mob_key_by_id(lp, id)
            .and_then(|key| lp.common.lv.store.base(key))
            .map(|base| base.position().components())
        else {
            return;
        };
        self.lan_entity_event(lp, id as i32, event, at);
    }

    /// `NearestItemSensor.doTick` for the villagers whose sensor is due: the nearest wanted dropped item in sight.
    pub(in crate::game::server_side) fn villager_item_sense(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let no_items = lp.common.lv.bodies.items.is_empty();
        let mut due = Vec::new();
        {
            let tick_pass = lp.lv.tick_pass;
            let lv = &mut lp.common.lv;
            let living = &lv.bodies.living;
            lv.bodies
                .mobs
                .for_each_species_mut(Species::Villager, |key, m| {
                    if living.get(key).is_some_and(|c| c.ticked_pass == tick_pass)
                        && villager_brain::take_item_scan(m)
                    {
                        if no_items {
                            villager_brain::set_wanted_item(m, None);
                        } else {
                            due.push(key);
                        }
                    }
                });
        }
        if due.is_empty() {
            return;
        }
        let picks_up = self
            .common
            .res
            .items()
            .item_tags
            .get("minecraft:villager_picks_up")
            .cloned();
        let professions = self.stations().professions.clone();
        let mob_at = crate::game::server_side::ServerAtRef {
            g: &*self,
            lp: &*lp,
        };
        let w = mob_at.mob_world_base(&[]);
        let lv = &lp.common.lv;
        let mut found = Vec::new();
        for key in due {
            let (Some(m), Some(base)) = (lv.bodies.mobs.get(key), lv.store.base(key)) else {
                continue;
            };
            let pos = base.position();
            let area = m.bounds(base).inflate(Vec3::new(32.0, 16.0, 32.0));
            let requested = villager::requested_items(m, &professions);
            let eye = Vec3::new(pos.x, m.eye_y(base), pos.z);
            let mut best: Option<(f64, Vec3)> = None;
            for item_key in crate::mob_level::dropped_in(&lv.store, &lv.bodies.items, area) {
                let (Some(e), Some(item_base)) =
                    (lv.bodies.items.get(item_key), lv.store.base(item_key))
                else {
                    continue;
                };
                let item_pos = item_base.position();
                let d = item_pos.distance_squared(pos);
                if best.is_some_and(|(b, _)| d >= b) || d >= 32.0 * 32.0 {
                    continue;
                }
                let item = &e.stack.item;
                let wants = e
                    .stack
                    .villager_food(world_items!(self).get(item))
                    .is_some()
                    || picks_up.as_ref().is_some_and(|t| t.contains(&**item))
                    || requested.iter().any(|key| key == &**item);
                let fits =
                    villager::ext(m).is_none_or(|x| x.can_add(&e.stack, self.item_max_stack(item)));
                // ItemEntity's eye height is 0.2125.
                let at = Vec3::new(item_pos.x, item_pos.y + 0.2125, item_pos.z);
                if wants && fits && w.line_of_sight(eye, at) {
                    best = Some((d, item_pos));
                }
            }
            found.push((key, best.map(|(_, p)| [p.x, p.y, p.z])));
        }
        drop(w);
        for (key, at) in found {
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                villager_brain::set_wanted_item(m, at);
            }
        }
    }
    /// `Mob.aiStep` item pickup for villagers (`InventoryCarrier`): food, seeds and wares, from within a block.
    pub(in crate::game::server_side) fn villager_pickups(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let griefing = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING);
        if lp.common.lv.bodies.items.is_empty() || (!griefing && !self.grief_hooked()) {
            return;
        }
        let picks_up = self
            .common
            .res
            .items()
            .item_tags
            .get("minecraft:villager_picks_up")
            .cloned();
        let professions = self.stations().professions.clone();
        let villagers: Vec<EntityKey> = lp.common.lv.bodies.mobs.iter().map(|(k, _)| k).collect();
        for key in villagers {
            let Some((m, base)) = mob_body(lp, key) else {
                continue;
            };
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key) else {
                continue;
            };
            let mob_id = base.id.get();
            if m.species() != Species::Villager
                || !synced.alive()
                || !lp.lv.was_ticked(&lp.common.lv.bodies, key)
                || !self.entity_grief(lp, mob_id, griefing)
            {
                continue;
            }
            let (pos, half) = (base.position(), f64::from(m.width()) / 2.0 + 1.0);
            let top = f64::from(m.height());
            let reach = sunrise_core::geometry::Aabb::new(
                Vec3::new(pos.x - half, pos.y - 0.25, pos.z - half),
                Vec3::new(pos.x + half, pos.y + top, pos.z + half),
            );
            let requested = villager::requested_items(m, &professions);
            let candidates = crate::mob_level::dropped_in(
                &lp.common.lv.store,
                &lp.common.lv.bodies.items,
                reach,
            );
            for item_key in candidates {
                let lv = &lp.common.lv;
                let (Some(e), Some(item_base)) =
                    (lv.bodies.items.get(item_key), lv.store.base(item_key))
                else {
                    continue;
                };
                let at = item_base.position();
                let near = (at.x - pos.x).abs() <= half
                    && (at.z - pos.z).abs() <= half
                    && at.y >= pos.y - 0.25
                    && at.y <= pos.y + top;
                if item_base.is_removed() || !near || e.pickup_delay > 0 {
                    continue;
                }
                let item = e.stack.item.clone();
                let wants = e
                    .stack
                    .villager_food(world_items!(self).get(&item))
                    .is_some()
                    || picks_up.as_ref().is_some_and(|t| t.contains(&*item))
                    || requested.iter().any(|key| key == &*item);
                if !wants {
                    continue;
                }
                let max = self.item_max_stack(&item);
                let before = e.clone();
                let stack = before.stack.clone();
                let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
                    break;
                };
                if !villager::ext_mut(mob).can_add(&stack, max) {
                    continue;
                }
                self.mob_item_pickup_trigger(lp, key, &before);
                let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
                    break;
                };
                let rest = villager::ext_mut(mob).add_item(stack, max);
                if rest.as_ref().is_none_or(|r| r.count < before.stack.count) {
                    self.server_mob_take_item(lp, item_key, &before, mob_id);
                }
                match rest.map(|r| r.count) {
                    None => {
                        self.remove_dropped(lp, item_key);
                    }
                    Some(count) => {
                        if let Some(e) = lp.common.lv.bodies.items.get_mut(item_key) {
                            e.stack.count = count;
                        }
                        self.sync_item_slots(lp, item_key, true);
                    }
                }
            }
        }
    }

    /// The UUID of a player by connection (None for the host).
    pub fn player_uuid_of(
        &self,
        _lp: &crate::game::server_side::ServerTurn,
        who: Option<u32>,
    ) -> Option<[i32; 4]> {
        let uuid = match who {
            None => return self.common.level.player_uuid,
            // While that guest acts, its UUID is the actor's.
            Some(conn) if self.server.players.actor_conn() == Some(conn) => {
                self.server.players.actor_uuid()?
            }
            Some(conn) => self.server.lan.as_ref()?.hub.guest(conn)?.uuid,
        };
        Some(sunrise_sim::lan::playerdata::uuid_ints(uuid))
    }
    /// Complete this hit before another hit can publish its effects: reputation and anger, damage broadcast, then sounds.
    pub(in crate::game::server_side) fn settle_villager_hurt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let Some(ext) = mob.extra.villager.as_mut() else {
            return;
        };
        let (player, damage) = (
            ext.pending_hurt_player.take(),
            ext.pending_hurt_damage.take(),
        );
        let sounds = std::mem::take(&mut ext.pending_hurt_sounds);
        let Some((id, at)) = lp
            .common
            .lv
            .store
            .base(key)
            .map(|base| (base.id.get(), base.position().components()))
        else {
            return;
        };
        if let Some(player) = player {
            self.villager_prices_changed(
                lp,
                id,
                Some(player.uuid),
                TradeFeedback::AtHurt(player.trade_pitch),
            );
            if player.angry
                && let Some(host) = &self.server.lan
            {
                host.hub.entity_event(lp.lv.hub_level(), id as i32, 13);
            }
        }
        if let Some((source, cause)) = damage
            && let Some(host) = &self.server.lan
        {
            let direct = cause.filter(|_| super::combat::melee(source.kind));
            let kind = sunrise_gameplay_common::game::creatures::source_damage_type(source);
            let players = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            host.hub.damage_event(
                lp.lv.hub_level(),
                id as i32,
                kind,
                cause,
                direct,
                at,
                &players,
            );
        }
        for villager::HurtSound(name, at, volume, pitch) in sounds.into_iter().flatten() {
            let name = full_id(name);
            self.play_immediate_level_sound(
                lp,
                super::level_sounds_common::LevelSound::new(&name, at, volume, pitch),
            );
        }
    }
    /// `Villager.tellWitnessesThatIWasMurdered`: the villagers that saw `killer` (None: the host) kill one remember it.
    pub fn villager_murdered(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        victim: &Mob,
        base: &EntityBase,
        by_player: bool,
        killer: Option<u32>,
    ) {
        if victim.species() != Species::Villager || !by_player {
            return;
        }
        let Some(uuid) = self.player_uuid_of(lp, killer) else {
            return;
        };
        let lv = &lp.common.lv;
        let rides = self.mob_rides(lp);
        let snapshot: Vec<_> = lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(k, _)| {
                let r = sunrise_sim::mobs::mob_read(&lv.bodies.mobs, &lv.store, k)?;
                Some(r.mob.seen(r.base, r.synced, &rides, None, self.items()))
            })
            .collect();
        let witnesses = villager_brain::murder_witnesses(
            &mut victim.clone(),
            base,
            &crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            }
            .mob_world_base(&snapshot),
        );
        for id in witnesses {
            let Some(m) = self.mob_object_mut(lp, id) else {
                continue;
            };
            villager::ext_mut(m).gossips.add(
                uuid,
                GossipType::MajorNegative,
                gossip::REPUTATION_CHANGE_PER_EVENT,
            );
        }
    }
    /// Retain the accepted trade's actual player until the eligible mob AI phase, including across menu close.
    pub(in crate::game::server_side) fn villager_trade_pending(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        let Some(player) = self.player_uuid_of(lp, self.server.players.actor_conn()) else {
            return;
        };
        let Some(key) = self.villager_key(lp, id) else {
            return;
        };
        if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
            villager::ext_mut(m).last_traded_player = Some(player);
        }
    }
    /// The TRADE reputation event from the player `uuid` (a guest's too).
    pub(in crate::game::server_side) fn villager_traded_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        uuid: [i32; 4],
    ) {
        let Some(key) = self.villager_key(lp, id) else {
            return;
        };
        if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
            villager::ext_mut(m).gossips.add(
                uuid,
                GossipType::Trading,
                gossip::REPUTATION_CHANGE_PER_TRADE,
            );
        }
        // Villager.customServerAiStep after a trade: entity event 14.
        self.mob_event_particles(lp, id, 14);
        // onReputationEventFrom refreshes the current trading player's prices.
        self.villager_prices_changed(lp, id, Some(uuid), TradeFeedback::Current);
    }
    /// `Villager.updateSpecialPrices` for the players trading with villager `id`
    /// (only the player `only`, when given).
    pub(in crate::game::server_side) fn villager_prices_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        only: Option<[i32; 4]>,
        feedback: TradeFeedback,
    ) {
        self.lan_merchant_reputation(lp, id, only, feedback);
    }
    /// `Villager.restock` / `shouldRestock` with a trading player, at the
    /// brain's work step: the live offers on the screen take the step, priced
    /// for the player as the work step saw them; `updateSellItem` then picks
    /// the result and the yes/no voice. Later edits are the last write.
    pub(in crate::game::server_side) fn villager_offers_open(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        restock: villager_brain::RestockNotice,
    ) {
        let villager_brain::RestockNotice {
            mob: id,
            step,
            reputation,
            hero,
            pitch,
        } = restock;
        let refresh = |menu: &mut sunrise_sim::menu::Menu, env: &sunrise_sim::menu::Env| {
            if let Some(session) = menu.merchant.as_mut() {
                step.apply(&mut session.offers);
                session.reputation = reputation;
                session.hero = hero;
                session.update_special_prices();
            }
            menu.merchant_update_with_feedback(env.items, TradeFeedback::AtWork(pitch));
        };
        if let Some(conn) = self.lan_trade_conn(lp, id) {
            self.lan_merchant_op(lp, conn, None, true, refresh);
        }
    }
    /// `Villager.getPlayerReputation` of the local player.
    pub(in crate::game::server_side) fn villager_reputation(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> i32 {
        let Some(uuid) = self.common.level.player_uuid else {
            return 0;
        };
        self.villager_reputation_of(lp, id, uuid)
    }
    /// `Villager.getPlayerReputation` of the player `uuid`.
    pub fn villager_reputation_of(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
        uuid: [i32; 4],
    ) -> i32 {
        self.villager_key(lp, id)
            .and_then(|key| lp.common.lv.bodies.mobs.get(key))
            .and_then(villager::ext)
            .map_or(0, |e| e.gossips.reputation(uuid))
    }
    /// The Hero of the Village amplifier of the player, if any.
    pub(in crate::game) fn hero_amplifier(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<i32> {
        lp.common.pl.potion_effects.amplifier("hero_of_the_village")
    }
    /// `AbstractBedBlock.kickVillagerOutOfBed`: the first sleeping villager touching the head block wakes; whether one did.
    pub(in crate::game::server_side) fn kick_villager_out_of_bed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        head: [i32; 3],
    ) -> bool {
        let min = Vec3::new(f64::from(head[0]), f64::from(head[1]), f64::from(head[2]));
        let max = Vec3::new(min.x + 1.0, min.y + 1.0, min.z + 1.0);
        let lv = &lp.common.lv;
        let Some(id) = lv.bodies.mobs.iter().find_map(|(key, m)| {
            let base = lv.store.base(key)?;
            (m.species() == Species::Villager
                && villager::sleeping(m)
                && m.bounds(base).intersects_corners(min, max))
            .then(|| base.id.get())
        }) else {
            return false;
        };
        self.wake_villager(lp, id);
        true
    }
    /// Ask after this mob's tick Pre; its living tick applies the answer.
    pub(in crate::game::server_side) fn sync_sleeping_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        if !mod_api::__private::listened(mod_api::HookId::CanContinueSleeping)
            || !self.common.is_logical_server()
        {
            return;
        }
        let Some((m, base)) = mob_body(lp, key) else {
            return;
        };
        let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key) else {
            return;
        };
        if !synced.alive() || base.is_removed() {
            return;
        }
        let Some(pos) = villager::ext(m).and_then(|e| e.sleeping_pos) else {
            return;
        };
        let (id, kind) = (base.id.get(), m.kind.id.clone());
        let uuid = sunrise_sim::lan::playerdata::ints_uuid(self.uuid_for(lp, id));
        let bed = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let bed_exists = self
            .common
            .res
            .items()
            .block_tags
            .get("minecraft:beds")
            .is_some_and(|tag| tag.contains(&*self.common.res.facts().get(bed).name));
        let problem = self.sleep_problem(lp, bed_exists, false);
        let mut may_continue = None;
        self.native_can_continue_sleeping(lp, uuid, "", &kind, pos, problem, &mut may_continue);
        self.server.ordered.invalidate_all();
        if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
            villager::ext_mut(m).may_continue_sleeping =
                Some(may_continue.unwrap_or(problem.is_none()));
        }
    }
    /// `LivingEntity.stopSleeping` for the villager `id`, outside its own tick: it stands up and its bed is free.
    pub(in crate::game::server_side) fn wake_villager(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        let Some(key) = self.mob_key_by_id(lp, id) else {
            return;
        };
        if let Some(bed) = mob_body(lp, key).and_then(|(m, _)| villager::sleeping_pos(m)) {
            self.set_bed_occupied(lp, bed, false);
        }
        // The bed's hooks may have removed the villager.
        let Some((_, base)) = mob_body(lp, key).filter(|(_, base)| !base.is_removed()) else {
            return;
        };
        let mut base = *base;
        let level = sunrise_sim::stand_up::StandUpLevel {
            world: &lp.common.lv.world,
            registry: self.common.pack.assets.registry,
            facts: self.common.res.facts(),
            collision: self.common.collision,
            block_tags: &server_world_items!(self).block_tags,
            border: Some(lp.common.lv.border.geometry()),
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let woke = villager::wake(m, &mut base, self.level_data.game_time, Some(&level), None);
        if woke.is_some() {
            self.commit_base(lp, key, &base);
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

#[cfg(test)]
pub(in crate::game) mod entity_event_particle_tests {
    /// The raid sweat (42) and the dolphin's treasure hearts (38) are in the
    /// table that now decides which entity events draw particles.
    #[test]
    fn the_table_draws_the_raid_sweat_and_the_dolphin_event() {
        let kind = |entity, event| {
            sunrise_level::particle_options::entity_event_burst(entity, event).map(|(k, _)| k)
        };
        assert_eq!(kind("villager", 42), Some("splash"));
        assert_eq!(kind("dolphin", 38), Some("happy_villager"));
        assert_eq!(kind("villager", 2), None);
    }
}
