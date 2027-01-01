use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError};
use sunrise_sim::lan::playerdata::Autosaves;
use sunrise_sim::save::ownership_log::{SharedOwnership, WorldOwnership};
use sunrise_sim::save::root::{Retirement, RootHandle};
use sunrise_sim::save::{SaveDir, SessionLock};

/// Everything that must retire before a world's lock may go. Moved as one value; never split.
pub(in crate::game) struct SessionBundle {
    writer: Autosaves,
    saves: Vec<Arc<SaveDir>>,
    root: RootHandle,
    ownership: SharedOwnership,
    #[allow(dead_code)]
    lock: SessionLock,
}

/// Bundles whose retirement failed: their locks stay held until the process exits.
static QUARANTINED: Mutex<Vec<SessionBundle>> = Mutex::new(Vec::new());

/// What the retirement of a world's bundle could not finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionError(Vec<String>);

/// No world is open in the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionClosed;

impl SessionError {
    pub fn failures(&self) -> &[String] {
        &self.0
    }
}

impl From<Vec<String>> for SessionError {
    fn from(failures: Vec<String>) -> Self {
        Self(failures)
    }
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join("; "))
    }
}

impl std::error::Error for SessionError {}

impl std::fmt::Display for SessionClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no world is open")
    }
}

impl std::error::Error for SessionClosed {}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic without a message".to_owned())
}

/// Retires one save under `catch_unwind` and reads what its close recorded.
fn retire_one(save: &SaveDir) -> std::result::Result<(), String> {
    let unwound = catch_unwind(AssertUnwindSafe(|| save.retire())).err();
    match (save.retirement(), unwound) {
        (Retirement::Retired(Ok(())), None) => Ok(()),
        (Retirement::Retired(Err(failed)), _) => Err(failed.to_string()),
        (_, Some(payload)) => Err(format!(
            "retiring a save panicked: {}",
            panic_text(payload.as_ref())
        )),
        (Retirement::Open | Retirement::Retiring, None) => {
            Err("a save did not finish retiring".to_owned())
        }
    }
}

impl SessionBundle {
    /// Opens the world's ownership log under `lock`; a commit it cannot decide refuses the world before any storage is visible.
    fn open(lock: SessionLock) -> std::io::Result<Self> {
        let mut ownership = WorldOwnership::open(lock.world())?;
        let undecided: Vec<String> = ownership
            .reconcile_open()
            .into_iter()
            .filter_map(|(id, result)| {
                result
                    .err()
                    .map(|error| format!("commit {}: {error}", id.0))
            })
            .collect();
        if !undecided.is_empty() {
            return Err(std::io::Error::other(format!(
                "the world's ownership log has undecided commits: {}",
                undecided.join("; ")
            )));
        }
        let ownership = ownership.shared();
        let root = RootHandle::bound(lock.world().to_path_buf(), ownership.clone());
        let mut writer = Autosaves::default();
        writer.bind_ownership(ownership.clone());
        Ok(Self {
            writer,
            saves: Vec::new(),
            root,
            ownership,
            lock,
        })
    }

    /// A save directory opened under this world: bound to its level's publication and reader fence, retiring with the bundle; one that is no level's folder is refused and closed at once.
    fn register(&mut self, save: Arc<SaveDir>) {
        if self.saves.iter().any(|known| Arc::ptr_eq(known, &save)) {
            return;
        }
        let bound = self
            .root
            .with_dir(|world| sunrise_sim::save::level_of_dir(world, &save.root))
            .map_err(|closed| closed.to_string())
            .and_then(|key| key.ok_or_else(|| "it is no level's folder".to_owned()))
            .and_then(|key| self.root.level_storage(key).map_err(|e| e.to_string()))
            .and_then(|storage| save.attach_ownership(&storage).map_err(|e| e.to_string()));
        if let Err(why) = bound {
            log::error!(
                "Sunrise: {} is refused by the world session: {why}",
                save.root.display()
            );
            match retire_one(&save) {
                Ok(()) => return,
                Err(failure) => log::error!("Sunrise: {failure}"),
            }
        }
        self.saves.push(save);
    }

    /// Joins the player writer and retires every save, then closes the shared ownership log once (no writer closes it) and the root; collects every failure.
    fn retire_parts(&mut self) -> Vec<String> {
        let mut failures = Vec::new();
        match catch_unwind(AssertUnwindSafe(|| self.writer.try_join_writer())) {
            Ok(Ok(())) => {}
            Ok(Err(failed)) => {
                failures.push(format!("the player writer failed: {:?}", failed.kind))
            }
            Err(payload) => failures.push(format!(
                "joining the player writer panicked: {}",
                panic_text(payload.as_ref())
            )),
        }
        self.saves.retain(|save| match retire_one(save) {
            Ok(()) => false,
            Err(failure) => {
                failures.push(failure);
                true
            }
        });
        let open = catch_unwind(AssertUnwindSafe(|| {
            self.ownership
                .lock()
                .map(|mut world| world.close().len())
                .unwrap_or(usize::MAX)
        }));
        match open {
            Ok(0) => {}
            Ok(usize::MAX) => failures.push("the ownership log is poisoned".to_owned()),
            Ok(open) => failures.push(format!("{open} ownership commits stay undecided")),
            Err(payload) => failures.push(format!(
                "closing the ownership log panicked: {}",
                panic_text(payload.as_ref())
            )),
        }
        if let Err(failed) = self.root.retire() {
            failures.push(failed.to_string());
        }
        for failure in &failures {
            log::error!("Sunrise: {failure}");
        }
        failures
    }
}

/// Owns a bundle being retired. Its Drop quarantines whatever is still in it, so no path (unwind included) drops a held lock.
struct RetireScope(Option<SessionBundle>);

impl RetireScope {
    fn run(mut self) -> std::result::Result<(), SessionError> {
        let Some(bundle) = self.0.as_mut() else {
            return Ok(());
        };
        let failures = bundle.retire_parts();
        if failures.is_empty() {
            drop(self.0.take());
            Ok(())
        } else {
            Err(failures.into())
        }
    }
}

impl Drop for RetireScope {
    fn drop(&mut self) {
        if let Some(bundle) = self.0.take() {
            QUARANTINED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(bundle);
        }
    }
}

/// A world's lock and the root and saves opened under it, before a session adopts them; dropped unadopted, it retires through the same scope.
pub struct PreparedSession {
    bundle: Option<SessionBundle>,
}

impl PreparedSession {
    /// The world `lock` holds, with its ownership log reconciled.
    pub(in crate::game) fn open(lock: SessionLock) -> std::io::Result<Self> {
        SessionBundle::open(lock).map(|bundle| Self {
            bundle: Some(bundle),
        })
    }

    fn bundle(&self) -> &SessionBundle {
        self.bundle
            .as_ref()
            .expect("a prepared session holds its bundle until adopted")
    }

    /// The prepared world's root.
    pub(in crate::game) fn root(&self) -> &RootHandle {
        &self.bundle().root
    }

    /// A save directory opened under this lock, retired with it.
    pub(in crate::game) fn hold(&mut self, save: Arc<SaveDir>) {
        self.bundle
            .as_mut()
            .expect("a prepared session holds its bundle until adopted")
            .register(save);
    }

    /// Whether the bundle was moved out (adopted).
    pub(in crate::game) fn is_taken(&self) -> bool {
        self.bundle.is_none()
    }

    /// Moves the bundle out, leaving an empty session behind.
    pub(in crate::game) fn take(&mut self) -> Self {
        Self {
            bundle: self.bundle.take(),
        }
    }

    fn into_bundle(mut self) -> SessionBundle {
        self.bundle
            .take()
            .expect("a prepared session is adopted once")
    }
}

impl Drop for PreparedSession {
    fn drop(&mut self) {
        if let Err(error) = RetireScope(self.bundle.take()).run() {
            log::error!("Sunrise: {error}");
        }
    }
}

/// The open world's bundle: its lock, root, saves, player writer and ownership log, all retired before the lock goes.
#[derive(Default)]
pub struct WorldSession {
    current: Option<SessionBundle>,
    tables_published: bool,
    retained_shutdown: bool,
}

impl WorldSession {
    /// Whether a world is open and its tag tables are published; native tag reads wait for it.
    pub fn locked(&self) -> bool {
        self.current.is_some() && self.tables_published
    }

    pub(in crate::game) fn set_retained_shutdown(&mut self, retained: bool) {
        self.retained_shutdown = retained;
    }

    pub fn has_retained_shutdown(&self) -> bool {
        self.retained_shutdown
    }

    /// The opened world's tag tables are installed.
    pub(in crate::game) fn publish_tables(&mut self) {
        self.tables_published = self.current.is_some();
    }

    /// The open world's directory; `SessionClosed` when none is open.
    pub fn root(&self) -> std::result::Result<&RootHandle, SessionClosed> {
        self.current
            .as_ref()
            .map(|bundle| &bundle.root)
            .ok_or(SessionClosed)
    }

    /// The open world's player writer.
    pub(in crate::game) fn autosaves(&mut self) -> Option<&mut Autosaves> {
        self.current.as_mut().map(|bundle| &mut bundle.writer)
    }

    /// A save directory the world opened: it publishes through the world's log and retires with the session; with no world open it retires at once.
    pub fn register_save(&mut self, save: Arc<SaveDir>) {
        match self.current.as_mut() {
            Some(bundle) => bundle.register(save),
            None => {
                log::error!(
                    "Sunrise: {} was opened with no world session; it is closed at once",
                    save.root.display()
                );
                if let Err(failure) = retire_one(&save) {
                    log::error!("Sunrise: {failure}");
                }
            }
        }
    }

    /// Retire a save directory whose level closed for good; only a clean retirement takes it out of the session.
    pub fn retire_save(&mut self, save: &Arc<SaveDir>) -> std::result::Result<(), SessionError> {
        retire_one(save).map_err(|failure| SessionError(vec![failure]))?;
        if let Some(bundle) = self.current.as_mut() {
            bundle.saves.retain(|known| !Arc::ptr_eq(known, save));
        }
        Ok(())
    }

    /// Replacement: the old bundle retires first; on failure the new one is not installed and goes back to the caller.
    #[allow(clippy::result_large_err)]
    pub(in crate::game) fn adopt(
        &mut self,
        prepared: PreparedSession,
    ) -> std::result::Result<(), (SessionError, PreparedSession)> {
        if let Err(error) = self.release() {
            return Err((error, prepared));
        }
        self.current = Some(prepared.into_bundle());
        Ok(())
    }

    /// Retire the open world's bundle; a bundle that fails is quarantined with its lock still held.
    pub fn release(&mut self) -> std::result::Result<(), SessionError> {
        if self.retained_shutdown {
            return Err(SessionError(vec![
                "the world session stays open for levels that still hold work".to_owned(),
            ]));
        }
        self.tables_published = false;
        match self.current.take() {
            Some(bundle) => RetireScope(Some(bundle)).run(),
            None => Ok(()),
        }
    }

    /// Test-support read of the installed fixture root directory without exposing raw paths in production.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_root_path(&self) -> std::path::PathBuf {
        self.current
            .as_ref()
            .map(|b| b.lock.world().to_path_buf())
            .unwrap_or_default()
    }

    /// Open the world `lock` holds as if it were loaded, with its tables published.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_lock(&mut self, lock: SessionLock) {
        let prepared = PreparedSession::open(lock).expect("the fixture's ownership log opens");
        if let Err((error, _refused)) = self.adopt(prepared) {
            panic!("the fixture's previous world did not retire: {error}");
        }
        self.tables_published = true;
    }

    /// Lock `path` and open it as the session's world, for a fixture that opens no world itself; whether tag tables read as published is kept.
    #[cfg(any(test, feature = "test-support"))]
    pub fn install_fixture_root(&mut self, path: impl AsRef<std::path::Path>) -> RootHandle {
        let published = self.tables_published;
        let lock = SessionLock::acquire(path.as_ref()).expect("the fixture's world locks");
        let prepared = PreparedSession::open(lock).expect("the fixture's ownership log opens");
        if let Err((error, _refused)) = self.adopt(prepared) {
            panic!("the fixture's previous world did not retire: {error}");
        }
        self.tables_published = published;
        self.root().expect("the fixture's world is open").clone()
    }

    /// Release the fixture's world.
    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_lock(&mut self) {
        if let Err(error) = self.release() {
            log::error!("Sunrise: {error}");
        }
    }
}

impl Drop for WorldSession {
    fn drop(&mut self) {
        if self.retained_shutdown {
            if let Some(bundle) = self.current.take() {
                log::error!(
                    "Sunrise: world session dropped with retained shutdown; keeping session lock quarantined"
                );
                QUARANTINED
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(bundle);
            }
            return;
        }
        if let Err(error) = self.release() {
            log::error!("Sunrise: {error}");
        }
    }
}

/// A relative path written in the source: a constant that is always plain.
pub(in crate::game) fn rel(path: &str) -> sunrise_sim::save::root::RelPath {
    sunrise_sim::save::root::RelPath::new(path).expect("a plain relative path")
}

/// `tail` under the level `id`'s own folder (`dimensions/<namespace>/<path>`).
pub(in crate::game) fn dimension_rel(id: &str, tail: &str) -> sunrise_sim::save::root::RelPath {
    let dir = sunrise_sim::save::dimension_dir(std::path::Path::new(""), id);
    rel(&format!("{}/{tail}", dir.to_string_lossy()))
}

impl crate::game::ServerGame<'_> {
    /// Runs `f` on the open world's directory under one admission; `None` when no world is open.
    pub(in crate::game) fn with_world_dir<T>(
        &self,
        f: impl FnOnce(&std::path::Path) -> T,
    ) -> Option<T> {
        self.server.session.0.root().ok()?.with_dir(f).ok()
    }

    /// Whether the open world's preset is superflat (`ServerLevel.isFlat`).
    pub(in crate::game) fn world_is_flat(&self) -> bool {
        self.with_world_dir(sunrise_sim::save::WorldGen::read)
            .flatten()
            .is_some_and(|world| world.preset == sunrise_sim::save::WorldPreset::Flat)
    }

    /// The NBT file at `rel` in the open world; `None` when no world is open or the file is absent or unreadable, as `save::read_dat` reads it.
    pub(in crate::game) fn read_world_dat(
        &self,
        rel: &sunrise_sim::save::root::RelPath,
    ) -> Option<sunrise_core::nbt::Tag> {
        self.server
            .session
            .0
            .root()
            .ok()?
            .read_dat(rel)
            .ok()
            .flatten()
    }

    /// Writes the NBT file at `rel` in the open world.
    pub(in crate::game) fn write_world_dat(
        &self,
        rel: &sunrise_sim::save::root::RelPath,
        tag: sunrise_core::nbt::Tag,
    ) -> sunrise_game_data::Result<()> {
        self.server.session.0.root()?.write_dat(rel, tag)?;
        Ok(())
    }

    /// Whether `rel` exists in the open world.
    pub(in crate::game) fn world_file_exists(
        &self,
        rel: &sunrise_sim::save::root::RelPath,
    ) -> bool {
        self.server
            .session
            .0
            .root()
            .is_ok_and(|root| root.exists(rel))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl crate::game::ServerGame<'_> {
    #[cfg(any(test, feature = "test-support"))]
    pub fn load_world(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        request: super::world_loading::WorldRequest,
    ) -> sunrise_game_data::Result<()> {
        let prepared = self.prepare_world_and_rules(request)?;
        self.finish_open_world(lp, prepared).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::nbt::Tag;
    use sunrise_level::chunk::LevelShape;
    use sunrise_sim::save::SaveClosed;
    use sunrise_sim::save::root::{RelPath, RootWriteError};

    fn entities(x: i32) -> Vec<((i32, i32), Vec<Tag>)> {
        vec![((x * 32, 0), vec![Tag::compound([("id", Tag::Int(x))])])]
    }

    fn save_in(dir: &std::path::Path) -> Arc<SaveDir> {
        let level = sunrise_sim::save::dimension_dir(dir, "minecraft:overworld");
        Arc::new(SaveDir::new(level, LevelShape::OVERWORLD, None))
    }

    fn prepared(dir: &std::path::Path) -> PreparedSession {
        PreparedSession::open(SessionLock::acquire(dir).unwrap()).unwrap()
    }

    fn failing_save(dir: &std::path::Path) -> Arc<SaveDir> {
        let save = save_in(dir);
        save.save_entities_later(entities(1)).unwrap();
        save.inject_retire_error_for_test(std::io::Error::other("disk gone"));
        save
    }

    #[test]
    fn stopping_with_a_cloned_save_lands_its_writes_before_the_lock_goes() {
        let dir = tempfile::tempdir().unwrap();
        let save = save_in(dir.path());
        let kept = save.clone();
        let mut session = WorldSession::default();
        session.set_lock(SessionLock::acquire(dir.path()).unwrap());
        session.register_save(save);
        for x in 0..4 {
            kept.save_entities_later(entities(x)).unwrap();
        }

        assert!(SessionLock::acquire(dir.path()).is_err());
        session.release().unwrap();

        let lock = SessionLock::acquire(dir.path()).expect("the world is free once released");
        let error = kept.save_entities_later(entities(9)).unwrap_err();
        assert!(error.downcast_ref::<SaveClosed>().is_some());
        let disk = save_in(dir.path());
        for x in 0..4 {
            assert_eq!(disk.load_entities(x * 32, 0).unwrap().len(), 1);
        }
        assert!(disk.load_entities(9 * 32, 0).unwrap().is_empty());
        drop(lock);
    }

    fn listing(dir: &std::path::Path) -> Vec<(std::path::PathBuf, u64, std::time::SystemTime)> {
        let mut out = Vec::new();
        let mut pending = vec![dir.to_path_buf()];
        while let Some(folder) = pending.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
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

    #[test]
    fn reads_through_a_kept_save_after_the_lock_goes_evict_and_change_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let save = save_in(dir.path());
        let mut session = WorldSession::default();
        session.set_lock(SessionLock::acquire(dir.path()).unwrap());
        session.register_save(save.clone());
        for x in 0..4 {
            save.save_entities_later(entities(x)).unwrap();
        }
        session.release().unwrap();

        let lock = SessionLock::acquire(dir.path()).expect("the world is free once released");
        let before = listing(dir.path());
        for x in 0..300 {
            save.load_entities(x * 32, 0).unwrap();
        }

        assert_eq!(listing(dir.path()), before);
        drop(lock);
    }

    #[test]
    fn a_dropped_prepared_session_retires_a_save_a_live_locator_still_holds_before_the_lock_goes() {
        let dir = tempfile::tempdir().unwrap();
        let save = save_in(dir.path());
        let locator = save.clone();
        let mut held = prepared(dir.path());
        held.hold(save);
        for x in 0..4 {
            locator.save_entities_later(entities(x)).unwrap();
        }

        assert!(SessionLock::acquire(dir.path()).is_err());
        drop(held);

        let lock = SessionLock::acquire(dir.path()).expect("the world is free once dropped");
        let error = locator.save_entities_later(entities(9)).unwrap_err();
        assert!(error.downcast_ref::<SaveClosed>().is_some());
        let disk = save_in(dir.path());
        for x in 0..4 {
            assert_eq!(disk.load_entities(x * 32, 0).unwrap().len(), 1);
        }
        drop(lock);
    }

    #[test]
    fn an_adopted_prepared_session_keeps_its_save_open_until_the_session_releases() {
        let dir = tempfile::tempdir().unwrap();
        let save = save_in(dir.path());
        let mut held = prepared(dir.path());
        held.hold(save.clone());
        let mut session = WorldSession::default();

        assert!(session.adopt(held).is_ok());

        assert!(session.root().is_ok());
        save.save_entities_later(entities(1)).unwrap();
        assert!(SessionLock::acquire(dir.path()).is_err());
        session.release().unwrap();
        assert!(save.save_entities_later(entities(2)).is_err());
        assert!(SessionLock::acquire(dir.path()).is_ok());
    }

    #[test]
    fn replacing_a_live_world_retires_the_saves_it_covered_first() {
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let save = save_in(first.path());
        let mut session = WorldSession::default();
        session.set_lock(SessionLock::acquire(first.path()).unwrap());
        session.register_save(save.clone());
        save.save_entities_later(entities(1)).unwrap();

        assert!(session.adopt(prepared(second.path())).is_ok());

        let error = save.save_entities_later(entities(2)).unwrap_err();
        assert!(error.downcast_ref::<SaveClosed>().is_some());
        assert!(SessionLock::acquire(first.path()).is_ok());
        assert!(SessionLock::acquire(second.path()).is_err());
        assert!(session.root().is_ok());
    }

    #[test]
    fn a_root_write_after_release_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = WorldSession::default();
        let root = session.install_fixture_root(dir.path());
        let rel = RelPath::new("data/marker.dat").unwrap();
        root.write_dat(&rel, Tag::compound([("a", Tag::Int(1))]))
            .unwrap();

        session.release().unwrap();

        assert!(matches!(
            root.write_dat(&rel, Tag::compound([("a", Tag::Int(2))])),
            Err(RootWriteError::Closed(_))
        ));
        assert!(session.root().is_err());
    }

    #[test]
    fn a_session_dropped_with_a_failing_save_keeps_its_lock_quarantined() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = WorldSession::default();
        session.set_lock(SessionLock::acquire(dir.path()).unwrap());
        session.register_save(failing_save(dir.path()));

        drop(session);

        assert!(SessionLock::acquire(dir.path()).is_err());
    }

    #[test]
    fn a_failed_release_reports_the_save_and_keeps_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = WorldSession::default();
        session.set_lock(SessionLock::acquire(dir.path()).unwrap());
        session.register_save(failing_save(dir.path()));

        let error = session.release().unwrap_err();

        assert!(error.to_string().contains("disk gone"));
        assert!(session.root().is_err());
        assert!(SessionLock::acquire(dir.path()).is_err());
    }

    #[test]
    fn a_prepared_session_dropped_with_a_failing_save_keeps_its_lock_quarantined() {
        let dir = tempfile::tempdir().unwrap();
        let mut held = prepared(dir.path());
        held.hold(failing_save(dir.path()));

        drop(held);

        assert!(SessionLock::acquire(dir.path()).is_err());
    }

    #[test]
    fn a_replacement_over_a_failing_world_is_refused_and_the_new_lock_retires_cleanly() {
        let (old, new) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut session = WorldSession::default();
        session.set_lock(SessionLock::acquire(old.path()).unwrap());
        session.register_save(failing_save(old.path()));

        let Err((error, refused)) = session.adopt(prepared(new.path())) else {
            panic!("the new world was adopted over a failed retirement");
        };

        assert!(error.to_string().contains("disk gone"));
        assert!(session.root().is_err());
        assert!(SessionLock::acquire(old.path()).is_err());
        drop(refused);
        assert!(SessionLock::acquire(new.path()).is_ok());
    }

    #[test]
    fn a_save_whose_retirement_fails_stays_registered() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = WorldSession::default();
        session.set_lock(SessionLock::acquire(dir.path()).unwrap());
        let save = failing_save(dir.path());
        session.register_save(save.clone());

        assert!(session.retire_save(&save).is_err());

        assert!(session.release().is_err());
        assert!(SessionLock::acquire(dir.path()).is_err());
    }

    #[test]
    fn a_retained_shutdown_refuses_release_and_quarantines_lock_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = WorldSession::default();
        session.set_lock(SessionLock::acquire(dir.path()).unwrap());
        session.set_retained_shutdown(true);

        assert!(session.release().is_err());
        assert!(session.locked());
        assert!(SessionLock::acquire(dir.path()).is_err());

        drop(session);

        assert!(SessionLock::acquire(dir.path()).is_err());

        let cleared = tempfile::tempdir().unwrap();
        let mut recovered = WorldSession::default();
        recovered.set_lock(SessionLock::acquire(cleared.path()).unwrap());
        recovered.set_retained_shutdown(true);
        assert!(recovered.release().is_err());
        recovered.set_retained_shutdown(false);
        assert!(recovered.release().is_ok());
        assert!(SessionLock::acquire(cleared.path()).is_ok());
    }
}
