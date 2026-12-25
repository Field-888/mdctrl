//! Files of the index: opening and checking `index.db`, and making a new database.
//!
//! A new database is made under a temporary name and gets its final name when it is complete, see
//! [`switch`](super::switch). The index can always be built again, so a file that cannot be used
//! counts as missing.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use mdctrl_core::ErrorReport;
use mdctrl_core::workspace::{IndexConfig, IndexWeights, Tokenizer};
use mdctrl_protocol::domain::index::IndexStatus;
use mdctrl_protocol::{IndexVersion, Timestamp};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};

use super::PathTable;
use super::extract::EXTRACT_VERSION;
use super::rows;
use super::schema::{self, meta, read_meta, write_meta};
use super::task::{Published, StatusBoard};
use crate::assembly::QUERY_THREADS;
use crate::dispatch::{ServerError, report_to_error_info};
use crate::logging::Log;
use crate::model::rules_version;
use crate::util::Clock;
use crate::util::sqlite::{
    COMPANIONS, describe, is_damage, open_with_tokenizer, supports_shared_memory,
};
use crate::workspace::{Anchor, ChangeError, Changes, Fs, FsKind, Host, probe};

pub(super) const ACTIVE: &str = ".mdctrl/cache/index.db";
pub(super) const TEMPORARY: &str = ".mdctrl/cache/tmp";

/// Moment of the work with the database at which a test can wait or make it fail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum IndexStep {
    /// Before the existing database is opened.
    Open,
    /// Before the whole database is read.
    Examine,
    Create,
    /// Before one document is written.
    Write,
    /// Before the messages are followed that have arrived during the work.
    Follow,
    /// Before the files are looked up that links lead to.
    Links,
    /// Before the texts are taken out of a changed document.
    Extract,
    /// Before a transaction with changes is committed.
    Commit,
    /// The transaction is committed, and nobody was told yet.
    Committed,
    /// The paths of the new version are published, and its state is not.
    Published,
    Verify,
    /// Before the queries have to end, so that the files can be exchanged.
    Switch,
    /// Before the first file is changed that has its final name.
    Install,
    /// The new database has its final name.
    Installed,
    /// The new database is in use, and nobody was told yet.
    Switched,
}

/// How long the exchange of two databases waits for queries that still read.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SwitchWaits {
    pub readers: Duration,
    /// Pause before another attempt.
    pub pause: Duration,
}

impl Default for SwitchWaits {
    fn default() -> Self {
        Self {
            readers: Duration::from_secs(10),
            pause: Duration::from_secs(5),
        }
    }
}

/// Runs before every [`IndexStep`]. An error becomes the result of the step. Replaced in tests.
pub(crate) type IndexHook = Arc<dyn Fn(IndexStep) -> rusqlite::Result<()> + Send + Sync>;

/// Where the index is and how it is built.
#[derive(Clone)]
pub(crate) struct IndexPlace {
    pub(super) fs: Arc<dyn Fs>,
    anchor: Anchor,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) log: Log,
    pub(super) has_shared_memory: bool,
    pub(super) tokenizer: Tokenizer,
    pub(super) weights: IndexWeights,
    pub(super) hook: IndexHook,
    pub(super) waits: SwitchWaits,
}

/// Index as the services find it at startup.
pub(crate) enum IndexAccess {
    /// `None` when there is no database that can be read.
    Full(Box<IndexPlace>, Option<Box<OpenedIndex>>),
    /// Read once and closed again.
    Inspect(Box<IndexStatus>),
}

/// Database in use.
pub(crate) struct OpenedIndex {
    pub(super) writer: Connection,
    pub(super) readers: Vec<Connection>,
    pub(super) published: Published,
    pub(super) paths: Arc<PathTable>,
    /// As in [`schema::tokenizer_name`].
    pub(super) tokenizer: Option<String>,
}

/// Why a database cannot be used. Contains no path outside of the workspace.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct Unusable(pub String);

impl From<rusqlite::Error> for Unusable {
    fn from(error: rusqlite::Error) -> Self {
        Self(describe(&error))
    }
}

impl From<io::Error> for Unusable {
    fn from(error: io::Error) -> Self {
        // The text of the error can contain a private path.
        Self(error.kind().to_string())
    }
}

impl From<ChangeError> for Unusable {
    fn from(error: ChangeError) -> Self {
        match error {
            ChangeError::Lost => Self(error.to_string()),
            ChangeError::Failed(error) => error.into(),
        }
    }
}

/// Identifies everything that decides which texts are taken out of a content.
fn extract_key() -> String {
    format!("{EXTRACT_VERSION}-{}", rules_version())
}

impl IndexPlace {
    /// As on a file system of another computer.
    #[cfg(test)]
    pub(crate) fn without_shared_memory(self) -> Self {
        Self {
            has_shared_memory: false,
            ..self
        }
    }

    pub(crate) fn new(host: &Host, anchor: &Anchor, config: &IndexConfig) -> Self {
        Self {
            fs: Arc::clone(&host.fs),
            anchor: anchor.clone(),
            clock: Arc::clone(&host.clock),
            log: host.log.clone(),
            has_shared_memory: supports_shared_memory(anchor.root()),
            tokenizer: config.tokenizer,
            weights: config.weights.clone(),
            hook: Arc::clone(&host.index_hook),
            waits: host.index_waits,
        }
    }

    /// Opens the index at startup. Nothing that goes wrong here keeps the server from starting.
    pub(crate) fn open(self) -> IndexAccess {
        let opened = match self.recover().and_then(|()| self.open_existing()) {
            Ok(opened) => opened,
            Err(Unusable(reason)) => {
                self.log.warn(&format!(
                    "index.db cannot be used and is built again: {reason}"
                ));
                None
            }
        };
        IndexAccess::Full(Box::new(self), opened.map(Box::new))
    }

    pub(super) fn open_existing(&self) -> Result<Option<OpenedIndex>, Unusable> {
        (self.hook)(IndexStep::Open)?;
        if !self.exists(ACTIVE)? {
            return Ok(None);
        }
        let connection = self.connect(ACTIVE, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        check(&connection)?;
        self.attach(connection).map(Some)
    }

    /// Reads what clients would see of a database, and changes nothing.
    pub(super) fn look_at(&self, name: &str) -> Result<Published, Unusable> {
        let connection = self.connect(name, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check(&connection)?;
        published(&connection)
    }

    /// Reads the state of the index and changes nothing.
    pub(crate) fn inspect(self) -> IndexAccess {
        let found = self.published();
        let failure = found.as_ref().err().map(|Unusable(reason)| {
            let reason = format!("index.db cannot be used: {reason}");
            report_to_error_info(ErrorReport::new(ServerError::IndexFailed { reason }))
        });
        let board = StatusBoard::new(Arc::clone(&self.clock), found.ok().flatten());
        if let Some(failure) = failure {
            board.fail(None, failure);
        }
        IndexAccess::Inspect(Box::new(board.status()))
    }

    fn published(&self) -> Result<Option<Published>, Unusable> {
        // After an interruption, the last one that was in use can have another name.
        let Some(name) = self.current() else {
            return Ok(None);
        };
        if !self.exists(&name)? {
            return Ok(None);
        }
        self.look_at(&name).map(Some)
    }

    pub(super) fn changes(&self) -> Changes<'_> {
        Changes::new(self.fs.as_ref(), &self.anchor)
    }

    /// Returns whether anything has this name.
    pub(super) fn exists(&self, name: &str) -> Result<bool, Unusable> {
        let path = self.changes().place(name)?;
        Ok(probe(self.fs.as_ref(), &path, false)?.is_some())
    }

    pub(super) fn connect(&self, name: &str, access: OpenFlags) -> Result<Connection, Unusable> {
        let path = self.changes().place(name)?;
        let may_create = access.contains(OpenFlags::SQLITE_OPEN_CREATE);
        match probe(self.fs.as_ref(), &path, false)? {
            Some(found) if found.kind == FsKind::File => {}
            None if may_create => {}
            Some(_) => return Err(Unusable("it is not a regular file".to_owned())),
            None => return Err(io::Error::from(io::ErrorKind::NotFound).into()),
        }
        Ok(open_with_tokenizer(&path, access, self.has_shared_memory)?)
    }

    /// Prepares a checked database for one writer and several readers.
    pub(super) fn attach(&self, mut writer: Connection) -> Result<OpenedIndex, Unusable> {
        let mode = if self.has_shared_memory {
            "WAL"
        } else {
            "DELETE"
        };
        writer.pragma_update_and_check(None, "journal_mode", mode, |_| Ok(()))?;
        writer.pragma_update(None, "synchronous", "NORMAL")?;
        writer.pragma_update(None, "foreign_keys", true)?;
        expire(&mut writer)?;
        // From here on the writer has read the database and stays open. Without that, readers that
        // open at the same time can find it busy.
        let published = published(&writer)?;
        let paths = Arc::new(rows::path_table(&writer, published.version)?);
        let tokenizer = read_meta(&writer, meta::TOKENIZER)?;
        let mut readers = Vec::new();
        for _ in 0..QUERY_THREADS {
            let reader = self.connect(ACTIVE, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            read_meta(&reader, meta::INDEX_VERSION)?;
            readers.push(reader);
        }
        Ok(OpenedIndex {
            writer,
            readers,
            published,
            paths,
            tokenizer,
        })
    }

    /// Makes an empty database under a temporary name.
    pub(super) fn create(&self) -> Result<(Candidate<'_>, Connection), Unusable> {
        (self.hook)(IndexStep::Create)?;
        let mut stamp = self.clock.now().unix_millis().unwrap_or_default();
        while self.exists(&candidate(stamp))? {
            stamp += 1;
        }
        // Exists before the file, so that a failure removes it.
        let candidate = Candidate {
            place: self,
            name: candidate(stamp),
        };
        let access = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
        let connection = candidate.connect(access)?;
        schema::create(&connection, self.tokenizer)?;
        Ok((candidate, connection))
    }

    /// Fails when somebody still uses a database, because then its log belongs to it.
    pub(super) fn require_closed(&self, name: &str) -> Result<(), Unusable> {
        for suffix in COMPANIONS {
            if self.exists(&format!("{name}{suffix}"))? {
                return Err(Unusable("a database is still in use".to_owned()));
            }
        }
        Ok(())
    }

    /// Removes the closed database that was in use.
    pub(super) fn discard(&self) -> Result<(), Unusable> {
        self.remove(ACTIVE)
    }

    /// Removes a database and what SQLite keeps next to it.
    pub(super) fn remove(&self, name: &str) -> Result<(), Unusable> {
        // The database goes first. Without it, the others have no meaning.
        for suffix in [""].into_iter().chain(COMPANIONS) {
            let name = format!("{name}{suffix}");
            if self.exists(&name)? {
                self.changes().remove_file(&name)?;
            }
        }
        Ok(())
    }
}

fn candidate(stamp: i64) -> String {
    format!("{TEMPORARY}/index-{stamp}.db")
}

/// Database that is not in use yet. Removed when it is dropped.
pub(super) struct Candidate<'a> {
    pub(super) place: &'a IndexPlace,
    /// Relative to the workspace.
    pub(super) name: String,
}

impl Drop for Candidate<'_> {
    fn drop(&mut self) {
        if let Err(Unusable(reason)) = self.place.remove(&self.name) {
            // The next start tries again.
            self.place
                .log
                .warn(&format!("cannot remove an unfinished index: {reason}"));
        }
    }
}

impl Candidate<'_> {
    fn connect(&self, access: OpenFlags) -> Result<Connection, Unusable> {
        let connection = self.place.connect(&self.name, access)?;
        // An interrupted build is thrown away, so nothing has to be durable before the end.
        connection.pragma_update_and_check(None, "journal_mode", "MEMORY", |_| Ok(()))?;
        connection.pragma_update(None, "synchronous", "OFF")?;
        connection.pragma_update(None, "foreign_keys", true)?;
        Ok(connection)
    }

    /// Writes the description of a complete database and makes the whole file durable. Can be
    /// repeated with other values.
    pub(super) fn seal(
        &self,
        version: IndexVersion,
        weights: &IndexWeights,
        is_covered: bool,
    ) -> Result<(), Unusable> {
        let mut connection = self.connect(OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let now = self.place.clock.now();
        // The end of the transaction flushes everything that was written before as well.
        connection.pragma_update(None, "synchronous", "FULL")?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (key, value) in [
            (meta::INDEX_VERSION, version.0.to_string().as_str()),
            (meta::BUILT_AT, now.as_str()),
            (meta::UPDATED_AT, now.as_str()),
            (
                meta::TOKENIZER,
                schema::tokenizer_name(self.place.tokenizer),
            ),
            (meta::WEIGHTS, &schema::encode_weights(weights)),
            (meta::EXTRACT_KEY, &extract_key()),
            (meta::COVERAGE_COMPLETE, if is_covered { "1" } else { "0" }),
        ] {
            write_meta(&transaction, key, value)?;
        }
        transaction.commit()?;
        connection.close().map_err(|(_, error)| error)?;
        self.place.require_closed(&self.name)
    }
}

/// Checks that a file looks like an index that this version can read. Takes the same time for every
/// size. [`is_intact`] reads the whole file.
fn check(connection: &Connection) -> Result<(), Unusable> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version != schema::VERSION {
        return Err(Unusable("it has another version".to_owned()));
    }
    for (table, columns) in schema::TABLES {
        connection
            .prepare(&format!("SELECT {columns} FROM {table}"))
            .map_err(|_| Unusable(format!("the table {table} cannot be read")))?;
    }
    let weights = read_meta(connection, meta::WEIGHTS)?;
    if weights
        .and_then(|text| schema::decode_weights(&text))
        .is_none()
    {
        return Err(Unusable("the weights are missing".to_owned()));
    }
    Ok(())
}

/// Reads the whole database and returns whether it is consistent. Takes seconds for a large one.
pub(super) fn is_intact(connection: &Connection) -> rusqlite::Result<bool> {
    let verdict = connection.query_row("PRAGMA quick_check(1)", [], |row| row.get::<_, String>(0));
    match verdict {
        Ok(verdict) => Ok(verdict == "ok"),
        Err(error) if is_damage(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Reads what clients see of a checked database.
pub(super) fn published(connection: &Connection) -> Result<Published, Unusable> {
    let version = read_meta(connection, meta::INDEX_VERSION)?;
    let version = version.and_then(|text| text.parse().ok());
    let version = version.filter(|version| *version > 0);
    let updated_at = read_meta(connection, meta::UPDATED_AT)?;
    let updated_at = updated_at.and_then(|text| Timestamp::new(text).ok());
    let (Some(version), Some(updated_at)) = (version, updated_at) else {
        return Err(Unusable("its description is incomplete".to_owned()));
    };
    let is_covered = read_meta(connection, meta::COVERAGE_COMPLETE)?.as_deref() == Some("1");
    Ok(Published {
        version: IndexVersion(version),
        documents: rows::count(connection)?,
        coverage: rows::coverage(connection, is_covered, updated_at)?,
    })
}

/// Marks every document as out of date when its texts were taken out by other rules. They can be
/// searched until they are replaced.
fn expire(connection: &mut Connection) -> Result<(), Unusable> {
    let key = extract_key();
    if read_meta(connection, meta::EXTRACT_KEY)?.as_ref() == Some(&key) {
        return Ok(());
    }
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute("UPDATE documents SET fingerprint = NULL, stale = 1", [])?;
    write_meta(&transaction, meta::EXTRACT_KEY, &key)?;
    transaction.commit()?;
    Ok(())
}
