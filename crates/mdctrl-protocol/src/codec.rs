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
