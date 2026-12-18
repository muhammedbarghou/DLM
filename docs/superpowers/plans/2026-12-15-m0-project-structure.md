# M0: Project Structure Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Cargo workspace with `dlm-core` and `dlm-cli`, where `cargo run -- --help` lists every v1 command, committed to git with README and LICENSE.

**Architecture:** Two crates in one workspace. `dlm-core` is a library holding all download logic (empty modules for now, one per responsibility from PRD section 4). `dlm-cli` builds the `dlm` binary; in M0 it only parses commands with `clap` and does nothing yet.

**Tech Stack:** Rust stable (edition 2024), `clap` 4 with the `derive` feature. No other crates in M0.

**Spec:** [PRD-dlm-2026-12-14.md](../../../docs/PRD-dlm-2026-12-14.md) (sections 4, 7 F4/F5, 10 M0) and [CLAUDE.md](../../../CLAUDE.md).

## Global Constraints

- Follow CLAUDE.md teaching rules: explain each new Rust concept the first time it appears, explain the plan before code, one small step at a time.
- Task 2 is a **"You write"** part: Muhammed writes the `clap` struct; the agent gives hints and reviews, and does not write the solution unless asked.
- No crates other than `clap` in M0. Other approved crates (PRD section 5) are added in the milestone that first uses them.
- Binary name is `dlm`; package names are `dlm-core` and `dlm-cli` (PRD section 4, M6 install command `cargo install --git <repo-url> dlm-cli`).
- License: MIT. Copyright holder: Muhammed, 2026.
- Done when: `cargo run -- --help` shows all commands, and `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` all pass.

## Review Focus

1. **Bad arguments exit code.** `dlm remove abc` or a missing `<url>`: clap prints a usage error and exits with code `2`, not the PRD's `1`. Decision (agent's call, Muhammed can override): keep clap's `2` for usage errors, the standard Linux convention (PRD section 8). Pinned by the test `rejects_non_numeric_id` in Task 2.
2. **`--segments` out of range.** `--segments 0` or `--segments 50` must be rejected at parse time (allowed 1–16, PRD section 6). Pinned by `rejects_segments_out_of_range` in Task 2.
3. **`get` and `add` options drifting apart.** The PRD says `get` takes "same options as add". If they are declared twice, they can drift. Pinned by `get_accepts_add_options` in Task 2.
4. **`dlm` with no subcommand.** Should print help and exit non-zero, not panic. clap does this when the subcommand is required (the default for a non-`Option` field). Pinned by `cli_definition_is_valid` in Task 2.
5. **Unimplemented commands at runtime.** `dlm list` in M0 must not panic (`todo!()` panics with a backtrace). It prints `not implemented yet` to stderr and exits `1`. Checked manually in Task 2, step 5.

---

### Task 1: Workspace skeleton, README, LICENSE, git

**Files:**
- Create: `Cargo.toml` (workspace)
- Create: `crates/dlm-core/Cargo.toml`, `crates/dlm-core/src/lib.rs`
- Create: `crates/dlm-core/src/{config,state,queue,probe,downloader,progress,error}.rs`
- Create: `crates/dlm-cli/Cargo.toml`, `crates/dlm-cli/src/main.rs`
- Create: `README.md`, `LICENSE`, `.gitignore`

**Interfaces:**
- Produces: a building workspace; `dlm-cli` package with a `dlm` binary; `dlm-core` exposing `pub mod config; pub mod state; pub mod queue; pub mod probe; pub mod downloader; pub mod progress; pub mod error;` (all empty).

**Concepts to explain:** cargo, crates (library vs binary), workspaces, modules (`mod`, files as modules, `pub`), `Cargo.toml`, `Cargo.lock`.

- [ ] **Step 1: Check the toolchain**

Run: `cargo --version && rustc --version`
Expected: both print a version. If not, stop: Rust is not installed (see CLAUDE.md / M0 install step).

- [ ] **Step 2: Create the workspace `Cargo.toml`**

`[workspace]` with `members = ["crates/dlm-core", "crates/dlm-cli"]`, `resolver = "3"`, and `[workspace.package]` holding `version = "0.1.0"`, `edition = "2024"`, `license = "MIT"`. Each crate inherits these with `version.workspace = true` etc.

- [ ] **Step 3: Create the two crates**

Run: `cargo new --lib crates/dlm-core` and `cargo new crates/dlm-cli`
In `crates/dlm-cli/Cargo.toml` add:

```toml
[[bin]]
name = "dlm"
path = "src/main.rs"
```

In both generated `Cargo.toml` files, replace `version` and `edition` with `version.workspace = true`, `edition.workspace = true`, and add `license.workspace = true`. Replace `dlm-core/src/lib.rs`'s generated sample code.

- [ ] **Step 4: Add the empty core modules**

`lib.rs` gets a `//!` crate doc line ("Download engine for dlm. Never prints; reports progress through events.") and the seven `pub mod` lines. Each module file holds only a one-line `//!` doc saying what it will own, taken from PRD section 4 (e.g. `probe.rs`: "Inspect a URL: size, range support, ETag, file name.").

- [ ] **Step 5: README, LICENSE, .gitignore**

- `README.md`: name, one-paragraph description from PRD section 1, "Status: early development (M0)", build command `cargo build`.
- `LICENSE`: standard MIT text, `Copyright (c) 2026 Muhammed`.
- `.gitignore`: `/target`.

- [ ] **Step 6: Verify**

Run: `cargo build && cargo clippy -- -D warnings && cargo fmt --check`
Expected: all succeed, no warnings. `cargo run` prints `Hello, world!` (the generated `main.rs`, replaced in Task 2).

- [ ] **Step 7: Init git and commit**

```bash
git init
git add Cargo.toml Cargo.lock .gitignore README.md LICENSE CLAUDE.md PRD-dlm-2026-12-14.md docs crates
git commit -m "Set up Cargo workspace with dlm-core and dlm-cli"
```

---

### Task 2 (You write): The `clap` command struct

**Files:**
- Modify: `crates/dlm-cli/Cargo.toml` (add `clap = { version = "4", features = ["derive"] }`, via `cargo add clap --features derive -p dlm-cli`)
- Modify: `crates/dlm-cli/src/main.rs`

**Interfaces:**
- Consumes: the `dlm` binary from Task 1.
- Produces (M1+ rely on these names):
  - `struct Cli { command: Command }` deriving `Parser`, with `#[command(name = "dlm", version, about)]` (without `name`, clap shows the package name `dlm-cli`)
  - `enum Command` deriving `Subcommand` with variants:
    `Add(DownloadArgs)`, `List`, `Start`, `Remove { id: u32, delete_file: bool }`, `Clear`, `Get(DownloadArgs)`, `Config { action: ConfigAction }`
  - `enum ConfigAction { Path }`
  - `struct DownloadArgs` deriving `Args`: `url: String`, `output: Option<PathBuf>` (`--output`), `name: Option<String>` (`--name`), `segments: Option<u8>` (`--segments`, range 1–16)

**Concepts to explain:** `struct`, `enum`, `derive`, attributes (`#[...]`), `Option`, `match`, why `Add` and `Get` share one `DownloadArgs` struct.

**Hints the agent may give (not the code):** `#[derive(Parser)]`, `#[derive(Subcommand)]`, `#[derive(Args)]`; a variant can wrap a struct; `#[arg(long)]` makes a `--flag`; `value_parser = clap::value_parser!(u8).range(1..=16)`; `#[command(subcommand)]` for the nested `config path`.

- [ ] **Step 1: Write the tests (agent may write these; they define the target)**

In `main.rs`, `#[cfg(test)] mod tests` using `clap::{CommandFactory, Parser}`:

```rust
#[test]
fn cli_definition_is_valid() {
    Cli::command().debug_assert();
}

#[test]
fn parses_add_with_options() {
    let cli = Cli::try_parse_from(["dlm", "add", "https://x.test/a.iso", "--segments", "8", "--name", "a.iso"]).unwrap();
    let Command::Add(args) = cli.command else { panic!("expected Add") };
    assert_eq!(args.url, "https://x.test/a.iso");
    assert_eq!(args.segments, Some(8));
    assert_eq!(args.name.as_deref(), Some("a.iso"));
}

#[test]
fn get_accepts_add_options() {
    assert!(Cli::try_parse_from(["dlm", "get", "https://x.test/a", "--output", "/tmp", "--segments", "1"]).is_ok());
}

#[test]
fn rejects_segments_out_of_range() {
    assert!(Cli::try_parse_from(["dlm", "add", "https://x.test/a", "--segments", "0"]).is_err());
    assert!(Cli::try_parse_from(["dlm", "add", "https://x.test/a", "--segments", "50"]).is_err());
}

#[test]
fn rejects_non_numeric_id() {
    assert!(Cli::try_parse_from(["dlm", "remove", "abc"]).is_err());
}

#[test]
fn parses_remove_and_config_path() {
    let cli = Cli::try_parse_from(["dlm", "remove", "3", "--delete-file"]).unwrap();
    assert!(matches!(cli.command, Command::Remove { id: 3, delete_file: true }));
    let cli = Cli::try_parse_from(["dlm", "config", "path"]).unwrap();
    assert!(matches!(cli.command, Command::Config { action: ConfigAction::Path }));
}
```

- [ ] **Step 2: Run tests to see them fail**

Run: `cargo test -p dlm-cli`
Expected: compile error, `cannot find type Cli`. The agent explains what this error means.

- [ ] **Step 3: Muhammed writes `Cli`, `Command`, `ConfigAction`, `DownloadArgs`**

Per the Interfaces block. `main()` calls `Cli::parse()` and `match`es every variant; each arm prints `not implemented yet` to stderr (`eprintln!`) and exits with `std::process::exit(1)`. Each variant gets a `///` doc comment; clap shows it in `--help`.

- [ ] **Step 4: Run tests**

Run: `cargo test -p dlm-cli`
Expected: 6 passed.

- [ ] **Step 5: Check by hand**

Run: `cargo run -- --help`, `cargo run -- add --help`, `cargo run -- --version`, `cargo run -- list; echo $?`
Expected: help lists `add list start remove clear get config`; version prints `dlm 0.1.0`; `list` prints `not implemented yet` and `1`.

- [ ] **Step 6: Explain back, then verify and commit**

Muhammed explains the struct in his own words; the agent corrects misunderstandings. Then:

```bash
cargo fmt --check && cargo clippy -- -D warnings && cargo test
git add crates/dlm-cli Cargo.lock CLAUDE.md
git commit -m "Add dlm command-line interface with clap"
```

Update CLAUDE.md's "Current milestone" line to M1 in the same commit.

---

### After the plan (Muhammed, not the agent)

Create the GitHub repository and push (`git remote add origin <url>`, `git push -u origin main`). This needs Muhammed's GitHub account.
