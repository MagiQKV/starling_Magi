//! Wind charges: the item a player throws (`WindChargeItem`), the charges
//! breezes shoot, and the burst they make (`ServerExplosion` with
//! `TRIGGER_BLOCK`: no damage, only knockback and the blocks that react).
use super::entity::{Blast, Entity as _, with_entity, with_entity_mut};
use crate::game::ServerGame;
use crate::game::server_side::entity_server::for_each_entity_mut;
use std::collections::BTreeSet;
use sunrise_core::{
    geometry::{Direction, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::LevelShape;
use sunrise_sim::advancements::EntityView;
use sunrise_sim::join_seq::Joined as _;
use sunrise_sim::{
    mobs::{Damage, DamageKind, Species, Who},
    projectiles::{Hit, Projectile, ProjectileKind},
};
use sunrise_world::level::{PlayerContext, classes::Class};

/// `WindCharge.RADIUS` and the knockback multiplier of its damage calculator.
pub(in crate::game) const PLAYER_RADIUS: f32 = 1.2;
pub(in crate::game) const PLAYER_KNOCKBACK: f32 = 1.22;
/// `BreezeWindCharge.RADIUS`.
pub(in crate::game) const BREEZE_RADIUS: f32 = 3.0;

/// The wind charges that met a boat or a minecart in a tick's projectile pass,
/// as they were before it: one whose vehicle an earlier charge of the tick
/// breaks ticks again without it (`Game::broken_vehicle_retick`).
pub(in crate::game) struct VehicleWinds {
    pub(in crate::game) vehicles: Vec<u32>,
    pub(in crate::game) before: Vec<Projectile>,
}
impl VehicleWinds {
    /// `p` before its tick, when it may come to need a second one.
    pub(in crate::game::server_side) fn before(&self, p: &Projectile) -> Option<Projectile> {
        let wind = matches!(
            p.kind,
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
        );
        (wind && p.guest.is_none() && !self.vehicles.is_empty()).then(|| p.clone())
    }
    /// Keeps `before` when the tick's `hit` is a boat or a minecart.
    pub(in crate::game::server_side) fn met(
        &mut self,
        before: Option<Projectile>,
        hit: Hit,
    ) -> bool {
        if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
            && self.vehicles.contains(&id)
            && let Some(before) = before
        {
            self.before.push(before);
            return true;
        }
        false
    }

    pub(in crate::game) fn take(&mut self, id: u32, hit: Hit) -> Option<Projectile> {
        if !matches!(
            hit,
            Hit::Entity {
                who: Who::Mob(_),
                ..
            }
        ) {
            return None;
        }
        let i = self.before.iter().position(|w| w.core.id == id)?;
        Some(self.before.swap_remove(i))
    }
}

/// A burst `wind_burst` puts off until a guest's turn is over.
pub(in crate::game) struct Burst {
    pub(in crate::game) center: [f64; 3],
    pub(in crate::game) radius: f32,
    pub(in crate::game) multiplier: f32,
    pub(in crate::game) src: Source,
}
/// The burst's sound: the breeze's own for its charges and for a Wind Charged
/// mob's death, the player's charge's for a wind charge and a mace's Wind Burst.
pub(in crate::game) const BREEZE_BURST: &str = "minecraft:entity.breeze.wind_burst";
pub(in crate::game) const WIND_CHARGE_BURST: &str = "minecraft:entity.wind_charge.wind_burst";

/// What set a burst off, as much of `ServerExplosion`'s source as the burst
/// reads: the sound `ServerLevel.explode` was given, whether the source is a
/// breeze's charge (`canTriggerBlocks` needs mob griefing for that one alone),
/// whether it is a wind charge (`ServerPlayer.onExplosionHit`'s fall), whether
/// a mob is the indirect source (`VehicleEntity.ignoreExplosion`), and whether
/// the source is silent (`ServerLevel.explode`'s `playSound`).
#[derive(Clone, Copy)]
pub struct Source {
    pub(in crate::game) sound: &'static str,
    pub(in crate::game) breeze: bool,
    pub(in crate::game) wind_charge: bool,
    pub(in crate::game) mob: bool,
    pub(in crate::game) silent: bool,
    pub(in crate::game) cause: BurstCause,
}
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::game) struct BurstCause {
    pub source: Option<u32>,
    pub owner: Option<u32>,
}

impl Source {
    pub(in crate::game::server_side) fn with_cause(self, cause: BurstCause) -> Self {
        Self { cause, ..self }
    }
    /// `WindCharge.explode` and `BreezeWindCharge.explode`: the charge itself
    /// is the source, and a breeze's charge's indirect source is its breeze.
    pub(in crate::game::server_side) fn charge(breeze: bool, silent: bool) -> Self {
        Self {
            sound: if breeze {
                BREEZE_BURST
            } else {
                WIND_CHARGE_BURST
            },
            breeze,
            wind_charge: !breeze,
            mob: breeze,
            silent,
            cause: BurstCause {
                source: None,
                owner: None,
            },
        }
    }
    /// `WindChargedMobEffect.onMobRemoved`: the dying mob is the source, so it
    /// makes the breeze's sound while its blocks react whatever mob griefing
    /// says and vehicles stay put when it is off; a `Silent` mob's is mute.
    pub(in crate::game::server_side) fn wind_charged(player: bool, silent: bool) -> Self {
        Self {
            sound: BREEZE_BURST,
            breeze: false,
            wind_charge: false,
            mob: !player,
            silent,
            cause: BurstCause {
                source: None,
                owner: None,
            },
        }
    }
    /// The `minecraft:explode` of the Wind Burst enchantment: the attacker is
    /// the source, so it makes the wind charge's sound and its blocks react.
    pub const WIND_BURST: Self = Self {
        sound: WIND_CHARGE_BURST,
        breeze: false,
        wind_charge: false,
        mob: false,
        silent: false,
        cause: BurstCause {
            source: None,
            owner: None,
        },
    };
}
/// Whether a wind push must wait for the entity's own tick: it joined before
/// the charge (`id` below the charge's), so vanilla has ticked it already this
/// game tick, and its kind ticks after the projectiles here.
pub(in crate::game::server_side) fn push_waits_for_tick<T: PartialOrd>(
    ticks_after_projectiles: bool,
    joined: T,
    charge: Option<T>,
) -> bool {
    ticks_after_projectiles && charge.is_some_and(|c| joined < c)
}
/// `Projectile.deflect(REVERSE, entity, owner, false, 1.0)` of a breeze's
/// deflection, through the one engine path (`Projectile::deflect`). The turn's
/// float comes from the projectile's random. The owner stays; a hurting
/// projectile's acceleration power halves (`onDeflection`).
pub(in crate::game::server_side) fn reverse(p: &mut Projectile) {
    let owner = (p.owner, p.owner_uuid, p.guest);
    p.deflect(
        sunrise_sim::projectiles::Turn::Reverse,
        [1.0; 3],
        owner,
        false,
    );
}
/// `AbstractWindCharge.tick`: a charge whose block Y is above the level's
/// `getMaxY() + 30` bursts where it is, whatever it would have met. `shape`
/// is the level's own height, not the chunks' widened column
/// (`LevelShape::max_y` is `getMaxY() + 1`), and `getBlockY` is
/// `floor(y)`, so `floor(y) > getMaxY() + 30` is `y >= max_y + 30`.
pub fn above_the_top(shape: LevelShape, y: f64) -> bool {
    y >= f64::from(shape.max_y() + 30)
}
/// Whether a block reacts to a wind charge's burst by being used.
pub(in crate::game::server_side) fn triggers(name: &str) -> bool {
    let n = name.trim_start_matches("minecraft:");
    // Doors and trapdoors open unless iron; buttons, levers and bells react.
    (n.ends_with("_door") || n.ends_with("_trapdoor")) && !n.starts_with("iron_")
        || n.ends_with("_button")
        || n == "lever"
        || n == "bell"
}
impl ServerGame<'_> {
    /// `WindChargeItem.use`.
    pub(in crate::game) fn throw_wind_charge(&mut self, stack: &ItemStack) -> Result<bool> {
        let (Some(eye), Some(p)) = (self.common.eye_position(), self.common.player.as_ref()) else {
            return Ok(false);
        };
        let (on_ground, pos) = (p.ground.on_ground, p.position);
        let velocity = self.known_player_movement();
        let start = Vec3::new(pos.x, eye[1], pos.z);
        let mut proj = Projectile::new(ProjectileKind::WindCharge, start, Some(Who::Player));
        proj.shoot_from_rotation(
            self.common.pitch,
            self.common.yaw,
            0.0,
            1.5,
            1.0,
            velocity,
            on_ground,
        );
        self.spawn_projectile(proj, stack);
        let pitch = 0.4 / (self.common.world.random.next_float() * 0.4 + 0.8);
        self.server_play_sound("minecraft:entity.wind_charge.throw", eye, 0.5, pitch);
        self.award_stat("used", "minecraft:wind_charge", 1);
        self.swing_arm();
        if !self.common.creative
            && let Some(s) = self.common.held_mut().as_mut()
        {
            s.count -= 1;
            if s.count == 0 {
                *self.common.held_mut() = None;
            }
        }
        Ok(true)
    }

    /// `Player.itemAttackInteraction` applies trigger-only held-item effects
    /// after an EnderDragonPart is successfully hit.
    pub(in crate::game::server_side) fn post_attack_dragon_burst(&mut self) {
        if let Some(id) = self.common.entities.dragon.as_ref().map(|dragon| dragon.id) {
            let held = self.common.held().cloned();
            let motion = self
                .common
                .player
                .as_ref()
                .map_or((0.0, false), |p| (p.fall_distance, p.fall_flying));
            let damage_type = self.stack_melee_damage_type(held.as_ref(), motion, true);
            self.post_player_melee(id, "minecraft:ender_dragon", &damage_type, held.as_ref());
        }
    }

    /// `ServerExplosion.hurtEntities` knockback for a trigger-only blast such
    /// as Wind Burst. The dragon is not in the normal entity lists, but its
    /// body still receives the blast impulse (without taking damage).
    pub(in crate::game::server_side) fn wind_burst_knockback(
        &mut self,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        blocks: &[[i32; 3]],
    ) {
        let Some(d) = self
            .common
            .entities
            .dragon
            .as_ref()
            .filter(|d| self.server.combat.0.visits(d.id))
        else {
            return;
        };
        let whole = d.whole_box();
        let (lo, hi) = (whole.min_position(), whole.max_position());
        let exposure = self.seen_percent(center, [lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
        let Some((id, mut push)) = self
            .common
            .entities
            .dragon
            .as_ref()
            .and_then(|d| Some((d.id, d.explosion_knockback(center, radius, exposure)?)))
        else {
            return;
        };
        for component in &mut push {
            *component *= f64::from(multiplier);
        }
        self.native_explosion_knockback(self.common.dim.id(), center, blocks, Some(id), &mut push);
        if let Some(d) = self.common.entities.dragon.as_mut() {
            d.velocity = Vec3::new(
                d.velocity.x + push[0],
                d.velocity.y + push[1],
                d.velocity.z + push[2],
            );
        }
    }

    /// A wind charge meeting an entity or a block (or flying too high).
    pub fn wind_charge_hit(&mut self, p: &Projectile, hit: Hit) -> Result<()> {
        let breeze = p.kind == ProjectileKind::BreezeWindCharge;
        let (radius, knockback) = if breeze {
            (BREEZE_RADIUS, 1.0)
        } else {
            (PLAYER_RADIUS, PLAYER_KNOCKBACK)
        };
        let center = match hit {
            Hit::Entity { who, at } => {
                self.remember_projectile_target(p, who);
                self.wind_charge_damage(p, who);
                [at.x, at.y, at.z]
            }
            // onHitBlock: a quarter of a block out along the face.
            Hit::Block { at, face, .. } => [
                at.x + f64::from(face[0]) * 0.25,
                at.y + f64::from(face[1]) * 0.25,
                at.z + f64::from(face[2]) * 0.25,
            ],
            Hit::None => return Ok(()),
        };
        // The charge owner is the indirect source of the explosion.
        let owner = match p.owner {
            Some(Who::Player) => Some(self.own_entity_id() as u32),
            Some(Who::Mob(id)) => self
                .common
                .entities
                .mobs
                .iter()
                .any(|m| m.core.id == id)
                .then_some(id),
            None => None,
        };
        let cause = BurstCause {
            source: Some(p.core.id),
            owner,
        };
        self.server.wind_source = Some(p.join_seq());
        let silent = self.entity_silent(p.core.id);
        let burst = self.wind_burst(
            center,
            radius,
            knockback,
            Source {
                cause,
                ..Source::charge(breeze, silent)
            },
        );
        self.server.wind_source = None;
        // Projectile.onHit posts PROJECTILE_LAND after onHitEntity/onHitBlock (not above top).
        match hit {
            Hit::Entity { at, .. } => {
                self.projectile_landed_event(p.core.id, p.owner, [at.x, at.y, at.z]);
            }
            Hit::Block { pos, face, .. } if face != [0; 3] => {
                self.projectile_block_landed_event(p.core.id, p.owner, pos);
            }
            _ => {}
        }
        burst
    }
    /// The boats and minecarts of this tick's projectile pass.
    pub(in crate::game::server_side) fn vehicle_winds(&self) -> VehicleWinds {
        VehicleWinds {
            vehicles: (self.common.entities.boats.iter().map(|b| b.core.id))
                .chain(self.common.entities.carts.iter().map(|c| c.core.id))
                .collect(),
            before: Vec::new(),
        }
    }
    /// A wind charge lost its vehicle to gameplay, not a listener's transactional
    /// discard, which leaves the vehicle row in place until commit.
    pub(in crate::game) fn wind_vehicle_broken(&self, hit: Hit) -> bool {
        matches!(hit, Hit::Entity { who: Who::Mob(id), .. }
            if !self.entities.boats.iter().any(|b| b.core.id == id) && !self.entities.carts.iter().any(|c| c.core.id == id))
    }

    /// AbstractWindCharge bursts above the world's top without hitting anything.
    pub(in crate::game) fn wind_ceiling_contact(&self, p: &Projectile) -> Option<Hit> {
        above_the_top(self.common.world.shape, p.core.position.y).then_some(Hit::Block {
            pos: [0; 3],
            at: p.core.position,
            face: [0; 3],
        })
    }

    /// The hit to resolve for `p`. Vanilla ticks its entities one after the
    /// other, so a wind charge never meets a boat or a minecart that an earlier
    /// charge of the same tick broke (`Entity.canBeHitByProjectile`: alive):
    /// it flies on to the next one in its way, or past. Here the tick's hits
    /// were all found first, so the saved charge ticks again now, without the
    /// broken vehicle. Leave publication and handling to the caller.
    pub(in crate::game) fn broken_vehicle_retick(
        &self,
        mut again: Projectile,
    ) -> (Projectile, bool, Hit) {
        let include_guests =
            again.owner != Some(Who::Player) || super::lan_pvp::meets_players(&again.kind);
        let query = sunrise_gameplay_common::game::creatures::projectile_targets::TargetQuery::for_projectile(&again, include_guests);
        let (keep, hit) = {
            let live = self.live_proj_world(query, &[]);
            again.tick(&live)
        };
        // The first run of this tick already gave these.
        again.take_shoot_event();
        again.bubble_surfaces.clear();
        (again, keep, hit)
    }
    /// `AbstractWindCharge.onHitEntity`: one point of damage.
    pub(in crate::game::server_side) fn wind_charge_damage(&mut self, p: &Projectile, who: Who) {
        let owner_breeze = matches!(p.owner, Some(Who::Mob(id))
            if self.entities.mobs.iter().any(|m| m.core.id == id && m.species() == Species::Breeze));
        match who {
            Who::Player => {
                if self.mob_hits_player(
                    1.0,
                    [p.previous.x, p.previous.y, p.previous.z],
                    "minecraft:wind_charge",
                ) {
                    self.shot_post_attack(p, who, "minecraft:wind_charge");
                }
            }
            // An ender dragon part takes the point of damage too; a crystal is
            // not hit (`AbstractWindCharge.canHitEntity`).
            Who::Mob(id) if id >= sunrise_gameplay_common::game::dragon_common::SPECIAL => {
                if id < sunrise_gameplay_common::game::dragon_common::SPECIAL + 8 {
                    let owner = self.resolved_projectile_owner(p.owner, p.guest);
                    let hit = |game: &mut Self| {
                        game.hit_special_full(
                            id,
                            1.0,
                            owner,
                            p.guest,
                            DamageKind::WindCharge,
                            Some("minecraft:wind_charge"),
                            Some(super::dragon::DirectHit::from_projectile(p)),
                        );
                    };
                    if mod_api::__private::enabled_listened(mod_api::HookId::LivingDeath)
                        && self.server.combat.0.attack().projectile != Some(p.core.id as i32)
                    {
                        let attack = self.projectile_attack(p);
                        self.with_attack(attack, hit);
                    } else {
                        hit(self);
                    }
                }
            }
            // Non-mob pickable target (stand, painting, frame, knot, cushion, vehicle, falling block).
            Who::Mob(id) if !self.common.entities.mobs.iter().any(|m| m.core.id == id) => {
                let info = sunrise_gameplay_common::game::creatures::projectile_targets::ProjectileHitInfo::from_projectile(
                    p,
                    "minecraft:wind_charge",
                    1.0,
                    None,
                );
                let _ = self.projectile_hurts_non_mob(&info, id);
            }
            Who::Mob(id) => {
                // AbstractWindCharge.onHitEntity: `damageSources().windCharge`
                // (`minecraft:wind_charge`, whose message id is `mob`).
                let source = Damage {
                    kind: DamageKind::WindCharge,
                    attacker: p.owner,
                    from: Some([p.previous.x, p.previous.y, p.previous.z]),
                    direct: Some(p.entity_type()),
                    direct_on_fire: false,
                    attacker_species: owner_breeze
                        .then_some(sunrise_sim::mobs::species::vanilla_id(Species::Breeze)),
                };
                let Some(index) = self.common.mob_index.find(&self.common.entities.mobs, id) else {
                    return;
                };
                let m = &self.common.entities.mobs[index];
                // Breeze.isInvulnerableTo: its own kind's charges. A refused hit does
                // not get kill credit, but `wind_charge_hit` still makes the burst.
                if (owner_breeze && m.species() == Species::Breeze)
                    || sunrise_sim::mobs::wither::armor_refuses(m, &p.kind)
                {
                    return;
                }
                let plan = self.prepare_knockback_credit(
                    id as i32,
                    source.attacker,
                    self.server.combat.0.attack(),
                );
                // The hit's causing entity, lent to its listeners beside the victim.
                let causing = self.causer_id(source.attacker);
                let decision =
                    crate::game::server_side::entity_server::causer_decision!(self, causing);
                let mut credit = plan.lend(&mut self.server.last_hurt_by_player);
                let (victim, lend) = crate::game::server_side::entity_server::victim_and_causer!(
                    self, index, causing, decision
                );
                let hurt = victim.damage(
                    crate::game::server_side::entity_server::damage_level_of!(
                        self,
                        self.server.combat.0.attack(),
                        &mut credit,
                        lend
                    ),
                    1.0,
                    source,
                );
                let Some((index, hurt)) = self.complete_mob_hurt(index, hurt) else {
                    return;
                };
                if p.owner == Some(Who::Player) {
                    self.remember_mob_player_credit(id);
                }
                self.finish_mob_damage_at(index);
                self.settle_mob_hurt(id);
                if hurt {
                    self.shot_post_attack(p, who, "minecraft:wind_charge");
                }
            }
        }
    }
    /// The exploded positions: rays through everything but the blocks that
    /// stop wind (`blocks_wind_charge_explosions`).
    pub(in crate::game::server_side) fn wind_positions(
        &mut self,
        center: [f64; 3],
        radius: f32,
    ) -> Vec<[i32; 3]> {
        let stops = self
            .common
            .res
            .items()
            .block_tags
            .get("minecraft:blocks_wind_charge_explosions")
            .cloned()
            .unwrap_or_default();
        let (min_y, max_y) = (self.common.world.bottom_y(), self.common.world.top_y());
        let mut set: BTreeSet<[i32; 3]> = BTreeSet::new();
        for xx in 0..16 {
            for yy in 0..16 {
                for zz in 0..16 {
                    if !(xx == 0 || xx == 15 || yy == 0 || yy == 15 || zz == 0 || zz == 15) {
                        continue;
                    }
                    let mut d = [
                        f64::from(xx as f32 / 15.0 * 2.0 - 1.0),
                        f64::from(yy as f32 / 15.0 * 2.0 - 1.0),
                        f64::from(zz as f32 / 15.0 * 2.0 - 1.0),
                    ];
                    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                    for c in &mut d {
                        *c /= len;
                    }
                    let mut power = radius * (0.7 + self.common.world.random.next_float() * 0.6);
                    let mut at = center;
                    while power > 0.0 {
                        let pos = [
                            at[0].floor() as i32,
                            at[1].floor() as i32,
                            at[2].floor() as i32,
                        ];
                        if pos[1] < min_y || pos[1] >= max_y {
                            break;
                        }
                        let name = &self
                            .common
                            .res
                            .facts()
                            .get(self.common.world.block(pos[0], pos[1], pos[2]))
                            .name;
                        if stops.contains(&**name) {
                            power -= (3_600_000.0_f32 + 0.3) * 0.3;
                        }
                        if power > 0.0 {
                            set.insert(pos);
                        }
                        for i in 0..3 {
                            at[i] += d[i] * f64::from(0.3_f32);
                        }
                        power -= 0.225_000_01;
                    }
                }
            }
        }
        set.into_iter().collect()
    }
    /// `ServerExplosion.hurtEntities` for a calculator that damages nothing:
    /// knockback scaled by distance, exposure and the multiplier. Returns the
    /// guests it pushed and by how much (`hitPlayers`), which their clients
    /// apply from the burst's packet.
    pub(in crate::game::server_side) fn wind_knockback(
        &mut self,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        src: Source,
        blocks: &[[i32; 3]],
    ) -> Vec<(u32, [f64; 3])> {
        // ServerExplosion.shouldAffectBlocklikeEntities
        let blocklike = !src.breeze
            && !src.wind_charge
            && self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING);
        let diameter = f64::from(radius * 2.0);
        let distance = |p: [f64; 3]| {
            ((p[0] - center[0]).powi(2) + (p[1] - center[1]).powi(2) + (p[2] - center[2]).powi(2))
                .sqrt()
        };
        let direction = |origin: [f64; 3]| {
            let d = [
                origin[0] - center[0],
                origin[1] - center[1],
                origin[2] - center[2],
            ];
            let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if l < 1.0e-5 {
                [0.0; 3]
            } else {
                [d[0] / l, d[1] / l, d[2] / l]
            }
        };
        // The player, then every other player in the level (LAN guests),
        // each swapped in as the player. In a guest's turn (a mace's wind
        // burst) the player is that guest.
        let own = if self
            .server
            .lan_acting_entity
            .is_some_and(|id| !self.server.combat.0.visits(id))
        {
            None
        } else {
            self.wind_push_player(center, radius, multiplier, src, blocks)
        };
        let mut pushed: Vec<_> = self.server.lan_acting.zip(own).into_iter().collect();
        if let Some(host) = self.server.lan.as_ref() {
            let combat = &self.server.combat.0;
            let guests: Vec<u32> = host
                .hub
                .guests
                .iter()
                .filter(|g| host.hub.here(g) && g.loaded && !g.dead)
                .filter(|g| u32::try_from(g.entity_id).map_or(true, |id| combat.visits(id)))
                .map(|g| g.conn)
                .collect();
            for conn in guests {
                let push = self.as_guest(conn, |g| {
                    g.wind_push_player(center, radius, multiplier, src, blocks)
                });
                if let Some(Some(push)) = push {
                    pushed.push((conn, push));
                }
            }
        }
        let multiplier = f64::from(multiplier);
        // Every other entity takes `Entity.pushFromExplosion` alike: its
        // distance is from its feet, its direction from its eyes. A kind sits
        // out where its `ignoreExplosion` says (items and visible stands for a
        // charge, vehicles for a mob's burst with mob griefing off). When a
        // listening `explosion_detonate` left a list, walk that list in order;
        // otherwise enumerate storages directly.
        let burst = Blast {
            vehicles_ignore: src.mob
                && !self
                    .common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING),
            items_ignore: !blocklike,
            spared: None,
        };
        let source = self.server.wind_source;
        let (done, late_from) = (self.server.ordered.done, self.server.ordered.late_from);
        let mut cursor = self.entity_id_cursor();
        let mut listed_at = 0;
        let mut late = Vec::new();
        loop {
            let next = if let Some(list) = self.server.combat.0.blast_hit_list.as_ref() {
                let Some(&id) = list.get(listed_at) else {
                    break;
                };
                listed_at += 1;
                self.blast_handle(id).map(|handle| (id, handle))
            } else {
                let Some(next) = self.next_entity_id(&mut cursor) else {
                    break;
                };
                Some(next)
            };
            let Some((entity, handle)) = next else {
                continue;
            };
            if with_entity!(self, handle, e => e.is_removed())
                || with_entity!(self, handle, e => e.selector_target())
                    .is_some_and(|target| self.target_removed(&target))
            {
                continue;
            }
            if !self.server.combat.0.visits(entity) {
                continue;
            }
            let computed = with_entity!(self, handle, e => {
                if e.ignores_explosion(&burst) || !e.pushed_by_wind() {
                    None
                } else {
                    let feet = e.position();
                    let feet = [feet.x, feet.y, feet.z];
                    let dist = distance(feet) / diameter;
                    if dist > 1.0 {
                        None
                    } else {
                        let b = e.explosion_box();
                        let (lo, hi) = (b.min_position(), b.max_position());
                        let eye_h = e.explosion_eye_height();
                        let joined = e.join_seq();
                        let waiting = e.ticks_after_projectiles()
                            && (done.is_none_or(|d| joined > d)
                                || (joined >= late_from && e.waits_for_spawn_packet()));
                        Some((
                            feet,
                            dist,
                            [lo.x, lo.y, lo.z],
                            [hi.x, hi.y, hi.z],
                            eye_h,
                            joined,
                            waiting,
                        ))
                    }
                }
            });
            let Some((feet, dist, lo, hi, eye_h, joined, waiting)) = computed else {
                continue;
            };
            let exposure = self.seen_percent(center, lo, hi);
            let power = (1.0 - dist) * f64::from(exposure) * multiplier;
            let dir = direction([feet[0], feet[1] + eye_h, feet[2]]);
            let mut push = [dir[0] * power, dir[1] * power, dir[2] * power];
            self.native_explosion_knockback(
                self.common.dim.id(),
                center,
                blocks,
                Some(entity),
                &mut push,
            );
            let push = Vec3::new(push[0], push[1], push[2]);
            // An orb can advance the early cursor past a TNT or falling block reserved for the late pass.
            if push_waits_for_tick(waiting, joined, source) {
                late.push((entity, push));
            } else if let Some(handle) = self.refresh_entity_handle(entity, handle) {
                with_entity_mut!(self, handle, e => e.push_from_explosion(push));
            }
        }
        self.server.late_wind_pushes.extend(late);
        pushed
    }
    /// The pushes `wind_knockback` held for entities that tick after the
    /// projectiles, applied once those entities have ticked.
    pub fn apply_late_wind_pushes(&mut self) {
        let late = std::mem::take(&mut self.server.late_wind_pushes);
        if late.is_empty() {
            return;
        }
        self.with_taken_entities(|_, entities| {
            for_each_entity_mut!(entities, entity => {
                // Every burst of the tick pushed it, one after the other.
                let id = entity.id();
                for (_, push) in late.iter().filter(|(pushed, _)| *pushed == id) {
                    entity.push_from_explosion(*push);
                }
            });
        });
    }
    /// `ServerExplosion.hurtEntities` for the player: the push, less
    /// explosion knockback resistance, and `ServerPlayer.onExplosionHit`.
    /// Returns the push for players eligible for the explosion packet.
    pub(in crate::game::server_side) fn wind_push_player(
        &mut self,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        src: Source,
        blocks: &[[i32; 3]],
    ) -> Option<[f64; 3]> {
        if self.common.spectator() {
            return None;
        }
        let resistance = self
            .common
            .player
            .as_mut()
            .and_then(|p| p.attribute("minecraft:explosion_knockback_resistance").ok())
            .unwrap_or(0.0);
        let creative = self.common.creative;
        let p = self.common.player.as_ref()?;
        let feet = [p.position.x, p.position.y, p.position.z];
        let dist = ((feet[0] - center[0]).powi(2)
            + (feet[1] - center[1]).powi(2)
            + (feet[2] - center[2]).powi(2))
        .sqrt()
            / f64::from(radius * 2.0);
        let flying = creative && p.flying;
        if dist > 1.0 {
            return None;
        }
        let w = f64::from(p.dimensions.width) / 2.0;
        let h = f64::from(p.dimensions.height);
        let eye = [
            feet[0] - center[0],
            feet[1] + f64::from(p.dimensions.eye_height) - center[1],
            feet[2] - center[2],
        ];
        let exposure = self.seen_percent(
            center,
            [feet[0] - w, feet[1], feet[2] - w],
            [feet[0] + w, feet[1] + h, feet[2] + w],
        );
        let power = (1.0 - dist) * f64::from(exposure) * f64::from(multiplier) * (1.0 - resistance);
        let l = (eye[0] * eye[0] + eye[1] * eye[1] + eye[2] * eye[2]).sqrt();
        let mut push = if l < 1.0e-5 {
            [0.0; 3]
        } else {
            eye.map(|d| d / l * power)
        };
        self.native_explosion_knockback(self.common.dim.id(), center, blocks, None, &mut push);
        let p = self.common.player.as_mut()?;
        p.velocity = Vec3::new(
            p.velocity.x + push[0],
            p.velocity.y + push[1],
            p.velocity.z + push[2],
        );
        // ServerPlayer.onExplosionHit: a wind charge's burst cancels the
        // fall; any other burst ends the grace of the last impulse.
        let at = p.position;
        p.impulse.set_ignore_fall_damage(src.wind_charge, Some(at));
        // The cause is the charge that burst (`ServerExplosion.source`); a mace's
        // burst has none.
        let cause = if src.wind_charge {
            Some("minecraft:wind_charge")
        } else if src.breeze {
            Some("minecraft:breeze_wind_charge")
        } else {
            None
        }
        .map(|kind| EntityView {
            kind: kind.into(),
            position: center,
            ..EntityView::default()
        });
        self.common.adv.marks.blast = Some(([at.x, at.y, at.z], cause));
        (!flying).then_some(push)
    }
    /// The burst: knockback, the blocks that react, the gust and the sound.
    pub fn wind_burst(
        &mut self,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        src: Source,
    ) -> Result<()> {
        // In a guest's turn (their charge landing, their mace's burst) the
        // host holds the other players (`as_guest`): the burst waits for the
        // turn to end so that it reaches every player, the guest too.
        if self.server.lan_acting.is_some() && self.server.lan.is_none() {
            self.server.wind_bursts.push(Burst {
                center,
                radius,
                multiplier,
                src,
            });
            return Ok(());
        }
        let cause = src.cause;
        if self.common.is_logical_server() {
            let entity = |id| {
                Some(mod_api::EntityRef::new(
                    self.common.native_lifecycle.epoch()?,
                    id,
                ))
            };
            let start = mod_api::ExplosionStart::from(mod_api::__private::built::ExplosionStart {
                dimension: self.common.dim.key(),
                center,
                radius,
                fire: false,
                interaction: mod_api::BlockInteraction::TriggerBlock,
                // `DamageSources.explosion(source, owner)`.
                damage_type: if cause.source.is_some() && cause.owner.is_some() {
                    "minecraft:player_explosion"
                } else {
                    "minecraft:explosion"
                },
                source: cause.source.and_then(entity),
                owner: cause.owner.and_then(entity),
            });
            if self.explosion_start_cancelled(&start) {
                return Ok(());
            }
        }
        // ServerExplosion.explode: the blast is heard first.
        let ctx = sunrise_level::sculk::Context::default();
        self.post_game_event("minecraft:explode", center, ctx);
        let mut targets = self.wind_positions(center, radius);
        // NeoForge ServerExplosion.hurtEntities posts Detonate for TRIGGER
        // explosions before knockback and block interaction, even when mob
        // griefing disables a breeze charge's block triggers.
        let outer = std::mem::take(&mut self.server.combat.0.blast_hit_list);
        let outer_ids = std::mem::take(&mut self.server.combat.0.blast_hit_ids);
        // The direct entity: the charge that burst (a breeze's or a thrown one), or for Wind
        // Burst the player who attacked, who deals the blast itself.
        let direct_kind = if src.breeze {
            "minecraft:breeze_wind_charge"
        } else if src.wind_charge {
            "minecraft:wind_charge"
        } else {
            "minecraft:player"
        };
        let outer_direct = std::mem::replace(
            &mut self.server.combat.0.explosion_direct,
            cause.source.map(|id| (id, direct_kind)),
        );
        if self.common.is_logical_server() {
            self.explosion_detonate(center, radius, &mut targets);
        }
        let pushed = self.wind_knockback(center, radius, multiplier, src, &targets);
        self.wind_burst_knockback(center, radius, multiplier, &targets);
        self.server.combat.0.blast_hit_list = outer;
        self.server.combat.0.blast_hit_ids = outer_ids;
        self.server.combat.0.explosion_direct = outer_direct;
        let block_count = targets.len();
        // Explosion.canTriggerBlocks: a breeze's charge needs mob griefing.
        if !src.breeze
            || self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
        {
            // Util.shuffle(list, level.random)
            for i in (2..=targets.len()).rev() {
                let swap = self
                    .common
                    .world
                    .random
                    .next_int_bound(i as i32)
                    .unwrap_or(0) as usize;
                targets.swap(i - 1, swap);
            }
            let dimension = self.common.dim.id();
            self.native_wind_burst(dimension, center, &mut targets);
            for pos in targets {
                self.wind_trigger_block(pos)?;
            }
        }
        // `ServerLevel.explode`'s `playSound`: a silent source's burst is mute,
        // and the pitch's two client draws only happen when it is heard.
        if !src.silent {
            let pitch = (1.0
                + (super::explosion::client_float() - super::explosion::client_float()) * 0.2)
                * 0.7;
            self.server_play_sound(src.sound, center, 4.0, pitch);
        }
        self.lan_wind_burst(center, radius, src.sound, block_count, &pushed);
        Ok(())
    }
    /// The bursts guests' turns put off.
    pub(in crate::game) fn flush_wind_bursts(&mut self) -> Result<()> {
        self.flush_smash_pushes();
        for b in std::mem::take(&mut self.server.wind_bursts) {
            self.wind_burst(b.center, b.radius, b.multiplier, b.src)?;
        }
        Ok(())
    }
    /// `ServerExplosion.interactWithBlocks` for a `TRIGGER_BLOCK` blast that
    /// is not a wind charge's burst (a mod's `ExplosionInteraction::Trigger`):
    /// the blocks, shuffled, react and none breaks. `canTriggerBlocks`: with a
    /// breeze's charge as the source they react only under mob griefing.
    pub fn explosion_trigger_blocks(&mut self, targets: &mut [[i32; 3]]) -> Result<()> {
        // Util.shuffle(list, level.random)
        for i in (2..=targets.len()).rev() {
            let swap = self
                .common
                .world
                .random
                .next_int_bound(i as i32)
                .unwrap_or(0) as usize;
            targets.swap(i - 1, swap);
        }
        let breeze = self.server.combat.0.explosion_source.is_some_and(|id| {
            self.common
                .entities
                .projectiles
                .iter()
                .any(|p| p.core.id == id && p.kind == ProjectileKind::BreezeWindCharge)
        });
        if breeze
            && !self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
        {
            return Ok(());
        }
        for &pos in targets.iter() {
            self.wind_trigger_block(pos)?;
        }
        Ok(())
    }
    /// `BlockBehaviour.onExplosionHit` for `TRIGGER_BLOCK`: doors, gates,
    /// buttons, levers and bells react as if used; candles go out.
    pub(in crate::game::server_side) fn wind_trigger_block(&mut self, pos: [i32; 3]) -> Result<()> {
        let state = self.common.world.block(pos[0], pos[1], pos[2]);
        // FenceGateBlock.onExplosionHit tests power and toggles the gate
        // without turning it towards anyone, as a click would.
        if self
            .common
            .res
            .behaviours()
            .data(state)
            .is(Class::FenceGate)
        {
            if self.with_level(|b, level, ticks| {
                b.fence_gate_exploded(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]))
            }) {
                self.server_process_level_events()?;
            }
            return Ok(());
        }
        let name = self.common.res.facts().get(state).name.clone();
        let prop = |game: &Self, key: &str| {
            game.pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get(key).cloned())
        };
        if name.ends_with("candle") || name.ends_with("candle_cake") {
            // AbstractCandleBlock.onExplosionHit: extinguish(null, ...), the
            // candle's own sound and a block-change game event (the smoke is a
            // client-level particle, which a server level never draws).
            self.with_level(|b, level, ticks| {
                b.extinguish_candle(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]))
            });
            self.server_process_level_events()?;
            return Ok(());
        }
        if !triggers(&name) {
            return Ok(());
        }
        // BellBlock.onExplosionHit: attemptToRing with no direction, so the bell
        // rings toward its facing, not the face the burst came from,
        // powered or not.
        if &*name == "minecraft:bell" {
            self.with_level(|b, level, ticks| {
                b.bell_attempt_to_ring(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]))
            });
            self.server_process_level_events()?;
            return Ok(());
        }
        // Doors react in their lower half only; powered ones and pressed
        // buttons stay as they are.
        if name.ends_with("_door") && prop(self, "half").as_deref() != Some("lower") {
            return Ok(());
        }
        if prop(self, "powered").as_deref() == Some("true") && &*name != "minecraft:lever" {
            return Ok(());
        }
        let at = Vec3::new(
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        );
        let player = PlayerContext {
            yaw: self.common.yaw,
            pitch: self.common.pitch,
            may_build: true,
            can_eat: false,
            game_master: false,
            respawn_point: None,
        };
        self.with_level(|b, level, ticks| {
            b.use_without_item(
                level,
                ticks,
                state,
                sunrise_core::geometry::BlockHit {
                    block: BlockPos::new(pos[0], pos[1], pos[2]),
                    direction: Direction::Up,
                    location: at,
                    inside: false,
                },
                player,
            )
        });
        self.server_process_level_events()?;
        Ok(())
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;

    #[test]
    fn a_burst_opens_wooden_doors_but_not_iron_ones() {
        assert!(triggers("minecraft:oak_door"));
        assert!(triggers("minecraft:copper_trapdoor"));
        assert!(!triggers("minecraft:iron_door"));
        assert!(!triggers("minecraft:iron_trapdoor"));
        assert!(triggers("minecraft:lever"));
        assert!(triggers("minecraft:stone_button"));
        assert!(triggers("minecraft:bell"));
        assert!(!triggers("minecraft:stone"));
    }
    /// ServerLevel ticks entities in join order: an orb, falling block or TNT that
    /// joined before the charge has moved by the time the charge bursts, so the
    /// push belongs to its next tick; one that joined after has not.
    #[test]
    fn a_push_waits_only_for_late_ticking_kinds_that_joined_before_the_charge() {
        use sunrise_gameplay_common::game::entity::Entity;
        assert!(push_waits_for_tick(true, 3, Some(7)));
        assert!(!push_waits_for_tick(true, 9, Some(7)), "joined after");
        assert!(!push_waits_for_tick(false, 3, Some(7)), "ticks before it");
        assert!(!push_waits_for_tick(true, 3, None), "not a charge's burst");
        let tnt = sunrise_gameplay_common::game::tnt_common::PrimedTnt {
            size_answer: None,
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            core: sunrise_sim::entity_core::EntityCore::new(1, Vec3::ZERO, Vec3::ZERO),
            previous: Vec3::ZERO,
            fuse: 80,
            ticks: 0,
            ground: Default::default(),
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            in_water: false,
            owner: None,
            guest: None,
            no_gravity: false,
            power: 4.0,
            used_portal: false,
            block_state: None,
        };
        assert!(Entity::ticks_after_projectiles(&tnt));
        let arrow = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None);
        assert!(!Entity::ticks_after_projectiles(&arrow));
    }

    #[test]
    fn a_deflected_projectile_turns_around_at_half_speed() {
        let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None);
        p.core.velocity = Vec3::new(2.0, -1.0, 0.0);
        reverse(&mut p);
        assert!((p.core.velocity.x + 1.0).abs() < 1e-9 && (p.core.velocity.y - 0.5).abs() < 1e-9);
        assert!((170.0..190.0).contains(&p.yaw));
    }
}
