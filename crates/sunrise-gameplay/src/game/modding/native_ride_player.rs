//! A mob riding a server player (`Entity.startRiding` with a player as the
//! vehicle), for `EntityRef::ride_player` only (#4456): Tinkers' Construct's
//! piggyback pack seats a mob on its wearer. `EntityRef::start_riding` keeps
//! refusing a player vehicle.
//!
//! Vanilla never seats anything on a player (`/ride` refuses with
//! `cant_ride_players`), so every path here is reached only after a mod's
//! call left a mob seated on a player: the mount checks, the
//! seat (`server_position_riders`), the validity (`player_vehicle`) and the
//! vehicle player's own `SetPassengers` (`tell_vehicle_players`) all start by
//! finding a player behind that id, and find none in a vanilla game.
use super::commands::Target;
use super::native_mob_refs::mob_row;
use mod_api::{EntityRef, RidePlayerRefusal};
use sunrise_protocol::packets::play;
use sunrise_sim::lan::entity::Riding;
use sunrise_sim::mobs::Species;
use sunrise_sim::store::occupant::ServerOccupant;

impl crate::game::ServerGame<'_> {
    /// The entity id a player target has: the vehicle id its passengers keep.
    pub(in crate::game::server_side) fn player_vehicle_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: Target,
    ) -> Option<u32> {
        match player {
            Target::Player => lp
                .common
                .pl
                .player
                .as_ref()
                .map(|_| self.own_entity_id(lp) as u32)
                .filter(|&id| id != 0),
            Target::Guest(conn) => self
                .command_guest(conn)
                .filter(|g| g.dimension == lp.common.lv.dim().id())
                .map(|g| g.entity_id as u32),
            _ => None,
        }
    }

    /// `Entity.startRiding(player, force)` for the mob `entity`, with each
    /// refusal named. The mount itself is `start_riding_target`'s, the path
    /// every other vehicle takes.
    pub fn entity_ride_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        player: EntityRef,
        force: bool,
    ) -> Result<(), RidePlayerRefusal> {
        let rider = self
            .native_entity_target(lp, entity)
            .ok_or(RidePlayerRefusal::NoEntity)?;
        let vehicle = self
            .native_entity_target(lp, player)
            .ok_or(RidePlayerRefusal::NoEntity)?;
        if !matches!(vehicle, Target::Player | Target::Guest(_)) {
            return Err(RidePlayerRefusal::NotAPlayer);
        }
        let vehicle_id = self
            .player_vehicle_id(lp, vehicle)
            .ok_or(RidePlayerRefusal::NoEntity)?;
        if entity.id() == player.id() {
            return Err(RidePlayerRefusal::SameEntity);
        }
        let id = match rider {
            Target::Mob(id) => id,
            Target::Player | Target::Guest(_) => return Err(RidePlayerRefusal::PlayerRider),
            _ => return Err(RidePlayerRefusal::UnsupportedRider),
        };
        let (mob, _) = mob_row(lp, id)
            .filter(|(_, b)| !b.is_removed())
            .ok_or(RidePlayerRefusal::NoEntity)?;
        if self.seated_passenger_vehicle(lp, id) == Some(vehicle_id) {
            return Err(RidePlayerRefusal::AlreadyRiding);
        }
        let cannot_ride = mob.extra.boarding_cooldown > 0
            || matches!(mob.species(), Species::Warden | Species::Wither);
        if self.player_rides(lp, vehicle, id) {
            return Err(RidePlayerRefusal::Cycle);
        }
        if !force {
            if self.has_seated_passengers(lp, vehicle_id) {
                return Err(RidePlayerRefusal::Full);
            }
            if cannot_ride {
                return Err(RidePlayerRefusal::CannotRide);
            }
        }
        if self
            .try_start_riding_with(lp, rider, vehicle, force, true)
            .is_ok()
        {
            Ok(())
        } else {
            Err(RidePlayerRefusal::Canceled)
        }
    }

    /// Gets every mob off the player whose entity id is `vehicle`, or off every player when
    /// None: no save holds a player vehicle, and a player leaving, dying or changing level
    /// carries nothing with it. Each mob gets off as `stop_riding` takes it off (`entity_mount`
    /// hears it); one a listener kept on is taken off anyway. Nothing to do, and nothing
    /// allocated, while no mob rides a player, which is every vanilla game.
    pub(in crate::game) fn eject_player_riders(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: Option<u32>,
    ) {
        let lv = &lp.common.lv;
        let riders: Vec<(u32, u32)> = lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, _)| {
                if lv.store.base(key)?.is_removed() {
                    return None;
                }
                let seat = lv.store.riding().vehicle_of(ServerOccupant::Entity(key))?;
                let v = self.occupant_wire(lp, seat)?;
                let on_player = match vehicle {
                    Some(only) => v == only,
                    None => seat.player().is_some(),
                };
                if !on_player {
                    return None;
                }
                Some((lv.store.base(key)?.id.get(), v))
            })
            .collect();
        for (id, v) in riders {
            self.dismount_mob(lp, id);
            if self.seated_passenger_vehicle(lp, id) == Some(v) {
                self.dismount_mob_reentrant(lp, id);
            }
        }
    }

    /// Whether `player` rides the mob `rider`, through any number of vehicles.
    fn player_rides(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: Target,
        rider: u32,
    ) -> bool {
        let mut current = self.native_player_vehicle_id(lp, player);
        for _ in 0..=self.riding_link_limit(lp) {
            let Some(id) = current else {
                return false;
            };
            if id == rider {
                return true;
            }
            current = self.vehicle_of_any(lp, id);
        }
        true
    }

    /// The vehicle players' own `SetPassengers`: no tracker sends a client its
    /// own entity, so a guest carrying a mob is told here when its passengers
    /// change, as the piggyback pack sends `ClientboundSetPassengersPacket` to
    /// its wearer. Nothing is sent while no guest carries anything and none
    /// was told it did, which is every vanilla tick.
    pub(in crate::game) fn tell_vehicle_players(&self, riding: &mut Riding) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let guests = &host.hub.guests;
        if riding.told_self.is_empty()
            && guests
                .iter()
                .all(|g| riding.passengers(g.entity_id).is_empty())
        {
            return;
        }
        for g in guests {
            let now = riding.passengers(g.entity_id);
            let told = riding
                .told_self
                .get(&g.entity_id)
                .map_or(&[][..], Vec::as_slice);
            if now == told {
                continue;
            }
            g.send(&play::Clientbound::SetPassengers(play::SetPassengers {
                vehicle: g.entity_id,
                passengers: now.to_vec(),
            }));
            let now = now.to_vec();
            if now.is_empty() {
                riding.told_self.remove(&g.entity_id);
            } else {
                riding.told_self.insert(g.entity_id, now);
            }
        }
        riding
            .told_self
            .retain(|id, _| guests.iter().any(|g| g.entity_id == *id));
    }
}

impl crate::game::ServerGame<'_> {
    /// The server player whose entity id is `id`, in the level in place: the
    /// player in place or a guest here. None on a client, or for any other id.
    pub(in crate::game) fn player_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<Target> {
        let entity = self.server_mint_entity(lp, id)?;
        match self.native_entity_target(lp, entity)? {
            Target::Player => lp.common.pl.player.as_ref().map(|_| Target::Player),
            Target::Guest(conn) => self
                .command_guest(conn)
                .filter(|g| g.dimension == lp.common.lv.dim().id())
                .map(|_| Target::Guest(conn)),
            _ => None,
        }
    }

    /// What `id` rides, when `id` may be a player: the next link of a
    /// vehicle walk that can pass through a player carrying a mob.
    pub(in crate::game) fn vehicle_of_any(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<u32> {
        match self.player_vehicle(lp, id) {
            Some(player) => self.native_player_vehicle_id(lp, player),
            None => crate::game::server_side::boarding::non_player_vehicle_of(lp, self, id),
        }
    }

    fn native_player_vehicle_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: Target,
    ) -> Option<u32> {
        match player {
            Target::Player => self.server_acting_vehicle_id(lp),
            Target::Guest(conn) => {
                let guest = self.command_guest_read(lp, conn)?;
                self.server_player_vehicle_id(lp, guest.row.player)
            }
            _ => None,
        }
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
