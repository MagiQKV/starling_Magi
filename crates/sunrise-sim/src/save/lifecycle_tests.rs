use super::*;
use mod_api::Hooks;
use std::time::Duration;

fn record() -> NamedTag {
    NamedTag {
        name: "".into(),
        tag: Tag::compound([("marker", Tag::Int(3))]),
    }
}

fn open(dir: &Path) -> SaveDir {
    SaveDir::new(dir.to_path_buf(), LevelShape::OVERWORLD, None)
}

fn listing(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut out = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                out.push((entry.path(), meta.len(), meta.modified().unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn refused<T>(result: Result<T>) -> bool {
    result
        .err()
        .is_some_and(|error| error.downcast_ref::<SaveClosed>().is_some())
}

fn slow_sync(save: &SaveDir) {
    *save.writer.lock().unwrap() = Some(save.start_writer(
        |file| {
            std::thread::sleep(Duration::from_millis(150));
            file.sync_data()
        },
        RegionFile::sync_all,
    ));
}

#[test]
fn every_write_after_retire_is_refused_and_touches_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let save = open(dir.path());
    let data = dir.path().join("data/sunrise");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("attachments.dat"), b"not nbt").unwrap();
    fs::write(data.join("entity_metadata.dat"), b"not nbt").unwrap();
    save.write_records("region", vec![((0, 0), Some(record()))], true)
        .unwrap();
    save.retire().unwrap();
    let before = listing(dir.path());

    assert!(save.load_attachments().is_empty());
    assert_eq!(save.load_dragon_death_canceled(), (HashSet::new(), false));
    assert!(refused(
        save.save_attachments(&Default::default()).map(|_| ())
    ));
    assert!(refused(save.save_dragon_death_canceled(&HashSet::new())));
    assert!(refused(save.save_chunk_tickets(&HashSet::new(), &[])));
    assert!(refused(
        save.save_mod_tickets(&ModTickets::default(), |_| None)
    ));
    assert!(refused(save.flush()));
    assert!(refused(save.flush_later().map(|_| ())));
    assert!(refused(save.write_records(
        "region",
        vec![((1, 1), Some(record()))],
        false
    )));
    assert!(refused(save.save_entities(vec![(
        (0, 0),
        vec![Tag::compound([("id", Tag::Int(1))])]
    )])));

    assert_eq!(listing(dir.path()), before);
    assert_eq!(save.lifecycle.writers_started(), 1);
}

#[test]
fn a_write_admitted_before_retire_lands_before_retire_returns() {
    let dir = tempfile::tempdir().unwrap();
    let save = Arc::new(open(dir.path()));
    let ticket = save.admit().unwrap();
    let retiring = std::thread::spawn({
        let save = save.clone();
        move || save.retire()
    });
    while save.admit().is_ok() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!retiring.is_finished());

    let records = save.capture_records(
        Folder::Region,
        vec![((0, 0), Record::Tag(Arc::new(record())))],
    );
    save.queue_with(&ticket, Folder::Region, records, true)
        .unwrap();
    drop(ticket);
    retiring.join().unwrap().unwrap();

    drop(save);
    assert_eq!(
        open(dir.path()).read_record_raw("region", 0, 0),
        Some(record())
    );
}

#[test]
fn concurrent_retires_both_wait_for_the_busy_writer_and_its_queued_writes() {
    let dir = tempfile::tempdir().unwrap();
    let save = Arc::new(open(dir.path()));
    slow_sync(&save);
    for x in 0..3 {
        save.write_records("region", vec![((x * 32, 0), Some(record()))], false)
            .unwrap();
    }

    let retires: Vec<_> = (0..2)
        .map(|_| {
            let save = save.clone();
            std::thread::spawn(move || {
                let result = save.retire();
                (result.is_ok(), save.writes_finished().unwrap())
            })
        })
        .collect();
    for retire in retires {
        assert_eq!(retire.join().unwrap(), (true, true));
    }

    let save = Arc::into_inner(save).unwrap();
    drop(save);
    let disk = open(dir.path());
    for x in 0..3 {
        assert_eq!(disk.read_record_raw("region", x * 32, 0), Some(record()));
    }
}

#[test]
fn retire_never_starts_a_writer_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let save = open(dir.path());

    save.retire().unwrap();
    save.retire().unwrap();

    assert_eq!(save.lifecycle.writers_started(), 0);
}

#[derive(Default)]
struct RetireOnSave {
    save: Arc<Mutex<Option<Arc<SaveDir>>>>,
    retired: Arc<Mutex<Option<bool>>>,
}

#[mod_api::sunrise_mod]
impl Hooks for RetireOnSave {
    fn chunk_data_save(
        &self,
        _: &dyn mod_api::ChunkDiskHost,
        _: &mut mod_api::ChunkDataSaveEvent<'_>,
    ) {
        let Some(save) = self.save.lock().unwrap().clone() else {
            return;
        };
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(save.retire().is_ok());
        });
        let retired = receive.recv_timeout(Duration::from_secs(5));
        *self.retired.lock().unwrap() = Some(retired == Ok(true));
    }
}

#[test]
fn a_save_callback_that_retires_the_save_finishes_and_the_write_is_then_refused() {
    let (registry, biomes) = super::loot_tests::fixture();
    let registry: &'static BlockRegistry = Box::leak(Box::new(registry));
    let biomes = Arc::new(biomes);
    let dir = tempfile::tempdir().unwrap();
    let save = Arc::new(SaveDir::new(
        dir.path().to_path_buf(),
        LevelShape::OVERWORLD,
        Some(Default::default()),
    ));
    let slot = Arc::new(Mutex::new(Some(save.clone())));
    let retired = Arc::new(Mutex::new(None));
    let hook = RetireOnSave {
        save: slot.clone(),
        retired: retired.clone(),
    };
    let mods = vec![mod_api::ModEntry::new("retire_on_save", Box::new(hook))].into();
    mod_platform::testing::with_mods(mods, || {
        super::chunk_disk_tests::context(&save);
        let before = listing(dir.path());

        let saved = save.save_later(&[Arc::new(Chunk::empty(2, -3))], registry, &biomes);

        assert_eq!(*retired.lock().unwrap(), Some(true));
        assert!(refused(saved));
        assert_eq!(listing(dir.path()), before);
        assert_eq!(save.lifecycle.writers_started(), 0);
    });
    slot.lock().unwrap().take();
}

fn blocked_entity_record(save: &SaveDir) {
    fs::create_dir_all(save.region_path("entities", 0, 0)).unwrap();
    save.save_entities_later(vec![((0, 0), vec![Tag::compound([("id", Tag::Int(1))])])])
        .unwrap();
}

#[test]
fn a_record_that_fails_in_the_drain_fails_every_retire() {
    let dir = tempfile::tempdir().unwrap();
    let save = Arc::new(open(dir.path()));
    let (release, gate) = std::sync::mpsc::channel::<()>();
    *save.writer.lock().unwrap() = Some(save.start_writer(
        move |file| {
            let _ = gate.recv();
            file.sync_data()
        },
        RegionFile::sync_all,
    ));
    save.write_records("region", vec![((0, 0), Some(record()))], false)
        .unwrap();
    blocked_entity_record(&save);

    let retiring = std::thread::spawn({
        let save = save.clone();
        move || save.retire()
    });
    while !save.outstanding.is_draining() {
        std::thread::yield_now();
    }
    release.send(()).unwrap();
    let first = retiring.join().unwrap().unwrap_err();
    let second = save.retire().unwrap_err();

    assert!(first.to_string().contains("entities record [0, 0]"));
    assert_eq!(first.failures(), second.failures());
}

#[test]
fn a_record_that_failed_before_the_close_leaves_the_barrier_and_retire_succeeding() {
    let dir = tempfile::tempdir().unwrap();
    let save = open(dir.path());
    blocked_entity_record(&save);

    save.flush().unwrap();
    assert_eq!(save.record_save_failures(), 1);

    save.retire().unwrap();
}

#[test]
fn a_failed_close_is_stored_for_every_later_retire() {
    let dir = tempfile::tempdir().unwrap();
    let save = open(dir.path());
    save.write_records("region", vec![((0, 0), Some(record()))], true)
        .unwrap();
    save.outstanding
        .error
        .lock()
        .unwrap()
        .get_or_insert_with(|| "injected write failure".into());

    let first = save.retire().unwrap_err();
    let second = save.retire().unwrap_err();

    assert!(first.to_string().contains("injected write failure"));
    assert_eq!(first.failures(), second.failures());
}

#[test]
fn retire_closes_the_cached_regions_and_later_reads_neither_cache_nor_close_one() {
    use std::io::Write;

    let dir = tempfile::tempdir().unwrap();
    let save = open(dir.path());
    let path = save.region_path("region", 0, 0);
    let storage = save.region_storage(Folder::Region);
    storage.open_cached((0, 0), true).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&[1])
        .unwrap();
    assert_eq!(fs::metadata(&path).unwrap().len(), 1);

    save.retire().unwrap();

    assert_eq!(fs::metadata(&path).unwrap().len(), 4096);
    let after = listing(dir.path());
    for x in 0..MAX_OPEN_REGIONS as i32 + 8 {
        let region = storage.open_cached((x, 0), false).unwrap();
        assert_eq!(region.is_some(), x == 0);
    }
    assert!(save.regions.lock().unwrap().regions.is_empty());
    assert!(storage.open_cached((9, 9), true).is_err());
    assert_eq!(listing(dir.path()), after);
}

#[test]
fn retire_finishes_a_region_a_reader_still_holds() {
    use std::io::Write;

    let dir = tempfile::tempdir().unwrap();
    let save = open(dir.path());
    let path = save.region_path("region", 0, 0);
    let held = save
        .region_storage(Folder::Region)
        .open_cached((0, 0), true)
        .unwrap()
        .unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&[1])
        .unwrap();

    save.retire().unwrap();

    assert_eq!(fs::metadata(&path).unwrap().len(), 4096);
    drop(held);
}
