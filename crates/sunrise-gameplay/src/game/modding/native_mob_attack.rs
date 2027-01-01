//! A mob's melee strike for native server mods, through a `MobRef`: `Mob.doHurtTarget` on a
//! target the mod chooses, the strike a melee goal ends with.
use super::native_living_flags::live_mob;
use super::native_mob_refs::mob_key;
use crate::game::{ServerGame, commands::Target};
use crate::lan::mob_players::acts_on_player;
use mod_api::{AttackRefused, EntityRef, MobRef};
use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_refs_common::{
    NativeEntityRefsCommonGameExt1 as _, NativeEntityRefsCommonGameExt5 as _,
};
use sunrise_gameplay_common::game::native_server::Acting;
use sunrise_gameplay_common::game::tables::GameItems as _;
use sunrise_sim::mobs::{self, MobEvent, MobRows as _, Who, goals::Cx};

impl ServerGame<'_> {
    /// `Mob.doHurtTarget(level, target)` for `mob` on a player or a mob of its level, with each
    /// species' override and no swing: vanilla's `wasHurt`.
    pub(in crate::game) fn mob_do_hurt_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: MobRef,
        target: EntityRef,
    ) -> Result<bool, AttackRefused> {
        let epoch = self.common.native_lifecycle.epoch();
        let entity = mob.entity();
        if !self.common.is_logical_server()
            || epoch != Some(entity.epoch())
            || epoch != Some(target.epoch())
        {
            return Err(AttackRefused::Stale);
        }
        if self.server.players.in_player_action()
            || !(self.common.transactions.is_empty() || self.in_level_tick_boundary_alone())
            || self.server.fake_action.0.acting()
            || self.server.held_out.contains(&entity.id().get())
        {
            return Err(AttackRefused::Busy);
        }
        let id = match self.native_entity_target(lp, entity) {
            Some(Target::Mob(id)) => id,
            None if self.mob_in_other_level(lp, entity.id().get()).is_some() => {
                return Err(AttackRefused::OtherLevel);
            }
            // The dragon, which no melee goal strikes with.
            _ => return Err(AttackRefused::Stale),
        };
        let conn = match self.native_entity_target(lp, target) {
            Some(Target::Mob(other)) if other == id => return Err(AttackRefused::Unsupported),
            Some(Target::Mob(other)) => {
                // As a fake player's `perform_action`, beside a level tick listener's
                // transaction.
                return self.beside_listener_journal(lp, |game, lp| {
                    let _acting = Acting::start(&game.server.fake_action.0);
                    let (events, answer) = game.mob_strike(lp, id, Who::Mob(other))?;
                    lp.pl.combat.0.hit_landed = false;
                    let _ = game.handle_mob_events(lp, events);
                    Ok(answer.unwrap_or(lp.pl.combat.0.hit_landed))
                });
            }
            Some(Target::Guest(conn)) => conn,
            // The player whose turn runs now.
            Some(Target::Player) => return Err(AttackRefused::Busy),
            Some(_) => return Err(AttackRefused::Unsupported),
            None if self.entity_level(lp, target).is_some() => {
                return Err(AttackRefused::OtherLevel);
            }
            None => return Err(AttackRefused::Stale),
        };
        // Players are server-wide records: the guest must stand in the mob's level.
        let in_place = self
            .guest_index(conn)
            .is_some_and(|gi| self.guest_in_place(lp, gi));
        if !in_place {
            return Err(AttackRefused::OtherLevel);
        }
        self.beside_listener_journal(lp, |game, lp| game.mob_strike_on_guest(lp, id, conn))
    }

    /// Mob `id`'s strike on guest `conn`: it sees the guest as its player, and what it does to
    /// them runs as theirs, as the mob tick routes it (game/network/lan_mobs.rs), its other
    /// events first.
    fn mob_strike_on_guest(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        conn: u32,
    ) -> Result<bool, AttackRefused> {
        let _acting = Acting::start(&self.server.fake_action.0);
        let (events, answer) = self
            .as_player(lp, conn, |g, lp| g.mob_strike(lp, id, Who::Player))
            .ok_or(AttackRefused::Stale)??;
        let (on_player, events): (Vec<_>, Vec<_>) = events.into_iter().partition(acts_on_player);
        let _ = self.handle_mob_events(lp, events);
        let landed = self.guest_hit_by(lp, conn, |g, lp| {
            lp.pl.combat.0.hit_landed = false;
            for e in on_player {
                g.guest_mob_event(lp, id, e);
            }
            lp.pl.combat.0.hit_landed
        });
        Ok(answer.unwrap_or(landed == Some(true)))
    }

    /// Mob `id`'s `doHurtTarget` on `who`, with the level lent as a goal's tick lends it: the
    /// events the strike made, and vanilla's answer when no hit decides it (a creeper's). None
    /// for a mob no longer here.
    fn mob_strike(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        who: Who,
    ) -> Result<(Vec<MobEvent>, Option<bool>), AttackRefused> {
        let key = mob_key(lp, id).ok_or(AttackRefused::Stale)?;
        live_mob(lp, id).ok_or(AttackRefused::Stale)?;
        let snapshot: Vec<_> = {
            let lv = &lp.common.lv;
            let rides = self.mob_rides(lp);
            lv.bodies
                .mobs
                .iter()
                .filter_map(|(key, m)| {
                    let base = lv.store.base(key)?;
                    let synced = sunrise_sim::mobs::mob_synced_ref(&lv.store, key)?;
                    Some(m.seen(
                        base,
                        synced,
                        &rides,
                        self.common.level.player_uuid,
                        self.items(),
                    ))
                })
                .collect()
        };
        self.with_lent_mobs(lp, |game, lp, lifted| {
            let pos = lifted.row(key).ok_or(AttackRefused::Stale)?.base.position();
            let mut lent = sunrise_sim::health::LentLevel::take(&mut lp.common.lv.world)
                .map_err(|_| AttackRefused::Busy)?;
            let mob_at = crate::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            };
            let mut w = mob_at.mob_world_base(&snapshot);
            w.difficulty = game.local_difficulty(&lp.common, [pos.x, pos.y, pos.z]);
            let mut events = Vec::new();
            let answer = {
                let mut level = sunrise_sim::health::DamageLevel::lent(
                    &lp.common.lv.world,
                    game.common.level_data.game_time,
                    game.common.pack.assets.registry,
                    &mut lent,
                    Some(world_items!(game)),
                    Some(&game.common.pack.block_registries),
                    &game.common.damage_hooks,
                    server_damage_tags!(game),
                    w.rides,
                )
                .with_clocks(game.common.ui.clocks.loot_values())
                .with_variants(world_variants!(game))
                .with_reads(crate::game::entity_server::hit_reads_of!(lp; game));
                let answer = lifted.row_mut(key).map(|t| {
                    let mut cx = Cx {
                        w: &w,
                        level: &mut level,
                        events: &mut events,
                        base: t.base,
                        synced: t.synced,
                    };
                    mobs::combat::do_hurt_target_any(t.mob, who, &mut cx)
                });
                mobs::apply_brain_events(lifted, &mut level, &mut events, 0, w.teams);
                answer
            };
            drop(w);
            lent.give_back(&mut lp.common.lv.world)
                .map_err(|_| AttackRefused::Busy)?;
            Ok((events, answer.ok_or(AttackRefused::Stale)?))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ServerGame, mob_key};
    use crate::game::server_side::ServerTurn;
    use mod_api::{AttackRefused, EntityId, EntityRef, Incarnation};
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_gameplay_common::game::native_entity_refs_common::{
        NativeEntityRefsCommonGameExt1 as _, NativeEntityRefsCommonGameExt6 as _,
    };
    use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
    use sunrise_sim::store::{base::DEFAULT_MAX_AIR, base::EntityBase, cold::ColdBase};
    use sunrise_world::food::Difficulty;

    /// `doHurtTarget` from a mod, on normal difficulty: a zombie's 3 attack damage takes a
    /// connected player from 20 to 17 and a pig from 10 to 7, answering true; a creeper's
    /// override answers true and hurts nothing; a zombie can't strike itself.
    #[test]
    #[ignore = "daily"]
    fn do_hurt_target_strikes_a_player_or_a_mob_with_the_species_override() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        use crate::game::native_server::fake_action_tests::fake;
        if run_fresh_cases(
            "game::server_side::native_mob_attack::tests::do_hurt_target_strikes_a_player_or_a_mob_with_the_species_override",
            "SUNRISE_MOB_HURT_TARGET_CASE",
            &["strike"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (_, _, conn) = fake(game, lp, None, 0);
                // A player whose client hasn't loaded the world takes no hurt
                // (`ServerPlayer.isInvulnerableTo`'s `hasClientLoaded`).
                let host = game.server.lan.as_mut().unwrap();
                host.hub.update_guest(conn, |g| g.load_timeout = 0);
                let body = sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    sunrise_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                );
                crate::game::native_guest_turn_tests::give_admitted_guest_body(
                    game, lp, conn, body, true,
                );
                game.level_data.health_rules.difficulty = Difficulty::Normal;
                let epoch = game.common.native_lifecycle.epoch().unwrap();
                let spawn = |game: &mut ServerGame<'_>,
                             lp: &mut ServerTurn,
                             kind: &str,
                             id: u32,
                             x: f64| {
                    let kind = game.common.res.mob_types().get(kind).unwrap().clone();
                    let mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
                    let entity_id = EntityId::new(id).unwrap();
                    let base = EntityBase::new(
                        entity_id,
                        mob.kind.type_key,
                        [0, 0, 0, id as i32],
                        sunrise_core::geometry::Vec3::new(x, 64.0, 0.5),
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_mob(lp, base, ColdBase::new(), mob);
                    EntityRef::new(epoch, entity_id, Incarnation::ENTITY)
                };
                let zombie = spawn(game, lp, "minecraft:zombie", 5000, 1.5);
                let pig = spawn(game, lp, "minecraft:pig", 5001, 2.5);
                let creeper = spawn(game, lp, "minecraft:creeper", 5002, 3.5);
                let player = game.player(lp, 1).unwrap();
                let player = game.player_body(lp, player).unwrap().entity();
                let mob =
                    |game: &ServerGame<'_>, lp: &ServerTurn, entity| game.mob(lp, entity).unwrap();
                let health = |lp: &ServerTurn, id| {
                    let key = mob_key(lp, id).unwrap();
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                        .unwrap()
                        .health()
                };
                let striker = mob(game, lp, zombie);
                assert_eq!(striker.do_hurt_target(&mut game.at(lp), player), Ok(true));
                assert_eq!(
                    game.as_player(lp, conn, |_, lp| lp
                        .common
                        .pl
                        .player
                        .as_ref()
                        .unwrap()
                        .health
                        .health()),
                    Some(17.0)
                );
                assert_eq!(striker.do_hurt_target(&mut game.at(lp), pig), Ok(true));
                assert_eq!(health(lp, 5001), 7.0);
                let creeper = mob(game, lp, creeper);
                assert_eq!(creeper.do_hurt_target(&mut game.at(lp), pig), Ok(true));
                assert_eq!(health(lp, 5001), 7.0);
                assert_eq!(
                    striker.do_hurt_target(&mut game.at(lp), zombie),
                    Err(AttackRefused::Unsupported)
                );
            });
        });
    }
}
