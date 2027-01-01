//! A player's spear on the other players of a server: the charge
//! (`KineticWeapon.damageEntities`) and the jab (`PiercingWeapon.attack`)
//! stab every living entity along the view, players too. The stab is worked
//! out as the attacker in their turn (`Player.stabAttack`'s damage, magic
//! boost and pushes), lands on the victim like a player's melee blow once the
//! hub is back (`lan_pvp`), and the attacker's side of a landed stab
//! (`attackVisualEffects`, `itemAttackInteraction`, `damageStatsAndHearts`,
//! the exhaustion, and the hit's feedback) follows as the attacker again.
use sunrise_core::geometry::{Aabb, Vec3};
use {
    sunrise_game_data::text::Text, sunrise_sim::health::HurtSource, sunrise_sim::spear_sim::Kinetic,
};

/// Another player a spear can reach in the acting player's turn, taken from
/// the hub before it: `PiercingWeapon.canHitEntity` holds for them.
#[derive(Clone, Copy)]
pub struct StabPlayer {
    pub conn: u32,
    pub(in crate::game) entity_id: i32,
    pub(in crate::game) bounds: Aabb,
    /// `getKnownSpeed`: the movement their client reported, per tick.
    pub(in crate::game) movement: Vec3,
}

/// One stab on a player, as the attacker worked it out.
pub(in crate::game) struct PlayerStab {
    victim: u32,
    /// Its place among the use's contacts, in `stabAttack` order.
    contact: usize,
    /// The damage after the enchantments (and the attack strength when the
    /// spear isn't in use); 0 when the stab deals none.
    amount: f32,
    deals_damage: bool,
    deals_knockback: bool,
    dismounts: bool,
    /// `magicBoost > 0`: the enchantments added damage.
    magic: bool,
    from: [f64; 3],
    /// `getKnockback`'s enchanted strength, and the attacker's yaw as a direction.
    knockback: (f32, f64, f64),
    disable_blocking: f32,
    item: Option<Text>,
}

/// The stabs of one charge tick or one jab on players.
pub(in crate::game) struct StabBatch {
    /// The stabbing guest.
    attacker: u32,
    kinetic: Kinetic,
    /// A charge's tick (its hit feedback), else a jab (its hit sound).
    charge: bool,
    /// The place of the last mob contact the same tick affected, which also gave the
    /// feedback already. A player stab after it is the attacker's last hurt target.
    last_mob: Option<usize>,
    stabs: Vec<PlayerStab>,
}

/// What a landed stab did to the victim.
struct Landed {
    contact: usize,
    hurt: bool,
    /// The stab's enchantments added damage (the magic crit).
    magic: bool,
    /// `stabAttack`'s result: hurt, pushed or dismounted.
    affected: bool,
    /// Health lost, for `damageStatsAndHearts`.
    actual: f32,
    id: i32,
    feet: [f64; 3],
    width: f64,
    height: f64,
}

/// A spear's push on a player as the native hooks name it.
const SPEAR_SOURCE: HurtSource<'static> = HurtSource {
    damage_type: "minecraft:spear",
    causing: 0,
    direct: 0,
    position: None,
    direct_type: None,
};

impl crate::game::ServerGame<'_> {
    /// The players the guest `actor` could stab now: in their level, placed,
    /// alive and no spectators (`canBeHitByProjectile`), allowed by
    /// `canHarmPlayer` (the `pvp` game rule and the victim's team), and not
    /// on the attacker's vehicle.
    pub fn stab_players_for(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        actor: u32,
    ) -> Vec<StabPlayer> {
        let Some(host) = self.server.lan.as_ref() else {
            return Vec::new();
        };
        let board = &self.common.score.board;
        let Some(attacker) = host.hub.guest(actor) else {
            return Vec::new();
        };
        let level = host
            .hub
            .level_of(&attacker.dimension)
            .expect("a listed guest stands in a registered hub level");
        let own_team = board.players_team(&attacker.name);
        let players = &self.server.players;
        let own_vehicle = self.server_player_vehicle_id(lp, attacker.player);
        host.hub
            .guests
            .iter()
            .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, players))
            .filter(|g| {
                g.conn != actor
                    && host.hub.here(level, g)
                    && g.placed
                    && g.loaded
                    && !g.body.death.dead
                    && !g.spectator()
                    && (own_vehicle.is_none()
                        || self.server_player_vehicle_id(lp, g.row.player) != own_vehicle)
                    && self.player_may_harm(
                        attacker.entity_id,
                        g.entity_id,
                        own_team,
                        board.players_team(&g.name),
                    )
            })
            .map(|g| StabPlayer {
                conn: g.conn,
                entity_id: g.entity_id,
                bounds: g.bounds(),
                movement: g.body.known_movement,
            })
            .collect()
    }

    /// The attacker's side of `Player.stabAttack` on the player `target`
    /// (an index in `stab_players`), queued to land once the hub is back.
    pub(in crate::game::server_side) fn queue_player_stab(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: usize,
        contact: usize,
        base_damage: f32,
        deals_damage: bool,
        deals_knockback: bool,
        dismounts: bool,
    ) -> Option<PlayerStab> {
        let victim = self.server.stab_players.get(target)?.conn;
        let from = lp
            .common
            .pl
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z])?;
        let magic_boost = self.enchant_damage_bonus(
            lp,
            "minecraft:player",
            Some(self.server.stab_players[target].entity_id as u32),
        );
        let (base_damage, magic_boost) = if lp.common.pl.using.is_none() {
            let scale = self.attack_strength_scale(lp);
            (
                base_damage * (0.2 + scale * scale * 0.8),
                magic_boost * scale,
            )
        } else {
            (base_damage, magic_boost)
        };
        let amount = if deals_damage {
            base_damage + magic_boost
        } else {
            0.0
        };
        let (xd, zd) = self.extra_knockback_direction(lp);
        let strength = if deals_knockback {
            // causeExtraKnockback: the attacker stops sprinting.
            let (strength, _) = self.extra_knockback(
                lp,
                "minecraft:player",
                self.server.stab_players[target].entity_id as u32,
                0.0,
                Some("minecraft:spear"),
            );
            self.common
                .stop_sprint_after_extra_knockback(&mut lp.common);
            strength
        } else {
            0.0
        };
        // LivingEntity.getSecondsToDisableBlocking: none while an item is in use.
        let disable_blocking = if lp.common.pl.using.is_some() {
            0.0
        } else {
            self.common
                .held(&lp.common)
                .map_or(0.0, |stack| self.items().weapon_disable_blocking(stack))
        };
        Some(PlayerStab {
            victim,
            contact,
            amount,
            deals_damage,
            deals_knockback,
            dismounts,
            magic: magic_boost > 0.0,
            from,
            knockback: (strength, xd, zd),
            disable_blocking,
            item: self.main_hand_custom_name(lp),
        })
    }

    /// Keeps a guest's charge tick's or jab's stabs on players: they land
    /// once the guest's turn ends and the hub is back (`land_player_stabs`).
    pub(in crate::game::server_side) fn keep_player_stabs(
        &mut self,
        _lp: &mut crate::game::server_side::ServerTurn,
        kinetic: Kinetic,
        charge: bool,
        last_mob: Option<usize>,
        stabs: Vec<PlayerStab>,
    ) {
        let Some(attacker) = self
            .server
            .players
            .actor_conn()
            .filter(|_| !stabs.is_empty())
        else {
            return;
        };
        self.server.player_stabs.push(StabBatch {
            attacker,
            kinetic,
            charge,
            last_mob,
            stabs,
        });
    }

    /// The queued stabs on players landing, each then followed by the
    /// attacker's side of a stab that affected its victim.
    pub(in crate::game::server_side) fn land_player_stabs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        for batch in std::mem::take(&mut self.server.player_stabs) {
            let landed: Vec<Landed> = (batch.stabs.iter())
                .filter_map(|s| self.land_player_stab(lp, batch.attacker, s))
                .collect();
            self.as_player(lp, batch.attacker, |g, lp| {
                g.after_player_stabs(lp, &batch, &landed)
            });
        }
    }

    /// `stabAttack`'s hurt, pushes and dismount on the victim, then
    /// `awardKillScore` and the victim's thorns. None when the victim has gone.
    fn land_player_stab(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        attacker: u32,
        s: &PlayerStab,
    ) -> Option<Landed> {
        let host = self.server.lan.as_ref()?;
        let records = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let g = host
            .hub
            .guest_read(s.victim, &records)
            .filter(|g| !g.body.death.dead)?;
        let id = g.entity_id;
        let (attacker_id, attacker_name) = host
            .hub
            .guest(attacker)
            .map(|a| (a.entity_id, self.common.player_text(&a.name, a.uuid)))?;
        let attack = self.attack_of(lp, attacker_id);
        let land = |g: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
            g.with_attack(lp, attack.clone(), |g, lp| {
                lp.pl.combat.0.player_attacker = Some((s.from, s.disable_blocking));
                g.note_player_attacker(
                    lp,
                    "minecraft:spear",
                    attacker_id as u32,
                    attacker_name.clone(),
                    s.item.clone(),
                );
                let health = |_g: &Self, lp: &crate::game::server_side::ServerTurn| {
                    lp.common
                        .pl
                        .player
                        .as_ref()
                        .map_or(0.0, |p| p.health.health())
                };
                let old_health = health(g, lp);
                let hurt = s.deals_damage && {
                    g.mob_hits_player(lp, s.amount, s.from, "minecraft:spear")
                };
                lp.pl.combat.0.player_attacker = None;
                // causeExtraKnockback: a push of 0.4, then the weapon's Knockback,
                // whether or not the hurt went through.
                let (strength, xd, zd) = s.knockback;
                if s.deals_knockback {
                    g.knock_back_player_full(
                        lp,
                        0.4,
                        xd,
                        zd,
                        SPEAR_SOURCE,
                        &attack,
                        s.amount,
                        false,
                    );
                    if strength > 0.0 {
                        g.knock_back_player_full(
                            lp,
                            f64::from(strength),
                            xd,
                            zd,
                            SPEAR_SOURCE,
                            &attack,
                            s.amount,
                            true,
                        );
                    }
                }
                // `Player.stabAttack`: a type in `cannot_be_dismounted_by_item_usage` stays seated.
                let dismounted = s.dismounts
                    && g.server_acting_vehicle_id(lp).is_some()
                    && !g.items().entity_type_tags.has_flag(
                        "minecraft:player",
                        sunrise_items::items::EntityTypeTags::CANNOT_BE_DISMOUNTED_BY_ITEM_USAGE,
                    );
                if dismounted {
                    g.stop_riding(lp);
                }
                let (feet, width, height) =
                    lp.common
                        .pl
                        .player
                        .as_ref()
                        .map_or(([0.0; 3], 0.6, 1.8), |p| {
                            (
                                [p.position.x, p.position.y, p.position.z],
                                f64::from(p.dimensions.width),
                                f64::from(p.dimensions.height),
                            )
                        });
                Landed {
                    contact: s.contact,
                    hurt,
                    magic: s.magic,
                    affected: hurt || s.deals_knockback || dismounted,
                    actual: old_health - health(g, lp),
                    id,
                    feet,
                    width,
                    height,
                }
            })
        };
        self.guest_struck_by(lp, s.victim, land)
    }

    /// The attacker's side of the stabs that affected their victims
    /// (`stabAttack` past its hurt), then the charge's hit feedback
    /// (`broadcastEntityEvent(player, 2)`) or the jab's hit sound when no
    /// mob's stab gave it already.
    fn after_player_stabs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        batch: &StabBatch,
        landed: &[Landed],
    ) {
        let mut affected = false;
        for l in landed.iter().filter(|l| l.affected) {
            affected = true;
            // attackVisualEffects: no attack sound, the enchantments' magic crit.
            if l.magic {
                self.critical_hit(
                    lp,
                    self.server.players.actor_conn(),
                    l.id,
                    l.feet,
                    l.width,
                    l.height,
                    true,
                );
            }
            // setLastHurtMob at this stab's own tail: a mob contact that came later
            // in the same use already wrote the record during the turn.
            if batch.last_mob.is_none_or(|m| l.contact > m) {
                self.remember_player_target(lp, Some(l.id as u32));
            }
            // itemAttackInteraction: hurtEnemy (statistic, wear), and the
            // post-attack enchantments when the target was hurt.
            if let Some(stack) = self.common.held(&lp.common).cloned() {
                self.award_stat(lp, "used", &stack.item, 1);
                if l.hurt {
                    self.post_player_melee(
                        lp,
                        l.id as u32,
                        "minecraft:player",
                        "minecraft:spear",
                        Some(&stack),
                    );
                }
                self.weapon_wear(lp, &stack);
            }
            self.damage_stats_and_hearts(lp, l.actual, l.feet, l.height);
            if let Some(p) = lp.common.pl.player.as_mut()
                && !lp.common.pl.creative
            {
                p.cause_food_exhaustion(0.1);
            }
        }
        if !affected || batch.last_mob.is_some() {
            return;
        }
        if batch.charge {
            self.spear_hit_feedback(lp);
        } else {
            self.server_play_at_feet(lp, batch.kinetic.hit_sound);
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;
