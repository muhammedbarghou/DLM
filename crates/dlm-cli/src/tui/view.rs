//! Draws the `App` onto the terminal.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Paragraph;

use super::app::App;

const KEYS: &str = "s start/pause  a add  d remove  c clear  ↑↓ select  q quit";

/// Title bar, queue, status line and key list, top to bottom.
pub fn draw(frame: &mut Frame, app: &App) {
    let _ = app; // the queue table comes with the app model
    let [title, body, _status, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    frame.render_widget(
        Paragraph::new("dlm  idle").style(Style::new().add_modifier(Modifier::BOLD)),
        title,
    );
    frame.render_widget(
        Paragraph::new("Queue is empty. Press a to add a URL."),
        body,
    );
    frame.render_widget(
        Paragraph::new(KEYS).style(Style::new().add_modifier(Modifier::DIM)),
        footer,
    );
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::tui::app::App;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// Draws `app` on a `width` × `height` test screen and returns its text,
    /// one line per row.
    pub(crate) fn render(app: &App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn empty_queue_shows_hint() {
        let lines = render(&App::default(), 80, 10);
        let text = lines.join("\n");
        assert!(text.contains("dlm"), "{text}");
        assert!(text.contains("Queue is empty"), "{text}");
        let footer = lines.last().unwrap();
        assert!(
            footer.contains("a add") && footer.contains("q quit"),
            "{footer}"
        );
    }
}
