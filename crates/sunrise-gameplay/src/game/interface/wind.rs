//! Wind charges: the item a player throws (`WindChargeItem`), the charges
//! breezes shoot, and the burst they make (`ServerExplosion` with
//! `TRIGGER_BLOCK`: no damage, only knockback and the blocks that react).
use crate::game::ServerGame;
use std::cmp::Ordering;
use sunrise_core::{
    geometry::{Aabb, Direction, Vec3},
    java_hash_map::JavaKey,
    java_hash_set::JavaHashSet,
    position::BlockPos,
    random::RandomSource,
};
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::entity::{Blast, Entity};
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::LevelShape;
use sunrise_sim::advancements::EntityView;
use sunrise_sim::{
    mobs::{Damage, DamageKind, Species, Who},
    projectiles::{Hit, Projectile, ProjectileKind},
    store::{
        base::EntityBase,
        key::EntityKey,
        occupant::ServerOccupant,
        query::{QueryControl, QueryHit, QueryRoute},
    },
};
use sunrise_world::level::{BlockData, PlayerContext, classes::Class};

/// `WindCharge.RADIUS` and the knockback multiplier of its damage calculator.
pub(in crate::game) const PLAYER_RADIUS: f32 = 1.2;
pub(in crate::game) const PLAYER_KNOCKBACK: f32 = 1.22;
/// `BreezeWindCharge.RADIUS`.
pub(in crate::game) const BREEZE_RADIUS: f32 = 3.0;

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
/// `Projectile.deflect(REVERSE, entity, owner, false, 1.0)` of a breeze's
/// deflection, through the one engine path (`Projectile::deflect`). The turn's
/// float comes from the projectile's random. The owner stays; a hurting
/// projectile's acceleration power halves (`onDeflection`).
pub(in crate::game::server_side) fn reverse(
    p: &mut Projectile,
    vel: &mut Vec3,
    random: &mut impl RandomSource,
) {
    let owner = (p.owner, p.owner_ref, p.guest);
    p.deflect(
        vel,
        random,
        sunrise_sim::projectiles::Turn::Reverse,
        [1.0; 3],
        owner,
        false,
    );
}
/// The wind rule of one stored body: its eye height and selector target, or none when the burst ignores or cannot push it.
fn wind_rule<E: Entity>(
    body: &E,
    base: &EntityBase,
    blast: &Blast,
) -> Option<(f64, Option<Target>)> {
    (!body.ignores_explosion(base, blast) && body.pushed_by_wind())
        .then(|| (body.explosion_eye_height(base), body.selector_target(base)))
}
/// `AbstractWindCharge.tick`: a charge whose block Y is above the level's
/// `getMaxY() + 30` bursts where it is, whatever it would have met. `shape`
/// is the level's own height, not the chunks' widened column
/// (`LevelShape::max_y` is `getMaxY() + 1`), and `getBlockY` is
/// `floor(y)`, so `floor(y) > getMaxY() + 30` is `y >= max_y + 30`.
pub fn above_the_top(shape: LevelShape, y: f64) -> bool {
    y >= f64::from(shape.max_y() + 30)
}
/// `BlockPos` with Java `Vec3i.hashCode` / `compareTo`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PosKey([i32; 3]);
impl JavaKey for PosKey {
    fn java_hash(&self) -> i32 {
        let [x, y, z] = self.0;
        y.wrapping_add(z.wrapping_mul(31))
            .wrapping_mul(31)
            .wrapping_add(x)
    }
    fn comparable_compare(&self, other: &Self) -> Option<Ordering> {
        let ([x, y, z], [ox, oy, oz]) = (self.0, other.0);
        Some(y.cmp(&oy).then(z.cmp(&oz)).then(x.cmp(&ox)))
    }
    fn tie_break(&self, _other: &Self) -> Ordering {
        Ordering::Less
    }
}
/// `onExplosionHit` for a wind charge: doors and trapdoors whose set type `canOpenByWindCharge`, buttons, levers and bells.
pub(in crate::game::server_side) fn triggers(data: &BlockData) -> bool {
    ((data.is(Class::Door) || data.is(Class::TrapDoor))
        && data
            .set_type
            .as_ref()
            .is_some_and(|set| set.can_open_by_wind_charge))
        || data.is(Class::Button)
        || data.is(Class::Lever)
        || data.is(Class::Bell)
}
impl ServerGame<'_> {
    /// `WindChargeItem.use`.
    pub(in crate::game) fn throw_wind_charge(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) -> Result<bool> {
        let (Some(eye), Some(p)) = (
            self.common.eye_position(&lp.common),
            lp.common.pl.player.as_ref(),
        ) else {
            return Ok(false);
        };
        let (on_ground, pos) = (p.ground.on_ground, p.position);
        let velocity = self.known_player_movement(lp);
        let start = Vec3::new(pos.x, eye[1], pos.z);
        let mut proj = Projectile::new(ProjectileKind::WindCharge, start, Some(Who::Player));
        let mut own = sunrise_sim::save::Constructed::fresh();
        let mut shot_velocity = Vec3::ZERO;
        proj.shoot_from_rotation(
            &mut shot_velocity,
            &mut own.random,
            lp.common.pl.pitch,
            lp.common.pl.yaw,
            0.0,
            1.5,
            1.0,
            velocity,
            on_ground,
        );
        if let Some(id) = self.add_fresh_projectile(lp, proj, shot_velocity, own) {
            self.apply_on_projectile_spawned(lp, id, stack);
        }
        let pitch = 0.4 / (lp.common.lv.world.random.get_mut().next_float() * 0.4 + 0.8);
        self.server_play_sound("minecraft:entity.wind_charge.throw", eye, 0.5, pitch);
        self.award_stat(lp, "used", "minecraft:wind_charge", 1);
        self.swing_arm(lp);
        if !lp.common.pl.creative
            && let Some(s) = self.common.held_mut(&mut lp.common).as_mut()
        {
            s.count -= 1;
            if s.count == 0 {
                *self.common.held_mut(&mut lp.common) = None;
            }
        }
        Ok(true)
    }

    /// `Player.itemAttackInteraction` applies trigger-only held-item effects
    /// after an EnderDragonPart is successfully hit.
    pub(in crate::game::server_side) fn post_attack_dragon_burst(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if let Some((_, id)) = Self::dragon_key_and_id(lp) {
            let held = self.common.held(&lp.common).cloned();
            let motion = lp
                .common
                .pl
                .player
                .as_ref()
                .map_or((0.0, false), |p| (p.fall_distance, p.fall_flying));
            let damage_type = self.stack_melee_damage_type(held.as_ref(), motion, true);
            self.post_player_melee(
                lp,
                id,
                "minecraft:ender_dragon",
                &damage_type,
                held.as_ref(),
            );
        }
    }

    /// The level's ender dragon: its store key and wire id.
    fn dragon_key_and_id(lp: &crate::game::server_side::ServerTurn) -> Option<(EntityKey, u32)> {
        let (key, _) = lp.common.lv.bodies.dragons.iter().next()?;
        let id = lp.common.lv.store.base(key)?.id.get();
        Some((key, id))
    }

    /// `ServerExplosion.hurtEntities` knockback for a trigger-only blast such
    /// as Wind Burst. The dragon is not in the normal entity lists, but its
    /// body still receives the blast impulse (without taking damage).
    pub(in crate::game::server_side) fn wind_burst_knockback(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        blocks: &[[i32; 3]],
    ) {
        let Some((key, id)) =
            Self::dragon_key_and_id(lp).filter(|(_, id)| lp.pl.combat.0.visits(*id))
        else {
            return;
        };
        let Some(d) = lp.common.lv.bodies.dragons.get(key) else {
            return;
        };
        let whole = d.whole_box();
        let (lo, hi) = (whole.min_position(), whole.max_position());
        let exposure = self.seen_percent(lp, center, [lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
        let Some(mut push) = d.explosion_knockback(center, radius, exposure) else {
            return;
        };
        for component in &mut push {
            *component *= f64::from(multiplier);
        }
        self.native_explosion_knockback(
            lp,
            lp.common.lv.dim().id(),
            center,
            blocks,
            Some(id),
            &mut push,
        );
        self.push_stored(lp, key, Vec3::new(push[0], push[1], push[2]));
    }

    /// `Entity.push` on the live entity `key`: its motion grows by `push`.
    fn push_stored(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        push: Vec3,
    ) {
        let mut edit = self.edit_server(lp);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            let v = actor.velocity_mut();
            *v = Vec3::new(v.x + push.x, v.y + push.y, v.z + push.z);
        }
    }

    /// A wind charge `key` meeting an entity or a block (or flying too high).
    pub fn wind_charge_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        p: &Projectile,
        hit: Hit,
    ) -> Result<()> {
        let Some(id) = lp.common.lv.store.base(key).map(|b| b.id.get()) else {
            return Ok(());
        };
        let breeze = p.kind == ProjectileKind::BreezeWindCharge;
        let (radius, knockback) = if breeze {
            (BREEZE_RADIUS, 1.0)
        } else {
            (PLAYER_RADIUS, PLAYER_KNOCKBACK)
        };
        let center = match hit {
            Hit::Entity { who, at } => {
                self.remember_projectile_target(lp, p, who);
                self.wind_charge_damage(lp, id, p, who);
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
            Some(Who::Player) => Some(self.own_entity_id(lp) as u32),
            Some(Who::Mob(owner)) => Self::live_key(lp, owner)
                .filter(|k| lp.common.lv.bodies.mobs.contains(*k))
                .map(|_| owner),
            None => None,
        };
        let cause = BurstCause {
            source: Some(id),
            owner,
        };
        let silent = self.entity_silent(lp, id);
        let burst = self.wind_burst(
            lp,
            center,
            radius,
            knockback,
            Source {
                cause,
                ..Source::charge(breeze, silent)
            },
        );
        // Projectile.onHit posts PROJECTILE_LAND after onHitEntity/onHitBlock (not above top).
        match hit {
            Hit::Entity { at, .. } => {
                self.projectile_landed_event(lp, id, p.owner, [at.x, at.y, at.z]);
            }
            Hit::Block { pos, face, .. } if face != [0; 3] => {
                self.projectile_block_landed_event(lp, id, p.owner, pos);
            }
            _ => {}
        }
        burst
    }

    /// AbstractWindCharge bursts above the world's top without hitting anything.
    pub(in crate::game) fn wind_ceiling_contact(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        at: Vec3,
    ) -> Option<Hit> {
        above_the_top(lp.common.lv.world.shape, at.y).then_some(Hit::Block {
            pos: [0; 3],
            at,
            face: [0; 3],
        })
    }

    /// `AbstractWindCharge.onHitEntity`: one point of damage.
    pub(in crate::game::server_side) fn wind_charge_damage(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        shot: u32,
        p: &Projectile,
        who: Who,
    ) {
        let owner_breeze = matches!(p.owner, Some(Who::Mob(owner))
            if Self::live_key(lp, owner)
                .and_then(|k| lp.common.lv.bodies.mobs.get(k))
                .is_some_and(|m| m.species() == Species::Breeze));
        let mob_key = match who {
            Who::Mob(id) => {
                Self::live_key(lp, id).filter(|k| lp.common.lv.bodies.mobs.contains(*k))
            }
            Who::Player => None,
        };
        match who {
            Who::Player => {
                if self.mob_hits_player(
                    lp,
                    1.0,
                    [p.previous.x, p.previous.y, p.previous.z],
                    "minecraft:wind_charge",
                ) {
                    self.shot_post_attack(lp, shot, p, who, "minecraft:wind_charge");
                }
            }
            // An ender dragon part takes the point of damage too; a crystal is
            // not hit (`AbstractWindCharge.canHitEntity`).
            Who::Mob(id) if id >= sunrise_gameplay_common::game::dragon_common::SPECIAL => {
                if id < sunrise_gameplay_common::game::dragon_common::SPECIAL + 8 {
                    let Some(pos) = Self::live_key(lp, shot)
                        .and_then(|k| lp.common.lv.store.base(k))
                        .map(|b| b.position())
                    else {
                        return;
                    };
                    let owner = self.resolved_projectile_owner(lp, p.owner, p.guest);
                    let hit = |game: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
                        game.hit_special_full(
                            lp,
                            id,
                            1.0,
                            owner,
                            p.guest,
                            DamageKind::WindCharge,
                            Some("minecraft:wind_charge"),
                            Some(super::dragon::DirectHit::from_projectile(shot, pos, p)),
                        );
                    };
                    if mod_api::__private::enabled_listened(mod_api::HookId::LivingDeath)
                        && lp.pl.combat.0.attack().projectile != Some(shot as i32)
                    {
                        let attack = self.projectile_attack(lp, shot, p);
                        self.with_attack(lp, attack, hit);
                    } else {
                        hit(self, lp);
                    }
                }
            }
            // Non-mob pickable target (stand, painting, frame, knot, cushion, vehicle, falling block).
            Who::Mob(id) if mob_key.is_none() => {
                let Some(shot_base) =
                    Self::live_key(lp, shot).and_then(|k| lp.common.lv.store.base(k))
                else {
                    return;
                };
                let info = sunrise_gameplay_common::game::creatures::projectile_targets::ProjectileHitInfo::from_projectile(
                    shot_base,
                    p,
                    "minecraft:wind_charge",
                    1.0,
                    None,
                );
                let _ = self.projectile_hurts_non_mob(lp, &info, id);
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
                let Some(key) = mob_key else {
                    return;
                };
                let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                    return;
                };
                let Some(mut base) = lp.common.lv.store.base(key).copied() else {
                    return;
                };
                let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                else {
                    return;
                };
                // Breeze.isInvulnerableTo: its own kind's charges. A refused hit does
                // not get kill credit, but `wind_charge_hit` still makes the burst.
                if (owner_breeze && m.species() == Species::Breeze)
                    || sunrise_sim::mobs::wither::armor_refuses(m, synced, &p.kind)
                {
                    return;
                }
                let plan = self.prepare_knockback_credit(
                    lp,
                    id as i32,
                    source.attacker,
                    lp.pl.combat.0.attack(),
                );
                // The hit's causing entity, lent to its listeners beside the victim.
                let causing = self.causer_id(lp, source.attacker);
                let decision =
                    crate::game::server_side::entity_server::causer_decision!(lp; self, causing);
                let hit_dim = lp.common.lv.dim();
                let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
                let Some(mut synced) =
                    crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced(
                        &lp.common.lv.store,
                        key,
                    )
                else {
                    return;
                };
                crate::game::server_side::entity_server::victim_and_causer!(lp;
                    self, key, causing, decision => victim, lend
                );
                let hurt = victim.damage(
                    &mut base,
                    &mut synced,
                    crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                        self,
                        lp.pl.combat.0.attack(),
                        &mut credit,
                        lend
                    ),
                    1.0,
                    source,
                );
                self.settle_mob_row(lp, key, Some(&base), Some(&synced));
                let Some((key, hurt)) = self.complete_mob_hurt(lp, key, hurt) else {
                    return;
                };
                if p.owner == Some(Who::Player) {
                    self.remember_mob_player_credit(lp, id);
                }
                self.finish_mob_damage_at(lp, key);
                self.settle_mob_hurt(lp, id);
                if hurt {
                    self.shot_post_attack(lp, shot, p, who, "minecraft:wind_charge");
                }
            }
        }
    }
    /// The exploded positions: rays through everything but the blocks that
    /// stop wind (`blocks_wind_charge_explosions`).
    pub(in crate::game::server_side) fn wind_positions(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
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
        let (min_y, max_y) = (lp.common.lv.world.bottom_y(), lp.common.lv.world.top_y());
        let mut set: JavaHashSet<PosKey> = JavaHashSet::default(); // ORDER: ServerExplosion.calculateExplodedPositions toBlowSet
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
                    let mut power =
                        radius * (0.7 + lp.common.lv.world.random.get_mut().next_float() * 0.6);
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
                            .get(lp.common.lv.world.block(pos[0], pos[1], pos[2]))
                            .name;
                        if stops.contains(&**name) {
                            power -= (3_600_000.0_f32 + 0.3) * 0.3;
                        }
                        if power > 0.0 {
                            set.insert(PosKey(pos));
                        }
                        for i in 0..3 {
                            at[i] += d[i] * f64::from(0.3_f32);
                        }
                        power -= 0.225_000_01;
                    }
                }
            }
        }
        set.iter().map(|key| key.0).collect()
    }
    /// `ServerExplosion.hurtEntities` for a calculator that damages nothing:
    /// knockback scaled by distance, exposure and the multiplier. Returns the
    /// guests it pushed and by how much (`hitPlayers`), which their clients
    /// apply from the burst's packet.
    pub(in crate::game::server_side) fn wind_knockback(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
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
            .players
            .actor_entity()
            .is_some_and(|id| !lp.pl.combat.0.visits(id))
        {
            None
        } else {
            self.wind_push_player(lp, center, radius, multiplier, src, blocks)
        };
        let mut pushed: Vec<_> = self
            .server
            .players
            .actor_conn()
            .zip(own)
            .into_iter()
            .collect();
        if let Some(host) = self.server.lan.as_ref() {
            let combat = &lp.pl.combat.0;
            let records = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            let level = lp.lv.hub_level();
            let guests: Vec<u32> = host
                .hub
                .guests
                .iter()
                .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &records))
                .filter(|g| host.hub.here(level, g) && g.loaded && !g.body.death.dead)
                .filter(|g| u32::try_from(g.entity_id).map_or(true, |id| combat.visits(id)))
                .map(|g| g.conn)
                .collect();
            for conn in guests {
                let push = self.as_player(lp, conn, |g, lp| {
                    g.wind_push_player(lp, center, radius, multiplier, src, blocks)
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
        let mut candidates: Vec<(u32, EntityKey)> = Vec::new();
        if let Some(list) = lp.pl.combat.0.blast_hit_list.as_ref() {
            candidates.extend(
                list.iter()
                    .filter_map(|&id| Some((id, Self::live_key(lp, id)?))),
            );
        } else {
            let reach = diameter + 1.0;
            let area = Aabb::new(
                Vec3::new(center[0] - reach, center[1] - reach, center[2] - reach),
                Vec3::new(center[0] + reach, center[1] + reach, center[2] + reach),
            );
            let store = &lp.common.lv.store;
            store.visit(area, QueryRoute::Untyped { except: None }, |hit| {
                if let QueryHit::Occupant(ServerOccupant::Entity(key)) = hit
                    && let Some(base) = store.base(key)
                {
                    candidates.push((base.id.get(), key));
                }
                QueryControl::Continue
            });
        }
        for (entity, key) in candidates {
            let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
                continue;
            };
            let Some(family) = store_family(base.kind) else {
                continue;
            };
            if !lp.pl.combat.0.visits(entity) {
                continue;
            }
            let feet = base.position();
            let rule = sunrise_gameplay_common::level_body!(
                wind, get, lp.common.lv.bodies, family, key,
                mob = ref(lp.common.lv.bodies.mobs.get_mut(key).and_then(|mob| {
                    let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)?;
                    Some(sunrise_sim::mobs::turn::MobEntityMut { mob, synced })
                })),
                e => wind_rule(e, base, &burst)
            )
            .flatten();
            let Some((eye_h, target)) = rule else {
                continue;
            };
            if target.is_some_and(|target| self.target_removed(lp, &target)) {
                continue;
            }
            let feet = [feet.x, feet.y, feet.z];
            let dist = distance(feet) / diameter;
            let Some(b) = lp.common.lv.store.bounds(key).filter(|_| dist <= 1.0) else {
                continue;
            };
            let (lo, hi) = (b.min_position(), b.max_position());
            let exposure = self.seen_percent(lp, center, [lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
            let power = (1.0 - dist) * f64::from(exposure) * multiplier;
            let dir = direction([feet[0], feet[1] + eye_h, feet[2]]);
            let mut push = [dir[0] * power, dir[1] * power, dir[2] * power];
            self.native_explosion_knockback(
                lp,
                lp.common.lv.dim().id(),
                center,
                blocks,
                Some(entity),
                &mut push,
            );
            self.push_stored(lp, key, Vec3::new(push[0], push[1], push[2]));
        }
        pushed
    }
    /// `ServerExplosion.hurtEntities` for the player: the push, less
    /// explosion knockback resistance, and `ServerPlayer.onExplosionHit`.
    /// Returns the push for players eligible for the explosion packet.
    pub(in crate::game::server_side) fn wind_push_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        src: Source,
        blocks: &[[i32; 3]],
    ) -> Option<[f64; 3]> {
        if self.common.spectator(&lp.common) {
            return None;
        }
        let resistance = lp
            .common
            .pl
            .player
            .as_mut()
            .and_then(|p| p.attribute("minecraft:explosion_knockback_resistance").ok())
            .unwrap_or(0.0);
        let creative = lp.common.pl.creative;
        let p = lp.common.pl.player.as_ref()?;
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
            lp,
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
        self.native_explosion_knockback(
            lp,
            lp.common.lv.dim().id(),
            center,
            blocks,
            None,
            &mut push,
        );
        let p = lp.common.pl.player.as_mut()?;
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
        lp.pl.adv_marks.blast = Some(([at.x, at.y, at.z], cause));
        (!flying).then_some(push)
    }
    /// The burst: knockback, the blocks that react, the gust and the sound.
    pub fn wind_burst(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        src: Source,
    ) -> Result<()> {
        // In a guest's turn (their charge landing, their mace's burst) the
        // host holds the other players (`as_player`): the burst waits for the
        // turn to end so that it reaches every player, the guest too.
        if self.server.players.actor_conn().is_some() && self.server.lan.is_none() {
            self.server.wind_bursts.push((
                lp.lv.hub_level(),
                Burst {
                    center,
                    radius,
                    multiplier,
                    src,
                },
            ));
            return Ok(());
        }
        let cause = src.cause;
        if self.common.is_logical_server() {
            let entity = |id: u32| {
                Some(mod_api::EntityRef::new(
                    self.common.native_lifecycle.epoch()?,
                    mod_api::EntityId::new(id)?,
                    mod_api::Incarnation::ENTITY,
                ))
            };
            let start = mod_api::ExplosionStart::from(mod_api::__private::built::ExplosionStart {
                dimension: lp.common.lv.dim().key(),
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
            if self.explosion_start_cancelled(lp, &start) {
                return Ok(());
            }
        }
        // ServerExplosion.explode: the blast is heard first.
        let ctx = sunrise_level::sculk::Context::default();
        self.post_game_event(lp, "minecraft:explode", center, ctx);
        let mut targets = self.wind_positions(lp, center, radius);
        // NeoForge ServerExplosion.hurtEntities posts Detonate for TRIGGER
        // explosions before knockback and block interaction, even when mob
        // griefing disables a breeze charge's block triggers.
        let outer = std::mem::take(&mut lp.pl.combat.0.blast_hit_list);
        let outer_ids = std::mem::take(&mut lp.pl.combat.0.blast_hit_ids);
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
            &mut lp.pl.combat.0.explosion_direct,
            cause.source.map(|id| (id, direct_kind)),
        );
        if self.common.is_logical_server() {
            self.explosion_detonate(lp, center, radius, &mut targets);
        }
        let pushed = self.wind_knockback(lp, center, radius, multiplier, src, &targets);
        self.wind_burst_knockback(lp, center, radius, multiplier, &targets);
        lp.pl.combat.0.blast_hit_list = outer;
        lp.pl.combat.0.blast_hit_ids = outer_ids;
        lp.pl.combat.0.explosion_direct = outer_direct;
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
                let swap = lp
                    .common
                    .lv
                    .world
                    .random
                    .get_mut()
                    .next_int_bound(i as i32)
                    .unwrap_or(0) as usize;
                targets.swap(i - 1, swap);
            }
            let dimension = lp.common.lv.dim().id();
            self.native_wind_burst(lp, dimension, center, &mut targets);
            for pos in targets {
                self.wind_trigger_block(lp, pos)?;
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
        self.lan_wind_burst(center, radius, src.sound, block_count, &pushed, lp);
        Ok(())
    }
    /// The bursts guests' turns put off in this turn's level; other levels' bursts wait for their own.
    pub(in crate::game) fn flush_wind_bursts(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<()> {
        self.flush_smash_pushes(lp);
        if self.server.wind_bursts.is_empty() {
            return Ok(());
        }
        let level = lp.lv.hub_level();
        let (due, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.server.wind_bursts)
            .into_iter()
            .partition(|(origin, _)| *origin == level);
        self.server.wind_bursts = kept;
        for (_, b) in due {
            self.wind_burst(lp, b.center, b.radius, b.multiplier, b.src)?;
        }
        Ok(())
    }
    /// `ServerExplosion.interactWithBlocks` for a `TRIGGER_BLOCK` blast that
    /// is not a wind charge's burst (a mod's `ExplosionInteraction::Trigger`):
    /// the blocks, shuffled, react and none breaks. `canTriggerBlocks`: with a
    /// breeze's charge as the source they react only under mob griefing.
    pub fn explosion_trigger_blocks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        targets: &mut [[i32; 3]],
    ) -> Result<()> {
        // Util.shuffle(list, level.random)
        for i in (2..=targets.len()).rev() {
            let swap = lp
                .common
                .lv
                .world
                .random
                .get_mut()
                .next_int_bound(i as i32)
                .unwrap_or(0) as usize;
            targets.swap(i - 1, swap);
        }
        let breeze = lp.pl.combat.0.explosion_source.is_some_and(|id| {
            Self::live_key(lp, id)
                .and_then(|key| lp.common.lv.store.base(key))
                .is_some_and(|base| {
                    base.kind == mod_api::__private::entity_types::BREEZE_WIND_CHARGE
                })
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
            self.wind_trigger_block(lp, pos)?;
        }
        Ok(())
    }
    /// `BlockBehaviour.onExplosionHit` for `TRIGGER_BLOCK`: doors, gates,
    /// buttons, levers and bells react as if used; candles go out.
    pub(in crate::game::server_side) fn wind_trigger_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Result<()> {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let data = self.common.res.behaviours().data(state);
        let (gate, candle, door, reacts) = (
            data.is(Class::FenceGate),
            data.is(Class::AbstractCandle),
            data.is(Class::Door),
            triggers(data),
        );
        // FenceGateBlock.onExplosionHit tests power and toggles the gate
        // without turning it towards anyone, as a click would.
        if gate {
            if self.with_level(lp, |b, level, ticks| {
                b.fence_gate_exploded(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]))
            }) {
                self.server_process_level_events(lp)?;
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
        if candle {
            // AbstractCandleBlock.onExplosionHit: extinguish(null, ...), the
            // candle's own sound and a block-change game event (the smoke is a
            // client-level particle, which a server level never draws).
            self.with_level(lp, |b, level, ticks| {
                b.extinguish_candle(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]))
            });
            self.server_process_level_events(lp)?;
            return Ok(());
        }
        if !reacts {
            return Ok(());
        }
        // BellBlock.onExplosionHit: attemptToRing with no direction, so the bell
        // rings toward its facing, not the face the burst came from,
        // powered or not.
        if &*name == "minecraft:bell" {
            self.with_level(lp, |b, level, ticks| {
                b.bell_attempt_to_ring(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]))
            });
            self.server_process_level_events(lp)?;
            return Ok(());
        }
        // Doors react in their lower half only; powered ones and pressed
        // buttons stay as they are.
        if door && prop(self, "half").as_deref() != Some("lower") {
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
            yaw: lp.common.pl.yaw,
            pitch: lp.common.pl.pitch,
            may_build: true,
            can_eat: false,
            game_master: false,
            respawn_point: None,
        };
        self.with_level(lp, |b, level, ticks| {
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
        self.server_process_level_events(lp)?;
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
    fn a_deflected_projectile_turns_around_at_half_speed() {
        let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None);
        let mut vel = Vec3::new(2.0, -1.0, 0.0);
        reverse(
            &mut p,
            &mut vel,
            &mut sunrise_core::random::LegacyRandom::new(1),
        );
        assert!((vel.x + 1.0).abs() < 1e-9 && (vel.y - 0.5).abs() < 1e-9);
        assert!((170.0..190.0).contains(&p.yaw));
    }
}
