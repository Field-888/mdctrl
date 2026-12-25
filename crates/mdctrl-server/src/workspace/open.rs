//! Opening a workspace: lock, state check, completion.
//!
//! `init_workspace` and `start_embedded` share the check that runs after the lock is held, so
//! neither can overwrite the state of the other or invent an identity for existing history.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mdctrl_core::{
    CoreError, ErrorReport, RootMarkers, Workspace, WorkspaceError, WorkspaceRoot, WorkspaceState,
};
use mdctrl_protocol::domain::workspace::{self as wire, errors};
use mdctrl_protocol::runtime::WorkspaceInfo;
use mdctrl_protocol::{ErrorCode, Value};

use super::anchor::Anchor;
use super::changes::Changes;
use super::config::{AssembleConfig, ConfigStore};
use super::fs::{Fs, FsKind, RealFs, probe};
use super::init::{self, Completed};
use super::leftovers;
use super::lock::{LockError, WorkspaceLock};
use super::meta::{SCHEMA, WorkspaceMeta, state_invalid};
use super::root::{
    LOCAL_DIR, discover_root, display_name, read_markers, resolve_init_root, unchecked,
};
use super::server_file::{self, ServerFile, ServerState};
use super::watch::WatchHost;
use crate::assembly::{InitItem, InitOptions, InitReport, StartupMode};
use crate::history::StepHook;
use crate::index::{IndexHook, SwitchWaits};
use crate::logging::Log;
use crate::model::{Parse, parse_document};
use crate::util::{Clock, SystemClock};

const HISTORY_DIR: &str = ".mdctrl/history";

/// Access to everything outside the process, the parser and the checks before every step of history
/// and of the index. Replaced in tests.
#[derive(Clone)]
pub(crate) struct Host {
    pub fs: Arc<dyn Fs>,
    pub clock: Arc<dyn Clock>,
    pub assemble_config: AssembleConfig,
    pub log: Log,
    pub watch: WatchHost,
    pub parse: Parse,
    pub history_hook: StepHook,
    pub index_hook: IndexHook,
    pub index_waits: SwitchWaits,
}

impl Default for Host {
    fn default() -> Self {
        Self {
            fs: Arc::new(RealFs),
            clock: Arc::new(SystemClock),
            assemble_config: mdctrl_core::assemble_config,
            log: Log::default(),
            watch: WatchHost::default(),
            parse: Arc::new(parse_document),
            history_hook: Arc::new(|_| Ok(())),
            index_hook: Arc::new(|_| Ok(())),
            index_waits: SwitchWaits::default(),
        }
    }
}

/// Workspace that this process serves. The lock is separate, because it must outlive every thread
/// that uses the workspace.
pub(crate) struct OpenedWorkspace {
    pub workspace: Workspace,
    pub display_name: String,
    pub config: ConfigStore,
    pub server_file: ServerFile,
    /// Recognizes the directory again. Everything that uses its files by path needs this.
    pub anchor: Anchor,
}

impl OpenedWorkspace {
    /// Identity for the handshake.
    pub(crate) fn info(&self) -> WorkspaceInfo {
        WorkspaceInfo {
            workspace_id: self.workspace.id().clone(),
            schema_version: self.workspace.schema_version(),
            display_name: self.display_name.clone(),
        }
    }
}

/// The lock is held, but its holder is not known. Carries no details.
#[derive(Debug, thiserror::Error)]
#[error("the workspace is in use by another process")]
struct LockedByUnknown;

impl CoreError for LockedByUnknown {
    fn code(&self) -> ErrorCode {
        errors::LOCKED
    }

    fn details(&self) -> Option<Value> {
        None
    }
}

/// Persistent state found on disk.
struct Evidence {
    markers: RootMarkers,
    meta: Option<WorkspaceMeta>,
}

/// Creates or completes the workspace in the given directory and releases the lock again.
pub(crate) fn initialize(host: &Host, options: &InitOptions) -> Result<InitReport, ErrorReport> {
    let fs = host.fs.as_ref();
    let start = options.root_hint.as_ref().unwrap_or(&options.cwd);
    let root = resolve_init_root(fs, start)?;
    let is_new = init::ensure_local_dir(fs, &root)?;
    let (_lock, anchor) = acquire(fs, &root)?;
    let report = initialize_locked(host, &anchor, is_new);
    // Neither a success nor a failure in another directory says anything about this workspace.
    anchor.require_state(fs)?;
    report
}

fn initialize_locked(
    host: &Host,
    anchor: &Anchor,
    is_new: bool,
) -> Result<InitReport, ErrorReport> {
    let (fs, root) = (host.fs.as_ref(), anchor.root());
    let changes = Changes::new(fs, anchor);
    let evidence = inspect_state(fs, root)?;

    // Checks the directories, so it comes before anything is deleted or written in them.
    init::ensure_local_layout(changes)?;
    server_file::remove_stale(changes, &host.log)?;
    leftovers::remove(changes, &host.log)?;
    let mut report = Completed::default();
    if is_new {
        report.created.push(InitItem::LocalStateDir);
    } else {
        report.skipped.push(InitItem::LocalStateDir);
    }
    init::ensure_local_config(changes, &mut report)?;
    init::ensure_shared_files(changes, &mut report)?;
    let meta = match evidence.meta {
        Some(meta) => {
            report.skipped.push(InitItem::MetaFile);
            meta
        }
        None => {
            let meta = WorkspaceMeta::generate(host.clock.as_ref())?;
            init::create_meta(changes, &meta)?;
            report.created.push(InitItem::MetaFile);
            meta
        }
    };
    let state = Workspace::classify(read_markers(fs, root)?, Some(meta.schema_version), SCHEMA)?;
    Ok(InitReport {
        state: wire_state(state),
        workspace_id: meta.workspace_id,
        schema_version: meta.schema_version,
        created: report.created,
        skipped: report.skipped,
    })
}

/// Opens the workspace at or above `start` for serving.
///
/// Full mode completes local files that are missing. Inspect mode requires an initialized
/// workspace and creates nothing but the lock file and `server.json`.
pub(crate) fn open(
    host: &Host,
    start: &Path,
    mode: StartupMode,
) -> Result<(WorkspaceLock, OpenedWorkspace), ErrorReport> {
    let fs = host.fs.as_ref();
    let root = discover_root(fs, start)?;
    match mode {
        StartupMode::Full => {
            init::ensure_local_dir(fs, &root)?;
        }
        StartupMode::Inspect => {
            if inspect_state(fs, &root)?.meta.is_none() {
                return Err(ErrorReport::new(WorkspaceError::NotInitialized));
            }
        }
    }
    let (lock, anchor) = acquire(fs, &root)?;
    let opened = open_locked(host, anchor.clone(), mode);
    // Neither a success nor a failure in another directory says anything about this workspace.
    anchor.require_state(fs)?;
    Ok((lock, opened?))
}

fn open_locked(
    host: &Host,
    anchor: Anchor,
    mode: StartupMode,
) -> Result<OpenedWorkspace, ErrorReport> {
    let (fs, root) = (host.fs.as_ref(), anchor.root());
    let changes = Changes::new(fs, &anchor);
    let Evidence { mut markers, meta } = inspect_state(fs, root)?;
    let may_complete = mode == StartupMode::Full && markers.has_shared_config;
    if meta.is_none() && !may_complete {
        return Err(ErrorReport::new(WorkspaceError::NotInitialized));
    }
    let config = ConfigStore::load(fs, root, host.assemble_config)?;

    if mode == StartupMode::Full {
        // Checks the directories, so it comes before anything is deleted or written in them.
        init::ensure_local_layout(changes)?;
    }
    server_file::remove_stale(changes, &host.log)?;
    if mode == StartupMode::Full {
        leftovers::remove(changes, &host.log)?;
    }
    let meta = match meta {
        Some(meta) => meta,
        None => {
            let meta = WorkspaceMeta::generate(host.clock.as_ref())?;
            init::ensure_local_config(changes, &mut Completed::default())?;
            init::create_meta(changes, &meta)?;
            markers.has_local_state = true;
            meta
        }
    };
    let state = Workspace::classify(markers, Some(meta.schema_version), SCHEMA)?;
    let workspace = Workspace::new(
        meta.workspace_id,
        SCHEMA,
        WorkspaceRoot::new(root.to_path_buf())?,
        state,
        config.active().effective.clone(),
        markers,
        Some(meta.schema_version),
    )?;
    let mut server_file = ServerFile::new(
        Arc::clone(&host.fs),
        host.clock.as_ref(),
        anchor.clone(),
        workspace.id().clone(),
    );
    server_file.write(ServerState::Starting, &host.log);
    Ok(OpenedWorkspace {
        display_name: display_name(root),
        workspace,
        config,
        server_file,
        anchor,
    })
}

/// Takes the lock, or describes who holds it.
fn acquire(fs: &dyn Fs, root: &Path) -> Result<(WorkspaceLock, Anchor), ErrorReport> {
    let local_dir: PathBuf = root.join(LOCAL_DIR);
    match fs.metadata(&local_dir, false).map(|found| found.kind) {
        Ok(FsKind::Directory) => {}
        Ok(_) => return Err(state_invalid("`.mdctrl` is not a directory")),
        Err(_) => return Err(unchecked(LOCAL_DIR)),
    }
    let lock = WorkspaceLock::acquire(&local_dir).map_err(|error| match error {
        LockError::Held => {
            let meta = WorkspaceMeta::read(fs, root).ok().flatten();
            let holder =
                meta.and_then(|meta| server_file::read_holder(fs, root, &meta.workspace_id));
            match holder {
                Some(holder) => ErrorReport::new(WorkspaceError::Locked { holder }),
                None => ErrorReport::new(LockedByUnknown),
            }
        }
        LockError::Unavailable(_) | LockError::Unreliable => {
            ErrorReport::new(WorkspaceError::NotWritable {
                area: "lock".to_owned(),
            })
        }
    })?;
    let anchor = Anchor::new(fs, root, &lock)?;
    Ok((lock, anchor))
}

/// Reads the persistent state without changing it.
///
/// History without `meta.toml` means that the identity was lost. A new one would detach the
/// history from its workspace, so this is an error in every mode.
fn inspect_state(fs: &dyn Fs, root: &Path) -> Result<Evidence, ErrorReport> {
    let markers = read_markers(fs, root)?;
    let meta = WorkspaceMeta::read(fs, root)?;
    if meta.is_none() && has_history(fs, root).map_err(|_| unchecked(HISTORY_DIR))? {
        return Err(state_invalid(
            "`.mdctrl/meta.toml` is missing, but the workspace has a history",
        ));
    }
    Ok(Evidence { markers, meta })
}

fn has_history(fs: &dyn Fs, root: &Path) -> io::Result<bool> {
    let directory = root.join(HISTORY_DIR);
    if probe(fs, &directory, false)?.is_none() {
        return Ok(false);
    }
    let entries = fs.read_dir(&directory)?;
    Ok(entries.iter().any(|entry| {
        let name = entry.name.to_string_lossy();
        name == "history.db" || name.starts_with("history.db.ready-")
    }))
}

/// Maps the state of core to its wire form.
pub(crate) fn wire_state(state: WorkspaceState) -> wire::WorkspaceState {
    match state {
        WorkspaceState::Ready => wire::WorkspaceState::Ready,
        WorkspaceState::SharedOnly => wire::WorkspaceState::SharedOnly,
        WorkspaceState::LocalOnly => wire::WorkspaceState::LocalOnly,
        WorkspaceState::Migrating => wire::WorkspaceState::Migrating,
        WorkspaceState::Error => wire::WorkspaceState::Error,
    }
}
