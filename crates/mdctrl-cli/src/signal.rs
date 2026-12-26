//! Signal handling for graceful shutdown.
//!
//! The first `SIGINT` or `SIGTERM` sets the shared interrupt flag. The second
//! one exits immediately with status 130, as required when graceful shutdown
//! itself is stuck (for example while restoring a terminal).

use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::flag;

/// Registers `SIGINT`, `SIGTERM`, and `SIGHUP` handlers and returns the
/// interrupt flag.
///
/// Call this before starting the server or entering the TUI. The conditional
/// shutdown must be registered before the flag setter so the first signal
/// only sets the flag and the second one exits immediately. `SIGHUP` follows
/// the same cleanup path as an external interrupt so `open` restores the
/// terminal and releases its lock when the terminal hangs up.
pub fn install_signals() -> io::Result<Arc<AtomicBool>> {
    let interrupted = Arc::new(AtomicBool::new(false));
    for signal in [SIGHUP, SIGINT, SIGTERM] {
        flag::register_conditional_shutdown(signal, 130, Arc::clone(&interrupted))?;
        flag::register(signal, Arc::clone(&interrupted))?;
    }
    Ok(interrupted)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn the_first_sigint_sets_the_interrupt_flag() {
        let interrupted = install_signals().expect("signal handlers can be installed");
        assert!(!interrupted.load(Ordering::SeqCst));
        signal_hook::low_level::raise(SIGINT).expect("raise SIGINT");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !interrupted.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(interrupted.load(Ordering::SeqCst));
    }
}
