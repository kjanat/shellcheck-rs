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
| Both tools give the same wrong or missing warning       | [Here][new-issue]                                                             |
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

The tests of the conformance harness ask `bash` and `dash`, and fail when one of them is not installed.

### Compare with ShellCheck

CI does this for every pull request. To do it yourself you need GHC, Cabal, `jq` and a signed-in `gh`:

```sh
tools/oracle.sh
cargo conformance-gate
cargo conformance-fuzz
tools/real-scripts.sh
cargo conformance-real
```

`tools/oracle.sh` builds the exact ShellCheck version that this port follows. `tools/real-scripts.sh` fetches the repositories
whose scripts `cargo conformance-real` reads, and undoes each change that you made in them. It refuses a checkout whose git
directory or work tree is another directory, and changes nothing there. The `cargo` commands run both tools on the same scripts
and print each difference. Each also fails when ShellCheck gives no answer for a script.
`cargo conformance-real` fails too when the port gives none in time, when it can't read a file, and when a fetched repository
holds a file that is not as its revision has it or that git is told not to look at, a script with another line end, or another
number of scripts than `real_scripts.rs` pins for it. It prints what it leaves out, and names each script that is too large to
compare.

To compare other scripts, run the command with another `--scripts` directory. A script below two of them counts once. The pins
are checked only for a directory that holds the repositories as `.cache/real-scripts` does. For any other one, also a single
fetched repository, the run prints `pins not checked`.

When both tools stop at the same place in a script, they agree, and neither has looked at the rest of it. So
`cargo conformance-real` asks bash or dash about each script that the port does not read to the end. It names each one with
the answer, and fails when a shell accepts more of them than `--refused-ceiling` in `.cargo/config.toml` allows, or when no
shell gives an answer. Lower that number when a parser fix makes it too high: the run prints a note then.

`cargo conformance-real` prints how many scripts each deviation class sanctioned. To see which scripts, and the findings that
only one tool gives in them, add `--sanctioned-report FILE`. CI keeps that file as the artifact `sanctioned-real-scripts`.

The command removes `FILE` before it compares, and puts it in place when it has compared every script and written the whole
report. So a run that stops early, or gets no answer from either tool for a script, leaves no file, and an empty file means
that nothing was sanctioned. It writes to a new file beside `FILE` first, whose name starts with `FILE` and ends in `.partial`,
and tries that before it compares. So a `FILE` that it cannot write fails the run at once, and two runs with the same `FILE`
never mix their reports. `FILE` must be the path of a regular file, not a device or a link such as `/dev/stdout`.

It also builds the `rshellcheck` command and runs it on every tenth script in every `--format`. Stdout, stderr and the exit
status must be the bytes that ShellCheck gives, apart from the `sources` list in json1. A script with other findings in the two
tools is skipped, and the last line counts those. `--formats-every 1` compares every script.

CI also runs `cargo conformance-syntax --scripts .cache/real-scripts`. It needs bash and no ShellCheck, and it fails for
each bash script that it compares and on which the port and `bash -n` disagree about whether it stops the shell.

That check passes without a verdict on the scripts that the command leaves out: those larger than 500,000 bytes, those with a
NUL byte, and what is behind a link or in a directory that holds no source, such as `.git`. It prints a count for each
reason, and the path of each script that is too large or has a NUL byte. In the fetched repositories it leaves out no
script for its size. It takes a file for a bash script by its first line, or without a
`#!` line by the extension `.sh` or `.bash`.

### Find your way

To find the Rust file for a ShellCheck module, see the [source map](AGENTS.md#source-map).

More to read:

- [UPSTREAM.md](UPSTREAM.md) names the ShellCheck revision and the changes that came from it.
- [docs/validity.md](docs/validity.md) explains how real shells prove what a script does.
- [bindings/wasm](bindings/wasm/README.md) covers the JavaScript, Python and Go bindings.

### When the port may differ

The port follows ShellCheck where ShellCheck is right. A false alarm, a missed bug or a refused valid script is a bug here too, also
when ShellCheck has it. Show in a real shell who is right, and add an entry to [PARITY-NOTES.md](PARITY-NOTES.md).

## Open a pull request

- **One change:** put a second change in its own pull request.
- **Title:** say what the pull request does, such as "Accept a comment after `!`". It becomes the commit message.
- **Description:** say what was wrong and link the issue.
- **Tests:** add one that fails without your change.
- **Changelog:** add a line under "Unreleased" in [CHANGELOG.md](CHANGELOG.md) when users will notice the change.

For a large change, open an issue first, so that you don't build something that can't go in.

Your contribution falls under GPL-3.0-or-later, like the rest of the project. You keep the copyright.

[new-issue]: https://github.com/kjanat/shellcheck-rs/issues/new/choose
