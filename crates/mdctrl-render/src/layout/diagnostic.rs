//! Stable layout diagnostics.

use crate::error::Severity;
use mdctrl_protocol::SourceSpan;

use super::LayoutDiagnostic;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LayoutIssue {
    ControlCharacter,
    HardBreak,
    CodeWrap,
    TableCompressed,
    TableStacked,
    DecorationOmitted,
    PhysicalLimit,
    MediaFallback,
    MediaUnsupported,
}

impl LayoutIssue {
    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::ControlCharacter => "layout.control_character",
            Self::HardBreak => "layout.hard_break",
            Self::CodeWrap => "layout.code_wrap",
            Self::TableCompressed => "layout.table_compressed",
            Self::TableStacked => "layout.table_stacked",
            Self::DecorationOmitted => "layout.decoration_omitted",
            Self::PhysicalLimit => "layout.physical_limit",
            Self::MediaFallback => "layout.media_fallback",
            Self::MediaUnsupported => "layout.media_unsupported",
        }
    }

    pub(crate) const fn message(self) -> &'static str {
        match self {
            Self::ControlCharacter => "control character was replaced for terminal display",
            Self::HardBreak => "long fragment was hard-broken at a grapheme boundary",
            Self::CodeWrap => "code line was wrapped to fit the layout width",
            Self::TableCompressed => "table columns were compressed to fit the layout width",
            Self::TableStacked => "table was stacked because columns do not fit",
            Self::DecorationOmitted => "decoration was reduced to fit the layout width",
            Self::PhysicalLimit => "a grapheme is wider than the available layout width",
            Self::MediaFallback => "media is shown as fallback text",
            Self::MediaUnsupported => "media kind does not match its metrics",
        }
    }
}

pub(crate) fn diagnostic(
    issue: LayoutIssue,
    span: Option<SourceSpan>,
    related: Vec<SourceSpan>,
) -> LayoutDiagnostic {
    LayoutDiagnostic {
        code: issue.code().to_owned(),
        severity: Severity::Warning,
        message: issue.message().to_owned(),
        span,
        related,
    }
}
