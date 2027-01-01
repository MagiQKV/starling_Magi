use crate::prelude::ConfigServerHost;
use crate::testing::FakeHost;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

struct TempParent(PathBuf);

impl TempParent {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("sunrise-fake-host-world-dir-{pid}-{n}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("failed to create temp parent {}: {err}", path.display()),
            }
        }
    }
}

impl Drop for TempParent {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn fake_answers_the_world_folder_a_test_sets_and_creates_nothing() {
    let mut host = FakeHost::new();
    // No world is open, as `ServerHost::world_dir`'s doc says for that case.
    assert_eq!(host.world_dir(), None);

    let parent = TempParent::new();
    let folder = parent.0.join("world");
    host.world_dir = Some(folder.clone());
    assert_eq!(host.world_dir(), Some(folder.clone()));
    assert!(!folder.exists(), "the fake creates nothing on disk");
}
