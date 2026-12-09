//! Crash-safe creation of the files and directories Spindle keeps outside SQLite.
//!
//! A file is replaced whole: written to a unique temporary name beside it, flushed,
//! renamed over the old one, and then the directory is flushed, so after a power cut
//! the name holds the old or the new content, never a torn or empty file, and a
//! completed write is not undone. New directories have their entry flushed in their
//! parent. Rust's `sync_all` is `fsync` on Linux and `F_FULLFSYNC` on Apple targets.
//! Windows cannot flush a directory; NTFS journals the rename itself.
use crate::Error;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Flushes a directory's entries (created, removed and renamed names) to disk.
pub fn sync_dir(path: &Path) -> std::io::Result<()> {
    crate::sync_dir(path)
}

/// Flushes the entry of `path` in its parent directory.
pub fn sync_parent(path: &Path) -> std::io::Result<()> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => sync_dir(parent),
        _ => sync_dir(Path::new(".")),
    }
}

/// A number drawn once in this process's life. With its id it tells this process's
/// temporary files from every other's, one of the same id included: ids are used again,
/// and the first process of a container, like the one in a browser, always has the same
/// one. (By id and count alone, what such a process left of a write cut short stood under
/// the very name a later one's write took, which then failed; and two of one id writing
/// in one directory at once would have taken each other's.)
fn drawn() -> u64 {
    static DRAWN: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *DRAWN.get_or_init(|| {
        let mut bytes = [0; 8];
        // (Where none can be drawn, the id and the count tell them apart, as they did.)
        let _ = getrandom::fill(&mut bytes);
        u64::from_le_bytes(bytes)
    })
}

/// Replaces `path` with `bytes` atomically and durably (owner-only on Unix).
pub fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let pending = path.with_file_name(format!(
        ".{}.spindle-{}-{}-{}.tmp",
        name.to_string_lossy(),
        crate::process_id(),
        drawn(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        {
            let mut file = options.open(&pending)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        std::fs::rename(&pending, path)?;
        sync_parent(path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&pending);
    }
    result?;
    sweep(path);
    Ok(())
}

/// How long a temporary file of `write` lies untouched before it counts as left behind: a
/// write holds its own for as long as it takes to write and flush the bytes.
const LEFT_AFTER: std::time::Duration = std::time::Duration::from_secs(600);

/// Removes what earlier processes left of writes cut short in `path`'s directory (a crash
/// or a power cut between a temporary file's creation and its rename): a temporary file
/// of `write` (`left_behind`) not touched for `LEFT_AFTER`. Once per directory in a process's life, after a write
/// there (a host that runs for weeks writes in ever more of them, a thread's and each
/// task's: past `SWEPT_MOST` the list begins again, and a directory may be looked through
/// once more). Nothing fails for a leftover that cannot be read or removed.
fn sweep(path: &Path) {
    static SWEPT: std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    const SWEPT_MOST: usize = 4096;
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    {
        let mut swept = SWEPT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if swept.contains(dir) {
            return;
        }
        if swept.len() >= SWEPT_MOST {
            swept.clear();
        }
        swept.insert(dir.to_path_buf());
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        // By its name first: only a file named as a write's own is looked at further (a
        // workspace's directory may hold many thousands of others).
        if !left_behind(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let old = entry
            .metadata()
            .ok()
            .filter(std::fs::Metadata::is_file)
            .and_then(|facts| facts.modified().ok())
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age >= LEFT_AFTER);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Whether `name` is a temporary file of `write`: `.NAME.spindle-ID-DRAWN-N.tmp`, each of
/// the three a number. Named so that no other file is taken for one: a write may be in a
/// directory that holds a thread's own files, or the user's. (What builds before this
/// named `.NAME.ID-N.tmp` is left where it lies: such a name could be anyone's.)
fn left_behind(name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix('.')
        .and_then(|rest| rest.strip_suffix(".tmp"))
    else {
        return false;
    };
    let Some((target, mark)) = rest.rsplit_once(".spindle-") else {
        return false;
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    !target.is_empty() && mark.split('-').count() == 3 && mark.split('-').all(digits)
}

/// Creates `path` and any missing parents (0700 on Unix), flushing each new entry into
/// its parent so the directory survives a power cut once this returns.
pub fn create_dir(path: &Path) -> std::io::Result<()> {
    let mut missing = vec![];
    let mut next = Some(path);
    while let Some(dir) = next {
        if dir.as_os_str().is_empty() || std::fs::symlink_metadata(dir).is_ok() {
            break;
        }
        missing.push(dir);
        next = dir.parent();
    }
    for dir in missing.into_iter().rev() {
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(dir) {
            Ok(()) => sync_parent(dir)?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    if std::fs::metadata(path)?.is_dir() {
        Ok(())
    } else {
        Err(std::io::ErrorKind::AlreadyExists.into())
    }
}

/// On macOS `fsync` leaves writes in the drive's cache; SQLite flushes them with
/// `F_FULLFSYNC` only when asked (commits and checkpoints). Elsewhere a no-op.
pub fn full_flushes(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    #[cfg(target_os = "macos")]
    {
        db.pragma_update(None, "fullfsync", "ON")?;
        db.pragma_update(None, "checkpoint_fullfsync", "ON")?;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = db;
    Ok(())
}

impl Error {
    /// Whether this failure means the disk (or the user's quota) is full: SQLite's
    /// `SQLITE_FULL` or an `ENOSPC`/`EDQUOT` write. Like any storage failure it fences
    /// the handle and is ambiguous: SQLite can report it after the step's commit record
    /// was written, so reopen and repeat the step with the same identity once space is
    /// freed.
    pub fn is_disk_full(&self) -> bool {
        match self {
            Self::Sql(rusqlite::Error::SqliteFailure(error, _)) => {
                error.code == rusqlite::ErrorCode::DiskFull
            }
            Self::Io(error) => is_disk_full(error),
            _ => false,
        }
    }
}

/// Whether an I/O error means the disk or quota is full.
pub fn is_disk_full(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::StorageFull
        || error.kind() == std::io::ErrorKind::QuotaExceeded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_replace_whole_files_and_leave_no_temporaries() {
        let root = std::env::temp_dir().join(format!("spindle-durable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("a/b");
        create_dir(&dir).unwrap();
        create_dir(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(root.join("a"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let file = dir.join("settings.json");
        write(&file, b"old").unwrap();
        write(&file, b"new").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["settings.json"]);
        assert!(create_dir(&file).is_err(), "a file is not a directory");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn full_disk_errors_are_recognised() {
        let full = Error::Sql(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL),
            None,
        ));
        assert!(full.is_disk_full());
        assert!(Error::Io(std::io::ErrorKind::StorageFull.into()).is_disk_full());
        assert!(!Error::Io(std::io::ErrorKind::NotFound.into()).is_disk_full());
        assert!(!Error::Paused.is_disk_full());
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("spindle-durable-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// What an earlier process of this one's id left of writes cut short (named by id and
    /// count alone, as builds before the drawn number named them: the names this process's
    /// first writes would have taken) fails no write here, whose name is its own.
    #[test]
    fn a_leftover_of_a_process_with_the_same_id_does_not_fail_a_write() {
        let dir = scratch("collide");
        let path = dir.join("usage.json");
        for count in 0..64 {
            let left = dir.join(format!(".usage.json.{}-{count}.tmp", crate::process_id()));
            std::fs::write(left, b"half a wri").unwrap();
        }
        write(&path, b"whole").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"whole");
        // (Its own temporary file is gone, renamed; those are swept once they are old.)
        let mine = format!(".usage.json.spindle-{}-{}-", crate::process_id(), drawn());
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(&mine), "{name}");
            assert!(name == "usage.json" || !left_behind(&name), "{name}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What earlier processes left of writes cut short is removed after a write in its
    /// directory, once it has lain untouched long enough; a fresh one (another process
    /// writing now), and every file that is no temporary file of a write, stays.
    #[test]
    fn old_temporary_files_are_swept_after_a_write_and_nothing_else_is() {
        let dir = scratch("sweep");
        let old = std::time::SystemTime::now() - LEFT_AFTER - std::time::Duration::from_secs(5);
        let aged = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, b"x").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(old)
                .unwrap();
            path
        };
        let left = [
            aged(".session.json.spindle-4242-99-7.tmp"),
            aged(".usage.json.spindle-1-18446744073709551615-0.tmp"),
        ];
        // (A name of the kind builds before this gave their own is not known to be one.)
        let kept = [
            aged("session.json"),
            aged(".hidden"),
            aged(".notes.tmp"),
            aged(".session.json.4242-7.tmp"),
            aged(".session.json.spindle-4242-99-x.tmp"),
            aged("session.json.spindle-4242-99-7.tmp"),
        ];
        let fresh = dir.join(".session.json.spindle-99-5-1.tmp");
        std::fs::write(&fresh, b"being written").unwrap();
        write(&dir.join("settings.json"), b"{}").unwrap();
        for path in &left {
            assert!(!path.exists(), "{} was left", path.display());
        }
        for path in kept.iter().chain([&fresh]) {
            assert!(path.exists(), "{} went", path.display());
        }
        assert_eq!(std::fs::read(dir.join("settings.json")).unwrap(), b"{}");
        for name in [".a.spindle-1-99-2.tmp", ".a.b.spindle-10-0-0.tmp"] {
            assert!(left_behind(name), "{name}");
        }
        for name in [
            "a.spindle-1-2-3.tmp",
            ".a.spindle-1-2-3",
            ".a.tmp",
            ".a.1-2.tmp",
            ".a.1-2-3.tmp",
            ".spindle-1-2-3.tmp",
            ".a.spindle-1-2.tmp",
            ".a.spindle-1--3.tmp",
            ".a.spindle-1-2-3-4.tmp",
            ".a.spindle-1_2-3.tmp",
        ] {
            assert!(!left_behind(name), "{name}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
