//! Opening `history.db`, and replacing it when it is damaged.
//!
//! File names alone tell how far an interrupted replacement got. A new database is made under a
//! `prep` name, becomes installable under a `ready` name, and is installed as the last step. A
//! damaged database is kept under a `corrupt` name and never deleted.

use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use mdctrl_core::{DocumentState, ErrorReport};
use mdctrl_protocol::{DocumentFingerprint, DocumentPath, WorkspaceId};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior, ffi, params};

use super::ids::{is_era, new_era};
use super::schema::{self, Named, meta};
use crate::logging::Log;
use crate::util::Clock;
use crate::workspace::{Anchor, ChangeError, Changes, Fs, FsKind, Host, probe, state_invalid};

const DIRECTORY: &str = ".mdctrl/history";
const ACTIVE: &str = "history.db";
const PREPARED: &str = "history.db.prep-";
const READY: &str = "history.db.ready-";
const CORRUPT: &str = "history.db.corrupt-";
/// Files that SQLite keeps next to a database.
const COMPANIONS: [&str; 3] = ["-journal", "-wal", "-shm"];

/// Nobody else uses the database, so a lock is only left for a moment.
const BUSY_LIMIT: Duration = Duration::from_secs(1);

/// Moment of the work with the database at which a test can make it fail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Step {
    Open,
    Begin,
    /// Before one row is written.
    Write,
    /// Before the transaction ends.
    Commit,
    /// The transaction has ended. A failure stands for a success that was reported as an error.
    Committed,
}

/// Runs before every [`Step`]. An error becomes the result of the step. Replaced in tests.
pub(crate) type StepHook = Arc<dyn Fn(Step) -> rusqlite::Result<()> + Send + Sync>;

/// Where the database is and what it belongs to.
#[derive(Clone)]
pub(crate) struct HistoryPlace {
    fs: Arc<dyn Fs>,
    anchor: Anchor,
    workspace_id: WorkspaceId,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) log: Log,
    /// Whether the write-ahead log works in this directory.
    has_shared_memory: bool,
    pub(super) hook: StepHook,
}

/// Obtained once per process run and database, kept across reconnects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LaunchBinding {
    pub id_era: String,
    pub launch_seq: i64,
}

/// Last recorded state of a document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct KnownPath {
    pub path: DocumentPath,
    pub state: DocumentState,
    /// Last readable content. `None` if it was never readable.
    pub fingerprint: Option<DocumentFingerprint>,
}

/// Result of opening the database at startup.
pub(crate) enum HistoryDatabase {
    Ready {
        connection: Connection,
        binding: LaunchBinding,
        known: Vec<KnownPath>,
    },
    /// No usable database for now.
    Unavailable,
}

/// Why there is no connection.
#[derive(Debug)]
pub(super) enum OpenError {
    /// The files need a decision by the user. Nothing was changed.
    Invalid(ErrorReport),
    /// A later attempt may succeed.
    Unavailable(String),
}

/// Why a database file cannot be used.
enum Problem {
    Damaged(String),
    Other(OpenError),
}

impl From<ChangeError> for OpenError {
    fn from(error: ChangeError) -> Self {
        match error {
            ChangeError::Lost => Self::Invalid(state_invalid(&error.to_string())),
            ChangeError::Failed(error) => Self::from(error),
        }
    }
}

impl From<io::Error> for OpenError {
    fn from(error: io::Error) -> Self {
        // The text of the error can contain a private path.
        Self::Unavailable(error.kind().to_string())
    }
}

impl From<rusqlite::Error> for OpenError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Unavailable(describe(&error))
    }
}

impl<E: Into<OpenError>> From<E> for Problem {
    fn from(error: E) -> Self {
        Self::Other(error.into())
    }
}

/// Returns whether the content of the database is the reason for a failure.
pub(super) fn is_damage(error: &rusqlite::Error) -> bool {
    is_invalid_value(error)
        || matches!(
            error.sqlite_error_code(),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        )
}

/// Returns whether a stored value cannot be read, for example a text that is not UTF-8. SQLite does
/// not check that, and another attempt finds the same value.
pub(super) fn is_invalid_value(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::FromSqlConversionFailure(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::InvalidColumnType(..)
            | rusqlite::Error::Utf8Error(..)
    )
}

/// Describes an error of SQLite without paths and values.
pub(super) fn describe(error: &rusqlite::Error) -> String {
    match error {
        rusqlite::Error::SqliteFailure(error, _) => error.to_string(),
        rusqlite::Error::InvalidPath(_) => "the path is not UTF-8".to_owned(),
        rusqlite::Error::SqlInputError { error, .. } => error.to_string(),
        error => error.to_string(),
    }
}

impl HistoryPlace {
    pub(crate) fn new(host: &Host, anchor: &Anchor, workspace_id: &WorkspaceId) -> Self {
        Self {
            fs: Arc::clone(&host.fs),
            anchor: anchor.clone(),
            workspace_id: workspace_id.clone(),
            clock: Arc::clone(&host.clock),
            log: host.log.clone(),
            has_shared_memory: supports_shared_memory(anchor.root()),
            hook: Arc::clone(&host.history_hook),
        }
    }

    /// Opens the database at startup.
    ///
    /// Fails only when the files need a decision. The server starts without a database, because
    /// reading does not depend on history.
    pub(crate) fn open(&self) -> Result<HistoryDatabase, ErrorReport> {
        let opened = open(self, None).and_then(|mut connection| {
            let (binding, _) = bind(&mut connection, None)?;
            let known = known_paths(&connection, &self.log)?;
            Ok(HistoryDatabase::Ready {
                connection,
                binding,
                known,
            })
        });
        match opened {
            Ok(database) => Ok(database),
            Err(OpenError::Invalid(report)) => Err(report),
            Err(OpenError::Unavailable(reason)) => {
                self.log
                    .error(&format!("history is not available: {reason}"));
                Ok(HistoryDatabase::Unavailable)
            }
        }
    }

    fn changes(&self) -> Changes<'_> {
        Changes::new(self.fs.as_ref(), &self.anchor)
    }

    fn names(&self) -> Result<BTreeSet<String>, OpenError> {
        // Also makes sure that the directory is the one of this workspace.
        let directory = self.changes().place(DIRECTORY)?;
        if self.fs.metadata(&directory, false)?.kind != FsKind::Directory {
            return Err(io::Error::from(io::ErrorKind::NotADirectory).into());
        }
        let entries = self.fs.read_dir(&directory)?.into_iter();
        Ok(entries
            .filter_map(|entry| entry.name.into_string().ok())
            .collect())
    }

    fn now(&self) -> i64 {
        self.clock.now().unix_millis().unwrap_or_default()
    }

    /// Keeps a database and its companions under a `corrupt` name with this number, or with the
    /// next free one.
    fn set_aside(&self, name: &str, stamp: i64) -> Result<(), OpenError> {
        let names = self.names()?;
        let suffixes = [""].into_iter().chain(COMPANIONS);
        let found: Vec<_> = suffixes
            .filter(|suffix| names.contains(&format!("{name}{suffix}")))
            .collect();
        let is_free = |stamp: &i64| {
            let mut found = found.iter();
            found.all(|suffix| !names.contains(&format!("{CORRUPT}{stamp}{suffix}")))
        };
        let Some(stamp) = (stamp..).find(is_free) else {
            return Err(OpenError::Unavailable("no free file name".to_owned()));
        };
        for suffix in &found {
            let kept = file(&format!("{CORRUPT}{stamp}{suffix}"));
            self.changes()
                .rename(&file(&format!("{name}{suffix}")), &kept)?;
        }
        if found.contains(&"") {
            self.log.error(&format!(
                "the history up to now is kept in {}, a new one begins",
                file(&format!("{CORRUPT}{stamp}"))
            ));
        }
        Ok(())
    }
}

/// Path of a file of the history directory, relative to the workspace root.
fn file(name: &str) -> String {
    format!("{DIRECTORY}/{name}")
}

fn stamp_of(ready: &str) -> Option<i64> {
    ready.strip_prefix(READY)?.parse().ok()
}

/// Opens the database. Makes a new one if there is none, or if it is damaged.
///
/// `damaged` is the era of a database in which the caller has found contradictions that the check
/// here does not see. A new one that replaced it already has another era, so it is kept.
pub(super) fn open(place: &HistoryPlace, damaged: Option<&str>) -> Result<Connection, OpenError> {
    (place.hook)(Step::Open)?;
    let names = place.names()?;
    let is_companion = |name: &str| COMPANIONS.iter().any(|suffix| name.ends_with(suffix));
    let mut ready = names
        .iter()
        .filter(|name| name.starts_with(READY) && !is_companion(name));
    let installable = ready.next();
    if ready.next().is_some() {
        return Err(OpenError::Invalid(state_invalid(
            "`.mdctrl/history` has several databases that wait for their installation",
        )));
    }
    for name in names.iter().filter(|name| name.starts_with(PREPARED)) {
        place.changes().remove_file(&file(name))?;
    }
    let mut next = None;
    if let Some(name) = installable {
        match examine(place, name, OpenFlags::SQLITE_OPEN_READ_ONLY) {
            Ok(_) => next = Some(name.clone()),
            Err(Problem::Damaged(reason)) => {
                place.log.error(&format!("{name} is damaged: {reason}"));
                place.set_aside(name, stamp_of(name).unwrap_or_else(|| place.now()))?;
            }
            Err(Problem::Other(error)) => return Err(error),
        }
    }
    let next = match next {
        Some(name) => name,
        None => {
            let is_present = names.contains(ACTIVE);
            if is_present {
                match examine(place, ACTIVE, OpenFlags::SQLITE_OPEN_READ_WRITE) {
                    Ok(connection) => {
                        if damaged.is_none() || era(&connection)?.as_deref() != damaged {
                            return configure(place, connection);
                        }
                    }
                    Err(Problem::Damaged(reason)) => {
                        place.log.error(&format!("history.db is damaged: {reason}"));
                    }
                    Err(Problem::Other(error)) => return Err(error),
                }
            }
            create(place, is_present)?
        }
    };
    // Whatever happens from here on, the next start finds one complete database to install.
    place.set_aside(ACTIVE, stamp_of(&next).unwrap_or_else(|| place.now()))?;
    place.changes().rename(&file(&next), &file(ACTIVE))?;
    match examine(place, ACTIVE, OpenFlags::SQLITE_OPEN_READ_WRITE) {
        Ok(connection) => configure(place, connection),
        Err(Problem::Damaged(reason)) => Err(OpenError::Unavailable(reason)),
        Err(Problem::Other(error)) => Err(error),
    }
}

/// Opens one file and checks that it is a complete history of this workspace.
fn examine(place: &HistoryPlace, name: &str, access: OpenFlags) -> Result<Connection, Problem> {
    let connection = connect(place, name, access)?;
    check(&connection, &place.workspace_id)?;
    Ok(connection)
}

fn connect(place: &HistoryPlace, name: &str, access: OpenFlags) -> Result<Connection, Problem> {
    let path = place.changes().place(&file(name))?;
    let may_create = access.contains(OpenFlags::SQLITE_OPEN_CREATE);
    match probe(place.fs.as_ref(), &path, false)? {
        Some(found) if found.kind == FsKind::File => {}
        None if may_create => {}
        Some(_) => {
            let reason = format!("{name} is not a regular file");
            return Err(OpenError::Unavailable(reason).into());
        }
        None => return Err(io::Error::from(io::ErrorKind::NotFound).into()),
    }
    // Only one thread uses the connection. A link could lead out of the workspace.
    let flags = access | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let connection = Connection::open_with_flags(&path, flags).map_err(explain)?;
    connection.busy_timeout(BUSY_LIMIT).map_err(explain)?;
    // The file may come from somebody else, so nothing in it is executed.
    for (setting, value) in [
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
        (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false),
    ] {
        connection.set_db_config(setting, value).map_err(explain)?;
    }
    if !place.has_shared_memory {
        // The file may still have a write-ahead log from another system. Only a connection that
        // excludes all others can read it without shared memory.
        set_locking(&connection, "EXCLUSIVE").map_err(explain)?;
    }
    Ok(connection)
}

fn explain(error: rusqlite::Error) -> Problem {
    if is_damage(&error) {
        Problem::Damaged(describe(&error))
    } else {
        Problem::Other(error.into())
    }
}

fn check(connection: &Connection, workspace_id: &WorkspaceId) -> Result<(), Problem> {
    let damaged = |reason: &str| Err(Problem::Damaged(reason.to_owned()));
    let verdict: String = connection
        .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
        .map_err(explain)?;
    if verdict != "ok" {
        return damaged("the check of the file failed");
    }
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(explain)?;
    if version > schema::VERSION {
        let report = state_invalid("`.mdctrl/history/history.db` belongs to a later version");
        return Err(OpenError::Invalid(report).into());
    }
    for (table, columns) in schema::TABLES {
        // An empty file is a valid database without tables.
        match connection.prepare(&format!("SELECT {columns} FROM {table}")) {
            Ok(_) => {}
            Err(
                rusqlite::Error::SqlInputError { .. }
                | rusqlite::Error::SqliteFailure(
                    ffi::Error {
                        code: ErrorCode::Unknown,
                        ..
                    },
                    _,
                ),
            ) => return damaged("a table or a column is missing"),
            Err(error) => return Err(explain(error)),
        }
    }
    if version != schema::VERSION {
        return damaged("the version of the tables is missing");
    }
    let Some(owner) = read_meta(connection, meta::WORKSPACE_ID).map_err(explain)? else {
        return damaged("the workspace is missing");
    };
    if owner != workspace_id.as_ref() {
        let report = state_invalid("`.mdctrl/history/history.db` belongs to another workspace");
        return Err(OpenError::Invalid(report).into());
    }
    let era = read_meta(connection, meta::ID_ERA).map_err(explain)?;
    let launch = read_meta(connection, meta::LAUNCH_SEQ).map_err(explain)?;
    if !era.is_some_and(|era| is_era(&era)) || launch.and_then(|text| parse_launch(&text)).is_none()
    {
        return damaged("the numbering is missing");
    }
    Ok(())
}

/// Reads the name of a checked database.
pub(super) fn era(connection: &Connection) -> rusqlite::Result<Option<String>> {
    read_meta(connection, meta::ID_ERA)
}

fn read_meta(connection: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    let mut statement = connection.prepare("SELECT value FROM history_meta WHERE key = ?1")?;
    let mut rows = statement.query([key])?;
    rows.next()?.map(|row| row.get(0)).transpose()
}

fn write_meta(connection: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO history_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [key, value],
    )?;
    Ok(())
}

fn parse_launch(text: &str) -> Option<i64> {
    text.parse().ok().filter(|launch| *launch >= 0)
}

/// Prepares a checked database for writing.
fn configure(place: &HistoryPlace, connection: Connection) -> Result<Connection, OpenError> {
    if place.has_shared_memory {
        set_durable(&connection, "WAL")?;
    } else {
        set_durable(&connection, "DELETE")?;
        // Others may read the database again.
        set_locking(&connection, "NORMAL")?;
    }
    connection.pragma_update(None, "foreign_keys", true)?;
    Ok(connection)
}

fn set_locking(connection: &Connection, mode: &str) -> rusqlite::Result<()> {
    connection.pragma_update_and_check(None, "locking_mode", mode, |_| Ok(()))
}

fn set_durable(connection: &Connection, journal_mode: &str) -> rusqlite::Result<()> {
    // SQLite answers with the mode in use, which can be another one. All of them are safe.
    connection.pragma_update_and_check(None, "journal_mode", journal_mode, |_| Ok(()))?;
    connection.pragma_update(None, "synchronous", "FULL")
}

/// Makes a complete empty database and returns its `ready` name.
fn create(place: &HistoryPlace, is_replacement: bool) -> Result<String, OpenError> {
    let stamp = place.now();
    let prepared = format!("{PREPARED}{stamp}");
    let era = new_era(place.clock.as_ref());
    let made = fill(place, &prepared, &era, is_replacement).and_then(|()| {
        // Only a second connection proves that the file is complete without this one.
        let connection = examine(place, &prepared, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let found = read_meta(&connection, meta::ID_ERA).map_err(explain)?;
        if found.as_ref() != Some(&era) {
            return Err(Problem::Damaged(
                "the new file has other content".to_owned(),
            ));
        }
        Ok(())
    });
    if let Err(problem) = made {
        // The next start would remove it as well.
        let _ = place.changes().remove_file(&file(&prepared));
        return Err(match problem {
            Problem::Damaged(reason) => OpenError::Unavailable(reason),
            Problem::Other(error) => error,
        });
    }
    let ready = format!("{READY}{stamp}");
    place.changes().rename(&file(&prepared), &file(&ready))?;
    Ok(ready)
}

fn fill(place: &HistoryPlace, name: &str, era: &str, is_replacement: bool) -> Result<(), Problem> {
    let access = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
    let mut connection = connect(place, name, access)?;
    // Everything is in one file then, so that a rename moves all of it.
    set_durable(&connection, "DELETE")?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute_batch(schema::CREATE)?;
    transaction.pragma_update(None, "user_version", schema::VERSION)?;
    write_meta(
        &transaction,
        meta::WORKSPACE_ID,
        place.workspace_id.as_ref(),
    )?;
    write_meta(&transaction, meta::ID_ERA, era)?;
    write_meta(&transaction, meta::LAUNCH_SEQ, "0")?;
    if is_replacement {
        write_meta(&transaction, meta::RESTORED_FROM, "new")?;
    }
    transaction.commit()?;
    connection.close().map_err(|(_, error)| error)?;
    Ok(())
}

/// Finds the numbers under which this process run writes. The second value tells whether they are
/// new.
///
/// Only the first use of a database in a run counts as a launch. Later connections need the keys
/// that this run has left there, to find out how an interrupted transaction ended.
pub(super) fn bind(
    connection: &mut Connection,
    current: Option<&LaunchBinding>,
) -> rusqlite::Result<(LaunchBinding, bool)> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Checked when the database was opened.
    let id_era = read_meta(&transaction, meta::ID_ERA)?.unwrap_or_default();
    if let Some(current) = current.filter(|current| current.id_era == id_era) {
        return Ok((current.clone(), false));
    }
    let last = read_meta(&transaction, meta::LAUNCH_SEQ)?;
    let last = last
        .and_then(|text| parse_launch(&text))
        .unwrap_or_default();
    let launch_seq = last.saturating_add(1);
    write_meta(&transaction, meta::LAUNCH_SEQ, &launch_seq.to_string())?;
    transaction.execute("DELETE FROM applied_inputs", params![])?;
    transaction.commit()?;
    Ok((LaunchBinding { id_era, launch_seq }, true))
}

/// Reads the last recorded state of every document.
pub(super) fn known_paths(connection: &Connection, log: &Log) -> rusqlite::Result<Vec<KnownPath>> {
    let mut statement = connection.prepare("SELECT path, current_state, fingerprint FROM paths")?;
    let mut rows = statement.query([])?;
    let mut known = Vec::new();
    let mut invalid = 0_usize;
    while let Some(row) = rows.next()? {
        let (path, state, fingerprint) = match <(String, String, Option<String>)>::try_from(row) {
            Ok(values) => values,
            Err(error) if is_invalid_value(&error) => {
                invalid += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        let fingerprint = fingerprint.map(DocumentFingerprint::new).transpose();
        match (
            DocumentPath::new(path),
            DocumentState::parse(&state),
            fingerprint,
        ) {
            (Ok(path), Some(state), Ok(fingerprint)) => known.push(KnownPath {
                path,
                state,
                fingerprint,
            }),
            _ => invalid += 1,
        }
    }
    if invalid > 0 {
        log.error(&format!("history has {invalid} paths that are not valid"));
    }
    Ok(known)
}

/// Returns whether the write-ahead log works in this directory. It needs memory that all users of
/// the file share, which network file systems and Windows drives inside WSL do not offer.
fn supports_shared_memory(root: &Path) -> bool {
    if cfg!(windows) {
        // A canonical path, so a mapped drive appears under its network name.
        return !root.to_string_lossy().starts_with(r"\\?\UNC\");
    }
    // Other systems without this file count as local.
    std::fs::read_to_string("/proc/self/mounts").map_or(true, |mounts| !is_remote(&mounts, root))
}

/// Looks up the file system of a directory in the list of mounts.
fn is_remote(mounts: &str, directory: &Path) -> bool {
    const REMOTE: [&str; 9] = [
        "9p", "afs", "ceph", "cifs", "drvfs", "ncpfs", "smb3", "smbfs", "virtiofs",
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
#[path = "open_tests.rs"]
mod tests;
