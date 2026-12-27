//! What every SQLite database of a workspace has in common.
//!
//! Database files can come from somebody else, so nothing in them is executed, and a link is never
//! followed.

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags};

/// Files that SQLite keeps next to a database.
pub(crate) const COMPANIONS: [&str; 3] = ["-journal", "-wal", "-shm"];

/// Nobody else uses the database, so a lock is only left for a moment.
const BUSY_LIMIT: Duration = Duration::from_secs(1);

/// Held while a connection is opened, because extensions are chosen for the whole process.
static OPENING: Mutex<()> = Mutex::new(());

/// Opens a database for use by one thread at a time.
pub(crate) fn open_connection(path: &Path, access: OpenFlags) -> rusqlite::Result<Connection> {
    let _guard = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
    configure(Connection::open_with_flags(path, flags(access))?)
}

/// Opens a database whose tables use the tokenizer `simple`.
///
/// The extension reads the database while it is opened, before any setting can be made. Other
/// databases are therefore opened without it. Where shared memory does not work, a write-ahead log
/// left by another system can be read only if this process keeps its index in its own memory.
pub(crate) fn open_with_tokenizer(
    path: &Path,
    access: OpenFlags,
    has_shared_memory: bool,
) -> rusqlite::Result<Connection> {
    let _guard = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
    libsimple::enable_auto_extension()?;
    let opened = if cfg!(unix) && !has_shared_memory {
        Connection::open_with_flags_and_vfs(path, flags(access), "unix-excl")
    } else {
        Connection::open_with_flags(path, flags(access))
    };
    libsimple::disable_auto_extension()?;
    configure(opened?)
}

fn flags(access: OpenFlags) -> OpenFlags {
    // A link could lead out of the workspace.
    access | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW
}

fn configure(connection: Connection) -> rusqlite::Result<Connection> {
    connection.busy_timeout(BUSY_LIMIT)?;
    for (setting, value) in [
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
        (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false),
    ] {
        connection.set_db_config(setting, value)?;
    }
    Ok(connection)
}

pub(crate) fn set_locking(connection: &Connection, mode: &str) -> rusqlite::Result<()> {
    connection.pragma_update_and_check(None, "locking_mode", mode, |_| Ok(()))
}

/// Returns whether the content of the database is the reason for a failure.
pub(crate) fn is_damage(error: &rusqlite::Error) -> bool {
    is_invalid_value(error)
        || matches!(
            error.sqlite_error_code(),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        )
}

/// Returns whether a stored value cannot be read, for example a text that is not UTF-8. SQLite does
/// not check that, and another attempt finds the same value.
pub(crate) fn is_invalid_value(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::FromSqlConversionFailure(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::InvalidColumnType(..)
            | rusqlite::Error::Utf8Error(..)
    )
}

/// Describes an error of SQLite without paths and values.
pub(crate) fn describe(error: &rusqlite::Error) -> String {
    match error {
        rusqlite::Error::SqliteFailure(error, _) => error.to_string(),
        rusqlite::Error::InvalidPath(_) => "the path is not UTF-8".to_owned(),
        rusqlite::Error::SqlInputError { error, .. } => error.to_string(),
        error => error.to_string(),
    }
}

/// Returns whether the write-ahead log works in this directory. It needs memory that all users of
/// the file share, which network file systems and Windows drives inside WSL do not offer.
pub(crate) fn supports_shared_memory(root: &Path) -> bool {
    if cfg!(windows) {
        // A canonical path, so a mapped drive appears under its network name.
        return !root.to_string_lossy().starts_with(r"\\?\UNC\");
    }
    // Other systems without this file count as local.
    std::fs::read_to_string("/proc/self/mounts").map_or(true, |mounts| !is_remote(&mounts, root))
}

/// Looks up the file system of a directory in the list of mounts.
fn is_remote(mounts: &str, directory: &Path) -> bool {
    const REMOTE: [&str; 12] = [
        "9p", "afs", "ceph", "cifs", "drvfs", "ncpfs", "prl_fs", "smb3", "smbfs", "vboxsf",
        "virtiofs", "vmhgfs",
    ];
    let mounted = mounts.lines().filter_map(|line| {
        let mut fields = line.split(' ').skip(1);
        let (target, kind) = (fields.next()?, fields.next()?);
        let target = target.replace("\\040", " ");
        directory
            .starts_with(&target)
            .then_some((target.len(), kind))
    });
    // The longest target is the innermost one, and the last mount covers earlier ones.
    let innermost = mounted.max_by_key(|(length, _)| *length);
    innermost.is_some_and(|(_, kind)| {
        REMOTE.contains(&kind) || kind.starts_with("nfs") || kind.starts_with("fuse.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mounts_without_shared_memory_are_recognized() {
        let mounts = "\
/dev/sdc / ext4 rw 0 0
drives /mnt/e 9p rw 0 0
/dev/sdd /mnt/e/local ext4 rw 0 0
server:/x /net/my\\040files nfs4 rw 0 0
none /mnt/wsl tmpfs rw 0 0
sshfs /ssh fuse.sshfs rw 0 0
/dev/sde /over ext4 rw 0 0
//s/x /over cifs rw 0 0
share /media/sf_x vboxsf rw 0 0
";
        for (path, expected) in [
            ("/home/x", false),
            ("/mnt/e/work", true),
            ("/mnt/e", true),
            ("/mnt/east", false),
            ("/mnt/e/local/x", false),
            ("/net/my files/x", true),
            ("/ssh/x", true),
            ("/over/x", true),
            ("/media/sf_x/a", true),
        ] {
            assert_eq!(is_remote(mounts, Path::new(path)), expected, "{path}");
        }
        assert!(!is_remote("", Path::new("/x")));
    }
}
