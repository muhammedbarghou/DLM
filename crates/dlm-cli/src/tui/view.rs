//! Draws the `App` onto the terminal.

use std::time::Duration;

use dlm_core::state::DownloadStatus;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Cell, Paragraph, Row as TableRow, Table, TableState};

use super::app::{App, Mode, Row};
use crate::ui::human_bytes;

const KEYS: &str = "s start/pause  p pause one  a add  d remove  c clear  ↑↓ select  q quit";

/// Characters in the progress bar, not counting the percentage after it.
const BAR: usize = 10;

/// Title bar, queue, status line and key list, top to bottom.
pub fn draw(frame: &mut Frame, app: &App) {
    let [title, body, status, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    frame.render_widget(
        Paragraph::new(title_text(app)).style(Style::new().add_modifier(Modifier::BOLD)),
        title,
    );
    if app.rows.is_empty() {
        frame.render_widget(
            Paragraph::new("Queue is empty. Press a to add a URL."),
            body,
        );
    } else {
        draw_table(frame, app, body);
    }
    frame.render_widget(Paragraph::new(status_text(app)), status);
    frame.render_widget(
        Paragraph::new(KEYS).style(Style::new().add_modifier(Modifier::DIM)),
        footer,
    );
}

fn title_text(app: &App) -> String {
    let state = match (app.daemon, app.running) {
        (true, _) => return "dlm  daemon".into(), // with its own limit
        (false, true) => "running",
        (false, false) => "idle",
    };
    match app.limit {
        Some(limit) => format!("dlm  {state}  limit {}/s", human_bytes(limit)),
        None => format!("dlm  {state}"),
    }
}

/// What to type, a message, or the selected item's error, in that order.
fn status_text(app: &App) -> String {
    if let Mode::AddUrl(url) = &app.mode {
        return format!("URL: {url}▏  (Enter add, Esc cancel)");
    }
    if let Some(text) = &app.status_line {
        return text.clone();
    }
    app.rows
        .get(app.selected)
        .and_then(|row| row.error.as_ref().map(|e| format!("#{}: {e}", row.id)))
        .unwrap_or_default()
}

/// A table column: its header, width, and how to fill a cell.
struct Column {
    header: &'static str,
    width: u16,
    cell: fn(&App, &Row) -> Cell<'static>,
}

fn draw_table(frame: &mut Frame, app: &App, area: Rect) {
    // Speed and ETA go first on narrow screens, then Size.
    let mut columns = vec![
        Column {
            header: "ID",
            width: 4,
            cell: |_, r| Cell::from(r.id.to_string()),
        },
        Column {
            header: "Status",
            width: 11,
            cell: status_cell,
        },
        Column {
            header: "Progress",
            width: BAR as u16 + 5,
            cell: |_, r| Cell::from(progress(r)),
        },
    ];
    if area.width >= 60 {
        columns.push(Column {
            header: "Size",
            width: 10,
            cell: |_, r| Cell::from(size(r)),
        });
    }
    if area.width >= 80 {
        columns.push(Column {
            header: "Speed",
            width: 12,
            cell: speed,
        });
        columns.push(Column {
            header: "ETA",
            width: 8,
            cell: eta,
        });
    }
    // The name takes what is left between the fixed columns.
    let fixed: u16 = columns.iter().map(|c| c.width + 1).sum();
    let name_width = area.width.saturating_sub(fixed);

    let header = TableRow::new(
        std::iter::once(columns[0].header)
            .chain(std::iter::once("Name"))
            .chain(columns[1..].iter().map(|c| c.header)),
    )
    .style(Style::new().add_modifier(Modifier::BOLD));
    let rows = app.rows.iter().map(|row| {
        let name = Cell::from(fit(&row.name, usize::from(name_width)));
        let mut cells = vec![(columns[0].cell)(app, row), name];
        cells.extend(columns[1..].iter().map(|c| (c.cell)(app, row)));
        TableRow::new(cells)
    });
    let widths = std::iter::once(Constraint::Length(columns[0].width))
        .chain(std::iter::once(Constraint::Length(name_width)))
        .chain(columns[1..].iter().map(|c| Constraint::Length(c.width)));
    let table = Table::new(rows, widths)
        .header(header)
        .column_spacing(1)
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state = TableState::default().with_selected(Some(app.selected));
    frame.render_stateful_widget(table, area, &mut state);
}

/// `name`, cut to `width` characters with `…` when it is longer.
fn fit(name: &str, width: usize) -> String {
    if name.chars().count() <= width {
        return name.to_string();
    }
    let kept: String = name.chars().take(width.saturating_sub(1)).collect();
    format!("{kept}…")
}

fn status_cell(_: &App, row: &Row) -> Cell<'static> {
    let text = if row.verifying {
        "Verifying".to_string()
    } else {
        format!("{:?}", row.status)
    };
    Cell::from(Line::styled(
        text,
        Style::new().fg(status_color(row.status)),
    ))
}

/// One colour per status, so the state of the queue shows at a glance.
fn status_color(status: DownloadStatus) -> Color {
    match status {
        DownloadStatus::Queued => Color::Gray,
        DownloadStatus::Downloading => Color::Cyan,
        DownloadStatus::Paused => Color::Yellow,
        DownloadStatus::Completed => Color::Green,
        DownloadStatus::Failed => Color::Red,
    }
}

/// `████░░░░░░  40%`, or nothing when the size is unknown.
fn progress(row: &Row) -> String {
    let Some(total) = row.total.filter(|&t| t > 0) else {
        return String::new();
    };
    let percent = (row.downloaded.min(total) * 100 / total) as usize;
    let filled = percent * BAR / 100;
    format!(
        "{}{} {percent:>3}%",
        "█".repeat(filled),
        "░".repeat(BAR - filled)
    )
}

/// The file size, or the bytes so far when the size is unknown.
fn size(row: &Row) -> String {
    human_bytes(row.total.unwrap_or(row.downloaded))
}

fn speed(app: &App, row: &Row) -> Cell<'static> {
    let text = app
        .speeds
        .get(&row.id)
        .and_then(|m| m.bytes_per_sec())
        .map(|s| format!("{}/s", human_bytes(s)))
        .unwrap_or_default();
    Cell::from(text)
}

fn eta(app: &App, row: &Row) -> Cell<'static> {
    let remaining = row.total.map(|t| t.saturating_sub(row.downloaded));
    let text = remaining
        .and_then(|r| app.speeds.get(&row.id)?.eta(r))
        .map(short_duration)
        .unwrap_or_default();
    Cell::from(text)
}

/// `45s`, `2m05s`, `1h03m`.
fn short_duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::tui::app::{App, Mode, Row};
    use dlm_core::state::DownloadStatus;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn row(
        id: u32,
        name: &str,
        status: DownloadStatus,
        downloaded: u64,
        total: Option<u64>,
    ) -> Row {
        Row {
            id,
            name: name.into(),
            status,
            downloaded,
            total,
            verifying: false,
            held: false,
            error: None,
        }
    }

    fn app_with(rows: Vec<Row>) -> App {
        App {
            rows,
            ..App::default()
        }
    }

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

    /// The style of the cell at column `x` of screen line `y`.
    fn style_at(app: &App, width: u16, height: u16, x: u16, y: u16) -> Style {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        terminal.backend().buffer()[(x, y)].style()
    }

    /// The screen line that shows item `id`.
    fn line_of(lines: &[String], id: u32) -> usize {
        let start = format!("{id} ");
        lines
            .iter()
            .position(|l| l.trim_start().starts_with(&start))
            .unwrap()
    }

    #[test]
    fn rows_show_name_status_and_percent() {
        let total = 6_120_328_400; // 5.7 GiB, divisible by 100 so 52% is exact
        let app = app_with(vec![row(
            1,
            "ubuntu.iso",
            DownloadStatus::Downloading,
            total * 52 / 100,
            Some(total),
        )]);
        let text = render(&app, 100, 10).join("\n");
        assert!(text.contains("ubuntu.iso"), "{text}");
        assert!(text.contains("Downloading"), "{text}");
        assert!(text.contains("52%"), "{text}");
        assert!(text.contains("5.7 GiB"), "{text}");
    }

    #[test]
    fn unknown_size_shows_bytes_without_percent() {
        let app = app_with(vec![row(
            1,
            "live.bin",
            DownloadStatus::Downloading,
            2048,
            None,
        )]);
        let lines = render(&app, 100, 10);
        let line = &lines[line_of(&lines, 1)];
        assert!(line.contains("2.0 KiB"), "{line}");
        assert!(!line.contains('%'), "{line}");
    }

    #[test]
    fn selected_row_is_highlighted() {
        let mut app = app_with(vec![
            row(1, "a.iso", DownloadStatus::Queued, 0, None),
            row(2, "b.iso", DownloadStatus::Queued, 0, None),
        ]);
        app.selected = 1;
        let lines = render(&app, 100, 10);
        let (selected, other) = (line_of(&lines, 2) as u16, line_of(&lines, 1) as u16);
        let reversed = |y| {
            style_at(&app, 100, 10, 2, y)
                .add_modifier
                .contains(Modifier::REVERSED)
        };
        assert!(reversed(selected));
        assert!(!reversed(other));
    }

    #[test]
    fn failed_item_error_in_status_line_when_selected() {
        let mut failed = row(1, "a.iso", DownloadStatus::Failed, 0, None);
        failed.error = Some("server answered HTTP 404".into());
        let lines = render(&app_with(vec![failed]), 100, 10);
        let status = &lines[lines.len() - 2];
        assert!(status.contains("server answered HTTP 404"), "{status}");
    }

    #[test]
    fn add_mode_shows_input() {
        let app = App {
            mode: Mode::AddUrl("https://x.test/a".into()),
            ..App::default()
        };
        let lines = render(&app, 80, 10);
        let status = &lines[lines.len() - 2];
        assert!(status.contains("URL: https://x.test/a▏"), "{status}");
    }

    #[test]
    fn narrow_terminal_still_draws() {
        let app = app_with(vec![row(
            1,
            "a-very-long-file-name-that-will-never-fit.iso",
            DownloadStatus::Downloading,
            10,
            Some(100),
        )]);
        let lines = render(&app, 50, 10);
        let text = lines.join("\n");
        assert!(!text.contains("ETA"), "{text}");
        assert!(!text.contains("Speed"), "{text}");
        assert!(lines[line_of(&lines, 1)].contains('…'), "{text}");
        // Even absurdly small screens must not panic.
        render(&app, 10, 3);
    }

    #[test]
    fn title_shows_running_and_limit() {
        let app = App {
            running: true,
            limit: Some(1024 * 1024),
            ..App::default()
        };
        let title = &render(&app, 80, 10)[0];
        assert!(
            title.contains("running") && title.contains("1.0 MiB/s"),
            "{title}"
        );
    }

    #[test]
    fn short_duration_formats() {
        assert_eq!(short_duration(Duration::from_secs(45)), "45s");
        assert_eq!(short_duration(Duration::from_secs(125)), "2m05s");
        assert_eq!(short_duration(Duration::from_secs(3780)), "1h03m");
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

    #[test]
    fn title_shows_daemon() {
        let mut app = App {
            daemon: true,
            ..App::default()
        };
        let lines = render(&app, 80, 5);
        assert!(lines[0].starts_with("dlm  daemon"), "{}", lines[0]);
        assert!(lines[4].contains("p pause one"), "{}", lines[4]);
        assert!(lines[4].contains("q quit"), "cut off: {}", lines[4]);
        // The daemon's limit is its own; this one wouldn't apply.
        app.limit = Some(1024);
        assert!(!render(&app, 80, 5)[0].contains("limit"));
    }
}
