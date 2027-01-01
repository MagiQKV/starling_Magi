//! Per-step entity state, turn and departure transcript to `SUNRISE_STATE_TRANSCRIPT`.
use crate::game::ServerGame;
use crate::game::server_side::lan_crafting::NO_RECORD;
use crate::game::server_side::players::ServerPlayersRef;
use std::{
    cell::{Cell, RefCell},
    fmt::Write as _,
    fs::File,
    io::{BufWriter, Write as _},
};
use sunrise_core::{
    geometry::Vec3,
    nbt::Tag,
    random::{EntityRandom, LegacyRandom, LevelRandom},
    version::VANILLA_VERSION,
};
use sunrise_gameplay_common::game::{
    Dim, commands_common::Target, entity::Entity as _, frames_common, native_hooks::mob_kind,
};
use sunrise_sim::{
    lan::{
        PlayerBodies as _,
        playerdata::{ints_uuid, uuid_ints},
    },
    mobs::leash,
    store::{
        base::{BaseFlags, EntityBase as StoreBase},
        classes_generated::kind_spec,
        column::SlotColumn,
        occupant::ServerOccupant,
    },
};

const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

struct TurnRecord {
    id: u32,
    ty: String,
    vehicle: Option<u32>,
}

struct DepartureRecord {
    id: u32,
    ty: String,
    reason: Option<&'static str>,
}

struct Buffer {
    target_dim: Dim,
    turns: Vec<TurnRecord>,
    departures: Vec<DepartureRecord>,
}

impl Buffer {
    const fn new() -> Self {
        Self {
            target_dim: Dim::Overworld,
            turns: Vec::new(),
            departures: Vec::new(),
        }
    }
}

thread_local! {
    static RECORDING: Cell<bool> = const { Cell::new(false) };
    static REASON_OVERRIDE: Cell<Option<&'static str>> = const { Cell::new(None) };
    static BUFFER: RefCell<Buffer> = const { RefCell::new(Buffer::new()) };
}

#[inline(always)]
pub(in crate::game) fn is_recording() -> bool {
    RECORDING.with(Cell::get)
}

pub(in crate::game) fn record_turn(dim: Dim, id: u32, ty: impl AsRef<str>, vehicle: Option<u32>) {
    BUFFER.with(|cell| {
        let mut buf = cell.borrow_mut();
        if buf.target_dim != dim {
            return;
        }
        buf.turns.push(TurnRecord {
            id,
            ty: namespaced(ty.as_ref()),
            vehicle,
        });
    });
}

pub(in crate::game) fn record_departure(
    dim: Dim,
    id: u32,
    ty: impl AsRef<str>,
    reason: Option<&'static str>,
) {
    let reason = REASON_OVERRIDE.with(|cell| cell.get()).or(reason);
    BUFFER.with(|cell| {
        let mut buf = cell.borrow_mut();
        if buf.target_dim != dim {
            return;
        }
        buf.departures.push(DepartureRecord {
            id,
            ty: namespaced(ty.as_ref()),
            reason,
        });
    });
}

pub(in crate::game) struct ReasonOverride {
    previous: Option<&'static str>,
}

impl Drop for ReasonOverride {
    fn drop(&mut self) {
        REASON_OVERRIDE.with(|cell| cell.set(self.previous));
    }
}

pub(in crate::game) fn override_departure_reason(reason: &'static str) -> ReasonOverride {
    let previous = REASON_OVERRIDE.with(|cell| cell.replace(Some(reason)));
    ReasonOverride { previous }
}

pub(in crate::game) fn record_vehicle_tree_departures(
    _game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    ids: &[u32],
    reason: Option<&'static str>,
) {
    if !is_recording() {
        return;
    }
    let dim = lp.common.lv.dim();
    let store = &lp.common.lv.store;
    for &id in ids {
        let Some(base) = mod_api::EntityId::new(id)
            .and_then(|id| store.by_id(id))
            .and_then(ServerOccupant::entity_key)
            .and_then(|key| store.base(key))
        else {
            continue;
        };
        let ty = kind_spec(base.kind).map_or("?", |spec| spec.id);
        record_departure(dim, id, ty, reason);
    }
}

pub(in crate::game) struct TickGuard;

impl Drop for TickGuard {
    fn drop(&mut self) {
        RECORDING.with(|flag| flag.set(false));
    }
}

pub(in crate::game) struct TranscriptWriter {
    out: BufWriter<File>,
    enabled: bool,
    closed_by_script: bool,
    tick_dim: Option<Dim>,
    step: u64,
    ordinal: u32,
    points: u64,
    rows: u64,
}

impl TranscriptWriter {
    pub(in crate::game) fn open(
        game: &ServerGame<'_>,
        script_bytes: &[u8],
    ) -> sunrise_game_data::Result<Self> {
        let path = std::env::var_os("SUNRISE_STATE_TRANSCRIPT")
            .ok_or("state_transcript: SUNRISE_STATE_TRANSCRIPT is not set")?;
        let script_sha = sha256_hex(script_bytes);
        let fixture_sha = match std::env::var("SUNRISE_STATE_TRANSCRIPT_FIXTURE_SHA256") {
            Ok(value) => {
                if !is_sha256_hex(&value) {
                    return Err("state_transcript: invalid fixture SHA-256".into());
                }
                value
            }
            Err(_) => EMPTY_SHA256.to_owned(),
        };
        let build = match std::env::var("SUNRISE_STATE_TRANSCRIPT_BUILD") {
            Ok(value) => {
                if value.is_empty()
                    || value
                        .encode_utf16()
                        // java-string: env build id, not vanilla text
                        .any(sunrise_core::java_character::is_whitespace)
                {
                    return Err("state_transcript: invalid build identifier".into());
                }
                value
            }
            Err(_) => "sunrise-state-digest".to_owned(),
        };
        let (view_distance, simulation_distance) = game.server.lan.as_ref().map_or(
            (
                game.server.settings.render_distance.max(2),
                game.server.settings.simulation_distance.max(2),
            ),
            |host| {
                (
                    host.hub.config.view_distance,
                    host.hub.config.simulation_distance,
                )
            },
        );
        let file = File::create(path)?;
        let mut out = BufWriter::new(file);
        writeln!(
            out,
            "H\tformat=sunrise-state-transcript\tversion=1\tengine=sunrise\tscript_sha256={script_sha}\tfixture_sha256={fixture_sha}\tbuild={build}\tgame_version={VANILLA_VERSION}\tview_distance={view_distance}\tsimulation_distance={simulation_distance}"
        )?;
        Ok(Self {
            out,
            enabled: true,
            closed_by_script: false,
            tick_dim: None,
            step: 0,
            ordinal: 0,
            points: 0,
            rows: 0,
        })
    }

    pub(in crate::game) fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub(in crate::game) fn set_enabled(&mut self, enabled: bool) -> sunrise_game_data::Result<()> {
        if enabled && self.closed_by_script {
            return Err("state_transcript: cannot re-enable after turning recording off".into());
        }
        if !enabled {
            self.closed_by_script = true;
        }
        self.enabled = enabled;
        Ok(())
    }

    pub(in crate::game) fn begin_tick(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        game: &ServerGame<'_>,
    ) -> Option<TickGuard> {
        if !self.enabled {
            return None;
        }
        let target_dim = owner_dim(game).unwrap_or(lp.common.lv.dim());
        self.tick_dim = Some(target_dim);
        self.step += 1;
        self.ordinal = 0;
        BUFFER.with(|cell| {
            let mut buf = cell.borrow_mut();
            buf.target_dim = target_dim;
            buf.turns.clear();
            buf.departures.clear();
        });
        RECORDING.with(|flag| flag.set(true));
        Some(TickGuard)
    }

    pub(in crate::game) fn record_point(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        game: &ServerGame<'_>,
        op: usize,
        is_tick: bool,
    ) -> sunrise_game_data::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let expected_dim = owner_dim(game).unwrap_or(lp.common.lv.dim());
        if is_tick && self.tick_dim != Some(expected_dim) {
            return Err("state_transcript: player level changed during recorded tick".into());
        }
        if lp.common.lv.dim() != expected_dim {
            return Err("state_transcript: active level does not match player level".into());
        }
        let members = collect_members(game, lp)?;
        let phase = if is_tick { "after_tick" } else { "after_op" };
        let ord = self.ordinal;
        self.ordinal += 1;
        self.write_row(&format!(
            "P\tstep={}\tphase={phase}\tord={ord}\top={op}\tgame_time={}\tdim={}",
            self.step,
            game.level_data.game_time,
            lp.common.lv.dim().id(),
        ))?;
        self.write_row(&format!(
            "L\tlevel_random={}\trand_value={}\tlast_entity_id={}\tmembers={}\tday_time={}",
            fmt_random(lp.common.lv.world.random.get()),
            lp.common.lv.block_ticks.random_tick_value,
            game.server.next_entity as i32,
            members.len(),
            game.day_time(&lp.common.lv),
        ))?;
        let mut line = String::with_capacity(320);
        for (i, member) in members.iter().enumerate() {
            line.clear();
            member.format_into(i, &mut line);
            self.write_row(&line)?;
        }
        if is_tick {
            let (turns, departures) = BUFFER.with(|cell| {
                let mut buf = cell.borrow_mut();
                (
                    std::mem::take(&mut buf.turns),
                    std::mem::take(&mut buf.departures),
                )
            });
            for (n, turn) in turns.iter().enumerate() {
                let (role, vehicle) = match turn.vehicle {
                    Some(v) => ("passenger", v.to_string()),
                    None => ("root", "-".to_owned()),
                };
                self.write_row(&format!(
                    "T\tn={n}\tid={}\ttype={}\trole={role}\tvehicle={vehicle}",
                    turn.id, turn.ty,
                ))?;
            }
            for (n, departure) in departures.iter().enumerate() {
                let reason = departure.reason.unwrap_or("?");
                self.write_row(&format!(
                    "D\tn={n}\tid={}\ttype={}\treason={reason}",
                    departure.id, departure.ty,
                ))?;
            }
        }
        self.points += 1;
        self.out.flush()?;
        Ok(())
    }

    pub(in crate::game) fn complete(&mut self) -> sunrise_game_data::Result<()> {
        writeln!(self.out, "Z\tpoints={}\trows={}", self.points, self.rows)?;
        self.out.flush()?;
        Ok(())
    }

    fn write_row(&mut self, row: &str) -> std::io::Result<()> {
        self.out.write_all(row.as_bytes())?;
        self.out.write_all(b"\n")?;
        self.rows += 1;
        Ok(())
    }
}

enum Health {
    NotLiving,
    Living(f32),
    Unmodeled,
}

struct Member {
    order: (u8, u64, u32),
    id: u32,
    ty: String,
    pos: Vec3,
    motion: Option<Vec3>,
    rot: Option<[f32; 2]>,
    ground: Option<bool>,
    tick_count: Option<i32>,
    fall_distance: Option<f64>,
    fire: Option<i32>,
    air: Option<i32>,
    invulnerable_time: Option<i32>,
    no_gravity: Option<bool>,
    vehicle: Option<u32>,
    passengers: Vec<u32>,
    random: Option<(u64, Option<f64>)>,
    health: Health,
    uuid: Option<u128>,
}

impl Member {
    fn bare(id: u32, ty: impl Into<String>, pos: Vec3) -> Self {
        Self {
            order: (2, 0, id),
            id,
            ty: ty.into(),
            pos,
            motion: None,
            rot: None,
            ground: None,
            tick_count: None,
            fall_distance: None,
            fire: None,
            air: None,
            invulnerable_time: None,
            no_gravity: None,
            vehicle: None,
            passengers: Vec::new(),
            random: None,
            health: Health::NotLiving,
            uuid: None,
        }
    }

    fn format_into(&self, i: usize, out: &mut String) {
        let _ = write!(out, "M\ti={i}\tid={}\ttype={}", self.id, self.ty);
        let _ = write!(
            out,
            "\tpos={:016x},{:016x},{:016x}",
            self.pos.x.to_bits(),
            self.pos.y.to_bits(),
            self.pos.z.to_bits(),
        );
        match self.motion {
            Some(v) => {
                let _ = write!(
                    out,
                    "\tmotion={:016x},{:016x},{:016x}",
                    v.x.to_bits(),
                    v.y.to_bits(),
                    v.z.to_bits(),
                );
            }
            None => out.push_str("\tmotion=?unmodeled"),
        }
        match self.rot {
            Some([yaw, pitch]) => {
                let _ = write!(out, "\trot={:08x},{:08x}", yaw.to_bits(), pitch.to_bits());
            }
            None => out.push_str("\trot=?unmodeled"),
        }
        match self.ground {
            Some(g) => {
                let _ = write!(out, "\tground={}", u8::from(g));
            }
            None => out.push_str("\tground=?unmodeled"),
        }
        match self.tick_count {
            Some(tc) => {
                let _ = write!(out, "\ttick_count={tc}");
            }
            None => out.push_str("\ttick_count=?unmodeled"),
        }
        match self.fall_distance {
            Some(fd) => {
                let _ = write!(out, "\tfall_distance={:016x}", fd.to_bits());
            }
            None => out.push_str("\tfall_distance=?unmodeled"),
        }
        match self.fire {
            Some(f) => {
                let _ = write!(out, "\tfire={f}");
            }
            None => out.push_str("\tfire=?unmodeled"),
        }
        match self.air {
            Some(a) => {
                let _ = write!(out, "\tair={a}");
            }
            None => out.push_str("\tair=?unmodeled"),
        }
        match self.invulnerable_time {
            Some(it) => {
                let _ = write!(out, "\tinvulnerable_time={it}");
            }
            None => out.push_str("\tinvulnerable_time=?unmodeled"),
        }
        match self.no_gravity {
            Some(ng) => {
                let _ = write!(out, "\tno_gravity={}", u8::from(ng));
            }
            None => out.push_str("\tno_gravity=?unmodeled"),
        }
        match self.vehicle {
            Some(v) => {
                let _ = write!(out, "\tvehicle={v}");
            }
            None => out.push_str("\tvehicle=-"),
        }
        out.push_str("\tpassengers=");
        if self.passengers.is_empty() {
            out.push('-');
        } else {
            for (idx, p) in self.passengers.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{p}");
            }
        }
        match self.random {
            Some((state, gaussian)) => {
                let _ = write!(out, "\trandom={state:012x},");
                match gaussian {
                    Some(g) => {
                        let _ = write!(out, "{:016x}", g.to_bits());
                    }
                    None => out.push('-'),
                }
            }
            None => out.push_str("\trandom=?unmodeled"),
        }
        match self.health {
            Health::NotLiving => out.push_str("\thealth=-"),
            Health::Living(h) => {
                let _ = write!(out, "\thealth={:08x}", h.to_bits());
            }
            Health::Unmodeled => out.push_str("\thealth=?unmodeled"),
        }
        match self.uuid {
            Some(u) => {
                let _ = write!(out, "\tuuid={}", fmt_uuid(u));
            }
            None => out.push_str("\tuuid=?absent"),
        }
    }
}

fn joined_order(rank: Option<u32>, id: u32) -> (u8, u64, u32) {
    match rank {
        Some(rank) => (1, u64::from(rank), id),
        None => (2, 0, id),
    }
}

fn owner_dim(game: &ServerGame<'_>) -> Option<Dim> {
    let owner = game.server.serving.as_ref()?.owner;
    let host = game.server.lan.as_ref()?;
    let guest = host
        .hub
        .guests
        .iter()
        .find(|g| g.uuid == owner && g.placed)?;
    Dim::try_from_id(&guest.dimension)
}

fn passive_passengers(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    vehicle: ServerOccupant,
) -> Vec<u32> {
    lp.common
        .lv
        .store
        .riding()
        .passengers_of(vehicle)
        .iter()
        .filter_map(|&rider| game.occupant_wire(lp, rider))
        .collect()
}

fn passive_player_uuid(
    game: &ServerGame<'_>,
    _lp: &crate::game::server_side::ServerTurn,
) -> Option<u128> {
    game.server
        .players
        .actor_uuid()
        .map(uuid_ints)
        .or(game.common.level.player_uuid)
        .map(ints_uuid)
}

fn passive_uuid(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
    live: Option<[i32; 4]>,
) -> Option<u128> {
    let words = live.or_else(|| {
        let Tag::IntArray(words) = game.common.persist_raw(&lp.common, id)?.get("UUID")? else {
            return None;
        };
        words.as_slice().try_into().ok()
    })?;
    Some(ints_uuid(words))
}

fn passive_saved_invulnerable_time(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    id: u32,
) -> i32 {
    match game.common.persist_raw(&lp.common, id) {
        Some(Tag::Compound(map)) => match map.get_str("invulnerable_time") {
            Some(Tag::Int(ticks)) => *ticks,
            _ => 0,
        },
        _ => 0,
    }
}

trait RandomSnapshot {
    fn snapshot(&self) -> (u64, Option<f64>);
}

impl RandomSnapshot for LegacyRandom {
    fn snapshot(&self) -> (u64, Option<f64>) {
        (self.state(), self.cached_gaussian())
    }
}

impl RandomSnapshot for LevelRandom {
    fn snapshot(&self) -> (u64, Option<f64>) {
        (self.state(), self.cached_gaussian())
    }
}

impl RandomSnapshot for EntityRandom {
    fn snapshot(&self) -> (u64, Option<f64>) {
        (self.state(), self.cached_gaussian())
    }
}

fn random_pair(r: &impl RandomSnapshot) -> (u64, Option<f64>) {
    r.snapshot()
}

fn classify_health(game: &ServerGame<'_>, kind: &str) -> Health {
    if game.common.res.mob_types().contains_key(kind) {
        return Health::Unmodeled;
    }
    if matches!(
        kind,
        "minecraft:leash_knot"
            | "minecraft:block_display"
            | "minecraft:item_display"
            | "minecraft:text_display"
            | "minecraft:marker"
            | "minecraft:interaction"
            | "minecraft:area_effect_cloud"
            | "minecraft:end_crystal"
            | "minecraft:evoker_fangs"
            | "minecraft:experience_orb"
            | "minecraft:falling_block"
            | "minecraft:firework_rocket"
            | "minecraft:fishing_bobber"
            | "minecraft:glow_item_frame"
            | "minecraft:item"
            | "minecraft:item_frame"
            | "minecraft:lightning_bolt"
            | "minecraft:ominous_item_spawner"
            | "minecraft:painting"
            | "minecraft:tnt"
            | "minecraft:cushion"
            | "minecraft:arrow"
            | "minecraft:spectral_arrow"
            | "minecraft:trident"
            | "minecraft:snowball"
            | "minecraft:egg"
            | "minecraft:ender_pearl"
            | "minecraft:llama_spit"
            | "minecraft:shulker_bullet"
            | "minecraft:fireball"
            | "minecraft:small_fireball"
            | "minecraft:dragon_fireball"
            | "minecraft:wither_skull"
            | "minecraft:wind_charge"
            | "minecraft:breeze_wind_charge"
            | "minecraft:splash_potion"
            | "minecraft:lingering_potion"
            | "minecraft:experience_bottle"
    ) || kind.ends_with("_boat")
        || kind.ends_with("_chest_boat")
        || kind.ends_with("_raft")
        || kind.ends_with("_chest_raft")
        || kind.ends_with("minecart")
    {
        Health::NotLiving
    } else {
        Health::Unmodeled
    }
}

#[allow(dead_code)]
pub(in crate::game) fn thrown_potion_type(item: &str) -> &'static str {
    match item {
        "minecraft:lingering_potion" => "minecraft:lingering_potion",
        "minecraft:experience_bottle" => "minecraft:experience_bottle",
        _ => "minecraft:splash_potion",
    }
}

struct Walk<'a, 'g> {
    game: &'a ServerGame<'g>,
    lp: &'a crate::game::server_side::ServerTurn,
    in_ticking: &'a dyn Fn(Vec3) -> bool,
}

impl Walk<'_, '_> {
    fn member(&self, id: u32, ty: impl Into<String>, pos: Vec3) -> Member {
        Member {
            uuid: self.uuid(id, None),
            ..Member::bare(id, ty, pos)
        }
    }

    fn uuid(&self, id: u32, live: Option<[i32; 4]>) -> Option<u128> {
        passive_uuid(self.game, self.lp, id, live)
    }

    fn saved_invulnerable(&self, id: u32) -> Option<i32> {
        Some(passive_saved_invulnerable_time(self.game, self.lp, id))
    }

    fn links(&self, occupant: Option<ServerOccupant>) -> (Option<u32>, Vec<u32>) {
        let Some(occupant) = occupant else {
            return (None, Vec::new());
        };
        let riding = self.lp.common.lv.store.riding();
        let vehicle = riding
            .vehicle_of(occupant)
            .and_then(|vehicle| self.game.occupant_wire(self.lp, vehicle));
        (vehicle, passive_passengers(self.game, self.lp, occupant))
    }

    fn random(&self, base: &StoreBase) -> Option<(u64, Option<f64>)> {
        if let Some(d) = self.lp.common.lv.bodies.dragons.get(base.key()) {
            return Some(random_pair(&d.random));
        }
        let cold = self.lp.common.lv.store.cold(base.key())?;
        cold.random.as_ref().map(random_pair)
    }

    fn column<T>(
        &self,
        out: &mut Vec<Member>,
        column: &SlotColumn<T>,
        target: fn(u32) -> Target,
        build: impl Fn(&Self, u32, &StoreBase, &T) -> Member,
    ) {
        self.rows(out, column, Some(target), build);
    }

    fn rows<T>(
        &self,
        out: &mut Vec<Member>,
        column: &SlotColumn<T>,
        target: Option<fn(u32) -> Target>,
        build: impl Fn(&Self, u32, &StoreBase, &T) -> Member,
    ) {
        let store = &self.lp.common.lv.store;
        for (key, e) in column.iter() {
            let Some(base) = store.base(key).filter(|base| !base.is_removed()) else {
                continue;
            };
            let id = base.id.get();
            if target.is_some_and(|target| {
                sunrise_gameplay_common::game::resident_memory::is_removal_pending(
                    store,
                    &self.lp.common.lv.persist,
                    &target(id),
                )
            }) {
                continue;
            }
            let mut member = build(self, id, base, e);
            member.uuid = member.uuid.or(Some(base.uuid_u128()));
            if !(self.in_ticking)(member.pos) {
                continue;
            }
            let occupant = ServerOccupant::Entity(key);
            member.order = joined_order(store.tick_list().index_of(occupant), id);
            (member.vehicle, member.passengers) = self.links(Some(occupant));
            out.push(member);
        }
    }
}

fn collect_members(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
) -> sunrise_game_data::Result<Vec<Member>> {
    let levels = lp.lv.chunk_ticking.tickets.levels();
    let in_ticking = |pos: Vec3| {
        let bx = pos.x.floor() as i32;
        let bz = pos.z.floor() as i32;
        levels.entity_ticking_at(bx, bz)
            && lp.common.lv.world.chunks.contains_key(&(bx >> 4, bz >> 4))
    };
    let walk = Walk {
        game,
        lp,
        in_ticking: &in_ticking,
    };
    let mut members = Vec::new();

    // Players always tick and sort ahead of joined entities; local/guest alias shares one id.
    let mut local_player_id = None;
    let genuine_local = game.server.players.actor().is_some() || game.player_identity(lp).is_some();
    if let Some(p) = lp.common.pl.player.as_ref().filter(|_| genuine_local) {
        let id = p.entity_id as u32;
        local_player_id = Some(id);
        let (vehicle, passengers) =
            walk.links(game.server_acting_body(lp).map(ServerOccupant::Player));
        members.push(Member {
            motion: Some(p.velocity),
            rot: Some([lp.common.pl.yaw, lp.common.pl.pitch]),
            ground: Some(p.ground.on_ground),
            tick_count: Some(p.health.tick_count),
            fall_distance: Some(p.fall_distance),
            fire: Some(p.fire_ticks),
            air: Some(p.air),
            invulnerable_time: Some(p.health.invulnerable_time),
            vehicle,
            passengers,
            random: Some(random_pair(&p.random)),
            health: Health::Living(p.health.health()),
            uuid: passive_player_uuid(game, lp),
            order: (0, 0, id),
            ..Member::bare(id, "minecraft:player", p.position)
        });
    }
    let dim_id = lp.common.lv.dim().id();
    if let Some(host) = game.server.lan.as_ref() {
        let players = ServerPlayersRef::new(&game.server.players, &lp.common.pl, &lp.pl);
        for g in host
            .hub
            .guests
            .iter()
            .filter(|g| g.placed && g.dimension == dim_id)
        {
            let id = g.entity_id as u32;
            if local_player_id == Some(id) {
                continue;
            }
            let body = players.body_view(g.player).expect(NO_RECORD);
            let motion_ref = body.body.motion();
            let at = body.body.position();
            let (vehicle, passengers) = walk.links(
                game.server
                    .players
                    .player_body_of(g.player)
                    .map(ServerOccupant::Player),
            );
            members.push(Member {
                motion: motion_ref.map(|m| m.velocity),
                rot: Some([body.yaw, body.pitch]),
                ground: Some(body.body.on_ground()),
                tick_count: motion_ref
                    .map(|m| m.health.tick_count)
                    .or(body.carry.carried_tick_count),
                fall_distance: motion_ref.map(|m| m.fall_distance),
                fire: motion_ref.map(|m| m.fire_ticks),
                air: motion_ref.map(|m| m.air),
                invulnerable_time: motion_ref.map(|m| m.health.invulnerable_time),
                vehicle,
                passengers,
                random: motion_ref.map(|m| random_pair(&m.random)),
                health: Health::Living(body.body.health()),
                uuid: Some(g.uuid),
                order: (0, 0, id),
                ..Member::bare(id, "minecraft:player", Vec3::new(at[0], at[1], at[2]))
            });
        }
    }

    let bodies = &lp.common.lv.bodies;
    let out = &mut members;

    walk.column(out, &bodies.mobs, Target::Mob, |w, id, base, e| {
        let synced =
            sunrise_sim::mobs::mob_synced_ref(&w.lp.common.lv.store, base.key()).expect(NO_RECORD);
        Member {
            motion: Some(base.velocity),
            rot: Some([base.yaw, base.pitch]),
            ground: Some(base.flags.contains(BaseFlags::ON_GROUND)),
            tick_count: Some(base.tick_count as i32),
            fall_distance: Some(base.fall_distance),
            fire: Some(base.fire_ticks),
            air: Some(synced.air()),
            invulnerable_time: Some(e.invulnerable_time),
            no_gravity: Some(synced.no_gravity()),
            random: Some(random_pair(&e.random)),
            health: Health::Living(synced.health()),
            ..w.member(id, mob_kind(e), base.position())
        }
    });

    walk.column(out, &bodies.items, Target::Item, |w, id, base, e| Member {
        motion: Some(base.velocity),
        rot: Some([base.yaw, base.pitch]),
        ground: Some(e.ground.on_ground),
        tick_count: Some(base.tick_count as i32),
        fall_distance: Some(base.fall_distance),
        fire: Some(base.fire_ticks),
        invulnerable_time: w.saved_invulnerable(id),
        no_gravity: Some(e.no_gravity),
        random: w.random(base),
        ..w.member(id, "minecraft:item", base.position())
    });

    walk.column(out, &bodies.boats, Target::Boat, |w, id, base, e| Member {
        motion: Some(base.velocity),
        rot: Some([e.yaw, e.pitch]),
        ground: Some(e.ground.on_ground),
        tick_count: Some(e.age),
        fall_distance: Some(e.fall_distance),
        fire: Some(base.fire_ticks),
        no_gravity: Some(e.no_gravity),
        random: w.random(base),
        ..w.member(id, e.native_type().into_owned(), base.position())
    });

    walk.column(out, &bodies.carts, Target::Cart, |w, id, base, e| Member {
        motion: Some(base.velocity),
        rot: Some([e.yaw, e.pitch]),
        ground: Some(e.ground.on_ground),
        tick_count: Some(e.tick_count),
        fall_distance: Some(e.fall_distance),
        fire: Some(e.fire_ticks),
        no_gravity: Some(e.no_gravity),
        random: w.random(base),
        ..w.member(id, e.kind.id(), base.position())
    });

    walk.column(
        out,
        &bodies.armor_stands,
        Target::Stand,
        |w, id, base, e| Member {
            motion: Some(base.velocity),
            rot: Some([base.yaw, base.pitch]),
            ground: Some(e.ground.on_ground),
            tick_count: Some(base.tick_count as i32),
            fall_distance: Some(base.fall_distance),
            fire: Some(base.fire_ticks),
            air: Some(e.air),
            invulnerable_time: w.saved_invulnerable(id),
            no_gravity: Some(e.no_gravity),
            random: w.random(base),
            health: Health::Living(e.health),
            ..w.member(id, "minecraft:armor_stand", base.position())
        },
    );

    walk.column(out, &bodies.tnts, Target::Tnt, |w, id, base, e| Member {
        motion: Some(base.velocity),
        rot: Some(e.rotation),
        ground: Some(e.ground.on_ground),
        tick_count: Some(e.ticks as i32),
        fall_distance: Some(e.fall_distance),
        no_gravity: Some(e.no_gravity),
        ..w.member(id, "minecraft:tnt", base.position())
    });

    walk.column(out, &bodies.falling, Target::Falling, |w, id, base, e| {
        Member {
            motion: Some(base.velocity),
            rot: Some(e.rotation),
            ground: Some(e.ground.on_ground),
            fall_distance: Some(e.fall_distance),
            fire: Some(e.fire_ticks),
            no_gravity: Some(e.no_gravity),
            uuid: w.uuid(id, e.saved.as_ref().map(|s| s.0)),
            ..w.member(id, "minecraft:falling_block", base.position())
        }
    });

    walk.column(out, &bodies.orbs, Target::Orb, |w, id, base, e| Member {
        motion: Some(base.velocity),
        rot: Some([base.yaw, base.pitch]),
        ground: Some(e.ground.on_ground),
        tick_count: Some(base.tick_count as i32),
        fall_distance: Some(base.fall_distance),
        fire: Some(base.fire_ticks),
        air: Some(e.air),
        invulnerable_time: w.saved_invulnerable(id),
        no_gravity: Some(e.no_gravity),
        ..w.member(id, "minecraft:experience_orb", base.position())
    });

    walk.column(
        out,
        &bodies.projectiles,
        Target::Projectile,
        |w, id, base, e| Member {
            motion: Some(base.velocity),
            rot: Some([e.yaw, e.pitch]),
            ground: Some(e.ground.on_ground),
            tick_count: Some(e.age as i32),
            fall_distance: Some(e.body_fall_distance()),
            fire: Some(e.arrow.as_ref().map_or(e.fire_ticks, |a| a.fire_ticks)),
            air: Some(e.air_supply),
            no_gravity: Some(e.no_gravity),
            random: w.random(base),
            uuid: w.uuid(id, Some(base.uuid)),
            ..w.member(id, namespaced(e.entity_type()), base.position())
        },
    );

    walk.column(out, &bodies.rockets, Target::Rocket, |w, id, base, e| {
        Member {
            motion: Some(base.velocity),
            rot: Some(e.rotation),
            ground: Some(e.ground.on_ground),
            fall_distance: Some(e.fall_distance),
            random: w.random(base),
            ..w.member(id, "minecraft:firework_rocket", base.position())
        }
    });

    walk.column(out, &bodies.tridents, Target::Trident, |w, id, base, e| {
        Member {
            motion: Some(base.velocity),
            rot: Some([e.yaw, e.pitch]),
            ground: Some(e.ground.on_ground),
            tick_count: Some(e.age as i32),
            fall_distance: Some(e.fall_distance),
            fire: Some(e.fire_ticks),
            no_gravity: Some(e.no_gravity),
            random: w.random(base),
            ..w.member(id, "minecraft:trident", base.position())
        }
    });

    walk.column(out, &bodies.general, Target::General, |w, id, base, e| {
        let ty = namespaced(&e.native_type());
        Member {
            motion: Some(base.velocity),
            rot: Some(e.rotation),
            ground: Some(e.on_ground),
            tick_count: Some(e.tick_count),
            fall_distance: Some(e.fall_distance),
            fire: Some(e.base.fire_ticks),
            no_gravity: Some(e.base.no_gravity),
            health: classify_health(w.game, &ty),
            uuid: Some(ints_uuid(e.uuid)),
            ..w.member(id, ty, base.position())
        }
    });

    walk.column(out, &bodies.paintings, Target::Painting, |w, id, _, e| {
        let (lo, hi) = e.bounds();
        let pos = Vec3::new(
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        );
        Member {
            rot: Some([f32::from(e.facing) * 90.0, 0.0]),
            tick_count: Some(e.ticks as i32),
            ..w.member(id, "minecraft:painting", pos)
        }
    });

    walk.column(out, &bodies.item_frames, Target::Frame, |w, id, base, e| {
        let c = frames_common::center(e);
        Member {
            rot: Some(e.entity_rotation()),
            tick_count: Some(e.ticks as i32),
            random: w.random(base),
            ..w.member(id, e.kind(), Vec3::new(c[0], c[1], c[2]))
        }
    });

    walk.column(out, &bodies.cushions, Target::Cushion, |w, id, base, e| {
        Member {
            rot: Some([e.yaw, 0.0]),
            ..w.member(id, "minecraft:cushion", base.position())
        }
    });

    walk.column(out, &bodies.knots, Target::Knot, |w, id, _, e| Member {
        fire: Some(e.fire_ticks),
        no_gravity: Some(e.no_gravity),
        ..w.member(
            id,
            "minecraft:leash_knot",
            leash::knot_state(e.fence).position,
        )
    });

    walk.column(out, &bodies.others, Target::Other, |w, id, _, e| {
        let ty = namespaced(&e.kind);
        Member {
            rot: Some([e.yaw, e.pitch]),
            health: classify_health(w.game, &ty),
            ..w.member(id, ty, e.position)
        }
    });

    walk.column(out, &bodies.fangs, Target::Fangs, |w, id, base, _| Member {
        motion: Some(base.velocity),
        fire: Some(base.fire_ticks),
        random: w.random(base),
        ..w.member(id, "minecraft:evoker_fangs", base.position())
    });

    walk.column(out, &bodies.bolts, Target::Bolt, |w, id, base, _| {
        let synced = base.synced();
        Member {
            motion: Some(base.velocity),
            rot: Some([base.yaw, base.pitch]),
            ground: Some(base.flags.contains(BaseFlags::ON_GROUND)),
            fall_distance: Some(base.fall_distance),
            fire: Some(base.fire_ticks),
            air: Some(synced.air),
            invulnerable_time: w.saved_invulnerable(id),
            no_gravity: Some(synced.no_gravity()),
            random: w.random(base),
            ..w.member(id, "minecraft:lightning_bolt", base.position())
        }
    });

    walk.column(
        out,
        &bodies.ominous_spawners,
        Target::Spawner,
        |w, id, base, e| Member {
            tick_count: Some(e.tick_count as i32),
            fire: Some(base.fire_ticks),
            uuid: w.uuid(id, Some(e.uuid)),
            ..w.member(id, "minecraft:ominous_item_spawner", base.position())
        },
    );

    walk.column(out, &bodies.crystals, Target::Crystal, |w, id, _, e| {
        Member {
            rot: Some(e.rotation),
            ground: Some(e.fall.0),
            fall_distance: Some(e.fall.1),
            fire: Some(e.fire),
            ..w.member(id, "minecraft:end_crystal", e.position)
        }
    });

    // Dragon parts are children updated by the dragon body, not tick-list members.
    walk.column(out, &bodies.dragons, Target::Dragon, |w, id, _, e| Member {
        motion: Some(e.velocity),
        rot: Some([e.yaw, e.pitch]),
        tick_count: Some(e.ticks),
        invulnerable_time: w.saved_invulnerable(id),
        random: Some(random_pair(&e.random)),
        health: Health::Living(e.health),
        ..w.member(id, "minecraft:ender_dragon", e.position)
    });

    walk.column(out, &bodies.clouds, Target::Cloud, |w, id, _, e| Member {
        motion: Some(Vec3::new(e.motion[0], e.motion[1], e.motion[2])),
        fall_distance: Some(e.fall_distance),
        fire: Some(e.fire_ticks),
        ..w.member(
            id,
            "minecraft:area_effect_cloud",
            Vec3::new(e.at[0], e.at[1], e.at[2]),
        )
    });

    walk.column(out, &bodies.hooks, Target::Hook, |w, id, base, e| Member {
        motion: Some(base.velocity),
        rot: Some([e.yaw, e.pitch]),
        ground: Some(e.ground.on_ground),
        tick_count: Some(e.tick_count),
        fire: Some(e.base.fire_ticks),
        no_gravity: Some(e.base.no_gravity),
        random: w.random(base),
        uuid: w.uuid(id, Some(base.uuid)),
        ..w.member(id, "minecraft:fishing_bobber", base.position())
    });

    walk.column(out, &bodies.eyes, Target::Eye, |w, id, base, _| Member {
        motion: Some(base.velocity),
        rot: Some([base.yaw, base.pitch]),
        fire: Some(base.fire_ticks),
        random: w.random(base),
        uuid: w.uuid(id, Some(base.uuid)),
        ..w.member(id, "minecraft:eye_of_ender", base.position())
    });

    members.sort_by_key(|m| m.order);
    // LOOKUP
    let mut seen_ids = sunrise_level::fast_hash::FxHashSet::with_capacity_and_hasher(
        members.len(),
        Default::default(),
    );
    for m in &members {
        if !seen_ids.insert(m.id) {
            return Err(format!("state_transcript: duplicate member id {}", m.id).into());
        }
    }
    Ok(members)
}

fn namespaced(key: &str) -> String {
    if key.contains(':') {
        key.to_owned()
    } else {
        format!("minecraft:{key}")
    }
}

fn fmt_random(r: &impl RandomSnapshot) -> String {
    let (state, gaussian) = r.snapshot();
    match gaussian {
        Some(g) => format!("{state:012x},{:016x}", g.to_bits()),
        None => format!("{state:012x},-"),
    }
}

fn fmt_uuid(u: u128) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        (u >> 96) as u32,
        ((u >> 80) & 0xffff) as u16,
        ((u >> 64) & 0xffff) as u16,
        ((u >> 48) & 0xffff) as u16,
        u & 0xffff_ffff_ffff,
    )
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        let _ = write!(out, "{word:08x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_standard_vectors() {
        assert_eq!(sha256_hex(b""), EMPTY_SHA256);
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
