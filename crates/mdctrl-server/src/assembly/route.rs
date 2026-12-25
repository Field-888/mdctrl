//! Translation between wire requests and typed bus messages.

use std::time::Instant;

use mdctrl_core::{Bus, BusCommand, BusQuery, CommandId, ErrorReport, QueryId};
use mdctrl_protocol::validate::check_message_size;
use mdctrl_protocol::{
    ByteSize, DocumentPath, ErrorInfo, LimitKind, Primitive, PrimitiveId, ProtocolError, Reply,
    RequestId, Response, Validate, ValidationError, Value, codec,
};

use crate::dispatch::{
    Answer, JobTicket, PathReady, QueryContext, QueryOutput, QueryTask, RequestMessage,
    RequestScope, ServerError, internal, report_to_error_info,
};
use crate::logging::Log;

/// Query of a protocol primitive on its way to the service.
pub(crate) struct ProtocolQuery<P: Primitive> {
    id: QueryId,
    pub payload: P::Request,
    #[cfg_attr(not(test), expect(dead_code, reason = "no query needs the caller yet"))]
    pub context: RequestScope,
}

impl<P: Primitive + 'static> BusQuery for ProtocolQuery<P> {
    type Output = QueryOutput<P::Reply>;

    fn id(&self) -> QueryId {
        self.id.clone()
    }
}

/// Job request of a protocol primitive on its way to the service.
#[cfg_attr(not(test), expect(dead_code, reason = "built by index jobs, SV-15"))]
pub(crate) struct ProtocolJob<P: Primitive> {
    id: CommandId,
    pub payload: P::Request,
    pub context: RequestScope,
    pub ticket: JobTicket,
}

impl<P: Primitive + 'static> BusCommand for ProtocolJob<P> {
    type Output = P::Reply;

    fn id(&self) -> CommandId {
        self.id.clone()
    }
}

/// Query task whose result is already in wire form.
pub(crate) type WireTask = Box<dyn FnOnce(&QueryContext) -> Reply<Value> + Send>;

/// Continuation of a parked request.
pub(crate) type WireResume = Box<dyn FnOnce(PathReady) -> Result<WireTask, ErrorReport>>;

/// What the dispatcher does next with a request.
pub(crate) enum Dispatched {
    Reply(Reply<Value>),
    Run(WireTask),
    Wait {
        path: DocumentPath,
        need_model: bool,
        resume: WireResume,
    },
}

/// Type-erased access to one primitive.
pub(crate) trait Route {
    fn call(
        &self,
        bus: &mut Bus,
        message: &mut RequestMessage,
        encoder: Encoder,
    ) -> Result<Dispatched, ErrorReport>;

    /// Whether a panic leaves the server state intact. True only for queries.
    fn is_read_only(&self) -> bool;
}

/// Route of an `Execution::Unary` primitive.
pub(crate) struct QueryRoute<P>(std::marker::PhantomData<fn(P)>);

/// Route of an `Execution::Job` primitive.
#[cfg_attr(not(test), expect(dead_code, reason = "used by index jobs, SV-15"))]
pub(crate) struct JobRoute<P>(std::marker::PhantomData<fn(P)>);

impl<P> QueryRoute<P> {
    pub(crate) fn new() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<P> JobRoute<P> {
    #[cfg_attr(not(test), expect(dead_code, reason = "called by index jobs, SV-15"))]
    pub(crate) fn new() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<P: Primitive + 'static> Route for QueryRoute<P> {
    fn call(
        &self,
        bus: &mut Bus,
        message: &mut RequestMessage,
        encoder: Encoder,
    ) -> Result<Dispatched, ErrorReport> {
        let request = codec::decode_request::<P>(&message.request).map_err(rejected)?;
        let output = bus.dispatch_query(ProtocolQuery::<P> {
            id: QueryId::new(P::descriptor().id.as_ref()).map_err(ErrorReport::new)?,
            payload: request.payload,
            context: scope(message),
        })?;
        let encode_task = |encoder: Encoder, task: QueryTask<P::Reply>| -> WireTask {
            Box::new(move |context| {
                let result = context.check().and_then(|()| task(context));
                encoder.encode::<P>(result)
            })
        };
        Ok(match output {
            QueryOutput::Ready(answer) => Dispatched::Reply(encoder.encode::<P>(Ok(answer))),
            QueryOutput::Run(task) => Dispatched::Run(encode_task(encoder, task)),
            QueryOutput::WaitForPath {
                path,
                need_model,
                resume,
            } => Dispatched::Wait {
                path,
                need_model,
                resume: Box::new(move |ready| Ok(encode_task(encoder, resume(ready)?))),
            },
        })
    }

    fn is_read_only(&self) -> bool {
        true
    }
}

impl<P: Primitive + 'static> Route for JobRoute<P> {
    fn call(
        &self,
        bus: &mut Bus,
        message: &mut RequestMessage,
        encoder: Encoder,
    ) -> Result<Dispatched, ErrorReport> {
        let request = codec::decode_request::<P>(&message.request).map_err(rejected)?;
        let ticket = message.context.job.take();
        let ticket = ticket.ok_or_else(|| internal("the job request has no ticket"))?;
        let reply = bus.dispatch_command(ProtocolJob::<P> {
            id: CommandId::new(P::descriptor().id.as_ref()).map_err(ErrorReport::new)?,
            payload: request.payload,
            context: scope(message),
            ticket,
        })?;
        Ok(Dispatched::Reply(encoder.encode::<P>(Ok(reply.into()))))
    }

    fn is_read_only(&self) -> bool {
        false
    }
}

/// Turns results into replies. Can move to a query thread.
#[derive(Clone)]
pub(crate) struct Encoder {
    pub request_id: RequestId,
    pub primitive: PrimitiveId,
    pub max_message_bytes: ByteSize,
    /// Names the request in every record.
    pub log: Log,
    pub received: Instant,
}

impl Encoder {
    /// Sends the answer and notes it in the log.
    pub(crate) fn answer(&self, message: RequestMessage, reply: Reply<Value>) {
        let code = reply.error().map(|error| error.code.as_ref());
        self.log.answered(code, self.received.elapsed());
        message.complete(reply);
    }

    /// Encodes a result, checks its size and projects failures.
    pub(crate) fn encode<P: Primitive>(
        &self,
        result: Result<Answer<P::Reply>, ErrorReport>,
    ) -> Reply<Value> {
        result
            .and_then(|answer| self.encode_answer::<P>(answer))
            .unwrap_or_else(|report| self.failure(report))
    }

    /// Projects a failure. The cause of an internal error goes to the log only.
    pub(crate) fn failure(&self, report: ErrorReport) -> Reply<Value> {
        if report.primary().code() == mdctrl_protocol::base::error::INTERNAL {
            self.log.failed(self.primitive.as_ref(), &report);
        }
        self.fit(report_to_error_info(report))
    }

    /// Shortens a failure until it fits into a message.
    ///
    /// The code tells most, so it is kept as long as possible. The last form has a fixed size and is
    /// used without another check.
    fn fit(&self, info: ErrorInfo) -> Reply<Value> {
        let is_small = |info: &ErrorInfo| {
            let reply = Reply::failure(info.clone());
            self.check_size(reply).is_ok()
        };
        if is_small(&info) {
            return Reply::failure(info);
        }
        self.log.warn(&format!(
            "the error {} of {} was too large and was shortened",
            info.code, self.primitive
        ));
        let mut shorter = info;
        if let Some(Value::Object(details)) = &mut shorter.details {
            details.remove("related");
        }
        if is_small(&shorter) {
            return Reply::failure(shorter);
        }
        shorter.details = None;
        shorter.message = shorten(&shorter.message);
        if is_small(&shorter) {
            return Reply::failure(shorter);
        }
        let kind = LimitKind::MessageBytes;
        ServerError::LimitExceeded { kind }.into()
    }

    /// Checks the size of the whole response, because warnings and the envelope count as well.
    fn check_size(&self, reply: Reply<Value>) -> Result<Reply<Value>, ErrorReport> {
        let response = Response {
            id: self.request_id.clone(),
            primitive: self.primitive.clone(),
            meta: None,
            reply,
        };
        let size = codec::encode_json(&response).map_err(internal)?.len();
        check_message_size(size, self.max_message_bytes)
            .map_err(|error| rejected(ProtocolError::Validation(error)))?;
        Ok(response.reply)
    }

    fn encode_answer<P: Primitive>(
        &self,
        answer: Answer<P::Reply>,
    ) -> Result<Reply<Value>, ErrorReport> {
        answer.value.validate().map_err(internal)?;
        let value = codec::encode_value(&answer.value).map_err(internal)?;
        self.check_size(Reply::success(value).with_warnings(answer.warnings))
    }
}

/// Keeps the beginning of a message, which names the problem.
fn shorten(message: &str) -> String {
    const LENGTH: usize = 200;
    let mut text: String = message.chars().take(LENGTH).collect();
    if text.len() < message.len() {
        text.push_str("...");
    }
    text
}

/// Converts a protocol failure, which has the same code on every path.
fn rejected(error: ProtocolError) -> ErrorReport {
    ErrorReport::new(match error {
        ProtocolError::LimitExceeded { kind }
        | ProtocolError::Validation(ValidationError::LimitExceeded { kind }) => {
            ServerError::LimitExceeded { kind }
        }
        error => ServerError::InvalidMessage {
            reason: error.to_string(),
        },
    })
}

fn scope(message: &RequestMessage) -> RequestScope {
    RequestScope {
        session_id: message.context.session_id.clone(),
        request_id: message.context.request_id.clone(),
        principal: message.context.principal,
        deadline: message.context.deadline,
    }
}
