//! The player resolver: exact record lookups and the targets and views every player read and write goes through.
use crate::game::server_side::players::{
    Home, Member, ServerPlayers, ServerPlayersRef, turn_all, turn_all_view, turn_body_parts,
    turn_body_view, turn_both, turn_mode_parts, turn_mode_view, turn_parts, turn_progress_parts,
    turn_progress_view, turn_view,
};
use crate::game::server_side::respawn_scope::ActorLock;
use crate::game::server_side::{ServerPlayer, ServerTurn};
use crate::game::state_seam::PlayerId;
use mod_api::EntityTags;
use sunrise_core::{geometry::Vec3, nbt::JavaString};
use sunrise_gameplay_common::game::transactions::{BodyGuard, LevelKey};
use sunrise_gameplay_common::game::{CommonPlayer, Dim};
use sunrise_items::items::ItemStack;
use sunrise_mod_runtime::attachments::ResidentAttachments;
use sunrise_sim::lan::playerdata::ints_uuid;
use sunrise_sim::lan::track::ConnIncarnation;
use sunrise_sim::lan::{
    BodyCell, BodyParts, BodyPartsRef, GuestRead, ModeParts, ModePartsRef, PlayerBodies as _,
    PlayerKey, PlayerParts, PlayerPartsRef, PlayerProgress as _, PlayerRecords as _, ProgressParts,
    ProgressPartsRef,
};
use sunrise_sim::store::{
    base::u128_to_uuid,
    tags::{TagAuthority, TagSet},
};
use sunrise_world::loot::access::{EntityFlagFacts, LootEntityFacts, LootEntityReads};
use sunrise_world::rows::EntityTypeRow;

/// Where a record's boxes and body are now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum PlayerHome {
    Actor,
    Parked,
    /// Beneath `depth` open actions: 1 is directly under the actor.
    Suspended {
        depth: u32,
    },
    Console {
        leased: bool,
    },
    Departing,
}

/// The body incarnation a record has, and the level that body is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct LiveBody {
    pub guard: BodyGuard,
    pub level: LevelKey,
}

/// Where a record's player is, captured at resolution.
#[derive(Clone, Copy, Debug)]
pub(in crate::game) struct CapturedLocation {
    pub level: LevelKey,
    pub eye: [f64; 3],
}

/// Why a resolved record has no location.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum NoLocation {
    Departing,
    Bodyless,
}

/// One record resolved exactly: its key, its body if it has one, its connection and where it is.
#[derive(Clone, Copy, Debug)]
pub(in crate::game) struct PlayerTarget {
    pub key: PlayerKey,
    pub live: Option<LiveBody>,
    pub conn: Option<ConnIncarnation>,
    pub home: PlayerHome,
    pub location: Result<CapturedLocation, NoLocation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum PlayerRefusal {
    Stale,
    Gone,
    Client,
    /// A resting guest's food write reached the view directly: it runs through the action boundary.
    Resting,
}

/// How a class (c) food write reaches a record (P-spec §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum FoodWrite {
    /// The record's boxes are in the turn: written in place.
    Direct,
    /// A resting record: the write runs as an action on its record.
    RecordAction,
    /// A suspended record: written through its body; `food_heard` publishes at that player's own S3.
    SuspendedBody,
}

/// How the K-TAG authority answered `addTag` on a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum TagAdd {
    Added,
    Present,
    Full,
    Gone,
}

/// A read view over one resolved record, the acting one through the turn boxes.
pub(in crate::game) struct PlayerView<'a> {
    pub target: PlayerTarget,
    pub records: ServerPlayersRef<'a>,
    common: &'a CommonPlayer,
    server: &'a ServerPlayer,
    attachments: &'a ResidentAttachments,
}

impl<'a> PlayerView<'a> {
    pub(in crate::game) fn key(&self) -> PlayerKey {
        self.target.key
    }

    /// The record's common box, wherever it is: the turn's, its slot's, or a suspended one's.
    pub(in crate::game) fn common(&self) -> &'a CommonPlayer {
        self.common
    }

    /// The record's server box, wherever it is.
    pub(in crate::game) fn server(&self) -> &'a ServerPlayer {
        self.server
    }

    pub(in crate::game) fn items(&self) -> PlayerPartsRef<'a> {
        turn_view(self.common, self.server)
    }

    pub(in crate::game) fn body(&self) -> BodyPartsRef<'a> {
        turn_body_view(self.common, self.server)
    }

    pub(in crate::game) fn progress(&self) -> ProgressPartsRef<'a> {
        turn_progress_view(self.common, self.server, self.attachments)
    }

    pub(in crate::game) fn mode(&self) -> ModePartsRef<'a> {
        turn_mode_view(self.common, self.server)
    }

    pub(in crate::game) fn all(
        &self,
    ) -> (
        PlayerPartsRef<'a>,
        BodyPartsRef<'a>,
        ProgressPartsRef<'a>,
        ModePartsRef<'a>,
    ) {
        turn_all_view(self.common, self.server, self.attachments)
    }

    /// The stack in `slot`, as the equipment sync reads it.
    pub(in crate::game) fn equipment(&self, slot: mod_api::EquipmentSlot) -> Option<&'a ItemStack> {
        crate::game::native_mobs::guest_equipment_slot(self.items(), slot)
    }

    /// The record's tags, effective: the held set until its body settles, else the body's.
    pub(in crate::game) fn tags(&self) -> EntityTags<'a> {
        self.body().body.tags()
    }

    /// The PR-1 entity facts of this record's player; `lazy` answers the reads beyond them.
    pub(in crate::game) fn loot_entity_facts(
        &self,
        row: EntityTypeRow,
        console_uuid: Option<[i32; 4]>,
        lazy: &'a dyn LootEntityReads,
    ) -> Option<LootEntityFacts<'a>> {
        let uuid = match self.records.identity(self.target.key) {
            Some(identity) => u128_to_uuid(identity.uuid),
            None if self.target.key == PlayerKey::CONSOLE => console_uuid?,
            None => return None,
        };
        let body = self.body();
        let [x, y, z] = body.body.position();
        let motion = body.body.motion();
        Some(LootEntityFacts {
            row,
            uuid,
            pos: Vec3::new(x, y, z),
            flags: EntityFlagFacts {
                on_fire: motion.is_some_and(|motion| motion.fire_ticks > 0),
                crouching: body.presence.sneaking,
                sprinting: body.body.sprinting(),
                swimming: motion.is_some_and(|motion| motion.swimming),
                baby: false,
            },
            lazy,
        })
    }
}

/// A write view over one resolved record; `food` is how a class (c) food write reaches it.
pub(in crate::game) struct PlayerViewMut<'a> {
    pub target: PlayerTarget,
    pub records: ServerPlayers<'a>,
    pub food: Option<FoodWrite>,
    console_turn: Option<(&'a mut CommonPlayer, &'a mut ServerPlayer)>,
}

impl PlayerViewMut<'_> {
    pub(in crate::game) fn key(&self) -> PlayerKey {
        self.target.key
    }

    pub(in crate::game) fn items(&self) -> Option<PlayerPartsRef<'_>> {
        match &self.console_turn {
            Some((common, server)) => Some(turn_view(common, server)),
            None => self.records.view(self.target.key),
        }
    }

    pub(in crate::game) fn body(&self) -> Option<BodyPartsRef<'_>> {
        match &self.console_turn {
            Some((common, server)) => Some(turn_body_view(common, server)),
            None => self.records.body_view(self.target.key),
        }
    }

    pub(in crate::game) fn progress(&self) -> Option<ProgressPartsRef<'_>> {
        match &self.console_turn {
            Some((common, server)) => Some(turn_progress_view(
                common,
                server,
                self.records.attachments(self.target.key)?,
            )),
            None => self.records.progress_view(self.target.key),
        }
    }

    pub(in crate::game) fn mode(&self) -> Option<ModePartsRef<'_>> {
        match &self.console_turn {
            Some((common, server)) => Some(turn_mode_view(common, server)),
            None => self.records.mode_view(self.target.key),
        }
    }

    pub(in crate::game) fn items_mut(&mut self) -> Option<PlayerParts<'_>> {
        match &mut self.console_turn {
            Some((common, server)) => Some(turn_parts(common, server)),
            None => self.records.parts(self.target.key),
        }
    }

    pub(in crate::game) fn body_mut(&mut self) -> Option<BodyParts<'_>> {
        match &mut self.console_turn {
            Some((common, server)) => Some(turn_body_parts(common, server)),
            None => self.records.body_parts(self.target.key),
        }
    }

    pub(in crate::game) fn progress_mut(&mut self) -> Option<ProgressParts<'_>> {
        match &mut self.console_turn {
            Some((common, server)) => Some(turn_progress_parts(
                common,
                server,
                self.records.attachments_mut(self.target.key)?,
            )),
            None => self.records.progress_parts(self.target.key),
        }
    }

    pub(in crate::game) fn mode_mut(&mut self) -> Option<ModeParts<'_>> {
        match &mut self.console_turn {
            Some((common, server)) => Some(turn_mode_parts(common, server)),
            None => self.records.mode_parts(self.target.key),
        }
    }

    /// Items and body at once (disjoint borrows).
    pub(in crate::game) fn both_mut(&mut self) -> Option<(PlayerParts<'_>, BodyParts<'_>)> {
        match &mut self.console_turn {
            Some((common, server)) => Some(turn_both(common, server)),
            None => self.records.both(self.target.key),
        }
    }

    pub(in crate::game) fn all_mut(
        &mut self,
    ) -> Option<(
        PlayerParts<'_>,
        BodyParts<'_>,
        ProgressParts<'_>,
        ModeParts<'_>,
    )> {
        match &mut self.console_turn {
            Some((common, server)) => Some(turn_all(
                common,
                server,
                self.records.attachments_mut(self.target.key)?,
            )),
            None => self.records.all(self.target.key),
        }
    }
}

impl PlayerViewMut<'_> {
    /// The record's tags, effective: the held set until its body settles, else the body's.
    pub(in crate::game) fn tags(&self) -> Option<EntityTags<'_>> {
        self.body().map(|body| body.body.tags())
    }

    /// `Entity.addTag` through the K-TAG authority on the record's body state.
    pub(in crate::game) fn add_tag(&mut self, tag: &str) -> TagAdd {
        let Some(mut parts) = self.body_mut() else {
            return TagAdd::Gone;
        };
        let units = JavaString::from(tag);
        let mut tags = parts.body.tags_mut();
        if tags.set().contains(&units) {
            TagAdd::Present
        } else if tags.set().len() >= TagAuthority::MAX {
            TagAdd::Full
        } else {
            tags.add(units);
            TagAdd::Added
        }
    }

    /// `Entity.removeTag` through the K-TAG authority; false when absent or the record is gone.
    pub(in crate::game) fn remove_tag(&mut self, tag: &str) -> bool {
        let Some(mut parts) = self.body_mut() else {
            return false;
        };
        parts.body.tags_mut().remove(&JavaString::from(tag))
    }

    /// Respawn and conversion: `addTag` per source tag in traversal order, so the cap truncates; how many were added.
    pub(in crate::game) fn copy_tags_by_add(&mut self, from: &TagSet) -> usize {
        let Some(mut parts) = self.body_mut() else {
            return 0;
        };
        let mut tags = parts.body.tags_mut();
        from.iter().filter(|tag| tags.add((*tag).clone())).count()
    }

    /// A class (c) food write on a record whose boxes are here (acting, suspended or the console); a resting guest is refused, for `write_player_food` runs it as that guest's action.
    pub(in crate::game) fn write_food(
        &mut self,
        write: impl FnOnce(&mut BodyCell<'_>),
    ) -> Result<(), PlayerRefusal> {
        match self.food.ok_or(PlayerRefusal::Gone)? {
            FoodWrite::RecordAction if self.target.key != PlayerKey::CONSOLE => {
                return Err(PlayerRefusal::Resting);
            }
            _ => {}
        }
        let mut parts = self.body_mut().ok_or(PlayerRefusal::Gone)?;
        write(&mut parts.body);
        Ok(())
    }
}

impl crate::game::ServerGame<'_> {
    /// The acting record and body (`players.actor()`, else the console's); none when no body is settled, as on a headless host outside a guest turn.
    pub(in crate::game) fn acting_record(&self, lp: &ServerTurn) -> Option<(PlayerKey, BodyGuard)> {
        let key = self.server.players.actor().unwrap_or(PlayerKey::CONSOLE);
        let body = PlayerId::acting(lp, self)
            .map(PlayerId::journal_guard)
            .or_else(|| self.console_guard())?;
        Some((key, body))
    }

    fn console_guard(&self) -> Option<BodyGuard> {
        let body = self
            .server
            .players
            .current_player_body(PlayerKey::CONSOLE)?;
        Some(BodyGuard::Console(body))
    }

    /// The body `key`'s record has now; none once the record or its row is gone.
    pub(in crate::game) fn record_body(&self, key: PlayerKey) -> Option<BodyGuard> {
        if key == PlayerKey::CONSOLE {
            return self.console_guard();
        }
        let conn = self.server.players.identity(key)?.conn;
        let guest = self.server.lan.as_ref()?.hub.guest(conn)?;
        Some(PlayerId::guest(guest).journal_guard())
    }

    /// The record and current body behind a listed conn.
    pub(in crate::game) fn record_of_conn(&self, conn: u32) -> Option<(PlayerKey, BodyGuard)> {
        let guest = self.server.lan.as_ref()?.hub.guest(conn)?;
        Some((guest.player, PlayerId::guest(guest).journal_guard()))
    }

    /// The record behind a UUID, in the one pinned order of [`Self::select_player_by_uuid`].
    pub(in crate::game) fn record_of_uuid(&self, lp: &ServerTurn, uuid: u128) -> Option<PlayerKey> {
        self.select_player_by_uuid(lp, uuid)
    }

    /// The record behind a UUID in the one pinned order: the actor, placed rows here, other placed rows, unplaced rows, then the console.
    pub(in crate::game) fn select_player_by_uuid(
        &self,
        lp: &ServerTurn,
        uuid: u128,
    ) -> Option<PlayerKey> {
        let players = &self.server.players;
        let console = self.common.level.player_uuid.map(ints_uuid) == Some(uuid);
        match players.actor() {
            Some(actor) if players.actor_uuid() == Some(uuid) => return Some(actor),
            None if console && players.home(PlayerKey::CONSOLE) == Home::Turn => {
                return Some(PlayerKey::CONSOLE);
            }
            _ => {}
        }
        if let Some(host) = self.server.lan.as_ref() {
            let here = lp.common.lv.dim().id();
            let rows = || {
                host.hub.guests.iter().filter(|g| {
                    players
                        .identity(g.player)
                        .is_some_and(|identity| identity.uuid == uuid)
                })
            };
            let row = rows()
                .find(|g| g.placed && g.dimension == here)
                .or_else(|| rows().find(|g| g.placed))
                .or_else(|| rows().find(|g| !g.placed));
            if let Some(row) = row {
                return Some(row.player);
            }
        }
        console.then_some(PlayerKey::CONSOLE)
    }

    /// The record `uuid` names, resolved; only genuine UUID-only APIs call this.
    pub(in crate::game) fn resolve_uuid(
        &self,
        lp: &ServerTurn,
        uuid: u128,
    ) -> Result<PlayerTarget, PlayerRefusal> {
        let key = self
            .select_player_by_uuid(lp, uuid)
            .ok_or(PlayerRefusal::Gone)?;
        self.resolve_player(lp, key)
    }

    /// The locked record while its body is still the one captured.
    pub(in crate::game) fn resolve_lock_target(
        &self,
        lp: &ServerTurn,
        lock: ActorLock,
    ) -> Result<PlayerTarget, PlayerRefusal> {
        let target = self.resolve_player(lp, lock.key)?;
        match target.live {
            Some(body) if body.guard == lock.body => Ok(target),
            _ => Err(PlayerRefusal::Stale),
        }
    }

    /// `key`'s record in every home, acting and suspended included.
    pub(in crate::game) fn resolve_player(
        &self,
        lp: &ServerTurn,
        key: PlayerKey,
    ) -> Result<PlayerTarget, PlayerRefusal> {
        if self.common.options.execution_role.is_client() {
            return Err(PlayerRefusal::Client);
        }
        let home = self.player_home(lp, key).ok_or(PlayerRefusal::Gone)?;
        let players = &self.server.players;
        let row = (key != PlayerKey::CONSOLE)
            .then(|| {
                let conn = players.identity(key)?.conn;
                self.server.lan.as_ref()?.hub.guest(conn)
            })
            .flatten()
            .filter(|row| row.player == key);
        let conn = row.map(|row| row.incarnation());
        let in_turn = players.home(key) == Home::Turn;
        let member = match key {
            PlayerKey::CONSOLE => Member::Console,
            key => Member::Player(key),
        };
        let resting_console = (key == PlayerKey::CONSOLE && !in_turn)
            .then(|| {
                players
                    .console()
                    .and_then(|record| record.common.player.as_deref())
            })
            .flatten();
        let present = if in_turn {
            lp.common.pl.player.is_some()
        } else if key == PlayerKey::CONSOLE {
            resting_console.is_some()
        } else {
            row.and_then(|row| GuestRead::of(row, players))
                .is_some_and(|read| read.body_present())
        };
        let dim = if in_turn {
            Some(lp.common.lv.dim())
        } else if let Some(suspension) = players.suspension(member) {
            Some(suspension.level)
        } else {
            row.and_then(|row| Dim::try_from_id(&row.dimension))
        };
        let level = dim.and_then(|dim| {
            let instance = self.server.levels.0.level_instance(&lp.common.lv, dim)?;
            Some(LevelKey { dim, instance })
        });
        let guard = if in_turn {
            self.acting_record(lp)
                .filter(|&(acting, _)| acting == key)
                .map(|(_, guard)| guard)
        } else {
            self.record_body(key)
        };
        let live = match (present, level, guard) {
            (true, Some(level), Some(guard)) => Some(LiveBody { guard, level }),
            _ => None,
        };
        let eye = if in_turn {
            self.common.eye_position(&lp.common)
        } else if let Some(body) = resting_console {
            Some([
                body.position.x,
                body.position.y + f64::from(body.dimensions.eye_height),
                body.position.z,
            ])
        } else {
            row.and_then(|row| GuestRead::of(row, players))
                .map(|read| read.eye())
        };
        let location = match (home, live, eye) {
            (PlayerHome::Departing, ..) => Err(NoLocation::Departing),
            (_, Some(body), Some(eye)) => Ok(CapturedLocation {
                level: body.level,
                eye,
            }),
            _ => Err(NoLocation::Bodyless),
        };
        Ok(PlayerTarget {
            key,
            live,
            conn,
            home,
            location,
        })
    }

    fn player_home(&self, lp: &ServerTurn, key: PlayerKey) -> Option<PlayerHome> {
        let players = &self.server.players;
        players.header(key)?;
        let member = match key {
            PlayerKey::CONSOLE => Member::Console,
            key => Member::Player(key),
        };
        if let Some(at) = players.suspensions().position(|s| s.member == member) {
            return Some(PlayerHome::Suspended {
                depth: at as u32 + 1,
            });
        }
        if key == PlayerKey::CONSOLE {
            let leased = players.actor().is_none()
                && self.server.console_lease_depth > 0
                && lp.common.pl.player.is_some();
            return Some(PlayerHome::Console { leased });
        }
        Some(if players.actor() == Some(key) {
            PlayerHome::Actor
        } else if players.is_departing(key) {
            PlayerHome::Departing
        } else {
            PlayerHome::Parked
        })
    }

    /// A read view over `key`'s record wherever it lives: the turn's boxes, its slot, or under an open action.
    pub(in crate::game) fn view_player<'a>(
        &'a self,
        lp: &'a ServerTurn,
        key: PlayerKey,
    ) -> Result<PlayerView<'a>, PlayerRefusal> {
        let target = self.resolve_player(lp, key)?;
        let players = &self.server.players;
        let (common, server) = if players.home(key) == Home::Turn {
            (&*lp.common.pl, &*lp.pl)
        } else {
            let record = players.get(key).ok_or(PlayerRefusal::Gone)?;
            (&*record.common, &*record.server)
        };
        let attachments = &players.header(key).ok_or(PlayerRefusal::Gone)?.attachments;
        Ok(PlayerView {
            target,
            records: ServerPlayersRef::new(players, &lp.common.pl, &lp.pl),
            common,
            server,
            attachments,
        })
    }

    /// A write view over `key`'s record wherever it lives; a departing record takes no food write.
    pub(in crate::game) fn view_player_mut<'a>(
        &'a mut self,
        lp: &'a mut ServerTurn,
        key: PlayerKey,
    ) -> Result<PlayerViewMut<'a>, PlayerRefusal> {
        let target = self.resolve_player(lp, key)?;
        let in_turn = self.server.players.home(key) == Home::Turn;
        let food = match target.home {
            PlayerHome::Departing => None,
            PlayerHome::Suspended { .. } => Some(FoodWrite::SuspendedBody),
            _ if in_turn => Some(FoodWrite::Direct),
            _ => Some(FoodWrite::RecordAction),
        };
        let (records, console_turn) = if in_turn && key == PlayerKey::CONSOLE {
            (
                ServerPlayers::at_rest(&mut self.server.players),
                Some((&mut *lp.common.pl, &mut *lp.pl)),
            )
        } else {
            let records =
                ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
            (records, None)
        };
        Ok(PlayerViewMut {
            target,
            records,
            food,
            console_turn,
        })
    }

    /// A class (c) food write (P-spec §6.3): immediate on the acting record, as that guest's action when it rests (its S3 runs at exit), direct on a suspended one; a staged value is the one written.
    pub(in crate::game) fn write_player_food(
        &mut self,
        lp: &mut ServerTurn,
        key: PlayerKey,
        write: impl FnOnce(&mut BodyCell<'_>),
    ) -> Result<(), PlayerRefusal> {
        let mut view = self.view_player_mut(lp, key)?;
        if view.food != Some(FoodWrite::RecordAction) || key == PlayerKey::CONSOLE {
            return view.write_food(write);
        }
        let _ = view;
        let conn = self
            .server
            .players
            .identity(key)
            .ok_or(PlayerRefusal::Gone)?
            .conn;
        let admitted = self
            .admit_guest(lp, conn)
            .filter(|admitted| admitted.entry.key == key)
            .ok_or(PlayerRefusal::Gone)?;
        let back = lp.common.lv.dim();
        match self.with_admitted_swap(lp, admitted, back, |game, lp| {
            game.view_player_mut(lp, key)?.write_food(write)
        }) {
            Ok((written, None)) => written,
            Ok((_, Some(payload))) => std::panic::resume_unwind(payload),
            Err(_) => Err(PlayerRefusal::Gone),
        }
    }
}
