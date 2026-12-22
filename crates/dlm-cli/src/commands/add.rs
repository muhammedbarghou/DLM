//! `dlm add <url>`: put a URL in the queue.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use dlm_core::config::Config;
use dlm_core::state::{AppState, ItemOptions};

use crate::DownloadArgs;

pub fn run(args: DownloadArgs) -> Result<ExitCode> {
    let config = Config::load()?;
    let name = super::checked_name(args.name)?;
    let (headers, cookies) = super::checked_request(&args.headers, &args.cookies)?;
    let output = resolve_output(args.output, &config.download_dir);
    let options = ItemOptions {
        file_name: name,
        segment_count: args.segments,
        headers,
        cookies,
        sha256: args.sha256,
        expected: None,
    };
    let (id, shown) = AppState::modify(&super::state_file()?, |state| {
        let id = state.add_item(&args.url, output, options)?;
        let shown = state
            .items
            .last()
            .map(|i| i.display_name())
            .unwrap_or_default();
        Ok((id, shown))
    })?;
    println!("Added #{id}  {shown}");
    Ok(ExitCode::SUCCESS)
}

/// `--output`, or else the configured download folder, made absolute so
/// `dlm start` finds it from any folder.
pub fn resolve_output(output: Option<PathBuf>, default: &Path) -> PathBuf {
    let dir = output.unwrap_or_else(|| default.to_path_buf());
    std::path::absolute(&dir).unwrap_or(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_rejects_bad_checksum_before_saving() {
        use clap::Parser;
        // Rejected while parsing the command line, before `run` touches the state.
        let err =
            match crate::Cli::try_parse_from(["dlm", "add", "https://x.test/a", "--sha256", "xyz"])
            {
                Ok(_) => panic!("expected --sha256 xyz to be rejected"),
                Err(err) => err,
            };
        assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation);
    }

    #[test]
    fn add_stores_absolute_output() {
        let dir = resolve_output(Some(PathBuf::from("out")), Path::new("/default"));
        assert!(dir.is_absolute(), "{dir:?}");
        assert!(dir.ends_with("out"));
        assert_eq!(
            resolve_output(None, Path::new("/default")),
            PathBuf::from("/default")
        );
        // A relative download_dir from the config is made absolute too.
        assert!(resolve_output(None, Path::new("rel")).is_absolute());
    }
}
