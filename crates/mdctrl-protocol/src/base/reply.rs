//! Reply contract.

use serde::{Deserialize, Deserializer, Serialize};

use super::error::{ErrorInfo, Warning};
use crate::error::{Validate, ValidationError};

/// Outcome of a request.
///
/// A failed reply always has an error and a successful one never does. Warnings are independent of
/// the outcome.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Reply<T> {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ErrorInfo>,
    warnings: Vec<Warning>,
}

#[derive(Deserialize)]
#[serde(bound = "T: Deserialize<'de>")]
struct ReplyWire<T> {
    ok: bool,
    #[serde(default)]
    data: Option<T>,
    #[serde(default)]
    error: Option<ErrorInfo>,
    warnings: Vec<Warning>,
}

impl<T> Reply<T> {
    /// Builds a successful reply.
    pub fn success(data: T) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
            warnings: Vec::new(),
        }
    }

    /// Builds a failed reply.
    pub fn failure(error: ErrorInfo) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(error),
            warnings: Vec::new(),
        }
    }

    /// Replaces the warnings.
    pub fn with_warnings(self, warnings: Vec<Warning>) -> Self {
        Self { warnings, ..self }
    }

    /// Returns whether the operation succeeded.
    pub fn is_ok(&self) -> bool {
        self.ok
    }

    /// Returns the payload.
    pub fn data(&self) -> Option<&T> {
        self.data.as_ref()
    }

    /// Consumes the reply and returns the payload.
    pub fn into_data(self) -> Option<T> {
        self.data
    }

    /// Returns the error of a failed reply.
    pub fn error(&self) -> Option<&ErrorInfo> {
        self.error.as_ref()
    }

    /// Returns the warnings.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// Checks that `ok` agrees with the presence of an error.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.ok == self.error.is_some() {
            return Err(ValidationError::invalid(
                "reply must have an error exactly when it failed",
            ));
        }
        Ok(())
    }

    /// Converts the payload and keeps everything else.
    pub(crate) fn try_map<U, E>(self, map: impl FnOnce(T) -> Result<U, E>) -> Result<Reply<U>, E> {
        Ok(Reply {
            ok: self.ok,
            data: self.data.map(map).transpose()?,
            error: self.error,
            warnings: self.warnings,
        })
    }
}

impl<T: Validate> Validate for Reply<T> {
    fn validate(&self) -> Result<(), ValidationError> {
        Reply::validate(self)?;
        self.data.validate()?;
        self.error.validate()?;
        self.warnings.validate()
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Reply<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = ReplyWire::deserialize(deserializer)?;
        let reply = Self {
            ok: wire.ok,
            data: wire.data,
            error: wire.error,
            warnings: wire.warnings,
        };
        Reply::validate(&reply).map_err(serde::de::Error::custom)?;
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::error::INTERNAL;

    fn error() -> ErrorInfo {
        ErrorInfo {
            code: INTERNAL,
            message: "failed".to_owned(),
            retryable: false,
            details: None,
            hint: None,
        }
    }

    #[test]
    fn wire_shape_keeps_warnings_and_omits_absent_fields() {
        let reply = Reply::success(1_u32);
        assert_eq!(
            serde_json::to_string(&reply).unwrap(),
            r#"{"ok":true,"data":1,"warnings":[]}"#
        );
        let warning = Warning {
            code: crate::domain::history::warnings::LAGGED,
            message: "history is behind".to_owned(),
            details: None,
        };
        let failed = Reply::<u32>::failure(error()).with_warnings(vec![warning]);
        let text = serde_json::to_string(&failed).unwrap();
        assert!(!text.contains("data"));
        assert_eq!(serde_json::from_str::<Reply<u32>>(&text).unwrap(), failed);
    }

    #[test]
    fn contradictory_replies_are_rejected() {
        for invalid in [
            r#"{"ok":false,"warnings":[]}"#,
            r#"{"ok":true,"error":{"code":"internal","message":"x","retryable":false},"warnings":[]}"#,
            r#"{"ok":true,"data":1}"#,
        ] {
            assert!(
                serde_json::from_str::<Reply<u32>>(invalid).is_err(),
                "{invalid}"
            );
        }
        assert!(
            serde_json::from_str::<Reply<u32>>(r#"{"ok":true,"data":null,"warnings":[]}"#).is_ok()
        );
    }

    #[test]
    fn related_errors_round_trip_through_details() {
        let info = error().with_related(vec![error(), error()]).unwrap();
        assert_eq!(info.related().unwrap().len(), 2);
        assert!(error().related().unwrap().is_empty());
    }
}
