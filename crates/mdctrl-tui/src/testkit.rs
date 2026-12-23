//! Test doubles that need no terminal and no server. Compiled for unit tests only.

use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use mdctrl_protocol::RequestId;

use crate::backend::{Backend, BackendError, BackendMessage, UiRequest};
use crate::terminal::TerminalIo;

/// Records requests and returns the queued messages in order. Never waits.
#[derive(Debug, Default)]
pub(crate) struct ScriptedBackend {
    pub sent: Vec<UiRequest>,
    pub cancelled: Vec<RequestId>,
    pub incoming: VecDeque<BackendMessage>,
    closed: bool,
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

/// Counts the calls that change the terminal.
#[derive(Debug, Default, Eq, PartialEq)]
pub(crate) struct MemoryTerminal {
    pub entered: u32,
    pub restored: u32,
}

impl TerminalIo for MemoryTerminal {
    fn enter(&mut self) -> io::Result<()> {
        self.entered += 1;
        Ok(())
    }

    fn restore(&mut self) -> io::Result<()> {
        self.restored += 1;
        Ok(())
    }

    fn size(&self) -> io::Result<(u16, u16)> {
        Ok((80, 24))
    }
}
