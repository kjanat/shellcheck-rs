# Contributing

Bug reports, pull requests and questions are welcome.

## Report a bug

First run the same script through [ShellCheck 0.12.0](https://github.com/koalaman/shellcheck/releases/tag/v0.12.0). The result
tells you where the report belongs:

| What you see                                            | Where to report it                                                            |
| ------------------------------------------------------- | ----------------------------------------------------------------------------- |
| `rshellcheck` and ShellCheck give different output      | [Here][new-issue]                                                             |
| `rshellcheck` crashes, hangs or is slow                 | [Here][new-issue]                                                             |
| An SC9xxx code is wrong                                 | [Here][new-issue]                                                             |
| A package, the GitHub Action or a library binding fails | [Here][new-issue]                                                             |
| Both tools give the same wrong or missing warning       | [ShellCheck](https://github.com/koalaman/shellcheck/issues)                   |
| A security problem                                      | [In private](https://github.com/kjanat/shellcheck-rs/security/advisories/new) |

[PARITY-NOTES.md](PARITY-NOTES.md) lists the differences that are there on purpose. Look there first.

A good report has:

1. The smallest script that shows the problem.
2. The command you ran.
3. What you got, and what you expected.
4. The output of `rshellcheck --version`.

## Suggest a new check

This port gives the same answers as ShellCheck, so a new check for everyone belongs in
[ShellCheck](https://github.com/koalaman/shellcheck/issues). It comes here with the next ShellCheck version.

A check fits here when ShellCheck can't have it, such as one for a shell that only this port knows. Open an issue before you
write the code.

## Build and test

[mise](https://mise.jdx.dev) installs the tools at the right versions. Without it you need stable Rust and
[kprint](https://www.npmjs.com/package/@kprint/kprint).

```sh
mise install
cargo build --release --locked -p rshellcheck
```

The binary is `target/release/rshellcheck`. Run these before you open a pull request:

```sh
mise run fmt
cargo lint
cargo test --workspace --locked
cargo conformance-snapshot
```

`cargo conformance-snapshot` fails when the output changes for any of 4,067 recorded scripts. If your change means to do that,
run `cargo conformance-snapshot --write` and commit `rust/snapshot.txt` with it.

### Compare with ShellCheck

CI does this for every pull request. To do it yourself you need GHC, Cabal, `jq` and a signed-in `gh`:

```sh
tools/oracle.sh
cargo conformance-gate
cargo conformance-fuzz
```

The first command builds the exact ShellCheck version that this port follows. The other two run both tools on the same scripts.

### Find your way

Each ShellCheck module has its own place here:

| Upstream                | Rust                                                    |
| ----------------------- | ------------------------------------------------------- |
| `AnalyzerLib.hs`        | `crates/rshellcheck-core/src/analyzer_lib.rs`           |
| `Analytics.hs`          | `crates/rshellcheck-core/src/analytics/<theme>.rs`      |
| `Checks/*.hs`           | `crates/rshellcheck-core/src/checks/`                   |
| `Data.hs`               | `crates/rshellcheck-core/src/data.rs`                   |
| `Parser.hs`             | `crates/rshellcheck-core/src/parser/`                   |
| `CFG.hs`, `CFGAnalysis` | `crates/rshellcheck-core/src/cfg.rs`, `cfg_analysis.rs` |
| `Checker.hs`            | `crates/rshellcheck-core/src/checker.rs`                |
| CLI, formatters         | `crates/rshellcheck`                                    |
| WASM bindings           | `crates/rshellcheck-wasm`                               |
| differential harness    | `crates/conformance`                                    |

The files in `analytics/` go by subject: `variables.rs` (scope and subshells), `flow.rs` (variable flow, SC2034 and `errexit`),
`commands.rs`, `quoting.rs`, `conditions.rs`, `arithmetic.rs`, `loops.rs`, `redirections.rs` and `script.rs`. SC9001 and SC9002 are
in `extensions.rs`, and SC9003 is in `parser/bash_refusals.rs`.

More to read:

- [UPSTREAM.md](UPSTREAM.md) names the ShellCheck revision and the changes that came from it.
- [docs/validity.md](docs/validity.md) explains how real shells prove what a script does.
- [bindings/wasm](bindings/wasm/README.md) covers the JavaScript, Python and Go bindings.

### When the port may differ

The port copies ShellCheck, bugs included. It differs only where ShellCheck refuses a script that the shell accepts, crashes, or
stays silent about something the shell gets wrong. Every difference needs proof from a real shell and an entry in
[PARITY-NOTES.md](PARITY-NOTES.md). Open an issue before you start on one.

## Open a pull request

- **One change:** put a second change in its own pull request.
- **Title:** say what the pull request does, such as "Accept a comment after `!`". It becomes the commit message.
- **Description:** say what was wrong and link the issue.
- **Tests:** add one that fails without your change.
- **Changelog:** add a line under "Unreleased" in [CHANGELOG.md](CHANGELOG.md) when users will notice the change.

For a large change, open an issue first, so that you don't build something that can't go in.

Your contribution falls under GPL-3.0-or-later, like the rest of the project. You keep the copyright.

[new-issue]: https://github.com/kjanat/shellcheck-rs/issues/new/choose
