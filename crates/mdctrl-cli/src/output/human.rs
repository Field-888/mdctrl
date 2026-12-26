//! Human-readable command output.

use std::io::{self, Write};

use mdctrl_protocol::domain::index::{IndexState, IndexTaskKind};
use mdctrl_protocol::domain::search::{SearchFindReply, SearchQueryReply};
use mdctrl_protocol::domain::workspace::{ScanState, WorkspaceState};

use crate::commands::init::InitData;
use crate::commands::status::StatusData;
use crate::output::sanitize::sanitize;

/// Writes human-readable output of `init`.
pub(crate) fn write_init(out: &mut dyn Write, data: &InitData) -> io::Result<()> {
    writeln!(out, "state: {}", workspace_state(data.state))?;
    writeln!(
        out,
        "workspace_id: {}",
        sanitize(data.workspace_id.as_ref())
    )?;
    writeln!(out, "schema_version: {}", data.schema_version.0)?;
    writeln!(out, "created: {}", summary(&data.created))?;
    writeln!(out, "skipped: {}", summary(&data.skipped))
}

/// Writes human-readable output of `status`.
pub(crate) fn write_status(out: &mut dyn Write, data: &StatusData, quiet: bool) -> io::Result<()> {
    let workspace = &data.workspace;
    writeln!(out, "workspace.state: {}", workspace_state(workspace.state))?;
    writeln!(
        out,
        "workspace.schema_version: {}",
        workspace.schema_version.0
    )?;
    writeln!(
        out,
        "workspace.id: {}",
        sanitize(workspace.workspace_id.as_ref())
    )?;
    writeln!(out, "workspace.name: {}", sanitize(&workspace.display_name))?;

    let scan = &workspace.scan_summary;
    writeln!(out, "scan.state: {}", scan_state(scan.state))?;
    writeln!(out, "scan.complete: {}", scan.complete)?;
    writeln!(out, "scan.documents: {}", scan.documents)?;
    for region in &scan.failed_regions {
        writeln!(
            out,
            "scan.failed_region: {} ({})",
            sanitize(region.path.as_str()),
            reason(region.reason)
        )?;
    }

    let index = &data.index;
    writeln!(out, "index.state: {}", index_state(index.state))?;
    writeln!(out, "index.version: {}", index.index_version.0)?;
    writeln!(out, "index.documents: {}", index.documents)?;
    writeln!(out, "index.coverage.complete: {}", index.coverage.complete)?;
    for region in &index.coverage.failed_regions {
        writeln!(
            out,
            "index.failed_region: {} ({})",
            sanitize(region.path.as_str()),
            reason(region.reason)
        )?;
    }
    if let Some(task) = &index.task {
        writeln!(out, "index.task.kind: {}", task_kind(task.kind))?;
        writeln!(out, "index.task.done: {}", task.progress.done)?;
        if let Some(total) = task.progress.total {
            writeln!(out, "index.task.total: {total}")?;
        }
        if let Some(phase) = &task.progress.phase {
            writeln!(out, "index.task.phase: {}", sanitize(phase))?;
        }
    }
    if let Some(error) = &index.last_error {
        writeln!(
            out,
            "index.last_error.code: {}",
            sanitize(error.code.as_ref())
        )?;
        writeln!(
            out,
            "index.last_error.message: {}",
            sanitize(&error.message)
        )?;
        if let Some(hint) = &error.hint {
            writeln!(out, "index.last_error.hint: {}", sanitize(hint))?;
        }
    }
    if !quiet {
        match index.state {
            IndexState::Missing => writeln!(
                out,
                "index.hint: search or open will build the index automatically"
            )?,
            IndexState::Error => writeln!(
                out,
                "index.hint: search or open will rebuild the index automatically"
            )?,
            IndexState::Stale => writeln!(
                out,
                "index.hint: usable, not yet verified against the current files"
            )?,
            IndexState::Ready => {}
        }
    }
    Ok(())
}

/// Writes human-readable output of `search`.
pub(crate) fn write_search(out: &mut dyn Write, data: &SearchQueryReply) -> io::Result<()> {
    for hit in &data.hits {
        let line = hit.snippet.source_span.start().line();
        let detail = hit
            .title
            .as_deref()
            .filter(|title| !title.is_empty())
            .unwrap_or(&hit.snippet.text);
        writeln!(
            out,
            "{}:{}  {}",
            sanitize(hit.path.as_str()),
            line,
            sanitize(detail)
        )?;
    }
    write_result_summary(
        out,
        data.hits.len(),
        data.page.truncated,
        data.index_version.0,
    )
}

/// Writes human-readable output of `find`.
pub(crate) fn write_find(out: &mut dyn Write, data: &SearchFindReply) -> io::Result<()> {
    for hit in &data.hits {
        let path = sanitize(hit.path.as_str());
        match hit.title.as_deref().filter(|title| !title.is_empty()) {
            Some(title) => writeln!(out, "{}  {}", path, sanitize(title))?,
            None => writeln!(out, "{}", path)?,
        }
    }
    write_result_summary(
        out,
        data.hits.len(),
        data.page.truncated,
        data.index_version.0,
    )
}

fn write_result_summary(
    out: &mut dyn Write,
    count: usize,
    truncated: bool,
    index_version: u64,
) -> io::Result<()> {
    let noun = if count == 1 { "result" } else { "results" };
    write!(out, "{count} {noun}")?;
    if truncated {
        write!(out, " (truncated)")?;
    }
    writeln!(out, ", index version {index_version}")
}

fn summary(items: &[&'static str]) -> String {
    if items.is_empty() {
        "(none)".to_owned()
    } else {
        sanitize(&items.join(", "))
    }
}

fn workspace_state(state: WorkspaceState) -> &'static str {
    match state {
        WorkspaceState::Ready => "ready",
        WorkspaceState::SharedOnly => "shared_only",
        WorkspaceState::LocalOnly => "local_only",
        WorkspaceState::Migrating => "migrating",
        WorkspaceState::Error => "error",
    }
}

fn scan_state(state: ScanState) -> &'static str {
    match state {
        ScanState::Scanning => "scanning",
        ScanState::Ready => "ready",
        ScanState::Incomplete => "incomplete",
        ScanState::Error => "error",
    }
}

fn index_state(state: IndexState) -> &'static str {
    match state {
        IndexState::Missing => "missing",
        IndexState::Ready => "ready",
        IndexState::Stale => "stale",
        IndexState::Error => "error",
    }
}

fn task_kind(kind: IndexTaskKind) -> &'static str {
    match kind {
        IndexTaskKind::Building => "building",
        IndexTaskKind::Updating => "updating",
        IndexTaskKind::Rebuilding => "rebuilding",
    }
}

fn reason(reason: mdctrl_protocol::CoverageReason) -> &'static str {
    use mdctrl_protocol::CoverageReason::{
        HistoryLagged, IndexUnavailable, PermissionDenied, ReadFailed, RuleUnavailable,
    };
    match reason {
        PermissionDenied => "permission_denied",
        ReadFailed => "read_failed",
        RuleUnavailable => "rule_unavailable",
        HistoryLagged => "history_lagged",
        IndexUnavailable => "index_unavailable",
    }
}

#[cfg(test)]
mod tests {
    use mdctrl_protocol::domain::index::{IndexCoverage, IndexStatus};
    use mdctrl_protocol::domain::search::{FindHit, SearchHit, SearchSnippet};
    use mdctrl_protocol::domain::workspace::{ConfigSummary, ScanSummary, WorkspaceStatus};
    use mdctrl_protocol::{
        ErrorCode, ErrorInfo, IndexVersion, PageInfo, SourcePosition, SourceSpan, Timestamp,
        WorkspaceId, WorkspaceSchemaVersion,
    };

    use super::*;
    use crate::commands::init::InitData;
    use crate::commands::status::StatusData;

    fn timestamp() -> Timestamp {
        Timestamp::new("2026-01-02T03:04:05.006Z").unwrap()
    }

    fn status_data(workspace_state: WorkspaceState, index_state: IndexState) -> StatusData {
        StatusData {
            workspace: WorkspaceStatus {
                workspace_id: WorkspaceId::new("opaque-id").unwrap(),
                schema_version: WorkspaceSchemaVersion(1),
                state: workspace_state,
                display_name: "notes\u{1b}[31m".to_owned(),
                config_summary: ConfigSummary {
                    sections: Vec::new(),
                    warnings: Vec::new(),
                },
                scan_summary: ScanSummary {
                    state: ScanState::Ready,
                    complete: true,
                    documents: 3,
                    failed_regions: Vec::new(),
                    updated_at: timestamp(),
                },
                lock: None,
            },
            index: IndexStatus {
                state: index_state,
                task: None,
                index_version: IndexVersion(0),
                documents: 0,
                updated_at: timestamp(),
                coverage: IndexCoverage {
                    complete: false,
                    failed_regions: Vec::new(),
                    updated_at: timestamp(),
                },
                last_error: if index_state == IndexState::Error {
                    Some(ErrorInfo {
                        code: ErrorCode::new("index.failed").unwrap(),
                        message: "bad\u{1b}[31m".to_owned(),
                        retryable: false,
                        details: None,
                        hint: Some("retry\nlater".to_owned()),
                    })
                } else {
                    None
                },
            },
        }
    }

    #[test]
    fn init_output_uses_stable_key_values() {
        let data = InitData {
            state: WorkspaceState::Ready,
            workspace_id: WorkspaceId::new("opaque-id").unwrap(),
            schema_version: WorkspaceSchemaVersion(1),
            created: vec!["local_state_dir", "meta_file"],
            skipped: vec!["git_ignore"],
        };
        let mut output = Vec::new();
        write_init(&mut output, &data).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("state: ready\n"));
        assert!(text.contains("workspace_id: opaque-id\n"));
        assert!(text.contains("schema_version: 1\n"));
        assert!(text.contains("created: local_state_dir, meta_file\n"));
        assert!(text.contains("skipped: git_ignore\n"));
    }

    #[test]
    fn status_output_is_sanitized_and_quiet_suppresses_hints() {
        let data = status_data(WorkspaceState::Ready, IndexState::Missing);
        let mut output = Vec::new();
        write_status(&mut output, &data, false).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("workspace.state: ready\n"));
        assert!(text.contains("workspace.name: notes\u{FFFD}[31m\n"));
        assert!(text.contains("index.state: missing\n"));
        assert!(text.contains("index.hint: search or open will build the index automatically"));
        assert!(!text.contains('\u{1b}'));

        let mut quiet = Vec::new();
        write_status(&mut quiet, &data, true).unwrap();
        assert!(!String::from_utf8(quiet).unwrap().contains("index.hint:"));

        let error_data = status_data(WorkspaceState::Ready, IndexState::Error);
        let mut errors = Vec::new();
        write_status(&mut errors, &error_data, false).unwrap();
        let error_text = String::from_utf8(errors).unwrap();
        assert!(error_text.contains("index.last_error.code: index.failed"));
        assert!(error_text.contains("index.last_error.message: bad\u{FFFD}[31m"));
        assert!(error_text.contains("index.last_error.hint: retry later"));
        assert!(
            error_text.contains("index.hint: search or open will rebuild the index automatically")
        );
    }

    fn span_at(line: u32) -> SourceSpan {
        SourceSpan::new(
            SourcePosition::new(line, 1).unwrap(),
            SourcePosition::new(line, 3).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn search_and_find_outputs_keep_order_and_sanitize_untrusted_text() {
        let query = SearchQueryReply {
            hits: vec![
                SearchHit {
                    path: "docs/a.md".parse().unwrap(),
                    title: Some("Title\u{1b}[31m".to_owned()),
                    score: 1.0,
                    snippet: SearchSnippet {
                        text: "snippet".to_owned(),
                        source_span: span_at(12),
                        highlights: Vec::new(),
                    },
                },
                SearchHit {
                    path: "docs/b.md".parse().unwrap(),
                    title: None,
                    score: 0.5,
                    snippet: SearchSnippet {
                        text: "bad\r\nline".to_owned(),
                        source_span: span_at(3),
                        highlights: Vec::new(),
                    },
                },
            ],
            page: PageInfo {
                truncated: true,
                total: None,
            },
            index_version: IndexVersion(4),
        };
        let mut out = Vec::new();
        write_search(&mut out, &query).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "docs/a.md:12  Title\u{FFFD}[31m");
        assert_eq!(lines[1], "docs/b.md:3  bad line");
        assert_eq!(lines[2], "2 results (truncated), index version 4");
        assert!(!text.contains('\u{1b}'));

        let find = SearchFindReply {
            hits: vec![
                FindHit {
                    path: "docs/a.md".parse().unwrap(),
                    title: Some("Title".to_owned()),
                    score: None,
                },
                FindHit {
                    path: "docs/c.md".parse().unwrap(),
                    title: None,
                    score: Some(0.2),
                },
            ],
            page: PageInfo {
                truncated: false,
                total: Some(2),
            },
            index_version: IndexVersion(2),
        };
        let mut out = Vec::new();
        write_find(&mut out, &find).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(
            text,
            "docs/a.md  Title\ndocs/c.md\n2 results, index version 2\n"
        );
    }

    #[test]
    fn status_data_serializes_protocol_fields_and_omits_no_task() {
        let data = status_data(WorkspaceState::Ready, IndexState::Missing);
        let value = serde_json::to_value(&data).unwrap();
        assert_eq!(value["workspace"]["state"], "ready");
        assert_eq!(value["workspace"]["workspace_id"], "opaque-id");
        assert_eq!(value["workspace"]["scan_summary"]["documents"], 3);
        assert_eq!(value["index"]["state"], "missing");
        assert_eq!(value["index"]["index_version"], 0);
        assert_eq!(value["index"]["coverage"]["complete"], false);
        assert!(value["index"].get("task").is_none());
        assert!(value["index"].get("last_error").is_none());
    }
}
