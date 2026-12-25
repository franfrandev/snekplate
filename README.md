# Snekplate

A Vyper language server written in Rust.

Snekplate doesn't need Python or the Vyper compiler. It reads the code your editor sends it, keeps working while that code is incomplete or doesn't compile, and ships as a single binary.

It's alpha software: expect missing features and the occasional wrong result.

## Features

| Feature | Status |
| --- | --- |
| Go to definition | ✅ Supported |
| Find references | ✅ Supported |
| Read/write highlighting | ✅ Supported |
| Hover with NatSpec and builtin docs | ✅ Supported |
| Semantic highlighting | ✅ Supported |
| Navigation across files and imports | 🚧 In progress |
| Completion | ❌ Not supported |
| Rename | ❌ Not supported |
| Diagnostics | ❌ Not supported |
| Formatting | ❌ Not supported |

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

The goal is IDE support for Vyper comparable to more established languages: navigation across a whole project, completion and rename, and enough error tolerance to explore old contracts without rebuilding their environment.
