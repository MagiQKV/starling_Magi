//! The End: End portal frames filled with eyes of ender, End portal and End
//! gateway travel, the obsidian arrival platform, the exit portal and the End
//! sky. The dragon fight itself lives in game/mobs/dragon.rs: the podium is
//! inactive until the dragon dies.
use super::Dim;
use mod_api::EntityId;
use sunrise_core::{
    geometry::Vec3,
    position::BlockPos,
    random::{LegacyRandom, RandomSource},
};
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::end_state::{END_SPAWN, EyeOfEnder, GatewayArrival, GatewayJob};
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
#[cfg(test)]
use sunrise_sim::projectiles::Projectile;
use sunrise_sim::store::{
    base::RemovalReason, classes_generated::EyeOfEnderC, entity_store::SyncBits, family::Family,
    key::EntityKey, occupant::ServerOccupant,
};
use sunrise_sim::{mobs::Who, projectiles::ProjectileKind, world_spawn::PlayerSpawnFinder};

/// The live key and family of entity `id` in the level in place.
fn live_entity(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<(EntityKey, Option<Family>)> {
    let store = &lp.common.lv.store;
    let ServerOccupant::Entity(key) = store.by_id(EntityId::new(id)?)? else {
        return None;
    };
    let base = store.base(key).filter(|base| !base.is_removed())?;
    Some((key, store_family(base.kind)))
}

/// `TicketType.PORTAL`'s timeout, in ticks.
pub(in crate::game) const PORTAL_TICKET: u32 = 300;

/// EnderDragonFight gateway ring radius and height.
pub(in crate::game) const GATEWAY_RADIUS: f64 = 96.0;
pub(in crate::game) const GATEWAY_Y: i32 = 75;

/// The end of `getPortalPosition`: the exit itself when the teleport is exact,
/// else the spot [`Game::resolve_gateway`] finds around it (`findExitPosition`).
pub(in crate::game::server_side) fn exit_target(
    exit: [i32; 3],
    exact: bool,
    find: impl FnOnce([i32; 3]) -> [i32; 3],
) -> [i32; 3] {
    if exact { exit } else { find(exit) }
}

pub(in crate::game::server_side) fn fallback_spawn(
    own: Option<Vec3>,
    world: Option<[i32; 3]>,
) -> Vec3 {
    let s = own.unwrap_or_else(|| {
        let [x, y, z] = world.unwrap_or([0, 64, 0]);
        Vec3::new(f64::from(x), f64::from(y), f64::from(z))
    });
    Vec3::new(s.x.floor() + 0.5, s.y, s.z.floor() + 0.5)
}

impl crate::game::ServerGame<'_> {
    /// `EyeOfEnder.tick` for the eye `key` in its turn of the entity walk: a thrown eye steers to its target, a summoned or loaded one flies on by its motion; on tick 81 it drops its item or shatters.
    pub(in crate::game) fn tick_eye(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        self.burn_down_inert(lp, key);
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return;
        };
        let (at, delta) = (base.position(), base.velocity);
        let Some(eye) = lp.common.lv.bodies.eyes.get_mut(key) else {
            return;
        };
        let to = Vec3::new(at.x + delta.x, at.y + delta.y, at.z + delta.z);
        let steered = eye.target.map(|target| {
            EyeOfEnder::update_delta(
                glam::DVec3::new(delta.x, delta.y, delta.z),
                glam::DVec3::new(to.x, to.y, to.z),
                target,
            )
        });
        eye.life += 1;
        let life = eye.life;
        let occupant = ServerOccupant::Entity(key);
        {
            let mut edit = self.edit_server(lp);
            if let Some(v) = steered
                && let Some((mut actor, _)) = edit.turn_view(key)
            {
                actor.set_velocity(Vec3::new(v.x, v.y, v.z));
            }
            let _ = edit.set_position(occupant, to);
        }
        if life <= 80 {
            return;
        }
        let at = [to.x, to.y, to.z];
        self.server_play_sound("minecraft:entity.ender_eye.death", at, 1.0, 1.0);
        let Some(eye) = self.discard_eye(lp, key) else {
            return;
        };
        if eye.survive {
            // new ItemEntity(level, x, y, z, getItem()): its own random's spread, 0.2 up.
            self.spawn_item_own(lp, (*eye.item).clone(), at, 0);
        } else {
            self.server_level_event_at(lp, 2003, at.map(|v| v.floor() as i32), 0);
        }
    }

    /// Discards the eye `key` out of the store and the eyes column, notifying mods and returning its body for the drop.
    fn discard_eye(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<EyeOfEnder> {
        let id = lp
            .common
            .lv
            .store
            .base(key)
            .filter(|b| !b.is_removed())?
            .id
            .get();
        self.edit_server(lp).remove(key, RemovalReason::Discarded);
        let eye = lp.common.lv.bodies.eyes.remove(key)?;
        crate::game::record_departure!(
            lp.common.lv.dim(),
            id,
            "minecraft:eye_of_ender",
            Some("discarded")
        );
        self.native_entity_left(lp, id);
        Some(eye)
    }

    /// Writes the eye `key`'s `DATA_ITEM_STACK` slot from its item (`EyeOfEnder.setItem`).
    pub(in crate::game) fn sync_eye_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(eye) = lp.common.lv.bodies.eyes.get(key) else {
            return;
        };
        let assign = self.display_item_assign(&Some((*eye.item).clone()));
        self.edit_server_with_bodies(lp, |edit, _| {
            if let Some(mut synced) = edit.synced(ServerOccupant::Entity(key))
                && let Some(mut view) = synced.view::<EyeOfEnderC>()
            {
                let _ = view.assign(EyeOfEnderC::DATA_ITEM_STACK, assign);
            }
        });
    }
}

impl crate::game::ServerGame<'_> {
    /// EnderEyeItem.useOn: fill an empty End portal frame, then light the
    /// portal when the ring of twelve filled frames is complete.
    pub fn use_ender_eye(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        use_on_block: bool,
    ) -> Result<bool> {
        if &*stack.item != "minecraft:ender_eye" {
            return Ok(false);
        }
        let registry = self.common.pack.assets.registry;
        let target = self.pick(lp).and_then(|hit| {
            let state =
                registry.state(lp.common.lv.world.block(hit.pos[0], hit.pos[1], hit.pos[2]))?;
            (state.name == "minecraft:end_portal_frame").then(|| (hit, state.clone()))
        });
        let Some((hit, state)) = target else {
            // EnderEyeItem.useOn passes off a frame: a guest's UseItem throws it.
            if matches!(self.server.guest_use, Some(super::GuestUse::OnBlock { .. })) {
                return Ok(false);
            }
            // EnderEyeItem.use: startUsingItem (getUseDuration 0, so the use
            // lasts until the button lets go), then the eye is thrown towards
            // the nearest stronghold if there is one (CONSUME without).
            self.start_using_item(lp);
            self.throw_ender_eye(lp, stack);
            return Ok(true);
        };
        if !use_on_block {
            // EnderEyeItem.use passes on a frame; only useOn can insert an eye.
            return Ok(false);
        }
        if state.properties.get("eye").map(String::as_str) == Some("true") {
            // Both useOn and use pass on a filled frame.
            return Ok(true);
        }
        let mut filled = state;
        filled.properties.insert("eye".into(), "true".into());
        let id = registry.resolve(&filled)?;
        self.level_set(lp, hit.pos, id)?;
        // Block.pushEntitiesUp: the eye raises the frame's top from 13/16 to a full block.
        if let Some(p) = lp.common.pl.player.as_mut() {
            let top = f64::from(hit.pos[1]) + 1.0;
            let w = f64::from(p.dimensions.width) / 2.0;
            let over = |c: f64, b: i32| c + w > f64::from(b) && c - w < f64::from(b) + 1.0;
            if over(p.position.x, hit.pos[0])
                && over(p.position.z, hit.pos[2])
                && p.position.y >= top - 0.25
                && p.position.y < top
            {
                p.position.y = top;
            }
        }
        self.award_stat(lp, "used", "minecraft:ender_eye", 1);
        self.consume_held(lp);
        self.swing_arm(lp);
        // EnderEyeItem.useOn emits this event for all nearby players.
        self.server_level_event_at(lp, 1503, hit.pos, 0);
        if let Some(c) = self.portal_ring_center(lp, hit.pos) {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let p = [c[0] + dx, c[1], c[2] + dz];
                    let at = BlockPos::new(p[0], p[1], p[2]);
                    self.with_level(lp, |b, level, ticks| {
                        b.destroy_block(level, ticks, at, true);
                    });
                    self.set_state_named(lp, p, "minecraft:end_portal", &[])?;
                }
            }
            self.server_process_level_events(lp)?;
            // EnderEyeItem.useOn: global level event 1038 (END_PORTAL_SPAWN),
            // heard by every player (vanilla places it at the frame's corner
            // + (1, 0, 1); only its direction matters).
            self.global_level_event(lp, 1038, c, 0);
        }
        Ok(true)
    }

    /// EndPortalFrameBlock.getOrCreatePortalShape matched around `frame`: a 5×5
    /// ring (corners free) of filled frames, all facing the centre or all
    /// facing away from it. Returns the centre of the 3×3 opening.
    pub(in crate::game::server_side) fn portal_ring_center(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        frame: [i32; 3],
    ) -> Option<[i32; 3]> {
        let registry = self.common.pack.assets.registry;
        // (offset from the centre, facing when the frames face the centre)
        let mut ring = Vec::with_capacity(12);
        for i in -1..=1 {
            ring.push(([i, -2], "south"));
            ring.push(([i, 2], "north"));
            ring.push(([-2, i], "east"));
            ring.push(([2, i], "west"));
        }
        let opposite = |f: &str| match f {
            "south" => "north",
            "north" => "south",
            "east" => "west",
            _ => "east",
        };
        for &([ox, oz], _) in &ring {
            let c = [frame[0] - ox, frame[1], frame[2] - oz];
            for inward in [true, false] {
                let ok = ring.iter().all(|&([dx, dz], facing)| {
                    let id = lp.common.lv.world.block(c[0] + dx, c[1], c[2] + dz);
                    let Some(s) = registry.state(id) else {
                        return false;
                    };
                    let want = if inward { facing } else { opposite(facing) };
                    s.name == "minecraft:end_portal_frame"
                        && s.properties.get("eye").map(String::as_str) == Some("true")
                        && s.properties.get("facing").map(String::as_str) == Some(want)
                });
                if ok {
                    return Some(c);
                }
            }
        }
        None
    }

    /// End portals, End gateways and the exit portal, once per tick.
    pub(in crate::game::server_side) fn tick_end(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        self.common.end.gateway_cooldown = self.common.end.gateway_cooldown.saturating_sub(1);
        // The spikes' crystals join before they light a fire, so a mod that cancels one keeps its fire out.
        self.native_joins_flush(lp, false, 0);
        self.clear_crystal_fire(lp);
        if self.dimension_type(lp).has_ender_dragon_fight {
            self.ensure_exit_portal(lp)?;
        }
        Ok(())
    }

    /// Whether a `width` by `height` box at `position` is inside an End
    /// portal (its entity-inside shape), and the End gateway it touches.
    pub(in crate::game::server_side) fn inside_end_portals(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        position: Vec3,
        width: f64,
        height: f64,
    ) -> (bool, Option<[i32; 3]>) {
        let w = width / 2.0;
        let lo = [position.x - w, position.y, position.z - w];
        let hi = [position.x + w, position.y + height, position.z + w];
        let mut portal = false;
        let mut gateway = None;
        for x in lo[0].floor() as i32..=hi[0].floor() as i32 {
            for y in lo[1].floor() as i32..=hi[1].floor() as i32 {
                for z in lo[2].floor() as i32..=hi[2].floor() as i32 {
                    let name = self.block_name(lp, [x, y, z]);
                    // EndPortalBlock entity-inside shape: y 6/16..12/16.
                    if &*name == "minecraft:end_portal"
                        && lo[1] < f64::from(y) + 0.75
                        && hi[1] > f64::from(y) + 0.375
                    {
                        portal = true;
                    } else if &*name == "minecraft:end_gateway" && lp.common.lv.dim() == Dim::End {
                        gateway = Some([x, y, z]);
                    }
                }
            }
        }
        (portal, gateway)
    }

    /// EndPortalBlock.getPortalDestination for the pending enter_dimension: into
    /// the End when `entering`, else out of it to `target`, the respawn point's
    /// level or the world spawn's (which may be the End itself).
    pub(in crate::game::server_side) fn end_destination(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entering: bool,
        target: Dim,
    ) -> Option<Vec3> {
        if !self.server.end_portal_travel {
            return None;
        }
        if entering {
            // Vec3.atBottomCenterOf(END_SPAWN_POINT), one block lower for players.
            return Some(Vec3::new(
                f64::from(END_SPAWN[0]) + 0.5,
                f64::from(END_SPAWN[1] - 1),
                f64::from(END_SPAWN[2]) + 0.5,
            ));
        }
        // Leaving the End: the respawn position, a bed's found once it has
        // loaded (findRespawnPositionAndUseSpawnBlock, not using it up).
        if let Some(c) = lp.pl.respawn.live().filter(|c| c.dim == target) {
            return Some(Vec3::new(
                f64::from(c.pos[0]) + 0.5,
                f64::from(c.pos[1]),
                f64::from(c.pos[2]) + 0.5,
            ));
        }
        Some(fallback_spawn(
            lp.pl.respawn.legacy,
            self.common.level.world_spawn,
        ))
    }

    /// Where an End portal's traveller lands once `target` has loaded, and
    /// the yaw and pitch it faces there (None keeps its own): entering, the
    /// platform below the End's spawn point, facing west; leaving, the bed or
    /// anchor facing it, else the world spawn's column in its level, facing
    /// the world spawn's angle (`TeleportTransition.createDefault`).
    /// None while a candidate of the world spawn's search loads (`finder`
    /// keeps it, see `search_spawn`).
    pub(in crate::game::server_side) fn end_arrival(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entering: bool,
        target: Vec3,
        finder: &mut Option<PlayerSpawnFinder>,
    ) -> Result<Option<(Vec3, [Option<f32>; 2])>> {
        if entering {
            // EndPlatformFeature.createEndPlatform below the spawn point.
            let origin = [END_SPAWN[0], END_SPAWN[1] - 1, END_SPAWN[2]];
            for dz in -2..=2 {
                for dx in -2..=2 {
                    for dy in -1..3 {
                        let p = [origin[0] + dx, origin[1] + dy, origin[2] + dz];
                        let name = if dy == -1 {
                            "minecraft:obsidian"
                        } else {
                            "minecraft:air"
                        };
                        if &*self.block_name(lp, p) != name {
                            // Portal arrivals rebuild the platform with drops enabled.
                            self.with_level(lp, |b, level, ticks| {
                                b.destroy_block(
                                    level,
                                    ticks,
                                    BlockPos::new(p[0], p[1], p[2]),
                                    true,
                                );
                            });
                            self.set_state_named(lp, p, name, &[])?;
                        }
                    }
                }
            }
            self.native_portal_create(lp, "minecraft:the_end", origin);
            // Direction.WEST.toYRot(); the pitch is relative (Relative.X_ROT).
            return Ok(Some((target, [Some(90.0), None])));
        }
        // ServerPlayer.findRespawnPositionAndUseSpawnBlock: where the bed or
        // anchor puts the player, facing it; else onto the spawn column.
        let mut target = target;
        if let Some(c) = lp.pl.respawn.live().filter(|c| c.dim == lp.common.lv.dim()) {
            if let Some((at, yaw, pitch)) = self.find_respawn_and_use(lp, c, false)? {
                return Ok(Some((at, [Some(yaw), Some(pitch)])));
            }
            target = fallback_spawn(lp.pl.respawn.legacy, self.common.level.world_spawn);
        }
        // TeleportTransition.createDefault: the world spawn's yaw and pitch; a legacy point (`respawn.legacy`) keeps the way it faced.
        let [yaw, pitch] = self.common.level.world_spawn_angle;
        let facing = if lp.pl.respawn.legacy.is_some() {
            [None, None]
        } else {
            [Some(yaw), Some(pitch)]
        };
        Ok(match self.end_exit_landing(lp, target, finder) {
            Ok(at) => Some((at, facing)),
            Err(chunk) => {
                self.server.spawn_wait.push(chunk);
                None
            }
        })
    }

    /// `TeleportTransition.findAdjustedSharedSpawnPos` on the shared spawn column;
    /// elsewhere, use the personal column's surface or its saved height if it has none.
    /// Returns the next chunk to load if the shared spawn search is still pending.
    pub(in crate::game::server_side) fn end_exit_landing(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: Vec3,
        finder: &mut Option<PlayerSpawnFinder>,
    ) -> std::result::Result<Vec3, (i32, i32)> {
        let (x, z) = (target.x.floor() as i32, target.z.floor() as i32);
        if let Some(world) = self
            .common
            .level
            .world_spawn
            .filter(|w| w[0] == x && w[2] == z)
        {
            return self.search_spawn(lp, world, finder);
        }
        let y = self
            .common
            .land_column(&lp.common, x, z)
            .map_or(target.y, f64::from);
        Ok(Vec3::new(target.x, y, target.z))
    }

    /// EnderDragonFight without a dragon: once the centre of the main island
    /// is loaded, place the active exit portal (EndPodiumFeature) and the
    /// first gateway (spawnNewGateway) if the portal is not there yet. Like
    /// scanState and spawnExitPortal, only while the fight has no exit portal
    /// location: a podium that is later broken stays broken.
    pub(in crate::game::server_side) fn ensure_exit_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        if !(-1..=0).all(|cz| (-1..=0).all(|cx| lp.lv.streaming.is_lit(cx, cz)))
            || !self.fight_ready(lp)
        {
            return Ok(());
        }
        let won = lp.lv.fight.previously_killed;
        let gateway = self.first_gateway();
        if self.exit_portal(lp).is_none() {
            // findExitPortal remembers the location of a podium that is already there.
            if let Some(level) = self.podium_level(lp) {
                self.set_exit_portal(lp, [0, level, 0]);
            }
        }
        if self.exit_portal(lp).is_some() {
            // The gateway may have been out of range when it was placed.
            if won
                && lp.common.lv.world.loaded(gateway[0], gateway[2])
                && &*self.block_name(lp, gateway) != "minecraft:end_gateway"
                && &*self.block_name(lp, [gateway[0], gateway[1] + 2, gateway[2]])
                    != "minecraft:bedrock"
            {
                self.place_gateway(lp, gateway)?;
            }
            return Ok(());
        }
        // getHeightmapPos(MOTION_BLOCKING_NO_LEAVES, podium location).below()
        let leaves = self.common.res.items().block_tags.get("minecraft:leaves");
        let mut y = (0..256)
            .rev()
            .find(|&y| {
                let f = self
                    .common
                    .res
                    .facts()
                    .get(lp.common.lv.world.block(0, y, 0));
                (f.full_collision || f.fluid != sunrise_items::blocks::Fluid::None)
                    && !leaves.is_some_and(|tag| tag.contains(&*f.name))
            })
            .unwrap_or(0);
        while &*self.block_name(lp, [0, y, 0]) == "minecraft:bedrock" && y > 63 {
            y -= 1;
        }
        let origin = [0, y.max(1), 0];
        self.set_exit_portal(lp, origin);
        self.place_podium(lp, origin, won)?;
        if won && lp.common.lv.world.loaded(gateway[0], gateway[2]) {
            self.place_gateway(lp, gateway)?;
        }
        Ok(())
    }
    /// The portal level of the podium around the centre column, read from the
    /// bedrock that EndPodiumFeature places (rim at the portal level, disc
    /// below it, the torch column) so a broken column does not hide it.
    pub(in crate::game::server_side) fn podium_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<i32> {
        let mut offsets: Vec<[i32; 3]> = (0..4).map(|dy| [0, dy, 0]).collect();
        for z in -4..=4i32 {
            for x in -4..=4i32 {
                let flat = f64::from(x * x + z * z);
                if (6.25..12.25).contains(&flat) {
                    offsets.push([x, 0, z]);
                } else if flat + 1.0 < 6.25 {
                    offsets.push([x, -1, z]);
                }
            }
        }
        (1..253)
            .map(|y| {
                let score = offsets
                    .iter()
                    .filter(|o| {
                        &*self.block_name(lp, [o[0], y + o[1], o[2]]) == "minecraft:bedrock"
                    })
                    .count();
                (score, y)
            })
            .filter(|&(score, _)| score >= 3)
            .max()
            .map(|(_, y)| y)
    }
    /// `spawnExitPortal(true)` after the dragon dies.
    pub(in crate::game::server_side) fn activate_exit_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        let origin = match self.exit_portal(lp) {
            Some(o) => o,
            None => {
                // The rim's level, found without assuming the centre column is intact.
                [0, self.podium_level(lp).unwrap_or(61), 0]
            }
        };
        self.place_podium(lp, origin, true)
    }
    pub(in crate::game::server_side) fn place_gateway_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Result<()> {
        self.place_gateway(lp, pos)
    }

    /// The first gateway of the shuffled ring (EnderDragonFight constructor
    /// and spawnNewGateway).
    pub(in crate::game::server_side) fn first_gateway(&self) -> [i32; 3] {
        let mut gateways: Vec<i32> = (0..20).collect();
        let mut random = LegacyRandom::new(self.common.level.seed);
        for i in (2..=gateways.len()).rev() {
            let j = random.next_int_bound(i as i32).unwrap_or(0) as usize;
            gateways.swap(i - 1, j);
        }
        let index = f64::from(gateways[gateways.len() - 1]);
        let angle = 2.0 * (-std::f64::consts::PI + std::f64::consts::PI / 20.0 * index);
        [
            (GATEWAY_RADIUS * sunrise_core::jmath::cos(angle)).floor() as i32,
            GATEWAY_Y,
            (GATEWAY_RADIUS * sunrise_core::jmath::sin(angle)).floor() as i32,
        ]
    }

    /// EndPodiumFeature(active).place at `origin` (the portal level).
    pub(in crate::game::server_side) fn place_podium(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        origin: [i32; 3],
        active: bool,
    ) -> Result<()> {
        for y in origin[1] - 1..=origin[1] + 32 {
            for z in origin[2] - 4..=origin[2] + 4 {
                for x in origin[0] - 4..=origin[0] + 4 {
                    let d =
                        (x - origin[0]).pow(2) + (y - origin[1]).pow(2) + (z - origin[2]).pow(2);
                    let d = f64::from(d);
                    let inside_rim = d < 2.5 * 2.5;
                    if !(inside_rim || d < 3.5 * 3.5) {
                        continue;
                    }
                    let name = if y < origin[1] {
                        if inside_rim {
                            "minecraft:bedrock"
                        } else {
                            "minecraft:end_stone"
                        }
                    } else if y > origin[1] {
                        "minecraft:air"
                    } else if !inside_rim {
                        "minecraft:bedrock"
                    } else if active {
                        "minecraft:end_portal"
                    } else {
                        "minecraft:air"
                    };
                    self.set_state_named(lp, [x, y, z], name, &[])?;
                }
            }
        }
        for dy in 0..4 {
            self.set_state_named(
                lp,
                [origin[0], origin[1] + dy, origin[2]],
                "minecraft:bedrock",
                &[],
            )?;
        }
        let registry = self.common.pack.assets.registry;
        for (facing, d) in [
            ("north", [0, -1]),
            ("south", [0, 1]),
            ("west", [-1, 0]),
            ("east", [1, 0]),
        ] {
            let Some(default) = registry.default_state("minecraft:wall_torch") else {
                continue;
            };
            let mut state = registry.state(default).cloned().ok_or("wall torch")?;
            state.properties.insert("facing".into(), facing.into());
            let id = registry.resolve(&state)?;
            self.level_set(lp, [origin[0] + d[0], origin[1] + 2, origin[2] + d[1]], id)?;
        }
        Ok(())
    }

    /// EndGatewayFeature.place: the gateway block in a bedrock cross.
    pub(in crate::game::server_side) fn place_gateway(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        origin: [i32; 3],
    ) -> Result<()> {
        for y in -2i32..=2 {
            for z in -1..=1 {
                for x in -1..=1 {
                    let (same_x, same_y, same_z) = (x == 0, y == 0, z == 0);
                    let end = y.abs() == 2;
                    let name = if same_x && same_y && same_z {
                        "minecraft:end_gateway"
                    } else if same_y {
                        "minecraft:air"
                    } else if end && same_x && same_z || (same_x || same_z) && !end {
                        "minecraft:bedrock"
                    } else {
                        "minecraft:air"
                    };
                    self.set_state_named(
                        lp,
                        [origin[0] + x, origin[1] + y, origin[2] + z],
                        name,
                        &[],
                    )?;
                }
            }
        }
        lp.common
            .lv
            .world
            .block_entities
            .get_or_insert_with((origin[0], origin[1], origin[2]), || {
                BlockEntity::EndGateway(Default::default())
            });
        Ok(())
    }

    /// `TheEndGatewayBlockEntity.setExitPosition`: the block entity alone owns the exit.
    pub(in crate::game::server_side) fn set_gateway_exit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gateway: [i32; 3],
        exit: [i32; 3],
        exact: bool,
    ) -> Result<()> {
        let chunk = (gateway[0] >> 4, gateway[2] >> 4);
        if !lp.common.lv.world.chunks.contains_key(&chunk) {
            return Err("gateway source chunk is not loaded".into());
        }
        // A gateway removed while an entity waits for the destination stays removed.
        if &*self.block_name(lp, gateway) != "minecraft:end_gateway" {
            return Ok(());
        }
        if let BlockEntity::EndGateway(g) = lp
            .common
            .lv
            .world
            .block_entities
            .get_or_insert_with((gateway[0], gateway[1], gateway[2]), || {
                BlockEntity::EndGateway(Default::default())
            })
        {
            g.exit_portal = Some(exit);
            g.exact_teleport = exact;
            lp.common.lv.world.modified.insert(chunk);
        }
        Ok(())
    }

    pub(in crate::game::server_side) fn known_gateway_exit(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        gateway: [i32; 3],
    ) -> Option<([i32; 3], bool)> {
        match lp
            .common
            .lv
            .world
            .block_entities
            .get(&(gateway[0], gateway[1], gateway[2]))
        {
            Some(BlockEntity::EndGateway(g)) => g.exit_portal.map(|e| (e, g.exact_teleport)),
            _ => None,
        }
    }

    /// Where `gateway` leads (TheEndGatewayBlockEntity.getPortalPosition):
    /// its exit, or the search for one, and the spot to load before either
    /// is resolved ([`Game::resolve_gateway`]).
    pub(in crate::game::server_side) fn gateway_job(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gateway: [i32; 3],
    ) -> (GatewayJob, Vec3) {
        let job = GatewayJob::for_gateway(
            gateway,
            lp.common
                .lv
                .world
                .block_entities
                .get(&(gateway[0], gateway[1], gateway[2])),
        );
        if lp.common.lv.dim() == Dim::End
            && let Some(c) = job.source_chunk()
            && !self.common.end.areas.contains(&c)
        {
            self.common.end.areas.push(c);
            lp.lv.streaming.extra.push((c, 1));
        }
        let destination = match job {
            GatewayJob::Known { exit, .. } => Vec3::new(
                f64::from(exit[0]) + 0.5,
                f64::from(exit[1]),
                f64::from(exit[2]) + 0.5,
            ),
            GatewayJob::Find { gateway, .. } => {
                let d = glam::DVec2::new(f64::from(gateway[0]), f64::from(gateway[2]))
                    .normalize_or_zero()
                    * 1024.0;
                Vec3::new(d.x, 75.0, d.y)
            }
        };
        (job, destination)
    }

    pub(in crate::game::server_side) fn chunk_empty(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        x: f64,
        z: f64,
    ) -> Option<bool> {
        let chunk = lp
            .common
            .lv
            .world
            .chunks
            .get(&((x / 16.0).floor() as i32, (z / 16.0).floor() as i32))?;
        Some(chunk.sections.iter().all(|s| s.is_uniform(0)))
    }

    /// TheEndGatewayBlockEntity.findTallestBlock.
    pub(in crate::game::server_side) fn tallest_block(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        around: [i32; 3],
        dist: i32,
        allow_bedrock: bool,
    ) -> [i32; 3] {
        self.tallest_block_in(&lp.common.lv.world, around, dist, allow_bedrock)
    }
    /// [`Self::tallest_block`] in the loaded level `world`.
    pub(in crate::game) fn tallest_block_in(
        &self,
        world: &sunrise_level::world::World,
        around: [i32; 3],
        dist: i32,
        allow_bedrock: bool,
    ) -> [i32; 3] {
        let mut tallest: Option<[i32; 3]> = None;
        for xd in -dist..=dist {
            for zd in -dist..=dist {
                if xd == 0 && zd == 0 && !allow_bedrock {
                    continue;
                }
                let floor = tallest.map_or(0, |t| t[1]);
                let mut y = 255;
                while y > floor {
                    let p = [around[0] + xd, y, around[2] + zd];
                    let f = self.common.res.facts().get(world.block(p[0], p[1], p[2]));
                    if f.full_collision && (allow_bedrock || &*f.name != "minecraft:bedrock") {
                        tallest = Some(p);
                        break;
                    }
                    y -= 1;
                }
            }
        }
        tallest.unwrap_or(around)
    }

    /// The teleport position of a gateway job, creating the exit gateway (and
    /// an island when the chunk has no landing spot) for new destinations.
    pub(in crate::game::server_side) fn resolve_gateway(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        job: GatewayJob,
        target: Vec3,
    ) -> Result<Vec3> {
        let bottom_center = sunrise_sim::end_gateway::bottom_center;
        let find_exit = |game: &Self, lp: &crate::game::server_side::ServerTurn, exit: [i32; 3]| {
            let p = game.tallest_block(lp, [exit[0], exit[1] + 2, exit[2]], 5, false);
            [p[0], p[1] + 1, p[2]]
        };
        match job {
            GatewayJob::Known { exit, exact } => Ok(bottom_center(exit_target(exit, exact, |e| {
                find_exit(self, &*lp, e)
            }))),
            GatewayJob::Find { gateway, exact } => {
                if !lp
                    .common
                    .lv
                    .world
                    .chunks
                    .contains_key(&(gateway[0] >> 4, gateway[2] >> 4))
                {
                    return Err("gateway source chunk is not loaded".into());
                }
                // The player and the entities may resolve the same gateway: the
                // first one to arrive finds the exit, the others use it.
                let known = self.known_gateway_exit(lp, gateway);
                if let Some((exit, exact)) = known {
                    return Ok(bottom_center(exit_target(exit, exact, |e| {
                        find_exit(self, &*lp, e)
                    })));
                }
                // findExitPortalXZPosTentative over the loaded chunks.
                let dir = glam::DVec2::new(f64::from(gateway[0]), f64::from(gateway[2]))
                    .normalize_or_zero();
                let mut pos = glam::DVec2::new(target.x, target.z);
                let mut limit = 16;
                while self.chunk_empty(lp, pos.x, pos.y) == Some(false) && limit > 0 {
                    limit -= 1;
                    pos -= dir * 16.0;
                }
                let mut limit = 16;
                while self.chunk_empty(lp, pos.x, pos.y) == Some(true) && limit > 0 {
                    limit -= 1;
                    pos += dir * 16.0;
                }
                let (cx, cz) = ((pos.x / 16.0).floor() as i32, (pos.y / 16.0).floor() as i32);
                // findValidSpawnInChunk: end stone with two non-full blocks above, closest to 0,0,0.
                let mut closest: Option<([i32; 3], f64)> = None;
                for y in 30..256 {
                    for z in cz * 16..cz * 16 + 16 {
                        for x in cx * 16..cx * 16 + 16 {
                            if &*self.block_name(lp, [x, y, z]) != "minecraft:end_stone"
                                || self
                                    .common
                                    .res
                                    .facts()
                                    .get(lp.common.lv.world.block(x, y + 1, z))
                                    .full_collision
                                || self
                                    .common
                                    .res
                                    .facts()
                                    .get(lp.common.lv.world.block(x, y + 2, z))
                                    .full_collision
                            {
                                continue;
                            }
                            let d = (f64::from(x) + 0.5).powi(2)
                                + (f64::from(y) + 0.5).powi(2)
                                + (f64::from(z) + 0.5).powi(2);
                            if closest.is_none_or(|c| d < c.1) {
                                closest = Some(([x, y, z], d));
                            }
                        }
                    }
                }
                let spot = match closest {
                    Some((p, _)) => p,
                    None => {
                        let p = [
                            (pos.x + 0.5).floor() as i32,
                            75,
                            (pos.y + 0.5).floor() as i32,
                        ];
                        self.place_end_island(lp, p)?;
                        p
                    }
                };
                let tallest = self.tallest_block(lp, spot, 16, true);
                let exit = [tallest[0], tallest[1] + 10, tallest[2]];
                self.place_gateway(lp, exit)?;
                self.set_gateway_exit(lp, exit, gateway, false)?;
                // setExitPosition keeps the gateway's own exactTeleport.
                self.set_gateway_exit(lp, gateway, exit, exact)?;
                Ok(bottom_center(exit_target(exit, exact, |e| {
                    find_exit(self, &*lp, e)
                })))
            }
        }
    }

    /// EndIslandFeature with RandomSource.create(pos.asLong()).
    pub(in crate::game::server_side) fn place_end_island(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        origin: [i32; 3],
    ) -> Result<()> {
        let packed = ((i64::from(origin[0]) & 0x3FF_FFFF) << 38)
            | ((i64::from(origin[2]) & 0x3FF_FFFF) << 12)
            | (i64::from(origin[1]) & 0xFFF);
        let mut random = LegacyRandom::new(packed);
        let mut size = random.next_int_bound(3).unwrap_or(0) as f32 + 4.0;
        let mut y = 0;
        while size > 0.5 {
            for x in (-size).floor() as i32..=size.ceil() as i32 {
                for z in (-size).floor() as i32..=size.ceil() as i32 {
                    if (x * x + z * z) as f32 <= (size + 1.0) * (size + 1.0) {
                        self.set_state_named(
                            lp,
                            [origin[0] + x, origin[1] + y, origin[2] + z],
                            "minecraft:end_stone",
                            &[],
                        )?;
                    }
                }
            }
            size -= random.next_int_bound(2).unwrap_or(0) as f32 + 0.5;
            y -= 1;
        }
        Ok(())
    }

    // ---- End gateway travel for the entities ----

    /// `EndGatewayBlock.entityInside` for the items, mobs and thrown ender
    /// pearls in the End: the gateway blocks their box swept through. A
    /// gateway that is cooling down (`TheEndGatewayBlockEntity.triggerCooldown`)
    /// takes nobody in. `entityInside` comes from the entity's own tick
    /// (`applyEffectsFromBlocks`), and `ServerLevel.tick` ticks only the
    /// entities in entity-ticking chunks: one past the simulation distance
    /// enters none (and costs nothing here, however many lie there).
    pub fn find_end_gateway_portals(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if !self.common.is_logical_server() || lp.common.lv.dim() != Dim::End {
            return;
        }
        let is_gateway = |game: &Self, p: BlockPos| {
            &*game
                .res
                .facts()
                .get(lp.common.lv.world.block(p.x, p.y, p.z))
                .name
                == "minecraft:end_gateway"
        };
        let ticking = self.entity_ticking_area(lp);
        let mut inside: Vec<(u32, BlockPos)> = Vec::new();
        let mut pearls: Vec<(u32, Option<Who>, Option<u32>, BlockPos)> = Vec::new();
        for (id, key, family, to, [width, height], allowed) in self.gateway_candidates(lp) {
            if !ticking(to.x.floor() as i32, to.z.floor() as i32) || !allowed {
                continue;
            }
            if family == Family::Projectile {
                // A pearl's move this tick, from where it started it.
                let Some(pearl) = lp.common.lv.bodies.projectiles.get(key) else {
                    continue;
                };
                if let Some(pos) = sunrise_sim::end_gateway::swept_gateway(
                    pearl.previous,
                    to,
                    width,
                    height,
                    |b| is_gateway(self, b),
                ) {
                    pearls.push((id, pearl.owner, pearl.guest, pos));
                }
                continue;
            }
            let from = self.server.portals.before.get(&id).copied().unwrap_or(to);
            let found = sunrise_sim::end_gateway::swept_gateway(from, to, width, height, |p| {
                is_gateway(self, p)
            });
            if let Some(pos) = found {
                inside.push((id, pos));
            }
        }
        for (id, owner, guest, pos) in pearls {
            if owner == Some(Who::Player) {
                self.pearl_owner_in_gateway(lp, guest, pos);
            }
            inside.push((id, pos));
        }
        for (id, pos) in inside {
            // One entity at a time: the gateway cools down for 40 ticks.
            if !self.gateway_enter(lp, [pos.x, pos.y, pos.z]) {
                continue;
            }
            // An entity that just came through any portal stays out of this one.
            if self.restart_portal_cooldown(lp, id) {
                continue;
            }
            let delay = self.dimension_changing_delay(lp, id);
            self.common
                .end
                .gateways
                .entry(id)
                .or_default()
                .enter_with_delay(pos, delay);
        }
        // ThrowableProjectile applies the gateway's block effect before Entity.tick.
        self.handle_end_gateway_portals_phase(lp, true);
    }

    /// `ThrownEnderpearl.onInsideBlock` in an End gateway: its owner's
    /// `ServerPlayer.onInsideBlock`, the enter_block trigger, as if they had
    /// walked in. A guest's pearl triggers theirs; one whose guest has left
    /// has no owner.
    pub(in crate::game::server_side) fn pearl_owner_in_gateway(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        guest: Option<u32>,
        pos: BlockPos,
    ) {
        let state = lp.common.lv.world.block(pos.x, pos.y, pos.z);
        let Some(conn) = guest else {
            self.trigger_enter_block(lp, state);
            return;
        };
        self.as_player(lp, conn, |g, lp| g.trigger_enter_block(lp, state));
    }

    /// `Entity.getPortalCooldown` of an ender pearl: only an End gateway gives
    /// it one (zero when it has none).
    pub(in crate::game::server_side) fn pearl_portal_cooldown(&self, id: u32) -> i32 {
        self.common
            .end
            .gateways
            .get(&id)
            .map_or(0, |t| t.cooldown())
    }

    /// `Entity.handlePortal` for the entities in an End gateway: they go
    /// through to the gateway's exit, where they wait for its chunks.
    pub fn handle_end_gateway_portals(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.handle_end_gateway_portals_phase(lp, false);
    }

    pub fn handle_end_gateway_portals_phase(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        after_move: bool,
    ) {
        // Nobody in a gateway: nothing to look up.
        if !self.common.is_logical_server()
            || lp.common.lv.dim() != Dim::End
            || self.common.end.gateways.is_empty()
        {
            return;
        }
        // `handlePortal` runs in the entity's tick: one past the simulation distance waits in its gateway.
        let ticking = self.entity_ticking_area(lp);
        let ids: Vec<(u32, bool, bool, bool)> = self
            .gateway_candidates(lp)
            .into_iter()
            .map(|(id, _, family, at, _, allowed)| {
                let ticks = ticking(at.x.floor() as i32, at.z.floor() as i32);
                (id, allowed, ticks, family == Family::Projectile)
            })
            .collect();
        // LOOKUP
        let mut present: sunrise_level::fast_hash::FxHashSet<u32> =
            ids.iter().map(|&(id, ..)| id).collect();
        // A traveller waiting for its exit keeps its portal cooldown.
        present.extend(self.common.end.arrivals.iter().map(|a| a.traveller));
        self.common
            .end
            .gateways
            .retain(|id, _| present.contains(id));
        let mut leaving: Vec<(u32, BlockPos)> = Vec::new();
        for (id, allowed, ticking, is_pearl) in ids {
            // Only an entity in a gateway has a state.
            if !ticking || !self.common.end.gateways.contains_key(&id) || is_pearl != after_move {
                continue;
            }
            let delay = self.dimension_changing_delay(lp, id);
            let Some(state) = self.common.end.gateways.get_mut(&id) else {
                continue;
            };
            // The End gateway has no transition time (Portal.getPortalTransitionTime).
            if let Some(entry) = state.travel_with_delay(allowed, delay) {
                leaving.push((id, entry));
            }
            if state.is_done() {
                self.common.end.gateways.remove(&id);
            }
        }
        for (id, entry) in leaving {
            self.send_through_gateway(lp, id, entry);
        }
    }

    /// The End's entities a gateway takes, in store order: id, key, family, position, box, and whether it may use a portal now (items, mobs, empty vehicles, ender pearls).
    fn gateway_candidates(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<(u32, EntityKey, Family, Vec3, [f32; 2], bool)> {
        let bodies = &lp.common.lv.bodies;
        let mut out = Vec::new();
        for (key, base) in lp.common.lv.store.iter_live_bases() {
            let Some(family) = store_family(base.kind) else {
                continue;
            };
            let (id, at) = (base.id.get(), base.position());
            let candidate = match family {
                Family::Item => Some(([0.25, 0.25], true)),
                Family::Mob => sunrise_sim::mobs::mob_read(&bodies.mobs, &lp.common.lv.store, key)
                    .map(|m| {
                        (
                            [m.mob.width(), m.mob.height()],
                            self.mob_portal_eligible(lp, m),
                        )
                    }),
                Family::Boat => Some((
                    [
                        sunrise_gameplay_common::game::boats_common::WIDTH as f32,
                        sunrise_gameplay_common::game::boats_common::HEIGHT as f32,
                    ],
                    self.vehicle_can_use_portal(lp, id),
                )),
                Family::Cart => Some((
                    [
                        super::minecarts::WIDTH as f32,
                        super::minecarts::HEIGHT as f32,
                    ],
                    self.vehicle_can_use_portal(lp, id),
                )),
                Family::Projectile => bodies
                    .projectiles
                    .get(key)
                    .filter(|p| matches!(p.kind, ProjectileKind::EnderPearl))
                    .map(|p| {
                        let size = p.kind.size() as f32;
                        ([size, size], true)
                    }),
                _ => None,
            };
            if let Some((size, allowed)) = candidate {
                out.push((id, key, family, at, size, allowed));
            }
        }
        out
    }

    /// `Entity.teleportToPortalDestination` for an entity that goes through an End gateway: it stays live in the End while the exit loads.
    pub(in crate::game::server_side) fn send_through_gateway(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        gateway: BlockPos,
    ) {
        if live_entity(lp, id).is_none() {
            return;
        }
        let (job, target) = self.gateway_job(lp, [gateway.x, gateway.y, gateway.z]);
        let arrival = GatewayArrival {
            traveller: id,
            job,
            target,
        };
        if let Some(waiting) = self.arrive_through_gateway(lp, arrival) {
            self.common.end.arrivals.push(waiting);
        }
    }

    /// The entities that reached a gateway's exit: they land where the
    /// gateway leads, once its chunks have loaded.
    pub(in crate::game::server_side) fn resolve_end_gateway_arrivals(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        if !self.common.is_logical_server() || lp.common.lv.dim() != Dim::End {
            return Ok(());
        }
        for arrival in std::mem::take(&mut self.common.end.arrivals) {
            if let Some(waiting) = self.arrive_through_gateway(lp, arrival) {
                self.common.end.arrivals.push(waiting);
            }
        }
        Ok(())
    }

    /// `Entity.teleport` of a gateway traveller once its exit's chunk has
    /// loaded: the ordinary entity moves live and a pearl flies on from there.
    /// The traveller comes back while it still waits.
    pub(in crate::game::server_side) fn arrive_through_gateway(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        arrival: GatewayArrival,
    ) -> Option<GatewayArrival> {
        let chunk = |at: Vec3| ((at.x.floor() as i32) >> 4, (at.z.floor() as i32) >> 4);
        if !lp
            .common
            .lv
            .world
            .chunks
            .contains_key(&chunk(arrival.target))
            || arrival
                .job
                .source_chunk()
                .is_some_and(|c| !lp.common.lv.world.chunks.contains_key(&c))
        {
            return Some(arrival);
        }
        let at = match self.resolve_gateway(lp, arrival.job, arrival.target) {
            Ok(at) => at,
            Err(e) => {
                // The traveller waits for the exit: the failure is retried.
                log::warn!("End gateway: {e}");
                return Some(arrival);
            }
        };
        let key = chunk(at);
        let id = arrival.traveller;
        match live_entity(lp, id) {
            Some((pearl, Some(Family::Projectile)))
                if lp
                    .common
                    .lv
                    .bodies
                    .projectiles
                    .get(pearl)
                    .is_some_and(|p| matches!(p.kind, ProjectileKind::EnderPearl)) =>
            {
                // A `TeleportTransition` with no motion, rotation 0 and nothing relative: it falls from the exit.
                let mut edit = self.edit_server(lp);
                let _ = edit.set_position(ServerOccupant::Entity(pearl), at);
                if let Some((mut actor, _)) = edit.turn_view(pearl) {
                    actor.set_velocity(Vec3::ZERO);
                    actor.set_rotation(0.0, 0.0);
                }
                drop(edit);
                if let Some(p) = lp.common.lv.bodies.projectiles.get_mut(pearl) {
                    p.previous = at;
                    // A server tells its clients of the jump at once.
                    p.request_sync(SyncBits::NEEDS);
                }
                // ThrownEnderpearl.teleport: placePortalTicket where it came out.
                self.common.end.tickets.retain(|(c, _)| *c != key);
                self.common.end.tickets.push((key, PORTAL_TICKET));
            }
            Some(_) => {
                if let Some(target) = self.level_entity(lp, id as i32) {
                    // Entity.teleportSameDimension keeps the live entity and
                    // its motion, and moves every passenger in the same operation.
                    self.teleport_to_in_level(
                        lp,
                        target,
                        [at.x, at.y, at.z],
                        None,
                        [false; 3],
                        false,
                    );
                    self.set_portal_cooldown(lp, id);
                    if let Some(level) = crate::game::server_side::levels::LevelId::loaded(
                        lp,
                        self,
                        lp.common.lv.dim(),
                    ) {
                        self.place_portal_ticket(lp, level, key);
                    }
                }
            }
            None => {}
        }
        None
    }

    /// The chunks the entities waiting to arrive need, kept loaded in the End.
    pub(in crate::game::server_side) fn keep_gateway_destinations(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if lp.common.lv.dim() != Dim::End {
            return;
        }
        let areas = &self.common.end.areas;
        lp.lv
            .streaming
            .extra
            .retain(|&(c, r)| !(r == 1 && areas.contains(&c)));
        // The pearls' portal tickets hold End chunks and expire on TicketType.PORTAL's timeout.
        self.common.end.tickets.retain_mut(|(_, ticks)| {
            *ticks = ticks.saturating_sub(1);
            *ticks > 0
        });
        let mut areas = Vec::new();
        let arrivals = self.common.end.arrivals.iter().map(|a| {
            (
                (a.target.x.floor() as i32) >> 4,
                (a.target.z.floor() as i32) >> 4,
            )
        });
        let tickets = self.common.end.tickets.iter().map(|&(c, _)| c);
        let sources = self
            .common
            .end
            .arrivals
            .iter()
            .filter_map(|a| a.job.source_chunk());
        for c in arrivals
            .chain(tickets)
            .chain(sources)
            .chain(self.gateway_source_chunks(lp))
        {
            if !areas.contains(&c) {
                areas.push(c);
                lp.lv.streaming.extra.push((c, 1));
            }
        }
        self.common.end.areas = areas;
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::block_props::BlockPropsGameExt2 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

#[cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_gameplay_common::game::end_state::{exact_teleport, flash_pose};
    use sunrise_level::containers::EndGateway;

    #[test]
    fn a_new_exit_keeps_the_gateways_exact_teleport() {
        let exact = BlockEntity::EndGateway(EndGateway {
            exact_teleport: true,
            ..Default::default()
        });
        let plain = BlockEntity::EndGateway(EndGateway::default());
        assert!(exact_teleport(Some(&exact)));
        assert!(!exact_teleport(Some(&plain)));
        assert!(!exact_teleport(None));
        assert!(!exact_teleport(Some(&BlockEntity::DaylightDetector)));
        let exit = [8, 100, 0];
        // Exact: the exit itself, nothing is searched for.
        assert_eq!(exit_target(exit, true, |_| panic!("searched")), exit);
        assert_eq!(
            exit_target(exit, false, |e| [e[0], e[1] + 11, e[2]]),
            [8, 111, 0]
        );
    }

    /// `EndPortalBlock.getPortalDestination` out of the End when the world spawn is set in
    /// the End itself: an exit, not an entry, so no platform is built and the player faces the
    /// world spawn's angle (`TeleportTransition.createDefault`); the way in builds it and
    /// turns the player west.
    #[test]
    #[ignore = "daily"]
    fn leaving_the_end_for_a_world_spawn_there_builds_no_platform() {
        use crate::game::native_entity_refs::tests::with_game;
        use std::sync::Arc;

        with_game(|game| {
            game.with_turn(|game, lp| {
                game.set_root_dim(lp, Dim::End).unwrap();
                let platform = [END_SPAWN[0], END_SPAWN[1] - 2, END_SPAWN[2]];
                let chunk = (platform[0] >> 4, platform[2] >> 4);
                lp.common.lv.world.chunks.insert(
                    chunk,
                    Arc::new(sunrise_level::chunk::Chunk::empty(chunk.0, chunk.1)),
                );
                lp.pl.respawn = Default::default();
                game.level.world_spawn = None;
                game.level.world_spawn_angle = [45.0, -10.0];
                let target = Vec3::new(9.5, 70.0, -3.5);
                let exit = game.end_arrival(lp, false, target, &mut None).unwrap();
                assert_eq!(exit, Some((target, [Some(45.0), Some(-10.0)])));
                assert_eq!(&*game.block_name(lp, platform), "minecraft:air");
                let entry = game.end_arrival(lp, true, target, &mut None).unwrap();
                assert_eq!(entry, Some((target, [Some(90.0), None])));
                assert_eq!(&*game.block_name(lp, platform), "minecraft:obsidian");
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_pearl_reads_its_end_gateway_cooldown_and_refuses_the_write() {
        use crate::game::native_entity_refs::tests::with_resident_game;

        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                game.add_projectile(
                    lp,
                    Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None),
                    Vec3::ZERO,
                    sunrise_sim::save::Constructed::from_random(
                        sunrise_core::random::EntityRandom::own(
                            sunrise_core::random::LegacyRandom::new(0),
                        ),
                    ),
                );
                let id = lp
                    .common
                    .lv
                    .store
                    .iter_live_bases()
                    .next()
                    .unwrap()
                    .1
                    .id
                    .get();
                let pearl = game.entity(lp, id).unwrap();
                assert_eq!(pearl.portal_cooldown(&game.at_ref(lp)), Some(0));
                // The write refuses a pearl by name: its cooldown is the End
                // gateway traveller's, not the level's portal state.
                assert!(!pearl.set_portal_cooldown(&mut game.at(lp), 40));
                assert_eq!(pearl.portal_cooldown(&game.at_ref(lp)), Some(0));
                let traveller = game.end.gateways.entry(id).or_default();
                traveller.enter(BlockPos::new(0, 64, 0));
                assert!(traveller.travel(true).is_some());
                assert_eq!(pearl.portal_cooldown(&game.at_ref(lp)), Some(300));
                assert!(!pearl.set_portal_cooldown(&mut game.at(lp), 40));
                assert_eq!(pearl.portal_cooldown(&game.at_ref(lp)), Some(300));
            });
        });
    }

    #[test]
    fn leaving_the_end_without_a_point_of_its_own_goes_to_the_world_spawn() {
        let world = Some([220, 63, -41]);
        assert_eq!(fallback_spawn(None, world), Vec3::new(220.5, 63.0, -40.5));
        assert_eq!(
            fallback_spawn(Some(Vec3::new(10.5, 70.0, 12.5)), world),
            Vec3::new(10.5, 70.0, 12.5)
        );
        assert_eq!(fallback_spawn(None, None), Vec3::new(0.5, 64.0, 0.5));
    }

    #[test]
    fn end_gateway_job_reads_the_block_entity_and_keeps_new_sources_loaded() {
        let gateway = [702, 100, 0];
        let exit = [8, 100, 0];
        for exact in [true, false] {
            let entity = BlockEntity::EndGateway(EndGateway {
                exit_portal: Some(exit),
                exact_teleport: exact,
                ..Default::default()
            });
            assert_eq!(
                GatewayJob::for_gateway(gateway, Some(&entity)),
                GatewayJob::Known { exit, exact },
            );
        }
        let empty = BlockEntity::EndGateway(EndGateway::default());
        for entity in [None, Some(&empty)] {
            assert_eq!(
                GatewayJob::for_gateway(gateway, entity),
                GatewayJob::Known {
                    exit: END_SPAWN,
                    exact: true
                }
            );
            let nearby = [96, 75, 0];
            let exact = BlockEntity::EndGateway(EndGateway {
                exact_teleport: true,
                ..Default::default()
            });
            assert_eq!(
                GatewayJob::for_gateway(nearby, Some(&exact)),
                GatewayJob::Find {
                    gateway: nearby,
                    exact: true
                }
            );
            assert_eq!(
                GatewayJob::for_gateway(nearby, entity),
                GatewayJob::Find {
                    gateway: nearby,
                    exact: false
                }
            );
        }
    }

    /// `endFlashPosition`'s direction: the flash sprite's centre, 100 blocks away.
    #[test]
    fn the_end_flash_is_where_its_sprite_is() {
        let at =
            |x: f32, y: f32| flash_pose(x, y).transform_point3(glam::Vec3::new(0.0, 100.0, 0.0));
        // Straight up whatever the turn, and level toward the north at y_angle 180.
        assert!(at(-90.0, 37.0).abs_diff_eq(glam::Vec3::new(0.0, 100.0, 0.0), 1e-3));
        assert!(at(0.0, 180.0).abs_diff_eq(glam::Vec3::new(0.0, 0.0, -100.0), 1e-3));
        for (x, y) in [(-60.0, -180.0), (10.0, 95.0), (-25.0, 3.0)] {
            assert!((at(x, y).length() - 100.0).abs() < 1e-3);
        }
    }
}
