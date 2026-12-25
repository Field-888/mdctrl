//! Turns `tracing` events into records and records into lines.

use std::fmt::{self, Write};
use std::sync::Arc;

use mdctrl_core::workspace::LogFormat;
use mdctrl_protocol::Timestamp;
use serde::Serialize;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id};
use tracing::subscriber::Interest;
use tracing::{Event, Metadata, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

use super::Level;
use super::redact::Cleaner;
use super::writer::Outlet;

/// Everything that a line can say besides its message.
#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct Fields {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primitive: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Records that were lost before this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dropped: Option<u64>,
}

impl Fields {
    fn texts(&mut self) -> [(&'static str, &mut Option<String>); 6] {
        [
            ("session_id", &mut self.session_id),
            ("request_id", &mut self.request_id),
            ("primitive", &mut self.primitive),
            ("job_id", &mut self.job_id),
            ("path", &mut self.path),
            ("code", &mut self.code),
        ]
    }
}

/// One diagnostic, not yet fit to be stored.
#[derive(Clone, Debug)]
pub(super) struct Record {
    pub at: Timestamp,
    pub level: Level,
    pub target: String,
    pub message: String,
    pub fields: Fields,
}

#[derive(Serialize)]
struct JsonLine<'a> {
    timestamp: &'a str,
    level: &'a str,
    target: &'a str,
    message: &'a str,
    instance_id: &'a str,
    #[serde(flatten)]
    fields: &'a Fields,
}

impl Record {
    /// Returns the line that is stored, with its line break. Every text is cleaned here, so a new
    /// field cannot be forgotten.
    pub(super) fn into_line(
        mut self,
        cleaner: &Cleaner,
        instance_id: &str,
        format: LogFormat,
    ) -> String {
        let message = cleaner.clean(&self.message);
        for (name, text) in self.fields.texts() {
            if let Some(text) = text {
                *text = if name == "path" {
                    Cleaner::clean_path(text)
                } else {
                    cleaner.clean(text)
                };
            }
        }
        let (at, level) = (self.at.as_str(), self.level.name());
        let mut line = match format {
            LogFormat::Json => {
                let line = JsonLine {
                    timestamp: at,
                    level,
                    target: &self.target,
                    message: &message,
                    instance_id,
                    fields: &self.fields,
                };
                // Strings and numbers can always be encoded.
                serde_json::to_string(&line).unwrap_or_default()
            }
            LogFormat::Text => {
                let level = level.to_uppercase();
                let mut line = format!("{at} {level:5} {}: {message}", self.target);
                for (name, text) in self.fields.texts() {
                    if let Some(text) = text {
                        add(&mut line, name, &quote(text));
                    }
                }
                let Fields {
                    duration_ms,
                    dropped,
                    ..
                } = self.fields;
                for (name, number) in [("duration_ms", duration_ms), ("dropped", dropped)] {
                    if let Some(number) = number {
                        add(&mut line, name, &number);
                    }
                }
                add(&mut line, "instance_id", &instance_id);
                line
            }
        };
        line.push('\n');
        line
    }
}

fn add(line: &mut String, name: &str, value: &dyn fmt::Display) {
    // Writing to a string cannot fail.
    let _ = write!(line, " {name}={value}");
}

fn quote(text: &str) -> String {
    let needs_quotes = |character: char| character.is_whitespace() || "\"=".contains(character);
    if text.is_empty() || text.contains(needs_quotes) {
        serde_json::to_string(text).unwrap_or_default()
    } else {
        text.to_owned()
    }
}

/// Collects the fields that are known. All others are left out, so nothing gets into the log by
/// accident.
#[derive(Default)]
struct Collector {
    origin: String,
    message: String,
    fields: Fields,
}

impl Visit for Collector {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => value.clone_into(&mut self.message),
            "origin" => value.clone_into(&mut self.origin),
            name => {
                let mut texts = self.fields.texts().into_iter();
                if let Some((_, text)) = texts.find(|(known, _)| *known == name) {
                    *text = Some(value.to_owned());
                }
            }
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "duration_ms" {
            self.fields.duration_ms = Some(value);
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn fmt::Debug) {}
}

/// Passes the events of one server to its outlet.
pub(super) struct RecordLayer(Arc<Outlet>);

impl RecordLayer {
    pub(super) fn new(outlet: Arc<Outlet>) -> Self {
        Self(outlet)
    }
}

impl From<tracing::Level> for Level {
    fn from(level: tracing::Level) -> Self {
        match level {
            tracing::Level::ERROR => Self::Error,
            tracing::Level::WARN => Self::Warn,
            tracing::Level::INFO => Self::Info,
            tracing::Level::DEBUG => Self::Debug,
            tracing::Level::TRACE => Self::Trace,
        }
    }
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for RecordLayer {
    /// The level can change at any time, so no answer may be kept.
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        Interest::sometimes()
    }

    fn enabled(&self, metadata: &Metadata<'_>, _: Context<'_, S>) -> bool {
        metadata.is_span() || self.0.is_wanted((*metadata.level()).into())
    }

    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, context: Context<'_, S>) {
        let Some(span) = context.span(id) else {
            return;
        };
        let mut collector = Collector::default();
        if let Some(parent) = span.parent()
            && let Some(fields) = parent.extensions().get::<Fields>()
        {
            collector.fields = fields.clone();
        }
        attributes.record(&mut collector);
        span.extensions_mut().insert(collector.fields);
    }

    fn on_event(&self, event: &Event<'_>, context: Context<'_, S>) {
        let mut collector = Collector::default();
        if let Some(span) = context.event_span(event)
            && let Some(fields) = span.extensions().get::<Fields>()
        {
            collector.fields = fields.clone();
        }
        event.record(&mut collector);
        self.0.push(Record {
            at: self.0.now(),
            level: (*event.metadata().level()).into(),
            target: collector.origin,
            message: collector.message,
            fields: collector.fields,
        });
    }
}
