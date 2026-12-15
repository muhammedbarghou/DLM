//! `dlm get <url>`: download one URL now, without the queue.

use std::process::ExitCode;

use anyhow::{Context, Result};
use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::probe::{build_client, sanitize_file_name, validate_url};
use dlm_core::state::DownloadItem;
use tokio::sync::{mpsc, watch};

use crate::DownloadArgs;
use crate::ui;

pub async fn run(args: DownloadArgs) -> Result<ExitCode> {
    let mut config = Config::default();
    if let Some(segments) = args.segments {
        config.segments = segments;
    }
    validate_url(&args.url)?;
    let name = args
        .name
        .map(|n| sanitize_file_name(&n).with_context(|| format!("invalid file name '{n}'")))
        .transpose()?;
    let output = args.output.unwrap_or_else(|| config.download_dir.clone());
    let mut item = DownloadItem::new(0, args.url, name, output);

    let client = build_client(&config)?;
    let (events, rx) = mpsc::unbounded_channel();
    let bar = ui::show_progress(rx, String::new());
    let cancel = cancel_on_ctrl_c();

    let result = download(
        &client,
        &mut item,
        &config,
        &events,
        cancel,
        &mut |_| Ok(()),
    )
    .await;
    drop(events);
    bar.await?;

    // `get` can't resume, so a partial file is useless: remove it on failure
    // or interrupt. (`dlm add` + `dlm start` keep partial files and resume.)
    let part = item
        .file_name
        .as_ref()
        .map(|n| item.output_dir.join(format!("{n}.part")));
    let remove_part = || {
        if let Some(part) = &part {
            let _ = std::fs::remove_file(part);
        }
    };
    match result {
        Ok(Outcome::Completed(path)) => {
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            println!("Saved {} ({})", path.display(), ui::human_bytes(size));
            Ok(ExitCode::SUCCESS)
        }
        Ok(Outcome::Paused) => {
            remove_part();
            eprintln!("Interrupted. Use `dlm add` and `dlm start` for downloads you can resume.");
            Ok(ExitCode::from(130))
        }
        Err(e) => {
            remove_part();
            Err(e.into())
        }
    }
}

/// A flag that turns true when the user presses Ctrl+C.
pub fn cancel_on_ctrl_c() -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(false);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = tx.send(true);
        }
    });
    rx
}
