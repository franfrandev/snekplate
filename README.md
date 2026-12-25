# Snekplate

A Vyper language server written in Rust.

Snekplate doesn't need Python or the Vyper compiler. It reads open buffers and local Vyper files, keeps working while code is incomplete or doesn't compile, and ships as a single binary.

It's alpha software: expect missing features and the occasional wrong result.

## Features

| Feature | Status |
| --- | --- |
| Go to definition | ✅ Supported |
| Find references | ✅ Supported |
| Read/write highlighting | ✅ Supported |
| Hover with NatSpec and builtin docs | ✅ Supported |
| Semantic highlighting | ✅ Supported |
| Navigation across Vyper modules and interfaces | ✅ Supported |
| Completion | ❌ Not supported |
| Rename | ❌ Not supported |
| Diagnostics | ❌ Not supported |
| Formatting | ❌ Not supported |

## Navigating modules

Open [examples/multi_file](examples/multi_file) as a project and start in [scoreboard.vy](examples/multi_file/scoreboard.vy). Players earn one point per call to `credit()` and can claim a one-time bonus. Both modules share the same points ledger.

- Use **Go to definition** on `credit` in `exports: (bank.credit, bonus.claim)` to jump to [ledger.vy](examples/multi_file/lib/ledger.vy). Hover over `credit` to see its NatSpec.
- Run **Find references** on the `points` declaration in the ledger. Look for `bank.points` in the scoreboard and `ledger.points` in [bonus.vy](examples/multi_file/lib/bonus.vy), even if the bonus file is closed.
- In `ahead_of`, go to the definition of `score` in `other.score(player)`. It opens [IScoreboard.vyi](examples/multi_file/interfaces/IScoreboard.vyi), where the other board's interface is declared.

Snekplate resolves `import` and `from ... import` relative to the importing file, then searches the editor's workspace folders for absolute imports. Leading dots such as `from ..lib import ledger` select a relative path. In each directory, `.vy` takes precedence over `.vyi`. Unsaved buffers override the corresponding files on disk.

Navigation follows direct imports. Snekplate doesn't load JSON ABIs or search Python's package paths, and it doesn't check whether module initialization or exports are valid.

## Install

Download the binary for your platform from [Releases](https://github.com/franfrandev/snekplate/releases), or build it:

```sh
cargo build --release --locked
```

Then point your editor's LSP client at the `snekplate` executable.

## Editors

| Editor | Status |
| --- | --- |
| IntelliJ IDEs | ✅ [intellij-snekplate](https://github.com/franfrandev/intellij-snekplate) plugin, installs and runs Snekplate for you |
| VS Code | 🚧 Extension coming next |
| Other LSP clients | ✅ Point the client at the `snekplate` executable |

## Where it's going

The goal is IDE support for Vyper comparable to more established languages: completion and rename, and enough error tolerance to explore old contracts without rebuilding their environment.
