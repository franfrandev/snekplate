# Working on Snekplate

Snekplate is a Rust stdio language server. Keep analysis usable on incomplete Vyper without a Python runtime or compiler. Reserve stdout for LSP messages.

- `src/syntax.rs` lexes lines. Positions and incremental edits use UTF-16 columns.
- `src/analysis.rs` binds item-relative sites and reuses unchanged items. A cross-file symbol is identified by its defining URI and declaration key. Keep local variables scoped to their item.
- `src/workspace.rs` resolves imports and handles disk snapshots. Open buffers take precedence. Link against each module's own declarations to keep cycles finite.
- `src/libraries.rs` finds installed packages and the Vyper standard library from files on disk. Never run Python to locate them, and never edit or scan them.
- `src/main.rs` handles LSP messages. Definitions and references exclude the queried occurrence. Highlights and hover ranges belong to the requesting document.

Add binding and edit regressions in `src/tests.rs`. Use `tests/protocol.rs` for behavior that needs the actual server process.

Run the CI checks before handing off changes:

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```
