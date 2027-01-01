//! `AbstractThrownPotion`: what a splash or lingering potion does around where
//! it lands besides its effects. A potion in `#minecraft:douses_fire` puts out
//! the fire, candles and campfires next to the block it hit; one in
//! `#minecraft:hurts_water_sensitive_entities` hurts the water-sensitive mobs
//! near it and one in `#minecraft:extinguishes_entities` puts out burning
//! entities. Only plain water is in those tags in vanilla.
use crate::game::ServerGame;
use crate::game::potent_sulfur::keys_in_area;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use sunrise_core::{
    geometry::{Aabb, Direction, Vec3},
    position::BlockPos,
};
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::{Damage, Species, Who};
use sunrise_sim::store::{family::Family, occupant::ServerOccupant, query::FamilyTest};
use sunrise_world::{chunk::BlockState, registry::BlockStateId};

impl ServerGame<'_> {
    /// `PotionContents.is`: the potion of `stack` is in the potion tag `tag`
    /// (`minecraft:douses_fire` and the others, read from the data pack's
    /// `tags/potion`) and the stack has no custom effects of its own
    /// (`isPotionWithoutCustomEffects`). A stack with no potion is in no tag.
    pub(in crate::game::server_side) fn potion_in_tag(&self, stack: &ItemStack, tag: &str) -> bool {
        stack.custom_potion_effects().is_empty()
            && stack.potion().is_some_and(|potion| {
                self.common
                    .res
                    .stations()
                    .trades
                    .potion_tags
                    .get(tag)
                    .is_some_and(|members| members.iter().any(|m| m.as_str() == potion))
            })
    }

    /// `AbstractThrownPotion.onHitBlock` on the server: a potion (the stack's
    /// `potion_contents`) in `#douses_fire` douses the cell in front of the
    /// face it hit, the cell behind that (the block it hit) and the four
    /// horizontal neighbours of the cell in front. `hit` is the block and
    /// `face` the face it was hit on.
    pub(in crate::game::server_side) fn potion_hit_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        hit: [i32; 3],
        face: Direction,
        owner: Option<Who>,
    ) {
        // `PotionContents.is(PotionTags.DOUSES_FIRE)` on the stack's `potion_contents`.
        if !self.potion_in_tag(stack, "minecraft:douses_fire") {
            return;
        }
        let relative = |pos: [i32; 3], direction: Direction| {
            let n = direction.normal();
            [pos[0] + n[0], pos[1] + n[1], pos[2] + n[2]]
        };
        let effect = relative(hit, face);
        self.douse_fire(lp, effect, owner);
        self.douse_fire(lp, relative(effect, face.opposite()), owner);
        // Direction.Plane.HORIZONTAL.
        for direction in [
            Direction::North,
            Direction::East,
            Direction::South,
            Direction::West,
        ] {
            self.douse_fire(lp, relative(effect, direction), owner);
        }
    }

    /// `AbstractThrownPotion.douseFire`: a fire block is destroyed without
    /// drops, a lit candle or candle cake goes out, and a lit campfire goes
    /// out after level event 1009 and its block-change game event.
    pub fn douse_fire(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        owner: Option<Who>,
    ) {
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let name = self.common.res.facts().get(state).name.clone();
        let fire = self.named_block_in_tag("minecraft:fire", &name);
        if fire {
            // Level.destroyBlock(pos, false, this).
            self.with_level(lp, |b, level, ticks| {
                b.destroy_block(level, ticks, at, false)
            });
        }
        let candle =
            !fire && self.with_level(lp, |b, level, ticks| b.extinguish_candle(level, ticks, at));
        if !fire
            && !candle
            && let Some(mut lit) = self.lit_campfire(state, &name)
        {
            self.server_level_event_at(lp, 1009, pos, 0);
            // `CampfireBlock.douse(entity, ...)`: the block-change game event,
            // sourced from the potion's owner as vanilla passes `getOwner()`.
            self.post_block_game_event(lp, "minecraft:block_change", pos, owner, None);
            lit.properties.insert("lit".into(), "false".into());
            if let Ok(unlit) = self.common.pack.assets.registry.resolve(&lit) {
                let _ = self.level_set(lp, pos, unlit);
            }
        }
        let _ = self.server_process_level_events(lp);
    }

    /// `CampfireBlock.isLitCampfire`: the state of a lit block in
    /// `#minecraft:campfires`.
    pub fn lit_campfire(&self, state: BlockStateId, name: &str) -> Option<BlockState> {
        if !self.named_block_in_tag("minecraft:campfires", name) {
            return None;
        }
        self.common
            .pack
            .assets
            .registry
            .state(state)
            .filter(|s| s.properties.get("lit").map(String::as_str) == Some("true"))
            .cloned()
    }

    /// `AbstractThrownPotion.affectEntitiesAround`: the living entities whose
    /// box meets the potion's box grown by (4, 2, 4) and that are less than 4
    /// blocks from it. A potion in `#hurts_water_sensitive_entities` hurts
    /// the water-sensitive ones for 1 (`indirectMagic`, the owner being a
    /// player when `by_player`), an Enderman then trying to teleport
    /// (`Enderman.hurtServer`); one in `#extinguishes_entities` puts out
    /// those that burn; one in `#rehydrates_axolotls` refills the air of
    /// the axolotls in the box.
    pub fn affect_entities_around(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        at: Vec3,
        by_player: bool,
    ) {
        let hurts = self.potion_in_tag(stack, "minecraft:hurts_water_sensitive_entities");
        let extinguishes = self.potion_in_tag(stack, "minecraft:extinguishes_entities");
        // The potion's box is 0.25 wide and high.
        let reach = Aabb::new(
            Vec3::new(at.x - 0.125, at.y, at.z - 0.125),
            Vec3::new(at.x + 0.125, at.y + 0.25, at.z + 0.125),
        )
        .inflate(Vec3::new(4.0, 2.0, 4.0));
        let near = |p: Vec3| {
            let (dx, dy, dz) = (p.x - at.x, p.y - at.y, p.z - at.z);
            dx * dx + dy * dy + dz * dz < 16.0
        };
        if hurts || extinguishes {
            let potion = if &*stack.item == "minecraft:lingering_potion" {
                "minecraft:lingering_potion"
            } else {
                "minecraft:splash_potion"
            };
            let source = Damage::indirect_magic(
                potion,
                by_player.then_some(Who::Player),
                [at.x, at.y, at.z],
            );
            let attacker = by_player.then_some(Who::Player);
            let attack = self.attack_of_who(lp, attacker);
            let mut mobs = Vec::new();
            keys_in_area(lp, reach, &FamilyTest(Family::Mob), &mut mobs);
            for key in mobs {
                let (Some(base), Some(m)) = (
                    lp.common.lv.store.base(key),
                    lp.common.lv.bodies.mobs.get(key),
                ) else {
                    continue;
                };
                // WATER_SENSITIVE_OR_ON_FIRE.
                let sensitive = m.kind.flags.water_sensitive;
                if base.is_removed() || !(sensitive || m.is_on_fire(base)) || !near(base.position())
                {
                    continue;
                }
                if hurts && sensitive {
                    let mob_id = base.id.get();
                    let invulnerable = base
                        .flags
                        .contains(sunrise_sim::store::base::BaseFlags::INVULNERABLE);
                    let mut hurt_base = *base;
                    let plan = self.prepare_knockback_credit(lp, mob_id as i32, attacker, &attack);
                    let hit_dim = lp.common.lv.dim();
                    let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
                    let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                        continue;
                    };
                    let Some(mut synced) = lend_mob_synced(&lp.common.lv.store, key) else {
                        continue;
                    };
                    m.damage(
                        &mut hurt_base,
                        &mut synced,
                        crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                            self,
                            &attack,
                            &mut credit,
                            None
                        ),
                        1.0,
                        source,
                    );
                    self.settle_mob_row(lp, key, Some(&hurt_base), Some(&synced));
                    self.complete_mob_hurt(lp, key, false);
                    let passenger = lp
                        .common
                        .lv
                        .store
                        .riding()
                        .is_passenger(ServerOccupant::Entity(key));
                    let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                        continue;
                    };
                    // `Enderman.hurtServer` for a thrown potion: the clean-water hit, then a teleport the AI step runs unless it rides or is dead.
                    if m.species() == Species::Enderman
                        && !invulnerable
                        && sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                            .is_some_and(|s| s.alive())
                        && !passenger
                    {
                        m.extra.counter2 = 64;
                    }
                    self.finish_mob_damage_at(lp, key);
                }
                let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                    continue;
                };
                let Some(mut base) = lp.common.lv.store.base(key).copied() else {
                    continue;
                };
                if extinguishes
                    && m.is_on_fire(&base)
                    && sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                        .is_some_and(|s| s.alive())
                {
                    m.extinguish_fire(&mut base);
                    self.settle_mob_row(lp, key, Some(&base), None);
                }
            }
        }
        if extinguishes {
            self.for_each_player(lp, |g, lp| g.extinguish_player_in_splash(lp, reach, at));
            // Armor stands are living entities too.
            let mut stands = Vec::new();
            keys_in_area(lp, reach, &FamilyTest(Family::ArmorStand), &mut stands);
            let mut put_out = Vec::new();
            for key in stands {
                let (Some(base), Some(stand)) = (
                    lp.common.lv.store.base(key),
                    lp.common.lv.bodies.armor_stands.get(key),
                ) else {
                    continue;
                };
                if base.fire_ticks > 0 && stand.health > 0.5 && near(base.position()) {
                    let p = base.position();
                    if let Some((mut actor, _)) = self.edit_server(lp).turn_view(key) {
                        actor.set_fire_ticks(0);
                        put_out.push([p.x, p.y, p.z]);
                    }
                    self.sync_stand_vitals(lp, key);
                }
            }
            for stand_at in put_out {
                self.extinguish_sound(stand_at);
            }
        }
        if self.potion_in_tag(stack, "minecraft:rehydrates_axolotls") {
            // Axolotl.rehydrate: 1800 more air, up to the maximum.
            let (lo, hi) = (
                [at.x - 0.125 - 4.0, at.y - 2.0, at.z - 0.125 - 4.0],
                [at.x + 0.125 + 4.0, at.y + 0.25 + 2.0, at.z + 0.125 + 4.0],
            );
            let mut mobs = Vec::new();
            keys_in_area(lp, reach, &FamilyTest(Family::Mob), &mut mobs);
            for key in mobs {
                let Some(position) = lp.common.lv.store.base(key).map(|base| base.position())
                else {
                    continue;
                };
                let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                    continue;
                };
                if m.species() != Species::Axolotl {
                    continue;
                }
                let (w, h, _) = m.dims();
                let half = w / 2.0;
                let (x, y, z) = (position.x, position.y, position.z);
                if x - half < hi[0]
                    && x + half > lo[0]
                    && y < hi[1]
                    && y + h > lo[1]
                    && z - half < hi[2]
                    && z + half > lo[2]
                {
                    self.with_mob_synced(lp, key, |s| {
                        s.set_air((s.air() + 1800).min(sunrise_sim::mobs::axolotl::MAX_AIR));
                    });
                }
            }
        }
    }

    /// `Entity.extinguishFire` for the player in place (the host's or a
    /// guest's) when it burns, is alive and is in a splash's reach: the
    /// extinguish sound, then the fire out.
    fn extinguish_player_in_splash(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        reach: Aabb,
        at: Vec3,
    ) {
        let Some(p) = lp.common.pl.player.as_ref() else {
            return;
        };
        let w = f64::from(p.dimensions.width) / 2.0;
        let bounds = Aabb::new(
            Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
            Vec3::new(
                p.position.x + w,
                p.position.y + f64::from(p.dimensions.height),
                p.position.z + w,
            ),
        );
        let (dx, dy, dz) = (
            p.position.x - at.x,
            p.position.y - at.y,
            p.position.z - at.z,
        );
        if p.fire_ticks <= 0
            || p.health.dead_or_dying()
            || !reach.intersects(bounds)
            || dx * dx + dy * dy + dz * dz >= 16.0
        {
            return;
        }
        let feet = [p.position.x, p.position.y, p.position.z];
        self.extinguish_sound(feet);
        if let Some(p) = lp.common.pl.player.as_mut() {
            let ticks = p.fire_ticks.min(0);
            p.set_remaining_fire_ticks(ticks);
        }
    }
}

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;
