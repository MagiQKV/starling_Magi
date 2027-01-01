//! Particles a server sends its players and its clients draw:
//! `ClientboundLevelParticlesPacket` (`ServerLevel.sendParticles`, which
//! `/particle` uses) and `ClientboundExplodePacket` (`ServerLevel.explode`).
use super::{explosion_settings::BlastEffects, lan::LanHost};
use crate::game::server_side::levels::LevelId;
use crate::game::server_side::players::ServerPlayersRef;
use mod_api::SoundSource;
use sunrise_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use sunrise_gameplay_common::game::level_sounds_common::LevelSound;
use sunrise_items::blocks::BlockClass;
use sunrise_level::particle_options::ParticleType;
use sunrise_protocol::{
    entity_data::Particle,
    packets::play::{self, Clientbound as C},
};
use sunrise_sim::lan::server_effects::{
    ServerExplosion, ServerExplosionParticle, ServerParticle, ServerQueuedParticle,
};
use sunrise_sim::lan::{
    Body, PlayerBodies,
    containers::within_range,
    guest::Guest,
    hub::{Hub, levels::HubLevelId},
};
use sunrise_world::registry::BlockStateId;

/// `PowderSnowBlock.entityInside`'s server roll. The branch and both float
/// draws follow Java's `getKnownMovement`/`randomBetween` order.
pub(in crate::game::server_side) fn powder_snow_velocity(
    known: Vec3,
    random: &mut impl RandomSource,
) -> Option<[f64; 3]> {
    sunrise_sim::powder_snow::particle_velocity(known, random)
}

fn try_encode_packet(packet: &C) -> Option<Vec<u8>> {
    match packet.try_encode() {
        Ok(body) => Some(body),
        Err(error) => {
            eprintln!("[lan] send refused: {error}");
            None
        }
    }
}

fn guest_at(players: &impl PlayerBodies, g: &Guest) -> Option<[f64; 3]> {
    players.body_view(g.player).map(|b| b.body.position())
}

fn broadcast_guests<'a>(
    recipients: impl Iterator<Item = &'a sunrise_sim::lan::guest::Guest>,
    encode: impl FnOnce() -> Option<Vec<u8>>,
) {
    let mut recipients = recipients.filter(|g| g.participates_online()).peekable();
    let Some(first) = recipients.next() else {
        return;
    };
    let Some(body) = encode() else {
        return;
    };
    if recipients.peek().is_none() {
        first.sender.send(body);
        return;
    }
    let shared = Body::shared(body);
    for guest in std::iter::once(first).chain(recipients) {
        guest.sender.send_many([shared.clone()]);
    }
}

pub(in crate::game::server_side) fn send_native_nearby(
    host: &LanHost,
    dimension: &str,
    sunrise_only: bool,
    except: Option<u32>,
    within_range: impl Fn([f64; 3]) -> bool,
    encode: impl FnOnce() -> Option<Vec<u8>>,
    players: &impl PlayerBodies,
) {
    broadcast_guests(
        host.hub.guests.iter().filter(|g| {
            g.placed_in(dimension)
                && Some(g.conn) != except
                && (!sunrise_only || g.is_sunrise())
                && guest_at(players, g).is_some_and(&within_range)
        }),
        encode,
    );
}

pub(in crate::game::server_side) fn send_soul_particle(
    host: &super::lan::LanHost,
    level: HubLevelId,
    at: [f64; 3],
    velocity: [f64; 3],
    players: &impl PlayerBodies,
) {
    let Some(id) = host
        .hub
        .registry_id("minecraft:particle_type", "minecraft:soul")
    else {
        return;
    };
    let packet = C::LevelParticles(play::LevelParticles {
        particle: Particle { id, data: None },
        override_limiter: false,
        always_show: false,
        pos: at,
        dist: velocity.map(|v| v as f32),
        max_speed: [1.0; 3],
        count: 0,
        randomization: 0,
    });
    broadcast_guests(
        host.hub.guests.iter().filter(|g| {
            if !host.hub.here(level, g) || !g.participates_online() {
                return false;
            }
            let Some(position) = guest_at(players, g) else {
                return false;
            };
            let distance: f64 = (0..3)
                .map(|k| (position[k].floor() + 0.5 - at[k]).powi(2))
                .sum();
            distance < 32.0 * 32.0
        }),
        || try_encode_packet(&packet),
    );
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game::server_side) fn lan_snowflake(
        &self,
        at: [f64; 3],
        velocity: [f64; 3],
        lp: &crate::game::server_side::ServerTurn,
    ) {
        if let Some(host) = self.server.lan.as_ref() {
            send_snowflake_particle(
                host,
                lp.lv.hub_level(),
                at,
                velocity,
                &ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl),
            );
        }
    }
}

pub(in crate::game) fn send_snowflake_particle(
    host: &super::lan::LanHost,
    level: HubLevelId,
    at: [f64; 3],
    velocity: [f64; 3],
    players: &impl PlayerBodies,
) {
    let Some(id) = host
        .hub
        .registry_id("minecraft:particle_type", "minecraft:snowflake")
    else {
        return;
    };
    let packet = C::LevelParticles(play::LevelParticles {
        particle: Particle { id, data: None },
        override_limiter: false,
        always_show: false,
        pos: at,
        dist: [0.0; 3],
        max_speed: velocity.map(|v| v as f32),
        count: 1,
        randomization: 1,
    });
    broadcast_guests(
        host.hub.guests.iter().filter(|g| {
            if !host.hub.here(level, g) || !g.participates_online() {
                return false;
            }
            let Some(position) = guest_at(players, g) else {
                return false;
            };
            let distance: f64 = (0..3)
                .map(|k| (position[k].floor() + 0.5 - at[k]).powi(2))
                .sum();
            distance < 32.0 * 32.0
        }),
        || try_encode_packet(&packet),
    );
}

pub(in crate::game::server_side) fn send_hub_level_particles(
    hub: &Hub,
    level: HubLevelId,
    particle: &ServerParticle,
    at: [f64; 3],
    spread: [f64; 3],
    speed: f64,
    count: u32,
    players: &impl PlayerBodies,
) {
    let Some(particle) = hub.server_particle(particle) else {
        return;
    };
    let sunrise_only = particle.sunrise_only();
    let packet = C::LevelParticles(play::LevelParticles {
        particle,
        override_limiter: false,
        always_show: false,
        pos: at,
        dist: spread.map(|d| d as f32),
        max_speed: [speed as f32; 3],
        count: count as i32,
        randomization: 0,
    });
    broadcast_guests(
        hub.guests.iter().filter(|guest| {
            if !hub.here(level, guest)
                || !guest.participates_online()
                || sunrise_only && !guest.is_sunrise()
            {
                return false;
            }
            // ServerLevel compares the player's block centre, strictly within 32.
            let Some(position) = guest_at(players, guest) else {
                return false;
            };
            let distance: f64 = (0..3)
                .map(|k| (position[k].floor() + 0.5 - at[k]).powi(2))
                .sum();
            distance < 32.0 * 32.0
        }),
        || try_encode_packet(&packet),
    );
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game::server_side) fn lan_sonic_boom(
        &self,
        particle: &ServerParticle,
        at: [f64; 3],
        lp: &crate::game::server_side::ServerTurn,
    ) {
        let (Some(host), Some(particle)) = (&self.server.lan, self.network_particle(particle))
        else {
            return;
        };
        let sunrise_only = particle.sunrise_only();
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let packet = C::LevelParticles(play::LevelParticles {
            particle,
            override_limiter: false,
            always_show: false,
            pos: at,
            dist: [0.0; 3],
            max_speed: [0.0; 3],
            count: 0,
            randomization: 0,
        });
        broadcast_guests(
            host.hub.guests.iter().filter(|g| {
                if !host.hub.here(lp.lv.hub_level(), g)
                    || !g.participates_online()
                    || (sunrise_only && !g.is_sunrise())
                {
                    return false;
                }
                // ServerLevel compares the player's block centre, strictly within 32.
                let Some(position) = guest_at(&players, g) else {
                    return false;
                };
                let distance: f64 = (0..3)
                    .map(|k| (position[k].floor() + 0.5 - at[k]).powi(2))
                    .sum();
                distance < 32.0 * 32.0
            }),
            || try_encode_packet(&packet),
        );
    }

    /// `ServerLevel.sendParticles` of a server particle: a packet to each
    /// player within 32 blocks.
    pub(in crate::game) fn server_level_particles(
        &self,
        particle: &ServerParticle,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        let Some(hub) = self.server.lan.as_ref().map(|h| &h.hub) else {
            return;
        };
        send_hub_level_particles(
            hub,
            lp.lv.hub_level(),
            particle,
            at,
            spread,
            speed,
            count,
            &ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl),
        );
    }

    /// `BucketItem.emptyContents` where water evaporates: `sendParticles(
    /// LARGE_SMOKE, x, y, z, 8, 1, 1, 1, 0, ALTERNATIVE)` from the block's
    /// corner, so each puff lands inside the block.
    pub(in crate::game) fn evaporation_smoke(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) {
        self.server_send_particles(
            ServerQueuedParticle {
                dimension: lp.common.lv.dim().id(),
                particle: ServerParticle::simple(ParticleType::LargeSmoke),
                at: pos.map(f64::from),
                spread: [1.0; 3],
                speed: [0.0; 3],
                count: 8,
                randomization: 1,
                except: None,
            },
            lp,
        );
    }

    /// `LivingEntity.checkFallDamage`'s `ServerLevel.sendParticles` of the
    /// landing block's crumbs, sent to each player within 32 blocks.
    pub(in crate::game) fn server_landing_dust(
        &self,
        state: BlockStateId,
        at: Vec3,
        count: i32,
        speed: f64,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        assert!(
            self.is_logical_server(),
            "server_landing_dust called on Client role"
        );
        let at = [at.x, at.y, at.z];
        self.server_level_particles(
            &ServerParticle::block(ParticleType::Block, state),
            at,
            [0.0; 3],
            speed,
            count.max(0) as u32,
            lp,
        );
    }

    /// `PowderSnowBlock.entityInside`'s snowflake particle, sent to nearby players.
    pub(in crate::game) fn snowflake_particle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: [f64; 3],
        velocity: [f64; 3],
    ) {
        self.server_send_particles(
            ServerQueuedParticle {
                dimension: lp.common.lv.dim().id(),
                particle: ServerParticle::simple(ParticleType::Snowflake),
                at,
                spread: [0.0; 3],
                speed: velocity,
                count: 1,
                randomization: 1,
                except: None,
            },
            lp,
        );
    }

    /// Shared block callback for any entity family that applies block effects.
    pub(in crate::game) fn entity_powder_snow_particles(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        previous: Vec3,
        position: Vec3,
        bounds: Aabb,
        known_movement: Vec3,
        living: bool,
    ) {
        // `particle_velocity` refuses no horizontal movement before any draw,
        // so a resting entity skips the sweep (most items, orbs and carts).
        if !self.common.is_logical_server() || (known_movement.x == 0.0 && known_movement.z == 0.0)
        {
            return;
        }
        let (facts, world) = (self.common.res.facts(), &lp.common.lv.world);
        let snow = sunrise_sim::powder_snow::contacts(previous, position, bounds, living, |p| {
            facts
                .get(world.block(p.x, p.y, p.z))
                .class_bits
                .contains(BlockClass::POWDER_SNOW)
        });
        for &block in snow.iter() {
            self.powder_snow_particle(lp, block, position, known_movement);
        }
    }

    /// `PowderSnowBlock.entityInside` for an entity with known movement.
    pub(in crate::game) fn powder_snow_particle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        block: BlockPos,
        position: Vec3,
        known_movement: Vec3,
    ) {
        if !self.common.is_logical_server() {
            return;
        }
        let Some(velocity) =
            powder_snow_velocity(known_movement, lp.common.lv.world.random.get_mut())
        else {
            return;
        };
        self.snowflake_particle(
            lp,
            [position.x, f64::from(block.y + 1), position.z],
            velocity,
        );
    }

    /// `ParticleTypes.STREAM_CODEC`'s value for `particle`: the type's
    /// network id and the data it carries. None while not serving.
    pub(in crate::game::server_side) fn network_particle(
        &self,
        particle: &ServerParticle,
    ) -> Option<Particle> {
        self.server.lan.as_ref()?.hub.server_particle(particle)
    }

    /// `ServerLevel.sendParticles` for the players a server serves: one
    /// `ClientboundLevelParticlesPacket` to each player in the level whose
    /// block is within 32 blocks of `at`. The window's own player is not
    /// sent it (the caller draws it in this window). While the host holds
    /// the players (a guest's turn through `as_player`, a host's hit on a
    /// guest) the packet waits for the turn to end so that it reaches every
    /// player, the guest too.
    pub(in crate::game) fn server_send_particles(
        &mut self,
        request: ServerQueuedParticle,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        if self.server.lan.is_none() {
            if self.common.is_logical_server() {
                self.server.pending_particles.push(request);
            }
            return;
        }
        let ServerQueuedParticle {
            dimension,
            particle,
            at,
            spread,
            speed,
            count,
            randomization,
            except,
        } = request;
        let Some(particle) = self.network_particle(&particle) else {
            return;
        };
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let sunrise_only = particle.sunrise_only();
        let packet = C::LevelParticles(play::LevelParticles {
            particle,
            override_limiter: false,
            always_show: false,
            pos: at,
            dist: spread.map(|d| d as f32),
            max_speed: speed.map(|v| v as f32),
            count,
            randomization,
        });
        send_native_nearby(
            host,
            dimension,
            sunrise_only,
            except,
            |position| {
                let d: f64 = (0..3)
                    .map(|k| (position[k].floor() + 0.5 - at[k]).powi(2))
                    .sum();
                d < 32.0 * 32.0
            },
            || try_encode_packet(&packet),
            &ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl),
        );
    }

    /// Preserve the original sound holder unless a listener replaces the event key.
    pub(in crate::game::server_side) fn resolve_native_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut sound: sunrise_gameplay_common::game::creatures::NativeSound,
    ) -> Option<sunrise_gameplay_common::game::creatures::NativeSound> {
        if sound.skip_hooks || self.common.creatures.asking_level_sound {
            return Some(sound);
        }
        let emitter = native_sound_emitter(sound.entity);
        let mut asked = LevelSound::new(&sound.sound, sound.at, sound.volume, sound.pitch)
            .in_source(
                SoundSource::ALL
                    .get(sound.source as usize)
                    .copied()
                    .unwrap_or(SoundSource::Master),
            );
        asked.emitter = emitter;
        let dim = super::Dim::try_from_id(sound.dimension)?;
        let level_id = LevelId::loaded(lp, self, dim)?;
        let heard = self
            .run_in_level(lp, level_id, |game, lp| {
                game.ask_level_sound(lp, sound.dimension, asked)
            })
            .ok()??;
        let (edited_name, source, volume, pitch) = (
            match heard.name {
                std::borrow::Cow::Borrowed(_) => None,
                std::borrow::Cow::Owned(name) => Some(name),
            },
            heard.source as i32,
            heard.volume,
            heard.pitch,
        );
        if let Some(name) = edited_name
            && name != sound.sound
        {
            sound.sound = name;
            sound.inline_range = None;
        }
        sound.source = source;
        sound.volume = volume;
        sound.pitch = pitch;
        Some(sound)
    }

    /// Pure packet delivery for a native sound that has already passed `resolve_native_sound`
    /// (runs no mod hooks and does not touch `self.creatures.lan_sounds`).
    pub(in crate::game::server_side) fn send_resolved_native_sound(
        &self,
        sound: &sunrise_gameplay_common::game::creatures::NativeSound,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        let Some(host) = &self.server.lan else { return };
        let mut packet = host.hub.sound_packet(
            &sound.sound,
            sound.at,
            sound.volume,
            sound.pitch,
            sound.source,
            sound.seed,
        );
        if let Some(range) = sound.inline_range
            && let C::Sound(packet) = &mut packet
        {
            packet.sound = (-1, Some((sound.sound.clone(), range)));
        }
        let packet = match (packet, sound.entity) {
            (C::Sound(s), Some(id)) => C::SoundEntity(play::SoundEntity {
                sound: s.sound,
                source: s.source,
                id,
                volume: s.volume,
                pitch: s.pitch,
                seed: s.seed,
            }),
            (packet, _) => packet,
        };
        let range = sound
            .inline_range
            .flatten()
            .map_or_else(|| f64::from(sound.volume.max(1.0)) * 16.0, f64::from);
        let encoded = std::cell::OnceCell::new();
        host.hub
            .send_viewed_sound(sound.dimension, sound.at, range, sound.entity, || {
                encoded.get_or_init(|| packet.encode()).clone()
            });
        send_native_nearby(
            host,
            sound.dimension,
            false,
            sound.except,
            |position| within_range(sound.at, position, range),
            || Some(encoded.into_inner().unwrap_or_else(|| packet.encode())),
            &ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl),
        );
    }

    /// Resolve queued sounds and send them to their level's players and viewers.
    pub fn flush_native_sounds(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if self.server.lan.is_none() {
            return;
        }
        // Leave sounds queued by callbacks for the next flush.
        for sound in std::mem::take(&mut self.server.pending_native_sounds) {
            if let Some(resolved) = self.resolve_native_sound(lp, sound) {
                self.send_resolved_native_sound(&resolved, lp);
            }
        }
    }

    /// The particles guests' turns put off.
    pub fn flush_lan_particles(&mut self, lp: &crate::game::server_side::ServerTurn) {
        if self.server.lan.is_none() {
            return;
        }
        for request in std::mem::take(&mut self.server.pending_particles) {
            self.server_send_particles(request, lp);
        }
    }

    /// `ServerLevel.explode`'s packet to each player within 64 blocks, with
    /// the push `pushed` holds for them (`ServerExplosion.hitPlayers`: a
    /// creative player, whom nothing hurt), and the blast's `effects`. The
    /// sound reaches them on its own (the level's sounds), and so does a hurt
    /// player's push (the motion they are sent).
    pub(in crate::game::server_side) fn lan_explode(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        center: [f64; 3],
        small: bool,
        radius: f32,
        block_count: usize,
        pushed: Vec<(u32, [f64; 3])>,
        effects: BlastEffects,
    ) {
        // In a guest's turn (their hit on an end crystal or a minecart) the
        // host holds the players (`as_player`): the packet waits for the turn
        // to end so that it reaches every player, the guest too.
        if self.server.players.actor_conn().is_some() && self.server.lan.is_none() {
            self.server.pending_explosions.push(ServerExplosion {
                center,
                small,
                radius,
                block_count,
                pushed,
                effects,
            });
            return;
        }
        let packet = self.server.lan.as_ref().and_then(|lan| {
            explosion_packet(
                &lan.hub,
                center,
                radius,
                block_count,
                effects.emitter(small),
                &effects.sound,
                &effects.block_particles,
            )
        });
        if let Some(packet) = packet {
            self.send_explosion(lp, packet, &pushed);
        }
    }

    /// The explosions guests' turns put off.
    pub(in crate::game) fn flush_lan_explosions(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        for e in std::mem::take(&mut self.server.pending_explosions) {
            self.lan_explode(
                lp,
                e.center,
                e.small,
                e.radius,
                e.block_count,
                e.pushed,
                e.effects,
            );
        }
    }

    /// A wind charge's burst (`AbstractWindCharge.explode`): gust emitters,
    /// no block particles, and for each player it pushed the push
    /// (`ServerExplosion.hitPlayers`), which only that client applies, as
    /// nothing hurt them.
    pub(in crate::game::server_side) fn lan_wind_burst(
        &self,
        center: [f64; 3],
        radius: f32,
        sound: &str,
        block_count: usize,
        pushed: &[(u32, [f64; 3])],
        lp: &crate::game::server_side::ServerTurn,
    ) {
        let emitter = ServerParticle::simple(if radius < 2.0 {
            ParticleType::GustEmitterSmall
        } else {
            ParticleType::GustEmitterLarge
        });
        let packet = self.server.lan.as_ref().and_then(|lan| {
            explosion_packet(&lan.hub, center, radius, block_count, &emitter, sound, &[])
        });
        if let Some(packet) = packet {
            self.send_explosion(lp, packet, pushed);
        }
    }

    /// `packet` to each player within 64 blocks of its centre, with the push
    /// `pushed` holds for them: the players it pushes get their own, the rest share one body.
    pub(in crate::game::server_side) fn send_explosion(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        packet: play::Explode,
        pushed: &[(u32, [f64; 3])],
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let level = lp.lv.hub_level();
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let center = packet.center;
        let mut plain: Option<Body> = None;
        for g in host.hub.guests.iter().filter(|g| host.hub.here(level, g)) {
            let Some(position) = guest_at(&players, g) else {
                continue;
            };
            let d: f64 = (0..3).map(|k| (position[k] - center[k]).powi(2)).sum();
            if d >= 4096.0 {
                continue;
            }
            match pushed.iter().find(|(conn, _)| *conn == g.conn) {
                Some((_, push)) => g.send(&C::Explode(play::Explode {
                    knockback: Some(*push),
                    ..packet.clone()
                })),
                None => {
                    let body = plain
                        .get_or_insert_with(|| Body::shared(C::Explode(packet.clone()).encode()));
                    g.sender.send_many([body.clone()]);
                }
            }
        }
    }
}

/// The `u32` storage id an entity sound's `i32` emitter carries, high bit
/// included: the same encoding the queue wrote (#6335).
pub(in crate::game::server_side) fn native_sound_emitter(entity: Option<i32>) -> Option<u32> {
    entity.map(sunrise_gameplay_common::game::entity_ids::entity_id_bits)
}

/// `ClientboundExplodePacket` without a push, or None while not serving.
/// The sound is the level's, which the players hear already, so it isn't
/// played from the packet.
pub(in crate::game::server_side) fn explosion_packet(
    hub: &Hub,
    center: [f64; 3],
    radius: f32,
    block_count: usize,
    emitter: &ServerParticle,
    sound: &str,
    block_particles: &[ServerExplosionParticle],
) -> Option<play::Explode> {
    let block_particles = block_particles
        .iter()
        .map(|p| {
            Some(play::ExplosionParticle {
                particle: hub.server_particle(&p.particle)?,
                scaling: p.scaling,
                speed: p.speed,
                weight: p.weight,
            })
        })
        .collect::<Option<_>>()?;
    Some(play::Explode {
        center,
        radius,
        block_count: block_count as i32,
        knockback: None,
        particle: hub.server_particle(emitter)?,
        sound: match hub.registry_id("minecraft:sound_event", sound) {
            Some(id) => (id, None),
            None => (-1, Some((sound.into(), None))),
        },
        block_particles,
        play_sound: false,
    })
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    #[cfg(test)]
    use super::*;
    #[cfg(test)]
    use mod_api::PositionSource;
    #[cfg(test)]
    use sunrise_core::random::LegacyRandom;
    #[cfg(test)]
    use sunrise_gameplay_common::game::lan_particle_data::particle_position_source;
    #[cfg(test)]
    use sunrise_level::particle_options::{ParticleOptions, ParticleType};
    #[cfg(test)]
    use sunrise_protocol::entity_data::{ParticleData, PositionSource as NetworkPositionSource};
    use sunrise_sim::lan::{
        Joined, Lan, NetConfig, Out, PlayerSender,
        chunks::ChunkEncoder,
        data,
        guest::Guest,
        hub::{Hub, HubConfig},
    };

    /// `PowderSnowBlock.entityInside`: vertical-only movement skips the roll;
    /// horizontal movement uses nextBoolean, then X and Z floats in order.
    #[cfg(test)]
    #[test]
    fn powder_snow_snowflakes_use_the_vanilla_movement_gate_and_random_order() {
        let mut stationary = LegacyRandom::new(1);
        let mut untouched = LegacyRandom::new(1);
        assert_eq!(
            powder_snow_velocity(Vec3::new(0.0, 1.0, 0.0), &mut stationary),
            None
        );
        assert_eq!(stationary.next_int(), untouched.next_int());

        let seed = (0..1000)
            .find(|seed| {
                let mut random = LegacyRandom::new(*seed);
                random.next_boolean()
            })
            .unwrap();
        let mut vanilla = LegacyRandom::new(seed);
        assert!(vanilla.next_boolean());
        let x = (vanilla.next_float() * 2.0 - 1.0) * 0.083_333_336_f32;
        let z = (vanilla.next_float() * 2.0 - 1.0) * 0.083_333_336_f32;
        let expected = [f64::from(x), f64::from(0.05_f32), f64::from(z)];
        let mut random = LegacyRandom::new(seed);
        assert_eq!(
            powder_snow_velocity(Vec3::new(-0.2, 0.0, 0.0), &mut random),
            Some(expected)
        );
    }

    #[cfg(test)]
    fn overworld(hub: &Hub) -> sunrise_sim::lan::hub::levels::HubLevelId {
        hub.level_of("minecraft:overworld").unwrap()
    }

    /// A hub whose `minecraft:particle_type` registry holds `particle_names`
    /// in registry order, plus a near guest at (5, 64, 5) and a far one at
    /// (100, 64, 100).
    pub fn test_hub(
        label: &str,
        particle_names: Vec<String>,
        supplied_sync: Option<std::sync::Arc<data::SyncData>>,
    ) -> (
        Hub,
        std::sync::mpsc::Receiver<Out>,
        std::sync::mpsc::Receiver<Out>,
    ) {
        let (hub, near, far, _) = test_hub_in(label, particle_names, supplied_sync);
        (hub, near, far)
    }

    /// [`test_hub`] with the slab that holds the guests' records.
    pub fn test_hub_in(
        label: &str,
        particle_names: Vec<String>,
        supplied_sync: Option<std::sync::Arc<data::SyncData>>,
    ) -> (
        Hub,
        std::sync::mpsc::Receiver<Out>,
        std::sync::mpsc::Receiver<Out>,
        sunrise_sim::lan::TestSlab,
    ) {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, label.into(), 2)
        };
        let mut sync = data::SyncData::empty();
        sync.builtin.registries.insert(
            "minecraft:particle_type".to_string(),
            sunrise_protocol::registry::Ids::from_names(particle_names),
        );
        sync.dynamic.registries.insert(
            "minecraft:dimension_type".to_owned(),
            [
                "minecraft:overworld",
                "minecraft:the_end",
                "minecraft:the_nether",
            ]
            .map(|name| (name.to_owned(), None))
            .to_vec(),
        );
        let sync = supplied_sync.unwrap_or_else(|| std::sync::Arc::new(sync));
        let lan = Lan::start_with(sync.clone(), config).unwrap();
        let encoder = ChunkEncoder::new(
            [] as [(std::sync::Arc<str>, bool); 0],
            &sunrise_protocol::registry::Builtin::default(),
            &[],
            &[],
            Default::default(),
        );
        let hub_config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            allow_flight: false,
            seed: 0,
            max_players: 20,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        let mut hub = Hub::new(
            lan,
            sync,
            encoder,
            hub_config,
            std::sync::Arc::new(
                sunrise_gameplay_common::game::test_server_load()
                    .loop_context(sunrise_world::native_load_context::LoopSide::Server, []),
            ),
        );

        hub.register_level(sunrise_core::level_key::LevelKey::OVERWORLD);
        let mut slab = sunrise_sim::lan::TestSlab::new();
        let guest = |slab: &mut sunrise_sim::lan::TestSlab, conn, uuid, name: &str, at, tx| {
            let mut g = Guest::new(
                slab.alloc_at(at),
                Joined {
                    conn,
                    uuid,
                    name: name.into(),
                    properties: Vec::new(),
                    info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                    brand: "vanilla".into(),
                    sender: PlayerSender::new(tx, std::sync::Arc::default()),
                    latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
                    address: format!("127.0.0.1:{}", 25565 + conn).parse().unwrap(),
                    expected: false,
                },
                1,
                at,
                8,
            );
            g.placed = true;
            g.dimension = "minecraft:overworld".into();
            g
        };
        let (tx_near, rx_near) = std::sync::mpsc::channel();
        let near = guest(&mut slab, 1, 1, "NearPlayer", [5.0, 64.0, 5.0], tx_near);
        hub.guests.push(near, &mut slab);
        let (tx_far, rx_far) = std::sync::mpsc::channel();
        let far = guest(&mut slab, 2, 2, "FarPlayer", [100.0, 64.0, 100.0], tx_far);
        hub.guests.push(far, &mut slab);
        (hub, rx_near, rx_far, slab)
    }

    /// A blast's effects reach `ClientboundExplodePacket` as given: its centre
    /// particle, its weighted block particles and its sound.
    #[test]
    fn an_explosion_packet_carries_the_blasts_particles_and_sound() {
        let names = vec!["minecraft:flame".into(), "minecraft:end_rod".into()];
        let (hub, _near, _far) = test_hub("ExplosionEffectsTest", names, None);
        let block_particles = [ServerExplosionParticle {
            particle: ServerParticle::simple(ParticleType::EndRod),
            scaling: 0.25,
            speed: 2.0,
            weight: 3,
        }];
        let flame = ServerParticle::simple(ParticleType::Flame);
        let packet = explosion_packet(
            &hub,
            [1.0, 64.0, 2.0],
            5.0,
            7,
            &flame,
            "test:fuel_tank_burst",
            &block_particles,
        )
        .unwrap();
        assert_eq!(
            (packet.center, packet.radius, packet.block_count),
            ([1.0, 64.0, 2.0], 5.0, 7)
        );
        assert_eq!((packet.particle.id, packet.particle.data), (0, None));
        let [b] = packet.block_particles.as_slice() else {
            panic!("one block particle: {:?}", packet.block_particles);
        };
        assert_eq!(
            (b.particle.id, b.scaling, b.speed, b.weight),
            (1, 0.25, 2.0, 3)
        );
        assert_eq!(
            packet.sound,
            (-1, Some(("test:fuel_tank_burst".to_owned(), None)))
        );
    }

    /// The one `ClientboundLevelParticlesPacket` a guest receives.
    #[cfg(test)]
    fn level_particles(rx: &std::sync::mpsc::Receiver<Out>) -> play::LevelParticles {
        let out = rx
            .try_recv()
            .expect("guest should receive a LevelParticles packet");
        let body = match out {
            Out::Packet(body) => body,
            _ => panic!("expected Out::Packet"),
        };
        let mut r = sunrise_protocol::buf::Reader::new(&body);
        let id = r.varint().unwrap();
        match play::Clientbound::decode(id, r.rest()).unwrap() {
            play::Clientbound::LevelParticles(p) => p,
            other => panic!("expected LevelParticles packet, got {other:?}"),
        }
    }

    thread_local! {
        pub static PARTICLE_MAP_READS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    pub struct MeasuredParticle;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for MeasuredParticle {
        fn register(
            &self,
            registrar: &mut dyn mod_api::Registrar,
            _: &mod_api::RegistrationContext,
        ) {
            registrar.register_particle_type(
                "measured",
                false,
                mod_api::ParticleMapCodec::new(
                    |fields, _| match fields.get_str("measure") {
                        Some(mod_api::Tag::Int(value)) => {
                            PARTICLE_MAP_READS.set(PARTICLE_MAP_READS.get() + 1);
                            Ok(*value)
                        }
                        _ => Err("measure must be an integer".into()),
                    },
                    |value, _| {
                        Ok(mod_api::Compound::from([(
                            "measure".into(),
                            mod_api::Tag::Int(*value),
                        )]))
                    },
                ),
                mod_api::ParticleStreamCodec::mapped(
                    |value, _| Ok(value),
                    |value, _| {
                        if *value >= 0 {
                            Ok(*value)
                        } else {
                            Err("negative measure".into())
                        }
                    },
                ),
            );
        }
    }

    #[cfg(test)]
    #[test]
    #[cfg(any())]
    fn typed_particle_packet_is_shared_by_spawns_and_kept_from_vanilla_peers() {
        use sunrise_gameplay_common::game::lan_particle_data::{
            decode_mod_particle, server_particle_from_options,
        };

        let entries = [mod_api::ModEntry::new("test", Box::new(MeasuredParticle))];
        mod_platform::__private::part_tests::install_parts_fixture(&entries).unwrap();
        sunrise_gameplay_common::game::mods::resolve_particle_providers(&Default::default())
            .unwrap();
        let (mut hub, sunrise, vanilla, mut slab) =
            test_hub_in("TypedParticle", vec!["minecraft:crit".into()], None);
        hub.guests.update_all(|guest| {
            if guest.conn == 1 {
                guest.brand = "sunrise".into();
            }
        });
        for g in hub.guests.iter() {
            slab.body_parts(g.player)
                .unwrap()
                .body
                .set_position([1.0, 2.0, 3.0]);
        }
        let typed = mod_api::__private::decode_particle_map(
            "test:measured",
            &mod_api::Compound::from([("measure".into(), mod_api::Tag::Int(257))]),
        )
        .unwrap()
        .unwrap();
        let options = ParticleOptions::typed(typed).unwrap();
        let server_particle = server_particle_from_options(&options, None).unwrap();
        let at = [1.0, 2.0, 3.0];
        send_hub_level_particles(
            &hub,
            overworld(&hub),
            &server_particle,
            at,
            [0.25, 0.5, 1.0],
            2.0,
            2,
            &slab,
        );
        assert!(vanilla.try_recv().is_err());
        let mut packet = level_particles(&sunrise);
        let Some(ParticleData::Mod {
            name,
            options: bytes,
        }) = &packet.particle.data
        else {
            panic!("missing mod particle envelope")
        };
        assert_eq!(name, "test:measured");
        assert_eq!(bytes, &[1, 1, 0, 0]);
        assert!(decode_mod_particle(name, &bytes[..3]).is_none());
        assert!(decode_mod_particle(name, &[1, 1, 0, 0, 0]).is_none());
        let decoded = decode_mod_particle(name, bytes).unwrap();
        assert_eq!(decoded.typed_particle, options.typed_particle);
        let mut engine = sunrise_client::particles::ParticleEngine::new(
            &Default::default(),
            &Default::default(),
            &Default::default(),
        );
        engine.created_requests = Some(Vec::new());
        let mut random = LegacyRandom::new(23);
        engine.handle_level_particles(&mut random, None, &packet, &decoded);
        let created = engine.created_requests.as_mut().unwrap();
        assert_eq!(created.len(), 2);
        for request in created.drain(..) {
            assert_eq!(request.0.typed_particle, decoded.typed_particle);
        }
        packet.count = 0;
        packet.dist = [0.1, -0.2, 0.7];
        packet.max_speed = [0.3, 0.4, 0.9];
        engine.handle_level_particles(&mut random, None, &packet, &decoded);
        let created = engine.created_requests.take().unwrap();
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].1, at);
        assert_eq!(
            created[0].2.map(f64::to_bits),
            [
                0x3f9e_b852_0000_0000,
                0xbfb4_7ae1_6000_0000,
                0x3fe4_28f5_c000_0000
            ]
        );

        send_hub_level_particles(
            &hub,
            overworld(&hub),
            &ServerParticle::simple(ParticleType::from_name("crit").unwrap()),
            at,
            [0.0; 3],
            0.0,
            1,
            &slab,
        );
        let Out::Packet(vanilla) = vanilla.try_recv().unwrap() else {
            panic!("expected vanilla particle packet")
        };
        let Out::Packet(sunrise) = sunrise.try_recv().unwrap() else {
            panic!("expected vanilla particle packet")
        };
        assert_eq!(vanilla, sunrise);
        // Numeric particle ID with no mod envelope or appended stream body.
        let mut expected = vec![
            sunrise_protocol::ids::play::clientbound::LEVEL_PARTICLES as u8,
            0,
            0,
            0,
        ];
        for coordinate in at {
            expected.extend(coordinate.to_be_bytes());
        }
        expected.extend([0; 6 * 4]);
        expected.extend([1, 0]);
        assert_eq!(vanilla, expected);
    }

    /// `ShulkerBullet.hurtServer`: fifteen crit particles (spread 0.2, speed 0.0)
    /// are sent to tracking players within 32 blocks.
    #[test]
    fn hitting_shulker_bullet_sends_15_crit_particles_to_players() {
        let (hub, rx_near, rx_far, slab) =
            test_hub_in("ShulkerBulletTest", vec!["minecraft:crit".into()], None);

        let at = [0.0, 64.0, 0.0];
        let particle = ServerParticle::simple(ParticleType::from_name("crit").unwrap());
        send_hub_level_particles(
            &hub,
            overworld(&hub),
            &particle,
            at,
            [0.2, 0.2, 0.2],
            0.0,
            15,
            &slab,
        );

        assert!(
            rx_far.try_recv().is_err(),
            "far guest should not receive particles"
        );

        let p = level_particles(&rx_near);
        assert_eq!(p.count, 15);
        assert_eq!(p.dist, [0.2, 0.2, 0.2]);
        assert_eq!(p.max_speed, [0.0; 3]);
        assert_eq!(p.pos, at);
        assert_eq!(p.particle.id, 0);
    }

    /// `VibrationSystem.Ticker.trySelectAndScheduleVibration`: the one packet
    /// is at the vibration's origin, count 1, no spread or speed, and carries
    /// the listener's `PositionSource` and the arrival time in ticks. The
    /// block listeners send a block position; the warden and allay send
    /// themselves (`EntityPositionSource`).
    #[test]
    fn vibration_particles_carry_their_listener_and_arrival_ticks() {
        // `Particle::read` reads a vibration's data from its pinned id, 58.
        let mut names = vec!["minecraft:empty".to_string(); 58];
        names.push("minecraft:vibration".to_string());
        let (hub, rx_near, rx_far, slab) = test_hub_in("VibrationTest", names, None);

        let source = PositionSource::Block([3, 64, -7]);
        let at = [1.25, 64.0, 3.75];
        let particle = ServerParticle::vibration(source, 14);
        send_hub_level_particles(
            &hub,
            overworld(&hub),
            &particle,
            at,
            [0.0; 3],
            0.0,
            1,
            &slab,
        );

        assert!(rx_far.try_recv().is_err(), "only players within 32 blocks");
        let p = level_particles(&rx_near);
        assert_eq!(p.count, 1, "one signal");
        assert_eq!(p.dist, [0.0; 3]);
        assert_eq!(p.max_speed, [0.0; 3]);
        assert_eq!(p.randomization, 0, "DEFAULT");
        assert_eq!(p.pos, at);
        assert_eq!(p.particle.id, 58);
        assert_eq!(
            p.particle.data,
            Some(ParticleData::Vibration {
                source: NetworkPositionSource::Block([3, 64, -7]),
                ticks: 14,
            })
        );

        // A listener entity travels as `EntityPositionSource`: its id and the
        // offset to its eyes.
        let source = PositionSource::Entity {
            id: 42,
            y_offset: 1.15,
        };
        let particle = ServerParticle::vibration(source, 7);
        send_hub_level_particles(
            &hub,
            overworld(&hub),
            &particle,
            at,
            [0.0; 3],
            0.0,
            1,
            &slab,
        );
        assert!(rx_far.try_recv().is_err(), "only players within 32 blocks");
        let p = level_particles(&rx_near);
        assert_eq!(p.count, 1);
        assert_eq!(p.dist, [0.0; 3]);
        assert_eq!(p.max_speed, [0.0; 3]);
        assert_eq!(p.randomization, 0);
        assert_eq!(p.pos, at);
        assert_eq!(p.particle.id, 58);
        assert_eq!(
            p.particle.data,
            Some(ParticleData::Vibration {
                source: NetworkPositionSource::Entity {
                    id: 42,
                    y_offset: 1.15,
                },
                ticks: 7,
            })
        );
        assert!(
            hub.particle(&ParticleOptions::simple(ParticleType::Vibration), None)
                .is_none()
        );
        assert!(
            hub.server_particle(&ServerParticle::simple(ParticleType::Vibration))
                .is_none()
        );
    }

    #[test]
    fn received_vibration_sources_preserve_block_coordinates_and_entity_offsets() {
        assert_eq!(
            particle_position_source(&NetworkPositionSource::Block([-12, 64, 300])),
            PositionSource::Block([-12, 64, 300]),
        );
        assert_eq!(
            particle_position_source(&NetworkPositionSource::Entity {
                id: 42,
                y_offset: 1.15,
            }),
            PositionSource::Entity {
                id: 42,
                y_offset: 1.15,
            },
        );
        // Identity conversion does not turn an invalid destination id into a
        // different entity; the destination lookup decides whether it exists.
        assert_eq!(
            particle_position_source(&NetworkPositionSource::Entity {
                id: -1,
                y_offset: -0.25,
            }),
            PositionSource::Entity {
                id: -1,
                y_offset: -0.25,
            },
        );
    }

    /// `ParticleTypes.STREAM_CODEC` for `ColorParticleOption` (`flash`, with
    /// `entity_effect` and `tinted_leaves`): the colour as its ARGB int.
    #[test]
    fn flash_particles_carry_their_colour_to_guests() {
        let (hub, rx_near, rx_far, slab) = test_hub_in(
            "FlashTest",
            {
                // `Particle::read` reads a flash's colour from its pinned id, 52.
                let mut names = vec!["minecraft:empty".to_string(); 52];
                names.push("minecraft:flash".to_string());
                names
            },
            None,
        );

        let at = [0.0, 64.0, 0.0];
        let particle = ServerParticle::colored(ParticleType::Flash, [1.0, 0.0, 0.0, 1.0]);
        send_hub_level_particles(
            &hub,
            overworld(&hub),
            &particle,
            at,
            [0.0; 3],
            0.0,
            1,
            &slab,
        );

        assert!(rx_far.try_recv().is_err(), "only players within 32 blocks");
        let p = level_particles(&rx_near);
        assert_eq!(p.particle.id, 52);
        assert_eq!(
            p.particle.data,
            Some(ParticleData::Color(0xFFFF_0000u32 as i32))
        );
    }

    #[test]
    fn issue_6335_a_high_bit_emitter_id_reaches_the_entity_sound() {
        let wire = 0x8000_0001_u32 as i32;
        assert_eq!(super::native_sound_emitter(Some(wire)), Some(0x8000_0001));
        assert_eq!(super::native_sound_emitter(Some(-1)), Some(u32::MAX));
        assert_eq!(super::native_sound_emitter(None), None);
    }

    #[cfg(test)]
    #[test]
    fn shared_particle_broadcast_skips_zero_owns_one_and_shares_two_or_more() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let (hub, rx1, rx2, mut slab) = test_hub_in(
            "SharedParticles",
            vec![
                "minecraft:soul".into(),
                "minecraft:snowflake".into(),
                "minecraft:crit".into(),
            ],
            None,
        );
        let at = [5.0, 64.0, 5.0];
        let mut host = LanHost::for_test(hub);
        // Add a placed connectionless fake player at `at` to verify fake guests are excluded.
        let mut fake = Guest::new(
            slab.alloc_at(at),
            Joined {
                conn: 3,
                uuid: 3,
                name: "FakePlayer".into(),
                properties: Vec::new(),
                info: sunrise_protocol::packets::configuration::ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::disabled(),
                latency: Arc::default(),
                address: "127.0.0.1:25568".parse().unwrap(),
                expected: false,
            },
            3,
            at,
            8,
        );
        fake.kind = sunrise_sim::lan::guest::GuestKind::Fake;
        fake.placed = true;
        fake.dimension = "minecraft:overworld".into();
        host.hub.guests.push(fake, &mut slab);

        // Zero recipients (and fake-only audience): encode closure must not run.
        let encodes = AtomicUsize::new(0);
        send_native_nearby(
            &host,
            "minecraft:overworld",
            false,
            None,
            |_| false,
            || {
                encodes.fetch_add(1, Ordering::Relaxed);
                Some(vec![1, 2, 3])
            },
            &slab,
        );
        send_native_nearby(
            &host,
            "minecraft:overworld",
            false,
            Some(1),
            |pos| within_range(at, pos, 32.0),
            || {
                encodes.fetch_add(1, Ordering::Relaxed);
                Some(vec![1, 2, 3])
            },
            &slab,
        );
        assert_eq!(encodes.load(Ordering::Relaxed), 0);
        assert!(rx1.try_recv().is_err());
        assert!(rx2.try_recv().is_err());

        // One real recipient plus one fake player: owned Body, 1 encode, no Arc sharing.
        let encodes = AtomicUsize::new(0);
        {
            let _hold = sunrise_sim::lan::Holding::start();
            send_native_nearby(
                &host,
                "minecraft:overworld",
                false,
                None,
                |pos| within_range(at, pos, 32.0),
                || {
                    encodes.fetch_add(1, Ordering::Relaxed);
                    Some(vec![4, 5, 6])
                },
                &slab,
            );
            assert_eq!(encodes.load(Ordering::Relaxed), 1);
            let h1 = host.hub.guests[0].sender.test_held_bodies();
            assert_eq!(h1.len(), 1);
            assert!(
                matches!(&h1[0], Body::Owned(bytes) if *bytes == [4, 5, 6]),
                "real guest plus fake player must still use owned body"
            );
        }
        assert!(matches!(rx1.try_recv().unwrap(), Out::Packets(b) if b == [vec![4, 5, 6]]));
        assert!(rx2.try_recv().is_err());

        // One recipient (NearPlayer within 32 blocks, FarPlayer at 100): owned Body, 1 encode.
        let expected_soul = C::LevelParticles(play::LevelParticles {
            particle: Particle { id: 0, data: None },
            override_limiter: false,
            always_show: false,
            pos: at,
            dist: [0.1, 0.2, 0.3],
            max_speed: [1.0; 3],
            count: 0,
            randomization: 0,
        })
        .encode();
        {
            let _hold = sunrise_sim::lan::Holding::start();
            send_soul_particle(&host, overworld(&host.hub), at, [0.1, 0.2, 0.3], &slab);
            let held1 = host.hub.guests[0].sender.test_held_bodies();
            let held2 = host.hub.guests[1].sender.test_held_bodies();
            assert_eq!(held1.len(), 1);
            assert!(held2.is_empty());
            assert!(
                matches!(&held1[0], Body::Owned(bytes) if *bytes == expected_soul),
                "single recipient must receive owned body without Arc sharing"
            );
        }
        assert!(matches!(rx1.try_recv().unwrap(), Out::Packets(b) if b == [expected_soul.clone()]));
        assert!(rx2.try_recv().is_err());

        // Two recipients: encode once into one shared Arc<[u8]> across both guests.
        for g in host.hub.guests.iter() {
            slab.body_parts(g.player).unwrap().body.set_position(at);
        }
        let encodes = AtomicUsize::new(0);
        {
            let _hold = sunrise_sim::lan::Holding::start();
            send_native_nearby(
                &host,
                "minecraft:overworld",
                false,
                None,
                |_| true,
                || {
                    encodes.fetch_add(1, Ordering::Relaxed);
                    Some(vec![7, 8, 9])
                },
                &slab,
            );
            assert_eq!(encodes.load(Ordering::Relaxed), 1);
            let h1 = host.hub.guests[0].sender.test_held_bodies();
            let h2 = host.hub.guests[1].sender.test_held_bodies();
            let (Body::Shared(a), Body::Shared(b)) = (&h1[0], &h2[0]) else {
                panic!("two recipients must share one Body::Shared");
            };
            assert!(Arc::ptr_eq(a, b));
        }
        assert!(matches!(rx1.try_recv().unwrap(), Out::Packets(b) if b == [vec![7, 8, 9]]));
        assert!(matches!(rx2.try_recv().unwrap(), Out::Packets(b) if b == [vec![7, 8, 9]]));

        // Two recipients via send_snowflake_particle also share one Body::Shared.
        let expected_flake = C::LevelParticles(play::LevelParticles {
            particle: Particle { id: 1, data: None },
            override_limiter: false,
            always_show: false,
            pos: at,
            dist: [0.0; 3],
            max_speed: [0.25, 0.05, -0.25],
            count: 1,
            randomization: 1,
        })
        .encode();
        {
            let _hold = sunrise_sim::lan::Holding::start();
            send_snowflake_particle(&host, overworld(&host.hub), at, [0.25, 0.05, -0.25], &slab);
            let h1 = host.hub.guests[0].sender.test_held_bodies();
            let h2 = host.hub.guests[1].sender.test_held_bodies();
            let (Body::Shared(a), Body::Shared(b)) = (&h1[0], &h2[0]) else {
                panic!("two snowflake recipients must share one Body::Shared");
            };
            assert!(Arc::ptr_eq(a, b));
            assert_eq!(a.as_ref(), expected_flake.as_slice());
        }
        assert!(
            matches!(rx1.try_recv().unwrap(), Out::Packets(b) if b == [expected_flake.clone()])
        );
        assert!(matches!(rx2.try_recv().unwrap(), Out::Packets(b) if b == [expected_flake]));
    }

    #[cfg(test)]
    #[test]
    fn level_phase_particle_and_end_phase_packet_arrive_in_one_tick_handoff() {
        use sunrise_protocol::buf::Reader;

        let (hub, rx_near, _rx_far, slab) =
            test_hub_in("SingleHandoff", vec!["minecraft:crit".into()], None);
        let mut host = LanHost::for_test(hub);
        host.hub.ticks = 601;

        let holding = sunrise_sim::lan::Holding::start();
        send_hub_level_particles(
            &host.hub,
            overworld(&host.hub),
            &ServerParticle::simple(ParticleType::Crit),
            [5.0, 64.0, 5.0],
            [0.0; 3],
            0.0,
            1,
            &slab,
        );
        host.hub.end_tick();
        assert!(
            rx_near.try_recv().is_err(),
            "held tick packets must not flush before handoff"
        );
        drop(holding);

        let mut handovers = Vec::new();
        while let Ok(out) = rx_near.try_recv() {
            handovers.push(out);
        }
        assert_eq!(
            handovers.len(),
            1,
            "level-phase and end-phase output must arrive in one hand-over"
        );
        let Out::Packets(bodies) = handovers.pop().unwrap() else {
            panic!("expected one Out::Packets batch");
        };
        let decoded: Vec<C> = bodies
            .iter()
            .map(|body| {
                let mut r = Reader::new(body);
                let id = r.varint().unwrap();
                C::decode(id, r.rest()).unwrap()
            })
            .collect();
        let particle_idx = decoded
            .iter()
            .position(|p| matches!(p, C::LevelParticles(_)))
            .expect("missing level-phase LevelParticles packet");
        let end_phase_idx = decoded
            .iter()
            .position(|p| matches!(p, C::PlayerInfoUpdate(u) if u.actions == 16))
            .expect("missing end-phase PlayerInfoUpdate packet");
        assert!(
            particle_idx < end_phase_idx,
            "level-phase particle ({particle_idx}) must precede end-phase packet ({end_phase_idx})"
        );
    }
}
