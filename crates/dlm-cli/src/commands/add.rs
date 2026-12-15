//! `dlm add <url>`: put a URL in the queue.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use dlm_core::config::Config;

use crate::DownloadArgs;

pub fn run(args: DownloadArgs) -> Result<ExitCode> {
    let config = Config::load()?;
    let name = super::checked_name(args.name)?;
    let output = resolve_output(args.output, &config.download_dir);
    let (path, mut state) = super::load_state()?;
    let id = state.add(&args.url, name, output, args.segments)?;
    state.save(&path)?;
    let index = state.index_of(id).context("the new download vanished")?;
    println!("Added #{id}  {}", state.items[index].display_name());
    Ok(ExitCode::SUCCESS)
}

/// `--output` made absolute, so `dlm start` finds it from any folder;
/// otherwise the configured download folder.
pub fn resolve_output(output: Option<PathBuf>, default: &Path) -> PathBuf {
    match output {
        Some(dir) => std::path::absolute(&dir).unwrap_or(dir),
        None => default.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_stores_absolute_output() {
        let dir = resolve_output(Some(PathBuf::from("out")), Path::new("/default"));
        assert!(dir.is_absolute(), "{dir:?}");
        assert!(dir.ends_with("out"));
        assert_eq!(
            resolve_output(None, Path::new("/default")),
            PathBuf::from("/default")
        );
    }
}
