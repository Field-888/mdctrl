//! `meta.toml`, the persistent identity of a workspace.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;

use mdctrl_core::{ErrorReport, WorkspaceError};
use mdctrl_protocol::{WorkspaceId, WorkspaceSchemaVersion};
use serde::Deserialize;

use super::fs::{Fs, FsMetadata, probe, read_direct};
use super::leftovers;
use super::root::unchecked;
use crate::dispatch::internal;
use crate::util::{Clock, sha256_hex};

/// Version of the persistent state that this server reads and writes.
pub(crate) const SCHEMA: WorkspaceSchemaVersion = WorkspaceSchemaVersion(1);

/// Path of the file relative to the workspace root.
pub(crate) const META_FILE: &str = ".mdctrl/meta.toml";
const MAX_BYTES: u64 = 64 * 1024;
const HEADER: &str = "# Workspace identity, maintained by mdctrl. Do not edit.\n";
/// Number of hexadecimal digits in a new identifier.
const ID_DIGITS: usize = 32;

/// Content of `meta.toml`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WorkspaceMeta {
    pub workspace_id: WorkspaceId,
    pub schema_version: WorkspaceSchemaVersion,
}

/// File form. Unknown keys are ignored, and any integer is accepted as a version, so that a file
/// of a later release is reported as such and not as damaged.
#[derive(Deserialize)]
struct Content {
    workspace_id: WorkspaceId,
    schema_version: i64,
}

impl WorkspaceMeta {
    /// Describes a new workspace.
    ///
    /// The identifier tells workspaces apart. It is not a secret.
    pub(crate) fn generate(clock: &dyn Clock) -> Result<Self, ErrorReport> {
        // Every `RandomState` has its own random keys.
        let seeds = [(); 2].map(|()| RandomState::new().build_hasher().finish());
        let seed = format!("{seeds:?} {} {}", clock.now(), std::process::id());
        let digest = sha256_hex(seed.as_bytes());
        Ok(Self {
            workspace_id: WorkspaceId::new(format!("ws-{}", &digest[..ID_DIGITS]))
                .map_err(internal)?,
            schema_version: SCHEMA,
        })
    }

    /// Reads the file. `None` means that it does not exist, and nothing else.
    ///
    /// No creation is ever interrupted in a way that leaves an empty or incomplete file, see
    /// [`Fallback::Rename`](crate::util::Fallback::Rename). Such a file had an identity that was
    /// lost, so it is damaged.
    pub(crate) fn read(fs: &dyn Fs, root: &Path) -> Result<Option<Self>, ErrorReport> {
        let path = root.join(META_FILE);
        if probe(fs, &path, false)
            .map_err(|_| unchecked(META_FILE))?
            .is_none()
        {
            return Ok(None);
        }
        let (bytes, opened) =
            read_direct(fs, &path, MAX_BYTES).map_err(|_| unchecked(META_FILE))?;
        // Two workspaces with one identity would mix their history and index.
        if !has_one_name(fs, &path, &opened).map_err(|_| unchecked(META_FILE))? {
            return Err(state_invalid(
                "`.mdctrl/meta.toml` is a hard link, so another workspace may share it",
            ));
        }
        let content: Content = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| toml::from_str(text).ok())
            .ok_or_else(|| state_invalid("`.mdctrl/meta.toml` is damaged"))?;
        let supported = i64::from(SCHEMA.0);
        if content.schema_version < supported {
            return Err(state_invalid("`.mdctrl/meta.toml` has no valid schema"));
        }
        if content.schema_version > supported {
            let found = u32::try_from(content.schema_version).unwrap_or(u32::MAX);
            return Err(ErrorReport::new(WorkspaceError::SchemaUnsupported {
                found: WorkspaceSchemaVersion(found),
                supported: SCHEMA,
            }));
        }
        Ok(Some(Self {
            workspace_id: content.workspace_id,
            schema_version: SCHEMA,
        }))
    }

    pub(crate) fn to_toml(&self) -> String {
        format!(
            "{HEADER}workspace_id = \"{}\"\nschema_version = {}\n",
            self.workspace_id, self.schema_version.0
        )
    }

    /// Returns whether an interrupted write of a new file can have left these bytes.
    pub(super) fn is_beginning(bytes: &[u8]) -> bool {
        // `?` stands for a digit of the identifier.
        let digits = "?".repeat(ID_DIGITS);
        let version = SCHEMA.0;
        let form = format!("{HEADER}workspace_id = \"ws-{digits}\"\nschema_version = {version}\n");
        bytes.len() <= form.len()
            && bytes.iter().zip(form.bytes()).all(|(found, expected)| {
                *found == expected || expected == b'?' && found.is_ascii_hexdigit()
            })
    }
}

/// Returns whether nothing but unfinished writes of this file share its content.
///
/// A new file gets its name before the temporary name is removed. An interruption in between is
/// harmless, and the next completion removes the temporary name.
fn has_one_name(fs: &dyn Fs, path: &Path, opened: &FsMetadata) -> std::io::Result<bool> {
    match opened.links {
        None | Some(1) => Ok(true),
        Some(links) => Ok(links == 1 + leftovers::count_names(fs, path, opened)?),
    }
}

pub(crate) fn state_invalid(reason: &str) -> ErrorReport {
    ErrorReport::new(WorkspaceError::StateInvalid {
        reason: reason.to_owned(),
    })
}
