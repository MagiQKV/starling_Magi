use super::{Arg, Context, R, Target, err};
use crate::game::commands::world_cmds::holder;
pub(in crate::game::server_side) use crate::game::commands::world_cmds::look_at;
use crate::game::commands::world_cmds::num;
use crate::game::commands::world_cmds::take_new_reinforcements;
use crate::game::commands::world_cmds::text_error;
use crate::game::server_side::minecarts_server::CartHit;
use sunrise_core::nbt::Tag;
use sunrise_core::random::RandomSource;
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::creatures::KnownCause;
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::{
    mobs::{Damage, Who},
    scoreboard_cmd::Tracker,
};

impl crate::game::ServerGame<'_> {
    /// ServerRecipeBook.addRecipes/removeRecipes for the player in place: how
    /// many recipe book displays changed (a transmute recipe has one per
    /// material count).
    pub fn change_recipes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        give: bool,
        recipes: &[String],
    ) -> i32 {
        if give {
            return self.award_recipes(lp, recipes) as i32;
        }
        let index = &server_world_stations!(self).recipe_index;
        let known = lp.pl.data.recipe_book.recipes.len();
        let removed = lp.pl.data.recipe_book.remove_recipes(index, recipes);
        let count = removed.len() as i32;
        if lp.pl.data.recipe_book.recipes.len() != known {
            self.invalidate_mod_book_placement_knowledge(lp);
        }
        // A network player's client drops them from its book.
        if self.server.players.actor_conn().is_some() && !removed.is_empty() {
            lp.pl.out.packets.push(C::RecipeBookRemove(
                sunrise_protocol::packets::recipes::RecipeBookRemove { ids: removed },
            ));
        }
        count
    }
    pub(in crate::game::server_side) fn cmd_particle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        use sunrise_level::particle_options::ParticleType;
        use sunrise_sim::lan::server_effects::{ServerParticle, ServerQueuedParticle};
        let (name, particle) = match ctx.get("name") {
            Some(Arg::Particle(opts)) => {
                use sunrise_gameplay_common::game::api_values::TryIntoEngine;
                let options = opts
                    .try_into_engine(self.items())
                    .map_err(|_| err("particle.invalidOptions", &[]))?;
                let name = options
                    .mod_particle
                    .as_deref()
                    .unwrap_or(options.ty.name())
                    .to_owned();
                let particle =
                    sunrise_gameplay_common::game::lan_particle_data::server_particle_from_options(
                        &options, None,
                    );
                (name, particle)
            }
            Some(Arg::Str(spec)) => {
                // ParticleArgument: `id` then optional SNBT options (`dust{color:[1,0,0],scale:2}`).
                let (name, options_text) = match spec.find('{') {
                    Some(i) => (&spec[..i], &spec[i..]),
                    None => (spec.as_str(), ""),
                };
                let ty = ParticleType::from_name(name)
                    .ok_or_else(|| err("particle.notFound", &[&name]))?;
                let opts = match sunrise_command::snbt::parse_fully(options_text) {
                    Ok(Tag::Compound(c)) if !options_text.is_empty() => Some(c),
                    _ => None,
                };
                let field = |key: &str| opts.as_ref().and_then(|c| c.get(&key.into()).cloned());
                let string = |t: &Tag| match t {
                    Tag::String(s) => Some(s.to_string_lossy()),
                    _ => None,
                };
                let particle = match ty {
                    // ItemParticleOption: an item id, or a stack {id, ...}.
                    ParticleType::Item => {
                        let id = match field("item") {
                            Some(Tag::String(s)) => s.to_string_lossy(),
                            Some(Tag::Compound(c)) => {
                                c.get_str("id").and_then(string).unwrap_or_default()
                            }
                            _ => String::new(),
                        };
                        let id = if id.contains(':') {
                            id
                        } else {
                            format!("minecraft:{id}")
                        };
                        Some(ServerParticle::item(sunrise_items::items::ItemStack::new(
                            &id, 1,
                        )))
                    }
                    ParticleType::ItemSlime
                    | ParticleType::ItemSnowball
                    | ParticleType::ItemCobweb => Some(ServerParticle::simple(ty)),
                    ParticleType::Block
                    | ParticleType::BlockCrumble
                    | ParticleType::FallingDust
                    | ParticleType::DustPillar
                    | ParticleType::BlockMarker => {
                        // BlockParticleOption: a block id, or {Name, Properties}.
                        let text = match field("block_state") {
                            Some(Tag::String(s)) => s.to_string_lossy(),
                            Some(Tag::Compound(c)) => {
                                let name = c.get_str("Name").and_then(string).unwrap_or_default();
                                let props: Vec<String> = match c.get_str("Properties") {
                                    Some(Tag::Compound(p)) => p
                                        .iter()
                                        .filter_map(|(k, v)| {
                                            string(v)
                                                .map(|v| format!("{}={v}", k.to_string_lossy()))
                                        })
                                        .collect(),
                                    _ => Vec::new(),
                                };
                                if props.is_empty() {
                                    name
                                } else {
                                    format!("{name}[{}]", props.join(","))
                                }
                            }
                            _ => String::new(),
                        };
                        let mut reader = sunrise_command::Reader::new(&text);
                        let block = sunrise_command::args::ArgType::BlockState
                            .parse(&mut reader, &self.common.ui.registries);
                        match block {
                            Ok(Arg::Block(b)) => {
                                let state = self.block_state(&b)?;
                                Some(ServerParticle::block(ty, state))
                            }
                            _ => Some(ServerParticle::simple(ty)),
                        }
                    }
                    // Every other type with options decodes its own codec
                    // (`ParticleTypes.CODEC`): dust, spells, sculk charge, shriek,
                    // geysers. A type without options keeps the defaults.
                    _ => {
                        let options = opts
                            .as_ref()
                            .and_then(|c| {
                                sunrise_gameplay_common::particle_options::particle_options(ty, c)
                            })
                            .unwrap_or_else(|| {
                                sunrise_level::particle_options::ParticleOptions::simple(ty)
                            });
                        sunrise_gameplay_common::game::lan_particle_data::server_particle_from_options(&options, None)
                    }
                };
                (name.to_owned(), particle)
            }
            _ => return Ok(0),
        };
        let pos = self
            .position_arg(lp, ctx, "pos")
            .unwrap_or_else(|| self.source_position(lp));
        // Vec3Argument.getVec3: the spread as given (relative parts from the
        // source), not a position to measure from the source.
        let delta = self.position_arg(lp, ctx, "delta").unwrap_or([0.0; 3]);
        let speed = match ctx.get("speed") {
            Some(Arg::Float(v)) => *v,
            _ => 0.0,
        };
        let count = match ctx.get("count") {
            Some(Arg::Int(c)) => *c,
            _ => 0,
        };
        // ParticleCommand.sendParticles: the viewers it reached, each within
        // 32 blocks (512 with `force`) of the particle's block centre.
        // Without viewers, every player (PlayerList.getPlayers).
        let viewers = if ctx.get("viewers").is_some() {
            self.entities(lp, ctx, "viewers", true)?
        } else {
            let acting = self.server.players.actor_conn();
            let guests = self.server.lan.iter().flat_map(|h| h.hub.online_players());
            lp.common
                .pl
                .player
                .as_ref()
                .filter(|_| !self.server.players.actor_fake())
                .map(|_| Target::Player)
                .into_iter()
                .chain(
                    guests
                        .filter(|g| Some(g.conn) != acting)
                        .map(|g| Target::Guest(g.conn)),
                )
                .collect()
        };
        let force = ctx.has("force");
        let limit = if force { 512.0 } else { 32.0 };
        let reached: Vec<Target> = viewers
            .into_iter()
            .filter(|&t| {
                if particle.as_ref().is_some_and(ServerParticle::is_mod) {
                    let conn = match t {
                        Target::Player => self.server.players.actor_conn(),
                        Target::Guest(conn) => Some(conn),
                        _ => None,
                    };
                    if conn.is_some_and(|conn| {
                        self.server
                            .lan
                            .as_ref()
                            .and_then(|host| host.hub.guest(conn))
                            .is_none_or(|g| !g.is_sunrise())
                    }) {
                        return false;
                    }
                }
                self.target_position(lp, t).is_some_and(|p| {
                    let c = p.map(|v| v.floor() + 0.5);
                    (c[0] - pos[0]).powi(2) + (c[1] - pos[1]).powi(2) + (c[2] - pos[2]).powi(2)
                        < limit * limit
                })
            })
            .collect();
        if reached.is_empty() {
            return Err(err("commands.particle.failed", &[]));
        }
        // ServerLevel.sendParticles: encode via the portable server particle codec,
        // preserving `override_limiter: force` and the exact reached recipient set.
        let packet = particle
            .as_ref()
            .and_then(|p| self.server.lan.as_ref()?.hub.server_particle(p))
            .map(|particle| {
                C::LevelParticles(play::LevelParticles {
                    particle,
                    override_limiter: force,
                    always_show: false,
                    pos,
                    dist: delta.map(|d| d as f32),
                    max_speed: [speed; 3],
                    count: count.max(0),
                    randomization: 0,
                })
            });
        let mut sent = 0;
        for t in reached {
            match (t, &packet) {
                (Target::Player, None) if self.server.lan.is_none() => {
                    if let Some(p) = &particle {
                        self.server.pending_particles.push(ServerQueuedParticle {
                            dimension: lp.common.lv.dim().id(),
                            particle: p.clone(),
                            at: pos,
                            spread: delta,
                            speed: [f64::from(speed); 3],
                            count: count.max(0),
                            randomization: 0,
                            except: None,
                        });
                        sent += 1;
                    }
                }
                (Target::Player, Some(p)) if self.server.players.actor_conn().is_some() => {
                    lp.pl.out.packets.push(p.clone());
                    sent += 1;
                }
                (Target::Guest(conn), Some(p)) => {
                    if let Some(host) = &self.server.lan {
                        host.hub.send_to(conn, p);
                        sent += 1;
                    }
                }
                _ => {}
            }
        }
        if sent == 0 {
            return Err(err("commands.particle.failed", &[]));
        }
        self.feedback(
            lp,
            Text::translate("commands.particle.success", &[Text::literal(name)]),
        );
        Ok(sent)
    }
    pub(in crate::game::server_side) fn cmd_rotate(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let targets = super::without_knots(self.entities(lp, ctx, "target", false)?)?;
        let Some(t) = targets.first().copied() else {
            return Ok(0);
        };
        let Some(pos) = self.target_position(lp, t) else {
            return Ok(0);
        };
        let mut look_at_target = None;
        let rot = if let Some(Arg::Coords(c)) = ctx.get("rotation") {
            // RotateCommand.rotate: relative parts are offsets from the command
            // source's rotation (WorldCoordinates.getRotation); the entity's own
            // rotation cancels out in Entity.forceSetRotation.
            c.rotation(self.source_rotation(lp))
        } else {
            let mut faced_entity = None;
            let to = if ctx.has("entity") {
                let faced = self.entities(lp, ctx, "facingEntity", false)?;
                let Some(f) = faced.first().copied() else {
                    return Ok(0);
                };
                let mut p = self.target_position(lp, f).unwrap_or(pos);
                let eyes = matches!(ctx.get("facingAnchor"), Some(Arg::Anchor(true)));
                if eyes {
                    p[1] += self.server_target_eye_height(lp, f);
                }
                faced_entity = Some((f, eyes));
                p
            } else {
                self.position_arg(lp, ctx, "facingLocation").unwrap_or(pos)
            };
            // LookAt.perform: Entity.lookAt from the source's anchor (the
            // feet, unless `anchored eyes`).
            let anchored_eyes = self.server.command_source.as_ref().is_some_and(|s| s.eyes);
            let eye = if anchored_eyes {
                self.server_target_eye_height(lp, t)
            } else {
                0.0
            };
            let from = [pos[0], pos[1] + eye, pos[2]];
            look_at_target = Some((anchored_eyes, to, faced_entity));
            look_at(from, to)
        };
        // RotateCommand: Entity.forceSetRotation, not a teleport.
        self.set_rotation(lp, t, rot);
        if let Some((eyes, to, entity)) = look_at_target {
            self.send_player_look_at(lp, t, eyes, to, entity);
        }
        if t == Target::Player {
            lp.common.pl.pitch = rot[1].clamp(-90.0, 90.0);
        }
        let name = self.target_name(lp, t);
        self.feedback(lp, Text::translate("commands.rotate.success", &[name]));
        Ok(1)
    }
    pub(in crate::game::server_side) fn cmd_spreadplayers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let centre = self
            .position_arg(lp, ctx, "center")
            .unwrap_or_else(|| self.source_position(lp));
        let float = |name: &str| match ctx.get(name) {
            Some(Arg::Float(v)) => f64::from(*v),
            _ => 0.0,
        };
        let (spread, range) = (float("spreadDistance"), float("maxRange"));
        let respect = matches!(ctx.get("respectTeams"), Some(Arg::Bool(true)));
        let max_y = match ctx.get("maxHeight") {
            Some(Arg::Int(h)) => *h,
            _ => lp.common.lv.world.top_y(),
        };
        if max_y < lp.common.lv.world.bottom_y() {
            return Err(err(
                "commands.spreadplayers.failed.invalid.height",
                &[&max_y, &lp.common.lv.world.bottom_y()],
            ));
        }
        let targets = super::without_knots(self.entities(lp, ctx, "targets", false)?)?;
        if targets.is_empty() {
            return Err(err("argument.entity.notfound.entity", &[]));
        }
        // SpreadPlayersCommand: one position per entity, or per team (every
        // non-player and team-less player sharing one) with respectTeams.
        let team_of = |g: &mut Self,
                       lp: &mut crate::game::server_side::ServerTurn,
                       t: Target|
         -> Option<String> {
            if t != Target::Player {
                return None;
            }
            g.holder_name(lp, t)
                .and_then(|h| g.score.board.players_team(&h).map(|x| x.name.clone()))
        };
        let count = if respect {
            let mut seen: Vec<Option<String>> = Vec::new();
            for &t in &targets {
                let team = team_of(self, lp, t);
                if !seen.contains(&team) {
                    seen.push(team);
                }
            }
            seen.len()
        } else {
            targets.len()
        };
        let centre_f = [centre[0] as f32, centre[2] as f32];
        let (cx, cz) = (f64::from(centre_f[0]), f64::from(centre_f[1]));
        let (min_x, max_x) = (cx - range, cx + range);
        let (min_z, max_z) = (cz - range, cz + range);
        // Mth.nextDouble.
        let next = |lp: &mut crate::game::server_side::ServerTurn, lo: f64, hi: f64| {
            if lo >= hi {
                lo
            } else {
                lp.common.lv.world.random.get_mut().next_double() * (hi - lo) + lo
            }
        };
        let mut points: Vec<[f64; 2]> = Vec::with_capacity(count);
        for _ in 0..count {
            let x = next(lp, min_x, max_x);
            let z = next(lp, min_z, max_z);
            points.push([x, z]);
        }
        let mut collisions = true;
        let mut min_distance = f64::from(f32::MAX);
        let mut iteration = 0;
        while iteration < 10_000 && collisions {
            collisions = false;
            min_distance = f64::from(f32::MAX);
            for i in 0..points.len() {
                let mut neighbours = 0;
                let mut avg = [0.0f64, 0.0f64];
                for j in 0..points.len() {
                    if i == j {
                        continue;
                    }
                    let (dx, dz) = (points[i][0] - points[j][0], points[i][1] - points[j][1]);
                    let dist = (dx * dx + dz * dz).sqrt();
                    min_distance = min_distance.min(dist);
                    if dist < spread {
                        neighbours += 1;
                        avg[0] += points[j][0] - points[i][0];
                        avg[1] += points[j][1] - points[i][1];
                    }
                }
                if neighbours > 0 {
                    avg[0] /= f64::from(neighbours);
                    avg[1] /= f64::from(neighbours);
                    let length = (avg[0] * avg[0] + avg[1] * avg[1]).sqrt();
                    if length > 0.0 {
                        points[i][0] -= avg[0] / length;
                        points[i][1] -= avg[1] / length;
                    } else {
                        points[i][0] = next(lp, min_x, max_x);
                        points[i][1] = next(lp, min_z, max_z);
                    }
                    collisions = true;
                }
                let p = &mut points[i];
                let before = *p;
                p[0] = if p[0] < min_x {
                    min_x
                } else if p[0] > max_x {
                    max_x
                } else {
                    p[0]
                };
                p[1] = if p[1] < min_z {
                    min_z
                } else if p[1] > max_z {
                    max_z
                } else {
                    p[1]
                };
                if before != *p {
                    collisions = true;
                }
            }
            if !collisions {
                for i in 0..points.len() {
                    if !self.spread_safe(lp, points[i], max_y) {
                        points[i][0] = next(lp, min_x, max_x);
                        points[i][1] = next(lp, min_z, max_z);
                        collisions = true;
                    }
                }
            }
            iteration += 1;
        }
        if min_distance == f64::from(f32::MAX) {
            min_distance = 0.0;
        }
        let float = |v: f32| Text::literal(sunrise_core::java_number::float_to_string(v));
        if iteration >= 10_000 {
            let key = if respect {
                "commands.spreadplayers.failed.teams"
            } else {
                "commands.spreadplayers.failed.entities"
            };
            return Err(text_error(
                key,
                &[
                    num(points.len()),
                    float(centre_f[0]),
                    float(centre_f[1]),
                    Text::literal(super::percent_f(min_distance, 2)),
                ],
            ));
        }
        // setPlayerPositions.
        let mut total = 0.0;
        let mut index = 0;
        let mut team_points: Vec<(Option<String>, usize)> = Vec::new();
        for &t in &targets {
            let i = if respect {
                let team = team_of(self, lp, t);
                match team_points.iter().find(|(k, _)| *k == team) {
                    Some((_, i)) => *i,
                    None => {
                        team_points.push((team, index));
                        index += 1;
                        index - 1
                    }
                }
            } else {
                index += 1;
                index - 1
            };
            let p = points[i];
            let y = self.spread_spawn_y(lp, p, max_y);
            let mut to = [p[0].floor() + 0.5, f64::from(y), p[1].floor() + 0.5];
            let mut skip = false;
            if mod_api::__private::listened(mod_api::HookId::SpreadPlayersTeleport)
                && let (Some(entity), Some(from)) =
                    (self.network_entity_id(lp, t), self.target_position(lp, t))
            {
                let mut moved = to;
                let uuid = match t {
                    Target::Player => self.server.players.actor_uuid(),
                    Target::Guest(conn) => self.command_guest(conn).map(|g| g.uuid),
                    _ => None,
                };
                self.native_spread_players_teleport(
                    lp,
                    lp.common.lv.dim().id(),
                    entity as u32,
                    uuid,
                    from,
                    &mut moved,
                    &mut skip,
                );
                if moved.iter().all(|v| v.is_finite()) {
                    to = moved;
                }
            }
            if !skip {
                self.teleport_to(lp, t, to, None, false);
                self.teleport_stops(lp, t);
            }
            let closest = points
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, q)| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt())
                .fold(f64::MAX, sunrise_core::jmath::min_f64);
            total += closest;
        }
        let average = if targets.len() < 2 {
            0.0
        } else {
            total / targets.len() as f64
        };
        let key = if respect {
            "commands.spreadplayers.success.teams"
        } else {
            "commands.spreadplayers.success.entities"
        };
        self.feedback(
            lp,
            Text::translate(
                key,
                &[
                    num(points.len()),
                    float(centre_f[0]),
                    float(centre_f[1]),
                    Text::literal(super::percent_f(average, 2)),
                ],
            ),
        );
        Ok(points.len() as i32)
    }
    pub(in crate::game::server_side) fn cmd_swing(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let targets = if ctx.get("targets").is_some() {
            self.entities(lp, ctx, "targets", false)?
        } else {
            vec![
                self.server
                    .command_source
                    .as_ref()
                    .and_then(|s| s.entity)
                    .unwrap_or(Target::Player),
            ]
        };
        let mut tracker = Tracker::default();
        for t in targets {
            match t {
                Target::Player => self.swing_arm(lp),
                Target::Mob(id) => {
                    let lv = &mut lp.common.lv;
                    if let Some(m) = super::body_by_id_mut(&lv.store, &mut lv.bodies.mobs, id) {
                        m.ai.swinging = true;
                        m.ai.swing_time = -1;
                    }
                }
                // An armor stand is a LivingEntity: it swings (invisibly).
                Target::Stand(_) => {}
                _ => continue,
            }
            let h = holder(self.target_name(lp, t));
            tracker.mark(&h);
        }
        let (message, total) = tracker.message(
            false,
            Some(err("commands.swing.failed.notliving", &[])),
            |h, _| {
                Text::translate(
                    "commands.swing.success.single",
                    std::slice::from_ref(&h.text),
                )
            },
            |c, _| Text::translate("commands.swing.success.multiple", &[num(c)]),
        )?;
        self.feedback(lp, message);
        Ok(total)
    }
    /// `DamageCommand.damage`: retain the accepted hit's player context and run
    /// `Zombie.hurtServer`'s reinforcement requests before the command returns.
    /// Health-changing hits also raise their damage vibration before return.
    pub fn command_damage_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        amount: f32,
        damage: Damage,
    ) -> bool {
        let Some(key) = super::entity_key_of(&lp.common.lv.store, id) else {
            return false;
        };
        let plan =
            self.prepare_knockback_credit(lp, id as i32, damage.attacker, lp.pl.combat.0.attack());
        let attack = lp.pl.combat.0.attack();
        let lent_causer = self.causer_in_hit_level(lp, attack.attacker);
        let decision =
            crate::game::server_side::entity_server::causer_decision!(lp; self, lent_causer);
        let hit_dim = lp.common.lv.dim();
        let mut credit = plan.lend(key, &mut lp.common.lv.bodies.living);
        let Some(mut base) = lp.common.lv.store.base(key).copied() else {
            return false;
        };
        let Some(mut synced) =
            crate::game::creatures_server::borrowed_tick::lend_mob_synced(&lp.common.lv.store, key)
        else {
            return false;
        };
        if !lp.common.lv.bodies.mobs.contains(key) {
            return false;
        }
        crate::game::server_side::entity_server::victim_and_causer!(lp;
            self,
            key,
            lent_causer,
            decision => mob, lend
        );
        let (queued, old_health) = (mob.outbox.len(), synced.health());
        let hurt = mob.damage(
            &mut base,
            &mut synced,
            crate::game::server_side::entity_server::damage_level_at!(hit_dim; lp;
                self,
                attack,
                &mut credit,
                lend
            ),
            amount,
            damage,
        );
        drop(credit);
        self.settle_mob_row(lp, key, Some(&base), Some(&synced));
        let Some((key, hurt)) = self.complete_mob_hurt(lp, key, hurt) else {
            return false;
        };
        let health_changed = hurt
            && sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
                .is_some_and(|r| r.synced.health() != old_health);
        let reinforcements = match lp.common.lv.bodies.mobs.get_mut(key) {
            Some(mob) if hurt => take_new_reinforcements(&mut mob.outbox, queued),
            _ => Vec::new(),
        };
        if hurt {
            self.flush_mob_death_protection(lp, id);
            if damage.attacker == Some(Who::Player) {
                self.remember_mob_player_credit(lp, id);
                if let Some(host) = self.server.lan.as_ref() {
                    let selected = self
                        .server
                        .players
                        .actor_conn()
                        .and_then(|conn| host.hub.conn_incarnation(conn));
                    self.edit_living(lp, key, |c| c.selected = selected);
                }
            }
            if health_changed {
                self.mob_damage_event(lp, id);
            }
        }
        self.finish_mob_damage_at(lp, key);
        for (mob, target) in reinforcements {
            self.call_reinforcements(lp, mob, target);
        }
        self.settle_mob_hurt(lp, id);
        // Enderman.hurtServer's teleport, refused hit or not, before the command returns.
        if let Err(e) = self.settle_hurt_teleports(lp) {
            log::warn!("Sunrise: /damage: enderman teleport: {e}");
        }
        hurt
    }
    /// `VehicleEntity.hurtServer`: report acceptance even when the vehicle survives.
    /// `by` is the `DamageSource`'s direct entity, `causing` its causing entity.
    pub(in crate::game::server_side) fn command_damage_vehicle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        amount: f32,
        damage_type: &str,
        direct: Option<Target>,
        causing: Option<Target>,
        position: Option<[f64; 3]>,
    ) -> bool {
        let registry = &self.common.health_resources.damage;
        let Some(kind) = registry.id(damage_type) else {
            return false;
        };
        let creative = self.creative_source_of(lp, causing);
        let id = match target {
            Target::Boat(id) | Target::Cart(id) => id,
            _ => return false,
        };
        let vanilla = self.saved_refuses_damage(lp, id, damage_type, creative);
        let ignites = registry.in_tag(kind, "minecraft:is_fire")
            || registry.in_tag(kind, "minecraft:is_explosion");
        let entity_kind = match target {
            Target::Boat(_) => {
                super::body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.boats, id)
                    .map(|b| b.entity_type())
            }
            Target::Cart(_) => {
                super::body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.carts, id)
                    .map(|c| c.kind.id().to_owned())
            }
            _ => None,
        };
        let Some(entity_kind) = entity_kind else {
            return false;
        };
        let entity_id = |target| match target {
            Some(Target::Player) => self.own_entity_id(lp),
            Some(Target::Guest(conn)) => self.command_guest(conn).map_or(0, |g| g.entity_id),
            Some(target) => sunrise_gameplay_common::game::commands_common::target_id(target)
                .map_or(0, |id| id as i32),
            None => 0,
        };
        let source = sunrise_sim::health::HurtSource {
            damage_type,
            causing: entity_id(causing),
            direct: entity_id(direct),
            position,
            direct_type: None,
        };
        if crate::game::server_side::entity_server::damage_level_of!(lp;
            self,
            lp.pl.combat.0.attack(),
            no_push,
            None
        )
        .invulnerability_check(
            sunrise_sim::health::Hurting::Entity(id as i32, &entity_kind, source),
            vanilla,
        ) {
            return false;
        }
        match target {
            Target::Boat(_) => super::entity_key_of(&lp.common.lv.store, id)
                .filter(|&key| lp.common.lv.bodies.boats.contains(key))
                .is_some_and(|key| self.hurt_boat_result(lp, key, amount, creative).is_some()),
            Target::Cart(_) => super::entity_key_of(&lp.common.lv.store, id)
                .filter(|&key| lp.common.lv.bodies.carts.contains(key))
                .is_some_and(|key| {
                    self.hurt_cart_result(
                        lp,
                        key,
                        amount,
                        creative,
                        ignites,
                        CartHit::command(direct, causing),
                    )
                }),
            _ => false,
        }
    }
    /// Mob attributes share the saved map used by effects, including modifiers restored from disk.
    pub fn generic_attributes<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<&'a mut sunrise_world::attributes::entity::EntityAttributes> {
        if let Target::Mob(id) = t {
            let lv = &mut lp.common.lv;
            let mob = super::body_by_id_mut(&lv.store, &mut lv.bodies.mobs, id)?;
            return sunrise_sim::mobs::finalize::attribute_map(
                mob,
                self.common.motion.attributes(),
            );
        }
        if !self.server.cmds.0.attributes.contains_key(&t) {
            let ty = self.target_type(lp, t);
            let map = self.common.motion.attributes().create(&ty)?;
            self.server.cmds.0.attributes.insert(t, map);
        }
        self.server.cmds.0.attributes.get_mut(&t)
    }
    pub(in crate::game::server_side) fn hurt_target_from_source(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
        amount: f32,
        ty: &str,
        by: Option<Target>,
        cause: Option<Target>,
        from: Option<[f64; 3]>,
    ) -> bool {
        match target {
            // The causing mob is the one the hit is credited to and thorns
            // answer; the source position gives the knockback its direction.
            Target::Player | Target::Guest(_) => {
                // `DamageSource(type, by, cause)`: the death message names the
                // causing entity, else the direct one. A mob is noted by
                // `hurt_player_from`, a player here.
                let named = match cause.or(by) {
                    Some(t @ (Target::Player | Target::Guest(_))) => Some(self.target_name(lp, t)),
                    _ => None,
                };
                let attacker = match cause {
                    Some(Target::Mob(i)) => KnownCause::Entity(i),
                    _ => KnownCause::Attack,
                };
                // `DamageSource.isCreativePlayer`: a creative player's hit
                // passes the victim's invulnerability (#916).
                let creative_source = self.creative_source_of(lp, cause);
                // resolvePlayerResponsibleForDamage: remember the causing player's UUID.
                let by_player = match cause {
                    Some(Target::Player) => self.server.players.actor_conn(),
                    Some(Target::Guest(conn)) => Some(conn),
                    _ => None,
                }
                .and_then(|conn| self.command_guest(conn))
                .map(|g| sunrise_gameplay_common::game::combat_common::PlayerCredit(g.uuid));
                let now = self.level_data.game_time;
                let attack = self.current_attack(lp);
                self.for_player(lp, target, |g, lp| {
                    g.with_attack(lp, attack, |g, lp| {
                        if let Some(name) = named {
                            g.note_direct_entity(lp, ty, name);
                        }
                        let hurt =
                            g.hurt_player_from(lp, amount, from, ty, attacker, creative_source);
                        if hurt && let Some(credit) = by_player {
                            lp.pl.combat.0.note_hurt_by_player(credit, now);
                        }
                        hurt
                    })
                })
                .unwrap_or(false)
            }
            Target::Mob(id) => {
                let attacker = cause.and_then(|t| match t {
                    Target::Player | Target::Guest(_) => Some(Who::Player),
                    Target::Mob(i) | Target::Dragon(i) | Target::Stand(i) => Some(Who::Mob(i)),
                    _ => None,
                });
                let attacker_species = match attacker {
                    Some(Who::Mob(i)) => {
                        super::body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.mobs, i)
                            .map(|m| sunrise_sim::mobs::species::vanilla_id(m.species()))
                    }
                    _ => None,
                };
                let damage = Damage {
                    kind: Self::damage_kind(&self.common.health_resources.damage, ty),
                    attacker,
                    from,
                    direct: None,
                    direct_on_fire: false,
                    attacker_species,
                };
                // DamageSource.getEntity is the causing player, even when
                // another client issued the command or supplied the direct entity.
                let guest = match cause {
                    Some(Target::Guest(conn)) if self.server.players.actor_conn() != Some(conn) => {
                        Some(conn)
                    }
                    _ => None,
                };
                if let Some(conn) = guest {
                    let attack = self.current_attack(lp);
                    let hurt = self
                        .as_player(lp, conn, |g, lp| {
                            g.with_attack(lp, attack, |g, lp| {
                                g.command_damage_mob(lp, id, amount, damage)
                            })
                        })
                        .unwrap_or(false);
                    if hurt
                        && let Some(key) = self.mob_key_by_id(lp, id)
                        && let Some(host) = self.server.lan.as_ref()
                    {
                        let selected = host.hub.conn_incarnation(conn);
                        self.edit_living(lp, key, |c| c.selected = selected);
                    }
                    hurt
                } else {
                    self.command_damage_mob(lp, id, amount, damage)
                }
            }
            Target::Item(id) => self.hurt_item_entity(lp, id, amount, ty, by, cause, from),
            Target::Boat(_) | Target::Cart(_) => {
                self.command_damage_vehicle(lp, target, amount, ty, by, cause, from)
            }
            Target::Dragon(id) => self.command_damage_dragon(
                lp,
                id,
                amount,
                ty,
                Self::damage_kind(&self.common.health_resources.damage, ty),
                (
                    by,
                    cause,
                    from.map(|[x, y, z]| sunrise_core::geometry::Vec3::new(x, y, z)),
                ),
            ),
            Target::Crystal(id) => self.command_damage_crystal(
                lp,
                id,
                ty,
                Self::damage_kind(&self.common.health_resources.damage, ty),
                by,
                cause,
                from,
            ),
            Target::Stand(id) => self.command_damage_stand(lp, id, ty, cause),
            Target::General(id) => {
                let direct_type = by.map(|t| self.target_type(lp, t));
                let source = sunrise_sim::health::HurtSource {
                    damage_type: ty,
                    causing: cause
                        .and_then(|t| self.network_entity_id(lp, t))
                        .unwrap_or(0),
                    direct: by.and_then(|t| self.network_entity_id(lp, t)).unwrap_or(0),
                    position: from,
                    direct_type: direct_type.as_deref(),
                };
                self.hurt_general_row_by(lp, id, amount, source, self.creative_source_of(lp, cause))
            }
            _ => false,
        }
    }
    /// Entity.getVehicle: the player's mount, or a mob's.
    pub(in crate::game::server_side) fn ride_vehicle(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<Target> {
        let id = match t {
            Target::Player => self.server_acting_vehicle_id(lp)?,
            Target::Guest(conn) => {
                let guest = self.command_guest_read(lp, conn)?;
                self.server_player_vehicle_id(lp, guest.row.player)?
            }
            Target::Mob(id) | Target::Bolt(id) => {
                let store = &lp.common.lv.store;
                let rider = super::entity_key_of(store, id)?;
                let vehicle = store
                    .riding()
                    .vehicle_of(sunrise_sim::store::occupant::ServerOccupant::Entity(rider))?;
                super::entity_id_of(store, vehicle.entity_key()?)?
            }
            _ => return None,
        };
        let bodies = &lp.common.lv.bodies;
        let key = super::entity_key_of(&lp.common.lv.store, id);
        Some(match key {
            Some(key) if bodies.boats.contains(key) => Target::Boat(id),
            Some(key) if bodies.carts.contains(key) => Target::Cart(id),
            Some(key) if bodies.armor_stands.contains(key) => Target::Stand(id),
            Some(key) if bodies.others.contains(key) => Target::Other(id),
            _ => Target::Mob(id),
        })
    }
    pub(in crate::game::server_side) fn send_player_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        sound: &str,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
        source: usize,
        seed: i64,
        committing: bool,
    ) {
        let guest = match t {
            Target::Guest(conn) => Some(conn),
            Target::Player => self.server.players.actor_conn(),
            _ => return,
        };
        match guest.and_then(|conn| Some((conn, self.server.lan.as_ref()?))) {
            Some((conn, host)) => {
                let packet = host
                    .hub
                    .sound_packet(sound, at, volume, pitch, source as i32, seed);
                if t == Target::Player && !committing {
                    lp.pl.out.packets.push(packet);
                } else {
                    host.hub.send_to(conn, &packet);
                }
            }
            None => {
                assert!(
                    self.server.lan.is_none(),
                    "/playsound None branch is fixture-only"
                );
                self.server_play_sound_on_seeded(source, sound, at, volume, pitch, seed);
            }
        }
    }
    pub(in crate::game::server_side) fn send_player_stop_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        targets: &[Target],
        sound: Option<&str>,
        source: Option<usize>,
        committing: bool,
    ) {
        let packet = C::StopSound(play::StopSound {
            source: source.map(|s| s as i32),
            sound: sound.map(str::to_owned),
        });
        for &t in targets {
            let guest = match t {
                Target::Guest(conn) => Some(conn),
                Target::Player => self.server.players.actor_conn(),
                _ => continue,
            };
            match guest {
                Some(_) if t == Target::Player && !committing => {
                    lp.pl.out.packets.push(packet.clone());
                }
                Some(conn) => {
                    if let Some(host) = self.server.lan.as_ref() {
                        host.hub.send_to(conn, &packet);
                    }
                }
                None => {
                    assert!(
                        self.server.lan.is_none(),
                        "/stopsound None branch is fixture-only"
                    );
                }
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
#[path = "attribute_missing_tests_server.rs"]
pub mod attribute_missing_tests;

#[cfg(any(test, feature = "test-support"))]
pub mod datapack_damage_tests {
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    pub fn pig(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        at: Vec3,
    ) {
        game.server.next_entity = game.server.next_entity.max(id);
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind.type_key,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        let pig = Mob::new(kind, 0.0);
        let mut synced =
            sunrise_sim::mobs::MobSyncedWork::for_mob(&pig, Some(world_variants!(game)));
        synced.set_no_ai(true);
        game.admit_new_mob_with_synced(lp, base, ColdBase::new(), pig, &synced);
    }
}

#[cfg(any(test, feature = "test-support"))]
#[path = "attribute_tests_server.rs"]
pub mod attribute_tests;

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
