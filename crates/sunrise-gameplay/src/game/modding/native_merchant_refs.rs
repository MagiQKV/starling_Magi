//! Merchant handles for native server mods: villagers and wandering traders.
use super::commands::Target;
use super::native_living_flags::live_mob;
use super::native_mob_refs::{mob_body, mob_body_mut, mob_key};
use mod_api::{EntityRef, MerchantRef, PlayerRef};
use sunrise_core::identifier::Identifier;
use sunrise_sim::{
    merchant::{MerchantOffer, Trader},
    mobs::{
        Species,
        villager::{self, VILLAGER_TYPES},
    },
};

/// The index of a `minecraft:` registry id in a table of bare names.
fn registry_index(id: &str, names: &[&str]) -> Option<u8> {
    let id = Identifier::parse(id).ok()?;
    if id.namespace() != "minecraft" {
        return None;
    }
    names.iter().position(|n| *n == id.path()).map(|i| i as u8)
}

impl crate::game::ServerGame<'_> {
    fn native_merchant_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
    ) -> Option<u32> {
        let Target::Mob(id) = self.native_entity_target(lp, merchant.entity())? else {
            return None;
        };
        live_mob(lp, id)
            .filter(|m| matches!(m.species(), Species::Villager | Species::WanderingTrader))
            .map(|_| id)
    }

    fn native_villager_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
    ) -> Option<u32> {
        let id = self.native_merchant_id(lp, merchant)?;
        (mob_body(lp, id)?.species() == Species::Villager).then_some(id)
    }

    /// Reads offers, experience, and level of mob `id`, preferring a guest's open trade screen copy.
    fn merchant_read<T>(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
        read: impl FnOnce(&[MerchantOffer], i32, i32) -> T,
    ) -> Option<T> {
        Some(self.merchant_read_lent(lp, id, mob_body(lp, id)?, read))
    }

    /// The same read for a mob body held apart from the level's column, as an AI tick holds it.
    pub(in crate::game) fn merchant_read_lent<T>(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
        mob: &sunrise_sim::mobs::Mob,
        read: impl FnOnce(&[MerchantOffer], i32, i32) -> T,
    ) -> T {
        if mob.species() == Species::Villager
            && self
                .stations()
                .professions
                .state_index(&mob.extra.profession)
                .is_none()
        {
            return read(
                &[],
                mob.extra.trade.as_deref().map_or(0, |t| t.xp),
                mob.extra.villager_level.max(1),
            );
        }
        if let Some(session) = self
            .lan_trade_conn(lp, id)
            .and_then(|conn| self.lan_trade_session(lp, conn))
        {
            return read(&session.offers, session.xp, session.level);
        }
        let level = mob.extra.villager_level.max(1);
        match mob.extra.trade.as_deref() {
            Some(t) if !t.unset => read(&t.offers, t.xp, level),
            Some(t) => read(&[], t.xp, level),
            None => read(&[], 0, level),
        }
    }

    /// Changes the offers, experience and level of the mob `id`: on a
    /// guest's open trading screen if there is one (and resent to them), else on
    /// the mob. False when a trade is open somewhere this cannot reach (the host
    /// window, or inside a hook of that trade's own click), or `edit` refused.
    fn merchant_write(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        edit: impl FnOnce(&mut Vec<MerchantOffer>, &mut i32, &mut i32) -> bool,
    ) -> bool {
        let Some(mob) = mob_body(lp, id) else {
            return false;
        };
        if mob.species() == Species::Villager
            && self
                .stations()
                .professions
                .state_index(&mob.extra.profession)
                .is_none()
        {
            return false;
        }
        let flag2 = mob.extra.flag2;
        if let Some(conn) = self.lan_trade_conn(lp, id) {
            let mut done = false;
            let sent = self.lan_trade_edit(lp, conn, |session| {
                done = edit(&mut session.offers, &mut session.xp, &mut session.level);
                if done {
                    session
                        .events
                        .push(sunrise_sim::merchant::Event::OffersRefreshed);
                }
            });
            return sent && done;
        }
        if flag2 {
            return false;
        }
        self.journal_merchant_mob(lp, id);
        let Some(mob) = mob_body_mut(lp, id) else {
            return false;
        };
        let trader = mob.extra.trade.get_or_insert_with(|| {
            Box::new(Trader {
                unset: true,
                ..Trader::default()
            })
        });
        let mut level = mob.extra.villager_level.max(1);
        let done = edit(&mut trader.offers, &mut trader.xp, &mut level);
        let sync_villager = done && mob.species() == Species::Villager;
        if sync_villager {
            mob.extra.villager_level = level.max(1);
        }
        if sync_villager && let Some(key) = mob_key(lp, id) {
            self.write_back_mob(lp, key, None);
        }
        done
    }

    /// Narrows an entity to a villager or wandering trader, or None for
    /// another kind, a stale handle, or a client.
    pub fn merchant(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
    ) -> Option<MerchantRef> {
        let merchant = MerchantRef::new(entity);
        self.native_merchant_id(lp, merchant).map(|_| merchant)
    }

    /// `AbstractVillager.getOffers`, as they are now (a copy). Offers not
    /// rolled yet read as empty: they are rolled when a player first trades,
    /// or by `add_offer`; reading never draws a random.
    pub(in crate::game) fn merchant_offers(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
    ) -> Option<Vec<MerchantOffer>> {
        let id = self.native_merchant_id(lp, merchant)?;
        self.merchant_read(lp, id, |offers, _, _| offers.to_vec())
    }

    /// Replaces offer `index` (a player trading with it is sent the new
    /// offers). False for an index past the end, a stale handle, or an offer
    /// without a real item in `base_cost_a` or `result` (or `cost_b` when set).
    pub(in crate::game) fn merchant_set_offer(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
        index: u32,
        offer: MerchantOffer,
    ) -> bool {
        let Some(mob) = self.native_merchant_id(lp, merchant) else {
            return false;
        };
        self.merchant_write(lp, mob, |offers, _, _| {
            let Some(slot) = offers.get_mut(index as usize) else {
                return false;
            };
            *slot = offer;
            true
        })
    }

    /// Appends an offer, as `getOffers().add(offer)` does. Offers not rolled
    /// yet are rolled first, as `getOffers` does for a player's first trade
    /// (this draws the trade set's world random sequence, as that does).
    /// False for a stale handle or an invalid offer (see `set_offer`).
    pub(in crate::game) fn merchant_add_offer(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
        offer: MerchantOffer,
    ) -> bool {
        let Some(mob) = self.native_merchant_id(lp, merchant) else {
            return false;
        };
        if self.lan_trade_conn(lp, mob).is_none()
            && mob_body(lp, mob).is_some_and(|m| !m.extra.flag2)
            && let Some(key) = mob_key(lp, mob)
        {
            self.ensure_offers(lp, key);
        }
        self.merchant_write(lp, mob, |offers, _, _| {
            offers.push(offer);
            true
        })
    }

    /// Removes offer `index`, the ones after it moving up. False for an index
    /// past the end or a stale handle.
    pub(in crate::game) fn merchant_remove_offer(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
        index: u32,
    ) -> bool {
        let Some(mob) = self.native_merchant_id(lp, merchant) else {
            return false;
        };
        self.merchant_write(lp, mob, |offers, _, _| {
            if index as usize >= offers.len() {
                return false;
            }
            offers.remove(index as usize);
            true
        })
    }

    /// `Merchant.getTradingPlayer`: the player whose trading screen is open on
    /// it. None when nobody trades, or the screen is the host window's.
    pub(in crate::game) fn merchant_trading_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
    ) -> Option<PlayerRef> {
        let id = self.native_merchant_id(lp, merchant)?;
        let conn = self.lan_trade_conn(lp, id)?;
        self.player(lp, self.lan_trade_player(conn)?)
    }

    /// `VillagerData.profession`, a registry id (`minecraft:farmer`; none is
    /// `minecraft:none`). None for a wandering trader.
    pub(in crate::game) fn merchant_profession(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
    ) -> Option<String> {
        let mob = mob_body(lp, self.native_villager_id(lp, merchant)?)?;
        Some(mob.extra.profession.id())
    }

    /// `Villager.setVillagerData` with a new profession: a different one
    /// forgets the offers, which roll again on the next trade. Clients see the
    /// new profession through entity data. False for an unknown id, a wandering
    /// trader, or a villager with a trading screen open.
    pub(in crate::game) fn merchant_set_profession(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
        profession: &str,
    ) -> bool {
        let Some(id) = self.native_villager_id(lp, merchant) else {
            return false;
        };
        let Some(profession) = Identifier::parse(profession)
            .ok()
            .and_then(|id| self.stations().professions.resolve(&id.to_string()))
        else {
            return false;
        };
        let Some(mob) = mob_body(lp, id) else {
            return false;
        };
        if self
            .stations()
            .professions
            .state_index(&mob.extra.profession)
            .is_none()
            || mob.extra.flag2
            || self.lan_trade_conn(lp, id).is_some()
        {
            return false;
        }
        self.journal_merchant_mob(lp, id);
        let table = self.stations().professions.clone();
        let Some(mob) = mob_body_mut(lp, id) else {
            return false;
        };
        villager::set_profession(mob, &table, profession);
        if let Some(key) = mob_key(lp, id) {
            self.write_back_mob(lp, key, None);
        }
        true
    }

    /// `VillagerData.level`, at least 1.
    pub(in crate::game) fn merchant_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
    ) -> Option<i32> {
        let id = self.native_villager_id(lp, merchant)?;
        self.merchant_read(lp, id, |_, _, level| level.max(1))
    }

    /// `VillagerData.withLevel`: `Math.max(1, level)`, with no upper limit in
    /// vanilla. The offers stay as they are; the next level-up adds its trades
    /// (a level past 5 can't level up). A trading guest's session follows,
    /// and gets the sequences a level-up from the new level needs.
    pub(in crate::game) fn merchant_set_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
        level: i32,
    ) -> bool {
        let Some(id) = self.native_villager_id(lp, merchant) else {
            return false;
        };
        let level = level.max(1);
        self.merchant_write(lp, id, |_, _, current| {
            *current = level;
            true
        })
    }

    /// `VillagerData.type`, a registry id (`minecraft:plains`).
    pub(in crate::game) fn merchant_villager_type(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
    ) -> Option<String> {
        let mob = mob_body(lp, self.native_villager_id(lp, merchant)?)?;
        let name = VILLAGER_TYPES[mob.extra.variant as usize % VILLAGER_TYPES.len()];
        Some(format!("minecraft:{name}"))
    }

    /// `VillagerData.withType`: also the type a trading guest's session
    /// rolls its next level-up offers with. False for an unknown id, a
    /// wandering trader, or a trade open where this can't reach.
    pub(in crate::game) fn merchant_set_villager_type(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
        kind: &str,
    ) -> bool {
        let Some(id) = self.native_villager_id(lp, merchant) else {
            return false;
        };
        let Some(kind) = registry_index(kind, &VILLAGER_TYPES) else {
            return false;
        };
        if let Some(conn) = self.lan_trade_conn(lp, id) {
            let variant = format!("minecraft:{}", VILLAGER_TYPES[kind as usize]);
            if !self.lan_trade_edit(lp, conn, |session| session.variant = variant) {
                return false;
            }
        } else if mob_body(lp, id).is_none_or(|m| m.extra.flag2) {
            return false;
        }
        self.journal_merchant_mob(lp, id);
        let Some(mob) = mob_body_mut(lp, id) else {
            return false;
        };
        mob.extra.variant = kind;
        if let Some(key) = mob_key(lp, id) {
            self.write_back_mob(lp, key, None);
        }
        true
    }

    /// `Villager.getVillagerXp`.
    pub(in crate::game) fn merchant_xp(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
    ) -> Option<i32> {
        let id = self.native_villager_id(lp, merchant)?;
        self.merchant_read(lp, id, |_, xp, _| xp)
    }

    /// `Villager.setVillagerXp`: assigned as given, as vanilla does.
    pub(in crate::game) fn merchant_set_xp(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        merchant: MerchantRef,
        xp: i32,
    ) -> bool {
        let Some(id) = self.native_villager_id(lp, merchant) else {
            return false;
        };
        self.merchant_write(lp, id, |_, current, _| {
            *current = xp;
            true
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    use super::*;
    use mod_api::EntityId;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    pub fn spawn(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
    ) -> MerchantRef {
        if !lp.common.lv.world.chunks.contains_key(&(0, 0)) {
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
        }
        let kind = game.res.mob_types().get(kind).unwrap().clone();
        let mob = Mob::new(kind, 0.0);
        let base = EntityBase::new(
            EntityId::new(id).expect("non-zero entity id"),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
        let entity = game.entity(lp, id).unwrap();
        game.merchant(lp, entity).unwrap()
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
