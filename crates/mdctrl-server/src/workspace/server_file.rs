//! `server.json`, a diagnostic description of the running server.
//!
//! The file proves nothing: a crash leaves it behind, and only the lock tells whether a server is
//! alive. A process that finds the workspace locked reads it to describe the holder.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use mdctrl_core::{ErrorReport, LockHolder};
use mdctrl_protocol::domain::workspace::{LockInfo, LockMode};
use mdctrl_protocol::{ProtocolVersion, Timestamp, WireSchemaVersion, WorkspaceId};
use serde::{Deserialize, Serialize};

use super::anchor::Anchor;
use super::changes::{ChangeError, Changes};
use super::fs::{Fs, read_direct};
use crate::logging::Log;
use crate::util::Clock;

/// Path of the file relative to the workspace root.
pub(super) const SERVER_FILE: &str = ".mdctrl/server.json";
const FORMAT: u32 = 1;
const MAX_BYTES: u64 = 64 * 1024;
/// On Windows a reader that has the file open for a moment blocks its replacement.
const WRITE_ATTEMPTS: u32 = if cfg!(windows) { 5 } else { 1 };
const WRITE_PAUSE: Duration = Duration::from_millis(20);

/// Phase of the running server.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ServerState {
    Starting,
    Serving,
    Draining,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Content {
    format: u32,
    instance_id: String,
    workspace_id: WorkspaceId,
    mode: LockMode,
    pid: u32,
    started_at: Timestamp,
    server: Identity,
    protocol_version: ProtocolVersion,
    wire_schema_version: WireSchemaVersion,
    state: ServerState,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Identity {
    name: String,
    version: String,
}

/// Fields that describe the holder. Readers ignore everything else.
#[derive(Deserialize)]
struct Holder {
    workspace_id: WorkspaceId,
    #[serde(flatten)]
    lock: LockInfo,
}

/// File of the server that holds the lock.
pub(crate) struct ServerFile {
    fs: Arc<dyn Fs>,
    anchor: Anchor,
    content: Content,
}

impl ServerFile {
    /// Describes this process. Nothing is written yet.
    pub(crate) fn new(
        fs: Arc<dyn Fs>,
        clock: &dyn Clock,
        anchor: Anchor,
        workspace_id: WorkspaceId,
    ) -> Self {
        let (pid, started_at) = (std::process::id(), clock.now());
        let millis = started_at.unix_millis().unwrap_or_default();
        Self {
            fs,
            anchor,
            content: Content {
                format: FORMAT,
                instance_id: format!("{pid}-{millis}"),
                workspace_id,
                mode: LockMode::Embedded,
                pid,
                started_at,
                server: Identity {
                    name: "mdctrl".to_owned(),
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                },
                protocol_version: ProtocolVersion::CURRENT,
                wire_schema_version: WireSchemaVersion::CURRENT,
                state: ServerState::Starting,
            },
        }
    }

    /// Identifies this run of the server in its file and in its log.
    pub(crate) fn instance_id(&self) -> &str {
        &self.content.instance_id
    }

    /// Holder information of this server for `workspace.status`.
    pub(crate) fn lock_info(&self) -> LockInfo {
        LockInfo {
            pid: self.content.pid,
            mode: self.content.mode,
            started_at: self.content.started_at.clone(),
            protocol_version: self.content.protocol_version,
        }
    }

    /// Writes the file with a new state. A failure is logged and does not stop the server.
    ///
    /// Nothing is written when another directory has taken the place of the workspace.
    pub(crate) fn write(&mut self, state: ServerState, log: &Log) {
        self.content.state = state;
        let Ok(bytes) = serde_json::to_vec_pretty(&self.content) else {
            log.error("cannot encode server.json");
            return;
        };
        for attempt in 1..=WRITE_ATTEMPTS {
            match self.changes().replace(SERVER_FILE, &bytes) {
                Ok(()) => return,
                Err(error @ ChangeError::Lost) => {
                    return log.warn(&format!("cannot write server.json: {error}"));
                }
                Err(error) if attempt == WRITE_ATTEMPTS => {
                    log.warn(&format!("cannot write server.json: {}", error.kind()));
                }
                Err(_) => std::thread::sleep(WRITE_PAUSE),
            }
        }
    }

    /// Deletes the file. Call this only while the lock is held.
    ///
    /// Fails when another directory has taken the place of the workspace, and deletes nothing. The
    /// file then stays in the original directory until the next start there.
    pub(crate) fn remove(&self) -> io::Result<()> {
        match self.changes().remove_file(SERVER_FILE) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(match error {
                ChangeError::Failed(error) => error,
                ChangeError::Lost => io::Error::other(error),
            }),
            _ => Ok(()),
        }
    }

    fn changes(&self) -> Changes<'_> {
        Changes::new(self.fs.as_ref(), &self.anchor)
    }
}

/// Removes the file of a crashed server. Call this only while the lock is held.
///
/// Fails only when the workspace was replaced.
pub(super) fn remove_stale(changes: Changes<'_>, log: &Log) -> Result<(), ErrorReport> {
    match changes.remove_file(SERVER_FILE) {
        Err(error @ ChangeError::Lost) => return Err(error.into_report(SERVER_FILE)),
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            let kind = error.kind();
            log.warn(&format!("cannot remove the old server.json: {kind}"));
        }
        _ => {}
    }
    Ok(())
}

/// Describes the holder of a lock. `None` when the file is missing, damaged or of another
/// workspace.
pub(crate) fn read_holder(
    fs: &dyn Fs,
    root: &Path,
    workspace_id: &WorkspaceId,
) -> Option<LockHolder> {
    let (bytes, opened) = read_direct(fs, &root.join(SERVER_FILE), MAX_BYTES).ok()?;
    // The file is always replaced as a whole, so a second name comes from someone else.
    if opened.links.is_some_and(|links| links != 1) {
        return None;
    }
    let holder: Holder = serde_json::from_slice(&bytes).ok()?;
    if holder.workspace_id != *workspace_id {
        return None;
    }
    Some(LockHolder {
        pid: holder.lock.pid,
        mode: match holder.lock.mode {
            LockMode::Embedded => mdctrl_core::LockMode::Embedded,
            LockMode::Daemon => mdctrl_core::LockMode::Daemon,
        },
        started_at: holder.lock.started_at,
        protocol_version: holder.lock.protocol_version,
    })
}
