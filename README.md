# snekplate 0.1.0

> **Alpha software.** Expect missing features, inaccurate results and breaking changes.

A standalone, single-document Vyper navigation server written in Rust. It runs over stdio and reads only text sent by the editor. It never invokes Python, Vyper, or a package installer.

## Try it in IntelliJ IDEA 2026.3

1. Download the ZIP for your operating system and CPU from [GitHub Releases](https://github.com/franfrandev/snekplate/releases) and verify it against the matching `.sha256` file. Extract it and run `./snekplate --version` (Windows PowerShell uses `.\snekplate.exe --version`).
2. Open the extracted folder as a project. Under **Settings → Languages & Frameworks → Language Servers**, temporarily disable competing Vyper server mappings for this project.
3. Add a server named **Snekplate**. Select the absolute path to the executable, use stdio and keep the default `--stdio`. Add separate patterns `*.vy` and `*.vyi`.
4. Open [examples/counter.vy](examples/counter.vy). Put the caret inside `balance` on line 8. Go to Definition should land on the name on line 3. Find References from line 8 should show the three other usages on lines 7, 12 and 13 when the declaration is excluded. Each function has its own `amount` parameter. Selecting either should exclude the other function's occurrences.
5. Rename the read on line 7 to an unknown name. The reference count should drop by one immediately, even before saving.
6. Open [examples/natspec.vy](examples/natspec.vy). Hover over `_quote` in the last line to see the signature and NatSpec. Hover over `amount` in `return amount + self.fee` to see its parameter documentation.

The API supports semantic tokens. The exact colors and automatic highlighting depend on client settings and theme. A TextMate bundle can still provide baseline syntax colors. IntelliJ setup is documented at https://www.jetbrains.com/help/idea/language-servers.html. The server was tested at the protocol level, not in the IDE.

### Optional IntelliJ colors

Snekplate marks immutables as read-only instance fields and constants as static read-only fields. IntelliJ Dark uses purple for both and italicizes constants. For teal instance fields and italic purple constants, import [Snekplate Dark](editor/Snekplate-Dark.icls) under **Settings → Editor → Color Scheme → Import Scheme**. This changes the shared instance field color, including ordinary fields and other languages that inherit it.

## Build and test

Rust 1.90 or later with Cargo. The first build needs access to the locked crates. The resulting server needs no network access.

```sh
cargo build --locked --release
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

Select `target/release/snekplate` (or `snekplate.exe`) in the editor.

## Releases

Pushing a tag matching the package version (for example `v0.1.0`) runs [the release workflow](.github/workflows/release.yml). It tests and packages each target and publishes one GitHub pre-release once all builds pass. Releases stay pre-releases while Snekplate is alpha. Each `snekplate-vVERSION-TARGET.zip` contains the executable at its root, this README, examples, the optional editor scheme and third-party notices. The companion `.zip.sha256` covers the entire archive.

| Platform | x86-64 | ARM64 |
| --- | --- | --- |
| Linux (static) | `x86_64-unknown-linux-musl` | `aarch64-unknown-linux-musl` |
| macOS | `x86_64-apple-darwin` | `aarch64-apple-darwin` |
| Windows | `x86_64-pc-windows-msvc` | `aarch64-pc-windows-msvc` |

## What works

- Full document opens, incremental UTF-16 edits, multi-edit batches and full replacements.
- Hover shows the resolved declaration and [Vyper NatSpec](https://docs.vyperlang.org/en/stable/natspec.html) from a body docstring or adjacent tagged `#` comments. Parameter hovers select the matching `@param` entry.
- Builtin hovers show signatures, return types, usage restrictions and deprecation notes. Hover over `msg` to list its members or `sender` to see the type and meaning of `msg.sender`. The reference targets Vyper 0.4.3 regardless of the file pragma. Generic signatures describe possible results without inferring the types of individual calls.
- Go to Definition and Find References skip the occurrence under the caret. References include the declaration when requested from a usage. Document highlights distinguish reads from declarations and writes. Compound assignments are marked as writes.
- Full semantic tokens for recognized language elements and resolved names. Constants use the static, read-only property style at both declarations and references. Built-in types, function calls, environment values such as `msg.sender` and `block.timestamp`, and common constants carry the `defaultLibrary` modifier.
- Local variables, parameters, loop bindings, state variables, constants, immutable names, and internal calls. Basic members of explicitly named structs, interfaces, flags and events.

## Design

- **src/syntax.rs** stores shared lines and lexer states. An edit relexes the replacement and continues through the suffix until the incoming state matches. Strings and comments are excluded from binding. Top-level declarations recover after unmatched brackets.
- **src/analysis.rs** splits the file into top-level items. A header pass makes forward references possible. The binder uses indentation scopes, distinguishes self access and qualifies member keys by their owner. Local identities use the containing item and relative declaration position. All navigation queries use one occurrence index for the current snapshot.
- **src/builtins.rs** contains an offline catalog based on Vyper 0.4.3's [function definitions](https://github.com/vyperlang/vyper/blob/v0.4.3/vyper/builtins/functions.py), [environment](https://github.com/vyperlang/vyper/blob/v0.4.3/vyper/semantics/environment.py) and [primitive types](https://github.com/vyperlang/vyper/blob/v0.4.3/vyper/semantics/types/primitives.py). The server uses this catalog for both highlighting and hover. Resolved declarations take priority.
- **src/hover.rs** reads the declaration and its documentation from the current snapshot on demand.
- **src/main.rs** handles LSP transport, requests and document versions. The server runs synchronously. An invalid edit batch is discarded. Reopen the document to recover from a client sending invalid positions.
- **src/tests.rs** checks binding, incremental invalidation and equivalence to a fresh analysis at each keystroke. **tests/protocol.rs** drives the real binary over stdio.

## Limits

This is a token-based declaration and scope analyzer. It has no complete grammar, type checker or compiler diagnostics. The server does not yet resolve imports, index other files, infer arbitrary expression types, or support completion, rename and formatting. Complex expressions, nested collection members, destructuring, and malformed source can yield missing or inaccurate matches. It has no language-version enforcement. Use a compiler separately to validate contracts.

Unchanged items reuse their bindings when the exported names, roles and type hints are unchanged. Module-level changes can invalidate all bindings. Each batch still scans line identities and rebuilds the file-wide position index. Full semantic-token requests also visit every token. No sublinear end-to-end performance claim is intended.

The next useful extension is a workspace index with document-qualified declaration keys and an import graph. Keep unsaved editor buffers authoritative and invalidate importing modules when their dependencies' exported declarations change.
