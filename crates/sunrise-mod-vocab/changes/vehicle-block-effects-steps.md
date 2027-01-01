# Vehicle lava and block effects in steps

Experience orbs, falling blocks, boats and minecarts now meet filled lava cauldrons, and boats and minecarts meet lava, fire blocks, water and powder snow in one walk of each `applyEffectsFromBlocks` pass: the shared `sunrise_sim::block_contact::sweep_movements`, the walk players, mobs, items and projectiles take. They apply its effects step by step, as `InsideBlockEffectApplier.StepBasedCollector` does, and a minecart in lava fluid is lit and hurt once more at the end of its tick, as `AbstractMinecart.tick` does (#7528). Both walks include fire blocks: `BaseFireBlock` lights a boat or minecart (`fireIgnite`) and hurts it (`inFire`), and a pass that lit nothing settles a cart's non-positive fire at 0 (`Minecart::settle_fire`). The stable `mod_api` surface is unchanged. These native mixin targets change:

Removed. A `[[native.mixin]]` on one of them no longer resolves:
- `sunrise_gameplay::game::server_side::boats::crate::game::ServerGame::boat_lava_tick`. A boat's lava is part of each pass now: target `boat_lava_pass` (one step's lava: `LAVA_IGNITE`, then each `lavaHurt`) or `boat_fire_passes` (both passes).
- `sunrise_gameplay::game::server_side::minecarts_server::crate::game::ServerGame::cart_lava_tick`. The loop that hurt carts after every cart's tick is gone: target `cart_fire_pass` (one pass's lava, fire blocks, water and powder snow) or `cart_in_lava` (the cart's own lava check at the end of its tick).
- `sunrise_gameplay::game::server_side::boats::crate::game::ServerGame::water_reaches`. A boat's water comes from the pass's walk now (`vehicle_inside_steps`).

Changed signatures:
- `boat_fire_passes(&mut self, i: usize) -> bool` is now `boat_fire_passes(&mut self, i: usize, (recorded, straight): (Vec<sunrise_sim::entities::Movement>, sunrise_sim::entities::Movement)) -> Option<usize>`: the first pass sweeps `recorded`, the second the `straight` move, and it returns where the boat is in the list afterwards, or `None` when a pass broke it or a hook took it out of the list. Both come from the new `boat_pass_moves`, which for a boat a guest drives gives the moves its packets recorded.
- `boat_fire_tick(&mut self, i: usize) -> bool` is now `boat_fire_tick(&mut self, i: usize) -> Option<usize>`: where the boat is in the list after its `baseTick` burn (a hook in the hurt may have removed others), or `None` when the fire broke it or a hook took it out of the list. `tick_boats_now` ticks the boats there when it starts, each found again by its join.
- `cart_block_effects(&mut self, c: &mut Minecart)` is now `cart_block_effects(&mut self, c: &mut Minecart, old: Vec3)`, where `old` is the `oldPosition` a `NewMinecartBehavior` pass sweeps from.

New targets: `boat_pass_moves`, `boat_lava_pass`, `cart_fire_pass`, `cart_in_lava` (the end-of-tick lava check), `burn_sound` and `extinguish_sound_at` on `ServerGame`. A vehicle's burn and extinguish sounds now draw their pitch from the vehicle's own random, as vanilla's do. The boat this game's own player rides now meets lava too; the guard around the old `boat_lava_tick` call used to skip it.

`vehicle_contact_hurt` still runs for every block-contact hurt (`EntityWrite::Hurt`) a vehicle's tick meets: a boat's after its tick, a minecart's in the middle of it. A vehicle's lava hurt goes through the private `vehicle_block_hurt` instead, which adds the burn sound. To observe or cancel lava damage on a boat or minecart, use the `vehicle_damage` hook, or `entity_invulnerability_check` to refuse it.

Public Rust items of the gameplay crates that changed with it (not `mod_api`):
- New fields: `Boat::recorded_moves` (with `Boat::record_move`, which only a server records and a guest's vehicle packet calls too, and `Boat::remove_latest_move`, `removeLatestMovementRecording` for a move `vehicle.move` made and the server put back; a move a mod's `entity_move` cancels records nothing), `Minecart::recorded_moves`, and `OrbLavaEffects::silent`, a callback asked only after a lava hurt went through.
- New methods: `boat_for_tick` on the common game, a boat's tick copy that takes the move log along instead of cloning it.
- `ExperienceOrb::move_before_fall` takes `refuses_burn: bool` after `server`. `ExperienceOrb::apply_lava_contact_damage` takes `(&BlockRegistry, &FluidResources)` where it took `&FluidResources`.
- New in `sunrise_sim::entities`: `Movement`, `walk_inside_blocks`, `lava_contacts`, `lava_contacts_along`, `fluid_contacts_along`, `touches_fluid`, `LavaCell` (with `at` and `contacts`) and `ExperienceOrb::in_lava_for_base_tick`.
