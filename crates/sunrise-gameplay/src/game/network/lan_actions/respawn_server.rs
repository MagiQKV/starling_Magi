use super::*;
use crate::game::server_side::lan_crafting::NO_RECORD;
use crate::game::server_side::levels::LevelId;
use crate::game::server_side::players::{Players, ServerPlayers, ServerPlayersRef};
use crate::game::server_side::respawn_scope::RemovedPlayer;
use crate::game::{commands::Target, server_travel::SpawnAction};
use sunrise_sim::lan::{GuestRead, PlayerBodies as _, PlayerProgress as _, PlayerRecords as _};

/// The live mob body of entity `id` in the level in place.
fn live_mob(
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::mobs::MobRead<'_>> {
    let store = &lp.common.lv.store;
    match store.by_id(mod_api::EntityId::new(id)?)? {
        sunrise_sim::store::occupant::ServerOccupant::Entity(key) => {
            sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, store, key)
                .filter(|read| !read.base.is_removed())
        }
        sunrise_sim::store::occupant::ServerOccupant::Player(_) => None,
    }
}

impl crate::game::ServerGame<'_> {
    /// Where a guest stands and whether it sneaks, from its record.
    fn guest_stance(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        g: &sunrise_sim::lan::guest::Guest,
    ) -> ([f64; 3], bool) {
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let body = players.body_view(g.player).expect(NO_RECORD);
        (body.body.position(), body.presence.sneaking)
    }
    /// Whether a living guest's health has run out, from its record.
    fn guest_dying(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        g: &sunrise_sim::lan::guest::Guest,
    ) -> bool {
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let body = players.body_view(g.player).expect(NO_RECORD);
        !body.death.dead && body.body.health() <= 0.0
    }
    /// `handleClientCommand(PERFORM_RESPAWN)` calls PlayerList, not ServerPlayer.teleport.
    pub(in crate::game) fn commit_player_respawn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let mut players =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        let Some((end_conquered, dead)) = host.hub.update_guest(conn, |guest| {
            let dead = players.body_view(guest.player).expect(NO_RECORD).death.dead;
            let progress = players.progress_parts(guest.player).expect(NO_RECORD);
            (
                std::mem::take(&mut progress.data.won_game),
                dead && !guest.respawning,
            )
        }) else {
            return;
        };
        if end_conquered || dead {
            self.queue_spawn_trip(
                lp,
                conn,
                SpawnAction::Replace {
                    was_death: !end_conquered,
                },
            );
        }
    }
    /// `SculkCatalystBlockEntity.CatalystListener`'s trigger on a player's
    /// death: for the player the dying guest's combat record credits
    /// (`LivingEntity.getKillCredit`), with the death's `killing_blow`.
    pub(in crate::game::server_side) fn guest_catalyst_trigger(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        conn: u32,
        at: [f64; 3],
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let now = self.level_data.game_time;
        let combat = self.guest_combat_record(lp, conn);
        let player_credit = combat.and_then(|c| c.player_credit(now));
        let who = if let Some(credit) = player_credit {
            self.resolve_player_credit(lp, credit)
        } else {
            combat.and_then(|c| c.kill_credit(now)).and_then(|id| {
                if self.server.players.actor_conn().is_none()
                    && lp
                        .common
                        .pl
                        .player
                        .as_ref()
                        .is_some_and(|p| p.entity_id as u32 == id)
                {
                    Some(None)
                } else {
                    host.hub
                        .guests
                        .iter()
                        .find(|g| g.entity_id as u32 == id)
                        .map(|g| Some(g.conn))
                }
            })
        };
        let Some(who) = who else { return };
        let (damage, attacker) = combat
            .and_then(|c| c.killing_blow())
            .unwrap_or_else(|| ("minecraft:player_attack".into(), None));
        let g = &host.hub.guests[gi];
        let game_mode = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
            .mode_view(g.player)
            .expect(NO_RECORD)
            .game_mode();
        let view = sunrise_sim::advancements::EntityView {
            kind: "minecraft:player".into(),
            position: at,
            sneaking: self.guest_stance(lp, g).1,
            input_sneak: g.input & 32 != 0,
            gamemode: Some(
                match game_mode {
                    1 => "creative",
                    2 => "adventure",
                    3 => "spectator",
                    _ => "survival",
                }
                .into(),
            ),
            ..Default::default()
        };
        // The damage's causing entity: the player in place, another guest, or
        // a mob (`DamageSource.getEntity`).
        let source = attacker.and_then(|id| {
            if self.server.players.actor_conn().is_none()
                && lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .is_some_and(|p| p.entity_id as u32 == id)
            {
                Some(self.player_entity_for_any(lp, &["minecraft:kill_mob_near_sculk_catalyst"]))
            } else {
                host.hub
                    .guests
                    .iter()
                    .find(|g| g.entity_id as u32 == id)
                    .map(|g| {
                        let (position, sneaking) = self.guest_stance(lp, g);
                        sunrise_sim::advancements::EntityView {
                            kind: "minecraft:player".into(),
                            position,
                            sneaking,
                            input_sneak: g.input & 32 != 0,
                            ..Default::default()
                        }
                    })
                    .or_else(|| {
                        live_mob(lp, id).map(|r| self.mob_entity(lp, r.mob, r.base, r.synced))
                    })
            }
        });
        let projectile = match damage.as_str() {
            "minecraft:arrow" => Some("minecraft:arrow"),
            "minecraft:fireball" | "minecraft:small_fireball" => Some("minecraft:fireball"),
            "minecraft:wither_skull" => Some("minecraft:wither_skull"),
            "minecraft:fireworks" => Some("minecraft:firework_rocket"),
            _ => None,
        };
        let blow = sunrise_sim::advancements::DamageView {
            kind: damage,
            // DamageSource.isDirect: the causing entity is the direct one.
            is_direct: projectile.is_none(),
            direct: match projectile {
                Some(kind) => Some(sunrise_sim::advancements::EntityView {
                    kind: kind.into(),
                    position: at,
                    ..Default::default()
                }),
                None => source.clone(),
            },
            source,
            ..Default::default()
        };
        // CatalystListener: trigger(player, killedEntity, damageSource).
        match who {
            None => self.trigger_killed_as(
                lp,
                "minecraft:kill_mob_near_sculk_catalyst",
                &view,
                Some(&blow),
            ),
            Some(kconn) => {
                self.as_player(lp, kconn, |g, lp| {
                    g.trigger_killed_as(
                        lp,
                        "minecraft:kill_mob_near_sculk_catalyst",
                        &view,
                        Some(&blow),
                    );
                });
            }
        }
    }
    /// The combat history follows the body into and out of an acting turn.
    pub(in crate::game) fn guest_combat_record<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> Option<&'a crate::game::combat::CombatTracker> {
        if self.server.players.actor_conn() == Some(conn) {
            Some(&lp.pl.combat.0)
        } else {
            let key = Players::key_of(self.server.lan.as_ref()?, conn)?;
            self.view_player(lp, key).ok()?.server().combat.0.record()
        }
    }
    /// The scalar death-tail/death-message source. `living_death` uses the
    /// full accepted hit retained on the body instead.
    pub(in crate::game::server_side) fn guest_damage_source(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> (String, u32) {
        let cause = if self.server.players.actor_conn() == Some(conn) {
            lp.common.pl.death_cause.as_deref()
        } else {
            self.server
                .lan
                .as_ref()
                .and_then(|host| self.server.players.by_conn(host, conn))
                .and_then(|p| p.common.death_cause.as_deref())
        };
        let (damage_type, attacker) = match cause {
            Some("death.attack.genericKill") => ("minecraft:generic_kill", 0),
            _ => self
                .guest_combat_record(lp, conn)
                .and_then(|tracker| tracker.last_blow())
                .unwrap_or(("minecraft:generic", 0)),
        };
        (damage_type.to_owned(), attacker)
    }
    /// `ServerPlayer.die`'s message from a guest's own `CombatTracker`, which
    /// sits in the guest's boxes between turns.
    pub(in crate::game::server_side) fn guest_death_message(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        me: sunrise_game_data::text::Text,
    ) -> sunrise_game_data::text::Text {
        if self.server.players.actor_conn() == Some(conn) {
            return self.combat_death_message_for(lp, me);
        }
        let suspended = self.server.players.conn_suspended(conn);
        let mut tracker = match self
            .server
            .lan
            .as_ref()
            .and_then(|host| self.server.players.by_conn_mut(host, conn))
        {
            Some(play) if !suspended => {
                play.server.combat.0.start();
                std::mem::take(&mut play.server.combat.0)
            }
            _ => crate::game::combat::PlayerCombat::new(),
        };
        std::mem::swap(&mut lp.pl.combat.0, &mut tracker);
        let text = self.combat_death_message_for(lp, me);
        std::mem::swap(&mut lp.pl.combat.0, &mut tracker);
        if !suspended
            && let Some(play) = self
                .server
                .lan
                .as_ref()
                .and_then(|host| self.server.players.by_conn_mut(host, conn))
        {
            play.server.combat.0 = tracker;
        }
        text
    }
    /// Use the killed player's random when computing their experience reward.
    fn guest_kill_experience(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        killer: Option<u32>,
        amount: i32,
    ) -> i32 {
        let Some(killer) = killer else { return amount };
        let mut value = amount;
        self.with_dying_guest(lp, conn, |game, lp| {
            let Some(victim) = lp.common.pl.player.as_ref() else {
                return;
            };
            let clocks = game.common.ui.clocks.loot_values();
            let ctx = sunrise_items::enchant::EffectContext {
                this: Some("minecraft:player"),
                this_motion: Some((victim.fall_distance, victim.fall_flying || victim.flying)),
                clocks: Some(&clocks),
                ..Default::default()
            };
            let mut random = victim.random.clone();
            value = game.kill_experience(lp, killer, ctx, &mut random, amount);
            if let Some(victim) = lp.common.pl.player.as_mut() {
                victim.random = random;
            }
        });
        value
    }

    /// `ServerPlayer.die` for a guest whose health has run out: the death
    /// message, the loot and experience, the death screen.
    pub fn guest_die(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        conn: u32,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let guest = &host.hub.guests[gi];
        let id = guest.entity_id;
        let acting = self.server.players.actor_conn() == Some(conn);
        if !self.guest_dying(lp, guest) {
            return;
        }
        // The fatal source, for the death hooks.
        let fatal =
            (!mod_api::__private::mods().is_empty()).then(|| self.guest_fatal_source(lp, gi, conn));
        if self.guest_death_canceled(lp, gi, fatal.as_ref()) {
            return;
        }
        // A dead player carries no mob a mod seated on it.
        self.eject_player_riders(lp, Some(id as u32));
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let g = &host.hub.guests[gi];
        if self.guest_dying(lp, g) {
            let (uuid, name, player) = (g.uuid, g.name.clone(), g.player);
            let here = host.hub.here(lp.lv.hub_level(), g);
            let (at, eye, xp, spectator) = if acting {
                let Some(body) = lp.common.pl.player.as_ref() else {
                    return;
                };
                (
                    [body.position.x, body.position.y, body.position.z],
                    f64::from(body.dimensions.eye_height),
                    lp.common.pl.experience,
                    self.common.spectator(&lp.common),
                )
            } else {
                let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
                let read = GuestRead::of(g, &players).expect(NO_RECORD);
                (
                    read.body.body.position(),
                    read.eye_height(),
                    read.progress.experience,
                    read.spectator(),
                )
            };
            let last_death = Some((g.dimension.clone(), at.map(|v| v.floor() as i32)));
            let reward = xp.death_reward(
                self.common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::KEEP_INVENTORY)
                    || spectator,
            );
            let drops = (!spectator).then(|| [at[0], at[1] + eye - f64::from(0.3f32), at[2]]);
            let hook_id = self
                .common
                .own_hook(&lp.common, uuid)
                .and_then(|(key, _)| lp.common.lv.store.base(key).map(|base| base.id.get()));
            if let Some(hook_id) = hook_id {
                self.remove_fishing_hook(lp, hook_id);
            }
            let cause = if acting {
                lp.common.pl.mining = None;
                lp.pl.destroy_delay = 0;
                lp.common.pl.using = None;
                lp.pl.data.last_death = last_death;
                lp.common.pl.death_cause.take()
            } else {
                self.guest_forget_digging(lp, conn);
                self.server.lan.as_ref().and_then(|host| {
                    self.server
                        .players
                        .by_conn_mut(host, conn)
                        .and_then(|play| {
                            play.server.data.last_death = last_death;
                            play.common.death_cause.take()
                        })
                })
            };
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl)
                .body_parts(player)
                .expect(NO_RECORD)
                .death
                .dead = true;
            let synced_body = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
                .current_player_body(player);
            if let Some(body) = synced_body {
                self.sync_player_store_body(lp, body);
            }
            // ServerPlayer.die opens with `gameEvent(ENTITY_DIE)` at the player:
            // sculk sensors and wardens hear the death.
            if here {
                self.with_dying_guest(lp, conn, |game, lp| {
                    let ctx = game.player_context(lp, None);
                    game.post_game_event(lp, "minecraft:entity_die", at, ctx);
                });
            }
            // `getKillCredit`, as the death finds it.
            let killer = self.guest_kill_credit_type(lp, conn);
            // ServerPlayer.die: the neutral mobs near a guest in this level
            // forget their anger at them.
            if here {
                self.tell_neutral_mobs_player_died(lp, at, Some(conn));
            }
            // The death's last blow, read before the death message empties the
            // combat record: ServerPlayer.die's triggers read it from a record
            // that CombatTracker.recheckStatus clears only at the end of die.
            let killing = self
                .guest_combat_record(lp, conn)
                .and_then(|c| c.killing_blow());
            // ServerPlayer.die: with showDeathMessages, the message goes to
            // the dying player's death screen and to everyone the team lets
            // see it; without it, the death screen gets an empty one.
            let message = if self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SHOW_DEATH_MESSAGES)
            {
                let me = self.common.player_text(&name, uuid);
                let text = match cause.as_deref() {
                    Some(key) => sunrise_game_data::text::Text::translate(key, &[me]),
                    None if at[1] < lp.common.lv.world.below_world_y() => {
                        sunrise_game_data::text::Text::translate("death.attack.outOfWorld", &[me])
                    }
                    None => self.guest_death_message(lp, conn, me),
                };
                let message = sunrise_sim::lan::data::component_nbt(&text.component());
                let board = &self.common.score.board;
                let Some(host) = self.server.lan.as_ref() else {
                    return;
                };
                host.hub.system_message_to(message.clone(), |other| {
                    sunrise_game_data::scoreboard::death_message_reaches(board, &name, other)
                });
                if self.common.is_dedicated_server() {
                    crate::game::dedicated::events::record(
                        "death",
                        &name,
                        uuid,
                        serde_json::json!({ "message": text.plain() }),
                    );
                    // Only a message for everyone is logged (`broadcastSystemMessage`).
                    if board.players_team(&name).is_none_or(|t| {
                        t.death_message_visibility
                            == sunrise_game_data::scoreboard::Visibility::Always
                    }) {
                        crate::game::dedicated::log(
                            "INFO",
                            &format!("System chat: {}", text.plain()),
                        );
                    }
                }
                message
            } else {
                literal("")
            };
            let Some(host) = self.server.lan.as_mut() else {
                return;
            };
            host.hub.send_to(
                conn,
                &C::PlayerCombatKill(play::PlayerCombatKill { id, message }),
            );
            // LivingEntity.die: the death animation, the dying player included.
            host.hub.entity_event(lp.lv.hub_level(), id, 3);
            // LivingDropsEvent: the source living_death heard, even with no
            // combat entry (`/kill`), and the last-hurt-by-player memory.
            let recently_hit = self
                .guest_combat_record(lp, conn)
                .is_some_and(|c| c.recently_hit_by_player(self.level_data.game_time));
            let dropping = sunrise_gameplay_common::game::creatures::DyingDrops {
                entity: id as u32,
                kind: "minecraft:player",
                player: Some(uuid),
                source: fatal.as_ref().map(|fatal| fatal.source()),
                recently_hit,
            };
            // LivingEntity.die: the death is heard, and a sculk catalyst
            // nearby takes the experience (before the loot is dropped), as it
            // does for a mob.
            let killing_entity = killing.as_ref().and_then(|(_, attacker)| *attacker);
            let mut catalyst_xp = 0;
            let consumed = self.catalyst_takes_experience(lp, at, |game, lp| {
                catalyst_xp = game
                    .guest_kill_experience(lp, conn, killing_entity, reward as i32)
                    .max(0) as u32;
                catalyst_xp
            });
            // CatalystListener: with experience to take, the player who last
            // hurt them gets KILL_MOB_NEAR_SCULK_CATALYST.
            if consumed && catalyst_xp > 0 {
                self.guest_catalyst_trigger(lp, gi, conn, at);
            }
            // ServerPlayer.die: a spectator never reaches dropAllDeathLoot. As
            // NeoForge's `dropAllDeathLoot`, the mods hear the experience
            // (`living_experience_drop`) before the item list (`living_drops`);
            // the orbs still join the level after the items.
            let orbs = drops.is_some().then(|| {
                // LivingEntity.dropExperience: Player.isAlwaysExperienceDropper.
                let now = self.level_data.game_time;
                let suspended = self.server.players.conn_suspended(conn);
                let attacker = if mod_api::__private::mods().is_empty() {
                    None
                } else {
                    let credit = if acting {
                        lp.pl.combat.0.take_hurt_by_player(now)
                    } else {
                        self.server
                            .lan
                            .as_ref()
                            .filter(|_| !suspended)
                            .and_then(|host| self.server.players.by_conn_mut(host, conn))
                            .and_then(|p| p.server.combat.0.record_mut())
                            .and_then(|c| c.take_hurt_by_player(now))
                    };
                    credit.and_then(|c| self.resolve_player_credit(lp, c).map(|_| c.0))
                };
                let reward = self.guest_kill_experience(lp, conn, killing_entity, reward as i32);
                self.living_experience_drop(lp, id as u32, "minecraft:player", attacker, reward)
            });
            // ServerPlayer.die: the drops, the deathCount objectives, the
            // experience (`dropAllDeathLoot`), then a kill credit's `killed_by`,
            // awardKillScore and wither rose, then `deaths` and the two timers.
            self.with_dying_guest(lp, conn, |game, lp| {
                if let Some(eyes) = drops {
                    game.drop_inventory(lp, eyes, &dropping);
                }
                game.score_player_died(lp);
                if let Some(kind) = &killer {
                    game.award_stat(lp, "killed_by", kind, 1);
                }
            });
            // The experience the catalyst took does not drop
            // (`Player.skipDropExperience`), and `dropAllDeathLoot` drops it
            // before the rose.
            if let Some(reward) = orbs
                && !consumed
            {
                self.spawn_orbs(lp, at, reward as u32);
            }
            self.guest_killed_player_trigger(lp, conn, at, killing);
            self.guest_award_kill_score(lp, conn, at);
            self.with_dying_guest(lp, conn, |game, lp| {
                game.award_custom_stat(lp, "deaths", 1);
                lp.common.pl.stats.reset_death_timers();
            });
            // `ServerPlayer.die`'s `broadcastEntityEvent`, after the message,
            // the loot and the experience: Fabric's AFTER_DEATH. The source is
            // the one `living_death` heard, so a death it cancelled returns
            // above and is never told here.
            if let Some(fatal) = &fatal
                && mod_api::__private::listened(mod_api::HookId::LivingDeathPost)
            {
                self.native_living_death_post(
                    lp,
                    mod_api::__private::LivingDeathPostCall {
                        entity: id as u32,
                        kind: "minecraft:player",
                        damage_type: &fatal.damage_type,
                        attacker: fatal.causing,
                        player: Some(uuid),
                        credited_player: None,
                        message_key: cause.as_deref(),
                    },
                );
            }
        }
    }
    /// The entity behind a combat record's id, as `trigger`'s predicates see
    /// it: an installed, displaced or parked player, or a mob.
    pub(in crate::game) fn guest_entity_view(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        trigger: &str,
    ) -> Option<sunrise_sim::advancements::EntityView> {
        use sunrise_sim::advancements::EntityView;
        match self.combat_player(lp, id) {
            // `player_entity_for` takes `&mut self` (the compound for `nbt`);
            // this view of the killer has the player's records without it.
            Some(CombatPlayer::Actor) => Some(self.player_entity_for_any(lp, &[trigger])),
            Some(CombatPlayer::Home { row: None, .. }) => {
                let suspension = self
                    .server
                    .players
                    .suspension(crate::game::server_side::players::Member::Console)?;
                self.displaced_player_entity_for(lp, suspension, trigger)
            }
            Some(CombatPlayer::Home { row: Some(g), .. })
                if self.server.players.conn_suspended(g.conn) =>
            {
                let suspension = self.server.players.suspension_of_conn(g.conn)?;
                self.displaced_player_entity_for(lp, suspension, trigger)
            }
            Some(CombatPlayer::Home { row: Some(g), .. }) => Some(EntityView {
                kind: "minecraft:player".into(),
                position: g.body.body.position(),
                sneaking: g.body.presence.sneaking,
                input_sneak: g.input & 32 != 0,
                ..Default::default()
            }),
            None => live_mob(lp, id).map(|r| self.mob_entity(lp, r.mob, r.base, r.synced)),
        }
    }
    /// The type of the entity a dying guest's combat record credits with the
    /// kill (`LivingEntity.getKillCredit`): a player (the one in place or a
    /// guest), a mob (one gone already credits nobody, as vanilla's reference
    /// no longer resolves), a mob whose own blast this tick killed the guest,
    /// or the ender dragon.
    pub(in crate::game::server_side) fn guest_kill_credit_type(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
    ) -> Option<String> {
        let id = self
            .guest_combat_record(lp, conn)?
            .kill_credit(self.level_data.game_time)?;
        if self.combat_player(lp, id).is_some() {
            return Some("minecraft:player".into());
        }
        if let Some(r) = live_mob(lp, id) {
            return Some(r.mob.kind.id.clone());
        }
        // A mob that blew up this tick has left the list, but vanilla's player
        // dies inside that blast, before the source is discarded.
        if let Some((_, kind)) = lp
            .pl
            .combat
            .0
            .exploded_kinds
            .iter()
            .rfind(|(m, _)| *m == id)
        {
            return Some(kind.clone());
        }
        let store = &lp.common.lv.store;
        match store.by_id(mod_api::EntityId::new(id)?)? {
            sunrise_sim::store::occupant::ServerOccupant::Entity(key) => lp
                .common
                .lv
                .bodies
                .dragons
                .contains(key)
                .then(|| "minecraft:ender_dragon".into()),
            sunrise_sim::store::occupant::ServerOccupant::Player(_) => None,
        }
    }
    pub fn guest_respawn(&mut self, lp: &mut crate::game::server_side::ServerTurn, conn: u32) {
        let Some((player, body)) = self.record_of_conn(conn) else {
            return;
        };
        self.after_commit(
            lp,
            sunrise_gameplay_common::game::transactions::After::PlayerRespawn { player, body },
        );
    }
    /// PlayerList.respawn, after its TeleportTransition and NeoForge's redirect are final.
    pub(in crate::game::server_side) fn place_cloned_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        removed: &mut Option<RemovedPlayer>,
    ) {
        self.place_removed_player(lp, removed, true);
    }

    /// The recovery placement without any mod callback at the level `key` names; an operand it cannot place is quarantined, never dropped.
    pub(in crate::game) fn place_retained_raw(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        removed: RemovedPlayer,
        key: sunrise_gameplay_common::game::transactions::LevelKey,
    ) {
        let conn = removed.conn;
        let mut slot = Some(removed);
        if let Err(refused) = self.in_level_key(lp, key, |g, lp| {
            g.place_removed_player(lp, &mut slot, false)
        }) {
            log::error!(
                "the removed player of connection {conn} could not be placed in {}: {refused:?}",
                key.dim.id()
            );
        }
        if let Some(kept) = slot {
            self.server
                .orphaned
                .keep_loan(key, "removed_player", Box::new(kept));
        }
    }

    /// Restores and places the removed player; the operand stays in `slot` until the server body is installed and `finish_respawn` has placed it.
    fn place_removed_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: &mut Option<RemovedPlayer>,
        hooks: bool,
    ) {
        let Some(removed) = slot.as_ref() else {
            return;
        };
        let (conn, begun) = (removed.conn, removed.begun);
        if !begun && !self.begin_removed_player(lp, slot, hooks) {
            return;
        }
        self.finish_removed_player(lp, slot, hooks, conn);
    }

    /// The replacement's restore and its respawn packets; true once the operand is marked `begun`.
    fn begin_removed_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: &mut Option<RemovedPlayer>,
        hooks: bool,
    ) -> bool {
        let Some(removed) = slot.as_mut() else {
            return false;
        };
        let (conn, to, was_death, copy, missing) = (
            removed.conn,
            removed.to,
            removed.was_death,
            removed.copy,
            removed.missing,
        );
        let copy_spawn = copy && hooks;
        let Some(key) = self.command_guest(conn).map(|g| g.player) else {
            return false;
        };
        let (old_spawn, old_saved, old_config) = {
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            let Some(state) = players.respawn(key) else {
                return false;
            };
            (state.legacy, state.to_saved(), state.live())
        };
        if let Some(host) = self.server.lan.as_ref()
            && let Some(play) = self.server.players.by_conn_mut(host, conn)
        {
            play.server.inventory_heard = None;
            play.server.level_up_sound = Default::default();
            play.server.respawn.legacy = None;
        }
        let keep_inventory_rule = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::KEEP_INVENTORY);
        let motion = self.common.motion;
        if !self.restore_cloned_player(
            lp,
            removed,
            to.dim,
            hooks,
            |g, player, body, progress, mode| {
                let previous = body.body.take();
                body.body.set_impulse_grace(None);
                body.body.set_fall_particles(None);
                let food = (!was_death)
                    .then(|| previous.as_ref().map(|old| old.health.food))
                    .flatten();
                // Entity's constructor starts it at the origin; snapTo follows clone and copy.
                g.place(body, [0.0; 3]);
                (*body.yaw, *body.pitch) = (0.0, 0.0);
                let entity_id = g.entity_id;
                let made = body.body.install(|_| {
                    let at = sunrise_core::geometry::Vec3::new(0.0, 0.0, 0.0);
                    let mut made = sunrise_sim::motion::PlayerMotion::new(motion, at);
                    made.entity_id = entity_id;
                    Box::new(made)
                });
                if let Some(previous) = previous {
                    made.apply_saved_attributes(Some(&previous.carried_attributes(!was_death)));
                    (made.hurt_log, made.attack_log) = (previous.hurt_log, previous.attack_log);
                }
                if was_death {
                    // ServerPlayer.restoreFrom: max health after copying the old base attributes.
                    let max_health = made.max_health();
                    body.body.set_health(max_health);
                }
                *mode.respawn_saved = None;
                if was_death {
                    body.death.dead = false;
                    body.death.death_canceled = false;
                    body.death.death_time = 0;
                    body.body.set_food(20, 5.0);
                    let mut xp = *progress.experience;
                    let keep_inventory = keep_inventory_rule || mode.mode() == GameMode::Spectator;
                    if !keep_inventory {
                        player.items.inventory.fill(None);
                        player.items.armor.fill(None);
                        *player.items.offhand = None;
                        *player.items.equipment = Default::default();
                        *player.selected = 0;
                        // ServerPlayer.restoreFrom copies Score with the inventory and XP.
                        *progress.score = 0;
                    }
                    xp.respawn(keep_inventory);
                    *progress.effects = Default::default();
                    *progress.experience = xp;
                }
                if let Some(food) = food {
                    body.body.set_food(food.food, food.saturation);
                }
                g.apply_loaded_motion(body, progress.as_ref(), mode.view(), false);
                if let Some(motion) = body.body.motion_mut() {
                    if let Some(food) = food {
                        // Exhaustion and the heal timer ride along; food and saturation are already set.
                        motion.health.food = food;
                    }
                    if !was_death {
                        for effect in &progress.effects.list {
                            motion.write_effect_modifiers(
                                effect.registry_index,
                                Some(effect.amplifier),
                            );
                        }
                    }
                }
            },
            |game, lp| {
                if !copy_spawn {
                    return;
                }
                // NeoForge's setRespawnPosition event can veto the copy without
                // undoing a point already set by a clone listener.
                let legacy = old_config.is_none().then_some(old_spawn).flatten();
                let config = old_config.or_else(|| {
                    legacy.map(|at| {
                        RespawnConfig::forced(
                            Dim::Overworld,
                            at.components().map(|c| c.floor() as i32),
                            0.0,
                            0.0,
                        )
                    })
                });
                game.as_player(lp, conn, |g, lp| {
                    if !g.set_respawn_point(lp, config) {
                        return;
                    }
                    // Keep the save's legacy point as a literal position, not a block lookup.
                    if let Some(at) = legacy {
                        lp.pl.respawn.set_legacy(at);
                    }
                    // A config in a missing dimension is preserved in the save.
                    if config.is_none() {
                        lp.pl.respawn.saved = old_saved;
                    }
                });
            },
        ) {
            return false;
        }
        let Some(i) = self
            .server
            .lan
            .as_ref()
            .and_then(|h| h.hub.guests.connection_index(conn))
        else {
            return false;
        };
        let clock_rate = self.network_clock_rate();
        let world_spawn = self.world_spawn_position();
        let ctx = TickCtx {
            level: lp.lv.hub_level(),
            world: &mut lp.common.lv.world,
            next_entity: &mut self.server.next_entity,
            game_time: self.common.level_data.game_time,
            spawn: world_spawn,
            spawn_angle: self.common.level.world_spawn_angle,
            spawn_dimension: sunrise_gameplay_common::game::Dim::of_world_spawn(&self.common.level)
                .id(),
            sea_level: lp
                .common
                .lv
                .end
                .locator()
                .map_or(63, |terrain| terrain.sea_level()),
            difficulty: i32::from(self.common.ui.difficulty),
            difficulty_locked: self.common.level.difficulty_locked,
            clock_rate,
            tick_rate: self.common.clock.rate(),
            tick_frozen: self.common.clock.frozen(),
            tick_steps: self.common.clock.step_state(),
            collision: Some(self.common.collision),
            border: &lp.common.lv.border,
            streaming: Some(&lp.lv.streaming),
            ticking: Some(lp.lv.chunk_ticking.tickets.levels()),
        };
        let mut respawn_viewer = None;
        if let Some(host) = self.server.lan.as_mut() {
            respawn_viewer = host.hub.guests.get(i).map(|g| g.incarnation());
            if missing {
                host.hub.missing_respawn_block(conn);
            }
            host.hub.begin_respawn(
                i,
                [to.at.x, to.at.y, to.at.z],
                Some([to.yaw, to.pitch]),
                !was_death,
                &ctx,
                &mut ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl),
            );
        }
        if let Some(incarnation) = respawn_viewer {
            self.remove_viewer_from_all_levels(lp, incarnation, None);
        }
        if let Some(operand) = slot.as_mut() {
            operand.begun = true;
        }
        true
    }

    /// The rest of `PlayerList.respawn` after the respawn packets: the command tree (hooked placements only), `finish_respawn`, then the commit that releases the operand.
    fn finish_removed_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: &mut Option<RemovedPlayer>,
        hooks: bool,
        conn: u32,
    ) {
        let Some(i) = self
            .server
            .lan
            .as_ref()
            .and_then(|h| h.hub.guests.connection_index(conn))
        else {
            return;
        };
        let was_death = slot.as_ref().is_some_and(|removed| removed.was_death);
        if hooks {
            self.send_player_command_tree(lp, conn);
        }
        if let Some(host) = self.server.lan.as_mut() {
            host.hub.finish_respawn(
                i,
                &mut ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl),
            );
        }
        let Some(committed) = slot.take() else {
            return;
        };
        if let Some(kept) = committed.attachments {
            // Only the raw placement leaves them: copying runs mod codecs.
            self.server.orphaned.keep_loan(
                sunrise_gameplay_common::game::transactions::LevelKey::of(&lp.common.lv),
                "retained_attachments",
                Box::new(kept),
            );
        }
        self.bind_player_attachments(lp, conn, false);
        // The listener follows the new body before any callback can unwind past it.
        self.adopt_respawned_body(conn);
        if let Some((key, incarnation)) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.player, g.incarnation()))
            && let Some(guard) = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
                .body_view(key)
                .and_then(|view| view.body.current_guard())
        {
            self.register_settled_guest_body(lp, key, guard, incarnation);
        }
        if hooks
            && mod_api::__private::listened(mod_api::HookId::PlayerRespawned)
            && let Some(guest) = self.command_guest(conn)
        {
            let (uuid, name) = (guest.uuid, guest.name.clone());
            self.as_player(lp, conn, |g, lp| {
                g.native_player_respawned(lp, uuid, &name, !was_death)
            });
        }
        if !hooks {
            return;
        }
        if !was_death {
            self.as_player(lp, conn, |g, lp| {
                g.trigger_changed_dimension(
                    lp,
                    sunrise_gameplay_common::game::Dim::End,
                    sunrise_gameplay_common::game::Dim::Overworld,
                )
            });
        } else {
            if let Some(config) = self.command_guest(conn).and_then(|g| {
                ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
                    .respawn(g.player)?
                    .live()
            }) {
                // PlayerList.respawn uses Level.getBlockState, which loads the saved point's
                // column to FULL (unless it is outside the level's addressable bounds).
                let anchor = match LevelId::loaded(lp, self, config.dim) {
                    None => false,
                    Some(level) => match self.run_in_level(lp, level, |g, lp| {
                        let [x, y, z] = config.pos;
                        let chunk = (x >> 4, z >> 4);
                        if !lp.common.lv.world.shape.contains_y(y) {
                            false
                        } else if g.load_full_chunk(lp, None, chunk).is_ok() {
                            g.common.is_anchor(lp.common.lv.world.block(x, y, z))
                        } else {
                            log::error!(
                                "could not load the respawn sound's saved point at {config:?}"
                            );
                            false
                        }
                    }) {
                        Ok(anchor) => anchor,
                        Err(e) => {
                            log::error!(
                                "could not enter {} for the respawn sound: {e:?}",
                                config.dim.id()
                            );
                            false
                        }
                    },
                };
                // Send only to this connection, using the placement level's RNG.
                if anchor {
                    let seed = lp.common.lv.world.random.get_mut().next_long();
                    self.play_sound_to(
                        lp,
                        Target::Guest(conn),
                        "minecraft:block.respawn_anchor.deplete",
                        config.pos.map(f64::from),
                        1.0,
                        1.0,
                        mod_api::SoundSource::Blocks.index(),
                        seed,
                    );
                }
            }
            let Some(guest) = self.command_guest(conn) else {
                return;
            };
            let (uuid, name, key) = (guest.uuid, guest.name.clone(), guest.player);
            let Some(from) = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl)
                .mode_view(key)
                .map(|mode| mode.mode)
            else {
                return;
            };
            if !self.common.level.hardcore || from == GameMode::Spectator {
                return;
            }
            let (mut cancel, mut to) = (false, GameMode::Spectator);
            self.native_player_game_mode_changed(lp, uuid, &name, from, &mut to, &mut cancel);
            if !cancel && to != from {
                if let Some(host) = self.server.lan.as_mut() {
                    let mut players =
                        ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
                    host.hub.set_game_mode(
                        conn,
                        to.id(),
                        &lp.common.lv.world,
                        Some(self.common.collision),
                        &mut players,
                    );
                }
                if let Some(body) = self.server.players.player_body_of(key) {
                    self.sync_player_store_body(lp, body);
                }
            }
        }
    }
    /// `handleClientCommand` takes the player `PlayerList.respawn` returned.
    fn adopt_respawned_body(&mut self, conn: u32) {
        if let Some(host) = self.server.lan.as_mut()
            && let Some(i) = host.hub.guests.connection_index(conn)
        {
            host.hub.adopt_respawned_body(i);
        }
    }
    /// Player.remove in the source level. The close hook still writes the old player's map.
    pub fn remove_old_player_for_clone(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        was_death: bool,
    ) {
        let entity = self.prepare_old_player_removal(lp, conn, was_death);
        self.unlink_old_player(lp, conn, entity);
    }

    /// The callbacks that precede the removal: the riders get off and the menus close. The placed player's entity id.
    pub(in crate::game) fn prepare_old_player_removal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        was_death: bool,
    ) -> Option<u32> {
        let entity = self
            .server
            .lan
            .as_ref()
            .and_then(|h| h.hub.guest(conn))
            .filter(|g| g.placed)
            .map(|g| g.entity_id as u32)?;
        self.eject_player_riders(lp, Some(entity));
        self.guest_close_menus(
            lp,
            conn,
            if was_death {
                MenuRemoval::Killed
            } else {
                MenuRemoval::ChangedDimension
            },
        );
        Some(entity)
    }

    /// The irreversible, callback-free removal: `slot` holds the player in the same step that unlinks its body.
    pub(in crate::game) fn remove_record_raw(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: Option<u32>,
        removed: RemovedPlayer,
        slot: &mut Option<RemovedPlayer>,
    ) {
        let conn = removed.conn;
        *slot = Some(removed);
        self.unlink_old_player(lp, conn, entity);
    }

    fn unlink_old_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        entity: Option<u32>,
    ) {
        let Some(entity) = entity else {
            return;
        };
        let mut removed_viewer = None;
        if let Some(host) = self.server.lan.as_mut()
            && let Some(i) = host.hub.guests.connection_index(conn)
        {
            removed_viewer = host.hub.guests.get(i).map(|g| g.incarnation());
            host.hub.remove_player_for_respawn(
                i,
                &mut ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl),
            );
            if let Some(header) = self.server.players.guest_header_mut(host, conn) {
                header.attachments.retire();
                header.attachments.unbind_index();
            }
        }
        if let Some(incarnation) = removed_viewer {
            self.remove_viewer_from_all_levels(lp, incarnation, Some(entity));
        }
        self.entity_section_forget(lp, entity);
    }
    /// Run part of `ServerPlayer.die` on the victim's body. A hit that already
    /// has the body installed must not try to enter the same guest again.
    pub(in crate::game) fn with_dying_guest(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) {
        if self.server.players.actor_conn() == Some(conn) {
            f(self, lp);
        } else {
            self.as_player(lp, conn, f);
        }
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;
