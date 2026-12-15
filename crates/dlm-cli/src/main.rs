use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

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
    Start,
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
    Get(DownloadArgs),
    /// Show configuration information
    Config {
        #[command(subcommand)]
        action: ConfigAction,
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
}

fn main() {
    let cli = Cli::parse();
    let name = match cli.command {
        Command::Add(_) => "add",
        Command::List => "list",
        Command::Start => "start",
        Command::Remove { .. } => "remove",
        Command::Clear => "clear",
        Command::Get(_) => "get",
        Command::Config { .. } => "config",
    };
    eprintln!("dlm {name}: not implemented yet");
    std::process::exit(1);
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
