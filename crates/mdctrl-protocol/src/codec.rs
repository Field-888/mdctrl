//! JSON codec and typed conversion between wire envelopes and primitives.

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::base::ProtocolError;
use crate::error::Validate;
use crate::ids::PrimitiveId;
use crate::registry::{JobPrimitive, Primitive};
use crate::runtime::{JobInfo, Request, Response, WireRequest, WireResponse};
use crate::value::Value;

/// Encodes a value as one JSON document.
pub fn encode_json<T: Serialize>(value: &T) -> Result<Vec<u8>, ProtocolError> {
    serde_json::to_vec(value).map_err(serialization)
}

/// Decodes exactly one JSON document and validates it.
pub fn decode_json<T: DeserializeOwned + Validate>(input: &[u8]) -> Result<T, ProtocolError> {
    let value: T = serde_json::from_slice(input).map_err(invalid)?;
    value.validate()?;
    Ok(value)
}

/// Converts a typed payload to an open value.
pub fn encode_value<T: Serialize>(value: &T) -> Result<Value, ProtocolError> {
    let json = serde_json::to_value(value).map_err(serialization)?;
    serde_json::from_value(json).map_err(serialization)
}

/// Converts an open value to a typed payload and validates it.
pub fn decode_value<T: DeserializeOwned + Validate>(value: &Value) -> Result<T, ProtocolError> {
    let json = serde_json::to_value(value).map_err(invalid)?;
    let value: T = serde_json::from_value(json).map_err(invalid)?;
    value.validate()?;
    Ok(value)
}

/// Erases the payload type of a request for `P`.
pub fn encode_request<P: Primitive>(
    request: Request<P::Request>,
) -> Result<WireRequest, ProtocolError> {
    expect_primitive::<P>(&request.primitive)?;
    request.validate()?;
    Ok(Request {
        id: request.id,
        primitive: request.primitive,
        meta: request.meta,
        payload: encode_value(&request.payload)?,
    })
}

/// Restores the payload type of a request for `P`.
pub fn decode_request<P: Primitive>(
    request: &WireRequest,
) -> Result<Request<P::Request>, ProtocolError> {
    expect_primitive::<P>(&request.primitive)?;
    request.validate()?;
    Ok(Request {
        id: request.id.clone(),
        primitive: request.primitive.clone(),
        meta: request.meta.clone(),
        payload: decode_value(&request.payload)?,
    })
}

/// Erases the payload type of a response for `P`. Errors and warnings are kept.
pub fn encode_response<P: Primitive>(
    response: Response<P::Reply>,
) -> Result<WireResponse, ProtocolError> {
    expect_primitive::<P>(&response.primitive)?;
    response.validate()?;
    Ok(Response {
        id: response.id,
        primitive: response.primitive,
        meta: response.meta,
        reply: response.reply.try_map(|data| encode_value(&data))?,
    })
}

/// Restores the payload type of a response for `P`. Errors and warnings are kept.
pub fn decode_response<P: Primitive>(
    response: &WireResponse,
) -> Result<Response<P::Reply>, ProtocolError> {
    expect_primitive::<P>(&response.primitive)?;
    response.validate()?;
    Ok(Response {
        id: response.id.clone(),
        primitive: response.primitive.clone(),
        meta: response.meta,
        reply: response.reply.clone().try_map(|data| decode_value(&data))?,
    })
}

/// Encodes the final result of a job.
pub fn encode_job_result<P: JobPrimitive>(result: P::Result) -> Result<Value, ProtocolError> {
    result.validate()?;
    encode_value(&result)
}

/// Decodes the final result of a job started by `P`.
pub fn decode_job_result<P: JobPrimitive>(job: &JobInfo) -> Result<P::Result, ProtocolError> {
    expect_primitive::<P>(&job.primitive)?;
    match &job.result {
        Some(result) => decode_value(result),
        None => Err(ProtocolError::InvalidMessage {
            message: format!("job {} has no result", job.job_id),
        }),
    }
}

fn expect_primitive<P: Primitive>(actual: &PrimitiveId) -> Result<(), ProtocolError> {
    let expected = &P::descriptor().id;
    if expected == actual {
        return Ok(());
    }
    Err(ProtocolError::InvalidMessage {
        message: format!("expected primitive {expected}, found {actual}"),
    })
}

fn invalid(error: serde_json::Error) -> ProtocolError {
    ProtocolError::InvalidMessage {
        message: error.to_string(),
    }
}

fn serialization(error: serde_json::Error) -> ProtocolError {
    ProtocolError::Serialization {
        source: Box::new(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LimitKind;
    use crate::base::{ErrorInfo, Reply, Timestamp};
    use crate::domain::index::{IndexRebuildPrimitive, IndexUpdatePrimitive};
    use crate::ids::{ErrorCode, JobId, PrimitiveId, RequestId};
    use crate::runtime::{
        JobInfo, JobProgress, JobState, PingPrimitive, PingRequest, Pong, RequestMeta, ResponseMeta,
    };

    fn request_id() -> RequestId {
        RequestId::new("r-1").unwrap()
    }

    fn ping() -> Request<PingRequest> {
        Request {
            id: request_id(),
            primitive: PingPrimitive::descriptor().id.clone(),
            meta: Some(RequestMeta {
                generation: Some(crate::base::ViewGeneration(2)),
                timeout_ms: None,
                idempotency_key: Some("key".to_owned()),
            }),
            payload: PingRequest {},
        }
    }

    #[test]
    fn json_and_value_codecs_validate_their_input() {
        let bytes = encode_json(&PingRequest {}).unwrap();
        assert_eq!(bytes, b"{}");
        assert_eq!(decode_json::<PingRequest>(&bytes).unwrap(), PingRequest {});
        assert!(decode_json::<PingRequest>(b"{} {}").is_err());
        assert!(decode_json::<PingRequest>(b"{").is_err());

        let pong = Pong {
            server_time: Timestamp::from_unix_millis(42).unwrap(),
        };
        let value = encode_value(&pong).unwrap();
        assert_eq!(decode_value::<Pong>(&value).unwrap(), pong);

        let invalid = Value::Integer(1 << 53);
        assert!(encode_value(&invalid).is_err());
        assert!(decode_value::<Value>(&invalid).is_err());
    }

    #[test]
    fn typed_request_codec_checks_primitive_meta_and_payload() {
        let typed = ping();
        let wire = encode_request::<PingPrimitive>(typed.clone()).unwrap();
        assert_eq!(decode_request::<PingPrimitive>(&wire).unwrap(), typed);

        let wrong = Request {
            primitive: PrimitiveId::new("runtime.status").unwrap(),
            ..typed.clone()
        };
        assert!(encode_request::<PingPrimitive>(wrong).is_err());

        let mut wire = wire;
        wire.primitive = PrimitiveId::new("runtime.status").unwrap();
        assert!(decode_request::<PingPrimitive>(&wire).is_err());

        let mut invalid_meta = typed.clone();
        invalid_meta.meta = Some(RequestMeta {
            idempotency_key: Some(String::new()),
            ..RequestMeta::default()
        });
        assert!(encode_request::<PingPrimitive>(invalid_meta).is_err());

        let mut wire = encode_request::<PingPrimitive>(typed).unwrap();
        wire.payload = Value::String("wrong".to_owned());
        assert!(decode_request::<PingPrimitive>(&wire).is_err());
    }

    #[test]
    fn typed_response_codec_keeps_errors_warnings_and_meta() {
        let pong = Pong {
            server_time: Timestamp::from_unix_millis(7).unwrap(),
        };
        let response = crate::runtime::Response {
            id: request_id(),
            primitive: PingPrimitive::descriptor().id.clone(),
            meta: Some(ResponseMeta {
                generation: Some(crate::base::ViewGeneration(3)),
            }),
            reply: Reply::success(pong).with_warnings(vec![crate::base::Warning {
                code: ErrorCode::new("history.lagged").unwrap(),
                message: "history lags".to_owned(),
                details: None,
            }]),
        };
        let wire = encode_response::<PingPrimitive>(response.clone()).unwrap();
        assert_eq!(decode_response::<PingPrimitive>(&wire).unwrap(), response);

        let mut failed = response;
        failed.reply = Reply::failure(ErrorInfo {
            code: ErrorCode::new("internal").unwrap(),
            message: "failed".to_owned(),
            retryable: false,
            details: None,
            hint: None,
        })
        .with_warnings(vec![]);
        let wire = encode_response::<PingPrimitive>(failed.clone()).unwrap();
        assert_eq!(decode_response::<PingPrimitive>(&wire).unwrap(), failed);

        failed.primitive = PrimitiveId::new("runtime.status").unwrap();
        assert!(encode_response::<PingPrimitive>(failed.clone()).is_err());
        let mut wire = encode_response::<PingPrimitive>(crate::runtime::Response {
            primitive: PingPrimitive::descriptor().id.clone(),
            ..failed.clone()
        })
        .unwrap();
        wire.primitive = PrimitiveId::new("runtime.status").unwrap();
        assert!(decode_response::<PingPrimitive>(&wire).is_err());
    }

    #[test]
    fn job_result_codec_checks_primitive_and_result_shape() {
        let result = crate::domain::index::IndexJobResult {
            state: crate::domain::index::IndexState::Ready,
            index_version: crate::base::IndexVersion(1),
            updated: 0,
            skipped: 0,
            errors: 0,
            coverage: crate::domain::index::IndexCoverage {
                complete: true,
                failed_regions: Vec::new(),
                updated_at: Timestamp::from_unix_millis(0).unwrap(),
            },
        };
        let encoded = encode_job_result::<IndexUpdatePrimitive>(result.clone()).unwrap();
        let job = JobInfo {
            job_id: JobId::new("job-1").unwrap(),
            primitive: IndexUpdatePrimitive::descriptor().id.clone(),
            state: JobState::Succeeded,
            progress: JobProgress::default(),
            result: Some(encoded),
        };
        assert_eq!(
            decode_job_result::<IndexUpdatePrimitive>(&job).unwrap(),
            result
        );
        assert!(decode_job_result::<IndexRebuildPrimitive>(&job).is_err());

        let mut no_result = job.clone();
        no_result.result = None;
        assert!(decode_job_result::<IndexUpdatePrimitive>(&no_result).is_err());
        let mut invalid = job;
        invalid.result = Some(Value::Integer(1 << 53));
        assert!(decode_job_result::<IndexUpdatePrimitive>(&invalid).is_err());
    }

    #[test]
    fn protocol_errors_map_to_stable_codes() {
        let invalid = ProtocolError::InvalidMessage {
            message: "bad".to_owned(),
        };
        assert_eq!(invalid.code().as_ref(), "protocol.invalid_message");
        assert!(!invalid.into_error_info().retryable);

        let unsupported = ProtocolError::UnsupportedPrimitive {
            primitive: PrimitiveId::new("plugin.run").unwrap(),
        };
        assert_eq!(
            unsupported.code().as_ref(),
            "protocol.unsupported_primitive"
        );
        let limit = ProtocolError::LimitExceeded {
            kind: LimitKind::PathBytes,
        };
        assert_eq!(limit.code().as_ref(), "protocol.limit_exceeded");
    }
}
