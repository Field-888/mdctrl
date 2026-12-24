//! Test doubles that need no terminal and no server. Compiled for unit tests only.

use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use crossterm::event::Event;
use mdctrl_protocol::RequestId;
use ratatui::buffer::Buffer;

use crate::backend::{Backend, BackendError, BackendMessage, UiRequest};
use crate::terminal::{TerminalCapabilities, TerminalIo};

/// Records requests and returns the queued messages in order. Never waits.
#[derive(Debug, Default)]
pub(crate) struct ScriptedBackend {
    pub sent: Vec<UiRequest>,
    pub cancelled: Vec<RequestId>,
    pub incoming: VecDeque<BackendMessage>,
    pub closed: bool,
}

impl Backend for ScriptedBackend {
    fn send(&mut self, request: UiRequest) -> Result<RequestId, BackendError> {
        if self.closed {
            return Err(BackendError::InvalidState);
        }
        self.sent.push(request);
        Ok(RequestId::new(format!("r-{}", self.sent.len())).unwrap())
    }

    fn poll(&mut self, _timeout: Duration) -> Result<Option<BackendMessage>, BackendError> {
        Ok(self.incoming.pop_front())
    }

    fn cancel(&mut self, id: RequestId) -> Result<(), BackendError> {
        self.cancelled.push(id);
        Ok(())
    }

    fn close(&mut self) -> Result<(), BackendError> {
        self.closed = true;
        Ok(())
    }
}

/// Records terminal calls and serves a scripted event queue.
#[derive(Debug)]
pub(crate) struct MemoryTerminal {
    pub entered: u32,
    pub restored: u32,
    pub size: (u16, u16),
    pub events: VecDeque<Event>,
    pub drawn: Vec<Buffer>,
    pub cursor_calls: Vec<Option<(u16, u16)>>,
    pub fail_enter: bool,
    pub fail_restore: bool,
}

impl Default for MemoryTerminal {
    fn default() -> Self {
        Self {
            entered: 0,
            restored: 0,
            size: (80, 24),
            events: VecDeque::new(),
            drawn: Vec::new(),
            cursor_calls: Vec::new(),
            fail_enter: false,
            fail_restore: false,
        }
    }
}

impl MemoryTerminal {
    pub(crate) fn with_size(width: u16, height: u16) -> Self {
        Self {
            size: (width, height),
            ..Self::default()
        }
    }

    pub(crate) fn push_event(&mut self, event: Event) {
        self.events.push_back(event);
    }
}

impl TerminalIo for MemoryTerminal {
    fn enter(&mut self) -> io::Result<()> {
        if self.fail_enter {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "memory terminal refused enter",
            ));
        }
        self.entered += 1;
        Ok(())
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.fail_restore {
            return Err(io::Error::other("memory terminal refused restore"));
        }
        self.restored += 1;
        Ok(())
    }

    fn size(&self) -> io::Result<(u16, u16)> {
        Ok(self.size)
    }

    fn poll(&mut self, _timeout: Duration) -> io::Result<Option<Event>> {
        Ok(self.events.pop_front())
    }

    fn draw(&mut self, frame: &Buffer) -> io::Result<()> {
        self.drawn.push(frame.clone());
        Ok(())
    }

    fn set_cursor(&mut self, position: Option<(u16, u16)>) -> io::Result<()> {
        self.cursor_calls.push(position);
        Ok(())
    }

    fn capabilities(&self) -> TerminalCapabilities {
        TerminalCapabilities::plain(self.size.0, self.size.1)
    }
}
