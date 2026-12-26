//! What villagers do with each other and with the player: gossip and
//! reputation, sharing food and wares, picking up dropped items, making
//! babies, calling iron golems and the prices they ask.
use crate::game::ServerGame;
use crate::game::server_side::lan_entities::candidate_entity_id;
use sunrise_core::{geometry::Vec3, position::BlockPos};
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    gossip::{self, GossipType},
    merchant::TradeFeedback,
    mobs::{Mob, Species, entity_sounds::full_id, spawning, villager, villager_brain},
};

pub(in crate::game::server_side) fn block_of(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}
impl villager_brain::TradingPlayers for ServerGame<'_> {
    fn trading_player(&self, villager: u32) -> Option<villager_brain::TradingPlayer> {
        if let Some(station) = &self.common.station
            && station
                .merchant
                .as_ref()
                .is_some_and(|merchant| merchant.mob == Some(villager))
        {
            return Some(villager_brain::TradingPlayer {
                uuid: self.common.level.player_uuid,
                hero: self.hero_amplifier(),
                paying: station.inputs.iter().any(Option::is_some),
            });
        }
        let host = self.server.lan.as_ref()?;
        let (conn, screen) = self.lan_trade_screen(villager)?;
        let guest = host.hub.guest(conn)?;
        Some(villager_brain::TradingPlayer {
            uuid: Some(sunrise_sim::lan::playerdata::uuid_ints(guest.uuid)),
            hero: guest.effects.amplifier("hero_of_the_village"),
            paying: screen.slots[..2].iter().any(Option::is_some),
        })
    }
}

impl ServerGame<'_> {
    pub(in crate::game::server_side) fn villager_index(&self, id: u32) -> Option<usize> {
        self.common
            .entities
            .mobs
            .iter()
            .position(|m| m.core.id == id && m.species() == Species::Villager)
    }
    pub(in crate::game::server_side) fn item_max_stack(&self, item: &str) -> u32 {
        self.items().get(item).map_or(64, |i| i.max_stack)
    }
    /// `UseBonemeal.tick`'s `BoneMealItem.growCrop`: villager `id`'s first
    /// bone meal on `pos`, with level event 1505 and the next crop to work
    /// on when it grew.
    pub(in crate::game::server_side) fn villager_bonemeal(&mut self, id: u32, pos: BlockPos) {
        let Some(i) = self.villager_index(id) else {
            return;
        };
        let inventory = &villager::ext_mut(&mut self.common.entities.mobs[i]).inventory;
        let Some(slot) = inventory
            .iter()
            .position(|s| s.count > 0 && &*s.item == "minecraft:bone_meal")
        else {
            return;
        };
        let mut stack = inventory[slot].clone();
        let ask = self.bonemeal(pos, false, &mut stack);
        let grown = ask.crop.unwrap_or_else(|| {
            self.with_level(|b, level, ticks| b.grow_crop(level, ticks, pos, ask.check))
        });
        // A canceled `BonemealEvent` that succeeded uses none of the meal.
        if grown && ask.crop != Some(true) {
            stack.count = stack.count.saturating_sub(1);
        }
        // The event's host may have moved the villager in `mobs`.
        let Some(i) = self.villager_index(id) else {
            return;
        };
        let m = &mut self.common.entities.mobs[i];
        let inventory = &mut villager::ext_mut(m).inventory;
        if slot < inventory.len() {
            if stack.count == 0 {
                inventory.remove(slot);
            } else {
                inventory[slot] = stack;
            }
        }
        if grown {
            villager_brain::bonemeal_grown(m, self.common.world.game_time);
            self.common
                .level_events
                .push(sunrise_world::level::LevelEvent::LevelEvent {
                    id: 1505,
                    pos,
                    data: 15,
                    source: None,
                });
            let _ = self.server_process_level_events();
        }
    }
    /// `WorkAtComposter.useWorkstation`: at a composter the farmer makes
    /// bread, then composts seeds.
    pub(in crate::game::server_side) fn villager_work_at_composter(
        &mut self,
        id: u32,
        pos: [i32; 3],
    ) {
        let Some(i) = self.villager_index(id) else {
            return;
        };
        if self.composter_level(pos).is_none() {
            return;
        }
        self.villager_make_bread(i);
        self.villager_compost_items(i, pos);
    }
    /// `WorkAtComposter.makeBread`: up to three loaves from nine wheat while
    /// the villager holds at most 36 bread; what does not fit drops.
    pub(in crate::game::server_side) fn villager_make_bread(&mut self, i: usize) {
        let max_stack = self.item_max_stack("minecraft:bread");
        let e = villager::ext_mut(&mut self.common.entities.mobs[i]);
        if e.count_item("minecraft:bread") > 36 {
            return;
        }
        let loaves = (e.count_item("minecraft:wheat") / 3).min(3);
        if loaves == 0 {
            return;
        }
        e.remove_item("minecraft:wheat", loaves * 3);
        let left = e.add_item(ItemStack::new("minecraft:bread", loaves), max_stack);
        if let Some(rest) = left {
            // spawnAtLocation(level, stack, 0.5F)
            let p = self.common.entities.mobs[i].core.position;
            self.spawn_item(rest, [p.x, p.y + 0.5, p.z], [0.0, 0.2, 0.0], 10);
        }
    }
    /// `BehaviorUtils.throwItem`: toss a stack from a villager's hand toward
    /// a point.
    pub(in crate::game::server_side) fn villager_throw(
        &mut self,
        from: Vec3,
        eye: f64,
        to: Vec3,
        stack: ItemStack,
    ) {
        // The hand drop and the velocity are the float 0.3F, widened.
        let k = f64::from(0.3_f32);
        let at = [from.x, eye - k, from.z];
        let d = Vec3::new(to.x - from.x, to.y - from.y, to.z - from.z).normalize();
        self.spawn_item(stack, at, [d.x * k, d.y * k, d.z * k], 10);
    }

    /// `TradeWithVillager.tick` for one pair: gossip (at most once in 1200
    /// ticks for both), then surplus food and wanted wares tossed over.
    pub(in crate::game::server_side) fn villager_meet(&mut self, a: u32, b: u32) {
        let (Some(ia), Some(ib)) = (self.villager_index(a), self.villager_index(b)) else {
            return;
        };
        let now = self.common.world.game_time;
        let items = server_world_items!(self);
        let professions = self.stations().professions.clone();
        let meeting = villager::meet(
            &mut self.common.entities.mobs,
            ia,
            ib,
            now,
            items,
            &professions,
        );
        for stack in meeting.thrown {
            self.villager_throw(meeting.from, meeting.eye, meeting.to, stack);
        }
        if meeting.gossiped {
            self.villager_golem_check(a, 5);
        }
    }

    /// `Villager.spawnGolemIfNeeded`: when enough villagers nearby that
    /// slept recently and saw no golem agree, an iron golem appears.
    pub(in crate::game::server_side) fn villager_golem_check(&mut self, id: u32, needed: usize) {
        let Some(i) = self.villager_index(id) else {
            return;
        };
        let now = self.common.world.game_time;
        let Some(near) = villager::golem_summoners(&self.common.entities.mobs, i, now, needed)
        else {
            return;
        };
        if self.try_spawn_iron_golem(block_of(self.common.entities.mobs[i].core.position)) {
            for j in near {
                villager_brain::golem_detected(&mut self.common.entities.mobs[j], now);
            }
        }
    }
    /// `SpawnUtil.trySpawnMob(IRON_GOLEM, ...)`: a golem near `start`, with
    /// the ambient sound `trySpawnMob` plays.
    pub(in crate::game::server_side) fn try_spawn_iron_golem(&mut self, start: [i32; 3]) -> bool {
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
        let mut random = self.common.world.random.clone();
        let golem = villager::summon_golem(
            &self.mob_world_base(&[]),
            start,
            &mut random,
            |random, at, yaw| {
                let mut m = Mob::new(id, kind.clone(), at, yaw);
                villager::finalize_summoned_golem(&mut m, random);
                m
            },
        );
        self.common.world.random = random;
        let Some(golem) = golem else {
            return false;
        };
        self.server.next_entity = id;
        let sound = golem.kind.sounds[0];
        if !sound.is_empty() {
            let at = golem.center();
            self.server_play_sound(&format!("minecraft:{sound}"), at, 1.0, 1.0);
        }
        self.common.entities.mobs.push(golem);
        self.admit_new_mobs(self.common.entities.mobs.len() - 1);
        true
    }

    /// `VillagerMakeLove.tryToGiveBirth`: both eat, a free bed within 48
    /// blocks is taken for the child, who is a baby villager of one of
    /// three villager types.
    pub(in crate::game::server_side) fn villager_birth(
        &mut self,
        parent: u32,
        partner: u32,
        child: Option<([i32; 3], Option<u8>)>,
    ) {
        let (Some(ia), Some(ib)) = (self.villager_index(parent), self.villager_index(partner))
        else {
            return;
        };
        villager::ext_mut(&mut self.common.entities.mobs[ib])
            .eat_and_digest(server_world_items!(self));
        let from = self.common.entities.mobs[ia].core.position;
        let Some((bed, variant)) = child else {
            // VillagerMakeLove: entity event 13 for the partner, then the parent.
            for i in [ib, ia] {
                let id = self.common.entities.mobs[i].core.id;
                self.mob_event_particles(id, 13);
            }
            return;
        };
        let variant = variant.unwrap_or_else(|| {
            let facts = self.common.biome_facts(
                from.x.floor() as i32,
                from.y.floor() as i32,
                from.z.floor() as i32,
            );
            spawning::villager_type(&facts)
        });
        self.common.entities.mobs[ib].extra.age = 6000;
        let Some(id) = self.spawn_mob_raw("minecraft:villager", [from.x, from.y, from.z], true)
        else {
            // `VillagerMakeLove.tryToGiveBirth` releases the child's bed when
            // `breed` fails. Here POI tickets derive from resident villagers'
            // beds: selection has not claimed one, and a rejected join leaves
            // no child to own it. Keep both parents' already-set breeding ages.
            return;
        };
        if let Some(child) = self
            .common
            .entities
            .mobs
            .iter_mut()
            .find(|m| m.core.id == id)
        {
            child.extra.variant = variant;
            child.extra.profession = Default::default();
            child.extra.age = -24000;
            child.extra.bed = Some(bed);
        }
        // VillagerMakeLove.giveBirth: entity event 12 for the child.
        self.mob_event_particles(id, 12);
    }
    /// `Level.broadcastEntityEvent` of an event whose `handleEntityEvent`
    /// draws particles about the mob (villager 12, 13 and 14, taming 6 and 7,
    /// love 18): the guests get the byte, and this game draws it as its own
    /// client would.
    pub(in crate::game) fn mob_event_particles(&mut self, id: u32, event: i8) {
        let Some(m) = self.common.entities.mobs.iter().find(|m| m.core.id == id) else {
            return;
        };
        let at = [m.core.position.x, m.core.position.y, m.core.position.z];
        self.lan_entity_event(id as i32, event, at);
    }

    /// `NearestItemSensor.doTick` for the villagers whose sensor is due: the
    /// nearest dropped item within 32 blocks that `Villager.wantsToPickUp`
    /// accepts and the villager sees, or none.
    pub(in crate::game::server_side) fn villager_item_sense(&mut self) {
        if self.common.entities.dropped.is_empty() {
            for m in &mut self.common.entities.mobs {
                if m.species() == Species::Villager
                    && self.common.creatures.ticked.contains(&m.core.id)
                    && villager_brain::take_item_scan(m)
                {
                    villager_brain::set_wanted_item(m, None);
                }
            }
            return;
        }
        let picks_up = self
            .common
            .res
            .items()
            .item_tags
            .get("minecraft:villager_picks_up")
            .cloned();
        let mut due = Vec::new();
        for (i, m) in self.common.entities.mobs.iter_mut().enumerate() {
            if m.species() == Species::Villager
                && self.common.creatures.ticked.contains(&m.core.id)
                && villager_brain::take_item_scan(m)
            {
                due.push(i);
            }
        }
        if due.is_empty() {
            return;
        }
        // Reuse the existing item-cell index only for large, spread-out item
        // sets with many due sensors. Small and clustered scenes retain the
        // original full scan without building an index.
        let mut nearby =
            super::item_areas::ItemAreas::worthwhile(&self.common.entities.dropped, due.len())
                .then(super::item_areas::ItemAreas::default);
        let w = self.mob_world_base(&[]);
        let mut found = Vec::new();
        for i in due {
            let m = &self.common.entities.mobs[i];
            let area = m.bounds().inflate(Vec3::new(32.0, 16.0, 32.0));
            let professions = self.stations().professions.clone();
            let requested = villager::requested_items(m, &professions);
            let eye = Vec3::new(m.core.position.x, m.eye_y(), m.core.position.z);
            let mut best: Option<(f64, Vec3)> = None;
            let mut scan = nearby.as_mut().map(|index| {
                index.scan(&self.common.entities.dropped, self.server.next_entity, area)
            });
            let mut j = 0;
            loop {
                if let Some(indexed) = &mut scan {
                    j = indexed.next_from(j, self.common.entities.dropped.len());
                }
                let Some(e) = self.common.entities.dropped.get(j) else {
                    break;
                };
                j += 1;
                let d = e.core.position.distance_squared(m.core.position);
                if best.is_some_and(|(b, _)| d >= b)
                    || !e.bounds().intersects(area)
                    || d >= 32.0 * 32.0
                {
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
                let at = Vec3::new(
                    e.core.position.x,
                    e.core.position.y + 0.2125,
                    e.core.position.z,
                );
                if wants && fits && w.line_of_sight(eye, at) {
                    best = Some((d, e.core.position));
                }
            }
            found.push((i, best.map(|(_, p)| [p.x, p.y, p.z])));
        }
        for (i, at) in found {
            villager_brain::set_wanted_item(&mut self.common.entities.mobs[i], at);
        }
    }
    /// `Mob.aiStep` item pickup for villagers (`InventoryCarrier`): food,
    /// seeds and what their profession wants, from within a block.
    pub(in crate::game::server_side) fn villager_pickups(&mut self) {
        let griefing = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING);
        if self.common.entities.dropped.is_empty() || (!griefing && !self.grief_hooked()) {
            return;
        }
        let picks_up = self
            .common
            .res
            .items()
            .item_tags
            .get("minecraft:villager_picks_up")
            .cloned();
        // A villager with no item near skips its scan; one near an item scans
        // the items of the cells it meets as before, testing the cheap reach
        // first: a server's villagers and dropped items each run into the
        // hundreds or thousands.
        let mut near_items = super::item_areas::ItemAreas::default();
        for i in 0..self.common.entities.mobs.len() {
            let m = &self.common.entities.mobs[i];
            if m.species() != Species::Villager
                || !m.alive()
                || !self.common.creatures.ticked.contains(&m.core.id)
                || !self.entity_grief(m.core.id, griefing)
            {
                continue;
            }
            let (pos, half) = (m.core.position, f64::from(m.width()) / 2.0 + 1.0);
            let top = f64::from(m.height());
            let reach = sunrise_core::geometry::Aabb::new(
                Vec3::new(pos.x - half, pos.y - 0.25, pos.z - half),
                Vec3::new(pos.x + half, pos.y + top, pos.z + half),
            );
            let mut scan = near_items.scan(
                &self.common.entities.dropped,
                self.server.next_entity,
                reach,
            );
            if scan.is_empty() {
                continue;
            }
            let professions = self.stations().professions.clone();
            let requested = villager::requested_items(m, &professions);
            let mut j = 0;
            loop {
                j = scan.next_from(j, self.common.entities.dropped.len());
                let Some(e) = self.common.entities.dropped.get(j) else {
                    break;
                };
                let near = (e.core.position.x - pos.x).abs() <= half
                    && (e.core.position.z - pos.z).abs() <= half
                    && e.core.position.y >= pos.y - 0.25
                    && e.core.position.y <= pos.y + top;
                if !near || e.pickup_delay > 0 {
                    j += 1;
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
                    j += 1;
                    continue;
                }
                let max = self.item_max_stack(&item);
                let stack = self.common.entities.dropped[j].stack.clone();
                if !villager::ext_mut(&mut self.common.entities.mobs[i]).can_add(&stack, max) {
                    j += 1;
                    continue;
                }
                let before = self.common.entities.dropped[j].clone();
                let rest =
                    villager::ext_mut(&mut self.common.entities.mobs[i]).add_item(stack, max);
                if rest.as_ref().is_none_or(|r| r.count < before.stack.count) {
                    let id = self.common.entities.mobs[i].core.id;
                    self.server_mob_take_item(&before, id);
                }
                match rest {
                    None => {
                        self.remove_dropped(j);
                        scan.removed(j);
                    }
                    Some(rest) => {
                        self.common.entities.dropped[j].stack.count = rest.count;
                        j += 1;
                    }
                }
            }
        }
    }

    /// The UUID of a player by connection (None for the host).
    pub fn player_uuid_of(&self, who: Option<u32>) -> Option<[i32; 4]> {
        let uuid = match who {
            None => return self.common.level.player_uuid,
            // While that guest acts its own UUID is swapped in.
            Some(conn) if self.server.lan_acting == Some(conn) => self.server.lan_acting_uuid?,
            Some(conn) => self.server.lan.as_ref()?.hub.guest(conn)?.uuid,
        };
        Some(sunrise_sim::lan::playerdata::uuid_ints(uuid))
    }
    /// Complete this hit before another hit can publish its effects. In
    /// `LivingEntity.hurtServer`, reputation and anger precede the damage
    /// broadcast, then `playHurtSound` and `playSecondaryHurtSound`.
    pub(in crate::game::server_side) fn settle_villager_hurt(&mut self, index: usize) {
        let Some(mob) = self.common.entities.mobs.get_mut(index) else {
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
        let (id, at) = (mob.core.id, mob.core.position.components());
        if let Some(player) = player {
            self.villager_prices_changed(
                id,
                Some(player.uuid),
                TradeFeedback::AtHurt(player.trade_pitch),
            );
            if player.angry
                && let Some(host) = &self.server.lan
            {
                host.hub.entity_event(id as i32, 13);
            }
        }
        if let Some((source, cause)) = damage
            && let Some(host) = &self.server.lan
        {
            let direct = cause.filter(|_| super::combat::melee(source.kind));
            let kind = sunrise_gameplay_common::game::creatures::source_damage_type(source);
            host.hub.damage_event(id as i32, kind, cause, direct, at);
        }
        for villager::HurtSound(name, at, volume, pitch) in sounds.into_iter().flatten() {
            let name = full_id(name);
            self.play_immediate_level_sound(super::level_sounds_common::LevelSound::new(
                &name, at, volume, pitch,
            ));
        }
    }
    /// `Villager.tellWitnessesThatIWasMurdered`: the villagers that saw a
    /// player kill one remember it as a major wrong.
    /// `killer` is the guest connection that last hurt it (None: the host).
    pub fn villager_murdered(&mut self, victim: &Mob, by_player: bool, killer: Option<u32>) {
        if victim.species() != Species::Villager || !by_player {
            return;
        }
        let Some(uuid) = self.player_uuid_of(killer) else {
            return;
        };
        let snapshot: Vec<_> = self
            .common
            .entities
            .mobs
            .iter()
            .map(|m| m.seen(None, self.items()))
            .collect();
        let witnesses =
            villager_brain::murder_witnesses(&mut victim.clone(), &self.mob_world_base(&snapshot));
        for id in witnesses {
            let Some(m) = self
                .common
                .entities
                .mobs
                .iter_mut()
                .find(|m| m.core.id == id)
            else {
                continue;
            };
            villager::ext_mut(m).gossips.add(
                uuid,
                GossipType::MajorNegative,
                gossip::REPUTATION_CHANGE_PER_EVENT,
            );
        }
    }
    /// Retain the accepted trade's actual player until the eligible mob AI
    /// phase, including across menu close. XP and rewards stay in the session.
    pub(in crate::game::server_side) fn villager_trade_pending(&mut self, id: u32) {
        let Some(player) = self.player_uuid_of(self.server.lan_acting) else {
            return;
        };
        let Some(i) = self.villager_index(id) else {
            return;
        };
        villager::ext_mut(&mut self.common.entities.mobs[i]).last_traded_player = Some(player);
    }
    /// The TRADE reputation event from the player `uuid` (a guest's too).
    pub(in crate::game::server_side) fn villager_traded_by(&mut self, id: u32, uuid: [i32; 4]) {
        let Some(i) = self.villager_index(id) else {
            return;
        };
        villager::ext_mut(&mut self.common.entities.mobs[i])
            .gossips
            .add(
                uuid,
                GossipType::Trading,
                gossip::REPUTATION_CHANGE_PER_TRADE,
            );
        // Villager.customServerAiStep after a trade: entity event 14.
        self.mob_event_particles(id, 14);
        // onReputationEventFrom refreshes the current trading player's prices.
        self.villager_prices_changed(id, Some(uuid), TradeFeedback::Current);
    }
    /// `Villager.updateSpecialPrices` for the players trading with villager `id`
    /// (only the player `only`, when given).
    pub(in crate::game::server_side) fn villager_prices_changed(
        &mut self,
        id: u32,
        only: Option<[i32; 4]>,
        feedback: TradeFeedback,
    ) {
        self.lan_merchant_reputation(id, only, feedback);
    }
    /// `Villager.restock` / `shouldRestock` with a trading player, at the
    /// brain's work step: the live offers on the screen take the step, priced
    /// for the player as the work step saw them; `updateSellItem` then picks
    /// the result and the yes/no voice. Later edits are the last write.
    pub(in crate::game::server_side) fn villager_offers_open(
        &mut self,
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
        if let Some(conn) = self.lan_trade_conn(id) {
            self.lan_merchant_op(conn, None, true, refresh);
        }
    }
    /// `Villager.getPlayerReputation` of the local player.
    pub(in crate::game::server_side) fn villager_reputation(&self, id: u32) -> i32 {
        let Some(uuid) = self.common.level.player_uuid else {
            return 0;
        };
        self.villager_reputation_of(id, uuid)
    }
    /// `Villager.getPlayerReputation` of the player `uuid`.
    pub fn villager_reputation_of(&self, id: u32, uuid: [i32; 4]) -> i32 {
        self.villager_index(id)
            .and_then(|i| villager::ext(&self.common.entities.mobs[i]))
            .map_or(0, |e| e.gossips.reputation(uuid))
    }
    /// The Hero of the Village amplifier of the player, if any.
    pub(in crate::game) fn hero_amplifier(&self) -> Option<i32> {
        self.common.potions.effects.amplifier("hero_of_the_village")
    }
    /// `AbstractBedBlock.kickVillagerOutOfBed`: the first sleeping villager
    /// whose box touches the bed's head block wakes up
    /// (`Villager.stopSleeping`). Whether one did.
    pub(in crate::game::server_side) fn kick_villager_out_of_bed(
        &mut self,
        head: [i32; 3],
    ) -> bool {
        let min = Vec3::new(f64::from(head[0]), f64::from(head[1]), f64::from(head[2]));
        let max = Vec3::new(min.x + 1.0, min.y + 1.0, min.z + 1.0);
        let Some(i) = self.common.entities.mobs.iter().position(|m| {
            m.species() == Species::Villager
                && villager::sleeping(m)
                && m.bounds().intersects_corners(min, max)
        }) else {
            return false;
        };
        let id = self.common.entities.mobs[i].core.id;
        self.wake_villager(id);
        true
    }
    /// Ask after this mob's tick Pre; its living tick applies the answer.
    pub(in crate::game::server_side) fn sync_sleeping_mob(&mut self, index: usize) {
        debug_assert!(self.is_logical_server(), "sync_sleeping_mob is server-only");
        if !self.common.is_logical_server()
            || !mod_api::__private::listened(mod_api::HookId::CanContinueSleeping)
        {
            return;
        }
        let m = &self.common.entities.mobs[index];
        if !m.alive() || m.removed {
            return;
        }
        let Some(pos) = villager::ext(m).and_then(|e| e.sleeping_pos) else {
            return;
        };
        let (id, kind) = (m.core.id, m.kind.id.clone());
        let uuid = sunrise_sim::lan::playerdata::ints_uuid(self.uuid_for(id));
        let bed = self.common.world.block(pos[0], pos[1], pos[2]);
        let bed_exists = self.common.res.facts().get(bed).name.ends_with("_bed");
        let problem = self.sleep_problem(bed_exists, false);
        let mut may_continue = None;
        self.native_can_continue_sleeping(uuid, "", &kind, pos, problem, &mut may_continue);
        villager::ext_mut(&mut self.common.entities.mobs[index]).may_continue_sleeping =
            Some(may_continue.unwrap_or(problem.is_none()));
    }
    /// `LivingEntity.stopSleeping` for the villager `id`, outside its own
    /// tick: it stands up and its bed is no longer occupied.
    pub(in crate::game::server_side) fn wake_villager(&mut self, id: u32) {
        let Some(i) = self
            .common
            .entities
            .mobs
            .iter()
            .position(|m| m.core.id == id)
        else {
            return;
        };
        let join = self.common.entities.mobs[i].core.join;
        if let Some(bed) = villager::sleeping_pos(&self.common.entities.mobs[i]) {
            self.set_bed_occupied(bed, false);
        }
        let Some(i) = self
            .common
            .mob_index
            .find(&self.common.entities.mobs, id)
            .filter(|&i| {
                self.common.entities.mobs[i].core.join == join
                    && !self.common.entities.mobs[i].removed
            })
        else {
            return;
        };
        let old = self.common.entities.mobs[i].core.position;
        let level = sunrise_sim::stand_up::StandUpLevel {
            world: &self.common.world,
            registry: self.common.pack.assets.registry,
            facts: self.common.res.facts(),
            collision: self.common.collision,
            block_tags: &server_world_items!(self).block_tags,
            border: Some(self.common.border.geometry()),
        };
        let woke = villager::wake(
            &mut self.common.entities.mobs[i],
            self.common.world.game_time,
            Some(&level),
            None,
        );
        if woke.is_some() {
            let new = self.common.entities.mobs[i].core.position;
            self.entity_section_moved(id, Some([old.x, old.y, old.z]), [new.x, new.y, new.z]);
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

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
