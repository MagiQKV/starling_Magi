//! End-to-end proof for #5085: save-time attachment codecs run on the server thread with
//! read-only registry contexts, `set` marks holders dirty without encoding, `Ok(None)` omits and
//! prunes keys, save-time failures log at error level naming mod/attachment/holder and skip only
//! that key, pre-change envelopes load unchanged, `AttachmentSyncCodec` observes `initial`, and
//! clients decode synced attachments through their own registry `CodecContext`.
use mod_api::{
    AttachmentAccess, AttachmentCodec, AttachmentDescriptor, AttachmentError, AttachmentKey,
    AttachmentSyncCodec, BlockState, CodecContext, Compound, Host, HostTransaction, Identifier,
    ItemKey, Tag,
};
use std::sync::{
    Arc, Mutex, Once,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::thread::ThreadId;
use sunrise_gameplay::game::native_entity_refs::tests::{run_fresh_cases, with_game};
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::side_ops::modapi::ModapiSideGameExt as _;
use sunrise_gameplay_common::world_biomes;
use sunrise_level::chunk::Chunk;
use sunrise_mod_runtime::attachments::{Attachments, Holder};
use sunrise_sim::save::ChunkExtras;

const SERVER_TEST_NAME: &str = "cut_layout::game::server_side::attachment_sync::codec_context_tests::save_time_attachment_codecs_encode_on_server_thread_with_registry_context_and_reload";
const STAIRS_STATE: &str =
    "minecraft:oak_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]";
const DIAMOND_ID: &str = "minecraft:diamond";
const PLAINS_ID: &str = "minecraft:plains";
const BIOME_REG: &str = "minecraft:worldgen/biome";

static CAPTURED_LOGS: Mutex<Vec<(log::Level, String)>> = Mutex::new(Vec::new());
static LOGGER_ONCE: Once = Once::new();

struct TestLogger;
impl log::Log for TestLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        CAPTURED_LOGS
            .lock()
            .unwrap()
            .push((record.level(), record.args().to_string()));
    }
    fn flush(&self) {}
}

fn install_log_capture() {
    static LOGGER: TestLogger = TestLogger;
    LOGGER_ONCE.call_once(|| {
        let _ = log::set_logger(&LOGGER);
        log::set_max_level(log::LevelFilter::Warn);
    });
    CAPTURED_LOGS.lock().unwrap().clear();
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RegData {
    block: Option<BlockState>,
    item: Option<ItemKey>,
    biome_ok: bool,
}

static ENCODE_CALLS: AtomicUsize = AtomicUsize::new(0);
static ENCODE_THREADS: Mutex<Vec<ThreadId>> = Mutex::new(Vec::new());
static FAIL_ENCODE: AtomicBool = AtomicBool::new(false);
static SYNC_EVENTS: Mutex<Vec<(bool, bool, bool, bool)>> = Mutex::new(Vec::new());

const REG_CODEC: AttachmentCodec<RegData> = AttachmentCodec {
    encode: |value, ctx| {
        ENCODE_CALLS.fetch_add(1, Ordering::SeqCst);
        ENCODE_THREADS
            .lock()
            .unwrap()
            .push(std::thread::current().id());
        let block = value
            .block
            .and_then(|state| ctx.block_state_string(state))
            .ok_or(AttachmentError::Encode)?;
        let item = value
            .item
            .and_then(|key| ctx.item_key_id(key))
            .ok_or(AttachmentError::Encode)?;
        let biome = ctx
            .registry_entry(BIOME_REG, PLAINS_ID)
            .ok_or(AttachmentError::Encode)?;
        Ok(Some(Compound::from([
            ("block".into(), Tag::String(block.as_str().into())),
            ("item".into(), Tag::String(item.into())),
            (
                "biome".into(),
                Tag::String(biome.id.to_string().as_str().into()),
            ),
        ])))
    },
    decode: |tag, ctx| {
        let Some(Tag::String(block)) = tag.get_str("block") else {
            return Err(AttachmentError::Decode);
        };
        let Some(Tag::String(item)) = tag.get_str("item") else {
            return Err(AttachmentError::Decode);
        };
        let Some(Tag::String(biome)) = tag.get_str("biome") else {
            return Err(AttachmentError::Decode);
        };
        let block = ctx
            .block_state_id(&block.to_string_lossy())
            .ok_or(AttachmentError::Decode)?;
        let stone = ctx.block_state_id("stone").ok_or(AttachmentError::Decode)?;
        if ctx.block_state_string(stone).as_deref() != Some("minecraft:stone") {
            return Err(AttachmentError::Decode);
        }
        let slab = ctx
            .block_state_id("oak_slab[waterlogged=true, type=top]")
            .ok_or(AttachmentError::Decode)?;
        if ctx.block_state_string(slab).as_deref()
            != Some("minecraft:oak_slab[type=top,waterlogged=true]")
        {
            return Err(AttachmentError::Decode);
        }
        for invalid in [
            "",
            "minecraft:stone{foo:1}",
            "minecraft:oak_slab[type=top,type=bottom]",
            "minecraft:oak_slab[unknown=true]",
            "minecraft:oak_slab[type=side]",
            "minecraft:oak_slab[type=top",
            "minecraft:oak_slab[type]",
            "minecraft:oak_slab[type=top]extra",
        ] {
            if ctx.block_state_id(invalid).is_some() {
                return Err(AttachmentError::Decode);
            }
        }
        let item_ident =
            Identifier::parse(&item.to_string_lossy()).map_err(|_| AttachmentError::Decode)?;
        let item = ctx.item_key(&item_ident).ok_or(AttachmentError::Decode)?;
        let biome_ok = ctx
            .registry_entry(BIOME_REG, &biome.to_string_lossy())
            .is_some_and(|entry| entry.id.to_string() == PLAINS_ID);
        Ok(RegData {
            block: Some(block),
            item: Some(item),
            biome_ok,
        })
    },
};

const OPTIONAL_DISK_CODEC: AttachmentCodec<i32> = AttachmentCodec {
    encode: |n, _| {
        if *n == 0 {
            Ok(None)
        } else {
            Ok(Some(Compound::from([("n".into(), Tag::Int(*n))])))
        }
    },
    decode: |tag, _| match tag.get_str("n") {
        Some(Tag::Int(n)) => Ok(*n),
        _ => Err(AttachmentError::Decode),
    },
};

const OPTIONAL_SYNC_CODEC: AttachmentSyncCodec<i32> = AttachmentSyncCodec {
    encode: |n, ctx, initial| {
        let block_ok = ctx.block_state_id(STAIRS_STATE).is_some();
        let item_ok = Identifier::parse(DIAMOND_ID)
            .ok()
            .and_then(|id| ctx.item_key(&id))
            .is_some();
        let biome_ok = ctx.registry_entry(BIOME_REG, PLAINS_ID).is_some();
        SYNC_EVENTS
            .lock()
            .unwrap()
            .push((initial, block_ok, item_ok, biome_ok));
        if !initial && *n == 0 {
            return Ok(None);
        }
        Ok(Some(Compound::from([
            ("n".into(), Tag::Int(*n)),
            ("init".into(), Tag::Byte(i8::from(initial))),
        ])))
    },
    decode: |tag, _| match tag.get_str("n") {
        Some(Tag::Int(n)) => Ok(*n),
        _ => Err(AttachmentError::Decode),
    },
};

const FAILING_CODEC: AttachmentCodec<i32> = AttachmentCodec {
    encode: |n, _| {
        if FAIL_ENCODE.load(Ordering::SeqCst) {
            return Err(AttachmentError::Encode);
        }
        Ok(Some(Compound::from([("n".into(), Tag::Int(*n))])))
    },
    decode: |tag, _| match tag.get_str("n") {
        Some(Tag::Int(n)) => Ok(*n),
        _ => Err(AttachmentError::Decode),
    },
};

const SIBLING_CODEC: AttachmentCodec<i32> = AttachmentCodec {
    encode: |n, _| Ok(Some(Compound::from([("n".into(), Tag::Int(*n))]))),
    decode: |tag, _| match tag.get_str("n") {
        Some(Tag::Int(n)) => Ok(*n),
        _ => Err(AttachmentError::Decode),
    },
};

#[derive(Clone)]
struct ServerKeys {
    reg: AttachmentKey<RegData>,
    optional: AttachmentKey<i32>,
    failing: AttachmentKey<i32>,
    sibling: AttachmentKey<i32>,
}

struct ServerCodecMod(Arc<Mutex<Option<ServerKeys>>>);

#[mod_api::__subscriptions]
impl mod_api::Hooks for ServerCodecMod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let reg = r
            .register_attachment_type(
                AttachmentDescriptor::new("codec_e2e:reg_data", RegData::default)
                    .serialize(REG_CODEC),
            )
            .unwrap();
        let optional = r
            .register_attachment_type(
                AttachmentDescriptor::new("codec_e2e:optional", || 0i32)
                    .serialize(OPTIONAL_DISK_CODEC)
                    .sync(OPTIONAL_SYNC_CODEC),
            )
            .unwrap();
        let failing = r
            .register_attachment_type(
                AttachmentDescriptor::new("codec_e2e:failing", || 0i32).serialize(FAILING_CODEC),
            )
            .unwrap();
        let sibling = r
            .register_attachment_type(
                AttachmentDescriptor::new("codec_e2e:sibling", || 0i32).serialize(SIBLING_CODEC),
            )
            .unwrap();
        *self.0.lock().unwrap() = Some(ServerKeys {
            reg,
            optional,
            failing,
            sibling,
        });
    }
}

#[test]
#[ignore = "daily"]
fn save_time_attachment_codecs_encode_on_server_thread_with_registry_context_and_reload() {
    if run_fresh_cases(
        SERVER_TEST_NAME,
        "SUNRISE_ATTACHMENT_CODEC_E2E_CHILD",
        &["run"],
    ) {
        return;
    }
    install_log_capture();
    let keys_slot = Arc::new(Mutex::new(None));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "codec_e2e",
        Box::new(ServerCodecMod(keys_slot.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let keys = keys_slot.lock().unwrap().clone().expect("mod registered");
                game.options.dedicated = Some(Vec::new());
                game.native_level_opened(lp, Dim::Overworld);
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common.lv.world.modified.clear();

                assert!(CodecContext::empty().block_state_id("stone").is_none());
                let (stairs, stone, diamond) = {
                    let host: &dyn Host =
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp };
                    (
                        host.block_state_id(STAIRS_STATE).expect("oak stairs"),
                        host.block_state_id("minecraft:stone").expect("stone"),
                        host.item_key(&Identifier::parse(DIAMOND_ID).unwrap())
                            .expect("diamond"),
                    )
                };
                let expected = RegData {
                    block: Some(stairs),
                    item: Some(diamond),
                    biome_ok: true,
                };

                // 1. `set` marks the chunk dirty without invoking `encode`.
                ENCODE_CALLS.store(0, Ordering::SeqCst);
                ENCODE_THREADS.lock().unwrap().clear();
                keys.reg
                    .set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        expected.clone(),
                    )
                    .unwrap();
                assert_eq!(
                    ENCODE_CALLS.load(Ordering::SeqCst),
                    0,
                    "set must not encode"
                );
                assert!(
                    lp.common.lv.world.modified.contains(&(0, 0)),
                    "set must mark chunk holder dirty"
                );

                // 2. Rolled-back transaction never invokes `encode` and restores prior value.
                let aborted: Result<(), mod_api::TransactionError<()>> =
                    (&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }
                        as &mut dyn mod_api::ServerHost)
                        .transaction(|host, _| {
                            keys.reg
                                .set(
                                    host,
                                    Holder::Chunk([0, 0]),
                                    RegData {
                                        block: Some(stone),
                                        item: Some(diamond),
                                        biome_ok: false,
                                    },
                                )
                                .unwrap();
                            Err(())
                        });
                assert_eq!(aborted, Err(mod_api::TransactionError::Aborted(())));
                assert_eq!(
                    ENCODE_CALLS.load(Ordering::SeqCst),
                    0,
                    "rolled-back transaction must not encode"
                );
                assert_eq!(
                    keys.reg.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        |v| v.cloned()
                    ),
                    Ok(Some(expected.clone()))
                );

                // 3. Save runs `encode` on the server thread (never sunrise-region-writer) and reloads cleanly.
                keys.optional
                    .set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        5,
                    )
                    .unwrap();
                keys.failing
                    .set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        11,
                    )
                    .unwrap();
                keys.sibling
                    .set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        22,
                    )
                    .unwrap();
                let server_thread = std::thread::current().id();
                game.save_level(lp, true).unwrap();
                assert_eq!(ENCODE_CALLS.load(Ordering::SeqCst), 1);
                assert_eq!(*ENCODE_THREADS.lock().unwrap(), vec![server_thread]);

                lp.common.lv.world.chunks.remove(&(0, 0));
                let reloaded = lp
                    .lv
                    .save
                    .0
                    .load(0, 0, game.pack.assets.registry, world_biomes!(game))
                    .expect("reloaded chunk (0, 0)");
                lp.common.lv.world.chunks.insert((0, 0), Arc::new(reloaded));
                assert_eq!(
                    keys.reg.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        |v| v.cloned()
                    ),
                    Ok(Some(expected.clone())),
                    "registry-backed attachment round-trips across save and reload"
                );
                assert_eq!(
                    keys.optional.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        |v| v.copied()
                    ),
                    Ok(Some(5))
                );
                assert_eq!(
                    keys.failing.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        |v| v.copied()
                    ),
                    Ok(Some(11))
                );
                assert_eq!(
                    keys.sibling.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        |v| v.copied()
                    ),
                    Ok(Some(22))
                );

                // 4. `Ok(None)` omits and prunes the previously saved key at save time.
                keys.optional
                    .set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        0,
                    )
                    .unwrap();
                game.save_level(lp, true).unwrap();
                lp.common.lv.world.chunks.remove(&(0, 0));
                let pruned = lp
                    .lv
                    .save
                    .0
                    .load(0, 0, game.pack.assets.registry, world_biomes!(game))
                    .expect("reloaded pruned chunk");
                lp.common.lv.world.chunks.insert((0, 0), Arc::new(pruned));
                assert_eq!(
                    keys.optional.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        |v| v.copied()
                    ),
                    Ok(None),
                    "Ok(None) must remove previously saved attachment key"
                );

                // 5. Save-time failure logs at error level naming real mod owner, attachment, and
                // holder; skips only that key (no last-good fallback); keeps siblings and chunk.
                FAIL_ENCODE.store(true, Ordering::SeqCst);
                keys.sibling
                    .set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        33,
                    )
                    .unwrap();
                // Touch `failing` so it is decoded in memory (save-time codec runs).
                assert_eq!(
                    keys.failing.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        |v| v.copied()
                    ),
                    Ok(Some(11))
                );
                CAPTURED_LOGS.lock().unwrap().clear();
                game.save_level(lp, true).unwrap();
                let logs = CAPTURED_LOGS.lock().unwrap().clone();
                assert!(
                    logs.iter().any(|(level, msg)| {
                        *level == log::Level::Error
                            && msg.contains("codec_e2e")
                            && msg.contains("failing")
                            && msg.contains("Chunk([0, 0])")
                    }),
                    "missing error log naming mod, attachment, and holder: {logs:?}"
                );
                lp.common.lv.world.chunks.remove(&(0, 0));
                let after_fail = lp
                    .lv
                    .save
                    .0
                    .load(0, 0, game.pack.assets.registry, world_biomes!(game))
                    .expect("reloaded chunk after encode failure");
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(after_fail));
                assert_eq!(
                    keys.failing.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        |v| v.copied()
                    ),
                    Ok(None),
                    "failing key skipped without last-good fallback"
                );
                assert_eq!(
                    keys.sibling.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        |v| v.copied()
                    ),
                    Ok(Some(33)),
                    "sibling key still saved"
                );
                assert_eq!(
                    keys.reg.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([0, 0]),
                        |v| v.cloned()
                    ),
                    Ok(Some(expected.clone())),
                    "other attachment on same chunk still saved"
                );

                // 6. `AttachmentSyncCodec` receives registry context and `initial` (true on initial
                // snapshot, false on incremental update & `sync_data`), and `Ok(None)` skips sending.
                SYNC_EVENTS.lock().unwrap().clear();
                keys.optional
                    .set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Level,
                        0,
                    )
                    .unwrap();
                let snapshot = game.attachment_snapshot(lp, Holder::Level);
                assert_eq!(snapshot.len(), 1);
                assert_eq!(
                    snapshot[0].changes[0]
                        .value
                        .as_ref()
                        .and_then(|c| c.get_str("init")),
                    Some(&Tag::Byte(1))
                );
                assert_eq!(*SYNC_EVENTS.lock().unwrap(), vec![(true, true, true, true)]);

                // `attachment_snapshot` reads `entries` without draining `ordered`; discard the
                // earlier `set(0)` incremental update so the next sub-case tests `sync_data` alone.
                game.attachment_map_quiet(lp, Holder::Level, AttachmentAccess::Existing)
                    .unwrap()
                    .discard_sync_changes();
                SYNC_EVENTS.lock().unwrap().clear();
                keys.optional
                    .sync_data(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Level,
                    )
                    .unwrap();
                let codec_ctx = game.side_attachment_codec_context(lp);
                let skipped = game
                    .attachment_map_quiet(lp, Holder::Level, AttachmentAccess::Existing)
                    .unwrap()
                    .take_sync_changes(sunrise_sim::lan::entity::project_attachment_sync(
                        Holder::Level,
                        codec_ctx.clone(),
                        false,
                    ));
                assert!(
                    skipped.is_empty(),
                    "Ok(None) on incremental sync must skip sending"
                );
                assert_eq!(
                    *SYNC_EVENTS.lock().unwrap(),
                    vec![(false, true, true, true)]
                );

                SYNC_EVENTS.lock().unwrap().clear();
                keys.optional
                    .set(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Level,
                        7,
                    )
                    .unwrap();
                let delta = game
                    .attachment_map_quiet(lp, Holder::Level, AttachmentAccess::Existing)
                    .unwrap()
                    .take_sync_changes(sunrise_sim::lan::entity::project_attachment_sync(
                        Holder::Level,
                        codec_ctx,
                        false,
                    ));
                assert_eq!(delta.len(), 1);
                assert_eq!(
                    delta[0].value.as_ref().and_then(|c| c.get_str("n")),
                    Some(&Tag::Int(7))
                );
                assert_eq!(
                    delta[0].value.as_ref().and_then(|c| c.get_str("init")),
                    Some(&Tag::Byte(0))
                );
                assert_eq!(
                    *SYNC_EVENTS.lock().unwrap(),
                    vec![(false, true, true, true)]
                );

                // 7. Literal pre-#5085 on-disk attachment envelope decodes via `CodecContext`.
                let pre_5085_nbt = Compound::from([(
                    "codec_e2e".into(),
                    Tag::Compound(Compound::from([(
                        "reg_data".into(),
                        Tag::Compound(Compound::from([(
                            "value".into(),
                            Tag::Compound(Compound::from([
                                ("block".into(), Tag::String(STAIRS_STATE.into())),
                                ("item".into(), Tag::String(DIAMOND_ID.into())),
                                ("biome".into(), Tag::String(PLAINS_ID.into())),
                            ])),
                        )])),
                    )])),
                )]);
                let mut legacy_chunk = Chunk::empty(1, 0);
                legacy_chunk.saved = Some(Arc::new(ChunkExtras {
                    attachments: Attachments::from_nbt(pre_5085_nbt),
                    ..Default::default()
                }));
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((1, 0), Arc::new(legacy_chunk));
                assert_eq!(
                    keys.reg.get_existing(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        Holder::Chunk([1, 0]),
                        |v| v.cloned()
                    ),
                    Ok(Some(expected)),
                    "pre-#5085 on-disk compound loads unchanged through CodecContext"
                );
            });
        });
    });
}

#[cfg(feature = "client")]
mod client_decode_tests {
    use super::*;
    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use mod_api::AttachmentQueries;
    use sunrise_client_gameplay::game::client_side::remote_client::session_state::RemoteDimensionEntry;
    use sunrise_mod_runtime::attachments::AttachmentSync;
    use sunrise_protocol::attachment_sync::Message;
    use sunrise_protocol::packets::configuration::{RegistryData, RegistryEntry};

    const CLIENT_TEST_NAME: &str = "cut_layout::game::server_side::attachment_sync::codec_context_tests::client_decode_tests::client_decode_context_resolves_builtin_and_synced_registries_for_synced_attachments";

    const CLIENT_SYNC_CODEC: AttachmentSyncCodec<RegData> = AttachmentSyncCodec {
        encode: |value, ctx, _| (REG_CODEC.encode)(value, ctx),
        decode: |tag, ctx| (REG_CODEC.decode)(tag, ctx),
    };

    struct ClientCodecMod(Arc<Mutex<Option<AttachmentKey<RegData>>>>);

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ClientCodecMod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            let key = r
                .register_attachment_type(
                    AttachmentDescriptor::new("codec_client:synced", RegData::default)
                        .sync(CLIENT_SYNC_CODEC),
                )
                .unwrap();
            *self.0.lock().unwrap() = Some(key);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn client_decode_context_resolves_builtin_and_synced_registries_for_synced_attachments() {
        if run_fresh_cases(
            CLIENT_TEST_NAME,
            "SUNRISE_ATTACHMENT_CODEC_CLIENT_CHILD",
            &["run"],
        ) {
            return;
        }
        let key_slot = Arc::new(Mutex::new(None));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "codec_client",
            Box::new(ClientCodecMod(key_slot.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let key = key_slot
                        .lock()
                        .unwrap()
                        .clone()
                        .expect("ClientCodecMod registered");
                    let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, pipe, "CodecClient").unwrap();
                    let spawn = sunrise_protocol::packets::play::SpawnInfo {
                        dimension_type: 0,
                        dimension: "minecraft:overworld".into(),
                        seed: 0,
                        game_type: 1,
                        previous_game_type: None,
                        debug: false,
                        flat: true,
                        last_death: None,
                        portal_cooldown: 0,
                        sea_level: 63,
                    };
                    game.enter_remote_dimension(
                        lp,
                        &spawn,
                        RemoteDimensionEntry::Login,
                        sunrise_client_render::level_loading::Reason::Other,
                    );
                    {
                        let remote = game.client.remote.as_mut().unwrap();
                        remote.logged_in = true;
                        Arc::make_mut(&mut remote.registries).add(RegistryData {
                            registry: BIOME_REG.into(),
                            entries: vec![RegistryEntry {
                                id: PLAINS_ID.into(),
                                data: None,
                            }],
                        });
                    }

                    game.remote_attachment_sync(
                        lp,
                        Message {
                            holder: Holder::Level,
                            replace: true,
                            changes: vec![AttachmentSync {
                                namespace: "codec_client".into(),
                                name: "synced".into(),
                                value: Some(Compound::from([
                                    ("block".into(), Tag::String(STAIRS_STATE.into())),
                                    ("item".into(), Tag::String(DIAMOND_ID.into())),
                                    ("biome".into(), Tag::String(PLAINS_ID.into())),
                                ])),
                            }],
                        },
                    );

                    let expected = {
                        let host: &dyn Host =
                            &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: game,
                                lp: &*lp,
                            };
                        RegData {
                            block: Some(host.block_state_id(STAIRS_STATE).expect("oak stairs")),
                            item: Some(
                                host.item_key(&Identifier::parse(DIAMOND_ID).unwrap())
                                    .expect("diamond"),
                            ),
                            biome_ok: true,
                        }
                    };

                    // 1. Direct query capture decodes with the client's `CodecContext`.
                    {
                        let host: &dyn Host =
                            &sunrise_client_gameplay::game::client_side::ClientAtRef {
                                g: game,
                                lp: &*lp,
                            };
                        let batch = AttachmentQueries::capture(host, &key).unwrap();
                        let query = batch.query(&key).unwrap();
                        let scope = host.attachment_read_scope().unwrap();
                        let mut iter = query.iter();
                        let rows: Vec<RegData> = std::iter::from_fn(|| iter.try_next().unwrap())
                            .map(|row| row.with_value(scope, Clone::clone).unwrap())
                            .collect();
                        assert_eq!(rows, vec![expected.clone()]);
                    }

                    // 2. Deliver a fresh raw replica and prove direct `AttachmentKey::get_existing`
                    // on `ClientGame` also decodes using the client's `CodecContext`.
                    game.remote_attachment_sync(
                        lp,
                        Message {
                            holder: Holder::Level,
                            replace: true,
                            changes: vec![AttachmentSync {
                                namespace: "codec_client".into(),
                                name: "synced".into(),
                                value: Some(Compound::from([
                                    ("block".into(), Tag::String(STAIRS_STATE.into())),
                                    ("item".into(), Tag::String(DIAMOND_ID.into())),
                                    ("biome".into(), Tag::String(PLAINS_ID.into())),
                                ])),
                            }],
                        },
                    );
                    let host: &mut dyn Host =
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                    assert_eq!(
                        key.get_existing(host, Holder::Level, |v| v.cloned()),
                        Ok(Some(expected))
                    );
                });
            });
        });
    }
}
