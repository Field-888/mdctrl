//! Rebuilding the history of one document from its rows.
//!
//! Core has no way to load a history. Observing the stored changes again with the stored
//! identifiers leads to the same one, and shows at once when the rows contradict each other.

use mdctrl_core::{
    DocumentObservation, DocumentState, History, HistoryNodeKind, ObservationContext,
    ObservationSource, SeriesPolicy,
};
use mdctrl_protocol::{
    ByteSize, ChangeId, DocumentFingerprint, DocumentPath, DocumentRevision, DocumentVersion,
    DurationMs, HistoryNodeId, Timestamp,
};
use rusqlite::{Connection, OptionalExtension, Row};

use super::ids::NextIds;
use super::schema::Named;
use crate::util::sqlite::is_invalid_value;

/// Appends to the node of the change before, whatever the times are.
const SAME_NODE: SeriesPolicy = SeriesPolicy {
    idle_ms: DurationMs(u64::MAX),
    span_ms: DurationMs(u64::MAX),
    max_changes: u32::MAX,
};

/// Never appends.
const NEW_NODE: SeriesPolicy = SeriesPolicy {
    idle_ms: DurationMs(0),
    span_ms: DurationMs(0),
    max_changes: 0,
};

/// Row of `paths`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct StoredPath {
    pub state: DocumentState,
    /// Row number and identifier.
    pub node: Option<(i64, HistoryNodeId)>,
    /// Last readable version.
    pub version: Option<DocumentVersion>,
}

/// Row of `changes` with the state of its node.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct StoredChange {
    pub id: ChangeId,
    pub node_id: HistoryNodeId,
    pub node_state: DocumentState,
    pub kind: HistoryNodeKind,
    pub observed_at: Timestamp,
    pub version: Option<DocumentVersion>,
    pub size: Option<ByteSize>,
    pub source: ObservationSource,
}

/// Why the rows of a document are not used.
#[derive(Debug, thiserror::Error)]
pub(super) enum RebuildError {
    /// The rows contradict each other.
    #[error("{0}")]
    Invalid(&'static str),
    #[error(transparent)]
    Sqlite(rusqlite::Error),
}

impl From<rusqlite::Error> for RebuildError {
    fn from(error: rusqlite::Error) -> Self {
        if is_invalid_value(&error) {
            INVALID_VALUE
        } else {
            Self::Sqlite(error)
        }
    }
}

/// Rebuilds the history that the rows of `path` describe.
pub(super) fn rebuild(
    path: &DocumentPath,
    changes: &[StoredChange],
    head: &StoredPath,
) -> Result<History, RebuildError> {
    let mut history = History::new();
    let mut last_node = None;
    let mut last_at = None;
    for change in changes {
        let is_new = last_node != Some(&change.node_id);
        let observation = DocumentObservation {
            path: path.clone(),
            state: change.node_state,
            version: change.version.clone(),
            size: change.size,
            modified_at: None,
            metadata: None,
            observed_at: change.observed_at.clone(),
            source: change.source,
        };
        let context = ObservationContext {
            series: if is_new { &NEW_NODE } else { &SAME_NODE },
            provenance_id: None,
        };
        let mut ids = NextIds {
            node_id: change.node_id.clone(),
            change_id: change.id.clone(),
        };
        let outcome = history.observe(&observation, &context, &mut ids);
        if outcome.created_node != is_new
            || outcome.node_id.as_ref() != Some(&change.node_id)
            || outcome.change_id.as_ref() != Some(&change.id)
        {
            return Err(RebuildError::Invalid("the changes do not form their nodes"));
        }
        let nodes = history.tree(path).map(|tree| tree.nodes());
        let node = nodes.and_then(<[_]>::last);
        let recorded = node.and_then(|node| node.changes().last());
        if recorded.is_none_or(|recorded| recorded.kind != change.kind) {
            return Err(RebuildError::Invalid("a change has another kind"));
        }
        last_node = Some(&change.node_id);
        last_at = Some(&change.observed_at);
    }
    // The state is not known, but everything recorded before still holds.
    if head.state == DocumentState::Unknown
        && let Some(at) = last_at
    {
        let observation = DocumentObservation {
            path: path.clone(),
            state: DocumentState::Unknown,
            version: None,
            size: None,
            modified_at: None,
            metadata: None,
            observed_at: at.clone(),
            source: ObservationSource::Reconcile,
        };
        let context = ObservationContext {
            series: &NEW_NODE,
            provenance_id: None,
        };
        // An unknown state never makes a node, so these identifiers are not used.
        let mut ids =
            NextIds::new("0", 0, 0).map_err(|_| RebuildError::Invalid("no identifier"))?;
        history.observe(&observation, &context, &mut ids);
    }
    let current = history.tree(path).map(|tree| tree.current());
    let is_consistent = match current {
        Some(current) => {
            let fingerprint = |version: &Option<DocumentVersion>| {
                let version = version.as_ref();
                version.map(|version| version.fingerprint.clone())
            };
            current.state == head.state
                && current.node_id.as_ref() == head.node.as_ref().map(|(_, id)| id)
                && fingerprint(&current.version) == fingerprint(&head.version)
        }
        None => {
            head.state == DocumentState::Unknown && head.node.is_none() && head.version.is_none()
        }
    };
    if is_consistent {
        Ok(history)
    } else {
        Err(RebuildError::Invalid(
            "the current state does not follow from the changes",
        ))
    }
}

/// Reads the row of a document.
pub(super) fn load_path(
    connection: &Connection,
    path: &DocumentPath,
) -> Result<Option<StoredPath>, RebuildError> {
    let mut statement = connection.prepare_cached(
        "SELECT p.current_state, p.fingerprint, p.revision, n.seq, n.id
         FROM paths p LEFT JOIN nodes n ON n.seq = p.current_node WHERE p.path = ?1",
    )?;
    let found = statement.query_row([path.as_str()], |row| {
        let node: Option<(i64, String)> = row.get::<_, Option<i64>>(3)?.zip(row.get(4)?);
        Ok((row.get::<_, String>(0)?, version(row, 1)?, node))
    });
    let Some((state, version, node)) = found.optional()? else {
        return Ok(None);
    };
    let node = node.map(|(seq, id)| HistoryNodeId::new(id).map(|id| (seq, id)));
    Ok(Some(StoredPath {
        state: parse(&state)?,
        node: node.transpose().map_err(|_| INVALID_VALUE)?,
        version: version.map(check_version).transpose()?,
    }))
}

/// Reads the changes of a document in the order in which they were recorded.
pub(super) fn load_changes(
    connection: &Connection,
    path: &DocumentPath,
) -> Result<Vec<StoredChange>, RebuildError> {
    let mut statement = connection.prepare_cached(
        "SELECT c.id, n.id, n.state, c.kind, c.observed_at, c.fingerprint, c.revision, c.size,
                c.source
         FROM changes c JOIN nodes n ON n.seq = c.node WHERE c.path = ?1 ORDER BY c.seq",
    )?;
    let mut rows = statement.query([path.as_str()])?;
    let mut changes = Vec::new();
    while let Some(row) = rows.next()? {
        let text = |index| row.get::<_, String>(index);
        let state: Option<String> = row.get(2)?;
        let size: Option<i64> = row.get(7)?;
        let size = size.map(u64::try_from).transpose();
        changes.push(StoredChange {
            id: ChangeId::new(text(0)?).map_err(|_| INVALID_VALUE)?,
            node_id: HistoryNodeId::new(text(1)?).map_err(|_| INVALID_VALUE)?,
            node_state: parse(&state.ok_or(INVALID_VALUE)?)?,
            kind: parse(&text(3)?)?,
            observed_at: Timestamp::from_unix_millis(row.get(4)?).map_err(|_| INVALID_VALUE)?,
            version: version(row, 5)?.map(check_version).transpose()?,
            size: size.map_err(|_| INVALID_VALUE)?.map(ByteSize),
            source: parse(&text(8)?)?,
        });
    }
    Ok(changes)
}

const INVALID_VALUE: RebuildError = RebuildError::Invalid("a stored value is not valid");

fn parse<T: Named>(text: &str) -> Result<T, RebuildError> {
    T::parse(text).ok_or(INVALID_VALUE)
}

/// Reads the columns `fingerprint` and `revision`.
fn version(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<(String, Option<i64>)>> {
    let fingerprint: Option<String> = row.get(index)?;
    let revision = row.get(index + 1)?;
    Ok(fingerprint.map(|fingerprint| (fingerprint, revision)))
}

fn check_version(
    (fingerprint, revision): (String, Option<i64>),
) -> Result<DocumentVersion, RebuildError> {
    let revision = revision.and_then(|revision| u64::try_from(revision).ok());
    Ok(DocumentVersion {
        fingerprint: DocumentFingerprint::new(fingerprint).map_err(|_| INVALID_VALUE)?,
        revision: DocumentRevision(revision.ok_or(INVALID_VALUE)?),
    })
}
