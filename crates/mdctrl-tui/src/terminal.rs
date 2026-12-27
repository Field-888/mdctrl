//! Access to the terminal and terminal capability probing.

use std::io::{self, Stdout, Write};
use std::panic;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use mdctrl_protocol::runtime::{ColorDepth, ImageProtocol, ThemeMode};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::Buffer;

/// Terminal properties reported to the protocol and used by rendering.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalCapabilities {
    /// Width in cells.
    pub width: u32,
    /// Height in cells.
    pub height: u32,
    /// Cell width in pixels when known.
    pub cell_width_px: Option<u32>,
    /// Cell height in pixels when known.
    pub cell_height_px: Option<u32>,
    /// Supported colors.
    pub color_depth: ColorDepth,
    /// Supported image protocol. MVP1 renders text fallback only.
    pub image_protocol: ImageProtocol,
    /// Background brightness.
    pub theme_mode: ThemeMode,
    /// Whether synchronized output is available.
    pub sync_output: bool,
    /// Whether mouse reporting is enabled.
    pub mouse: bool,
}

impl TerminalCapabilities {
    /// Conservative capabilities for an unknown terminal.
    pub fn plain(width: u16, height: u16) -> Self {
        Self {
            width: u32::from(width),
            height: u32::from(height),
            cell_width_px: None,
            cell_height_px: None,
            color_depth: ColorDepth::Ansi16,
            image_protocol: ImageProtocol::None,
            theme_mode: ThemeMode::Unknown,
            sync_output: false,
            mouse: false,
        }
    }

    /// Probes the current environment and reports capabilities.
    pub fn detect(width: u16, height: u16) -> Self {
        let term = std::env::var("TERM").ok();
        let colorterm = std::env::var("COLORTERM").ok();
        let colorfgbg = std::env::var("COLORFGBG").ok();
        Self::detect_with(
            term.as_deref(),
            colorterm.as_deref(),
            colorfgbg.as_deref(),
            width,
            height,
        )
    }

    /// Pure detection helper used by tests and by [`detect`](Self::detect).
    pub fn detect_with(
        term: Option<&str>,
        colorterm: Option<&str>,
        colorfgbg: Option<&str>,
        width: u16,
        height: u16,
    ) -> Self {
        let term = term.unwrap_or("");
        let color_term = colorterm.unwrap_or("").to_ascii_lowercase();
        let color_depth = if color_term.contains("truecolor") || color_term.contains("24bit") {
            ColorDepth::TrueColor
        } else if term.contains("256color") || color_term.contains("256") {
            ColorDepth::Ansi256
        } else if term.is_empty() || term == "dumb" {
            ColorDepth::Mono
        } else {
            ColorDepth::Ansi16
        };
        let theme_mode = colorfgbg
            .and_then(|value| value.rsplit(';').next())
            .and_then(|value| value.trim().parse::<u8>().ok())
            .map_or(ThemeMode::Unknown, |index| {
                if index == 7 || index == 15 {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                }
            });
        let (cell_width_px, cell_height_px) = cell_pixel_size(width, height);
        Self {
            width: u32::from(width),
            height: u32::from(height),
            cell_width_px,
            cell_height_px,
            color_depth,
            image_protocol: ImageProtocol::None,
            theme_mode,
            sync_output: term.contains("kitty") || term.contains("wezterm"),
            mouse: false,
        }
    }

    /// Converts the capabilities to the protocol profile used by requests.
    pub fn profile(&self) -> mdctrl_protocol::runtime::TerminalProfile {
        mdctrl_protocol::runtime::TerminalProfile {
            width: self.width,
            height: self.height,
            cell_width_px: self.cell_width_px,
            cell_height_px: self.cell_height_px,
            color_depth: self.color_depth,
            image_protocol: self.image_protocol,
            theme_mode: self.theme_mode,
        }
    }
}

fn cell_pixel_size(width: u16, height: u16) -> (Option<u32>, Option<u32>) {
    if width == 0 || height == 0 {
        return (None, None);
    }
    match crossterm::terminal::window_size() {
        Ok(size) if size.width > 0 && size.height > 0 => {
            let cell_width = u32::from(size.width) / u32::from(width);
            let cell_height = u32::from(size.height) / u32::from(height);
            (
                (cell_width > 0).then_some(cell_width),
                (cell_height > 0).then_some(cell_height),
            )
        }
        _ => (None, None),
    }
}

/// Terminal used by the interface. Tests replace it with one in memory.
pub trait TerminalIo {
    /// Enters raw mode and the alternate screen.
    fn enter(&mut self) -> io::Result<()>;

    /// Restores the terminal. Must be safe to call more than once.
    fn restore(&mut self) -> io::Result<()>;

    /// Returns the width and height in cells.
    fn size(&self) -> io::Result<(u16, u16)>;

    /// Waits for an event up to `timeout`. Returns `None` on timeout.
    fn poll(&mut self, _timeout: Duration) -> io::Result<Option<Event>> {
        Ok(None)
    }

    /// Draws one completed frame.
    fn draw(&mut self, _frame: &Buffer) -> io::Result<()> {
        Ok(())
    }

    /// Moves or hides the cursor (`None` hides it).
    fn set_cursor(&mut self, _position: Option<(u16, u16)>) -> io::Result<()> {
        Ok(())
    }

    /// Returns the capabilities of this terminal.
    fn capabilities(&self) -> TerminalCapabilities {
        match self.size() {
            Ok((width, height)) => TerminalCapabilities::plain(width, height),
            Err(_) => TerminalCapabilities::plain(0, 0),
        }
    }
}

const INPUT_POLL_INTERVAL: Duration = Duration::from_millis(20);
const INPUT_STOP_TIMEOUT: Duration = Duration::from_millis(100);

/// Reads crossterm events on a helper thread so the synchronous event loop can
/// keep checking its interrupt flag if the terminal disappears.
///
/// Crossterm 0.29's mio event source can spin on `EIO` after a PTY hangup
/// instead of returning from `event::poll`; forwarding events through a channel
/// keeps the loop timeout bounded and lets `restore` proceed. The thread stops
/// on normal restore; on a vanished terminal it is detached and the process
/// exits right after cleanup.
struct InputReader {
    events: Receiver<io::Result<Event>>,
    finished: Receiver<()>,
    stop: Arc<AtomicBool>,
}

impl InputReader {
    fn spawn() -> io::Result<Self> {
        let (events_tx, events) = mpsc::channel();
        let (finished_tx, finished) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        thread::Builder::new()
            .name("mdctrl-input".to_owned())
            .spawn(move || {
                while !stop_thread.load(Ordering::Relaxed) {
                    match event::poll(INPUT_POLL_INTERVAL) {
                        Ok(true) => match event::read() {
                            Ok(event) => {
                                if events_tx.send(Ok(event)).is_err() {
                                    break;
                                }
                            }
                            Err(error) => {
                                let _ = events_tx.send(Err(error));
                                break;
                            }
                        },
                        Ok(false) => {}
                        Err(error) => {
                            let _ = events_tx.send(Err(error));
                            break;
                        }
                    }
                }
                let _ = finished_tx.send(());
            })
            .map_err(io::Error::other)?;
        Ok(Self {
            events,
            finished,
            stop,
        })
    }

    fn receive(&self, timeout: Duration) -> io::Result<Option<Event>> {
        match self.events.recv_timeout(timeout) {
            Ok(Ok(event)) => Ok(Some(event)),
            Ok(Err(error)) => Err(error),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "terminal input reader stopped",
            )),
        }
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.finished.recv_timeout(INPUT_STOP_TIMEOUT);
    }
}

/// The real process terminal implemented with crossterm and ratatui.
pub struct CrosstermTerminal {
    terminal: Option<Terminal<CrosstermBackend<Stdout>>>,
    reader: Option<InputReader>,
    entered: bool,
    capabilities: TerminalCapabilities,
}

impl CrosstermTerminal {
    /// Creates a terminal handle. The terminal is not touched until
    /// [`enter`](TerminalIo::enter) is called.
    pub fn new() -> Self {
        let (width, height) = crossterm::terminal::size().unwrap_or((80, 24));
        Self {
            terminal: None,
            reader: None,
            entered: false,
            capabilities: TerminalCapabilities::detect(width, height),
        }
    }
}

impl Default for CrosstermTerminal {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalIo for CrosstermTerminal {
    fn enter(&mut self) -> io::Result<()> {
        if self.entered {
            return Ok(());
        }
        install_panic_hook();
        enable_raw_mode()?;
        if let Err(error) = execute!(
            io::stdout(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            Hide
        ) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        let backend = CrosstermBackend::new(io::stdout());
        match Terminal::new(backend) {
            Ok(terminal) => {
                self.terminal = Some(terminal);
                self.entered = true;
                match InputReader::spawn() {
                    Ok(reader) => self.reader = Some(reader),
                    Err(error) => {
                        self.entered = false;
                        self.terminal = None;
                        let _ = execute!(
                            io::stdout(),
                            DisableBracketedPaste,
                            Show,
                            LeaveAlternateScreen
                        );
                        let _ = disable_raw_mode();
                        return Err(error);
                    }
                }
                if let Ok((width, height)) = self.size() {
                    self.capabilities = TerminalCapabilities::detect(width, height);
                }
                Ok(())
            }
            Err(error) => {
                let _ = execute!(
                    io::stdout(),
                    DisableBracketedPaste,
                    Show,
                    LeaveAlternateScreen
                );
                let _ = disable_raw_mode();
                Err(error)
            }
        }
    }

    fn restore(&mut self) -> io::Result<()> {
        if !self.entered {
            return Ok(());
        }
        self.entered = false;
        self.terminal = None;
        if let Some(reader) = self.reader.take() {
            reader.stop();
        }
        let raw = disable_raw_mode();
        let screen = execute!(
            io::stdout(),
            DisableBracketedPaste,
            Show,
            LeaveAlternateScreen
        );
        screen.and(raw)
    }

    fn size(&self) -> io::Result<(u16, u16)> {
        crossterm::terminal::size()
    }

    fn poll(&mut self, timeout: Duration) -> io::Result<Option<Event>> {
        let Some(reader) = self.reader.as_ref() else {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "terminal is not entered",
            ));
        };
        reader.receive(timeout)
    }

    fn draw(&mut self, frame: &Buffer) -> io::Result<()> {
        let Some(terminal) = self.terminal.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "terminal is not entered",
            ));
        };
        terminal.draw(|target| {
            let buffer = target.buffer_mut();
            if buffer.area == frame.area {
                buffer.clone_from(frame);
            } else {
                let width = buffer.area.width.min(frame.area.width);
                let height = buffer.area.height.min(frame.area.height);
                for y in 0..height {
                    for x in 0..width {
                        if let (Some(source), Some(cell)) =
                            (frame.cell((x, y)), buffer.cell_mut((x, y)))
                        {
                            *cell = source.clone();
                        }
                    }
                }
            }
        })?;
        Ok(())
    }

    fn set_cursor(&mut self, position: Option<(u16, u16)>) -> io::Result<()> {
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };
        match position {
            Some((x, y)) => {
                terminal.set_cursor_position((x, y))?;
                execute!(io::stdout(), Show, MoveTo(x, y))?;
            }
            None => {
                let _ = terminal.hide_cursor();
                execute!(io::stdout(), Hide)?;
            }
        }
        io::stdout().flush()
    }

    fn capabilities(&self) -> TerminalCapabilities {
        self.capabilities.clone()
    }
}

fn install_panic_hook() {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let _ = disable_raw_mode();
            let _ = execute!(
                io::stdout(),
                DisableBracketedPaste,
                Show,
                LeaveAlternateScreen
            );
            previous(info);
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_detection_is_deterministic_and_conservative() {
        let truecolor = TerminalCapabilities::detect_with(
            Some("xterm-256color"),
            Some("truecolor"),
            Some("15;0"),
            120,
            30,
        );
        assert_eq!(truecolor.color_depth, ColorDepth::TrueColor);
        assert_eq!(truecolor.theme_mode, ThemeMode::Dark);
        assert_eq!((truecolor.width, truecolor.height), (120, 30));

        let ansi256 =
            TerminalCapabilities::detect_with(Some("xterm-256color"), None, Some("0;15"), 80, 24);
        assert_eq!(ansi256.color_depth, ColorDepth::Ansi256);
        assert_eq!(ansi256.theme_mode, ThemeMode::Light);

        let mono = TerminalCapabilities::detect_with(Some("dumb"), None, None, 40, 10);
        assert_eq!(mono.color_depth, ColorDepth::Mono);
        assert_eq!(mono.theme_mode, ThemeMode::Unknown);
        assert_eq!(mono.image_protocol, ImageProtocol::None);
    }
}
