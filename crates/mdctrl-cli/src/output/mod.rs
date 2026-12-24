//! Output envelope and human-readable formatting.

pub(crate) mod error;
pub(crate) mod human;
mod sanitize;

use std::io::{self, Write};

use mdctrl_protocol::{ErrorInfo, Warning};
use serde::Serialize;

/// Current CLI envelope schema version.
pub(crate) const SCHEMA_VERSION: u32 = 1;

/// Structured output of one command.
#[derive(Debug, Serialize)]
pub(crate) struct CliEnvelope<T> {
    pub schema_version: u32,
    pub command: &'static str,
    pub ok: bool,
    pub data: Option<T>,
    pub error: Option<ErrorInfo>,
    pub warnings: Vec<Warning>,
}

impl<T> CliEnvelope<T> {
    /// Builds a successful envelope.
    pub(crate) fn success(command: &'static str, data: T, warnings: Vec<Warning>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            command,
            ok: true,
            data: Some(data),
            error: None,
            warnings,
        }
    }

    /// Builds a failed envelope.
    pub(crate) fn failure(command: &'static str, error: ErrorInfo, warnings: Vec<Warning>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            command,
            ok: false,
            data: None,
            error: Some(error),
            warnings,
        }
    }
}

/// Writes one complete JSON object followed by a newline.
pub(crate) fn write_envelope<T: Serialize>(
    out: &mut dyn Write,
    envelope: &CliEnvelope<T>,
) -> io::Result<()> {
    serde_json::to_writer(&mut *out, envelope).map_err(io::Error::other)?;
    writeln!(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mdctrl_protocol::ErrorCode;

    #[test]
    fn envelopes_have_stable_fields_and_null_optional_sides() {
        let success = CliEnvelope::success("status", serde_json::json!({"ok": true}), Vec::new());
        let text = serde_json::to_value(&success).unwrap();
        assert_eq!(text["schema_version"], 1);
        assert_eq!(text["command"], "status");
        assert_eq!(text["ok"], true);
        assert!(text["error"].is_null());
        assert_eq!(text["warnings"], serde_json::json!([]));

        let failure = CliEnvelope::<serde_json::Value>::failure(
            "init",
            ErrorInfo {
                code: ErrorCode::new("workspace.not_writable").unwrap(),
                message: "not writable".to_owned(),
                retryable: false,
                details: None,
                hint: Some("check permissions".to_owned()),
            },
            Vec::new(),
        );
        let text = serde_json::to_value(&failure).unwrap();
        assert_eq!(text["ok"], false);
        assert!(text["data"].is_null());
        assert_eq!(text["error"]["code"], "workspace.not_writable");
        assert_eq!(text["error"]["message"], "not writable");
    }
}
