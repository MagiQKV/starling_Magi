//! Leads on boats and rafts (`AbstractBoat implements Leashable`): putting a
//! lead on one, taking it off, `Leashable.tickLeash` (the pull of the rope,
//! the lead snapping past twelve blocks), saving who holds it, and dropping
//! the lead when the boat breaks. The rope is drawn by `leads.rs`
//! (`LeashFeatureRenderer`, four ropes from a boat to a happy ghast).
//! A boat is also a holder (`Holder::Boat`): `Entity.interact`'s sneak click
//! ties the player's mobs and boats to it.
//!
//! The elastic pull of a ridden boat: `Leashable.tickLeash` runs on the
//! server only, and the server's boat that its rider's client drives takes
//! that client's position back (`handleMoveVehicle`), so vanilla never moves
//! it by the rope either. Here the pull lands on the server's copy and the
//! rider's client overwrites it the same way (`tick_boats`).
use super::leads::stamp_boat_leash_change;
use crate::game::ServerGame;
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::Tag;
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::GameGameExt3;
use sunrise_gameplay_common::game::boats_common::Boat;
use sunrise_gameplay_common::game::item_abilities::ability::SHEARS_HARVEST;
use sunrise_gameplay_common::leash_knot::{PendingLeash, settle_pending_leash};
use sunrise_sim::mobs::leash::{self, Holder, HolderState, Pending};
use sunrise_sim::store::{base::EntityBase, key::EntityKey};

/// `AbstractBoat`'s `getBbWidth` and `getBbHeight`.
pub(in crate::game) const WIDTH: f32 = 1.375;
pub(in crate::game) const HEIGHT: f32 = 0.5625;

/// Where the other end of a boat's lead is.
pub enum Held {
    /// The holder is gone: the lead comes off (`canInteractWithLevel`).
    Gone,
    /// In another level or not loaded: nothing happens (`level() ==`).
    Elsewhere,
    /// Its state, and whether it holds a quad lead.
    At(HolderState, bool),
}

pub(in crate::game) fn center(pos: Vec3) -> Vec3 {
    Vec3::new(pos.x, pos.y + f64::from(HEIGHT) / 2.0, pos.z)
}
/// A boat as a lead's holder (`HolderState`), with its id.
pub(in crate::game::server_side) fn boat_state(base: &EntityBase, b: &Boat) -> (u32, HolderState) {
    (
        base.id.get(),
        HolderState {
            position: base.position(),
            center: center(base.position()),
            width: f64::from(WIDTH),
            height: f64::from(HEIGHT),
            yaw: b.yaw,
            velocity: base.velocity,
        },
    )
}
/// The key of the boat body with entity id `id`, unless it is out of its column.
pub(in crate::game) fn boat_key_by_id(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<EntityKey> {
    let key = lp
        .common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()?;
    lp.common.lv.bodies.boats.contains(key).then_some(key)
}
/// The entity id and position of the boat `key`.
fn boat_at(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> Option<(u32, Vec3)> {
    let base = lp.common.lv.store.base(key)?;
    Some((base.id.get(), base.position()))
}
/// The store key of the entity with id `id`, a boat ticking out of its column included.
pub(in crate::game::server_side) fn boat_store_key_by_id(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<EntityKey> {
    mod_api::EntityId::new(id)
        .and_then(|id| lp.common.lv.store.by_id(id))
        .and_then(|occupant| occupant.entity_key())
}
/// The entity id of the knot tied on `fence`.
fn fence_knot_id(lp: &crate::game::server_side::ServerTurn, fence: [i32; 3]) -> Option<u32> {
    let (key, _) = lp
        .common
        .lv
        .bodies
        .knots
        .iter()
        .find(|(_, knot)| knot.fence == fence)?;
    Some(lp.common.lv.store.base(key)?.id.get())
}
pub(in crate::game::server_side) fn distance(a: Vec3, b: Vec3) -> f64 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)).sqrt()
}

impl ServerGame<'_> {
    /// The player whose lead this is: the lead's `leash_player`, else the
    /// local player.
    pub(in crate::game::server_side) fn boat_leash_player(&self, b: &Boat) -> Option<[i32; 4]> {
        b.leash_player.or(self.common.level.player_uuid)
    }
    pub fn boat_holder(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        holder: Holder,
        player: Option<[i32; 4]>,
    ) -> Held {
        match holder {
            Holder::Player => {
                let want = player.or(self.common.level.player_uuid);
                let records = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                // A server's guest (single player's window included) first.
                let guest = self.server.lan.as_ref().and_then(|host| {
                    let g =
                        host.hub.guests.iter().find(|g| {
                            Some(sunrise_sim::lan::playerdata::uuid_ints(g.uuid)) == want
                        })?;
                    Some((host, g))
                });
                if let Some((host, g)) = guest {
                    let g = sunrise_sim::lan::GuestRead::of(g, &records)
                        .expect(crate::game::lan_crafting::NO_RECORD);
                    if !host.hub.here(lp.lv.hub_level(), &g) || !g.loaded {
                        return Held::Elsewhere;
                    }
                    if g.body.death.dead || g.spectator() {
                        return Held::Gone;
                    }
                    let bounds = g.bounds();
                    let (lo, hi) = (bounds.min_position(), bounds.max_position());
                    let moved = g.body.known_movement;
                    let at = g.position();
                    return Held::At(
                        HolderState {
                            position: Vec3::new(at[0], at[1], at[2]),
                            center: Vec3::new(
                                (lo.x + hi.x) / 2.0,
                                (lo.y + hi.y) / 2.0,
                                (lo.z + hi.z) / 2.0,
                            ),
                            width: hi.x - lo.x,
                            height: hi.y - lo.y,
                            yaw: g.body.yaw,
                            velocity: moved,
                        },
                        false,
                    );
                }
                if want != self.common.level.player_uuid {
                    // A player who left: Entity.remove drops what they led.
                    return Held::Gone;
                }
                let Some(v) = self.player_view(lp) else {
                    return Held::Elsewhere;
                };
                if !v.alive || v.spectator {
                    return Held::Gone;
                }
                let lo = v.bounds.min_position();
                let size = v.bounds.max_position().subtract(lo);
                Held::At(
                    HolderState {
                        position: v.position,
                        center: Vec3::new(v.position.x, lo.y + size.y / 2.0, v.position.z),
                        width: size.x,
                        height: size.y,
                        yaw: v.yaw,
                        velocity: v.velocity,
                    },
                    false,
                )
            }
            Holder::Mob(id) => {
                let store = &lp.common.lv.store;
                let Some(key) = mod_api::EntityId::new(id)
                    .and_then(|id| store.by_id(id))
                    .and_then(|occupant| occupant.entity_key())
                else {
                    return Held::Gone;
                };
                let (Some(m), Some(base), Some(bounds)) = (
                    lp.common.lv.bodies.mobs.get(key),
                    store.base(key),
                    store.bounds(key),
                ) else {
                    return Held::Gone;
                };
                if !sunrise_sim::mobs::mob_synced_ref(store, key).is_some_and(|s| s.alive()) {
                    return Held::Gone;
                }
                let (lo, hi) = (bounds.min_position(), bounds.max_position());
                Held::At(
                    HolderState {
                        position: base.position(),
                        center: Vec3::new(
                            (lo.x + hi.x) / 2.0,
                            (lo.y + hi.y) / 2.0,
                            (lo.z + hi.z) / 2.0,
                        ),
                        width: hi.x - lo.x,
                        height: hi.y - lo.y,
                        yaw: base.yaw,
                        velocity: base.velocity,
                    },
                    leash::quad_holder_offsets(m).is_some(),
                )
            }
            Holder::Boat(id) => {
                let held = boat_key_by_id(lp, id).and_then(|key| {
                    Some((
                        lp.common.lv.store.base(key)?,
                        lp.common.lv.bodies.boats.get(key)?,
                    ))
                });
                match held {
                    // supportQuadLeashAsHolder is the ghasts' alone.
                    Some((base, o)) => Held::At(boat_state(base, o).1, false),
                    None => Held::Gone,
                }
            }
            Holder::Knot(pos) => {
                let name = self
                    .common
                    .res
                    .facts()
                    .get(lp.common.lv.world.block(pos[0], pos[1], pos[2]));
                let fence = self
                    .common
                    .res
                    .items()
                    .block_tags
                    .get("minecraft:fences")
                    .is_some_and(|s| s.contains(&*name.name));
                if fence {
                    Held::At(leash::knot_state(pos), false)
                } else {
                    Held::Gone
                }
            }
        }
    }

    /// `Leashable.dropLeash` / `removeLeash` on a boat: the lead falls as an
    /// item (`drop`). The change reaches clients through the entity tracker.
    pub(in crate::game::server_side) fn take_boat_leash(
        b: &mut Boat,
        pos: Vec3,
        drop: bool,
    ) -> Option<[f64; 3]> {
        b.leash.take()?;
        b.leash_player = None;
        drop.then_some(pos.components())
    }

    pub(in crate::game::server_side) fn release_boat_leash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        pos: Vec3,
        b: &mut Boat,
        drop: bool,
    ) {
        let holder = b.leash;
        let old_holder = holder.and_then(|h| self.leash_holder_occupant(lp, h, b.leash_player));
        let key = boat_store_key_by_id(lp, id);
        if holder.is_some()
            && let Some(key) = key
        {
            self.journal_boat_snapshot(lp, key, b);
        }
        let at = Self::take_boat_leash(b, pos, drop);
        if holder.is_some()
            && let Some(key) = key
        {
            stamp_boat_leash_change(lp, key, old_holder, None);
        }
        self.notify_knot_leashee_removed(lp, holder, id);
        if let Some(at) = at {
            self.drop_lead_item(lp, at);
        }
    }

    pub fn release_stored_boat_leash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        drop: bool,
    ) {
        let Some((id, pos)) = boat_at(lp, key) else {
            return;
        };
        let Some((holder, player)) = lp
            .common
            .lv
            .bodies
            .boats
            .get(key)
            .map(|b| (b.leash, b.leash_player))
        else {
            return;
        };
        let old_holder = holder.and_then(|h| self.leash_holder_occupant(lp, h, player));
        if holder.is_some() {
            self.journal_boat(lp, key);
        }
        let Some(boat) = lp.common.lv.bodies.boats.get_mut(key) else {
            return;
        };
        let at = Self::take_boat_leash(boat, pos, drop);
        if holder.is_some() {
            stamp_boat_leash_change(lp, key, old_holder, None);
        }
        self.notify_knot_leashee_removed(lp, holder, id);
        if let Some(at) = at {
            self.drop_lead_item(lp, at);
        }
    }

    /// `AbstractBoat.remove`: a boat that is destroyed drops its lead.
    pub(in crate::game::server_side) fn drop_removed_boat_lead(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some((id, pos)) = boat_at(lp, key) else {
            return;
        };
        let Some((holder, player, has_pending)) = lp
            .common
            .lv
            .bodies
            .boats
            .get(key)
            .map(|b| (b.leash, b.leash_player, b.leash_pending.is_some()))
        else {
            return;
        };
        let old_holder = holder.and_then(|h| self.leash_holder_occupant(lp, h, player));
        if holder.is_some() || has_pending {
            self.journal_boat(lp, key);
        }
        let Some(b) = lp.common.lv.bodies.boats.get_mut(key) else {
            return;
        };
        let had_pending = b.leash_pending.take().is_some();
        let at =
            Self::take_boat_leash(b, pos, true).or_else(|| had_pending.then(|| pos.components()));
        if holder.is_some() {
            stamp_boat_leash_change(lp, key, old_holder, None);
        }
        self.notify_knot_leashee_removed(lp, holder, id);
        if let Some(at) = at {
            self.drop_lead_item(lp, at);
        }
    }

    /// Release the boat `key` that is about to leave the world.
    pub fn boat_removed(&mut self, lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) {
        let Some((id, pos)) = boat_at(lp, key) else {
            return;
        };
        let Some(b) = lp.common.lv.bodies.boats.get(key) else {
            return;
        };
        let (holder, led) = (b.leash, b.leash.is_some() || b.leash_pending.is_some());
        self.notify_knot_leashee_removed(lp, holder, id);
        if led {
            self.drop_lead_item(lp, pos.components());
        }
    }

    /// `Leashable.tickLeash` for the boat `id` (`b`, out of its column) at `pos` going `vel`, at the end of `Entity.baseTick`.
    pub(in crate::game::server_side) fn tick_boat_leash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        b: &mut Boat,
        pos: Vec3,
        vel: &mut Vec3,
    ) {
        if !self.common.transactions.is_empty()
            && let Some(key) = boat_store_key_by_id(lp, id)
        {
            self.journal_boat_snapshot(lp, key, b);
        }
        b.age += 1;
        if let Some(pending) = b.leash_pending {
            let had = (b.leash, b.leash_player, b.leash_pending);
            let old_holder = had.0.and_then(|h| self.leash_holder_occupant(lp, h, had.1));
            self.restore_boat_leash(lp, b, pos, pending);
            if (b.leash, b.leash_player, b.leash_pending) != had
                && let Some(key) = boat_store_key_by_id(lp, id)
            {
                let new_holder = b
                    .leash
                    .and_then(|h| self.leash_holder_occupant(lp, h, b.leash_player));
                stamp_boat_leash_change(lp, key, old_holder, new_holder);
            }
        }
        let Some(holder) = b.leash else {
            return;
        };
        let (state, quad) = match self.boat_holder(lp, holder, b.leash_player) {
            Held::Elsewhere => return,
            // !leashHolder.canInteractWithLevel(): dropLeash with entity_drops
            // on, else removeLeash.
            Held::Gone => {
                let drops = self
                    .common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::ENTITY_DROPS);
                self.release_boat_leash(lp, id, pos, b, drops);
                return;
            }
            Held::At(state, quad) => (state, quad),
        };
        // Leashable.whenLeashedTo: `leashHolder.notifyLeashHolder(this)`; a
        // boat supports a quad lead.
        if let Holder::Mob(holder_id) = holder
            && let Some(key) = mod_api::EntityId::new(holder_id)
                .and_then(|holder_id| lp.common.lv.store.by_id(holder_id))
                .and_then(|occupant| occupant.entity_key())
            && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
        {
            sunrise_sim::mobs::happy_ghast::notify_leash_holder(m);
        }
        let away = distance(state.center, center(pos));
        if away > leash::SNAP {
            let p = state.position;
            self.lead_sound("break", [p.x, p.y, p.z]);
            self.release_boat_leash(lp, id, pos, b, true);
            return;
        }
        if away > leash::ELASTIC - state.width - f64::from(WIDTH)
            && let Some((force, torque)) = leash::elastic_pull(
                pos,
                b.yaw,
                (f64::from(WIDTH), f64::from(HEIGHT)),
                &state,
                *vel,
                quad,
            )
        {
            b.leash_spin += 10.0 * torque;
            let relative = Vec3::new(
                state.velocity.x - vel.x,
                state.velocity.y - vel.y,
                state.velocity.z - vel.z,
            );
            *vel = Vec3::new(
                vel.x + force[0] * 0.8 + relative.x * 0.11,
                vel.y + force[1] * 0.2 + relative.y * 0.11,
                vel.z + force[2] * 0.8 + relative.z * 0.11,
            );
        }
        b.yaw = (f64::from(b.yaw) - b.leash_spin) as f32;
        let base = mod_api::EntityId::new(id)
            .and_then(|id| lp.common.lv.store.by_id(id))
            .and_then(|occupant| occupant.entity_key())
            .and_then(|key| lp.common.lv.store.base(key))
            .expect("a ticking boat keeps its store base");
        b.leash_spin *= f64::from(self.boat_angular_friction(lp, b, base, pos));
    }

    /// `Leashable.angularFriction`.
    pub(in crate::game::server_side) fn boat_angular_friction(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        b: &Boat,
        base: &EntityBase,
        pos: Vec3,
    ) -> f32 {
        if b.ground.on_ground {
            let (x, z) = (pos.x.floor() as i32, pos.z.floor() as i32);
            let y = (pos.y - 0.500_001).floor() as i32;
            let state = lp.common.lv.world.block(x, y, z);
            let own = self.common.res.facts().get(state).friction;
            self.boat_friction(lp, b, base, BlockPos::new(x, y, z), state, own) * 0.91
        } else if b.in_liquid() {
            0.8
        } else {
            0.91
        }
    }

    /// `Leashable.restoreLeashFromSave` in the boat's own level: a player holder counts only while resident here.
    pub(in crate::game::server_side) fn restore_boat_leash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        b: &mut Boat,
        pos: Vec3,
        pending: Pending,
    ) {
        let found = match pending {
            Pending::Knot(p) => Some((Holder::Knot(p), None)),
            Pending::Uuid(u) => {
                let player_here = self.leash_guest_here(lp, u).unwrap_or(
                    self.common.level.player_uuid == Some(u) && lp.common.pl.player.is_some(),
                );
                if player_here {
                    Some((Holder::Player, Some(u)))
                } else {
                    self.mob_by_uuid(lp, u)
                        .map(|id| (Holder::Mob(id), None))
                        .or_else(|| self.boat_by_uuid(lp, u).map(|id| (Holder::Boat(id), None)))
                        .or_else(|| self.knot_by_uuid(lp, u).map(|p| (Holder::Knot(p), None)))
                }
            }
        };
        match settle_pending_leash(found, i64::from(b.age)) {
            PendingLeash::Tie(holder, player) => {
                // The boat is out of the list while it ticks: its own knot is made here, not found by `lead_fences`.
                b.leash_knot_id = if let Holder::Knot(fence) = holder {
                    self.forget_untied_knots(lp);
                    Some(self.tie_knot(lp, fence))
                } else {
                    None
                };
                b.leash = Some(holder);
                b.leash_player = player;
                b.leash_pending = None;
            }
            PendingLeash::DropLead => {
                b.leash_pending = None;
                self.drop_lead_item(lp, pos.components());
            }
            PendingLeash::Wait => {}
        }
    }

    /// The `leash` tag of a boat about to be saved.
    pub(in crate::game::server_side) fn write_boat_leash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: &mut Tag,
        key: EntityKey,
    ) {
        let Tag::Compound(map) = tag else { return };
        map.remove(&"leash".into());
        let Some(b) = lp.common.lv.bodies.boats.get(key) else {
            return;
        };
        let (holder, pending, player) = (b.leash, b.leash_pending, self.boat_leash_player(b));
        let value = match (holder, pending) {
            (Some(Holder::Mob(id)), _) => {
                let uuid = self.mob_uuid(lp, id);
                leash::to_nbt(Holder::Mob(id), Some(uuid))
            }
            (Some(Holder::Boat(id)), _) => {
                let uuid = self.uuid_for(lp, id);
                leash::to_nbt(Holder::Boat(id), Some(uuid))
            }
            (Some(h), _) => leash::to_nbt(h, player),
            (None, Some(Pending::Knot(p))) => leash::to_nbt(Holder::Knot(p), None),
            (None, Some(Pending::Uuid(u))) => leash::to_nbt(Holder::Player, Some(u)),
            _ => None,
        };
        if let Some(v) = value {
            map.insert("leash".into(), v);
        }
    }

    /// Whether the player acting holds this boat's lead.
    pub(in crate::game::server_side) fn boat_led_by_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let me = self.acting_player_uuid(lp);
        lp.common.lv.bodies.boats.get(key).is_some_and(|b| {
            b.leash == Some(Holder::Player) && self.boat_leash_player(b) == Some(me)
        })
    }

    /// The boat with this UUID (`ServerLevel.getEntity`).
    pub fn boat_by_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: [i32; 4],
    ) -> Option<u32> {
        let key = lp
            .common
            .lv
            .store
            .by_uuid(sunrise_sim::lan::playerdata::ints_uuid(uuid))?
            .entity_key()?;
        if !lp.common.lv.bodies.boats.contains(key) {
            return None;
        }
        let id = lp.common.lv.store.base(key)?.id.get();
        self.resident_source_target_visible(
            lp,
            lp.common.lv.dim().key(),
            super::commands::Target::Boat(id),
        )
        .then_some(id)
    }

    /// The fence post of the leash knot with this UUID (`ServerLevel.getEntity`):
    /// a summoned or loaded `minecraft:leash_knot`, which sits on its block.
    pub(in crate::game::server_side) fn knot_by_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: [i32; 4],
    ) -> Option<[i32; 3]> {
        let lv = &lp.common.lv;
        let key = lv
            .store
            .by_uuid(sunrise_sim::lan::playerdata::ints_uuid(uuid))?
            .entity_key()?;
        if let Some(knot) = lv.bodies.knots.get(key) {
            return Some(knot.fence);
        }
        lv.bodies
            .others
            .get(key)
            .filter(|other| other.knot_check.is_some())?;
        let block = sunrise_core::position::BlockPos::containing(lv.store.base(key)?.position());
        Some([block.x, block.y, block.z])
    }

    /// The boats on the acting player's lead within 32 blocks of a point
    /// (`Leashable.leashableInArea`).
    pub(in crate::game) fn player_led_boats(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        around: glam::DVec3,
    ) -> Vec<EntityKey> {
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .boats
            .iter()
            .map(|(key, _)| key)
            .collect();
        keys.into_iter()
            .filter(|&key| {
                let Some((_, pos)) = boat_at(lp, key) else {
                    return false;
                };
                let c = center(pos);
                self.boat_led_by_player(lp, key)
                    && (c.x - around.x).abs() <= 16.0 + f64::from(WIDTH) / 2.0
                    && (c.y - around.y).abs() <= 16.0
                    && (c.z - around.z).abs() <= 16.0 + f64::from(WIDTH) / 2.0
            })
            .collect()
    }

    /// The boats whose lead hangs on `holder`.
    pub(in crate::game) fn boats_on(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        holder: Holder,
    ) -> Vec<EntityKey> {
        lp.common
            .lv
            .bodies
            .boats
            .iter()
            .filter(|(_, b)| b.leash == Some(holder))
            .map(|(key, _)| key)
            .collect()
    }

    /// `Leashable.canHaveALeashAttachedTo` for the boat `key` and an entity centred at `at`.
    pub(in crate::game::server_side) fn boat_can_attach(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
        at: glam::DVec3,
    ) -> bool {
        let Some((_, pos)) = boat_at(lp, key) else {
            return false;
        };
        distance(Vec3::new(at.x, at.y, at.z), center(pos)) <= leash::SNAP
    }

    /// The acting player's boats on a lead go to `to` (`Entity.interact` of a
    /// sneak click on a mob, `LeadItem.bindPlayerMobs`, the knot's
    /// `interact`), the ones in reach of `at`. Whether any did.
    pub(in crate::game) fn tie_player_boats(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: glam::DVec3,
        to: Holder,
    ) -> bool {
        let knot_id = match to {
            Holder::Knot(fence) => fence_knot_id(lp, fence),
            _ => None,
        };
        let new_holder = self.leash_holder_occupant(lp, to, None);
        let mut any = false;
        for key in self.player_led_boats(lp, at) {
            // Leashable.setLeashedTo: `this != holder`.
            if boat_at(lp, key).is_some_and(|(id, _)| to == Holder::Boat(id)) {
                continue;
            }
            if !self.boat_can_attach(lp, key, at) {
                continue;
            }
            let old_holder = lp
                .common
                .lv
                .bodies
                .boats
                .get(key)
                .and_then(|b| self.leash_holder_occupant(lp, b.leash?, b.leash_player));
            self.journal_boat(lp, key);
            if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
                b.leash = Some(to);
                b.leash_knot_id = knot_id;
                b.leash_player = None;
                stamp_boat_leash_change(lp, key, old_holder, new_holder);
                any = true;
            }
        }
        any
    }

    /// `LeashFenceKnotEntity.interact`: the boats on the knot go back on the
    /// acting player's lead. Whether any did.
    pub(in crate::game) fn take_knot_boats(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        knot: [i32; 3],
    ) -> bool {
        let me = self.acting_player_uuid(lp);
        let player = self.player_center(lp);
        let old_holder = self.leash_holder_occupant(lp, Holder::Knot(knot), None);
        let new_holder = self.leash_holder_occupant(lp, Holder::Player, Some(me));
        let mut any = false;
        for key in self.boats_on(lp, Holder::Knot(knot)) {
            if !self.boat_can_attach(lp, key, player) {
                continue;
            }
            self.journal_boat(lp, key);
            if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
                b.leash = Some(Holder::Player);
                b.leash_player = Some(me);
                stamp_boat_leash_change(lp, key, old_holder, new_holder);
                any = true;
            }
        }
        self.notify_knot_leashee_removed(lp, Some(Holder::Knot(knot)), 0);
        any
    }

    /// `Leashable.dropLeash` for each boat in `list`.
    pub fn drop_boat_leashes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        list: &[EntityKey],
    ) {
        for &key in list {
            if lp.common.lv.bodies.boats.contains(key) {
                self.release_stored_boat_leash(lp, key, true);
            }
        }
    }
}

impl ServerGame<'_> {
    /// `Entity.interact`'s lead part for the boat `key`; whether it took the click.
    pub(in crate::game) fn interact_boat_leash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        let Some((id, pos)) = boat_at(lp, key) else {
            return false;
        };
        let item = self.common.held(&lp.common).map(|s| s.item.to_string());
        let c = center(pos);
        let at = [c.x, c.y, c.z];
        // The sneak branch: the player's mobs and boats on leads are re-tied
        // to this boat.
        let sneaking = self.server_acting_sneak(lp);
        if sneaking
            && self.tie_player_leads(lp, glam::DVec3::new(c.x, c.y, c.z), Holder::Boat(id), None)
        {
            self.lead_game_event(lp, "minecraft:entity_action", at);
            self.lead_sound("tied", at);
            return true;
        }
        // Entity.shearOffAllLeashConnections: its own lead and every one
        // hanging on it.
        if self.held_shears(lp, SHEARS_HARVEST) {
            let held_mobs: Vec<u32> = lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .filter(|(_, m)| m.extra.leash == Some(Holder::Boat(id)))
                .filter_map(|(mob, _)| Some(lp.common.lv.store.base(mob)?.id.get()))
                .collect();
            let mut held_boats = self.boats_on(lp, Holder::Boat(id));
            if lp
                .common
                .lv
                .bodies
                .boats
                .get(key)
                .is_some_and(|b| b.leash.is_some())
            {
                held_boats.push(key);
            }
            if !held_mobs.is_empty() || !held_boats.is_empty() {
                for m in held_mobs {
                    self.break_leash(lp, m, true, false);
                }
                self.drop_boat_leashes(lp, &held_boats);
                self.lead_game_event(lp, "minecraft:shear", at);
                self.server_play_sound("minecraft:item.shears.snip", at, 1.0, 1.0);
                self.damage_held_tool(lp);
                return true;
            }
        }
        if self.boat_led_by_player(lp, key) {
            // hasInfiniteMaterials: removeLeash, else dropLeash.
            let drop = !lp.common.pl.creative;
            self.release_stored_boat_leash(lp, key, drop);
            self.lead_game_event(lp, "minecraft:entity_interact", at);
            self.lead_sound("untied", at);
            return true;
        }
        let taken_by_player = lp
            .common
            .lv
            .bodies
            .boats
            .get(key)
            .is_some_and(|b| b.leash == Some(Holder::Player));
        if item.as_deref() == Some("minecraft:lead") && !taken_by_player {
            let player = self.player_center(lp);
            if self.boat_can_attach(lp, key, player) {
                self.release_stored_boat_leash(lp, key, true);
                let player_uuid = self.acting_player_uuid(lp);
                self.journal_boat(lp, key);
                let Some(b) = lp.common.lv.bodies.boats.get_mut(key) else {
                    return true;
                };
                // LeashData.setLeashHolder forgets a holder still waiting in the save.
                b.leash = Some(Holder::Player);
                b.leash_pending = None;
                b.leash_player = Some(player_uuid);
                let new_holder = self.leash_holder_occupant(lp, Holder::Player, Some(player_uuid));
                stamp_boat_leash_change(lp, key, None, new_holder);
                self.lead_sound("tied", at);
                // The lead is always used up.
                self.consume_player_slot(lp, self.common.held_slot(&lp.common), 1);
                return true;
            }
        }
        false
    }
}

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::native_surface::BoatFrictionGameExt as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;

    fn base_at(id: u32, at: Vec3) -> EntityBase {
        EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            sunrise_gameplay_common::game::boats_common::boat_keys("oak").unwrap()[0],
            [0; 4],
            at,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        )
    }
    #[test]
    fn a_boat_is_centred_half_its_height_up() {
        let c = center(Vec3::new(1.0, 64.0, 2.0));
        assert_eq!((c.x, c.z), (1.0, 2.0));
        assert!((c.y - 64.28125).abs() < 1e-9);
    }
    #[test]
    fn a_boat_holds_a_lead_from_its_centre() {
        let b = Boat::new("oak".into(), Vec3::new(1.0, 64.0, 2.0), 90.0);
        let mut base = base_at(7, Vec3::new(1.0, 64.0, 2.0));
        base.velocity = Vec3::new(0.1, 0.0, 0.0);
        let (id, s) = boat_state(&base, &b);
        assert_eq!(id, 7);
        assert!((s.center.y - 64.28125).abs() < 1e-9);
        assert!((s.width - 1.375).abs() < 1e-9 && (s.height - 0.5625).abs() < 1e-9);
        assert_eq!((s.yaw, s.velocity.x), (90.0, 0.1));
    }
    #[test]
    fn a_boat_holder_is_an_entity_not_a_player() {
        assert_eq!(Holder::Boat(7).who(), None);
        assert_ne!(Holder::Boat(7), Holder::Mob(7));
    }
    #[test]
    fn distances_are_euclidean() {
        let d = distance(Vec3::new(0.0, 0.0, 0.0), Vec3::new(3.0, 4.0, 0.0));
        assert!((d - 5.0).abs() < 1e-12);
    }

    fn spawn_boat(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
    ) -> (u32, EntityKey) {
        let boat = Boat::new("oak".into(), at, 0.0);
        let id = crate::game::server_side::lan_entities::commit_next_entity_id(
            &mut game.server.next_entity,
        );
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            boat.kind(),
            [0, 0, 0, id as i32],
            at,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        let key = game.admit_new_boat(lp, base, sunrise_sim::store::cold::ColdBase::new(), boat);
        (id, key)
    }

    #[test]
    #[ignore = "daily"]
    fn expiring_saved_boat_leash_stamps_boat_domain() {
        use sunrise_sim::store::occupant::ServerOccupant;
        use sunrise_sim::turn_changes::{ChangeDomain, ConsumerId};

        crate::game::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let (boat_id, boat_key) = spawn_boat(game, lp, Vec3::new(0.5, 64.0, 0.5));
                {
                    let boat = lp.common.lv.bodies.boats.get_mut(boat_key).unwrap();
                    boat.age = 100;
                    boat.leash_pending = Some(Pending::Uuid([1, 2, 3, 4]));
                }
                lp.common
                    .lv
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::Seen);
                let boat_before = lp
                    .common
                    .lv
                    .store
                    .turn_changes()
                    .revisions()
                    .stamp(ChangeDomain::Boat);

                let mut boat = lp.common.lv.bodies.boats.remove(boat_key).unwrap();
                let pos = lp.common.lv.store.base(boat_key).unwrap().position();
                let mut vel = Vec3::new(0.0, 0.0, 0.0);
                game.tick_boat_leash(lp, boat_id, &mut boat, pos, &mut vel);
                assert!(boat.leash.is_none());
                assert!(boat.leash_pending.is_none());
                lp.common.lv.bodies.boats.insert(boat_key, boat);

                let feed = lp.common.lv.store.turn_changes();
                assert_ne!(feed.revisions().stamp(ChangeDomain::Boat), boat_before);
                assert!(feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::Boat));
                assert!(feed.pending_for(ConsumerId::Seen).iter().any(|change| {
                    change.occupant == ServerOccupant::Entity(boat_key)
                        && change.new_domain == ChangeDomain::Boat
                }));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn aborted_transaction_rolls_back_boat_leash_mutations() {
        use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
        use sunrise_sim::turn_changes::{ChangeDomain, ConsumerId};

        crate::game::native_entity_refs::tests::with_resident_game(|game| {
            game.with_turn(|game, lp| {
                static BOAT_MARKER: sunrise_mod_runtime::attachments::AttachmentType<i32> =
                    sunrise_mod_runtime::attachments::AttachmentType {
                        namespace: "test",
                        name: "boat_rollback",
                        default: || 0,
                        codec: None,
                        copy_on_death: false,
                        sync_codec: None,
                    };
                let (boat_id, boat_key) = spawn_boat(game, lp, Vec3::new(0.5, 64.0, 0.5));
                let (holder_id, _) = spawn_boat(game, lp, Vec3::new(3.5, 64.0, 0.5));
                let dim = lp.common.lv.dim();
                let epoch = game.server_level(lp, dim.id()).unwrap().epoch();
                let holder = mod_api::AttachmentHolder::Entity(mod_api::EntityRef::new(
                    epoch,
                    mod_api::EntityId::new(boat_id).unwrap(),
                    mod_api::Incarnation::ENTITY,
                ));
                let att_index = game
                    .common
                    .attachment_indexes
                    .entry(dim)
                    .or_default()
                    .clone();
                let mut att_map = sunrise_mod_runtime::attachments::Attachments::default();
                BOAT_MARKER
                    .set(&mut att_map, mod_api::Holder::Entity(boat_id), 42)
                    .unwrap();
                lp.common
                    .lv
                    .bodies
                    .boats
                    .get_mut(boat_key)
                    .unwrap()
                    .attachment_lifetime
                    .bind(&mut att_map, &att_index, holder);
                game.common.entity_attachments.insert(boat_id, att_map);
                assert!(
                    att_index
                        .lock()
                        .unwrap()
                        .snapshot_named("test", "boat_rollback")
                        .slot_for(holder)
                        .is_some()
                );
                lp.common.lv.bodies.boats.get_mut(boat_key).unwrap().leash =
                    Some(Holder::Boat(holder_id));
                lp.common
                    .lv
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::Seen);
                let boat_before = lp
                    .common
                    .lv
                    .store
                    .turn_changes()
                    .revisions()
                    .stamp(ChangeDomain::Boat);

                game.storage_scope(lp, |game, lp, _| {
                    game.release_stored_boat_leash(lp, boat_key, false);
                    assert!(
                        lp.common
                            .lv
                            .bodies
                            .boats
                            .get(boat_key)
                            .unwrap()
                            .leash
                            .is_none()
                    );
                    ((), false)
                });
                let restored_boat = lp.common.lv.bodies.boats.get(boat_key).unwrap();
                assert_eq!(restored_boat.leash, Some(Holder::Boat(holder_id)));
                assert!(restored_boat.attachment_lifetime.is_bound());
                assert!(
                    att_index
                        .lock()
                        .unwrap()
                        .snapshot_named("test", "boat_rollback")
                        .slot_for(holder)
                        .is_some()
                );

                game.storage_scope(lp, |game, lp, _| {
                    assert!(game.kill_vehicle_object(
                        lp,
                        crate::game::server_side::commands_common::Target::Boat(boat_id),
                    ));
                    assert!(lp.common.lv.bodies.boats.get(boat_key).is_none());
                    assert!(
                        att_index
                            .lock()
                            .unwrap()
                            .snapshot_named("test", "boat_rollback")
                            .slot_for(holder)
                            .is_none()
                    );
                    ((), false)
                });
                assert!(lp.common.lv.bodies.boats.get(boat_key).is_some());
                assert!(
                    lp.common
                        .lv
                        .store
                        .base(boat_key)
                        .is_some_and(|b| !b.is_removed())
                );
                assert!(
                    att_index
                        .lock()
                        .unwrap()
                        .snapshot_named("test", "boat_rollback")
                        .slot_for(holder)
                        .is_some()
                );
                let feed = lp.common.lv.store.turn_changes();
                assert_eq!(feed.revisions().stamp(ChangeDomain::Boat), boat_before);
                assert!(!feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::Boat));

                let pending = Some(Pending::Uuid([1, 2, 3, 4]));
                {
                    let boat = lp.common.lv.bodies.boats.get_mut(boat_key).unwrap();
                    boat.leash = None;
                    boat.age = 100;
                    boat.leash_pending = pending;
                }
                game.storage_scope(lp, |game, lp, _| {
                    let mut boat = lp.common.lv.bodies.boats.remove(boat_key).unwrap();
                    let pos = lp.common.lv.store.base(boat_key).unwrap().position();
                    let mut vel = Vec3::new(0.0, 0.0, 0.0);
                    game.tick_boat_leash(lp, boat_id, &mut boat, pos, &mut vel);
                    assert!(boat.leash_pending.is_none());
                    lp.common.lv.bodies.boats.insert(boat_key, boat);
                    ((), false)
                });
                let restored = lp.common.lv.bodies.boats.get(boat_key).unwrap();
                assert_eq!(restored.age, 100);
                assert_eq!(restored.leash_pending, pending);
                let feed = lp.common.lv.store.turn_changes();
                assert_eq!(feed.revisions().stamp(ChangeDomain::Boat), boat_before);
                assert!(!feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::Boat));

                let fence = [2, 64, 2];
                let knot_id = game.tie_knot(lp, fence);
                let knot_key = lp
                    .common
                    .lv
                    .store
                    .by_id(mod_api::EntityId::new(knot_id).unwrap())
                    .and_then(sunrise_sim::store::occupant::ServerOccupant::entity_key)
                    .expect("tie_knot registers the fence knot");
                {
                    let boat = lp.common.lv.bodies.boats.get_mut(boat_key).unwrap();
                    boat.leash = Some(Holder::Knot(fence));
                    boat.leash_pending = None;
                }
                lp.common
                    .lv
                    .store
                    .turn_changes_mut()
                    .ack_consumer(ConsumerId::Seen);
                let knot_boat_before = lp
                    .common
                    .lv
                    .store
                    .turn_changes()
                    .revisions()
                    .stamp(ChangeDomain::Boat);
                game.storage_scope(lp, |game, lp, _| {
                    game.release_stored_boat_leash(lp, boat_key, false);
                    assert!(lp.common.lv.bodies.knots.get(knot_key).is_none());
                    assert!(
                        lp.common
                            .lv
                            .store
                            .base(knot_key)
                            .is_none_or(|b| b.is_removed())
                    );
                    ((), false)
                });
                assert_eq!(
                    lp.common.lv.bodies.boats.get(boat_key).unwrap().leash,
                    Some(Holder::Knot(fence)),
                );
                assert!(
                    lp.common
                        .lv
                        .store
                        .base(knot_key)
                        .is_some_and(|b| !b.is_removed())
                );
                assert!(lp.common.lv.bodies.knots.get(knot_key).is_some());
                let feed = lp.common.lv.store.turn_changes();
                assert_eq!(feed.revisions().stamp(ChangeDomain::Boat), knot_boat_before);
                assert!(!feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::Boat));
            });
        });
    }
}
