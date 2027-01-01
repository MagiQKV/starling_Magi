//! Mobs and the guests of an open world. The mob code sees one player
//! (`MobWorld.player`, `Who::Player`); with guests on, each mob sees the
//! player vanilla's `Level.getNearestPlayer` would give it, and keeps the
//! guest it targets until it lets go. What it then does to `Who::Player`
//! (hits, pushes, fire, its projectiles) runs with that guest swapped in.
use crate::game::ServerGame;
use crate::game::server_side::players::ServerPlayersRef;
use sunrise_core::geometry::{Aabb, Vec3};
pub(in crate::game) use sunrise_gameplay::lan::mob_players::{
    Present, guest_bounds, omen_of, player_for_in,
};
use sunrise_gameplay_common::game::fishing_common;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
use sunrise_gameplay_common::lan::mob_players::GuestViews;
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::{
    lan::{GuestRead, PlayerBodies, PlayerRecords},
    mobs::{MobEvent, PlayerView, Who},
    projectiles::{Hit, Projectile},
    store::key::EntityKey,
};

macro_rules! view_loan_paths {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy)]
        #[repr(usize)]
        enum ViewLoan {
            $($variant),+
        }

        impl ViewLoan {
            const NAMES: [&'static str; Self::Refused as usize + 1] = [$($name),+];
        }
    };
}

view_loan_paths! {
    First => "first",
    Border => "border",
    Attachments => "attachments",
    PendingEffect => "pending_effect",
    ArmourCallback => "armour_callback",
    Other => "other",
    Parked => "parked",
    Refused => "refused",
}

fn publish_view_counts(counts: impl IntoIterator<Item = u64>) {
    use std::sync::OnceLock;
    use sunrise_perf_format::Counter;
    static COUNTERS: OnceLock<[Counter; ViewLoan::NAMES.len()]> = OnceLock::new();
    let counters = COUNTERS.get_or_init(|| {
        let registry = sunrise_perf_format::counter_registry();
        ViewLoan::NAMES.map(|path| registry.counter("mob_guest_views", &[("path", path)]))
    });
    for (counter, count) in counters.iter().zip(counts) {
        if count != 0 {
            counter.add(count);
        }
    }
}

#[inline]
pub(in crate::game) fn guest_views_must_refresh() -> bool {
    #[cfg(feature = "state-digest")]
    if crate::game::state_transcript::is_recording() {
        return true;
    }
    #[cfg(test)]
    if FORCE_GUEST_VIEW_LOAN.get() {
        return true;
    }
    false
}

impl ServerGame<'_> {
    /// How mobs see each guest in play with the guest swapped in.
    #[inline(always)]
    pub fn lan_guest_views(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> GuestViews {
        let mut conns = Vec::new();
        let mut views = Vec::new();
        self.fill_lan_guest_views(lp, &mut conns, &mut views);
        views
    }

    /// Resume from parked state only when it matches the swapped-in actor and the loan has no side effects.
    #[cfg(test)]
    #[inline(always)]
    pub(in crate::game) fn resume_guest_views(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> GuestViews {
        let mut conns = Vec::new();
        let mut views = Vec::new();
        self.fill_resume_guest_views(lp, &mut conns, &mut views);
        views
    }

    /// [`Self::lan_guest_views`] into reusable buffers.
    #[inline(always)]
    pub(in crate::game) fn fill_lan_guest_views(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conns_buf: &mut Vec<(u32, u128, [f64; 3])>,
        out: &mut GuestViews,
    ) {
        self.collect_guest_views_into::<false>(lp, conns_buf, out);
    }

    /// Resume guest views into reusable buffers.
    #[inline(always)]
    pub(in crate::game) fn fill_resume_guest_views(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conns_buf: &mut Vec<(u32, u128, [f64; 3])>,
        out: &mut GuestViews,
    ) {
        if guest_views_must_refresh() {
            self.fill_lan_guest_views(lp, conns_buf, out);
        } else {
            self.collect_guest_views_into::<true>(lp, conns_buf, out);
        }
    }

    fn collect_guest_views_into<const PARKED: bool>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conns_buf: &mut Vec<(u32, u128, [f64; 3])>,
        out: &mut GuestViews,
    ) {
        conns_buf.clear();
        out.clear();
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let level = lp.lv.hub_level();
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        conns_buf.extend(
            host.hub
                .guests
                .iter()
                .filter_map(|g| GuestRead::of(g, &players))
                .filter(|g| {
                    host.hub.here(level, g) && g.loaded && !g.body.death.dead && !g.is_fake()
                })
                .map(|g| {
                    let at = g.position();
                    let before = g.body.presence.previous_position;
                    let moved = [0, 1, 2].map(|k| at[k] - before[k]);
                    (g.conn, g.uuid, moved)
                }),
        );
        if conns_buf.is_empty() {
            return;
        }
        if crate::tick_profile::guest_views_captured() {
            self.project_guest_views_into::<true>(lp, conns_buf, PARKED, out);
        } else {
            self.project_guest_views_into::<false>(lp, conns_buf, PARKED, out);
        }
    }

    fn any_guest_faulted(&self) -> bool {
        self.server.lan.as_ref().is_some_and(|host| {
            host.hub
                .guests
                .iter()
                .any(|row| self.server.players.is_faulted(row.player))
        })
    }

    fn project_guest_views_into<const CAPTURE: bool>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conns_buf: &[(u32, u128, [f64; 3])],
        parked: bool,
        out: &mut GuestViews,
    ) {
        out.reserve(conns_buf.len());
        let mut counts = [0; ViewLoan::NAMES.len()];
        let mut any_faulted = parked && self.any_guest_faulted();
        let mut interaction_keys: Option<(
            std::sync::Arc<sunrise_world::attributes::entity::Catalog>,
            [Option<sunrise_world::attributes::live::Key>; 2],
        )> = None;
        for &(conn, uuid, moved) in conns_buf {
            let view = if parked {
                self.project_parked_guest(lp, conn, uuid, moved, any_faulted, &mut interaction_keys)
            } else {
                Err(ViewLoan::First)
            };
            let reason = match view {
                Ok(view) => {
                    if CAPTURE {
                        counts[ViewLoan::Parked as usize] += 1;
                    }
                    out.push((conn, view));
                    continue;
                }
                Err(reason) => reason,
            };
            #[cfg(test)]
            GUEST_VIEW_LOANS.set(GUEST_VIEW_LOANS.get() + 1);
            let lent = self.as_player(lp, conn, |g, lp| g.player_view(lp));
            if parked {
                any_faulted = self.any_guest_faulted();
            }
            if CAPTURE {
                counts[if lent.is_some() {
                    reason as usize
                } else {
                    ViewLoan::Refused as usize
                }] += 1;
            }
            if let Some(Some(mut v)) = lent {
                v.hero = false;
                v.velocity = Vec3::new(moved[0], moved[1], moved[2]);
                v.uuid = sunrise_sim::lan::playerdata::uuid_ints(uuid);
                v.remote = true;
                out.push((conn, v));
            }
        }
        if CAPTURE {
            publish_view_counts(counts);
        }
    }

    /// Read the parked view only when it equals the swapped-in view and a real loan would have no side effects.
    #[expect(
        clippy::needless_arbitrary_self_type,
        reason = "Exclude the helper from replacement without forcing inlining"
    )]
    fn project_parked_guest(
        self: &Self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
        uuid: u128,
        moved: [f64; 3],
        any_faulted: bool,
        interaction_keys: &mut Option<(
            std::sync::Arc<sunrise_world::attributes::entity::Catalog>,
            [Option<sunrise_world::attributes::live::Key>; 2],
        )>,
    ) -> Result<PlayerView, ViewLoan> {
        use sunrise_core::geometry::border::BorderStatus;
        use sunrise_gameplay_common::game::{held_items::OFFHAND_SLOT, view_vector};
        use sunrise_sim::{first_person_sim::Hand, store::occupant::ServerOccupant};

        if self.server.players.actor_conn().is_some() || self.server.players.in_player_action() {
            return Err(ViewLoan::Other);
        }
        let host = self.server.lan.as_ref().ok_or(ViewLoan::Other)?;
        let g = host.hub.guest(conn).ok_or(ViewLoan::Other)?;
        if self
            .server
            .players
            .header(g.player)
            .is_some_and(|header| header.attachments.registration().is_some())
        {
            return Err(ViewLoan::Attachments);
        }
        let body = self
            .server
            .players
            .body_view(g.player)
            .ok_or(ViewLoan::Other)?;
        let mode = self
            .server
            .players
            .mode_view(g.player)
            .ok_or(ViewLoan::Other)?;
        let p = body.body.motion().ok_or(ViewLoan::Other)?;
        let play = self.server.players.get(g.player).ok_or(ViewLoan::Other)?;
        let combat = play.server.combat.0.record().ok_or(ViewLoan::Other)?;
        let settled = self
            .server
            .players
            .player_body_of(g.player)
            .zip(mod_api::EntityId::new(g.entity_id as u32))
            .is_some_and(|(body, id)| {
                lp.common.lv.store.player_body(body).is_some()
                    && lp.common.lv.store.by_id(id) == Some(ServerOccupant::Player(body))
                    && self.server.levels.0.directory().route(id)
                        == Some(lp.common.lv.store.instance())
            });
        let border = p.border.as_ref().ok_or(ViewLoan::Border)?;
        let level_border = lp.common.lv.border.geometry();
        if border.status() != BorderStatus::Stationary
            || level_border.status() != BorderStatus::Stationary
            || border.center().map(f64::to_bits) != level_border.center().map(f64::to_bits)
            || border.absolute_max() != level_border.absolute_max()
            || border.size().to_bits() != level_border.size().to_bits()
        {
            return Err(ViewLoan::Border);
        }
        if g.uuid != uuid
            || !settled
            || !g.participates_online()
            || !host.hub.here(lp.lv.hub_level(), g)
            || !g.placed
            || !g.loaded
            || body.death.dead
            || g.released
            || g.respawning
            || g.handover.is_some()
        {
            return Err(ViewLoan::Other);
        }
        let vehicle = self.server_player_vehicle_id(lp, g.player);
        // The acting copy can compare unequal to the parked values when they contain NaN.
        let acting_rotation = [body.yaw, body.pitch];
        let acting_abilities = mode.abilities;
        if (vehicle.is_none() && acting_rotation != [body.yaw, body.pitch])
            || acting_abilities != mode.abilities
            || any_faulted
            || lp.pl.ender_open.is_some()
            || self
                .own_profile_uuid(lp)
                .is_some_and(|actor| self.common.own_hook(&lp.common, actor).is_some())
            || self.common.own_hook(&lp.common, uuid).is_some()
            || (self.common.adv.remote_tree.is_none() && self.common.adv.tree.list.is_empty())
            || play.common.craft_grid.len() != 9
            || play.common.craft_grid.iter().any(Option::is_some)
            || !play.common.stats.events.is_empty()
            || mode.respawn_saved.is_some()
            || (vehicle.is_none() && g.vehicle_good.is_some())
            || lp.pl.out.rotation_forced
            || !self.server.teleport_notes.is_empty()
            || play.server.menu_publications.pending()
            || !play.server.out.ender_menus.is_empty()
            || sunrise_sim::block_contact::has_pending()
            || !p.events.is_empty()
            || p.health.indicated_dir.is_some()
            || p.teleported
            || p.teleported_delta != [false; 3]
            || body.body.pending()
            || play.server.food_heard.0 != p.health.food.food
            || play.server.food_heard.1.to_bits() != p.health.food.saturation.to_bits()
        {
            return Err(ViewLoan::PendingEffect);
        }
        if p.entity_id != g.entity_id
            || p.yaw.to_bits() != body.yaw.to_bits()
            || p.pitch.to_bits() != body.pitch.to_bits()
            || p.spectator != mode.spectator()
            || p.local_spectator != mode.spectator()
            || p.may_fly != mode.abilities.may_fly
            || p.flying != mode.abilities.flying
            || p.flying_speed.to_bits() != mode.abilities.flying_speed.to_bits()
            || p.invulnerable != mode.abilities.invulnerable
            || p.client_loaded != g.client_loaded(body)
            || p.is_passenger != vehicle.is_some()
            || !p.collision_exclusions.is_empty()
            || !body.body.collision_exclusions().is_empty()
        {
            return Err(ViewLoan::Other);
        }
        let selected = play
            .common
            .inventory
            .get(play.common.selected)
            .and_then(Option::as_ref);
        let catalog = p.attributes.catalog();
        if !interaction_keys
            .as_ref()
            .is_some_and(|(cached, _)| std::sync::Arc::ptr_eq(cached, catalog))
        {
            *interaction_keys = Some((
                std::sync::Arc::clone(catalog),
                [
                    "minecraft:entity_interaction_range",
                    "minecraft:block_interaction_range",
                ]
                .map(|name| p.attributes.key(name)),
            ));
        }
        let keys = &interaction_keys.as_ref().expect("interaction keys").1;
        if p.main_hand.as_deref() != selected.filter(|s| s.count > 0).map(|s| s.item.as_ref())
            || keys.iter().any(|key| {
                key.as_ref()
                    .and_then(|key| p.attributes.lookup(Some(key)))
                    .is_some_and(|handle| {
                        !p.attributes.instance(&handle).is_ok_and(|a| !a.is_dirty())
                    })
            })
        {
            return Err(ViewLoan::Other);
        }

        if self.common.native_lifecycle.epoch().is_some()
            && play.common.armor.iter().flatten().any(|stack| {
                mod_api::__private::item_listens(mod_api::HookId::MakesPiglinsNeutral, &stack.item)
            })
        {
            return Err(ViewLoan::ArmourCallback);
        }
        let position = p.position;
        let width = f64::from(p.dimensions.width) / 2.0;
        let bounds = Aabb::new(
            Vec3::new(position.x - width, position.y, position.z - width),
            Vec3::new(
                position.x + width,
                position.y + f64::from(p.dimensions.height),
                position.z + width,
            ),
        );
        Ok(
            sunrise_gameplay::lan::mob_players::player_view_from_motion!(
                p,
                position,
                bounds,
                [
                    position.x,
                    position.y + f64::from(p.dimensions.eye_height),
                    position.z,
                ],
                play.common.armor,
                play.common.potion_effects,
                creative: mode.creative() || mode.spectator(),
                sneaking: body.presence.sneaking,
                look: view_vector(body.yaw, body.pitch),
                main_hand: if self.common.hand == Hand::Off || play.common.selected == OFFHAND_SLOT {
                    play.common.offhand.as_ref()
                } else {
                    selected
                }
                .map(|s| s.item.clone()),
                off_hand: play.common.offhand,
                spectator: mode.spectator(),
                gold_armor: play.common.armor.iter().any(Option::is_some)
                    && self.piglin_safe_armor(&play.common.armor, |_, tagged| tagged),
                hurt_by: combat.last_hurt_by.as_ref().and_then(|((id, _), at)| {
                    (self.level_data.game_time - at <= 100).then_some((Who::Mob(*id), *at))
                }),
                velocity: Vec3::new(moved[0], moved[1], moved[2]),
                yaw: body.yaw,
                sprinting: body.body.sprinting(),
                hero: false,
                uuid: sunrise_sim::lan::playerdata::uuid_ints(uuid),
                remote: true,
                sleeping: mode.is_sleeping(),
                sleep_timer: mode.sleep_timer,
                vehicle_id: vehicle,
                vehicle_view: |id| self.mob_player_vehicle(lp, id),
            ),
        )
    }

    /// The guest `conn`'s real identity — the uuid its lent view carries and
    /// its entity id — when the guest is a player the tick can name: a fake
    /// guest resolves as none, as the write handle refuses it (#1077).
    pub fn guest_identity(&self, conn: u32) -> Option<([i32; 4], u32)> {
        let guest = self.server.lan.as_ref()?.hub.guest(conn)?;
        if guest.is_fake() {
            return None;
        }
        let uuid = sunrise_sim::lan::playerdata::uuid_ints(guest.uuid);
        let id = sunrise_gameplay_common::game::entity_ids::entity_id_bits(guest.entity_id);
        Some((uuid, id))
    }

    /// Runs `f` as each guest in play here, for what strikes every player in
    /// an area (`Level.getEntities`), not only the window's own.
    pub(in crate::game::server_side) fn each_guest_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnMut(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) {
        self.each_guest_hit_except(lp, None, f);
    }

    /// [`Self::each_guest_hit`] leaving out the guest `except` (the one a
    /// firework rocket is attached to, which it hurts on its own).
    pub(in crate::game::server_side) fn each_guest_hit_except(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        except: Option<u32>,
        mut f: impl FnMut(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let level = lp.lv.hub_level();
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let conns: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter_map(|g| GuestRead::of(g, &players))
            .filter(|g| {
                host.hub.here(level, g) && g.loaded && !g.body.death.dead && Some(g.conn) != except
            })
            .map(|g| g.conn)
            .collect();
        for conn in conns {
            self.guest_hit_by(lp, conn, &mut f);
        }
    }

    /// One mob event aimed at a guest, run as that guest (`guest_hit_by`).
    pub(in crate::game) fn lan_guest_mob_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        action: sunrise_gameplay_common::game::creatures::GuestAction,
    ) {
        let (conn, mob, event) = action;
        self.guest_hit_by(lp, conn, |g, lp| g.guest_mob_event(lp, mob, event));
    }

    /// One mob event, with the guest swapped in. A hit knows the mob that
    /// swung, so nothing guesses it from where the hit came from.
    pub fn guest_mob_event(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: u32,
        e: MobEvent,
    ) {
        if matches!(
            e,
            MobEvent::AttackPlayer(..)
                | MobEvent::AttackPlayerWithEffect { .. }
                | MobEvent::Sting {
                    target: Who::Player,
                    ..
                }
        ) {
            lp.pl.combat.0.melee_mob = Some(mob);
        }
        let _ = self.handle_mob_events(lp, vec![e]);
        // Used up by the hit; a blow that hurt nobody leaves it to no other.
        lp.pl.combat.0.melee_mob = None;
    }

    /// Guest boxes for placement obstruction and spatial trigger counts (includes corpses through death tick 19).
    pub(in crate::game) fn lan_block_trigger_boxes_into(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        out: &mut Vec<([f64; 3], [f64; 3])>,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let level = lp.lv.hub_level();
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        out.extend(
            host.hub
                .guests
                .simulation_iter()
                .filter_map(|g| GuestRead::of(g, &players))
                .filter(|g| host.hub.here(level, g) && g.loaded && g.blocks_building())
                .map(|g| {
                    let b = g.bounds();
                    let (lo, hi) = (b.min_position(), b.max_position());
                    ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z])
                }),
        );
    }
    /// Alive, non-spectator guest boxes for `Entity.checkInsideBlocks` contact callbacks (`isAlive`).
    pub(in crate::game) fn lan_alive_block_contact_boxes_into(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        out: &mut Vec<([f64; 3], [f64; 3])>,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let level = lp.lv.hub_level();
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        out.extend(
            host.hub
                .guests
                .simulation_iter()
                .filter_map(|g| GuestRead::of(g, &players))
                .filter(|g| {
                    host.hub.here(level, g) && g.loaded && !g.body.death.dead && !g.spectator()
                })
                .map(|g| {
                    let b = g.bounds();
                    let (lo, hi) = (b.min_position(), b.max_position());
                    ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z])
                }),
        );
    }
    /// The same guests' cast fishing hooks, for `GameLevel::trigger_projectiles`.
    pub(in crate::game::server_side) fn lan_hook_triggers(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        out: &mut Vec<(Aabb, bool)>,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let level = lp.lv.hub_level();
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let acting = self.server_own_profile_uuid(lp);
        out.extend(
            host.hub
                .guests
                .simulation_iter()
                .filter_map(|g| GuestRead::of(g, &players))
                .filter(|g| {
                    host.hub.here(level, g) && g.loaded && !g.body.death.dead && !g.spectator()
                })
                .map(|g| g.row)
                .filter(|g| acting != Some(g.uuid))
                .filter_map(|g| {
                    let (key, hook) = self.common.own_hook(&lp.common, g.uuid)?;
                    let at = lp.common.lv.store.base(key)?.position();
                    Some((fishing_common::bounds(at), hook.applies_block_effects()))
                }),
        );
    }
    /// The same guests' feet and whether they stand on the ground, for the
    /// blocks that also ask that (`BigDripleafBlock.canEntityTilt`).
    pub(in crate::game::server_side) fn lan_guest_feet_into(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        out: &mut Vec<([f64; 3], bool)>,
    ) {
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let level = lp.lv.hub_level();
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        out.extend(
            host.hub
                .guests
                .iter()
                .filter_map(|g| GuestRead::of(g, &players))
                .filter(|g| {
                    host.hub.here(level, g) && g.loaded && !g.body.death.dead && !g.spectator()
                })
                .map(|g| (g.position(), g.body.body.on_ground())),
        );
    }

    #[cfg(test)]
    pub(in crate::game::server_side) fn lan_guest_feet(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<([f64; 3], bool)> {
        let mut out = Vec::new();
        self.lan_guest_feet_into(lp, &mut out);
        out
    }

    /// A projectile that hit a guest: its hit runs as theirs. False when
    /// `id` is not a guest.
    pub(in crate::game::server_side) fn lan_projectile_hit(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        p: &Projectile,
        id: u32,
        at: Vec3,
    ) -> bool {
        let Some(host) = self.server.lan.as_ref() else {
            return false;
        };
        let conn = host
            .hub
            .guests
            .iter()
            .find(|g| g.entity_id as u32 == id)
            .map(|g| g.conn);
        if let Some(conn) = conn {
            self.guest_hit_by(lp, conn, |g, lp| {
                let hit = Hit::Entity {
                    who: Who::Player,
                    at,
                };
                let _ = g.projectile_hit(lp, key, p, hit);
            });
        }
        conn.is_some()
    }
}

impl ServerGame<'_> {
    /// Hurt a guest: `f` runs as them, and the knockback it gave reaches
    /// their client. A hurt marks the velocity (Entity.markHurt), which goes
    /// out once the guest's server copy has travelled (`guest_server_tick`);
    /// a push with no hurt goes out at once.
    pub(in crate::game::server_side) fn guest_hit_by<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> Option<R> {
        let (result, pushed) = self.as_player(lp, conn, |g, lp| {
            let before = lp.common.pl.player.as_ref().map(|p| p.velocity);
            let result = f(g, lp);
            let pushed = lp
                .common
                .pl
                .player
                .as_ref()
                .filter(|p| !p.health.sync_velocity_pending() && Some(p.velocity) != before)
                .map(|p| p.velocity);
            (result, pushed)
        })?;
        self.send_guest_motion(conn, pushed);
        Some(result)
    }

    /// A player's melee hit on a guest (Player.causeExtraKnockback on a
    /// ServerPlayer): a hurt that marked the velocity sends it at once, and
    /// the server's copy goes back to the velocity it had before the hit.
    pub fn guest_struck_by<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> Option<R> {
        let (result, sent) = self.as_player(lp, conn, |g, lp| {
            let before = lp.common.pl.player.as_ref().map(|p| p.velocity);
            let result = f(g, lp);
            let sent = lp
                .common
                .pl
                .player
                .as_mut()
                .zip(before)
                .and_then(|(p, before)| {
                    p.health
                        .take_sync_velocity()
                        .then(|| std::mem::replace(&mut p.velocity, before))
                });
            (result, sent)
        })?;
        self.send_guest_motion(conn, sent);
        Some(result)
    }

    /// ClientboundSetEntityMotionPacket to a guest about themselves.
    pub(in crate::game::server_side) fn send_guest_motion(
        &self,
        conn: u32,
        velocity: Option<Vec3>,
    ) {
        if let (Some(v), Some(g)) = (
            velocity,
            self.server
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn)),
        ) {
            g.send(&C::SetEntityMotion(play::SetEntityMotion {
                id: g.entity_id,
                velocity: [v.x, v.y, v.z],
            }));
        }
    }
}

impl ServerGame<'_> {
    /// Every guest in the world (`ServerLevel.getPlayers` past the host).
    pub fn lan_present(&self, lp: &crate::game::server_side::ServerTurn) -> Vec<Present> {
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let guests = self.server.lan.iter().flat_map(|h| {
            h.hub
                .guests
                .simulation_iter()
                .filter(|g| h.hub.here(lp.lv.hub_level(), g))
                .filter_map(|g| GuestRead::of(g, &players))
        });
        guests
            .filter(|g| g.loaded)
            .map(|g| {
                let [x, y, z] = g.position();
                Present {
                    uuid: sunrise_sim::lan::playerdata::uuid_ints(g.uuid),
                    position: g.position(),
                    eye: [x, y + g.eye_height(), z],
                    height: g.dimensions().height,
                    creative: g.creative(),
                    spectator: g.spectator(),
                    alive: !g.body.death.dead,
                    omen: omen_of(g.progress.effects),
                }
            })
            .collect()
    }
    /// The UUID of the player acting: the guest `as_player` runs, else the host.
    pub fn acting_uuid(&self, _lp: &crate::game::server_side::ServerTurn) -> [i32; 4] {
        self.server
            .players
            .actor_uuid()
            .map(sunrise_sim::lan::playerdata::uuid_ints)
            .or(self.common.level.player_uuid)
            .unwrap_or_default()
    }
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

#[cfg(test)]
pub(in crate::game) fn set_pending_guest_view_rotation(
    lp: &mut crate::game::server_side::ServerTurn,
) {
    lp.pl.out.rotation_forced = true;
}

#[cfg(test)]
thread_local! {
    pub(in crate::game) static FORCE_GUEST_VIEW_LOAN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(in crate::game) static GUEST_VIEW_LOANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_gameplay::lan::mob_players::{choose, choose_in, guest_view, player_for};
    use sunrise_gameplay::lan::player_grid::PlayerGrid;
    use sunrise_sim::mobs::{Mob, PlayerView};
    use sunrise_sim::store::base::EntityBase;

    /// [`choose`] over the scan, checked against the grid the mob turn reads.
    fn choose_both(
        at: Vec3,
        targeting: bool,
        aimed: bool,
        host: Option<&PlayerView>,
        guests: &GuestViews,
        bound: Option<u32>,
    ) -> Option<u32> {
        let mut grid = PlayerGrid::default();
        grid.refresh(host, guests);
        let seen = choose_in(at, targeting, aimed, &grid, bound);
        assert_eq!(seen, choose(at, targeting, aimed, host, guests, bound));
        seen
    }

    /// [`player_for`] over the scan, checked against the grid the mob turn reads.
    fn player_both(
        m: &Mob,
        base: &EntityBase,
        host: Option<&PlayerView>,
        guests: &GuestViews,
        bound: Option<u32>,
    ) -> Option<u32> {
        let mut grid = PlayerGrid::default();
        grid.refresh(host, guests);
        let seen = player_for_in(m, base, &grid, bound);
        assert_eq!(seen, player_for(m, base, host, guests, bound));
        seen
    }

    #[test]
    fn a_guests_view_keeps_who_hurt_them_and_who_they_hurt() {
        let mut v = view(0.0, false);
        v.hurt_by = Some((Who::Mob(7), 90));
        v.last_hurt = Some((8, 95));
        let seen = guest_view(v, 5, [1.0, 0.0, 0.0]);
        assert_eq!(seen.hurt_by, Some((Who::Mob(7), 90)));
        assert_eq!(seen.last_hurt, Some((8, 95)));
        assert!(seen.remote);
        assert_eq!(seen.velocity, Vec3::new(1.0, 0.0, 0.0));
    }

    fn view(x: f64, creative: bool) -> PlayerView {
        PlayerView {
            position: Vec3::new(x, 64.0, 0.0),
            bounds: Aabb::new(Vec3::new(x, 64.0, 0.0), Vec3::new(x, 65.8, 0.0)),
            eye: [x, 65.62, 0.0],
            alive: true,
            invulnerable: false,
            creative,
            sneaking: false,
            swimming: false,
            look: [0.0; 3],
            main_hand: None,
            off_hand: None,
            head: None,
            chest: None,
            legs: None,
            feet: None,
            armor_cover: 0.0,
            invisible: false,
            spectator: false,
            gold_armor: false,
            hurt_by: None,
            last_hurt: None,
            velocity: Vec3::ZERO,
            yaw: 0.0,
            sprinting: false,
            riding: false,
            hero: false,
            effects: Vec::new(),
            uuid: [0; 4],
            remote: false,
            sleeping: false,
            sleep_timer: 0,
            passenger: false,
            riding_vehicle: None,
            vehicle: None,
        }
    }

    const MOB: Vec3 = Vec3::new(0.0, 64.0, 0.0);

    #[test]
    fn the_nearest_survival_player_is_seen() {
        let host = view(10.0, false);
        let guests = vec![(7, view(3.0, false)), (8, view(-5.0, false))];
        assert_eq!(
            choose_both(MOB, false, false, Some(&host), &guests, None),
            Some(7)
        );
        // A creative guest is passed over for the host further away.
        let guests = vec![(7, view(3.0, true))];
        assert_eq!(
            choose_both(MOB, false, false, Some(&host), &guests, None),
            None
        );
        // Nobody targetable: the nearest one is still seen.
        let host = view(10.0, true);
        assert_eq!(
            choose_both(MOB, false, false, Some(&host), &guests, None),
            Some(7)
        );
        assert_eq!(
            choose_both(MOB, false, false, None, &Vec::new(), None),
            None
        );
    }

    #[test]
    fn a_targeted_guest_stays_the_target() {
        let host = view(1.0, false);
        let guests = vec![(7, view(12.0, false))];
        assert_eq!(
            choose_both(MOB, true, true, Some(&host), &guests, Some(7)),
            Some(7)
        );
        // Gone creative while only recently hurt by them: the mob looks again.
        let guests = vec![(7, view(12.0, true))];
        assert_eq!(
            choose_both(MOB, true, false, Some(&host), &guests, Some(7)),
            None
        );
        // Without a target the nearest player wins.
        let guests = vec![(7, view(12.0, false))];
        assert_eq!(
            choose_both(MOB, false, false, Some(&host), &guests, Some(7)),
            None
        );
    }

    /// A mob's target is one player: one that stops being a valid target is
    /// dropped by the mob's goals, never handed to a farther player.
    #[test]
    fn a_target_that_stops_being_valid_is_not_passed_to_another_player() {
        let guests = vec![(7, view(18.0, false))];
        for (alive, creative, spectator) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let mut host = view(2.0, creative);
            host.alive = alive;
            host.spectator = spectator;
            // The host it targets: kept, not swapped for the guest.
            assert_eq!(
                choose_both(MOB, true, true, Some(&host), &guests, None),
                None
            );
            // A targeted guest in the same state: kept too.
            let mut guest = host.clone();
            guest.position = Vec3::new(18.0, 64.0, 0.0);
            let near = view(2.0, false);
            assert_eq!(
                choose_both(MOB, true, true, Some(&near), &vec![(7, guest)], Some(7)),
                Some(7)
            );
        }
        // A targeted guest who left: the mob looks again.
        assert_eq!(
            choose_both(MOB, true, true, Some(&view(2.0, false)), &guests, Some(9)),
            None
        );
    }

    /// #3806 cases 1 to 3: a mob's player target, host or guest, is kept tick
    /// after tick while it stays valid, however near the other players are,
    /// and the guests' order or a guest joining changes nothing. Each tick
    /// feeds the binding back in, as the mob loop does.
    #[test]
    fn a_valid_player_target_is_kept_across_ticks_and_guest_changes() {
        let ticks = |host: &PlayerView, rounds: &[GuestViews], start: Option<u32>| {
            let mut bound = start;
            for guests in rounds {
                bound = choose_both(MOB, true, true, Some(host), guests, bound);
                let order: Vec<u32> = guests.iter().map(|g| g.0).collect();
                assert_eq!(bound, start, "with guests {order:?}");
            }
        };
        let rounds = |a: f64, b: f64| {
            vec![
                vec![(7, view(a, false)), (8, view(b, false))],
                // The same guests in the other order.
                vec![(8, view(b, false)), (7, view(a, false))],
                // A third guest joins, nearer than anyone.
                vec![
                    (7, view(a, false)),
                    (9, view(0.5, false)),
                    (8, view(b, false)),
                ],
            ]
        };
        // 1. The host it targets, farther than both guests.
        ticks(&view(20.0, false), &rounds(2.0, 3.0), None);
        // 2. A guest it targets, farther than the host and the other guest.
        ticks(&view(2.0, false), &rounds(20.0, 3.0), Some(7));
    }

    #[test]
    fn a_leashed_mob_sees_its_holder_even_when_another_player_is_closer() {
        let Some((mut cow, base)) = mob_of("minecraft:cow") else {
            return;
        };
        let mut holder = view(10.0, true);
        holder.uuid = [1, 2, 3, 4];
        let mut nearby = view(1.0, false);
        nearby.uuid = [5, 6, 7, 8];
        cow.extra.leash = Some(sunrise_sim::mobs::leash::Holder::Player);
        cow.extra.leash_player = Some(holder.uuid);
        let guests = vec![(7, holder.clone()), (8, nearby.clone())];
        assert_eq!(player_both(&cow, &base, None, &guests, None), Some(7));
        assert_eq!(
            player_both(&cow, &base, Some(&holder), &vec![(8, nearby)], None),
            None
        );
    }

    /// The mob of the prepared resources' type `kind` (None without them).
    fn mob_of(kind: &str) -> Option<(Mob, EntityBase)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        let types = sunrise_sim::mobs::MobTypes::load(&root).ok()?;
        let t = std::sync::Arc::new(types.types.get(kind)?.clone());
        let mob = Mob::new(t, 0.0);
        let base = EntityBase::new(
            mod_api::EntityId::new(22).unwrap(),
            mob.kind.type_key,
            [0; 4],
            MOB,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        Some((mob, base))
    }

    /// #6781: a golem a guest hit stays angry for 400+ ticks but remembers
    /// its last attacker for 100. After that it must still see the guest it
    /// is angry at, not the bystander standing nearer.
    #[test]
    fn an_angry_golem_keeps_the_player_who_hit_it() {
        let Some((mut golem, mut base)) = mob_of("minecraft:iron_golem") else {
            return;
        };
        base.tick_count = 500;
        golem.ai.last_hurt_by = Some(Who::Player);
        golem.ai.last_hurt_by_time = 100;
        golem.ai.target = None;
        golem.extra.anger = 300;
        golem.extra.angry_at = Some(Who::Player);
        // The attacker (conn 7) ran off; a bystander (conn 8) is nearer.
        let guests = vec![(7, view(30.0, false)), (8, view(3.0, false))];
        assert_eq!(player_both(&golem, &base, None, &guests, Some(7)), Some(7));
        // Calm again (`stopBeingAngry`): the nearest player is seen.
        golem.extra.anger = 0;
        golem.extra.angry_at = None;
        assert_eq!(player_both(&golem, &base, None, &guests, Some(7)), Some(8));
    }
}
