//! `dlm list`: show every download in the queue.

use std::process::ExitCode;

use anyhow::Result;
use dlm_core::state::{DownloadItem, DownloadStatus};

use crate::ui::human_bytes;

pub fn run() -> Result<ExitCode> {
    let (_, state) = super::load_state()?;
    print!("{}", format_list(&state.items));
    Ok(ExitCode::SUCCESS)
}

/// A table with columns ID, NAME, STATUS, PROGRESS, SIZE.
pub fn format_list(items: &[DownloadItem]) -> String {
    if items.is_empty() {
        return "No downloads yet. Add one with `dlm add <url>`.\n".to_string();
    }
    let header = ["ID", "NAME", "STATUS", "PROGRESS", "SIZE"].map(String::from);
    let rows: Vec<[String; 5]> = std::iter::once(header)
        .chain(items.iter().map(|item| {
            [
                item.id.to_string(),
                item.display_name(),
                format!("{:?}", item.status),
                progress(item),
                item.total_size.map_or("?".to_string(), human_bytes),
            ]
        }))
        .collect();
    let widths: Vec<usize> = (0..5)
        .map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0))
        .collect();
    let mut out = String::new();
    for row in &rows {
        let line: Vec<String> = row
            .iter()
            .zip(&widths)
            .map(|(cell, width)| format!("{cell:<width$}"))
            .collect();
        out.push_str(line.join("  ").trim_end());
        out.push('\n');
    }
    out
}

fn progress(item: &DownloadItem) -> String {
    match (item.status, item.total_size) {
        (DownloadStatus::Completed, _) => "100%".to_string(),
        (_, Some(total)) if total > 0 => format!("{}%", item.downloaded() * 100 / total),
        _ => "-".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dlm_core::state::{DownloadStatus, Segment};

    fn item(
        id: u32,
        name: &str,
        total: Option<u64>,
        downloaded: u64,
        status: DownloadStatus,
    ) -> DownloadItem {
        let mut item = DownloadItem::new(
            id,
            format!("https://x.test/{name}"),
            Some(name.into()),
            "/tmp".into(),
        );
        item.total_size = total;
        item.status = status;
        if let Some(total) = total {
            item.segments.push(Segment {
                index: 0,
                start: 0,
                end: total - 1,
                downloaded,
            });
        }
        item
    }

    #[test]
    fn list_formats_rows() {
        let items = [
            item(
                1,
                "ubuntu.iso",
                Some(6_120_328_396),
                3_060_164_198,
                DownloadStatus::Paused,
            ),
            item(12, "a.zip", Some(2048), 2048, DownloadStatus::Completed),
        ];
        let text = format_list(&items);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[0].split_whitespace().collect::<Vec<_>>(),
            ["ID", "NAME", "STATUS", "PROGRESS", "SIZE"]
        );
        assert_eq!(
            lines[1].split_whitespace().collect::<Vec<_>>(),
            ["1", "ubuntu.iso", "Paused", "50%", "5.7", "GiB"]
        );
        assert_eq!(
            lines[2].split_whitespace().collect::<Vec<_>>(),
            ["12", "a.zip", "Completed", "100%", "2.0", "KiB"]
        );
        // Columns line up under their headers.
        for column in ["NAME", "STATUS", "PROGRESS", "SIZE"] {
            let at = lines[0].find(column).unwrap();
            for line in &lines[1..] {
                assert_ne!(line.as_bytes()[at], b' ', "{column} misaligned in {line:?}");
                assert_eq!(
                    line.as_bytes()[at - 1],
                    b' ',
                    "{column} misaligned in {line:?}"
                );
            }
        }
    }

    #[test]
    fn list_formats_unknown_size() {
        let text = format_list(&[item(3, "stream", None, 0, DownloadStatus::Queued)]);
        let row: Vec<&str> = text.lines().nth(1).unwrap().split_whitespace().collect();
        assert_eq!(row, ["3", "stream", "Queued", "-", "?"]);
    }

    #[test]
    fn list_empty_says_how_to_add() {
        assert!(format_list(&[]).contains("dlm add"));
    }
}
