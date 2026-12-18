//! `dlm get <url>`: download one URL now, without the queue.

use std::process::ExitCode;

use anyhow::Result;
use dlm_core::config::Config;
use dlm_core::downloader::{Outcome, download};
use dlm_core::limit::RateLimiter;
use dlm_core::probe::{build_client, validate_url};
use dlm_core::state::DownloadItem;
use tokio::sync::mpsc;

use crate::GetArgs;
use crate::ui;

pub async fn run(args: GetArgs) -> Result<ExitCode> {
    let mut config = Config::load()?;
    let limiter = RateLimiter::new(args.limit.or(config.speed_limit_bytes()));
    let args = args.download;
    if let Some(segments) = args.segments {
        config.segments = segments;
    }
    validate_url(&args.url)?;
    let name = super::checked_name(args.name)?;
    let (headers, cookies) = super::checked_request(&args.headers, &args.cookies)?;
    let output = args.output.unwrap_or_else(|| config.download_dir.clone());
    let mut item = DownloadItem::new(0, args.url, name, output);
    item.headers = headers;
    item.cookies = cookies;
    item.sha256 = args.sha256;

    let client = build_client(&config)?;
    let (events, rx) = mpsc::unbounded_channel();
    let bar = ui::show_progress(rx, String::new());
    let cancel = super::cancel_on_ctrl_c();

    let result = download(
        &client,
        &mut item,
        &config,
        &limiter,
        &events,
        cancel,
        &mut |_| Ok(()),
    )
    .await;
    drop(events);
    bar.await?;

    // `get` can't resume, so a partial file is useless: remove it on failure
    // or interrupt. (`dlm add` + `dlm start` keep partial files and resume.)
    let part = item.part_path();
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
