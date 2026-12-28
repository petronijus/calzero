//! What an install under the app's former name, chronos, left behind, moved
//! to calzero's places on the first start after the rename.
//!
//! - The store: `<data home>/chronos/chronos.sqlite3` (with its `-wal`,
//!   `-shm` and `-journal` files) becomes `<data home>/calzero/calzero.sqlite3`.
//! - The avatar cache: `<cache home>/chronos` becomes `<cache home>/calzero`.
//! - Refresh tokens: moved one by one when they are first read
//!   (`secrets::TokenStore::load`), since only the keyring knows them.
//!
//! Every step is a rename inside one directory, ordered so that a crash at
//! any point is finished by the next start, and nothing is ever deleted: a
//! leftover under the old name stays where it is. The directory moves
//! first and the database inside it last, so a chronos started from an old
//! package never finds a database beside another one's WAL, and
//! `calzero --next` sees the new store only once it is whole. [`prepare`]
//! refuses while a chronos runs and keeps chronos' lock while it works.

use std::io;
use std::path::{Path, PathBuf};

/// The app's former name, as it appears in paths, the keyring, the runtime
/// directory and the process list.
pub const FORMER_NAME: &str = "chronos";

/// What [`prepare`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Moved {
    /// The store came from chronos.
    pub store: bool,
    /// The avatar cache came from chronos.
    pub cache: bool,
    /// A chronos store that stays where it is because calzero already has
    /// a store of its own (made by a spike, or by hand): calzero runs on
    /// its own one, and the user should hear about the other.
    pub stranded: Option<PathBuf>,
}

/// Why [`prepare`] did not move anything.
#[derive(Debug)]
pub enum Refusal {
    /// A chronos runs and may have the store open.
    FormerRuns,
    /// A rename failed; what moved so far is finished by the next start.
    Move(io::Error),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::FormerRuns => write!(
                f,
                "{FORMER_NAME}, this app's former name, still runs: quit it, then start calzero again"
            ),
            Refusal::Move(e) => write!(f, "cannot move {FORMER_NAME}' store to calzero: {e}"),
        }
    }
}

/// Moves the store and the avatar cache from chronos' places, when they are
/// there and calzero has none yet. Call it before anything opens the store
/// (the app holds its own single-instance lock by then). While it works it
/// holds chronos' lock, so a chronos started meanwhile takes itself for a
/// second instance and ends.
pub fn prepare() -> Result<Moved, Refusal> {
    let _former = hold_former_lock()?;
    if former_process_runs() {
        return Err(Refusal::FormerRuns);
    }
    let mut moved = Moved::default();
    if let Some(home) = crate::store::data_home(|name| std::env::var_os(name)) {
        let store = move_store(&home).map_err(Refusal::Move)?;
        moved.store = store.moved;
        moved.stranded = store.stranded;
    }
    // Only photos that would be fetched again: losing them is no error.
    if let Some(home) = crate::avatars::cache_home() {
        moved.cache = move_dir(&home, crate::avatars::APP_DIR).unwrap_or(false);
    }
    Ok(moved)
}

/// chronos' single-instance lock (`chronos.lock` in the runtime directory), taken
/// and held: `Ok(None)` when there is no such file or no runtime
/// directory, `Err` when a chronos holds it.
fn hold_former_lock() -> Result<Option<std::fs::File>, Refusal> {
    let Some(path) = crate::control::runtime_dir().map(|d| d.join(format!("{FORMER_NAME}.lock")))
    else {
        return Ok(None);
    };
    let Ok(file) = std::fs::OpenOptions::new().write(true).open(&path) else {
        return Ok(None);
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(Refusal::FormerRuns),
        Err(std::fs::TryLockError::Error(_)) => Ok(None),
    }
}

/// A process named chronos, for what the lock cannot see: builds from
/// before the lock existed, and those on macOS, where it had none.
/// `false` when `pgrep` is missing.
fn former_process_runs() -> bool {
    std::process::Command::new("pgrep")
        .args(["-x", FORMER_NAME])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// What [`move_store`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct StoreMove {
    pub moved: bool,
    pub stranded: Option<PathBuf>,
}

/// The store's move under the data home `home`.
pub(crate) fn move_store(home: &Path) -> io::Result<StoreMove> {
    let new_dir = home.join(crate::store::APP_DIR);
    let old_dir = home.join(FORMER_NAME);
    let dir_moved = move_dir(home, crate::store::APP_DIR)?;
    // Also finishes a move a crash cut short after the directory's rename.
    let files_moved = rename_db_files(&new_dir)?;
    let old_db = old_dir.join(format!("{FORMER_NAME}.sqlite3"));
    Ok(StoreMove {
        moved: dir_moved || files_moved,
        stranded: old_db.exists().then_some(old_db),
    })
}

/// Renames `chronos.sqlite3` and its companions in `dir` to calzero's
/// names, unless calzero's database is already there. The companions go
/// first and the database last, so the database's name says whether the
/// move finished. `true` when something was renamed.
fn rename_db_files(dir: &Path) -> io::Result<bool> {
    let db = crate::store::DB_FILE;
    if !dir.is_dir() || dir.join(db).exists() {
        return Ok(false);
    }
    let mut renamed = false;
    for suffix in ["-wal", "-shm", "-journal", ""] {
        let from = dir.join(format!("{FORMER_NAME}.sqlite3{suffix}"));
        let to = dir.join(format!("{db}{suffix}"));
        if from.exists() && !to.exists() {
            std::fs::rename(&from, &to)?;
            renamed = true;
        }
    }
    Ok(renamed)
}

/// Renames `<home>/chronos` to `<home>/<new>` when the former exists and
/// the latter does not; `true` when it did.
fn move_dir(home: &Path, new: &str) -> io::Result<bool> {
    let (old_dir, new_dir) = (home.join(FORMER_NAME), home.join(new));
    if new_dir.exists() || !old_dir.is_dir() {
        return Ok(false);
    }
    std::fs::rename(&old_dir, &new_dir)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("calzero-legacy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    fn moved() -> StoreMove {
        StoreMove {
            moved: true,
            stranded: None,
        }
    }

    #[test]
    fn the_store_moves_with_its_companions() {
        let home = scratch("store");
        write(&home.join("chronos/chronos.sqlite3"), "db");
        write(&home.join("chronos/chronos.sqlite3-wal"), "wal");
        write(&home.join("chronos/chronos.sqlite3-shm"), "shm");
        assert_eq!(move_store(&home).unwrap(), moved());
        assert!(!home.join("chronos").exists());
        assert_eq!(read(&home.join("calzero/calzero.sqlite3")), "db");
        assert_eq!(read(&home.join("calzero/calzero.sqlite3-wal")), "wal");
        assert_eq!(read(&home.join("calzero/calzero.sqlite3-shm")), "shm");
        // Done once: a second start finds nothing to move.
        assert_eq!(move_store(&home).unwrap(), StoreMove::default());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn an_interrupted_move_is_finished() {
        // Crashed after the directory's rename, before its files'.
        let home = scratch("half-dir");
        write(&home.join("calzero/chronos.sqlite3"), "db");
        write(&home.join("calzero/chronos.sqlite3-wal"), "wal");
        assert_eq!(move_store(&home).unwrap(), moved());
        assert_eq!(read(&home.join("calzero/calzero.sqlite3")), "db");
        assert_eq!(read(&home.join("calzero/calzero.sqlite3-wal")), "wal");
        std::fs::remove_dir_all(&home).unwrap();

        // Crashed after the WAL's rename, before the database's.
        let home = scratch("half-files");
        write(&home.join("calzero/chronos.sqlite3"), "db");
        write(&home.join("calzero/calzero.sqlite3-wal"), "wal");
        assert_eq!(move_store(&home).unwrap(), moved());
        assert_eq!(read(&home.join("calzero/calzero.sqlite3")), "db");
        assert_eq!(read(&home.join("calzero/calzero.sqlite3-wal")), "wal");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn an_existing_store_is_never_replaced_and_the_other_is_reported() {
        let home = scratch("both");
        write(&home.join("chronos/chronos.sqlite3"), "old");
        write(&home.join("calzero/calzero.sqlite3"), "new");
        assert_eq!(
            move_store(&home).unwrap(),
            StoreMove {
                moved: false,
                stranded: Some(home.join("chronos/chronos.sqlite3")),
            }
        );
        assert_eq!(read(&home.join("calzero/calzero.sqlite3")), "new");
        assert_eq!(read(&home.join("chronos/chronos.sqlite3")), "old");
        std::fs::remove_dir_all(&home).unwrap();

        // An empty calzero directory (a store that failed to open) blocks
        // the directory's move, and that is reported too.
        let home = scratch("empty-new");
        write(&home.join("chronos/chronos.sqlite3"), "old");
        std::fs::create_dir_all(home.join("calzero")).unwrap();
        assert!(move_store(&home).unwrap().stranded.is_some());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn nothing_former_means_nothing_moves() {
        let home = scratch("fresh");
        assert_eq!(move_store(&home).unwrap(), StoreMove::default());
        assert!(!move_dir(&home, "calzero").unwrap());
        assert!(!home.join("calzero").exists());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_cache_moves_once() {
        let home = scratch("cache");
        write(&home.join("chronos/avatars/a.img"), "photo");
        assert!(move_dir(&home, "calzero").unwrap());
        assert_eq!(read(&home.join("calzero/avatars/a.img")), "photo");
        write(&home.join("chronos/avatars/b.img"), "later");
        assert!(!move_dir(&home, "calzero").unwrap());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
