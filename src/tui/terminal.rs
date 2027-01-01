//! Terminal lifecycle. The guard restores modes on normal exit, IO errors,
//! unsuccessful initialization and unwinding.
use crossterm::{
    cursor::Show,
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::io::{self, Stdout};

struct TerminalMode;

impl TerminalMode {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mode = Self;
        execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
        Ok(mode)
    }
}
impl Drop for TerminalMode {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            LeaveAlternateScreen,
            Show
        );
    }
}

pub(super) struct Session {
    pub screen: Terminal<CrosstermBackend<Stdout>>,
    // Dropped after the screen, including if a draw or read returns an error.
    _mode: TerminalMode,
}
impl Session {
    pub(super) fn enter() -> io::Result<Self> {
        let mode = TerminalMode::enter()?;
        let screen = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        Ok(Self {
            screen,
            _mode: mode,
        })
    }
}
