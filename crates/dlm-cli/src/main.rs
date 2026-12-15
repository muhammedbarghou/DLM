// TODO(Muhammed, M0 Task 2): write `Cli`, `Command`, `ConfigAction` and
// `DownloadArgs` here, then make `main` parse and `match` the command.
// The tests below describe exactly what they must accept and reject.

fn main() {
    println!("Hello, world!");
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn rejects_segments_out_of_range() {
        assert!(
            Cli::try_parse_from(["dlm", "add", "https://x.test/a", "--segments", "0"]).is_err()
        );
        assert!(
            Cli::try_parse_from(["dlm", "add", "https://x.test/a", "--segments", "50"]).is_err()
        );
    }

    #[test]
    fn rejects_non_numeric_id() {
        assert!(Cli::try_parse_from(["dlm", "remove", "abc"]).is_err());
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
