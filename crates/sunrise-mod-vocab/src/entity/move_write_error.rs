//! Both-sided movement writes on [`EntityRef`] and their refusal reasons.

use crate::*;

/// Why an [`EntityRef`] movement write (`set_pos`, `move_by`, `set_delta_movement`, `push`,
/// `set_on_ground`, `reset_fall_distance`, `sync_velocity`) did not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub enum MoveWriteError {
    /// The handle names no live entity on this side (another world epoch, an entity gone,
    /// or a player who left).
    Stale,
    /// [`EntityRef::move_by`] was called with [`MoveCause::SelfMovement`] on a logical side
    /// not permitted to simulate that entity's movement (`!Entity.canSimulateMovement()`):
    /// on a client, a remote body it does not simulate (remote players, mobs and boats other
    /// than the local player and a vehicle it drives); on a server, a vehicle controlled by a
    /// player (`!isLocalInstanceAuthoritative()`). Other causes (`Player`, `Piston`, `ShulkerBox`,
    /// `Shulker`) simulate on both sides.
    NotSimulatedHere,
    /// A coordinate or velocity component was `NaN` or infinite, or adding a push delta
    /// produced a non-finite component. Nothing is written and no RNG value is drawn.
    NotFinite,
    /// The host cannot perform this write on this entity right now (no game backend, outside
    /// a live world, an entity outside the writable set such as a wall-mounted hanging entity
    /// or dragon part for `set_pos` / `move_by`, a `MoveCause::Carried` move, an unavailable
    /// player record, or a collision query the level cannot answer).
    Unavailable,
}

impl std::fmt::Display for MoveWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Stale => "the entity handle is stale or no longer present",
            Self::NotSimulatedHere => "this logical side cannot simulate movement for this entity",
            Self::NotFinite => "a movement coordinate or velocity component is not finite",
            Self::Unavailable => "the movement write is unavailable for this entity or host",
        })
    }
}

impl std::error::Error for MoveWriteError {}

impl crate::NoBackend for MoveWriteError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl EntityRef {
    /// Side: both.
    /// Places the entity at `pos` in place (`Entity.setPos`), without collision, teleport
    /// packets, dismounting, rotation changes or velocity changes.
    ///
    /// On a server player, this moves only the server copy in place and sends no packet.
    /// On the player's next movement packet (`ServerGamePacketListenerImpl.handlePlayerPositionChange`),
    /// a survival player fails the "moved wrongly" check and is teleported back to the server
    /// position (with a warning in the log), whereas a creative or spectator player skips that
    /// check so the client's position wins and this write is lost. Mods that need a player's
    /// client to follow reliably use [`EntityRef::teleport_to`].
    ///
    /// On a client, this is accepted for any tracked body (including remote bodies the client
    /// does not simulate); the next server update overwrites remote bodies.
    ///
    /// Refuses non-finite coordinates with [`MoveWriteError::NotFinite`], stale handles with
    /// [`MoveWriteError::Stale`], and unsupported kinds or hosts without a live level with
    /// [`MoveWriteError::Unavailable`].
    pub fn set_pos(
        self,
        host: &mut (impl HostSideMut + ?Sized),
        pos: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        match host.host_side_mut() {
            HostSide::Server(host) => backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_set_pos(self, pos),
            HostSide::Client(host) => client_backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_set_pos(self, pos),
        }
    }

    /// Side: both.
    /// Moves the entity by `delta` blocks as `Entity.move(cause, delta)` does: the block,
    /// entity and world-border collision scan stops it at obstacles, it steps up what its
    /// step height allows, and its ground and fall state follow the move (for a server player only
    /// the position changes, collision applied; ground, fall and velocity are untouched). Returns
    /// the actual displacement made (`delta` less what collisions removed).
    ///
    /// When `cause` is [`MoveCause::SelfMovement`], refuses with
    /// [`MoveWriteError::NotSimulatedHere`] if this logical side cannot simulate movement for
    /// the entity (`!Entity.canSimulateMovement()`): on a client, remote bodies it does not
    /// simulate (remote players, mobs and boats other than the local player and a vehicle it
    /// drives); on a server, a vehicle controlled by a player. Non-`SelfMovement` vanilla causes (`Player`,
    /// `Piston`, `ShulkerBox`, `Shulker`) simulate on both sides.
    ///
    /// On a server player, this moves only the server copy in place with collision and sends
    /// no packet (unlike [`EntityRef::teleport_to`], it is not a teleport). On the player's
    /// next movement packet, a survival player is corrected to the server position by the
    /// "moved wrongly" check (with a warning in the log), whereas a creative or spectator
    /// player's client position wins and this move is lost.
    ///
    /// On a server, fires the `entity_move` hook once with `cause`; a cancelled move returns
    /// `Ok([0.0; 3])`. Refuses non-finite deltas with [`MoveWriteError::NotFinite`], stale
    /// handles with [`MoveWriteError::Stale`], and unsupported entities or hosts with
    /// [`MoveWriteError::Unavailable`].
    pub fn move_by(
        self,
        host: &mut (impl HostSideMut + ?Sized),
        delta: [f64; 3],
        cause: MoveCause,
    ) -> Result<[f64; 3], MoveWriteError> {
        match host.host_side_mut() {
            HostSide::Server(host) => backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_move_by(self, delta, cause),
            HostSide::Client(host) => client_backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_move_by(self, delta, cause),
        }
    }

    /// Side: both.
    /// Replaces the entity's velocity in blocks per tick (`Entity.setDeltaMovement`).
    ///
    /// Sends nothing itself on either side. On a server player, this updates only the server's
    /// velocity without notifying tracking players or the player's own client; call
    /// [`EntityRef::sync_velocity`] afterwards when the player's client and trackers must
    /// receive the new velocity (`Entity.syncVelocity`). On a client, this is accepted for
    /// both simulated and remote bodies; the next server update overwrites remote bodies.
    ///
    /// Refuses non-finite components with [`MoveWriteError::NotFinite`] (writing nothing and
    /// drawing nothing from RNG), stale handles with [`MoveWriteError::Stale`], and
    /// unsimulated kinds or hosts without a live level with [`MoveWriteError::Unavailable`].
    pub fn set_delta_movement(
        self,
        host: &mut (impl HostSideMut + ?Sized),
        velocity: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        match host.host_side_mut() {
            HostSide::Server(host) => backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_set_delta_movement(self, velocity),
            HostSide::Client(host) => client_backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_set_delta_movement(self, velocity),
        }
    }

    /// Side: both.
    /// Adds `delta` to the entity's velocity (`Entity.push(double, double, double)`).
    ///
    /// On a server, marks the entity `needsSync` so tracking players receive
    /// `ClientboundSetEntityMotionPacket` (`ServerEntity.sendChanges`,
    /// `sendToTrackingPlayers`). For a server player, this sends the motion packet to
    /// players tracking that player and **not** to the pushed player's own client; call
    /// [`EntityRef::sync_velocity`] when the player's own client must also feel the push.
    /// On a client, this updates the local velocity copy for simulated or remote bodies
    /// without sending packets.
    ///
    /// Refuses non-finite inputs (or an addition that overflows to infinity) with
    /// [`MoveWriteError::NotFinite`], stale handles with [`MoveWriteError::Stale`], and
    /// unsimulated kinds or hosts without a live level with [`MoveWriteError::Unavailable`].
    pub fn push(
        self,
        host: &mut (impl HostSideMut + ?Sized),
        delta: [f64; 3],
    ) -> Result<(), MoveWriteError> {
        match host.host_side_mut() {
            HostSide::Server(host) => backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_push(self, delta),
            HostSide::Client(host) => client_backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_push(self, delta),
        }
    }

    /// Side: both.
    /// Sets the entity's ground flag (`Entity.setOnGround`) and updates its retained
    /// supporting block under its current footprint without moving it or changing velocity,
    /// fall distance or collision flags. Sends nothing on either side.
    ///
    /// Accepted on both sides for bodies that keep ground state (including remote bodies on
    /// a client). Refuses stale handles with [`MoveWriteError::Stale`] and bodies without
    /// ground state or hosts that cannot complete the support scan with
    /// [`MoveWriteError::Unavailable`].
    pub fn set_on_ground(
        self,
        host: &mut (impl HostSideMut + ?Sized),
        on_ground: bool,
    ) -> Result<(), MoveWriteError> {
        match host.host_side_mut() {
            HostSide::Server(host) => backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_set_on_ground(self, on_ground),
            HostSide::Client(host) => client_backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_set_on_ground(self, on_ground),
        }
    }

    /// Side: both.
    /// Clears the entity's accumulated fall distance (`Entity.resetFallDistance`), sending
    /// nothing on either side.
    ///
    /// Accepted on both sides (including remote bodies on a client and kinds that keep no
    /// fall distance, which have none to forget). Refuses stale handles with
    /// [`MoveWriteError::Stale`] and hosts without a live level with
    /// [`MoveWriteError::Unavailable`].
    pub fn reset_fall_distance(
        self,
        host: &mut (impl HostSideMut + ?Sized),
    ) -> Result<(), MoveWriteError> {
        match host.host_side_mut() {
            HostSide::Server(host) => backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_reset_fall_distance(self),
            HostSide::Client(host) => client_backend_mut_of(host)
                .ok_or(MoveWriteError::Unavailable)?
                .entity_reset_fall_distance(self),
        }
    }
}

#[cfg(test)]
#[test]
fn movement_writes_dispatch_to_active_side_and_report_unavailable_without_backend() {
    struct Stub {
        pos: [f64; 3],
        vel: [f64; 3],
        on_ground: bool,
        fall_resets: u32,
    }
    impl Host for Stub {}
    crate::impl_host_areas!(Stub);
    impl ServerHost for Stub {}
    crate::impl_server_host_areas!(Stub);
    impl ClientHost for Stub {
        fn client_backend_mut(&mut self) -> Option<ClientBackendMutRef<'_>> {
            Some(ClientBackendMutRef::of(self))
        }
    }
    crate::impl_client_host_areas!(Stub);
    impl ClientBackendMut for Stub {}
    crate::impl_client_backend_mut_areas!(Stub, except(entity_position, entity_physics));
    impl prelude::EntityPositionClientBackendMut for Stub {
        fn entity_set_pos(
            &mut self,
            _entity: EntityRef,
            pos: [f64; 3],
        ) -> Result<(), MoveWriteError> {
            self.pos = pos;
            Ok(())
        }
        fn entity_set_on_ground(
            &mut self,
            _entity: EntityRef,
            on_ground: bool,
        ) -> Result<(), MoveWriteError> {
            self.on_ground = on_ground;
            Ok(())
        }
        fn entity_move_by(
            &mut self,
            _entity: EntityRef,
            delta: [f64; 3],
            cause: MoveCause,
        ) -> Result<[f64; 3], MoveWriteError> {
            if cause == MoveCause::SelfMovement {
                return Err(MoveWriteError::NotSimulatedHere);
            }
            Ok(delta)
        }
        fn entity_interpolate_to(
            &mut self,
            _entity: EntityRef,
            _position: [f64; 3],
            _rotation: Option<[f32; 2]>,
        ) -> bool {
            false
        }
    }
    impl prelude::EntityPhysicsClientBackendMut for Stub {
        fn entity_reset_fall_distance(&mut self, _entity: EntityRef) -> Result<(), MoveWriteError> {
            self.fall_resets += 1;
            Ok(())
        }
        fn entity_set_delta_movement(
            &mut self,
            _entity: EntityRef,
            velocity: [f64; 3],
        ) -> Result<(), MoveWriteError> {
            self.vel = velocity;
            Ok(())
        }
        fn entity_push(
            &mut self,
            _entity: EntityRef,
            delta: [f64; 3],
        ) -> Result<(), MoveWriteError> {
            for (v, d) in self.vel.iter_mut().zip(delta) {
                *v += d;
            }
            Ok(())
        }
    }

    let entity = EntityRef::new(
        WorldEpoch::new(1),
        crate::EntityId::new(7).unwrap(),
        crate::Incarnation::ENTITY,
    );
    let stub = &mut Stub {
        pos: [0.0; 3],
        vel: [0.0; 3],
        on_ground: false,
        fall_resets: 0,
    };

    assert_eq!(
        entity.set_pos(stub, [1.0, 2.0, 3.0]),
        Err(MoveWriteError::Unavailable)
    );
    assert_eq!(
        entity.move_by(
            stub as &mut dyn ServerHost,
            [1.0, 0.0, 0.0],
            MoveCause::SelfMovement
        ),
        Err(MoveWriteError::Unavailable)
    );
    assert_eq!(
        entity.sync_velocity(stub as &mut dyn ServerHost),
        Err(MoveWriteError::Unavailable)
    );

    let client: &mut dyn ClientHost = stub;
    assert_eq!(entity.set_pos(client, [4.0, 5.0, 6.0]), Ok(()));
    assert_eq!(entity.set_delta_movement(client, [1.0, 0.0, 0.0]), Ok(()));
    assert_eq!(entity.push(client, [0.5, 0.25, 0.0]), Ok(()));
    assert_eq!(entity.set_on_ground(client, true), Ok(()));
    assert_eq!(entity.reset_fall_distance(client), Ok(()));
    assert_eq!(
        entity.move_by(client, [0.2, 0.0, 0.0], MoveCause::SelfMovement),
        Err(MoveWriteError::NotSimulatedHere)
    );
    let mut side = HostSide::Client(client);
    assert_eq!(
        entity.move_by(&mut side, [0.2, 0.0, 0.0], MoveCause::Piston),
        Ok([0.2, 0.0, 0.0])
    );

    assert_eq!(stub.pos, [4.0, 5.0, 6.0]);
    assert_eq!(stub.vel, [1.5, 0.25, 0.0]);
    assert!(stub.on_ground);
    assert_eq!(stub.fall_resets, 1);
}
