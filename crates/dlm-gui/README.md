# dlm-gui

The desktop window of [dlm](../../README.md).

- `src/`: the part behind the window. Rules are plain functions with tests; `commands.rs` only passes them on.
- `ui/`: the page, in plain HTML, CSS and JavaScript. No build step. Only `backend.js` talks to Rust.
- `tests/page/`: runs the page in a real browser, with `fake-backend.js` in place of Rust.

The window never downloads anything itself: `dlm daemon` does.
