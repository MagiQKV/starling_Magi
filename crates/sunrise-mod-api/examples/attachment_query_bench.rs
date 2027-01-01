//! Production query/index benchmark. Run optimized, never as a timing assertion in CI:
//! cargo run -p sunrise-mod-api --profile fast --example attachment_query_bench
//! The host adapter supplies real attachment maps/indexes, not a second query engine.
use mod_api::{prelude::*, *};
use std::{
    hint::black_box,
    sync::{Arc, Mutex},
    time::Instant,
};
use sunrise_mod_runtime::attachments::{self as runtime, index::AttachmentIndex};
#[path = "attachment_query_bench/allocations.rs"]
mod allocations;
use allocations::measured;
const HOLDERS: u32 = 10_000;
const ROUNDS: u32 = 1000;
const VALUE_CODEC: AttachmentCodec<u32> = AttachmentCodec {
    encode: |value, _| Ok(Some([("n".into(), Tag::Int(*value as i32))].into())),
    decode: |saved, _| match saved.get_str("n") {
        Some(Tag::Int(value)) => Ok(*value as u32),
        _ => Err(AttachmentError::Decode),
    },
};
const VALUE_RAW_CODEC: runtime::AttachmentCodec<u32> = runtime::AttachmentCodec {
    encode: |value, _| Ok(Some([("n".into(), Tag::Int(*value as i32))].into())),
    decode: |saved, _| match saved.get_str("n") {
        Some(Tag::Int(value)) => Ok(*value as u32),
        _ => Err(AttachmentError::Decode),
    },
};
static VALUE_RAW: runtime::AttachmentType<u32> = runtime::AttachmentType {
    namespace: "bench",
    name: "value",
    default: || panic!("no defaults"),
    codec: Some(VALUE_RAW_CODEC),
    copy_on_death: false,
    sync_codec: None,
};
struct BenchKeys {
    value: AttachmentKey<u32>,
    vector: AttachmentKey<Vec<i32>>,
}
struct BenchMod(Arc<Mutex<Option<BenchKeys>>>);
impl Hooks for BenchMod {
    fn subscribed(&self) -> &'static [Option<HookId>] {
        &[]
    }
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let value = r
            .register_attachment_type(
                AttachmentDescriptor::new("bench:value", || panic!("no defaults"))
                    .serialize(VALUE_CODEC),
            )
            .unwrap();
        let vector = r
            .register_attachment_type(AttachmentDescriptor::new("bench:vector", || vec![0; 8]))
            .unwrap();
        *self.0.lock().unwrap() = Some(BenchKeys { value, vector });
    }
}
struct BenchHost {
    index: Arc<Mutex<AttachmentIndex<AttachmentHolder>>>,
    maps: Vec<Attachments>,
}
fn holder(id: u32) -> AttachmentHolder {
    let entity = EntityRef::new(
        WorldEpoch::new(1),
        EntityId::new(id + 1).unwrap(),
        Incarnation::ENTITY,
    );
    AttachmentHolder::Entity(entity)
}
impl BenchHost {
    fn new(cold: bool, indexed: bool, value: &AttachmentKey<u32>) -> Self {
        let mut host = Self {
            index: Default::default(),
            maps: Vec::with_capacity(HOLDERS as usize),
        };
        for id in 0..HOLDERS {
            let mut map = if cold {
                Attachments::from_nbt(
                    [(
                        "bench".into(),
                        Tag::Compound(
                            [(
                                "value".into(),
                                Tag::Compound(
                                    [(
                                        "value".into(),
                                        Tag::Compound([("n".into(), Tag::Int(id as i32))].into()),
                                    )]
                                    .into(),
                                ),
                            )]
                            .into(),
                        ),
                    )]
                    .into(),
                )
            } else {
                Attachments::default()
            };
            if indexed {
                map.bind_index(&host.index, holder(id));
            }
            host.maps.push(map);
            if !cold {
                value.set(&mut host, Holder::Entity(id + 1), id).unwrap();
            }
        }
        host
    }
    fn raw(&self) -> Arc<runtime::index::AttachmentSnapshot<AttachmentHolder>> {
        self.index.lock().unwrap().snapshot_named("bench", "value")
    }
}
impl Host for BenchHost {}
mod_api::impl_host_areas!(BenchHost, except(mod_state));
impl ModStateHost for BenchHost {
    fn attachment_query(
        &self,
        key: &AttachmentCaptureKey<'_>,
    ) -> Result<AttachmentBatch, AttachmentError> {
        let (namespace, name) = key.id();
        Ok(runtime::AttachmentBatch::new(
            self.index.lock().unwrap().snapshot_named(namespace, name),
        )
        .into())
    }
    fn attachment_read_scope(&self) -> Result<AttachmentReadScope<'_>, AttachmentRowError> {
        Ok(AttachmentReadScope::default())
    }
    fn attachments(&mut self) -> &mut dyn AttachmentStore {
        self
    }
}
impl ServerHost for BenchHost {}
mod_api::impl_server_host_areas!(BenchHost, except(mod_state));
impl ModStateServerHost for BenchHost {
    fn attachment_validate_write(
        &self,
        token: AttachmentWriteToken,
    ) -> Result<(), AttachmentRowError> {
        mod_api::__private::game::validate_attachment_write(&token, Some(&self.index))
    }
}
impl AttachmentHost for BenchHost {
    fn validate_attachment(
        &self,
        namespace: &str,
        name: &str,
        sync: bool,
    ) -> Result<(), AttachmentError> {
        let _ = (namespace, name, sync);
        Ok(())
    }
    fn attachments(
        &mut self,
        holder: Holder,
        _: AttachmentAccess,
    ) -> Result<&mut Attachments, AttachmentError> {
        let Holder::Entity(id) = holder else {
            return Err(AttachmentError::MissingHolder);
        };
        let index = id.checked_sub(1).ok_or(AttachmentError::MissingHolder)?;
        self.maps
            .get_mut(index as usize)
            .ok_or(AttachmentError::MissingHolder)
    }
}
fn contribution(holder: AttachmentHolder, value: &u32) -> u64 {
    let AttachmentHolder::Entity(entity) = holder else {
        unreachable!()
    };
    // Holders are numbered from 0 while wire ids start at 1.
    u64::from(entity.id().get() - 1) + u64::from(*value)
}
fn api(host: &dyn Host, value: &AttachmentKey<u32>) -> u64 {
    let scope = host.attachment_read_scope().unwrap();
    let query = host.query(value).unwrap();
    let mut rows = query.iter();
    std::iter::from_fn(|| rows.try_next().unwrap())
        .map(|row| {
            row.with_value(scope, |value| contribution(row.holder, value))
                .unwrap()
        })
        .sum()
}
fn raw(rows: &[runtime::index::AttachmentRow<AttachmentHolder>]) -> u64 {
    rows.iter()
        .map(|row| contribution(row.holder, row.entry.read(&VALUE_RAW).unwrap()))
        .sum()
}
fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}
fn timed(rounds: u32, mut f: impl FnMut() -> u64) -> f64 {
    let start = Instant::now();
    for _ in 0..rounds {
        black_box(f());
    }
    start.elapsed().as_secs_f64() * 1e6 / f64::from(rounds)
}
fn warm(host: &BenchHost, value: &AttachmentKey<u32>) -> f64 {
    let scope = host.attachment_read_scope().unwrap();
    let rows = host.raw();
    let batch = host.query(value).unwrap();
    assert_eq!(api(host, value), 99_990_000);
    assert_eq!(raw(&rows), 99_990_000);
    let (_, counts) = measured(|| black_box(api(host, value)));
    assert_eq!(counts.allocations, 0);
    println!("warm acquisition + traversal allocations: {counts:?}");
    let mut baseline = Vec::new();
    let mut query = Vec::new();
    let mut raw_only = Vec::new();
    let mut typed_only = Vec::new();
    for sample in 0..10 {
        let mut pair = [0.0; 2];
        for path in if sample % 2 == 0 { [0, 1] } else { [1, 0] } {
            pair[path] = if path == 0 {
                timed(ROUNDS, || raw(&black_box(host).raw()))
            } else {
                timed(ROUNDS, || api(black_box(host as &dyn Host), value))
            };
        }
        let r = timed(ROUNDS, || raw(black_box(&rows)));
        let t = timed(ROUNDS, || {
            let mut rows = batch.iter();
            std::iter::from_fn(|| rows.try_next().unwrap())
                .map(|row| {
                    row.with_value(scope, |value| contribution(row.holder, value))
                        .unwrap()
                })
                .sum()
        });
        if sample != 0 {
            baseline.push(pair[0]);
            query.push(pair[1]);
            raw_only.push(r);
            typed_only.push(t);
        }
    }
    let baseline = median(baseline);
    let query = median(query);
    let overhead = (query / baseline - 1.0) * 100.0;
    println!(
        "warm acquisition + traversal, us/10,000: raw={baseline:.3}, host.query={query:.3}, overhead={overhead:.2}%"
    );
    let raw_only = median(raw_only);
    let typed_only = median(typed_only);
    let traversal_overhead = (typed_only / raw_only - 1.0) * 100.0;
    println!(
        "warm traversal only, us/10,000: raw={raw_only:.3}, typed={typed_only:.3}, overhead={traversal_overhead:.2}%"
    );
    overhead.max(traversal_overhead)
}
fn cold(value: &AttachmentKey<u32>) {
    for limit in [1000, HOLDERS as usize] {
        let mut lazy = Vec::new();
        let mut eager = Vec::new();
        for _ in 0..9 {
            let host = BenchHost::new(true, true, value);
            let scope = host.attachment_read_scope().unwrap();
            let start = Instant::now();
            let (sum, counts) = measured(|| {
                let query = host.query(value).unwrap();
                let mut rows = query.iter();
                std::iter::from_fn(|| rows.try_next().unwrap())
                    .take(limit)
                    .map(|row| {
                        row.with_value(scope, |value| contribution(row.holder, value))
                            .unwrap()
                    })
                    .sum::<u64>()
            });
            lazy.push(start.elapsed().as_secs_f64() * 1e6);
            assert_eq!(sum, (limit * (limit - 1)) as u64);
            let host = BenchHost::new(true, true, value);
            let start = Instant::now();
            let (_, eager_counts) = measured(|| {
                // Eager policy measured using the very same production decode path.
                let batch = host.query(value).unwrap();
                let scope = host.attachment_read_scope().unwrap();
                let mut rows = batch.iter();
                while let Some(row) = rows.try_next().unwrap() {
                    black_box(row.with_value(scope, |value| *value).unwrap());
                }
                let mut rows = batch.iter();
                black_box(
                    std::iter::from_fn(|| rows.try_next().unwrap())
                        .take(limit)
                        .map(|row| u64::from(row.with_value(scope, |value| *value).unwrap()))
                        .sum::<u64>(),
                );
            });
            eager.push(start.elapsed().as_secs_f64() * 1e6);
            if lazy.len() == 1 {
                println!("cold {limit} rows allocations: lazy={counts:?}, eager={eager_counts:?}");
            }
        }
        println!(
            "cold {limit} rows, us: lazy={:.3}, eager={:.3}",
            median(lazy),
            median(eager)
        );
    }
}
fn cow(host: &mut BenchHost, value: &AttachmentKey<u32>) {
    let mut pinned = Vec::new();
    let mut unpinned = Vec::new();
    for _ in 0..9 {
        let batch = host.query_mut(value).unwrap();
        let row = batch.iter().try_next().unwrap().unwrap();
        let start = Instant::now();
        let (_, counts) = measured(|| row.set(host, 123).unwrap());
        pinned.push(start.elapsed().as_secs_f64() * 1e6);
        if pinned.len() == 1 {
            println!("first row.set with pinned snapshot allocations: {counts:?}");
        }
        drop(batch);
        let start = Instant::now();
        let (_, ordinary_counts) = measured(|| value.set(host, Holder::Entity(0), 123).unwrap());
        if unpinned.is_empty() {
            println!("unpinned ordinary set allocations: {ordinary_counts:?}");
        }
        unpinned.push(start.elapsed().as_secs_f64() * 1e6);
    }
    println!(
        "first write, us: pinned row.set={:.3}, unpinned ordinary set={:.3}",
        median(pinned),
        median(unpinned)
    );
}
fn map_probes(keys: &BenchKeys) {
    let mut host = BenchHost::new(false, false, &keys.value);
    for (label, operation) in [("get", 0), ("set", 1)] {
        let (_, counts) = measured(|| {
            for _ in 0..100_000 {
                if operation == 0 {
                    black_box(
                        keys.value
                            .get(&mut host, Holder::Entity(0), Clone::clone)
                            .unwrap(),
                    );
                } else {
                    keys.value
                        .set(&mut host, Holder::Entity(0), black_box(42))
                        .unwrap();
                }
            }
        });
        println!("map {label}, 100,000 operations: {counts:?}");
        let start = Instant::now();
        for _ in 0..100_000 {
            if operation == 0 {
                black_box(
                    keys.value
                        .get(&mut host, Holder::Entity(0), Clone::clone)
                        .unwrap(),
                );
            } else {
                keys.value
                    .set(&mut host, Holder::Entity(0), black_box(42))
                    .unwrap();
            }
        }
        println!(
            "map {label}: {:.2} ns/op",
            start.elapsed().as_nanos() as f64 / 100_000.0
        );
    }
    keys.vector
        .set(&mut host, Holder::Entity(0), vec![0; 8])
        .unwrap();
    let start = Instant::now();
    let (_, counts) = measured(|| {
        for _ in 0..100_000 {
            let mut value = keys
                .vector
                .get(&mut host, Holder::Entity(0), Clone::clone)
                .unwrap();
            value[0] += 1;
            keys.vector
                .set(&mut host, Holder::Entity(0), value)
                .unwrap();
        }
    });
    println!(
        "map vec8 read-modify-write: {:.2} ns/op; {counts:?}",
        start.elapsed().as_nanos() as f64 / 100_000.0
    );
}
fn main() {
    let keys = Arc::new(Mutex::new(None));
    let mods = [ModEntry::new(
        "bench",
        Box::new(BenchMod(Arc::clone(&keys))),
    )];
    let schema = mod_api::__private::RuleSchema {
        category: &|_| false,
        position: &|_| None,
        rule_count: 0,
    };
    mod_api::__private::install_parts(&mods, &schema, |_| false).unwrap();
    let keys = keys.lock().unwrap().take().unwrap();
    map_probes(&keys);
    if std::env::var_os("ATTACHMENT_MAP_ONLY").is_some() {
        return;
    }
    if cfg!(debug_assertions) {
        eprintln!("run with --profile fast or --release");
        std::process::exit(2);
    }
    println!(
        "10,000 holders, production index/maps and dyn Host facade; profile={}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "optimized"
        }
    );
    let (unindexed, without_index) = measured(|| BenchHost::new(false, false, &keys.value));
    drop(unindexed);
    let (mut host, memory) = measured(|| BenchHost::new(false, true, &keys.value));
    println!(
        "maps + index + decoded serialized u32 entries requested live bytes: {}",
        memory.live
    );
    println!(
        "incremental residency/index requested live bytes: {}",
        memory.live - without_index.live
    );
    let overhead = warm(&host, &keys.value);
    cold(&keys.value);
    cow(&mut host, &keys.value);
    let before = host.raw();
    let (_, idle) = measured(|| {
        for _ in 0..10_000 {
            black_box(&host);
        }
    });
    assert_eq!(idle.allocations, 0);
    assert!(Arc::ptr_eq(&before, &host.raw()));
    println!("idle runtime maintenance control (not Game ticks): {idle:?}; bucket unchanged");
    println!("policy: retain lazy decoding; partial consumers must not decode unused rows");
    assert!(
        overhead <= 20.0,
        "warm overhead exceeds approximately 20% gate: {overhead:.2}%"
    );
}
