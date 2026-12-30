# rshellcheck

[ShellCheck](https://www.shellcheck.net) in Rust. It finds the bugs ShellCheck finds and a few more, with fewer false alarms, up to
33 times faster.

[![rshellcheck on crates.io](https://img.shields.io/crates/v/rshellcheck?label=rshellcheck&logo=rust&labelColor=B7410E&color=black)][crates-rshellcheck]
[![rshellcheck on npm](https://img.shields.io/npm/v/@kjanat/rshellcheck?logo=npm&labelColor=CB3837&color=black)][npm-rshellcheck]
[![rshellcheck on PyPI](https://img.shields.io/pypi/v/rshellcheck?logo=python&logoColor=white&labelColor=3776AB&color=black)][pypi-rshellcheck]
[![Conformance](https://github.com/kjanat/shellcheck-rs/actions/workflows/conformance.yml/badge.svg)](https://github.com/kjanat/shellcheck-rs/actions/workflows/conformance.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)

| Scripts                                                           | ShellCheck 0.12.0 | rshellcheck | Speedup |
| ----------------------------------------------------------------- | ----------------: | ----------: | ------: |
| All 1,228 scripts of [Omarchy](https://github.com/omacom/omarchy) |            47.6 s |      1.46 s |     33× |
| 120 scripts, 9,107 lines                                          |            2.23 s |       97 ms |     23× |
| One script of 4,337 lines                                         |            3.31 s |      223 ms |     15× |
| One script of 170 lines                                           |             62 ms |        8 ms |      8× |

`rshellcheck` checks up to four files at the same time, and ShellCheck checks one. These numbers come from a
[benchmark run in CI](https://github.com/kjanat/shellcheck-rs/actions/runs/51460180177), which timed ShellCheck on Omarchy
once. [benchmarks/](benchmarks/README.md) explains the method. To measure it on your own machine, clone this repository and run:

```sh
mise -E bench install
mise -E bench exec -- bench --omarchy
```

## Example

```sh
#!/bin/bash
cd build
rm $1
```

```console
$ rshellcheck clean.sh

In clean.sh line 2:
cd build
^------^ SC2164 (warning): Use 'cd ... || exit' or 'cd ... || return' in case cd fails.

Did you mean:
cd build || exit


In clean.sh line 3:
rm $1
   ^-- SC2086 (info): Double quote to prevent globbing and word splitting.

Did you mean:
rm "$1"
```

ShellCheck's [gallery of bad code](https://github.com/koalaman/shellcheck#user-content-gallery-of-bad-code) shows what else it
finds, and its [wiki](https://github.com/koalaman/shellcheck/wiki/Checks) explains each code.

## Installing

| With               | Command                                                                   |
| ------------------ | ------------------------------------------------------------------------- |
| Cargo              | `cargo install --locked rshellcheck`                                      |
| npm                | `npm install --global @kjanat/rshellcheck`                                |
| uv                 | `uv tool install rshellcheck`                                             |
| pip                | `pip install rshellcheck`                                                 |
| Docker             | `docker run --rm -v "$PWD:/w:ro" ghcr.io/kjanat/shellcheck-rs script.sh`  |
| [Go](go/README.md) | `go install github.com/kjanat/shellcheck-rs/go/v3/cmd/rshellcheck@latest` |

The [releases](https://github.com/kjanat/shellcheck-rs/releases) have binaries for
Linux, macOS, Windows, FreeBSD and Android.

### mise

One command installs it for every project:

```sh
mise use --global 'github:kjanat/shellcheck-rs[version_prefix=rshellcheck-v]'
```

To give it a short name in one project, add this to `mise.toml` and run `mise install`:

```toml
[tools]
rshellcheck = "latest"

[tool_alias]
rshellcheck = "github:kjanat/shellcheck-rs[version_prefix='rshellcheck-v']"
```

### GitHub Actions

```yaml
steps:
  - uses: actions/checkout@v6
  - uses: kjanat/shellcheck-rs@master
    with:
      version: "3.1.0" # Omit to install the latest stable release.
  - run: rshellcheck scripts/*.sh
```

The action downloads a release binary, checks its SHA-256 checksum and adds it to `PATH`. It runs on Linux, macOS and Windows.
A self-hosted runner needs Bash, GitHub CLI (`gh`), `sha256sum` or `shasum`, and `tar`. On Windows it needs `unzip` and
`cygpath` instead of `tar`. Pin the action to a commit SHA for reproducible workflows.

## Using

`rshellcheck` takes the same options as `shellcheck` and reads the same `.shellcheckrc` files and `# shellcheck` comments.

```sh
rshellcheck deploy.sh
rshellcheck --shell=bash --severity=warning scripts/*.sh
rshellcheck --format=diff deploy.sh | git apply
```

- **Output:** `--format` takes `tty`, `gcc`, `json`, `json1`, `checkstyle`, `diff` and `quiet`.
- **Speed:** `--jobs N` sets how many files it checks at the same time. More jobs use more memory.
- **Editors:** point your ShellCheck plugin at `rshellcheck`. In VS Code that is `shellcheck.executablePath`, and in Vim with ALE
  it is `g:ale_sh_shellcheck_executable`.
- **Completions:** `rshellcheck --completions zsh` prints them for your shell. See [how to install them](docs/completions.md).

`rshellcheck --help` lists every option, and [the manual](shellcheck.1.md) describes them.

## Compared with ShellCheck

`rshellcheck` follows ShellCheck 0.12.0: the same codes, messages, positions and order. CI runs both on the scripts from
ShellCheck's own tests. Of those 2,311 checks, 2,305 give the same output and 6 differ on purpose. CI also compares them on
2,000 generated scripts.

On the 1,228 Omarchy scripts, three findings differ. Each of them is a documented choice.
[PARITY-NOTES.md](PARITY-NOTES.md) lists every deliberate difference and the reason for it.

Did you find another difference? [Report it](CONTRIBUTING.md#report-a-bug).

## What it adds

- **11 more shells**, each with [its own rules](#shells).
- **SC9001:** a typo in the path of the interpreter, such as `#!/usr/bni/env bash`.
- **SC9002:** a cleanup `trap` that runs on signals and not on a normal exit.
- **SC9003:** a script that ShellCheck accepts and bash can't read, such as `a | then b`.
- **SC2164 in more places:** a `cd` that can fail while the rest of the function goes on, such as `if true; then cd /missing; make; fi`
  at the end of a function.

[docs/diagnostics.md](docs/diagnostics.md) describes the shells and the SC9xxx codes.

## Fewer false alarms

- **SC2064:** no warning for a variable in a `trap` that can't change later, such as `dir=/tmp/x; trap "rm -r $dir" EXIT`.
- **Valid bash:** `! # comment` and a here document that starts with `<<'a'b` are syntax errors to ShellCheck. `rshellcheck` reads them
  the way bash does.
- **zsh:** no SC2086 for an unquoted variable, which zsh doesn't split.
- **Crashes:** ShellCheck stops without a result on `exit ""` and `$'\U110000'`. `rshellcheck` checks the whole script.

## Shells

| Shells                                            | Rules start from |
| ------------------------------------------------- | ---------------- |
| `sh`, `bash`, `dash`, `ksh`, `busybox`            | ShellCheck       |
| `zsh`, `osh`, `brush`                             | `bash`           |
| `mksh`, `oksh`, `loksh`                           | `ksh`            |
| `yash`, `posh`, `bosh`, `freebsd-sh`, `netbsd-sh` | `sh`             |

`rshellcheck` reads the shell from the shebang. You can also set it with `--shell zsh`, with `# shellcheck shell=zsh` in the script, or
with `shell=zsh` in `.shellcheckrc`.

An extra shell doesn't get a warning that [tests in the real shell](#tested-in-real-shells) show to be wrong for it. FreeBSD's `sh`
has `local`, so `--shell freebsd-sh` leaves out SC3043 ("In POSIX sh, 'local' is undefined"). In zsh `$array` gives every element, so
`--shell zsh` leaves out SC2128.

## Tested in real shells

A warning makes a claim, such as "an unquoted expansion word-splits". The validity tests check that claim. Each check in
[validity/specs](validity/specs) has a small script with the bug and a fixed one. Both scripts run in every shell above, in old and new
versions such as bash 3.2 and bash 5.3. Each version runs in its own container, and FreeBSD and NetBSD run in a virtual machine.

The results decide which warnings the extra shells don't get. CI runs everything again each week and opens a pull request when a result
changes. [The report](validity/REPORT.md) shows per check in which versions the bug happens, and
[docs/validity.md](docs/validity.md) explains the tests.

## As a library

| Language             | Package                                                                                                     |
| -------------------- | ----------------------------------------------------------------------------------------------------------- |
| Rust                 | [`rshellcheck-core`][crates-rshellcheck-core]                                                               |
| JavaScript, browsers | [`@kjanat/rshellcheck-wasm`][npm-rshellcheck-wasm]                                                          |
| Python               | [`rshellcheck-wasm`][pypi-rshellcheck-wasm]                                                                 |
| Go                   | [`bindings/wasm/go/v3/rshellcheck`](https://pkg.go.dev/github.com/kjanat/shellcheck-rs/bindings/wasm/go/v3) |

The last three run the same WebAssembly module. [bindings/wasm](bindings/wasm/README.md) has an example for each.

## How it was built

This project started as a way to run ShellCheck in WebAssembly, and it grew a little out of hand.

AI coding agents wrote most of the code. Kaj Kowalski directed the architecture and the verification. A linter has to give the
right answers first, so the port is tested against the original: ShellCheck's own test scripts, generated scripts, and real
shells that show which scripts they accept.

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) explains how to report a bug, build and test the port, and open a pull request.

## Credit

ShellCheck is the work of [Vidar Holen](https://github.com/koalaman) and its
[contributors](https://github.com/koalaman/shellcheck/graphs/contributors). Its rules, messages, tests and wiki make this port
possible.

## License

GPL-3.0-or-later, the license of ShellCheck. See [LICENSE](LICENSE).

[crates-rshellcheck]: https://crates.io/crates/rshellcheck
[crates-rshellcheck-core]: https://crates.io/crates/rshellcheck-core
[npm-rshellcheck]: https://www.npmjs.com/package/@kjanat/rshellcheck
[npm-rshellcheck-wasm]: https://www.npmjs.com/package/@kjanat/rshellcheck-wasm
[pypi-rshellcheck]: https://pypi.org/project/rshellcheck/
[pypi-rshellcheck-wasm]: https://pypi.org/project/rshellcheck-wasm/
