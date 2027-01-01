//! The merchant (villager trading) menu: `MerchantMenu` / `MerchantScreen`
//! layout (276x166, drawn 50 px left of the usual 176-wide origin), offer
//! buttons, payment slots, the result slot's `onTake`, villager experience and
//! level-ups with new offers from the next trade set.
use crate::game::ServerGame;
use crate::game::server_side::creatures_server::borrowed_tick::{mob_read, mob_synced_ref};
use sunrise_gameplay_common::game::stations_common::{Kind, Station};
use sunrise_gameplay_common::game::trading_common::MerchantState;
use sunrise_items::{items::ItemStack, random_sequences::RandomSequences};
use sunrise_sim::entity_nbt::decode_custom_name_text;
use sunrise_sim::merchant::{self, MerchantOffer, TradeContext, TradeFeedback};
use sunrise_sim::mobs::{
    Mob, MobEvent, Species,
    villager::{self, VILLAGER_TYPES},
};
use sunrise_sim::store::{base::EntityBase, key::EntityKey, occupant::ServerOccupant};

/// The key of the mob that wire id `id` names in the level in place.
pub(in crate::game) fn mob_key(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<EntityKey> {
    let ServerOccupant::Entity(key) = lp.common.lv.store.by_id(mod_api::EntityId::new(id)?)? else {
        return None;
    };
    lp.common.lv.bodies.mobs.get(key).map(|_| key)
}

/// The mob stored under `key` with its base row.
pub(in crate::game) fn mob_body(
    lp: &crate::game::server_side::ServerTurn,
    key: EntityKey,
) -> Option<(&Mob, &EntityBase)> {
    let lv = &lp.common.lv;
    Some((lv.bodies.mobs.get(key)?, lv.store.base(key)?))
}

/// The mob that wire id `id` names, with its base row.
pub(in crate::game) fn mob_ref(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<(&Mob, &EntityBase)> {
    mob_body(lp, mob_key(lp, id)?)
}

fn unhappy_events(lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) -> Vec<MobEvent> {
    let lv = &mut lp.common.lv;
    let mut events = Vec::new();
    if let (Some(m), Some(base), Some(synced)) = (
        lv.bodies.mobs.get_mut(key),
        lv.store.base(key),
        mob_synced_ref(&lv.store, key),
    ) {
        villager::set_unhappy(m, base, synced, &mut events);
    }
    events
}

/// `ExplorationMapFunction` in the game world: the nearest structure of the
/// tag through the generator's `/locate`, a new map centred on it with its
/// target decoration.
pub(in crate::game) type MadeMaps = Vec<(i32, [i32; 3], u8, String)>;

#[derive(Clone)]
pub(in crate::game) struct GameMaps<'a> {
    pub(in crate::game) terrain: Option<std::sync::Arc<sunrise_sim::vanillagen::VanillaTerrain>>,
    /// Structure tag -> its structures.
    pub(in crate::game) structure_tag: &'a dyn Fn(&str) -> Vec<String>,
    /// Maps made, for the caller to register: (map id, centre x, z, scale, target).
    pub(in crate::game) made: std::cell::RefCell<MadeMaps>,
    pub(in crate::game) next_id: std::cell::Cell<i32>,
}
impl merchant::MapMaker for GameMaps<'_> {
    fn with_staged(&self, edit: &mut dyn FnMut(&dyn merchant::MapMaker) -> bool) -> bool {
        let staged = self.clone();
        if !edit(&staged) {
            return false;
        }
        self.next_id.set(staged.next_id.get());
        self.made.replace(staged.made.into_inner());
        true
    }
    fn exploration_map(
        &self,
        stack: ItemStack,
        map: &merchant::ExplorationMap,
        origin: [f64; 3],
    ) -> ItemStack {
        let Some(terrain) = self.terrain.as_ref() else {
            return stack;
        };
        let names = (self.structure_tag)(&map.destination);
        if names.is_empty() {
            return stack;
        }
        let from = [
            origin[0].floor() as i32,
            origin[1].floor() as i32,
            origin[2].floor() as i32,
        ];
        let Some((_, at)) =
            terrain.locate_for_map(&names, from, map.search_radius, map.skip_existing_chunks)
        else {
            return stack;
        };
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        self.made
            .borrow_mut()
            .push((id, at, map.zoom, map.decoration.clone()));
        // The trade's own map item (woodland_mansion_map, ...) keeps its id.
        let mut out = stack;
        let d = out.data_mut();
        d.map_id = Some(id);
        d.set_other(
            "minecraft:map_decorations",
            Some(sunrise_core::nbt::Tag::compound([(
                "+",
                sunrise_core::nbt::Tag::compound([
                    (
                        "type",
                        sunrise_core::nbt::Tag::String(map.decoration.as_str().into()),
                    ),
                    (
                        "x",
                        sunrise_core::nbt::Tag::Double(f64::from(at[0]).to_bits()),
                    ),
                    (
                        "z",
                        sunrise_core::nbt::Tag::Double(f64::from(at[2]).to_bits()),
                    ),
                    (
                        "rotation",
                        sunrise_core::nbt::Tag::Float(180.0f32.to_bits()),
                    ),
                ]),
            )])),
        );
        out
    }
}

/// The world's `data/minecraft/random_sequences.dat`.
#[cfg(test)]
pub(in crate::game::server_side) fn random_sequences_file(
    world: &std::path::Path,
) -> std::path::PathBuf {
    world.join("data/minecraft/random_sequences.dat")
}
/// The relative path of `data/minecraft/random_sequences.dat`.
pub(in crate::game::server_side) fn random_sequences_rel() -> sunrise_sim::save::root::RelPath {
    sunrise_sim::save::root::RelPath::saved_data("random_sequences")
        .expect("static random_sequences path")
}
/// Reads `RandomSequences` through a bound world root's reader fence, treating settled corrupt NBT as absent.
pub(in crate::game::server_side) fn read_random_sequences_bound(
    root: &sunrise_sim::save::root::RootHandle,
) -> std::result::Result<RandomSequences, sunrise_sim::save::root::RootReadError> {
    let data = root.read_saved_data_with_policy(
        &random_sequences_rel(),
        sunrise_sim::save::root::SavedDataReadPolicy::OptionalCorruptAsMissing,
    )?;
    Ok(data
        .map(|d| RandomSequences::from_nbt(&d))
        .unwrap_or_else(RandomSequences::new_dirty))
}
/// Publishes dirty `RandomSequences` through a bound world root's ownership log.
pub(in crate::game::server_side) fn write_random_sequences_bound(
    root: &sunrise_sim::save::root::RootHandle,
    data: &mut RandomSequences,
) {
    let Some(data) = data.take_dirty_nbt() else {
        return;
    };
    if let Err(e) = root.write_saved_data(&random_sequences_rel(), data) {
        log::warn!("the villager random sequences were not written: {e}");
    }
}
/// `RandomSequences` as opening the world reads it. A world with no file gets new data,
/// which `MinecraftServer`'s `savedDataStorage.computeIfAbsent(RandomSequences.TYPE)` stores
/// dirty (`SavedDataStorage.set`): its first save writes it.
#[cfg(test)]
pub(in crate::game::server_side) fn read_random_sequences(
    world: &std::path::Path,
) -> RandomSequences {
    sunrise_sim::save::read_dat(&random_sequences_file(world))
        .and_then(|t| t.get("data").cloned())
        .map(|d| RandomSequences::from_nbt(&d))
        .unwrap_or_else(RandomSequences::new_dirty)
}
/// `SavedDataStorage.saveAndJoin` for `RandomSequences`: written only while dirty, with
/// whatever it holds then, so the emptied map and the salt a `/random reset *` left reach
/// the file after a draw, and not without one.
#[cfg(test)]
pub(in crate::game::server_side) fn write_random_sequences(
    world: &std::path::Path,
    data: &mut RandomSequences,
) {
    let Some(data) = data.take_dirty_nbt() else {
        return;
    };
    let tag = sunrise_core::nbt::Tag::compound([
        ("data", data),
        (
            "DataVersion",
            sunrise_core::nbt::Tag::Int(sunrise_world::DATA_VERSION),
        ),
    ]);
    if let Err(e) = sunrise_sim::save::write_dat(&random_sequences_file(world), tag) {
        log::warn!("the villager random sequences were not written: {e}");
    }
}

impl ServerGame<'_> {
    /// `RandomSequences` as `random_sequences.dat` (not on a server's guest).
    pub(in crate::game::server_side) fn save_random_sequences(&mut self) {
        if self.common.is_logical_server()
            && let Ok(root) = self.server.session.0.root()
        {
            write_random_sequences_bound(root, &mut self.server.rand_sequences);
        }
    }
    /// `AbstractVillager.addOffersFromTradeSet` with the world's random
    /// sequence of the set, at the merchant's position.
    pub(in crate::game::server_side) fn offers_from_set(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        set: &str,
        variant: &str,
        origin: [f64; 3],
    ) -> Vec<MerchantOffer> {
        let Some(sequence) = self.stations().trades.sequence(set) else {
            return Vec::new();
        };
        self.journal_trade_sequences();
        let mut random = self
            .server
            .rand_sequences
            .lend(&sequence, self.common.level.seed);
        let next_map = self.peek_map_id();
        let tag = |t: &str| self.structure_tag(t);
        let maps = GameMaps {
            terrain: lp.common.lv.end.locator(),
            structure_tag: &tag,
            made: Default::default(),
            next_id: std::cell::Cell::new(next_map),
        };
        let ctx = TradeContext {
            items: self.items(),
            enchantments: &self.stations().enchantments,
            variant,
            origin,
            maps: Some(&maps),
        };
        let offers = self
            .stations()
            .trades
            .offers_from_set(&ctx, set, &mut random);
        let made = maps.made.into_inner();
        self.server.rand_sequences.give_back(sequence, random);
        self.register_exploration_maps(lp, made);
        offers
    }
    /// `AbstractVillager.getOffers`: generated on first use.
    pub fn ensure_offers(&mut self, lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) {
        let Some((m, base)) = mob_body(lp, key) else {
            return;
        };
        let species = m.species();
        if species == Species::Villager
            && self
                .stations()
                .professions
                .state_index(&m.extra.profession)
                .is_none()
        {
            return;
        }
        let unset = m.extra.trade.as_ref().is_none_or(|t| t.unset);
        if unset {
            self.journal_merchant_mob(lp, base.id.get());
            let Some((m, base)) = mob_body(lp, key) else {
                return;
            };
            let variant = format!(
                "minecraft:{}",
                VILLAGER_TYPES[m.extra.variant as usize % VILLAGER_TYPES.len()]
            );
            let at = base.position();
            let origin = [at.x, at.y, at.z];
            let offers = if species == Species::WanderingTrader {
                let mut v = Vec::new();
                for set in ["buying", "uncommon", "common"] {
                    v.extend(self.offers_from_set(
                        lp,
                        &format!("minecraft:wandering_trader/{set}"),
                        &variant,
                        origin,
                    ));
                }
                v
            } else {
                let profession = m.extra.profession.id();
                let level = m.extra.villager_level.max(1);
                let set = self.stations().trades.set_for(&profession, level);
                if self.stations().trades.sets.contains_key(&set) {
                    self.offers_from_set(lp, &set, &variant, origin)
                } else {
                    Vec::new()
                }
            };
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                return;
            };
            let trade = m.extra.trade.get_or_insert_default();
            trade.offers = offers;
            trade.unset = false;
        }
    }
    /// `Villager.mobInteract` / `WanderingTrader.mobInteract`: shake the
    /// head without offers, else open the trading screen.
    pub fn interact_trader(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> sunrise_game_data::Result<bool> {
        let Some(read) = mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key) else {
            return Ok(false);
        };
        let m = read.mob;
        let species = m.species();
        if !matches!(species, Species::Villager | Species::WanderingTrader)
            || !read.synced.alive()
            || item == "minecraft:villager_spawn_egg"
            || lp.common.pl.station.is_some()
            || m.extra.flag2
            || (species == Species::Villager && villager::sleeping(m))
        {
            return Ok(false);
        }
        if m.is_baby() {
            // A baby villager shakes its head; a baby wandering trader does
            // nothing of its own.
            if species == Species::WanderingTrader {
                return Ok(false);
            }
            let events = unhappy_events(lp, key);
            self.handle_mob_events(lp, events)?;
            return Ok(true);
        }
        let unresolved = species == Species::Villager
            && self
                .stations()
                .professions
                .state_index(&m.extra.profession)
                .is_none();
        self.award_custom_stat(lp, "talked_to_villager", 1);
        if unresolved {
            let events = unhappy_events(lp, key);
            self.handle_mob_events(lp, events)?;
            return Ok(true);
        }
        self.ensure_offers(lp, key);
        let Some(read) = mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key) else {
            return Ok(false);
        };
        let (m, base) = (read.mob, read.base);
        let trade = m.extra.trade.as_deref().cloned().unwrap_or_default();
        if trade.offers.is_empty() {
            if species == Species::Villager {
                let events = unhappy_events(lp, key);
                self.handle_mob_events(lp, events)?;
            }
            return Ok(true);
        }
        let villager = species == Species::Villager;
        let profession = if villager {
            m.extra.profession.id()
        } else {
            "minecraft:wandering_trader".into()
        };
        let level = if villager {
            m.extra.villager_level.max(1)
        } else {
            1
        };
        let mut session = merchant::Session::new(trade.offers, villager);
        session.xp = trade.xp;
        session.level = level;
        session.profession = profession;
        session.variant = format!(
            "minecraft:{}",
            VILLAGER_TYPES[m.extra.variant as usize % VILLAGER_TYPES.len()]
        );
        let ridden = m.rider.is_some()
            || lp
                .common
                .lv
                .store
                .riding()
                .first_passenger(ServerOccupant::Entity(key))
                .is_some();
        session.take_mob_clock(m, ridden);
        let at = base.position();
        session.origin = [at.x, at.y, at.z];
        let (id, name) = (
            base.id.get(),
            read.synced.custom_name().and_then(decode_custom_name_text),
        );
        if villager {
            session.reputation = self.villager_reputation(lp, id);
            session.hero = self.hero_amplifier(lp);
            for seq in merchant::Session::sequences_needed(
                &self.stations().trades,
                &session.profession,
                level,
            ) {
                let r = self
                    .server
                    .rand_sequences
                    .lend(&seq, self.common.level.seed);
                session.sequences.insert(seq, r);
            }
        }
        // startTrading: updateSpecialPrices, then the screen opens.
        session.update_special_prices();
        // setTradingPlayer: a wandering trader stands still while trading, a
        // villager's brain follows and looks at the player
        // (LookAndFollowTradingPlayerSink).
        if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
            m.extra.flag2 = true;
        }
        self.open_merchant_state_server(
            lp,
            MerchantState {
                session: Box::new(session),
                scroll: 0,
                dragging: false,
                focused: None,
                mob: Some(id),
                name,
            },
        );
        Ok(true)
    }
    /// `Villager.setTradingPlayer(null)`: the session goes back to the mob
    /// (special prices stay as they were), the borrowed sequences to the world.
    pub fn merchant_closed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        state: &mut MerchantState,
    ) {
        let session = &mut state.session;
        for (id, r) in std::mem::take(&mut session.sequences) {
            self.server.rand_sequences.give_back(id, r);
        }
        let Some(id) = state.mob else { return };
        let professions = self.stations().professions.clone();
        let Some(m) = mob_key(lp, id).and_then(|key| lp.common.lv.bodies.mobs.get_mut(key)) else {
            return;
        };
        m.extra.flag2 = false;
        if session.villager && professions.state_index(&m.extra.profession).is_none() {
            return;
        }
        if session.villager {
            m.extra.villager_level = session.level.max(1);
        }
        m.extra.flag2 = false;
        session.give_mob_clock(m);
        let trade = m.extra.trade.get_or_insert_default();
        trade.xp = session.xp;
        trade.offers = session.offers.clone();
    }
    /// Opens a merchant menu without a mob (sunrise-ctl `trade`).
    #[allow(dead_code)]
    pub(in crate::game) fn open_merchant(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        profession: &str,
        variant: &str,
        level: i32,
    ) {
        let profession = if profession.contains(':') {
            profession.to_owned()
        } else {
            format!("minecraft:{profession}")
        };
        let variant = format!("minecraft:{}", variant.trim_start_matches("minecraft:"));
        let level = level.clamp(1, 5);
        let origin = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or([0.0; 3], |p| [p.position.x, p.position.y, p.position.z]);
        let mut offers = Vec::new();
        for l in 1..=level {
            let set = self.stations().trades.set_for(&profession, l);
            offers.extend(self.offers_from_set(lp, &set, &variant, origin));
        }
        let mut session = merchant::Session::new(offers, true);
        session.profession = profession;
        session.variant = variant;
        session.level = level;
        session.xp = merchant::min_xp(level);
        session.origin = origin;
        self.open_merchant_state_server(
            lp,
            MerchantState {
                session: Box::new(session),
                scroll: 0,
                dragging: false,
                focused: None,
                mob: None,
                name: None,
            },
        );
    }
    pub(in crate::game::server_side) fn open_merchant_state_server(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        state: MerchantState,
    ) {
        assert!(
            self.is_logical_server(),
            "open_merchant_state_server called on Client role"
        );
        let mut s = Station::new_kind(Kind::Merchant, [0, 0, 0]);
        s.merchant = Some(Box::new(state));
        lp.common.pl.station = Some(s);
        self.server_set_acting_use(lp, false);
    }
    /// The trading mob's random before a menu click (it ticks meanwhile).
    pub(in crate::game) fn merchant_sync_in(
        session: &mut merchant::Session,
        mob: Option<(&Mob, &EntityBase)>,
        ridden: bool,
    ) {
        if let Some((m, base)) = mob {
            session.take_mob_clock(m, m.rider.is_some() || ridden);
            let at = base.position();
            session.origin = [at.x, at.y, at.z];
        }
    }
    /// After a menu click: the session back to the station, its random to
    /// the mob, and what it did (orbs, level-ups, the yes/no voice).
    #[allow(dead_code)]
    pub(in crate::game) fn merchant_sync_out(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        session: Box<merchant::Session>,
    ) {
        let mob = lp
            .common
            .pl
            .station
            .as_ref()
            .and_then(|s| s.merchant.as_ref())
            .and_then(|m| m.mob);
        if mob.and_then(|id| mob_ref(lp, id)).is_some_and(|(m, _)| {
            m.species() == Species::Villager
                && self
                    .stations()
                    .professions
                    .state_index(&m.extra.profession)
                    .is_none()
        }) {
            if let Some(m) = lp
                .common
                .pl
                .station
                .as_mut()
                .and_then(|s| s.merchant.as_mut())
            {
                m.session = session;
            }
            return;
        }
        let (mut session, traded) = self.merchant_apply(lp, session, mob, TradeFeedback::Current);
        self.merchant_traded(lp, mob, &mut session.offers, &traded);
        if let Some(m) = lp
            .common
            .pl
            .station
            .as_mut()
            .and_then(|s| s.merchant.as_mut())
        {
            m.session = session;
        }
    }
    /// What a menu click's session did, applied to the world and its mob;
    /// with the index of the offer of each trade made, for `merchant_traded`.
    pub(in crate::game::server_side) fn merchant_apply(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        session: Box<merchant::Session>,
        mob: Option<u32>,
        feedback: TradeFeedback,
    ) -> (Box<merchant::Session>, Vec<usize>) {
        let mut session = session;
        let events = std::mem::take(&mut session.events);
        let mut traded = Vec::new();
        let (villager, origin) = (session.villager, session.origin);
        if let Some(id) = mob {
            self.journal_merchant_mob(lp, id);
        }
        let silent = mob
            .and_then(|id| mob_key(lp, id))
            .and_then(|key| mob_synced_ref(&lp.common.lv.store, key))
            .is_some_and(|s| s.silent());
        if let Some(m) = mob
            .and_then(|id| mob_key(lp, id))
            .and_then(|key| lp.common.lv.bodies.mobs.get_mut(key))
        {
            session.give_mob_clock(m);
            if villager {
                m.extra.villager_level = session.level.max(1);
            }
            // The mob's offers are the live ones (the brain restocks them).
            if let Some(t) = m.extra.trade.as_mut() {
                t.offers.clone_from(&session.offers);
            }
        }
        for e in events {
            match e {
                merchant::Event::OffersRefreshed => {}
                merchant::Event::Orb(v) => {
                    self.merchant_orb(lp, [origin[0], origin[1] + 0.5, origin[2]], v as u32)
                }
                merchant::Event::LevelUp(_) => {
                    if let Some(id) = mob {
                        let _ = self.add_mob_effect(
                            lp,
                            id,
                            sunrise_level::effects::EffectInstance::new("regeneration", 200, 0),
                            None,
                        );
                    }
                }
                merchant::Event::TradeUpdated(yes, pitch) => {
                    self.merchant_trade_feedback(
                        lp, villager, yes, origin, pitch, feedback, silent,
                    );
                }
                merchant::Event::Traded(index, _offer) => {
                    traded.push(index);
                }
                merchant::Event::TradeSound => {
                    let sound = if villager {
                        "minecraft:entity.villager.yes"
                    } else {
                        "minecraft:entity.wandering_trader.yes"
                    };
                    self.merchant_sound(lp, sound, origin, 1.0);
                }
            }
        }
        (session, traded)
    }

    /// `AbstractVillager.notifyTradeUpdated`: a hurt-triggered voice must be
    /// broadcast before the hit continues to its offers and damage.
    pub(in crate::game::server_side) fn merchant_trade_feedback(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        villager: bool,
        yes: bool,
        at: [f64; 3],
        pitch: f32,
        feedback: TradeFeedback,
        silent: bool,
    ) {
        let sound = match (villager, yes) {
            (true, true) => "minecraft:entity.villager.yes",
            (true, false) => "minecraft:entity.villager.no",
            (false, true) => "minecraft:entity.wandering_trader.yes",
            (false, false) => "minecraft:entity.wandering_trader.no",
        };
        if matches!(feedback, TradeFeedback::AtHurt(_)) && !self.merchant_take_active() {
            if !silent {
                self.play_immediate_level_sound(
                    lp,
                    sunrise_gameplay_common::game::level_sounds_common::LevelSound::new(
                        sound, at, 1.0, pitch,
                    ),
                );
            }
        } else {
            self.merchant_sound(lp, sound, at, pitch);
        }
    }
    /// `MerchantResultSlot.onTake` for each trade made (`traded` indices into
    /// the session's live `offers`): the statistic, `AbstractVillager.notifyTrade`'s
    /// `villager_trade` trigger, then the mods' `native_trade_with_villager`
    /// for a server's player (when the trader is still in the level), which
    /// may change the live offer (Bukkit's `PlayerTradeEvent#getTrade`).
    pub(in crate::game::server_side) fn merchant_traded(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: Option<u32>,
        offers: &mut [MerchantOffer],
        traded: &[usize],
    ) {
        for index in traded {
            let Some(offer) = offers.get_mut(*index) else {
                continue;
            };
            self.record_merchant_trade(lp, mob, &offer.result);
            // TradeWithVillagerEvent: on the server, in the player's turn.
            if let (Some(id), Some(_)) = (mob, self.server.players.actor_conn())
                && let Some(kind) = mob_ref(lp, id)
                    .map(|(m, _)| sunrise_gameplay_common::game::native_hooks::mob_kind(m))
            {
                let _ = self.native_trade_with_villager(lp, id, &kind, offer);
            }
        }
    }

    /// The completed trade's criterion and statistic, before its collect hook.
    pub(in crate::game::server_side) fn record_merchant_trade(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: Option<u32>,
        result: &sunrise_items::items::ItemStack,
    ) {
        self.award_custom_stat(lp, "traded_with_villager", 1);
        if let Some(id) = mob {
            self.journal_merchant_mob(lp, id);
            self.villager_trade_pending(lp, id);
            if let Some(key) = mob_key(lp, id)
                && let Some((m, base)) = mob_body(lp, key)
                && let Some(synced) = mob_synced_ref(&lp.common.lv.store, key)
            {
                let villager = self.mob_entity(lp, m, base, synced);
                self.trigger_trade(lp, &villager, result);
            }
        }
    }
    #[allow(dead_code)]
    pub(in crate::game) fn merchant_scroll(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        d: f32,
    ) -> bool {
        let Some(m) = lp
            .common
            .pl
            .station
            .as_mut()
            .and_then(|s| s.merchant.as_mut())
        else {
            return false;
        };
        if m.session.offers.len() > 7 {
            let max = m.session.offers.len() - 7;
            m.scroll = scrolled(m.scroll, max, d);
            return true;
        }
        false
    }
}

/// `MerchantScreen.mouseScrolled`: `Mth.clamp((int)(scrollOff - scrollY), 0, max)`,
/// so a fractional wheel step that truncates to zero does not move the list.
#[allow(dead_code)]
pub(in crate::game::server_side) fn scrolled(scroll: usize, max: usize, d: f32) -> usize {
    ((scroll as f64 - f64::from(d)) as i32).clamp(0, max as i32) as usize
}

#[cfg(test)]
#[path = "tests/random_sequences_save_tests.rs"]
pub(in crate::game) mod random_sequences_save_tests;

#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;

    /// `MerchantScreen.mouseScrolled`: the offset is `(int)(scrollOff - scrollY)`
    /// clamped, so the list moves by as many rows as the event's delta and a
    /// fractional delta still moves one row (the truncation is after the
    /// subtraction). Sunrise moved exactly one row per event.
    #[test]
    fn the_offers_scroll_by_the_wheel_delta() {
        assert_eq!(scrolled(3, 5, 1.0), 2, "one notch down");
        assert_eq!(scrolled(3, 5, -1.0), 4, "one notch up");
        assert_eq!(scrolled(3, 5, 0.25), 2, "a fraction still moves a row");
        assert_eq!(scrolled(3, 5, 2.5), 0, "a two-and-a-half notch event");
        assert_eq!(scrolled(0, 5, 1.0), 0, "clamped at the top");
        assert_eq!(scrolled(5, 5, -1.0), 5, "clamped at the bottom");
    }

    #[test]
    fn bound_random_sequences_publish_through_ownership_log() {
        let dir = std::env::temp_dir().join(format!(
            "sunrise-bound-random-sequences-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ownership = sunrise_sim::save::ownership_log::WorldOwnership::open(&dir)
            .unwrap()
            .shared();
        let root = sunrise_sim::save::root::RootHandle::bound(dir.clone(), ownership.clone());
        let mut data = RandomSequences::new_dirty();
        let _ =
            sunrise_core::random::RandomSource::next_int_bound(data.get("minecraft:test", 42), 100);
        write_random_sequences_bound(&root, &mut data);
        let outcomes = ownership.lock().unwrap().drain_outcomes();
        assert!(outcomes.iter().any(|outcome| matches!(
            outcome,
            sunrise_sim::save::ownership::WriteOutcome::Durable {
                file: sunrise_sim::save::ownership::SaveFile::Data(rel),
                ..
            } if rel.as_ref() == "data/minecraft/random_sequences.dat"
        )));
        let reopened = read_random_sequences_bound(&root).unwrap();
        assert_eq!(reopened.ids(), ["minecraft:test"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bound_random_sequences_recovers_corrupt_when_settled_and_refuses_closed_or_undecided() {
        use sunrise_sim::save::ownership::{
            CommitId, Generation, Location, LogEntry, PreservedPath, PublishIntent, RecordGen,
        };
        use sunrise_sim::save::ownership_log::{OwnershipLog, WorldLayout, WorldOwnership};
        use sunrise_sim::save::root::{RootHandle, RootReadError};

        let dir = tempfile::tempdir().unwrap();
        let path = random_sequences_file(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"not valid nbt").unwrap();

        let ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let root = RootHandle::bound(dir.path().to_path_buf(), ownership);
        let mut recovered = read_random_sequences_bound(&root).unwrap();
        assert!(recovered.ids().is_empty());
        assert!(recovered.take_dirty_nbt().is_some());

        root.retire().unwrap();
        assert!(matches!(
            read_random_sequences_bound(&root),
            Err(RootReadError::Closed(_))
        ));
        drop(root);

        let layout = WorldLayout::new(dir.path());
        let data_file = layout.data_file(&path).unwrap();
        let prev_path = path.with_file_name("random_sequences.dat.prev.1");
        let tmp_path = path.with_file_name("random_sequences.dat.tmp.1");
        let (mut log, _) = OwnershipLog::open(&layout.log_path()).unwrap();
        log.append(&[LogEntry::Intent(PublishIntent {
            id: CommitId(1),
            target: RecordGen {
                file: data_file,
                seq: 1,
            },
            old: Generation {
                at: Location::File {
                    path: PreservedPath(prev_path),
                },
                digest: [0x11; 16],
                len: 4,
            },
            prepared: Generation {
                at: Location::File {
                    path: PreservedPath(tmp_path),
                },
                digest: [0x22; 16],
                len: 4,
            },
            receives: Default::default(),
            retires: Default::default(),
            holds: Default::default(),
        })])
        .unwrap();
        drop(log);

        let undecided_ownership = WorldOwnership::open(dir.path()).unwrap().shared();
        let undecided_root = RootHandle::bound(dir.path().to_path_buf(), undecided_ownership);
        assert!(matches!(
            read_random_sequences_bound(&undecided_root),
            Err(RootReadError::Undecided { .. })
        ));
    }
}

#[cfg(test)]
pub(in crate::game) mod select_on_a_server_tests {}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
