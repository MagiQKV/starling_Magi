//! Per-level-tick state digest to `SUNRISE_STATE_DIGEST` (`_DETAIL=1` adds per-entity lines).
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    sync::{Mutex, OnceLock},
    time::Instant,
};
use sunrise_core::{
    geometry::Vec3,
    random::{EntityRandom, LegacyRandom, LevelRandom},
};
use sunrise_gameplay_common::game::{
    Dim, FallingBlock, boats_common::Boat, fireworks, general, minecarts, tnt_common::PrimedTnt,
};
use sunrise_sim::{
    store::{classes_generated::kind_spec, column::SlotColumn, family::Family, key::EntityKey},
    thrown_trident::ThrownTrident,
};

#[path = "state_digest_groups.rs"]
mod groups;

struct Sink {
    out: std::io::BufWriter<std::fs::File>,
    detail: bool,
    nanos: u128,
    lines: u64,
}

fn sink() -> Option<&'static Mutex<Sink>> {
    static SINK: OnceLock<Option<Mutex<Sink>>> = OnceLock::new();
    SINK.get_or_init(|| {
        let path = std::env::var_os("SUNRISE_STATE_DIGEST")?;
        let file = std::fs::File::create(&path).ok()?;
        Some(Mutex::new(Sink {
            out: std::io::BufWriter::new(file),
            detail: std::env::var("SUNRISE_STATE_DIGEST_DETAIL").is_ok_and(|v| v == "1"),
            nanos: 0,
            lines: 0,
        }))
    })
    .as_ref()
}

fn hasher() -> DefaultHasher {
    DefaultHasher::new()
}

fn vec3(h: &mut impl Hasher, v: Vec3) {
    v.x.to_bits().hash(h);
    v.y.to_bits().hash(h);
    v.z.to_bits().hash(h);
}

trait RandomWords {
    fn random_words(&self) -> (u64, Option<u64>);
}

impl RandomWords for LegacyRandom {
    fn random_words(&self) -> (u64, Option<u64>) {
        (self.state(), self.cached_gaussian().map(f64::to_bits))
    }
}

impl RandomWords for LevelRandom {
    fn random_words(&self) -> (u64, Option<u64>) {
        (self.state(), self.cached_gaussian().map(f64::to_bits))
    }
}

impl RandomWords for EntityRandom {
    fn random_words(&self) -> (u64, Option<u64>) {
        (self.state(), self.cached_gaussian().map(f64::to_bits))
    }
}

fn random_words(r: &impl RandomWords) -> (u64, Option<u64>) {
    r.random_words()
}

/// Health, own random and kind fields the `Entity` trait does not expose.
trait DigestParts {
    /// Whether the entity's own random lives in its `ColdBase`.
    const COLD_RANDOM: bool = false;
    fn health_bits(&self) -> Option<u64> {
        None
    }
    /// The random held on the body itself (mobs only).
    fn body_random(&self) -> Option<&LegacyRandom> {
        None
    }
    fn extra(&self) -> i64 {
        0
    }
}

impl DigestParts for sunrise_sim::mobs::MobRead<'_> {
    fn health_bits(&self) -> Option<u64> {
        Some(u64::from(self.synced.health().to_bits()))
    }
    fn body_random(&self) -> Option<&LegacyRandom> {
        Some(&self.mob.random)
    }
}
impl DigestParts for sunrise_sim::entities::ItemEntity {
    const COLD_RANDOM: bool = true;
    fn health_bits(&self) -> Option<u64> {
        Some(self.health as u64)
    }
    fn extra(&self) -> i64 {
        (i64::from(self.stack.count) << 32) | i64::from(self.age as u32)
    }
}
impl DigestParts for Boat {
    const COLD_RANDOM: bool = true;
}
impl DigestParts for minecarts::Minecart {
    const COLD_RANDOM: bool = true;
    fn health_bits(&self) -> Option<u64> {
        Some(u64::from(self.damage.to_bits()))
    }
}
impl DigestParts for sunrise_sim::entities::ArmorStand {
    const COLD_RANDOM: bool = true;
    fn health_bits(&self) -> Option<u64> {
        Some(u64::from(self.health.to_bits()))
    }
}
impl DigestParts for PrimedTnt {
    fn extra(&self) -> i64 {
        i64::from(self.fuse)
    }
}
impl DigestParts for FallingBlock {}
impl DigestParts for sunrise_sim::entities::ExperienceOrb {
    fn health_bits(&self) -> Option<u64> {
        Some(self.health as u64)
    }
    fn extra(&self) -> i64 {
        i64::from(self.value)
    }
}
impl DigestParts for sunrise_sim::projectiles::Projectile {
    const COLD_RANDOM: bool = true;
}
impl DigestParts for fireworks::Rocket {
    const COLD_RANDOM: bool = true;
}
impl DigestParts for general::GeneralRow {}
impl DigestParts for ThrownTrident {
    const COLD_RANDOM: bool = true;
}

struct Walk<'a, 'g> {
    game: &'a crate::game::ServerGame<'g>,
    lp: &'a crate::game::server_side::ServerTurn,
    detail: bool,
    details: &'a mut String,
    entities: DefaultHasher,
    randoms: DefaultHasher,
    shared: groups::EntityGroups,
    count: u64,
    with_random: u64,
}

impl Walk<'_, '_> {
    fn mobs(&mut self, column: &SlotColumn<sunrise_sim::mobs::Mob>) {
        let lp = self.lp;
        for (key, mob) in column.iter() {
            let Some(base) = lp.common.lv.store.base(key) else {
                continue;
            };
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key) else {
                continue;
            };
            let read = sunrise_sim::mobs::MobRead { mob, base, synced };
            self.body(Family::Mob, key, &read);
        }
    }

    fn column<E>(&mut self, family: Family, column: &SlotColumn<E>)
    where
        E: groups::SharedParts + DigestParts + groups::BodyDigest,
    {
        for (key, e) in column.iter() {
            self.body(family, key, e);
        }
    }

    fn body<E>(&mut self, family: Family, key: EntityKey, e: &E)
    where
        E: groups::SharedParts + DigestParts + groups::BodyDigest,
    {
        let Some(base) = self.lp.common.lv.store.base(key) else {
            return;
        };
        let id = base.id.get();
        let kind = u32::from(&base.kind);
        groups::typed_shared(self.game, self.lp, &mut self.shared, base, e);
        let mut one = hasher();
        family.hash(&mut one);
        kind.hash(&mut one);
        id.hash(&mut one);
        vec3(&mut one, base.position());
        vec3(&mut one, base.velocity);
        base.yaw.to_bits().hash(&mut one);
        base.pitch.to_bits().hash(&mut one);
        e.health_bits().hash(&mut one);
        base.is_removed().hash(&mut one);
        e.extra().hash(&mut one);
        e.hash_body(&mut one, self.game.common.res.items());
        one.finish().hash(&mut self.entities);
        self.count += 1;
        let random = e.body_random().map(random_words).or_else(|| {
            if let Some(d) = self.lp.common.lv.bodies.dragons.get(key) {
                return Some(random_words(&d.random));
            }
            let cold = self.lp.common.lv.store.cold(key)?;
            cold.random
                .as_ref()
                .filter(|_| E::COLD_RANDOM)
                .map(random_words)
        });
        if let Some(words) = random {
            id.hash(&mut self.randoms);
            words.hash(&mut self.randoms);
            self.with_random += 1;
        }
        if self.detail {
            let (p, v) = (base.position(), base.velocity);
            self.details.push_str(&format!(
                "  e {} {} id={id} pos={:?} vel={:?} rot={:?} health={:?} removed={} extra={} random={random:?}\n",
                self.count - 1,
                kind_spec(base.kind).map_or("?", |spec| spec.id),
                [p.x, p.y, p.z],
                [v.x, v.y, v.z],
                [base.yaw, base.pitch],
                e.health_bits(),
                base.is_removed(),
                e.extra(),
            ));
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// The end of one level's tick: append its digest line.
    pub(in crate::game::server_side) fn state_digest_tick(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        dim: Dim,
        running: Option<bool>,
    ) {
        let Some(sink) = sink() else {
            return;
        };
        let start = Instant::now();
        let mut sink = sink.lock().unwrap();
        let detail = sink.detail;
        let mut details = String::new();

        let mut walk = Walk {
            game: self,
            lp,
            detail,
            details: &mut details,
            entities: hasher(),
            randoms: hasher(),
            shared: groups::EntityGroups::default(),
            count: 0,
            with_random: 0,
        };
        let bodies = &lp.common.lv.bodies;
        walk.mobs(&bodies.mobs);
        walk.column(Family::Item, &bodies.items);
        walk.column(Family::Boat, &bodies.boats);
        walk.column(Family::Cart, &bodies.carts);
        walk.column(Family::ArmorStand, &bodies.armor_stands);
        walk.column(Family::Tnt, &bodies.tnts);
        walk.column(Family::Falling, &bodies.falling);
        walk.column(Family::Orb, &bodies.orbs);
        walk.column(Family::Projectile, &bodies.projectiles);
        walk.column(Family::Rocket, &bodies.rockets);
        walk.column(Family::Trident, &bodies.tridents);
        walk.column(Family::General, &bodies.general);
        let Walk {
            entities,
            randoms,
            mut shared,
            count,
            with_random,
            ..
        } = walk;

        let extra = groups::level(self, lp, &mut shared, detail.then_some(&mut details));
        let mut block_entities = hasher();
        let tickers = lp.common.lv.world.block_entities.ticker_slots();
        let mut be_count = 0u64;
        for &(pos, slot) in tickers.iter() {
            let Some(e) = lp.common.lv.world.block_entities.get(&pos) else {
                continue;
            };
            let name = self
                .common
                .data_block_name(&lp.common, [pos.0, pos.1, pos.2]);
            let tag = sunrise_sim::save::block_entity_encode::encode(
                pos,
                e,
                &name,
                self.common.res.items(),
            );
            let mut one = hasher();
            pos.hash(&mut one);
            slot.hash(&mut one);
            name.hash(&mut one);
            tag.hash(&mut one);
            let one = one.finish();
            one.hash(&mut block_entities);
            be_count += 1;
            if detail {
                details.push_str(&format!("  be {pos:?} slot={slot} {name} {one:016x}\n"));
            }
        }

        let level_random = random_words(lp.common.lv.world.random.get());
        let mut ticks = hasher();
        let block_ticks = sorted_ticks(&lp.common.lv.block_ticks.blocks);
        let fluid_ticks = sorted_ticks(&lp.common.lv.block_ticks.fluids);
        block_ticks.hash(&mut ticks);
        fluid_ticks.hash(&mut ticks);

        let line = format!(
            "tick={} dim={} run={} entities={count}:{:016x} randoms={with_random}:{:016x} {extra} entity_identity={:016x} entity_shared={:016x} \
             block_entities={be_count}:{:016x} level_random={:012x}/{:?}/{} counters={} \
             scheduled={}/{}:{:016x}\n",
            self.level_data.game_time,
            dim.id(),
            match running {
                Some(true) => "1",
                Some(false) => "0",
                None => "-",
            },
            entities.finish(),
            randoms.finish(),
            shared.identity.finish(),
            shared.shared.finish(),
            block_entities.finish(),
            level_random.0,
            level_random.1,
            lp.common.lv.block_ticks.random_tick_value,
            self.server.next_entity,
            block_ticks.len(),
            fluid_ticks.len(),
            ticks.finish(),
        );
        sink.nanos += start.elapsed().as_nanos();
        sink.lines += 1;
        let (nanos, lines) = (sink.nanos, sink.lines);
        let _ = sink.out.write_all(line.as_bytes());
        let _ = sink.out.write_all(details.as_bytes());
        let _ = writeln!(sink.out, "  cost_total_ns={nanos} lines={lines}");
        let _ = sink.out.flush();
    }

    /// `digest-sync U E S`: the command harness's `sync_randoms`, from a dedicated server's console.
    pub(in crate::game::server_side) fn state_digest_sync(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        args: &[&str],
    ) -> Result<(), String> {
        let [u, e, s] = args else {
            return Err("digest-sync UNIQUIFIER ENTITY_ID LEVEL_SEED".into());
        };
        let num = |v: &str| v.parse::<i64>().map_err(|err| format!("{v}: {err}"));
        let (u, e, s) = (num(u)?, num(e)?, num(s)?);
        sunrise_level::random_source::set_thread_uniquifier(u)?;
        self.server.next_entity = u32::try_from(e).map_err(|err| err.to_string())?;
        sunrise_core::random::RandomSource::set_seed(lp.common.lv.world.random.get_mut(), s);
        Ok(())
    }
}

/// Every queued tick of `ticks`, in a fixed order.
fn sorted_ticks(ticks: &sunrise_core::ticks::LevelTicks) -> Vec<(i64, u32, [i32; 3], i8, i64)> {
    let mut all: Vec<_> = ticks
        .all_queued()
        .map(|t| {
            (
                t.trigger_tick,
                t.kind.0,
                [t.pos.x, t.pos.y, t.pos.z],
                t.priority as i8,
                t.sub_tick_order,
            )
        })
        .collect();
    all.sort_unstable();
    all
}
