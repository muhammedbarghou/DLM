# M2: Config and State Files Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Load `~/.config/dlm/config.toml` with defaults and validation, and read/write `~/.local/share/dlm/state.json` atomically (PRD F5, M2).

**Architecture:** `Config` and the state types gain serde derives. Loading and saving take explicit paths so tests use temp dirs; `config_path()` / `state_path()` find the real XDG locations via `directories`. The CLI gets `dlm config path`, and `get` uses the loaded config.

**Tech Stack:** serde (derive), serde_json, toml, directories.

**Spec:** [PRD](../../../docs/PRD-dlm-2026-12-14.md) sections 6 (AppState, Config), 7 F2 (atomic write), 7 F5.

## Global Constraints

- Missing config file is never an error. Missing fields take defaults.
- Invalid config prints which field is wrong and exits 1. Unknown keys are errors (catches typos like `segment = 8`).
- `segments` allowed 1–16; `timeout_secs` and `min_segment_size` at least 1.
- State write: `state.json.tmp` then rename over `state.json`. State has `version: 1`; a newer version is refused, not overwritten.
- `download_dir = "~/..."` expands `~` to the home folder.

## Review Focus

1. **Typo in a key** (`segment = 8`): must fail naming the key, not silently use the default. Test `config_rejects_unknown_field`.
2. **Bad TOML syntax**: clear error with the file path. Test `config_reports_syntax_error_with_path`.
3. **Crash during save**: old `state.json` is intact; no `.tmp` left after a normal save. Test `state_save_is_atomic`.
4. **State from a newer dlm** (`version: 2`): refused, file untouched. Test `state_rejects_newer_version`.
5. **Corrupt state.json**: clear error naming the file, not a panic. Test `state_reports_corrupt_file`.

---

### Task 1: Config loading and validation

**Interfaces:** `config.rs`: `Config` derives `Serialize, Deserialize` with `#[serde(default, deny_unknown_fields)]`; `pub fn load_from(path: &Path) -> Result<Config>`; `pub fn validate(&self) -> Result<()>`; `pub fn config_path() -> Option<PathBuf>` (`<XDG config>/dlm/config.toml`); `pub fn load() -> Result<Config>` (uses `config_path`). New `Error::Config(String)`.

- [ ] Tests (unit): `config_missing_file_gives_defaults`, `config_partial_file_fills_defaults` (`segments = 8` → 8, rest default), `config_rejects_segments_out_of_range` (`segments = 50` → error text contains `segments`), `config_rejects_unknown_field`, `config_reports_syntax_error_with_path`, `config_expands_tilde`. RED → implement → GREEN. Commit.

### Task 2: State file

**Interfaces:** `state.rs`: `DownloadStatus`, `Segment`, `DownloadItem` derive `Serialize, Deserialize`; `pub struct AppState { version: u32, next_id: u32, items: Vec<DownloadItem> }` with `Default` (version 1, next_id 1); `AppState::load(path: &Path) -> Result<AppState>`; `AppState::save(&self, path: &Path) -> Result<()>`; `pub fn state_path() -> Option<PathBuf>` (`<XDG data>/dlm/state.json`). New `Error::State(String)`.

- [ ] Tests (unit): `state_missing_file_is_empty`, `state_round_trip`, `state_save_is_atomic`, `state_rejects_newer_version`, `state_reports_corrupt_file`. RED → implement → GREEN. Commit.

### Task 3: CLI uses config; `dlm config path`

- `get` calls `Config::load()`; flags still override.
- `dlm config path` prints `config_path()`.
- [ ] Manual: `XDG_CONFIG_HOME=<tmp> dlm config path` prints `<tmp>/dlm/config.toml`; a config with `segments = 50` makes `dlm get` exit 1 naming `segments`. Commit.
