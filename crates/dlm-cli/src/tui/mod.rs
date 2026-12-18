//! `dlm tui`: a full-screen view of the queue.

pub mod app;
pub mod speed;
pub mod view;

use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use tokio::sync::mpsc;

use app::App;

/// How often the screen is redrawn when nothing else happens.
const TICK: Duration = Duration::from_millis(250);

/// Opens the TUI and runs it until the user quits. The terminal is put back
/// to normal on every way out: `ratatui::init` also installs a panic hook
/// that restores it before a panic message is printed.
pub async fn run(limit: Option<u64>, parallel: Option<u8>) -> Result<ExitCode> {
    // shortcut: --limit and --parallel are accepted but unused until start/pause lands (TUI plan Task 4).
    let _ = (limit, parallel);
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal).await;
    ratatui::restore();
    result.map(|()| ExitCode::SUCCESS)
}

async fn event_loop(terminal: &mut DefaultTerminal) -> Result<()> {
    let app = App::default();
    let mut keys = read_keys();
    let mut tick = tokio::time::interval(TICK);
    loop {
        terminal.draw(|frame| view::draw(frame, &app))?;
        tokio::select! {
            key = keys.recv() => match key {
                Some(key) if is_quit(&key) => return Ok(()),
                Some(_) => {}
                None => return Ok(()), // the terminal stopped sending input
            },
            _ = tick.tick() => {}
        }
    }
}

/// `q`, or Ctrl+C: in raw mode Ctrl+C arrives as a key, not a signal.
fn is_quit(key: &KeyEvent) -> bool {
    key.code == KeyCode::Char('q')
        || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
}

/// Reads key presses on a plain thread, because `event::read` blocks, and
/// hands them to the async loop through a channel.
fn read_keys() -> mpsc::Receiver<KeyEvent> {
    let (tx, rx) = mpsc::channel(32);
    std::thread::spawn(move || {
        while let Ok(event) = event::read() {
            // Some terminals also report key releases; act on presses only.
            if let Event::Key(key) = event
                && key.kind == KeyEventKind::Press
                && tx.blocking_send(key).is_err()
            {
                break; // the TUI has closed
            }
        }
    });
    rx
}
