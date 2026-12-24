//! `server.json`, a diagnostic description of the running server.
//!
//! The file proves nothing: a crash leaves it behind, and only the lock tells whether a server is
//! alive. A process that finds the workspace locked reads it to describe the holder.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mdctrl_core::LockHolder;
use mdctrl_protocol::domain::workspace::{LockInfo, LockMode};
use mdctrl_protocol::{ProtocolVersion, Timestamp, WireSchemaVersion, WorkspaceId};
use serde::{Deserialize, Serialize};

use super::fs::{Fs, read_limited};
use super::init::remove_temporary_files;
use super::root::LOCAL_DIR;
use crate::logging::Log;
use crate::util::Clock;

const FILE: &str = "server.json";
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
    path: PathBuf,
    content: Content,
}

impl ServerFile {
    /// Describes this process. Nothing is written yet.
    pub(crate) fn new(
        fs: Arc<dyn Fs>,
        clock: &dyn Clock,
        root: &Path,
        workspace_id: WorkspaceId,
    ) -> Self {
        let (pid, started_at) = (std::process::id(), clock.now());
        let millis = started_at.unix_millis().unwrap_or_default();
        Self {
            fs,
            path: root.join(LOCAL_DIR).join(FILE),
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

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "read by the workspace service, SV-03")
    )]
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
    pub(crate) fn write(&mut self, state: ServerState, log: &Log) {
        self.content.state = state;
        let Ok(bytes) = serde_json::to_vec_pretty(&self.content) else {
            log.error("cannot encode server.json");
            return;
        };
        for attempt in 1..=WRITE_ATTEMPTS {
            match self.fs.replace(&self.path, &bytes) {
                Ok(()) => return,
                Err(error) if attempt == WRITE_ATTEMPTS => {
                    log.warn(&format!("cannot write server.json: {}", error.kind()));
                }
                Err(_) => std::thread::sleep(WRITE_PAUSE),
            }
        }
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "called by the startup and shutdown sequence, SV-03"
        )
    )]
    /// Deletes the file. Call this only while the lock is held.
    pub(crate) fn remove(&self) -> std::io::Result<()> {
        match self.fs.remove_file(&self.path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// Removes what a crashed server left behind. Call this only while the lock is held.
pub(crate) fn remove_stale(fs: &dyn Fs, root: &Path, log: &Log) {
    let directory = root.join(LOCAL_DIR);
    match fs.remove_file(&directory.join(FILE)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            log.warn(&format!(
                "cannot remove the old server.json: {}",
                error.kind()
            ));
        }
        _ => {}
    }
    remove_temporary_files(fs, &directory, &[FILE], log);
}

/// Describes the holder of a lock. `None` when the file is missing, damaged or of another
/// workspace.
pub(crate) fn read_holder(
    fs: &dyn Fs,
    root: &Path,
    workspace_id: &WorkspaceId,
) -> Option<LockHolder> {
    let bytes = read_limited(fs, &root.join(LOCAL_DIR).join(FILE), MAX_BYTES).ok()?;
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
