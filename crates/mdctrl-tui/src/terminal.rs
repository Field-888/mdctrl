//! Access to the terminal.

use std::io;

/// Terminal used by the interface. Tests replace it with one in memory.
///
/// Clients task 5 adds input polling and drawing together with the approved terminal crates,
/// because both need their event and buffer types.
pub trait TerminalIo {
    /// Enters raw mode and the alternate screen.
    fn enter(&mut self) -> io::Result<()>;

    /// Restores the terminal. Must be safe to call more than once.
    fn restore(&mut self) -> io::Result<()>;

    /// Returns the width and height in cells.
    fn size(&self) -> io::Result<(u16, u16)>;
}
