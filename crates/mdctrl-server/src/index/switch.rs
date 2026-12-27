//! Exchanging the database in use for a complete new one.
//!
//! A record on disk tells how far the exchange is, so the files of two databases are never mixed.
//! The next start ends an exchange that was interrupted, and an exchange that fails goes back by
//! the same rules.

use std::cmp::Reverse;
use std::io;
use std::sync::Arc;
use std::time::Instant;

use mdctrl_protocol::{IndexVersion, Timestamp};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use super::job::Halt;
use super::open::{ACTIVE, Candidate, IndexPlace, IndexStep, OpenedIndex, TEMPORARY, Unusable};
use super::rebuild::{BuildError, find_samples};
use super::task::Published;
use super::writer::Worker;
use crate::dispatch::WorkerInbox;
use crate::util::sqlite::{COMPANIONS, describe};
use crate::workspace::read_direct;

const RECORD: &str = ".mdctrl/cache/index.switch.json";
const RECORD_LIMIT: u64 = 4096;
/// Names in the record are relative to this directory.
const CACHE: &str = ".mdctrl/cache/";
/// Attempts to find a moment in which nobody reads.
const ATTEMPTS: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SwitchPhase {
    /// Files may have been renamed. The old database still counts.
    Prepared,
    /// The new database counts.
    Completed,
}

#[derive(Debug, Serialize, Deserialize)]
struct SwitchRecord {
    phase: SwitchPhase,
    /// Zero without an old database.
    active_version: IndexVersion,
    candidate: String,
    candidate_version: IndexVersion,
    /// Name of the old database during the exchange.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backup: Option<String>,
    updated_at: Timestamp,
}

impl SwitchRecord {
    /// Refuses names that this program does not give, because they could lead anywhere.
    fn parse(bytes: &[u8]) -> Option<Self> {
        let record: Self = serde_json::from_slice(bytes).ok()?;
        let version = record.active_version;
        let backup = (version != IndexVersion(0)).then(|| short(&backup(version)).to_owned());
        (record.backup == backup).then_some(record)
    }

    /// Name of the old database, relative to the workspace.
    fn backup(&self) -> Option<String> {
        let backup = self.backup.as_ref();
        backup.map(|name| format!("{CACHE}{name}"))
    }
}

/// What the record on disk says.
enum Found {
    Nothing,
    Record(SwitchRecord),
    /// It is damaged, or it cannot be read.
    Unreadable,
}

fn backup(version: IndexVersion) -> String {
    format!("{TEMPORARY}/index-backup-{}.db", version.0)
}

fn short(name: &str) -> &str {
    name.strip_prefix(CACHE).unwrap_or(name)
}

/// Kind of a file in the directory for temporary files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Leftover {
    Candidate,
    /// With its version.
    Backup(u64),
}

/// Recognizes the names of databases that are not in use, and of what SQLite keeps next to them.
/// Returns also whether it is the database itself.
fn leftover(name: &str) -> Option<(Leftover, bool)> {
    let stem = COMPANIONS
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix));
    let number = stem.unwrap_or(name).strip_prefix("index-")?;
    let number = number.strip_suffix(".db")?;
    let is_number =
        |text: &str| !text.is_empty() && text.bytes().all(|found| found.is_ascii_digit());
    let kind = match number.strip_prefix("backup-") {
        Some(version) if is_number(version) => Leftover::Backup(version.parse().ok()?),
        None if is_number(number) => Leftover::Candidate,
        _ => return None,
    };
    Some((kind, stem.is_none()))
}

impl IndexPlace {
    fn record(&self) -> Found {
        let bytes = self.changes().place(RECORD).map(|path| {
            let read = read_direct(self.fs.as_ref(), &path, RECORD_LIMIT);
            read.map(|(bytes, _)| bytes)
        });
        match bytes {
            Ok(Ok(bytes)) => SwitchRecord::parse(&bytes).map_or(Found::Unreadable, Found::Record),
            Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => Found::Nothing,
            _ => Found::Unreadable,
        }
    }

    fn write_record(&self, record: &SwitchRecord) -> Result<(), Unusable> {
        let bytes = serde_json::to_vec_pretty(record)
            .map_err(|_| Unusable("cannot encode the record".to_owned()))?;
        Ok(self.changes().replace(RECORD, &bytes)?)
    }

    /// Name of the database that counts, whether it exists or not. Changes nothing.
    pub(super) fn current(&self) -> Option<String> {
        if let Found::Record(record) = self.record()
            && record.phase == SwitchPhase::Prepared
        {
            let backup = record.backup()?;
            if self.exists(&backup).unwrap_or_default() {
                return Some(backup);
            }
        }
        Some(ACTIVE.to_owned())
    }

    /// Ends an exchange that was interrupted or has failed. All databases must be closed. After
    /// that, `index.db` is the one that counts, if there is any.
    pub(super) fn recover(&self) -> Result<(), Unusable> {
        match self.record() {
            Found::Nothing => {}
            Found::Record(record) if record.phase == SwitchPhase::Completed => {}
            Found::Record(record) => match record.backup() {
                Some(backup) if self.exists(&backup)? => self.restore(&backup)?,
                // The old one has kept its name.
                Some(_) => {}
                // Nobody has ever seen a version.
                None => self.remove(ACTIVE)?,
            },
            Found::Unreadable => self.choose()?,
        }
        self.finish_switch();
        Ok(())
    }

    fn restore(&self, backup: &str) -> Result<(), Unusable> {
        self.remove(ACTIVE)?;
        Ok(self.changes().rename(backup, ACTIVE)?)
    }

    /// Finds a database that can be used when nothing tells which one counts.
    fn choose(&self) -> Result<(), Unusable> {
        if self.look_at(ACTIVE).is_ok() {
            return Ok(());
        }
        let mut backups = Vec::new();
        for (name, kind, is_database) in self.leftovers()? {
            if let (Leftover::Backup(version), true) = (kind, is_database) {
                backups.push((Reverse(version), name));
            }
        }
        backups.sort();
        for (_, name) in backups {
            if self.look_at(&name).is_ok() {
                return self.restore(&name);
            }
        }
        Ok(())
    }

    /// Files of databases that are not in use, with their names relative to the workspace.
    fn leftovers(&self) -> Result<Vec<(String, Leftover, bool)>, Unusable> {
        let directory = self.changes().place(TEMPORARY)?;
        let entries = self.fs.read_dir(&directory)?.into_iter();
        let found = entries.filter_map(|entry| {
            let name = entry.name.to_str()?;
            let (kind, is_database) = leftover(name)?;
            Some((format!("{TEMPORARY}/{name}"), kind, is_database))
        });
        Ok(found.collect())
    }

    /// Removes what an exchange leaves behind. The record goes last, because it says what the
    /// others are.
    pub(super) fn finish_switch(&self) {
        let removed = || -> Result<(), Unusable> {
            for (name, ..) in self.leftovers()? {
                self.changes().remove_file(&name)?;
            }
            self.forget_switch()
        };
        if let Err(Unusable(reason)) = removed() {
            // The next exchange or the next start tries again.
            self.log
                .warn(&format!("cannot remove an unused index: {reason}"));
        }
    }

    fn forget_switch(&self) -> Result<(), Unusable> {
        if self.exists(RECORD)? {
            self.changes().remove_file(RECORD)?;
        }
        Ok(())
    }
}

impl Candidate<'_> {
    /// Notes that the exchange begins. After that, only [`Self::install`] or
    /// [`IndexPlace::recover`] may follow. `active` is the version of the database in use.
    fn prepare(
        &self,
        active: Option<IndexVersion>,
        version: IndexVersion,
    ) -> Result<SwitchRecord, Unusable> {
        let place = self.place;
        // With the new record, an old backup would be taken for the database in use.
        for (name, kind, _) in place.leftovers()? {
            if matches!(kind, Leftover::Backup(_)) {
                place.changes().remove_file(&name)?;
            }
        }
        let record = SwitchRecord {
            phase: SwitchPhase::Prepared,
            active_version: active.unwrap_or(IndexVersion(0)),
            candidate: short(&self.name).to_owned(),
            candidate_version: version,
            backup: active.map(|version| short(&backup(version)).to_owned()),
            updated_at: place.clock.now(),
        };
        place.write_record(&record)?;
        Ok(record)
    }

    /// Gives the closed database its final name and opens it. The one before must be closed too,
    /// and stays as a backup.
    fn install(&self, mut record: SwitchRecord) -> Result<OpenedIndex, Unusable> {
        let place = self.place;
        (place.hook)(IndexStep::Install)?;
        match record.backup() {
            Some(backup) => place.changes().rename(ACTIVE, &backup)?,
            // A file that could not be used, and the log of a database that is gone.
            None => place.remove(ACTIVE)?,
        }
        place.changes().rename(&self.name, ACTIVE)?;
        (place.hook)(IndexStep::Installed)?;
        let connection = place.connect(ACTIVE, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let opened = place.attach(connection)?;
        if opened.published.version != record.candidate_version {
            return Err(Unusable("the new database has another version".to_owned()));
        }
        find_samples(&opened.writer, opened.paths.entries.len())?;
        record.phase = SwitchPhase::Completed;
        record.updated_at = place.clock.now();
        place.write_record(&record)?;
        Ok(opened)
    }

    /// Same without an old database and without anybody who waits.
    #[cfg(test)]
    pub(super) fn install_first(self, version: IndexVersion) -> Result<OpenedIndex, Unusable> {
        let opened = self.install(self.prepare(None, version)?)?;
        self.place.finish_switch();
        Ok(opened)
    }
}

impl Worker {
    /// Puts a complete database in the place of the one in use, if there is one. Queries wait
    /// meanwhile. After a failure, the old one is in use again.
    pub(super) fn switch(
        &mut self,
        inbox: &WorkerInbox,
        candidate: &Candidate<'_>,
        is_covered: bool,
        halt: &Halt,
    ) -> Result<Published, BuildError> {
        let place = candidate.place;
        for attempt in 1..=ATTEMPTS {
            (place.hook)(IndexStep::Switch)?;
            self.pass(inbox, place.tokenizer, halt)?;
            // Clients compare versions, so none is used twice. An earlier attempt can have
            // another version and other weights.
            let version = IndexVersion(self.last_version + 1);
            candidate.seal(version, &self.place.weights, is_covered)?;
            // From here on, nobody can stop it until it is done or undone.
            if halt.is_cancelled() {
                return Err(BuildError::Cancelled);
            }
            if let Some(published) = self.try_switch(candidate, version)? {
                return Ok(published);
            }
            if attempt < ATTEMPTS {
                self.pause(inbox, candidate, halt)?;
            }
        }
        Err(BuildError::Failed("queries did not end in time".to_owned()))
    }

    /// `None` when somebody still reads.
    fn try_switch(
        &mut self,
        candidate: &Candidate<'_>,
        version: IndexVersion,
    ) -> Result<Option<Published>, BuildError> {
        let place = candidate.place;
        let has_database = self.connection.is_some();
        let active = has_database.then_some(IndexVersion(self.last_version));
        let record = candidate.prepare(active, version)?;
        let gate = Arc::clone(&self.gate);
        let Some(held) = gate.vacate(place.waits.readers) else {
            place.forget_switch()?;
            return Ok(None);
        };
        if has_database && !gate.is_open() {
            // A query has found damage, and another build is on its way.
            place.forget_switch()?;
            return Err(BuildError::Damaged);
        }
        let closed = self.close_for_switch(place);
        let Unusable(reason) = match closed.and_then(|()| candidate.install(record)) {
            Ok(opened) => {
                // Nobody finds the new version next to a state that belongs to the old one.
                self.board.doubt();
                let published = self.open(opened);
                drop(held);
                // Nothing can fail any more.
                let _ = (place.hook)(IndexStep::Switched);
                return Ok(Some(published));
            }
            Err(error) => error,
        };
        match place.recover().and_then(|()| place.open_existing()) {
            Ok(Some(opened)) => {
                // The end can be on disk although writing it has failed.
                let is_new = opened.published.version == version;
                if is_new {
                    self.board.doubt();
                }
                let published = self.open(opened);
                drop(held);
                if is_new {
                    return Ok(Some(published));
                }
                Err(BuildError::Failed(reason))
            }
            _ if !has_database => Err(BuildError::Failed(reason)),
            lost => {
                let why = match lost {
                    Err(Unusable(why)) => why,
                    Ok(_) => "it is gone".to_owned(),
                };
                let log = &place.log;
                log.error(&format!("the index was not exchanged: {reason}"));
                log.error(&format!("the index before cannot be used any more: {why}"));
                gate.report_damage();
                Err(BuildError::Damaged)
            }
        }
    }

    /// Closes the connection that writes, so that nothing but the file itself is left.
    fn close_for_switch(&mut self, place: &IndexPlace) -> Result<(), Unusable> {
        let Some(connection) = self.connection.take() else {
            return Ok(());
        };
        let sql = "PRAGMA wal_checkpoint(TRUNCATE)";
        let is_busy: bool = connection.query_row(sql, [], |row| row.get(0))?;
        if is_busy {
            return Err(Unusable("the index is used by another program".to_owned()));
        }
        connection.close().map_err(|(_, error): (Connection, _)| {
            let reason = describe(&error);
            Unusable(format!("cannot close index.db: {reason}"))
        })?;
        place.require_closed(ACTIVE)
    }

    /// Lets the queries go on for a while. Changes are followed meanwhile.
    fn pause(
        &mut self,
        inbox: &WorkerInbox,
        candidate: &Candidate<'_>,
        halt: &Halt,
    ) -> Result<(), BuildError> {
        let end = Instant::now() + candidate.place.waits.pause;
        while Instant::now() < end {
            self.receive_until(end);
            self.pass(inbox, candidate.place.tokenizer, halt)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_own_files_are_recognized() {
        for (name, expected) in [
            ("index-1.db", Some((Leftover::Candidate, true))),
            ("index-1.db-journal", Some((Leftover::Candidate, false))),
            ("index-backup-13.db", Some((Leftover::Backup(13), true))),
            (
                "index-backup-13.db-wal",
                Some((Leftover::Backup(13), false)),
            ),
            ("index-.db", None),
            ("index-backup-.db", None),
            ("index-backup-x.db", None),
            ("index-1.db.txt", None),
            ("index.db", None),
            ("note.md", None),
        ] {
            assert_eq!(leftover(name), expected, "{name}");
        }
    }

    #[test]
    fn a_record_names_only_files_of_an_exchange() {
        let record = |version: u64, backup: &str| {
            let text = format!(
                r#"{{"phase": "prepared", "active_version": {version},
                     "candidate": "tmp/index-1765353600000.db", "candidate_version": 14,
                     {backup} "updated_at": "2026-12-20T08:00:00.000Z"}}"#
            );
            SwitchRecord::parse(text.as_bytes()).map(|record| record.backup())
        };
        let expected = Some(".mdctrl/cache/tmp/index-backup-13.db".to_owned());
        assert_eq!(
            record(13, r#""backup": "tmp/index-backup-13.db","#),
            Some(expected)
        );
        assert_eq!(record(0, ""), Some(None));
        assert_eq!(record(13, ""), None);
        for name in ["../../a.md", "tmp/index-backup-12.db", "index.db"] {
            assert_eq!(record(13, &format!(r#""backup": "{name}","#)), None);
        }
        assert_eq!(record(0, r#""backup": "tmp/index-backup-0.db","#), None);
        assert!(SwitchRecord::parse(b"damaged").is_none());
    }
}
