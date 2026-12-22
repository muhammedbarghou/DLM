mod browser;
mod commands;
mod tui;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use dlm_core::checksum::parse_sha256;
use dlm_core::limit::parse_rate;

/// A simple download manager for Linux.
#[derive(Parser)]
#[command(name = "dlm", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Add a URL to the download queue
    Add(DownloadArgs),
    /// Show all items in the queue
    List,
    /// Download all queued and paused items
    Start(StartArgs),
    /// Keep downloading in the background, including items added later
    Daemon(StartArgs),
    /// Pause a download, or all of them, until `dlm resume`
    Pause {
        /// ID of the item, as shown by `dlm list`; all items if left out
        id: Option<u32>,
    },
    /// Resume a paused or failed download, or all of them
    Resume {
        /// ID of the item, as shown by `dlm list`; all items if left out
        id: Option<u32>,
    },
    /// Remove an item from the queue
    Remove {
        /// ID of the item, as shown by `dlm list`
        id: u32,
        /// Also delete the downloaded or partial file
        #[arg(long)]
        delete_file: bool,
    },
    /// Remove all completed items from the list (files stay on disk)
    Clear,
    /// Download a URL now, without the queue
    Get(GetArgs),
    /// Open the full-screen queue view
    Tui(StartArgs),
    /// Connect dlm to your browser, so clicked downloads go to dlm
    Browser {
        #[command(subcommand)]
        action: BrowserAction,
    },
    /// Show configuration information
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
}

#[derive(Subcommand)]
enum BrowserAction {
    /// Set up Brave, Chrome and Chromium, and write the extension to load there
    Install,
    /// Undo `dlm browser install`
    Remove,
    /// Show which browsers are set up
    Status {
        /// For programs
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print the config file location
    Path,
}

/// Options shared by `add` and `get`.
#[derive(Args)]
struct DownloadArgs {
    /// The URL to download
    url: String,
    /// Folder to save the file in
    #[arg(long)]
    output: Option<PathBuf>,
    /// File name to save as
    #[arg(long)]
    name: Option<String>,
    /// Number of parallel parts (1-16)
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=16))]
    segments: Option<u8>,
    /// Extra request header, like "Authorization: Bearer abc" (repeatable)
    // Plain strings, checked in the command: clap's own error would print the value.
    #[arg(long = "header", value_name = "NAME: VALUE")]
    headers: Vec<String>,
    /// Cookie to send, like "session=abc" (repeatable)
    #[arg(long = "cookie", value_name = "NAME=VALUE")]
    cookies: Vec<String>,
    /// Expected SHA-256 of the file; checked when the download finishes
    #[arg(long, value_name = "HEX", value_parser = parse_sha256)]
    sha256: Option<String>,
}

/// `dlm get`: the `add` options plus a speed limit.
#[derive(Args)]
struct GetArgs {
    #[command(flatten)]
    download: DownloadArgs,
    /// Speed limit, like 500K or 2M (overrides speed_limit in the config)
    #[arg(long, value_parser = parse_rate)]
    limit: Option<u64>,
}

#[derive(Args)]
struct StartArgs {
    /// Total speed limit, like 500K or 2M (overrides speed_limit in the config)
    #[arg(long, value_parser = parse_rate)]
    limit: Option<u64>,
    /// Items to download at once, 1-8 (overrides parallel_downloads)
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=8))]
    parallel: Option<u8>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let first_arg = std::env::args_os().nth(1);
    let result = if browser::started_by_browser(first_arg.as_deref().and_then(|a| a.to_str())) {
        browser::run().await
    } else {
        run_command(Cli::parse().command).await
    };
    result.unwrap_or_else(|e| {
        eprintln!("error: {e:#}");
        ExitCode::FAILURE
    })
}

async fn run_command(command: Command) -> anyhow::Result<ExitCode> {
    match command {
        Command::Get(args) => commands::get::run(args).await,
        Command::Add(args) => commands::add::run(args),
        Command::List => commands::list::run(),
        Command::Start(args) => commands::start::run(args).await,
        Command::Daemon(args) => commands::daemon::run(args).await,
        Command::Pause { id } => commands::pause::run(id),
        Command::Resume { id } => commands::resume::run(id),
        Command::Remove { id, delete_file } => commands::remove::run(id, delete_file),
        Command::Clear => commands::clear::run(),
        Command::Tui(args) => tui::run(args.limit, args.parallel).await,
        Command::Browser { action } => match action {
            BrowserAction::Install => browser::install::run_install(),
            BrowserAction::Remove => browser::install::run_remove(),
            BrowserAction::Status { json } => browser::install::run_status(json),
        },
        Command::Config {
            action: ConfigAction::Path,
        } => commands::config::path(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;
    use clap::{CommandFactory, Parser};

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_add_with_options() {
        let cli = Cli::try_parse_from([
            "dlm",
            "add",
            "https://x.test/a.iso",
            "--segments",
            "8",
            "--name",
            "a.iso",
        ])
        .unwrap();
        let Command::Add(args) = cli.command else {
            panic!("expected Add")
        };
        assert_eq!(args.url, "https://x.test/a.iso");
        assert_eq!(args.segments, Some(8));
        assert_eq!(args.name.as_deref(), Some("a.iso"));
    }

    #[test]
    fn get_accepts_add_options() {
        assert!(
            Cli::try_parse_from([
                "dlm",
                "get",
                "https://x.test/a",
                "--output",
                "/tmp",
                "--segments",
                "1",
            ])
            .is_ok()
        );
    }

    /// Parses `args` and returns the error, failing the test if parsing succeeds.
    fn parse_error(args: &[&str]) -> clap::Error {
        match Cli::try_parse_from(args) {
            Ok(_) => panic!("expected {args:?} to be rejected"),
            Err(err) => err,
        }
    }

    #[test]
    fn rejects_segments_out_of_range() {
        for bad in ["0", "17", "50"] {
            let err = parse_error(&["dlm", "add", "https://x.test/a", "--segments", bad]);
            // ValueValidation (not UnknownArgument) proves the range check fired.
            assert_eq!(err.kind(), ErrorKind::ValueValidation, "--segments {bad}");
            assert_eq!(err.exit_code(), 2);
        }
    }

    #[test]
    fn parses_limit_and_parallel() {
        let cli =
            Cli::try_parse_from(["dlm", "start", "--limit", "500K", "--parallel", "3"]).unwrap();
        let Command::Start(args) = cli.command else {
            panic!("expected Start")
        };
        assert_eq!(args.limit, Some(500 * 1024));
        assert_eq!(args.parallel, Some(3));
    }

    #[test]
    fn rejects_bad_limit() {
        let err = parse_error(&["dlm", "get", "https://x.test/a", "--limit", "0"]);
        assert_eq!(err.kind(), ErrorKind::ValueValidation);
    }

    #[test]
    fn rejects_parallel_out_of_range() {
        for bad in ["0", "9"] {
            let err = parse_error(&["dlm", "start", "--parallel", bad]);
            assert_eq!(err.kind(), ErrorKind::ValueValidation, "--parallel {bad}");
        }
    }

    #[test]
    fn parses_repeated_headers_and_cookies() {
        let cli = Cli::try_parse_from([
            "dlm",
            "add",
            "https://x.test/a",
            "--header",
            "X-A: 1",
            "--header",
            "X-B: 2",
            "--cookie",
            "a=1",
            "--cookie",
            "b=2",
        ])
        .unwrap();
        let Command::Add(args) = cli.command else {
            panic!("expected Add")
        };
        assert_eq!(args.headers, vec!["X-A: 1", "X-B: 2"]);
        assert_eq!(args.cookies, vec!["a=1", "b=2"]);
    }

    #[test]
    fn parses_tui_with_options() {
        let cli = Cli::try_parse_from(["dlm", "tui", "--limit", "1M", "--parallel", "2"]).unwrap();
        let Command::Tui(args) = cli.command else {
            panic!("expected Tui")
        };
        assert_eq!(args.limit, Some(1024 * 1024));
        assert_eq!(args.parallel, Some(2));
    }

    #[test]
    fn parses_pause_and_resume() {
        let parse = |args: &[&str]| Cli::try_parse_from(args).unwrap().command;
        assert!(matches!(
            parse(&["dlm", "pause", "3"]),
            Command::Pause { id: Some(3) }
        ));
        assert!(matches!(
            parse(&["dlm", "pause"]),
            Command::Pause { id: None }
        ));
        assert!(matches!(
            parse(&["dlm", "resume", "3"]),
            Command::Resume { id: Some(3) }
        ));
        assert!(matches!(
            parse(&["dlm", "resume"]),
            Command::Resume { id: None }
        ));
    }

    #[test]
    fn parses_browser_install_and_remove() {
        let parse = |args: &[&str]| Cli::try_parse_from(args).unwrap().command;
        assert!(matches!(
            parse(&["dlm", "browser", "install"]),
            Command::Browser {
                action: BrowserAction::Install
            }
        ));
        assert!(matches!(
            parse(&["dlm", "browser", "remove"]),
            Command::Browser {
                action: BrowserAction::Remove
            }
        ));
        assert!(matches!(
            parse(&["dlm", "browser", "status", "--json"]),
            Command::Browser {
                action: BrowserAction::Status { json: true }
            }
        ));
    }

    #[test]
    fn rejects_non_numeric_id() {
        let err = parse_error(&["dlm", "remove", "abc"]);
        assert_eq!(err.kind(), ErrorKind::ValueValidation);
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn no_subcommand_shows_help() {
        let err = parse_error(&["dlm"]);
        assert_eq!(
            err.kind(),
            ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
        );
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn parses_remove_and_config_path() {
        let cli = Cli::try_parse_from(["dlm", "remove", "3", "--delete-file"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Remove {
                id: 3,
                delete_file: true
            }
        ));
        let cli = Cli::try_parse_from(["dlm", "config", "path"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Config {
                action: ConfigAction::Path
            }
        ));
    }
}
