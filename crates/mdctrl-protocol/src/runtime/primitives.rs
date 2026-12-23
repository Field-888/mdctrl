//! Marker types and descriptors of the control primitives.

use super::control::{
    CancelRequest, CancelResult, Catalog, CatalogRequest, PingRequest, Pong, ServerStatus,
    StatusRequest,
};
use super::errors::{
    HANDSHAKE_TIMEOUT, INVALID_MESSAGE, JOB_NOT_FOUND, REQUEST_NOT_FOUND, SESSION_CLOSED,
    SUBSCRIPTION_NOT_FOUND, UNSUPPORTED_CAPABILITY, UNSUPPORTED_PRIMITIVE, VERSION_MISMATCH,
};
use super::handshake::{Hello, Welcome};
use super::job::{JobCancelRequest, JobInfo, JobStatusRequest};
use super::subscription::{Subscribe, Subscribed, Unsubscribe, Unsubscribed};
use crate::base::Execution;
use crate::domain::workspace::errors as workspace;
use crate::ids::{PayloadType, PrimitiveId};
use crate::registry::{DescriptorSpec, primitives};

/// Fills the fields that every control primitive shares.
const fn control(
    id: &'static str,
    execution: Execution,
    input: Option<PayloadType>,
    output: &'static str,
    errors: &'static [crate::ids::ErrorCode],
) -> DescriptorSpec {
    DescriptorSpec {
        id: PrimitiveId::from_static(id),
        access: None,
        execution,
        input,
        output: Some(PayloadType::from_static(output)),
        errors,
        events: &[],
        limits: &[],
    }
}

primitives! {
    /// Opens a session.
    HelloPrimitive(Hello => Welcome) = control(
        "runtime.hello",
        Execution::Unary,
        Some(PayloadType::from_static("Hello")),
        "Welcome",
        const {
            &[
                INVALID_MESSAGE,
                VERSION_MISMATCH,
                UNSUPPORTED_PRIMITIVE,
                UNSUPPORTED_CAPABILITY,
                HANDSHAKE_TIMEOUT,
                workspace::PERMISSION_DENIED,
                workspace::NOT_FOUND,
                workspace::NOT_INITIALIZED,
                workspace::SCHEMA_UNSUPPORTED,
                workspace::SCHEMA_MIGRATION_FAILED,
                workspace::STATE_INVALID,
            ]
        },
    );
    /// Checks that the session is alive.
    PingPrimitive(PingRequest => Pong) = control(
        "runtime.ping",
        Execution::Unary,
        None,
        "Pong",
        const { &[SESSION_CLOSED] },
    );
    /// Describes the running server.
    StatusPrimitive(StatusRequest => ServerStatus) = control(
        "runtime.status",
        Execution::Unary,
        None,
        "ServerStatus",
        const { &[SESSION_CLOSED] },
    );
    /// Lists the available primitives.
    CatalogPrimitive(CatalogRequest => Catalog) = control(
        "runtime.catalog",
        Execution::Unary,
        None,
        "Catalog",
        const { &[SESSION_CLOSED] },
    );
    /// Subscribes to events.
    SubscribePrimitive(Subscribe => Subscribed) = control(
        "runtime.subscribe",
        Execution::Subscription,
        Some(PayloadType::from_static("Subscribe")),
        "Subscribed",
        const { &[INVALID_MESSAGE, workspace::PERMISSION_DENIED] },
    );
    /// Closes a subscription.
    UnsubscribePrimitive(Unsubscribe => Unsubscribed) = control(
        "runtime.unsubscribe",
        Execution::Unary,
        Some(PayloadType::from_static("Unsubscribe")),
        "Unsubscribed",
        const { &[SUBSCRIPTION_NOT_FOUND] },
    );
    /// Cancels a request.
    CancelPrimitive(CancelRequest => CancelResult) = control(
        "runtime.cancel",
        Execution::Unary,
        Some(PayloadType::from_static("CancelRequest")),
        "CancelResult",
        const { &[REQUEST_NOT_FOUND] },
    );
    /// Reads a job.
    JobStatusPrimitive(JobStatusRequest => JobInfo) = control(
        "runtime.job.status",
        Execution::Unary,
        Some(PayloadType::from_static("JobStatusRequest")),
        "JobInfo",
        const { &[JOB_NOT_FOUND] },
    );
    /// Cancels a job.
    JobCancelPrimitive(JobCancelRequest => JobInfo) = control(
        "runtime.job.cancel",
        Execution::Unary,
        Some(PayloadType::from_static("JobCancelRequest")),
        "JobInfo",
        const { &[JOB_NOT_FOUND] },
    );
}
