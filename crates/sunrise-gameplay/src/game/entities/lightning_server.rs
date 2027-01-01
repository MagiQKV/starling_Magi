use super::{commands::Target, minecarts_server::CartHit};
use crate::game::server_side::creatures_server::borrowed_tick::{
    lend_mob_synced, mob_read, mob_synced_ref,
};
use mod_api::EntityId;
use sunrise_core::{
    fast_hash::FxHashMap,
    geometry::{Aabb, Vec3},
    nbt::{Compound, Tag},
    position::BlockPos,
    random::{EntityRandom, RandomSource},
};
use sunrise_gameplay_common::game::lightning_common::{Bolt, StrikeState};
use sunrise_sim::advancements::EntityView;
use sunrise_sim::mobs::{Damage, DamageKind, Species};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason, uuid_to_u128},
    classes_generated::kind_spec,
    codec::{BaseCodec as _, EntityBaseCodec},
    cold::ColdBase,
    entity_store::FamilyBody,
    family::Family,
    key::EntityKey,
    occupant::ServerOccupant,
    query::{QueryControl, QueryHit, QueryRoute},
};
use sunrise_world::level::Ticks;

/// Top-level keys a lightning bolt owns on load beyond `BASE_KNOWN_KEYS`.
const LIGHTNING_BOLT_KEYS: &[&str] = &["Tags", "data", "Team"];

/// The box `LightningBolt.tick` collects the `LightningStrikeTrigger` bystanders from: 15 blocks around the bolt, 15 down and `6 + 15` up.
pub(in crate::game) fn in_viewer_box(bolt: [f64; 3], p: [f64; 3]) -> bool {
    (p[0] - bolt[0]).abs() <= 15.0
        && (p[2] - bolt[2]).abs() <= 15.0
        && p[1] >= bolt[1] - 15.0
        && p[1] <= bolt[1] + 21.0
}

/// `ServerLevel.tickThunder` -> `Level.getBlockRandomPos(minX, 0, minZ, 15)`: picks the strike column from the level's separate `randValue` LCG.
pub(in crate::game) fn thunder_strike_column(ticks: &mut Ticks, cx: i32, cz: i32) -> (i32, i32) {
    let r = ticks.block_random_pos(cx * 16, 0, cz * 16, 15);
    (r.x, r.z)
}

/// The live entity `id` names in this level.
fn entity_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(EntityId::new(id)?)
        .and_then(|occupant| occupant.entity_key())
}

/// The entities of the kinds `thunderHit` reaches whose box meets `strike`, with their families.
fn thunder_targets(
    lp: &crate::game::server_side::ServerTurn,
    strike: Aabb,
) -> Vec<(EntityKey, Family)> {
    let store = &lp.common.lv.store;
    let test = |base: &sunrise_sim::store::base::EntityBase| {
        kind_spec(base.kind).is_some_and(|spec| {
            matches!(
                spec.family,
                Family::Mob
                    | Family::Cushion
                    | Family::Boat
                    | Family::Cart
                    | Family::Orb
                    | Family::Item
            )
        })
    };
    let mut hits = Vec::new();
    store.visit(
        strike,
        QueryRoute::Typed {
            test: &test,
            max: 0,
        },
        |hit| {
            if let QueryHit::Occupant(occupant) = hit
                && let Some(key) = occupant.entity_key()
                && let Some(base) = store.base(key)
                && !base.is_removed()
                && let Some(spec) = kind_spec(base.kind)
            {
                hits.push((key, spec.family));
            }
            QueryControl::Continue
        },
    );
    hits
}

/// The keys of `family` among `hits`, in visit order.
fn keys_of(hits: &[(EntityKey, Family)], family: Family) -> Vec<EntityKey> {
    hits.iter()
        .filter(|(_, f)| *f == family)
        .map(|(key, _)| *key)
        .collect()
}

enum Step {
    Discard,
    Reflash,
    Active,
    Idle,
}

/// `LightningBolt.tick`'s life countdown and re-flash draws from the bolt's own random.
fn advance_flash(b: &mut Bolt, random: &mut EntityRandom) -> Step {
    b.life -= 1;
    if b.life < 0 {
        if b.flashes == 0 {
            return Step::Discard;
        }
        if b.life < -random.next_int_bound(10).unwrap_or(0) {
            b.flashes -= 1;
            b.life = 1;
            b.seed = random.next_long();
            return Step::Reflash;
        }
    }
    if b.life >= 0 {
        Step::Active
    } else {
        Step::Idle
    }
}

impl crate::game::ServerGame<'_> {
    /// `ServerLevel.findLightningRod`: `PoiManager.findClosest` over the lightning rod points of interest within 128 blocks of `center` whose block is the top (`WORLD_SURFACE`) of its column; the strike lands one above it. Sunrise keeps no point-of-interest index, so this scans the loaded chunks the way `/locate poi` does.
    pub(in crate::game::server_side) fn find_lightning_rod(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        center: [i32; 3],
    ) -> Option<[i32; 3]> {
        const RANGE: i32 = 128;
        let facts = self.common.res.facts();
        let mut is_rod: FxHashMap<u32, bool> = FxHashMap::default(); // LOOKUP
        let mut best: Option<(i64, [i32; 3])> = None;
        let (cx0, cz0) = ((center[0] - RANGE) >> 4, (center[2] - RANGE) >> 4);
        let (cx1, cz1) = ((center[0] + RANGE) >> 4, (center[2] + RANGE) >> 4);
        for cx in cx0..=cx1 {
            for cz in cz0..=cz1 {
                let Some(chunk) = lp.common.lv.world.chunks.get(&(cx, cz)) else {
                    continue;
                };
                for (i, section) in chunk.sections.iter().enumerate() {
                    let mut rod = |state: u32| {
                        *is_rod.entry(state).or_insert_with(|| {
                            facts
                                .get(sunrise_world::registry::BlockStateId(state))
                                .name
                                .ends_with("lightning_rod")
                        })
                    };
                    if !section.blocks.maybe_has(&mut rod) {
                        continue;
                    }
                    let base_y = lp.common.lv.world.bottom_y() + 16 * i as i32;
                    for j in 0..4096 {
                        if !rod(section.get(j)) {
                            continue;
                        }
                        let p = [
                            cx * 16 + (j & 15) as i32,
                            base_y + (j >> 8) as i32,
                            cz * 16 + ((j >> 4) & 15) as i32,
                        ];
                        let d = [p[0] - center[0], p[1] - center[1], p[2] - center[2]]
                            .map(|d| i64::from(d) * i64::from(d))
                            .iter()
                            .sum::<i64>();
                        if d > i64::from(RANGE * RANGE) || best.is_some_and(|(b, _)| d >= b) {
                            continue;
                        }
                        let surface = lp
                            .common
                            .lv
                            .world
                            .world_surface(p[0], p[2], |s| facts.is_air(s));
                        if p[1] == surface - 1 {
                            best = Some((d, p));
                        }
                    }
                }
            }
        }
        best.map(|(_, p)| [p[0], p[1] + 1, p[2]])
    }
    /// `findLightningTargetAround`: the closest lightning rod, else a living entity under open sky in the column (3 blocks around), else the top of the column.
    pub(in crate::game) fn lightning_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        x: i32,
        z: i32,
    ) -> Option<[i32; 3]> {
        if !lp.common.lv.world.loaded(x, z) {
            return None;
        }
        let top = self.with_level(lp, |b, level, _| {
            b.motion_blocking_top(level, BlockPos::new(x, 0, z))
        });
        if let Some(rod) = self.find_lightning_rod(lp, [x, top.y, z]) {
            return Some(rod);
        }
        let sees_sky =
            |_g: &Self, p: [i32; 3]| lp.common.lv.world.light(p[0], p[1], p[2]) >> 4 == 15;
        let mut candidates: Vec<[i32; 3]> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter(|(key, _)| mob_synced_ref(&lp.common.lv.store, *key).is_some_and(|s| s.alive()))
            .filter_map(|(key, _)| lp.common.lv.store.base(key))
            .map(|base| {
                let p = base.position();
                [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
            })
            .filter(|p| (p[0] - x).abs() <= 3 && (p[2] - z).abs() <= 3 && p[1] >= top.y - 3)
            .filter(|p| sees_sky(self, *p))
            .collect();
        if let Some(p) = lp
            .common
            .pl
            .player
            .as_ref()
            .filter(|_| self.acting_in_level_in_place(lp))
            .filter(|p| !p.health.dead_or_dying())
            .map(|p| {
                [
                    p.position.x.floor() as i32,
                    p.position.y.floor() as i32,
                    p.position.z.floor() as i32,
                ]
            })
            && (p[0] - x).abs() <= 3
            && (p[2] - z).abs() <= 3
            && p[1] >= top.y - 3
            && sees_sky(self, p)
        {
            candidates.push(p);
        }
        if !candidates.is_empty() {
            self.journal_level_random(lp);
            let i = lp
                .common
                .lv
                .world
                .random
                .get_mut()
                .next_int_bound(candidates.len() as i32)
                .unwrap_or(0) as usize;
            return Some(candidates[i]);
        }
        Some([x, top.y, z])
    }
    pub fn spawn_bolt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        visual_only: bool,
    ) {
        let id = self.take_entity_id();
        let (bolt, random, uuid) = Bolt::new(visual_only);
        let at = Vec3::new(at[0], at[1], at[2]);
        if let Some(key) =
            self.admit_new_bolt(lp, id, uuid, at, ColdBase::with_random(random), bolt)
        {
            self.lan_add_joined(lp, key);
        }
    }

    /// Admits a bolt into the level's store with its body in the bolt column.
    fn admit_new_bolt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        uuid: [i32; 4],
        at: Vec3,
        cold: ColdBase,
        bolt: Bolt,
    ) -> Option<EntityKey> {
        let kind = sunrise_sim::lan::track::settings::kind_by_name("minecraft:lightning_bolt")?;
        let base = EntityBase::new(EntityId::new(id)?, kind, uuid, at, DEFAULT_MAX_AIR);
        crate::game::server_side::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            cold,
            Aabb::new(at, at),
            FamilyBody::for_kind(kind),
            &[],
            true,
            move |bodies, key| {
                bodies.bolts.insert(key, bolt);
            },
        )
    }
    pub(in crate::game) fn lightning_strike_allowed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: Option<u128>,
        pos: [i32; 3],
        cause: &str,
    ) -> bool {
        let mut cancel = false;
        self.native_lightning_strike(lp, player, pos, cause, &mut cancel);
        !cancel
    }
    /// Remove a live bolt and release its UUID and scoreboard membership.
    pub(in crate::game::server_side) fn remove_bolt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) {
        if let Some(key) = entity_key(lp, id) {
            self.remove_bolt_key(lp, key);
        }
    }
    /// `Entity.discard` of the bolt `key`: out of the store and its column, scoreboard and tables told.
    fn remove_bolt_key(&mut self, lp: &mut crate::game::server_side::ServerTurn, key: EntityKey) {
        if !lp.common.lv.bodies.bolts.contains(key) {
            return;
        }
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return;
        };
        let (id, uuid) = (base.id.get(), base.uuid);
        self.edit_server(lp).remove(key, RemovalReason::Discarded);
        lp.common.lv.bodies.bolts.remove(key);
        crate::game::record_departure!(lp.common.lv.dim(), id, "minecraft:lightning_bolt", None);
        self.common
            .score
            .board
            .entity_removed(&sunrise_sim::save::uuid_text(uuid));
        self.forget_entity(lp, id);
    }
    /// `Entity.saveWithoutId` for a live bolt (`/data get` and `NbtPredicate`, never chunk saves).
    pub(in crate::game::server_side) fn bolt_tag(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: EntityKey,
        include_id: bool,
    ) -> Option<Tag> {
        let store = &lp.common.lv.store;
        let (base, held) = (store.base(key)?, store.cold(key)?);
        let mut cold = ColdBase::with_tags(held.tags().clone());
        cold.custom_name = held.custom_name.clone();
        let unknown = crate::game::server_side::entity_io::unknown_nbt_view(store, key)?;
        let mut out = Compound::new();
        if include_id {
            out.insert("id".into(), Tag::String("minecraft:lightning_bolt".into()));
        }
        EntityBaseCodec.write_base_with_unknown(base, &cold, unknown, &[], &mut out);
        Some(Tag::Compound(out))
    }
    /// `spawnFire`: fire at the strike point and `extra` random neighbours (from the bolt's own `random`), wherever `BaseFireBlock.getState` fire can survive, when a player is within the fire-spread radius. Returns how many blocks it set on fire.
    pub(in crate::game) fn bolt_fire(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        extra: i32,
        random: &mut EntityRandom,
    ) -> i32 {
        let mut set = 0;
        let base = [
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        ];
        // ServerLevel.canSpreadFireAround at the bolt: no fire at all, and no draws for the extra sources, away from every player (#11376).
        let origin = BlockPos::new(base[0], base[1], base[2]);
        if !self.with_level(lp, |_, level, _| {
            sunrise_world::level::LevelAccess::can_spread_fire_around(level, origin)
        }) {
            return 0;
        }
        let mut spots = vec![base];
        for _ in 0..extra {
            let mut d = || random.next_int_bound(3).unwrap_or(1) - 1;
            spots.push([base[0] + d(), base[1] + d(), base[2] + d()]);
        }
        for p in spots {
            let state = lp.common.lv.world.block(p[0], p[1], p[2]);
            if !self.common.res.facts().is_air(state) {
                continue;
            }
            // BaseFireBlock.getState and FireBlock/SoulFireBlock.canSurvive.
            let at = BlockPos::new(p[0], p[1], p[2]);
            let fire = self.with_level(lp, |b, level, ticks| {
                let fire = b.fire_state_for(level, ticks, at);
                b.can_survive(level, ticks, at, fire).then_some(fire)
            });
            if let Some(fire) = fire {
                if !self.native_block_ignite_allowed(lp, at, "lightning") {
                    continue;
                }
                let _ = self.level_set(lp, p, fire);
                set += 1;
            }
        }
        set
    }
    /// `spawnFire` from the bolt `key`'s own random, counting the blocks it set on fire.
    fn bolt_fire_drawn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        at: [f64; 3],
        extra: i32,
    ) {
        let Some(mut random) = lp.common.lv.store.random_mut(key).map(|r| r.clone()) else {
            return;
        };
        let set = self.bolt_fire(lp, at, extra, &mut random);
        if let Some(own) = lp.common.lv.store.random_mut(key) {
            *own = random;
        }
        if let Some(b) = lp.common.lv.bodies.bolts.get_mut(key) {
            b.fires += set;
        }
    }
    /// `LightningBolt.tick` after `Entity.baseTick` for the bolt `key`: the strike, the flashes and the discard.
    pub fn tick_bolt_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        let Some(base) = lp.common.lv.store.base(key) else {
            return Ok(());
        };
        let (id, p) = (base.id.get(), base.position());
        let at = [p.x, p.y, p.z];
        let Some((life, visual_only)) = lp
            .common
            .lv
            .bodies
            .bolts
            .get(key)
            .map(|b| (b.life, b.visual_only))
        else {
            return Ok(());
        };
        if life == 2 {
            // Only Normal and Hard start fires with the strike itself.
            if !visual_only && self.common.ui.difficulty >= 2 {
                self.bolt_fire_drawn(lp, key, at, 4);
            }
            // LightningBolt.tick runs powerLightningRod, clearCopperOnLightningStrike, then gameEvent(LIGHTNING_STRIKE).
            self.strike_rod(lp, at);
            self.bolt_clear_copper(lp, at);
            let ctx = self.entity_event_context(lp, id, None);
            self.post_game_event(lp, "minecraft:lightning_strike", at, ctx);
        }
        let lv = &mut lp.common.lv;
        let (Some(bolt), Some(random)) = (lv.bodies.bolts.get_mut(key), lv.store.random_mut(key))
        else {
            return Ok(());
        };
        let step = advance_flash(bolt, random);
        match step {
            Step::Discard => {
                let (fires, hit, hit_items) = (
                    bolt.fires,
                    bolt.strike.hit.clone(),
                    bolt.strike.hit_items.clone(),
                );
                self.lightning_strike_triggers(lp, at, fires, &hit, &hit_items);
                self.remove_bolt_key(lp, key);
                return Ok(());
            }
            Step::Reflash if !visual_only => self.bolt_fire_drawn(lp, key, at, 0),
            Step::Reflash | Step::Active | Step::Idle => {}
        }
        if matches!(step, Step::Reflash | Step::Active) && !visual_only {
            let Some((mut strike, cause)) = lp
                .common
                .lv
                .bodies
                .bolts
                .get_mut(key)
                .map(|b| (std::mem::take(&mut b.strike), b.cause))
            else {
                return Ok(());
            };
            let struck = self.thunder_hit_state(lp, id, at, &mut strike);
            if let Some(b) = lp.common.lv.bodies.bolts.get_mut(key) {
                b.strike = strike;
            }
            if let Some(cause) = cause {
                let who = cause.map_or(Target::Player, Target::Guest);
                self.for_player(lp, who, |g, lp| g.trigger_channeled_lightning(lp, &struck));
            }
        }
        Ok(())
    }
    /// `LightningRodBlock.onLightningStrike`: powered for 8 ticks.
    pub fn strike_rod(&mut self, lp: &mut crate::game::server_side::ServerTurn, at: [f64; 3]) {
        let p = [
            at[0].floor() as i32,
            (at[1] - 1.0e-6).floor() as i32,
            at[2].floor() as i32,
        ];
        let state = lp.common.lv.world.block(p[0], p[1], p[2]);
        if !self
            .common
            .res
            .facts()
            .get(state)
            .name
            .ends_with("lightning_rod")
        {
            return;
        }
        let registry = self.common.pack.assets.registry;
        if let Some(mut s) = registry.state(state).cloned() {
            s.properties.insert("powered".into(), "true".into());
            if let Some(powered) = registry.id(&s) {
                let _ = self.level_set(lp, p, powered);
                self.with_level(lp, |b, level, ticks| {
                    // `level.scheduleTick(pos, this, 8)`: the unpowering. A rod struck is the same block as before, so its placement does not schedule it, and without this it stayed powered for good.
                    b.schedule_tick(level, ticks, BlockPos::new(p[0], p[1], p[2]), 8);
                    // `updateNeighbours`: unconditional; the experiments only decide whether the update carries an orientation.
                    b.lightning_rod_update_neighbors(
                        level,
                        ticks,
                        BlockPos::new(p[0], p[1], p[2]),
                        state,
                    );
                });
            }
            // Level event 3002 with the rod's axis: sparks along it.
            let axis = match s.properties.get("facing").map(String::as_str) {
                Some("east" | "west") => 0,
                Some("north" | "south") => 2,
                _ => 1,
            };
            self.server_level_event_at(lp, 3002, p, axis);
        }
    }
    /// `LightningBolt.clearCopperOnLightningStrike` at the block the bolt struck.
    pub(in crate::game::server_side) fn bolt_clear_copper(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
    ) {
        let p = BlockPos::new(
            at[0].floor() as i32,
            (at[1] - 1.0e-6).floor() as i32,
            at[2].floor() as i32,
        );
        self.with_level(lp, |b, level, ticks| {
            b.lightning_clear_copper(level, ticks, p)
        });
        let _ = self.server_process_level_events(lp);
    }
    /// `LightningStrikeTrigger` at the bolt's discard: every player within 256 blocks, with the mobs in its 30-block box that it did not hit.
    pub(in crate::game::server_side) fn lightning_strike_triggers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        fires: i32,
        hit: &[u32],
        hit_items: &[u32],
    ) {
        let bolt = EntityView {
            kind: "minecraft:lightning_bolt".into(),
            position: at,
            blocks_set_on_fire: fires,
            ..Default::default()
        };
        let store = &lp.common.lv.store;
        let viewers: Vec<EntityView> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, m)| {
                let synced = mob_synced_ref(store, key).filter(|s| s.alive())?;
                Some((m, store.base(key)?, synced))
            })
            .filter(|(_, base, _)| !hit.contains(&base.id.get()))
            .filter(|(_, base, _)| {
                let p = base.position();
                in_viewer_box(at, [p.x, p.y, p.z])
            })
            .map(|(m, base, synced)| self.mob_entity(lp, m, base, synced))
            .collect();
        // The item entities in the box are viewers too (`getEntities` is every entity).
        let mut viewers = viewers;
        viewers.extend(
            lp.common
                .lv
                .bodies
                .items
                .iter()
                .filter_map(|(key, e)| Some((e, store.base(key)?)))
                .filter(|(_, base)| !hit_items.contains(&base.id.get()))
                .filter(|(_, base)| {
                    let p = base.position();
                    in_viewer_box(at, [p.x, p.y, p.z])
                })
                .map(|(e, base)| self.item_entity_view(e, base)),
        );
        // The players are entities in that box too, unless the bolt struck them (`thunderHit` reaches 3 blocks, 9 up: `hitEntities`).
        let struck = |p: [f64; 3]| {
            (p[0] - at[0]).abs() <= 3.0
                && (p[2] - at[2]).abs() <= 3.0
                && p[1] >= at[1] - 3.0
                && p[1] <= at[1] + 9.0
        };
        self.for_each_player(lp, |g, lp| {
            let Some(p) = lp
                .common
                .pl
                .player
                .as_ref()
                .filter(|p| !p.health.dead_or_dying())
            else {
                return;
            };
            let pos = [p.position.x, p.position.y, p.position.z];
            if in_viewer_box(at, pos) && !struck(pos) {
                viewers.push(g.player_entity_for(lp, "minecraft:lightning_strike"));
            }
        });
        self.for_each_player(lp, |g, lp| {
            let Some(p) = lp.common.pl.player.as_ref().map(|p| p.position) else {
                return;
            };
            let d2 = (p.x - at[0]).powi(2) + (p.y - at[1]).powi(2) + (p.z - at[2]).powi(2);
            if d2 < 256.0 * 256.0 {
                g.trigger_lightning_strike(lp, &bolt, &viewers);
            }
        });
    }
    /// `thunderHit` for entities whose box meets the strike box, with the bolt `b` at `at` and id `bolt`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn thunder_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        bolt: u32,
        at: [f64; 3],
        b: &mut Bolt,
    ) -> Vec<EntityView> {
        self.thunder_hit_state(lp, bolt, at, &mut b.strike)
    }
    /// `EntityStruckByLightningEvent`, before `thunderHit` on entity `entity` from bolt `bolt`: false when a mod cancelled the hit. The entity still counts as struck (`hitEntities`).
    pub(in crate::game) fn lightning_may_strike(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: u32,
        bolt: u32,
    ) -> bool {
        if !self.native_authoritative()
            || !mod_api::__private::listened(mod_api::HookId::EntityStruckByLightning)
        {
            return true;
        }
        let Some(epoch) = self.common.native_lifecycle.epoch() else {
            return true;
        };
        let (Some(entity_id), Some(bolt_id)) = (EntityId::new(entity), EntityId::new(bolt)) else {
            return true;
        };
        let mut cancel = false;
        self.native_entity_struck_by_lightning(
            lp,
            mod_api::EntityRef::new(epoch, entity_id, mod_api::Incarnation::ENTITY),
            mod_api::EntityRef::new(epoch, bolt_id, mod_api::Incarnation::ENTITY),
            &mut cancel,
        );
        !cancel
    }
    /// Load a `minecraft:lightning_bolt` from NBT (`/summon`, `/execute summon`, or a `Passengers` entry); a rider is seated by the caller through the riding graph.
    pub(in crate::game::server_side) fn load_bolt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut tag: Tag,
        from_command: bool,
    ) -> Option<EntityKey> {
        let pos = sunrise_sim::entity_nbt::position(&tag).unwrap_or(Vec3::ZERO);
        let at = [
            pos.x.clamp(-3.000_051_2e7, 3.000_051_2e7),
            pos.y.clamp(-2.0e7, 2.0e7),
            pos.z.clamp(-3.000_051_2e7, 3.000_051_2e7),
        ];
        if from_command {
            let block = at.map(|v| v.floor() as i32);
            if !self.lightning_strike_allowed(
                lp,
                self.server.players.actor_uuid(),
                block,
                "command",
            ) {
                return None;
            }
        }
        Self::normalize_loaded_mob_tags(&mut tag);
        let id = self.take_entity_id();
        let (bolt, random, constructor_uuid) = Bolt::new(false);
        let kind = sunrise_sim::lan::track::settings::kind_by_name("minecraft:lightning_bolt")?;
        let Tag::Compound(fields) = &tag else {
            return None;
        };
        let base = EntityBase::new(
            EntityId::new(id)?,
            kind,
            constructor_uuid,
            Vec3::new(at[0], at[1], at[2]),
            DEFAULT_MAX_AIR,
        );
        let mut loaded = (base, ColdBase::with_random(random));
        EntityBaseCodec.read_base(fields, &mut loaded).ok()?;
        let (base, mut cold) = loaded;
        let uuid = base.uuid;
        if lp.common.lv.store.by_uuid(uuid_to_u128(uuid)).is_some() {
            return None;
        }
        super::entity_io::capture_unknown_on_load(&tag, LIGHTNING_BOLT_KEYS, &mut cold);
        let mut kept = Compound::new();
        if let Some(tags @ Tag::List(_)) = tag.get("Tags") {
            kept.insert("Tags".into(), tags.clone());
        }
        if let Some(data @ Tag::Compound(d)) = tag.get("data")
            && !d.is_empty()
        {
            kept.insert("data".into(), data.clone());
        }
        if let Some(team) = tag.get("Team") {
            kept.insert("Team".into(), team.clone());
        }
        self.remember(lp, id, Some(uuid), Tag::Compound(kept));
        let position = base.position();
        crate::game::server_side::entity_io::admit_loaded_body(
            self,
            lp,
            base,
            cold,
            Aabb::new(position, position),
            FamilyBody::for_kind(kind),
            &[],
            true,
            move |bodies, key| {
                bodies.bolts.insert(key, bolt);
            },
        )
    }
    pub(in crate::game) fn thunder_hit_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        bolt: u32,
        at: [f64; 3],
        state: &mut StrikeState,
    ) -> Vec<EntityView> {
        let strike = Aabb::new(
            Vec3::new(at[0] - 3.0, at[1] - 3.0, at[2] - 3.0),
            Vec3::new(at[0] + 3.0, at[1] + 9.0, at[2] + 3.0),
        );
        // Whether the box of an entity standing at `p` (half width `w`, height `h`) meets the strike box.
        let meets = move |p: [f64; 3], w: f64, h: f64| {
            strike.intersects(Aabb::new(
                Vec3::new(p[0] - w, p[1], p[2] - w),
                Vec3::new(p[0] + w, p[1] + h, p[2] + w),
            ))
        };
        let damage = Damage {
            kind: DamageKind::Generic,
            attacker: None,
            from: Some(at),
            direct: None,
            direct_on_fire: false,
            attacker_species: None,
        };
        let mut struck = Vec::new();
        let mut powered = Vec::new();
        let peaceful = self.common.ui.difficulty == 0;
        let hits = thunder_targets(lp, strike);
        for key in keys_of(&hits, Family::Mob) {
            let Some(base) = lp.common.lv.store.base(key).copied() else {
                continue;
            };
            let id = base.id.get();
            let Some(mob) = mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                .filter(|m| m.synced.alive())
            else {
                continue;
            };
            struck.push(self.mob_entity(lp, mob.mob, &base, mob.synced));
            // LivingConversionEvent.Pre: a canceled conversion leaves the mob to the lightning's fire and damage, as `super.thunderHit`.
            let outcome = match mob.mob.species() {
                Species::Pig if !peaceful => Some("minecraft:zombified_piglin"),
                Species::Villager if !peaceful => Some("minecraft:witch"),
                _ => None,
            };
            state.hit.push(id);
            if !self.lightning_may_strike(lp, id, bolt) {
                continue;
            }
            if let Some(outcome) = outcome
                && let Some(old) = lp.common.lv.bodies.mobs.get(key).cloned()
            {
                let params = sunrise_sim::mobs::conversion::Params {
                    keep_equipment: false,
                    preserve_can_pick_up_loot: old.species() == Species::Pig,
                };
                if self
                    .convert_to(lp, key, &old, outcome, params, false, |_, _lp, _| {})
                    .is_some()
                {
                    continue;
                }
            }
            let hit_dim = lp.common.lv.dim();
            let Some(mut base) = lp.common.lv.store.base(key).copied() else {
                continue;
            };
            let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
                continue;
            };
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            let mob_at = [base.position().x, base.position().y, base.position().z];
            match m.species() {
                Species::Mooshroom => {
                    if !state.converted.contains(&id) {
                        state.converted.push(id);
                        m.extra.variant = 1 - m.extra.variant.min(1);
                        self.server_play_sound(
                            "minecraft:entity.mooshroom.convert",
                            mob_at,
                            2.0,
                            1.0,
                        );
                    }
                    continue;
                }
                Species::Turtle => {
                    m.damage(
                        &mut base,
                        &mut synced,
                        crate::game::entity_server::damage_level_at!(hit_dim; lp;
                            self,
                            &sunrise_sim::health::NO_ATTACK,
                            no_push,
                            None
                        ),
                        f32::MAX,
                        damage,
                    );
                    self.settle_mob_row(lp, key, Some(&base), Some(&synced));
                    self.finish_mob_damage_at(lp, key);
                    continue;
                }
                Species::Creeper => {
                    m.extra.charged = true;
                    powered.push(id);
                }
                // CopperGolem.thunderHit (after Entity.thunderHit's fire and damage): once per bolt, an oxidized golem goes back one step and its weathering timer (or wax, -2) is reset to -1.
                Species::CopperGolem if !state.converted.contains(&id) => {
                    state.converted.push(id);
                    if m.extra.variant > 0 {
                        m.extra.vector[0] = -1.0;
                        m.extra.variant =
                            sunrise_sim::mobs::copper_golem::weather_previous(m.extra.variant);
                    }
                }
                _ => {}
            }
            // Entity.thunderHit: burning (8 seconds) and 5 lightning damage.
            if !m.mod_fire_immune {
                base.fire_ticks += 1;
                if base.fire_ticks == 0 {
                    m.ignite_for_ticks(&mut base, &mut synced, 160);
                }
            }

            m.damage(
                &mut base,
                &mut synced,
                crate::game::entity_server::damage_level_at!(hit_dim; lp;
                    self,
                    &sunrise_sim::health::NO_ATTACK,
                    no_push,
                    None
                ),
                5.0,
                damage,
            );
            self.settle_mob_row(lp, key, Some(&base), Some(&synced));
            self.finish_mob_damage_at(lp, key);
        }
        for entity in powered {
            self.native_creeper_power(lp, entity, [at[0], at[1], at[2]]);
        }
        // Cushion.thunderHit: a cushion whose box meets the strike box breaks and drops its item (the bolt is no player, so no creative spare).
        for key in keys_of(&hits, Family::Cushion).into_iter().rev() {
            let Some(id) = lp
                .common
                .lv
                .store
                .base(key)
                .filter(|b| !b.is_removed())
                .map(|b| b.id.get())
            else {
                continue;
            };
            if !self.lightning_may_strike(lp, id, bolt) {
                continue;
            }
            let last_id = self.server.next_entity;
            self.break_cushion(lp, key, false);
            let store = &lp.common.lv.store;
            state.spared.extend(
                lp.common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .filter_map(|(item, _)| store.base(item))
                    .map(|base| base.id.get())
                    .filter(|&item| item > last_id),
            );
        }
        // Vehicles, then orbs: `VehicleEntity.hurtServer` for 5 damage (x 10 over the 40 a vehicle takes) destroys them. Lightning is no fire source, so a TNT cart does not prime. `ExperienceOrb.hurtServer`: 5 damage off 5 health.
        let vehicles: Vec<(EntityKey, Family)> = hits
            .iter()
            .copied()
            .filter(|(_, family)| matches!(family, Family::Boat | Family::Cart | Family::Orb))
            .collect();
        for (key, family) in vehicles.into_iter().rev() {
            let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            let (id, type_key) = (base.id.get(), base.kind);
            if !self.lightning_may_strike(lp, id, bolt) {
                continue;
            }
            let source = sunrise_sim::health::HurtSource {
                damage_type: "minecraft:lightning_bolt",
                causing: bolt as i32,
                direct: bolt as i32,
                position: Some(at),
                direct_type: None,
            };
            let vanilla = self.saved_refuses_damage(lp, id, "minecraft:lightning_bolt", false);
            match family {
                Family::Boat => {
                    let kind = kind_spec(type_key).map_or("", |spec| spec.id);
                    if !self.native_nonliving_invulnerable(lp, id, kind, source, vanilla) {
                        self.hurt_boat(lp, key, 5.0, false);
                    }
                }
                Family::Cart => {
                    let kind = kind_spec(type_key).map_or("", |spec| spec.id);
                    if !self.native_nonliving_invulnerable(lp, id, kind, source, vanilla) {
                        self.hurt_cart(lp, key, 5.0, false, false, CartHit::default());
                    }
                }
                Family::Orb
                    if !self.native_nonliving_invulnerable(
                        lp,
                        id,
                        "minecraft:experience_orb",
                        source,
                        vanilla,
                    ) && lp
                        .common
                        .lv
                        .bodies
                        .orbs
                        .get_mut(key)
                        .is_some_and(|orb| orb.hurt(5.0)) =>
                {
                    self.discard_orb_body(lp, key, "killed");
                }
                _ => {}
            }
        }
        self.native_leaves_flush(lp);
        // Every player in the box, the server's players too (0.6 x 1.8).
        let strike_players = move |g: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
            if let Some(p) = lp.common.pl.player.as_ref().map(|p| p.position)
                && meets([p.x, p.y, p.z], 0.3, 1.8)
                && g.lightning_may_strike(lp, g.own_entity_id(lp) as u32, bolt)
            {
                if let Some(p) = lp.common.pl.player.as_mut()
                    && !p.mod_fire_immune
                {
                    p.fire_ticks += 1;
                    if p.fire_ticks == 0
                        && let Err(error) = p.ignite_for_ticks(160)
                    {
                        g.error = Some(error);
                    }
                }
                g.hurt_player_by(lp, "minecraft:lightning_bolt", 5.0);
            }
        };
        strike_players(self, lp);
        self.each_guest_hit(lp, strike_players);
        // Items run Entity.thunderHit, then the shared ItemEntity hurt path.
        for key in keys_of(&hits, Family::Item).into_iter().rev() {
            let Some(id) = lp
                .common
                .lv
                .store
                .base(key)
                .filter(|b| !b.is_removed())
                .map(|b| b.id.get())
            else {
                continue;
            };
            state.hit_items.push(id);
            if !self.lightning_may_strike(lp, id, bolt) {
                continue;
            }
            if lp.common.lv.bodies.items.get(key).is_none() {
                continue;
            }
            let fire_ticks = lp.common.lv.store.base(key).map_or(0, |b| b.fire_ticks) + 1;
            let fire_ticks = if fire_ticks == 0 { 160 } else { fire_ticks };
            self.edit_server(lp)
                .set_fire_ticks(ServerOccupant::Entity(key), fire_ticks);
            let Some(e) = lp.common.lv.bodies.items.get_mut(key) else {
                continue;
            };
            // Cushion spare stands in for vanilla's invulnerableTime window.
            if e.age < 20 && state.spared.contains(&id) {
                continue;
            }
            self.hurt_item_entity(
                lp,
                id,
                5.0,
                "minecraft:lightning_bolt",
                Some(Target::Bolt(bolt)),
                None,
                Some(at),
            );
        }
        self.native_leaves_flush(lp);
        struck
    }
    /// `ServerChunkCache.tickSpawningChunk`: one `tickThunder` roll per spawning chunk (within 128 blocks of a player) that is in entity ticking range.
    pub(in crate::game::server_side) fn tick_thunder(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        // isRaining (rain level > 0.2) and isThundering (> 0.9) both need Level.canHaveWeather: sky light, no ceiling and not the End.
        let (rain, thunder) = lp.common.lv.world.weather.levels(1.0);
        let weather = lp.common.lv.world.shape.sky_light
            && !lp.common.lv.world.shape.has_ceiling
            && lp.common.lv.dim() != super::Dim::End;
        if rain <= 0.2 || thunder <= 0.9 || !weather || self.server.world_debug {
            return;
        }
        let mut scratch = std::mem::take(&mut lp.lv.spawn_scratch);
        let players = self.with_level_players(lp, std::mem::take);
        self.spawning_chunks(lp, &players, &mut scratch);
        let levels = lp.lv.chunk_ticking.tickets.levels();
        scratch
            .candidates
            .retain(|&(x, z)| levels.random_ticking(x, z));
        for (cx, cz) in scratch.candidates.drain(..) {
            if lp
                .common
                .lv
                .world
                .random
                .get_mut()
                .next_int_bound(100_000)
                .unwrap_or(1)
                != 0
            {
                continue;
            }
            // getBlockRandomPos(minX, 0, minZ, 15)
            let (x, z) = thunder_strike_column(&mut lp.common.lv.block_ticks, cx, cz);
            let Some(pos) = self.lightning_target(lp, x, z) else {
                continue;
            };
            let p = BlockPos::new(pos[0], pos[1], pos[2]);
            if !self.with_level(lp, |b, level, _| b.is_raining_at(level, p)) {
                continue;
            }
            // Skeleton trap: the local effective difficulty / 100 (`getCurrentDifficultyAt(pos)`).
            let difficulty = f64::from(
                self.common
                    .local_difficulty(
                        &lp.common,
                        [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
                    )
                    .effective,
            );
            let below = &self
                .common
                .res
                .facts()
                .get(lp.common.lv.world.block(pos[0], pos[1] - 1, pos[2]))
                .name;
            let trap = self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MOBS)
                && lp.common.lv.world.random.get_mut().next_double() < difficulty * 0.01
                && !below.ends_with("lightning_rod");
            if !self.lightning_strike_allowed(lp, None, pos, "weather") {
                continue;
            }
            if trap {
                let at = [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])];
                // ServerLevel.tickChunk: a trap horse waits for a player.
                if let Some(id) = self.spawn_mob_raw(lp, "minecraft:skeleton_horse", at, false)
                    && let Some(key) = self.mob_key_by_id(lp, id)
                {
                    if let Some(h) = lp.common.lv.bodies.mobs.get_mut(key) {
                        h.extra.trap = true;
                        h.extra.age = 0;
                    }
                    self.lan_add_joined(lp, key);
                }
            }
            let at = [
                f64::from(pos[0]) + 0.5,
                f64::from(pos[1]),
                f64::from(pos[2]) + 0.5,
            ];
            self.spawn_bolt(lp, at, trap);
        }
        lp.lv.spawn_scratch = scratch;
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

#[cfg(test)]
mod fire_radius_tests {
    use crate::game::native_entity_refs::tests::with_game;
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_core::random::{EntityRandom, LegacyRandom, RandomSource};

    /// `LightningBolt.spawnFire` places nothing, and draws no extra sources, unless `canSpreadFireAround` passes at the bolt (#11376).
    #[test]
    #[ignore = "daily"]
    fn a_bolt_away_from_players_starts_no_fire() {
        use sunrise_game_data::gamerules::Value;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                let air = game.res.facts().air;
                lp.common.lv.world.set(8, 64, 8, stone).unwrap();
                let bolt = [8.5, 65.0, 8.5];
                // (radius, player's x): fires expected at the strike.
                for (radius, player_x, fires) in [
                    (128, 12.5, true),
                    (1, 12.5, false),
                    (0, 8.5, false),
                    (-1, 1000.0, true),
                ] {
                    lp.common.lv.world.set(8, 65, 8, air).unwrap();
                    game.ui
                        .rules
                        .set("fire_spread_radius_around_player", Value::Int(radius));
                    let console_body = Box::new(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(player_x, 65.0, 8.5),
                    ));
                    game.with_console_body(lp, console_body, |game, lp| {
                        let random = lp.common.lv.world.random.get().clone();
                        let mut bolt_random = EntityRandom::own(LegacyRandom::new(0));
                        let set = game.bolt_fire(lp, bolt, 4, &mut bolt_random);
                        let burning = lp.common.lv.world.block(8, 65, 8) != air;
                        assert_eq!((set > 0, burning), (fires, fires), "radius {radius}");
                        if !fires {
                            // Neither the bolt nor level RNG draws when fire is disallowed.
                            assert_eq!(bolt_random.next_long(), LegacyRandom::new(0).next_long());
                            let mut before = random;
                            assert_eq!(
                                lp.common.lv.world.random.get_mut().next_long(),
                                before.next_long()
                            );
                        }
                    })
                }
            })
        });
    }
}

#[cfg(test)]
mod strike_tests {
    use super::*;
    use mod_api::ServerHost;
    use std::sync::Arc;
    use sunrise_sim::mobs::Mob;

    /// Spares the entity whose id it holds, and logs each (entity, bolt) asked.
    pub(in crate::game) struct Spare(
        pub(in crate::game) u32,
        pub(in crate::game) Arc<std::sync::Mutex<Vec<(u32, u32)>>>,
    );
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Spare {
        fn entity_struck_by_lightning(
            &self,
            _: &mut dyn ServerHost,
            e: &mut mod_api::EntityStruckByLightningEvent,
        ) -> mod_api::Flow {
            self.1
                .lock()
                .unwrap()
                .push((e.entity.id().get(), e.bolt.id().get()));
            if e.entity.id().get() == self.0 {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
    }

    #[test]
    fn viewer_box_reaches_15_around_and_down_and_21_up() {
        let bolt = [0.0, 64.0, 0.0];
        assert!(in_viewer_box(bolt, [15.0, 49.0, -15.0]));
        assert!(in_viewer_box(bolt, [0.0, 85.0, 0.0]));
        assert!(!in_viewer_box(bolt, [0.0, 85.5, 0.0]));
        assert!(!in_viewer_box(bolt, [0.0, 48.5, 0.0]));
        assert!(!in_viewer_box(bolt, [15.5, 64.0, 0.0]));
    }
    /// `ServerLevel.tickThunder` picks its strike column from `Level.randValue` (`Ticks::block_random_pos`), using bits `2..=5` for X and `10..=13` for Z rather than drawing from `Level.random`.
    #[test]
    fn thunder_strike_column_uses_block_random_pos_lcg_bits() {
        let mut ticks = Ticks::new(12345);
        let mut expected_lcg = 12345i32;
        for (cx, cz) in [(0, 0), (-3, 5), (12, -8)] {
            expected_lcg = expected_lcg.wrapping_mul(3).wrapping_add(1_013_904_223);
            let r = expected_lcg >> 2;
            let expected = (cx * 16 + (r & 15), cz * 16 + ((r >> 8) & 15));
            assert_eq!(thunder_strike_column(&mut ticks, cx, cz), expected);
        }
    }
    /// `EntityStruckByLightningEvent`: each struck pig is asked with the bolt; the spared one stays a pig, the other becomes a zombified piglin, and both still count as hit.
    #[test]
    #[ignore = "daily"]
    fn a_mod_spares_one_pig_from_the_bolt() {
        let heard = Arc::default();
        let (spared, struck) = (900, 901);
        let mods = vec![mod_api::ModEntry::new(
            "spare",
            Box::new(Spare(spared, Arc::clone(&heard))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    game.ui.difficulty = 2;
                    let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                    for (id, x) in [(spared, 0.0), (struck, 1.0)] {
                        let mob = Mob::new(pig.clone(), 0.0);
                        let base = EntityBase::new(
                            EntityId::new(id).unwrap(),
                            mob.kind.type_key,
                            [0, 0, 0, id as i32],
                            Vec3::new(x, 64.0, 0.0),
                            DEFAULT_MAX_AIR,
                        );
                        game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    }
                    let mut bolt = Bolt::struck_at();
                    game.thunder_hit(lp, 77, [0.5, 64.0, 0.5], &mut bolt);
                    fn live_mob(
                        lp: &crate::game::server_side::ServerTurn,
                        id: u32,
                    ) -> Option<(&Mob, &EntityBase)> {
                        let key = entity_key(lp, id)?;
                        let base = lp.common.lv.store.base(key).filter(|b| !b.is_removed())?;
                        let m = lp.common.lv.bodies.mobs.get(key)?;
                        Some((m, base))
                    }
                    assert_eq!(
                        live_mob(lp, spared).map(|(m, _)| m.species()),
                        Some(Species::Pig)
                    );
                    assert_eq!(
                        live_mob(lp, struck).map(|(m, _)| m.species()),
                        None,
                        "converted"
                    );
                    assert!(live_mob(lp, spared).unwrap().1.fire_ticks <= 0, "no fire");
                    let mut heard = heard.lock().unwrap().clone();
                    heard.sort();
                    assert_eq!(heard, [(spared, 77), (struck, 77)]);
                    bolt.strike.hit.sort();
                    assert_eq!(bolt.strike.hit, [spared, struck]);
                })
            });
        });
    }
}
