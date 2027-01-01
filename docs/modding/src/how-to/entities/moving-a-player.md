<!-- chapter: Moving a player -->
<!-- separator: 1 -->

# Moving a player

Entity movement writes live on `EntityRef` and accept either logical side (`&mut dyn ServerHost`,
`&mut dyn ClientHost`, or `&mut HostSide<'_>` via `HostSideMut`), returning `Result<_, MoveWriteError>`:

- `entity.set_pos(host, pos)` (`Entity.setPos`): places the entity at `pos` in place, without collision,
  teleport packets, dismounting, rotation changes or velocity changes.
- `entity.move_by(host, delta, cause)` (`Entity.move(cause, delta)`): runs collision against blocks,
  entities, moving colliders, collision exclusions and the world border, steps up where allowed, updates
  ground and fall state (for a server player only the position changes; ground, fall and velocity are
  untouched), and returns the displacement actually made. On the server, `entity_move` fires
  once with `cause` (a cancelled move returns `Ok([0.0; 3])`).
- `entity.set_delta_movement(host, velocity)` (`Entity.setDeltaMovement`): replaces the entity's velocity
  in blocks per tick, sending nothing.
- `entity.push(host, delta)` (`Entity.push`): adds `delta` to the entity's velocity.
- `entity.set_on_ground(host, on_ground)` (`Entity.setOnGround`): sets the ground flag and updates the
  retained supporting block under the current footprint without moving the entity or changing velocity or
  fall distance.
- `entity.reset_fall_distance(host)` (`Entity.resetFallDistance`): clears accumulated fall distance.

The only numeric bound is finiteness (`MoveWriteError::NotFinite`; nothing is written and no RNG value is
drawn). When `cause` is `MoveCause::SelfMovement`, `move_by` refuses with
`MoveWriteError::NotSimulatedHere` on a logical side that cannot simulate movement for that entity
(`!Entity.canSimulateMovement()`): on a client, remote bodies it does not simulate (remote players, mobs
and boats other than the local player and a vehicle it drives); on a server, a vehicle controlled by a
player. Other vanilla causes
(`Player`, `Piston`, `ShulkerBox`, `Shulker`) simulate on both sides. `set_pos`, `set_delta_movement`,
`push`, `set_on_ground` and `reset_fall_distance` are accepted on both sides without simulation-authority
refusal; on a client, the next server update overwrites remote bodies.

## Server players: in-place writes, `teleport_to`, and `sync_velocity`

Server movement writes follow vanilla 26.3:

- `set_pos` and `move_by` move only the server's copy in place and send **no packet**. On the player's
  next movement packet (`ServerGamePacketListenerImpl.handlePlayerPositionChange`), a survival player
  fails the "moved wrongly" check and is teleported back to the server position (with a warning in the
  log); in creative or spectator mode that check is skipped, so the client's position wins and the write
  is lost. Use `entity.teleport_to(host, pos, rotation)` when the player's client must follow reliably.
- `set_delta_movement` updates only the server's velocity and sends nothing.
- `push` adds to the server's velocity and sets `needsSync`, so tracking players receive
  `ClientboundSetEntityMotionPacket` (`ServerEntity.sendChanges`); **the pushed player's own client is
  not told**.
- `entity.sync_velocity(server_host)` (server-only, vanilla `Entity.syncVelocity` / `hurtMarked`) marks
  the entity so the next tracking tick sends `ClientboundSetEntityMotionPacket` to every tracking player
  **and** to the player's own client. Call it after `set_delta_movement` or `push` when a player's client
  must feel the velocity change.
- `set_on_ground` and `reset_fall_distance` update the server's fields and send nothing.

`entity.fall_distance(host)` reads the server's accumulated fall distance in blocks, or `None` for a stale
or unavailable body.

## Checking what blocks a move

On either side, `entity.piston_push_reaction(host)` reads vanilla's piston reaction, including
`PushReaction::IgnoreEntity` for marker armor stands. `entity.is_hanging(host)` reads the class:
paintings and frames qualify; leash knots do not. Both take `&dyn Host` and return `Ok(None)` for
a stale handle or `Err(LevelReadError::Unavailable)` if the host does not support that read.
A general type can supply a reaction to `declare_general_entity`; pass `None` to use
`PushReaction::PushPull`.

## The client half

The client moves its own player and driven vehicles. Write a prediction (a conveyor moving a player, boots
that hover) from `player_tick_pre` on `HostSide::Client`, when `host.local_player() == Some(event.player)`,
calling `move_by(host, delta, MoveCause::SelfMovement)`, `set_pos`,
`set_delta_movement`, `push`, `set_on_ground`, or `reset_fall_distance` on `event.player.body(host)?.entity()`. None of these sends a packet; the
normal position report carries the movement and ground flag, and the server checks the report as usual.

On either side, `player.supporting_block(host)` returns the player's recorded support block,
which may be beside the column under their feet. `player.on_block(host)` reads vanilla's
`getOnPos()`: the support when present, otherwise the block at the feet with vanilla's small
downward offset. The client reads its own player's last move; other players return `Ok(None)`
there.

At `player_tick_pre` the player's input fields still hold the previous tick's applied values. To read or edit this
tick's input, use `movement_input_update`, which lends the sampled input before auto-jump and sprint decisions:

```rust,ignore
fn movement_input_update(
    &self,
    _host: &dyn mod_api::ClientHost,
    event: &mut mod_api::MovementInputUpdateEvent<'_>,
) {
    event.input.move_vector[1] *= 1.3; // Scale forward movement without changing the keys.
}
```

The vector is `[left, forward]`. `event.input.key_presses` holds `forward`, `backward`, `left`, `right`, `jump`,
`sneak` and `sprint` separately. Editing a direction key does not recalculate the vector; scaling the vector does
not change those keys. The server receives the final flags, including a jump press added by auto-jump, not the
vector. Sprint is a key press, not a sprint-state switch: vanilla eligibility, latched sprint and double-tap still
apply. A listener that only reads the input does not change sprinting.
