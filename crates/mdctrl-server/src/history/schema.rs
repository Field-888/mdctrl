//! Tables of `history.db` and the texts that stand for enum values.

use mdctrl_core::{DocumentState, HistoryNodeKind, ObservationSource};

/// Version of the tables, kept in `PRAGMA user_version`.
pub(super) const VERSION: i64 = 1;

/// Every table that [`CREATE`] makes, with its columns.
pub(super) const TABLES: [(&str, &str); 6] = [
    ("history_meta", "key, value"),
    (
        "paths",
        "seq, path, first_seen_at, last_observed_at, last_changed_at, current_state,
         current_node, fingerprint, revision, launch_seq",
    ),
    (
        "nodes",
        "seq, id, path, role, kind, state, fingerprint, revision, launch_seq, started_at,
         ended_at, last_change_at, change_count, status",
    ),
    ("node_parents", "child, parent, ord"),
    (
        "changes",
        "seq, id, node, path, kind, observed_at, fingerprint, revision, launch_seq, size, source",
    ),
    ("applied_inputs", "input_key, kind, applied_at"),
];

/// Columns and value ranges are those of the long-term design, so later versions only add tables
/// and nullable columns.
pub(super) const CREATE: &str = "
CREATE TABLE history_meta (
  key   TEXT PRIMARY KEY NOT NULL,
  value TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE paths (
  seq              INTEGER PRIMARY KEY,
  path             TEXT NOT NULL UNIQUE,
  first_seen_at    INTEGER NOT NULL,
  last_observed_at INTEGER NOT NULL,
  last_changed_at  INTEGER NOT NULL,
  current_state    TEXT NOT NULL
    CHECK (current_state IN ('Present', 'Unreadable', 'Deleted', 'Unknown')),
  current_node     INTEGER REFERENCES nodes(seq),
  fingerprint      TEXT,
  revision         INTEGER,
  launch_seq       INTEGER
) STRICT;

CREATE TABLE nodes (
  seq            INTEGER PRIMARY KEY AUTOINCREMENT,
  id             TEXT NOT NULL UNIQUE,
  path           TEXT NOT NULL REFERENCES paths(path),
  role           TEXT NOT NULL CHECK (role IN ('Observation', 'Commit')),
  kind           TEXT CHECK (kind IN
    ('Created', 'Modified', 'Deleted', 'Unreadable', 'Restored', 'Merged')),
  state          TEXT CHECK (state IN ('Present', 'Unreadable', 'Deleted')),
  fingerprint    TEXT,
  revision       INTEGER,
  launch_seq     INTEGER,
  started_at     INTEGER NOT NULL,
  ended_at       INTEGER,
  last_change_at INTEGER NOT NULL,
  change_count   INTEGER NOT NULL CHECK (change_count > 0),
  status         TEXT NOT NULL DEFAULT 'Active'
    CHECK (status IN ('Active', 'Absorbed', 'Abandoned', 'Archived'))
) STRICT;
CREATE INDEX nodes_by_path ON nodes(path, status, started_at);

CREATE TABLE node_parents (
  child  INTEGER NOT NULL REFERENCES nodes(seq) ON DELETE CASCADE,
  parent INTEGER NOT NULL REFERENCES nodes(seq) ON DELETE RESTRICT,
  ord    INTEGER NOT NULL,
  PRIMARY KEY (child, parent)
) STRICT, WITHOUT ROWID;
CREATE INDEX node_parents_by_parent ON node_parents(parent);

CREATE TABLE changes (
  seq         INTEGER PRIMARY KEY AUTOINCREMENT,
  id          TEXT NOT NULL UNIQUE,
  node        INTEGER NOT NULL REFERENCES nodes(seq) ON DELETE CASCADE,
  path        TEXT NOT NULL REFERENCES paths(path),
  kind        TEXT NOT NULL CHECK (kind IN
    ('Created', 'Modified', 'Deleted', 'Unreadable', 'Restored', 'Merged')),
  observed_at INTEGER NOT NULL,
  fingerprint TEXT,
  revision    INTEGER,
  launch_seq  INTEGER,
  size        INTEGER,
  source      TEXT NOT NULL CHECK (source IN
    ('InitialScan', 'Reconcile', 'Watch', 'ServerWrite', 'Git'))
) STRICT;
CREATE INDEX changes_by_path ON changes(path, observed_at DESC, seq DESC);
CREATE INDEX changes_by_node ON changes(node);

CREATE TABLE applied_inputs (
  input_key  TEXT PRIMARY KEY NOT NULL,
  kind       TEXT NOT NULL,
  applied_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
";

/// Keys of `history_meta`.
pub(super) mod meta {
    pub(in crate::history) const WORKSPACE_ID: &str = "workspace_id";
    pub(in crate::history) const ID_ERA: &str = "id_era";
    pub(in crate::history) const LAUNCH_SEQ: &str = "launch_seq";
    /// Where the content of a database that replaced a damaged one comes from.
    pub(in crate::history) const RESTORED_FROM: &str = "restored_from";
}

/// `applied_inputs.kind` of an observation that led to no change.
pub(super) const NO_CHANGE: &str = "None";
/// `applied_inputs.kind` of an observation that was given up. Without it, the transaction around
/// it would look incomplete.
pub(super) const REFUSED: &str = "Refused";

/// Enum whose values are stored under the names of their variants.
pub(super) trait Named: Copy + 'static {
    const ALL: &'static [Self];

    fn name(self) -> &'static str;

    fn parse(text: &str) -> Option<Self> {
        let mut all = Self::ALL.iter().copied();
        all.find(|value| value.name() == text)
    }
}

impl Named for DocumentState {
    const ALL: &'static [Self] = &[
        Self::Present,
        Self::Unreadable,
        Self::Deleted,
        Self::Unknown,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Present => "Present",
            Self::Unreadable => "Unreadable",
            Self::Deleted => "Deleted",
            Self::Unknown => "Unknown",
        }
    }
}

impl Named for HistoryNodeKind {
    const ALL: &'static [Self] = &[
        Self::Created,
        Self::Modified,
        Self::Deleted,
        Self::Unreadable,
        Self::Restored,
        Self::Merged,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Created => "Created",
            Self::Modified => "Modified",
            Self::Deleted => "Deleted",
            Self::Unreadable => "Unreadable",
            Self::Restored => "Restored",
            Self::Merged => "Merged",
        }
    }
}

impl Named for ObservationSource {
    const ALL: &'static [Self] = &[
        Self::InitialScan,
        Self::Reconcile,
        Self::Watch,
        Self::ServerWrite,
        Self::Git,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::InitialScan => "InitialScan",
            Self::Reconcile => "Reconcile",
            Self::Watch => "Watch",
            Self::ServerWrite => "ServerWrite",
            Self::Git => "Git",
        }
    }
}
