# Snekplate

A Vyper language server written in Rust.

Snekplate doesn't need Python or the Vyper compiler. It reads open buffers and local Vyper files, keeps working while code is incomplete or doesn't compile, and ships as a single binary.

It's alpha software: expect missing features and the occasional wrong result.

## Features

| Feature | Status |
| --- | --- |
| Go to definition | ✅ Supported |
| Go to implementation | ✅ Supported |
| Diagnostics | ✅ Supported |
| Find references | ✅ Supported |
| Read/write highlighting | ✅ Supported |
| Hover with NatSpec and builtin docs | ✅ Supported |
| Formatting | ✅ Supported |
| Semantic highlighting | ✅ Supported |
| Navigation across Vyper modules and interfaces | ✅ Supported |
| Completion | ✅ Supported |
| Rename across files | ✅ Supported |

## Completion

Type `.` after a receiver such as `self`, `msg`, a struct variable, or an imported module to see its members. Type `@` to complete a decorator, and `@override(` to choose the module whose abstract method you’re implementing. You can also invoke your editor’s completion command while typing a name, type, keyword, or import path.

Type `(` or `,` in an event, custom error, or struct constructor to see unused keyword arguments in declaration order. For example, after `log IERC20.Transfer(sender=msg.sender, `, choose `receiver` to insert `receiver=`. Completion also offers named options for builtins such as `raw_call` and for external calls.

For example, in [scoreboard.vy](examples/multi_file/scoreboard.vy), try `bank.cr` to complete `bank.credit` or `other.sc` to complete the interface call. Suggestions use declared types and visible names, including unsaved edits. Snekplate doesn't infer arbitrary expression types or automatically add imports.

## Formatting

Use **Format Document** to normalize indentation and spacing in `.vy` and `.vyi` files. Snekplate follows your editor’s indentation and newline options, preserves string contents and comments, and leaves line wrapping and, by default, blank lines in your control. It skips installed libraries and returns no edits for unfinished strings, unmatched brackets, or inconsistent dedents.

### Skip a statement

Put `# fmt: skip-next-line` or `# fmt: skip` on its own line before a statement. Blank lines and comments in between are fine. You can also put `# fmt: skip` at the end of the statement.

```vyper
# fmt: skip-next-line
LIMITS: constant(uint256[3]) = [1,    10,    100]
FEE:    constant(uint256) = 5  # fmt: skip
```

The directive preserves spacing throughout a multiline statement. The first line still follows the surrounding block’s indentation so changing indent width keeps the code in the same block.

### Project settings

Create a `snekplate.toml` in your project to share settings. This example uses four spaces by default, two for interfaces, and a named profile for selected contracts.

```toml
[format]
use_tabs = false
indent_width = 4

[format.profiles.curve]
align_declarations = true

[[format.overrides]]
files = ["**/*.vyi"]
indent_width = 2

[[format.overrides]]
files = ["contracts/Vault.vy", "testing/**/*.vy"]
profile = "curve"
```

These style rules are off unless you set them:

| Setting | Effect |
| --- | --- |
| `align_declarations = true` | Align the types of consecutive top-level variables, constants, and immutables |
| `align_assignments = true` | Align `=` in consecutive assignments of the same kind |
| `align_inline_comments = true` | Align comments at the end of consecutive lines |
| `compact_power = true` | Write `10**18` instead of `10 ** 18` |
| `indent_multiline_signatures = true` | Indent wrapped function parameters one extra level |
| `space_after_pragma_hash = true` or `false` | Write `# pragma` or `#pragma` |
| `top_level_blank_lines = 0` to `3` | Set the number of blank lines before top-level functions, events, structs, interfaces, flags, and enums |

Blank lines, standalone comments, and skipped statements separate alignment groups. For example, `align_declarations` produces:

```vyper
ACTION_DEPOSIT:  constant(uint256) = 0
ACTION_MINT:     constant(uint256) = 1
ACTION_WITHDRAW: constant(uint256) = 2
```

Snekplate reads the nearest `snekplate.toml` on each format request, searching up to the closest workspace root. Outside a workspace it checks only the file’s directory. Invalid settings produce a formatting error with the config path.

Unspecified settings inherit the editor’s preferences. `indent_width` accepts 1–16 spaces and `use_tabs = true` selects tabs. Patterns are case-sensitive and relative to the config directory. Use `*` within a path component and `**/` for zero or more directories. Matching overrides apply in order, with inline settings taking precedence over the named profile in each override.

## Navigating modules

Open [examples/multi_file](examples/multi_file) as a project and start in [scoreboard.vy](examples/multi_file/scoreboard.vy). Players earn one point per call to `credit()` and can claim a one-time bonus. Both modules share the same points ledger.

- Use **Go to definition** on `credit` in `exports: (bank.credit, bonus.claim)` to jump to [ledger.vy](examples/multi_file/lib/ledger.vy). Hover over `credit` to see its NatSpec.
- Run **Find references** on the `points` declaration in the ledger. Look for `bank.points` in the scoreboard and `ledger.points` in [bonus.vy](examples/multi_file/lib/bonus.vy), even if the bonus file is closed.
- Use **Rename** on `points` to update the declaration and every `bank.points` and `ledger.points` together.
- In `ahead_of`, use **Go to definition** on `other.score(player)` to open [IScoreboard.vyi](examples/multi_file/interfaces/IScoreboard.vyi). **Go to implementation** on the same method jumps to `def score` in the scoreboard.
- Run **Find Usages** on the scoreboard’s `score` function to see calls through `IScoreboard`. On the interface name itself, **Go to implementation** finds the contracts’ `implements` clauses.

Snekplate follows explicit `implements` clauses for imported and inline interfaces. It matches members by name, including public getters and directly exported module functions.

Vyper 0.5's abstract methods work the same way. **Go to implementation** on an `@abstract` method lists the methods marked `@override` for its module, and **Find references** on either one includes calls through the other.

It doesn't validate signatures or infer which contract a call reaches at runtime. Rename stays scoped to the selected declaration and its direct references.

Snekplate resolves `import` and `from ... import` relative to the importing file, then searches the editor's workspace folders for absolute imports. Leading dots such as `from ..lib import ledger` select a relative path. In each directory, `.vy` takes precedence over `.vyi`. Unsaved buffers override the corresponding files on disk.

Navigation follows direct imports. Snekplate doesn't load JSON ABIs, and it doesn't check whether module initialization or exports are valid.

## Diagnostics

Snekplate checks open files as you type. It flags unmatched brackets and quotes, incomplete headers and assignments, missing bodies, duplicate declarations and parameters, invalid integer and byte widths, and unknown members of `self` and directly imported modules. Unresolved imports produce warnings. Unsaved changes in imported modules count too.

### Compiler checks on save

Saving an open `.vy` file also runs `vyper --standard-json` in the background when a compiler is available. Snekplate requests the ABI for the saved contract to check types and calls without generating bytecode. Imported files use their open buffers where available. Interfaces and installed libraries are checked as dependencies only.

Compiler diagnostics are labeled `vyper`. Editing the contract or one of its inputs clears outdated compiler results. Native `snekplate` diagnostics continue as you type, even if the compiler is missing or times out. Save the contract again to refresh its compiler diagnostics.

While the compiler runs, editors that support LSP work-done progress show a "Vyper: Checking token.vy" indicator. IntelliJ shows it as a background task. The indicator ends when the compiler's diagnostics appear. If no compiler is found, or one fails or runs longer than 30 seconds, Snekplate warns you once per session instead of silently showing only its own checks.

Snekplate looks for Vyper in the editor's active `VIRTUAL_ENV`, then on `PATH`. To select a specific compiler in a trusted project, pass an absolute path or a path relative to the first workspace folder in the LSP client's initialization options.

```json
{
  "initializationOptions": {
    "checkOnSave": true,
    "compilerPath": ".venv/bin/vyper"
  }
}
```

On Windows, use `.venv/Scripts/vyper.exe`. Set `checkOnSave` to `false` for native checks only. The compiler must support standard JSON input. This integration has been tested with Vyper 0.4.3.

## Libraries and the standard library

Absolute imports that aren't in the workspace are looked up in installed Python packages, the way the Vyper compiler finds them, without running Python:

1. Folders listed in the `searchPaths` initialization option, like `vyper -p`. Relative paths start at the first workspace folder.
2. The `site-packages` of the virtualenv in `VIRTUAL_ENV`, then of a `.venv` or `venv` folder in each workspace folder. Folders that `.pth` files add, such as editable installs, follow their `site-packages`.

So after `uv sync` or `pip install snekmate`, `from snekmate.utils import math` resolves to the installed `snekmate/utils/math.vy`, with completion of the import path. A virtualenv created while the server runs is picked up within a few seconds.

`from ethereum.ercs import IERC20` opens the interface shipped with your Vyper installation: the project virtualenv's `vyper` package, or else the environment of the `vyper` command on `PATH`, as pip, pipx and `uv tool` install it. Without a Vyper installation, these imports stay unresolved. Vyper 0.3's `vyper.interfaces` isn't supported.

Installed packages are read but never scanned for references or changed by a rename. Code in a search path inside the workspace is part of the project.

## Install

Download the binary for your platform from [Releases](https://github.com/franfrandev/snekplate/releases), or build it. Releases are published as pre-releases while Snekplate is alpha.

```sh
cargo build --release --locked
```

Then point your editor's LSP client at the `snekplate` executable. Run `snekplate --version` to check which release you have.

## Editors

| Editor | Status |
| --- | --- |
| IntelliJ IDEs | ✅ [intellij-snekplate](https://github.com/franfrandev/intellij-snekplate) plugin, installs and runs Snekplate for you |
| VS Code | 🚧 Extension coming next |
| Other LSP clients | ✅ Point the client at the `snekplate` executable |

### IntelliJ rename troubleshooting

If the rename field contains `<pre><code>` or a whole declaration, cancel the dialog. IntelliJ can fall back to its generic rename dialog when the running server lacks rename support. Rename needs Snekplate 0.1.0-alpha.2 or later; 0.1.0-alpha.1 doesn't support it.

1. Check the Snekplate executable in **Settings → Vyper (Snekplate)** or, for a manually configured server, in LSP4IJ. For a local build, use the absolute path to `target/release/snekplate` (`snekplate.exe` on Windows).
2. Restart Snekplate in the **Language Servers** tool window after changing the path or rebuilding. The IDE checks the server's capabilities at startup.
3. Open [counter.vy](examples/counter.vy), place the caret on `previous`, and invoke **Rename**. The field should contain only `previous`.

If the problem persists, check the LSP4IJ trace. The initialization response should include `renameProvider`. When the client sends `textDocument/prepareRename`, the response for this example should include `"placeholder": "previous"`.

## Where it's going

The goal is IDE support for Vyper comparable to more established languages, with enough error tolerance to explore old contracts without rebuilding their environment.
