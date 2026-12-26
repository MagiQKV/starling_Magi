//! Durable file publication for saves and other persistent game state.
//!
//! A file's contents are made durable by writing a temporary sibling,
//! `sync_all`ing it, and moving it over the destination with
//! `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` on
//! Windows — which returns only once the rename metadata is flushed — or
//! `rename` plus an `fsync` of the directory on Unix. Every API failure is
//! an error; nothing silently falls back to a weaker write.
//!
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, fs::File};

const TEMP_PREFIX: &str = ".sunrise-write-";

fn temporary_pid(name: &str) -> Option<u32> {
    let (pid, id) = name
        .strip_prefix(TEMP_PREFIX)?
        .strip_suffix(".tmp")?
        .split_once('-')?;
    id.parse::<u32>().ok()?;
    pid.parse().ok()
}

fn process_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(windows)]
    {
        #[rustfmt::skip]
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE,
        };
        #[rustfmt::skip]
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // Querying a process by ID does not require pointers or transfer ownership.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            // GetLastError reads the calling thread's last error.
            return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
        }
        let mut code = 0;
        // The handle is valid and code points to writable storage.
        let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
        // The handle was returned by OpenProcess and is closed exactly once.
        unsafe { CloseHandle(handle) };
        ok == 0 || code == STILL_ACTIVE as u32
    }
    #[cfg(unix)]
    {
        if pid > i32::MAX as u32 {
            return true;
        }
        // Signal zero checks existence without sending a signal.
        let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
        r == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(any(unix, windows)))]
    {
        true
    }
}

/// Removes temporaries [`write_with`] left in `dir` by processes that are gone.
/// Call only at an exclusive recovery point; a live writer's temporary is kept.
pub fn remove_abandoned(dir: &Path) -> io::Result<usize> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut removed = 0;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(temporary_pid) else {
            continue;
        };
        // shortcut: PID reuse retains stale files; shared network folders can mistake a remote
        // writer for a dead one. If cross-host locking is needed, use host-aware ownership;
        // deleting a live temporary makes its writer's rename fail without losing existing data.
        if process_alive(pid) {
            continue;
        }
        match fs::remove_file(entry.path()) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    if removed != 0 {
        sync_dir(dir)?;
    }
    Ok(removed)
}

#[cfg(any(unix, windows))]
fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Syncs the directory containing `path`, including any rename into it (Unix).
/// On Windows [`replace`] instead uses a write-through move.
pub fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    sync_dir(parent(path))?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Syncs the directory `dir` itself, including any entry removed from it (Unix).
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Moves a synced `from` onto `to` and makes the destination durable.
/// Both must live on the same filesystem; `to` may not exist yet.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        // The launcher's Windows suite compiles this file under edition 2021, which sorts
        // these names differently from the 2024 crates: keep one order for both.
        #[rustfmt::skip]
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };
        // std adds the extended-length prefix for long paths; retain that
        // behavior when calling Win32 directly, including a destination
        // that does not exist yet.
        let from = fs::canonicalize(from)?;
        let name = to.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let to = fs::canonicalize(parent(to))?.join(name);
        let from: Vec<_> = from.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<_> = to.as_os_str().encode_wide().chain(Some(0)).collect();
        // Both paths are owned, nul-terminated buffers valid for this
        // synchronous call.
        if unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(not(windows))]
    fs::rename(from, to)?;
    sync_parent(to)
}

/// Writes `bytes` to `path` so that, once this returns, the file on disk
/// holds exactly these bytes: a temporary sibling, `sync_all`, then a
/// durable [`replace`]. A failed publication removes the temporary.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_with(path, |file| file.write_all(bytes))
}

/// Publishes `path` only after `write` has finished writing its temporary sibling.
pub fn write_with(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    for _ in 0..16 {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary =
            path.with_file_name(format!("{TEMP_PREFIX}{}-{id}.tmp", std::process::id()));
        let mut file = match File::create_new(&temporary) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let written = write(&mut file).and_then(|()| file.sync_all());
        drop(file);
        return written
            .and_then(|()| replace(&temporary, path))
            .inspect_err(|_| {
                let _ = fs::remove_file(&temporary);
            });
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Removes `path`, syncing its parent directory on Unix. A missing file is already gone.
/// Windows does not flush the unlink here: a journal removed this way can reappear after
/// power loss, so the caller must be able to replay it safely.
pub fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => sync_parent(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn reclaims_only_temporaries_of_gone_writers() {
        let dir = std::env::temp_dir().join(format!(
            "sunrise-private-durable-reclaim-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write(&dir.join("api.json"), b"kept").unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let dead = child.id();
        child.wait().unwrap();
        drop(child);
        let stale = dir.join(format!(".sunrise-write-{dead}-0.tmp"));
        let live = dir.join(format!(".sunrise-write-{}-999.tmp", std::process::id()));
        let unparseable = dir.join(".sunrise-write-notapid.tmp");
        let foreign = dir.join("other.tmp");
        for path in [&stale, &live, &unparseable, &foreign] {
            fs::write(path, b"x").unwrap();
        }
        assert_eq!(remove_abandoned(&dir).unwrap(), 1);
        assert!(!stale.exists());
        assert!(live.exists() && unparseable.exists() && foreign.exists());
        assert_eq!(fs::read(dir.join("api.json")).unwrap(), b"kept");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
        assert_eq!(remove_abandoned(&dir).unwrap(), 0);
        assert_eq!(remove_abandoned(&dir.join("missing")).unwrap(), 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn writes_whole_and_leaves_no_temporary_file() {
        let name = "durable-whole";
        let dir =
            std::env::temp_dir().join(format!("sunrise-private-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("api.json");
        write(&path, b"one").unwrap();
        write(&path, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        remove(&path).unwrap();
        assert!(!path.exists());
        remove(&path).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
