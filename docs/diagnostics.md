# Additional diagnostics

These checks extend upstream ShellCheck. Interpreter-path warnings, signal-only cleanup warnings and
the errors for scripts that bash refuses run by default. Clearer parser messages can be enabled explicitly or with `--enable=all`. Normal severity filters and `--exclude` apply.

```sh
rshellcheck script.sh
rshellcheck --enable=clarify-parse-errors broken.sh
```

Codes SC9000 to SC9999 belong to this project. They are diagnostics: integer
codes in every output format, filtered by `--include`, `--exclude`, severity
and `disable=` like upstream codes. Codes with the `RSC` prefix report on the
run itself. They never appear in a comment or in a json, json1, gcc or diff
document and no filter removes them. The tty footer links SC9xxx codes to this
page.

`clarify-parse-errors` is a presentation option selected through `--enable`, the
library's `optional_checks`, or the rc file; it does not change what parses.

## SC9001

The default interpreter-path check compares directory components against common interpreter
locations: `/bin`, `/sbin`, `/usr/bin`, `/usr/sbin`, `/usr/local/bin`, and
`/usr/local/sbin`. It suggests a correction only when exactly one component is
one insertion, deletion, substitution, or adjacent transposition away from a
unique candidate, and the basename is a known shell interpreter or `env`.
For example, `/usr/bni/env` suggests `/usr/bin/env` and `/usr/locla/bin/bash`
suggests `/usr/local/bin/bash`.

It does not consult the host filesystem, rewrite paths, or reject custom locations
such as `/opt/company/bin/bash` or Nix store paths. Exact standard directories,
unknown interpreter names, and ambiguous suggestions are left alone. A custom
path deliberately resembling a standard location can be excluded with
`--exclude=9001` or `# shellcheck disable=9001`.

## SC9002

The default cleanup-trap check spots cleanup handlers registered for INT, TERM, or HUP
when no trap of the same shell cleans up at EXIT (or signal 0). It
recognizes `rm`, `rmdir`, `kill`, `cleanup`, and Docker/Podman
`stop`, `rm`, or `kill`, including a variable used as the container engine.
Literal actions and actions containing simple parameter expansions are supported.
A `kill` that names only `$$` or `$BASHPID`, such as `kill -INT $$`, passes the
signal on and is no cleanup. In a subshell `$$` is the shell that runs the script.
There an EXIT trap with `kill -TERM $$` would stop the script each time the
subshell ends.

```sh
trap '"$ENGINE" stop "$CONTAINER_ID"' INT       # warns
trap '"$ENGINE" stop "$CONTAINER_ID"' EXIT INT  # covers exit too
```

An INT-only handler does not run when `set -e` exits on an error or `read` reaches
EOF. Choose an EXIT handler when the resource should be cleaned up on those paths.
Cleanup handlers may run twice when registered for both EXIT and a signal, so make
them idempotent, or have the signal handler exit and leave cleanup to EXIT.

This is a focused heuristic, not resource-lifetime or trap-reachability analysis.
An EXIT trap of the same shell with a recognized cleanup counts, whatever it
cleans up. The cleanup may be in a function of the script that the trap calls, with
any name, and behind another command, such as `sudo rm` or `xargs rm`. A trap that also names ERR, or RETURN inside a function, is left
alone: bash runs it when a command fails or the function returns, so it is not
signal-only. An `exit` inside the function still skips a RETURN trap. Outside a
function a RETURN trap only runs when a sourced file ends, so it does not count.
Nor does one that a subshell in a function sets: bash does not run it when the
subshell ends or when the function returns.

A subshell is `( )`, a command or process substitution, a part of a pipeline, a
background command or a coprocess. With `shopt -s lastpipe` the last part of a
pipeline is none. Each subshell is a shell of its own: an EXIT trap in it covers
no signal trap of the shell around it or of another subshell. An EXIT trap of the
shell around it covers a signal trap in the subshell when it names all that the
handler cleans up, and the subshell has not changed the variables in it. The
subshell can change them itself, in a function that it calls, or with a literal
`eval`. Two names with a common variable count as the same thing, so an EXIT trap
with `rm -r "$dir"` also covers `"$dir/file"`. The check reads the functions that a
handler calls. A function `cleanup` that the script does not define does not say
what it cleans up. Then the EXIT trap has to call it too, and a subshell that has
taken a value from a command, as in `tmp=$(mktemp)`, needs its own EXIT trap.

```sh
trap 'rm -f "$tmp"' EXIT
{ trap 'rm -f "$tmp"; exit 1' INT; work; } | tee log                   # covered
{ tmp=$(mktemp); trap 'rm -f "$tmp"; exit 1' INT; work; } | tee log    # warns
{ trap 'rm -f "$lock"; exit 1' INT; work; } | tee log                  # warns
```

A function runs in the shell that calls it. An EXIT trap covers a signal trap in a
function when each shell that calls the function has one, or a shell around it as
above. An EXIT trap that a function sets counts for the shell that calls the
function. The check looks at the name of a command to find the calls. A function
without a call is taken to run in the shell that defines it, and an EXIT trap in it
covers nothing outside.

The check does not prove that registration executes, remains installed, or
releases a resource. Arbitrary
helper names in a signal trap, dynamically assembled actions, and resources without any cleanup
trap remain outside its coverage. Suppress SC9002 when signal-only cleanup is
intentional.

## SC9003

An error for a bash script that ShellCheck's grammar accepts and bash refuses:

| Script            | What bash does                                                       |
| ----------------- | -------------------------------------------------------------------- |
| `git[ "$a"`       | Reads an array index from `git[` to the end of the script, and stops |
| `a=(1 [b)`        | The same, from bash 4.0 on                                           |
| `a=(1 (2 3))`     | Refuses the assignment, and goes on with the next line               |
| `a \| then b`     | Stops at a keyword that can't start a command                        |
| `[[ $a -xz $b ]]` | Stops at an operator it does not know, and at `-a` and `-o`          |
| `time \|\| a`     | Stops at an operator after a `time` without a command                |

The error stands at the text that bash refuses. Where another error covers the same text, such as
SC2108 for `-a`, only that error appears. `ParsedScript::syntax_error` returns the refusal as data.

[`validity/specs/SC9003.toml`](../validity/specs/SC9003.toml) runs one script of each kind in every
shell of the [validity matrix](validity.md). bash 4.0 to 5.3 refuse all of them. bash 3.2 accepts
`a=(1 [b)`.

The check reads scripts for bash only. It skips backticks and the text of a here document, which bash
parses when the command runs.

The check reports nothing when it can't tell how bash reads the text. `a[ # $(b | then) ]` is an
example: the parser reads a comment, and bash reads a command substitution in an array index.

## RSC1001

An invariant of the control flow graph or of its dataflow analysis did not hold.
Upstream dies with `ShellCheck internal error, please report`. The port checks
the file without the dataflow checks, prints its comments, then reports

```
file: RSC1001: ShellCheck internal error, please report: <detail>. The checks that need dataflow analysis were skipped.
```

on stderr, or on stdout for checkstyle. The run exits 2, and `--quiet` exits 1.
[PARITY-NOTES.md](../PARITY-NOTES.md#an-internal-error-in-the-dataflow-analysis) compares this with upstream.

## Sourced files in json1

The json1 document carries a `sources` member after `comments`:

```json
{ "comments": [], "sources": ["./lib.sh", "lib/util.sh"] }
```

It lists every file the run read through `source` or `.`, by the name the
`file` field of its comments would carry, each once, in the order the inputs
first read them. Nested sources are included. A file that was not followed is
absent: SC1090 (non-constant name), SC1091 (refused or missing), SC1093
(recursion). A sourced file that was read and then failed to parse (SC1094) is
present. The inputs themselves are not listed. `json` stays a bare array of
comments. The library returns the same list in `CheckResult::sources`, and the
WASM response carries it as `sources`.

## Dialects

`--shell`, rc `shell=`, `# shellcheck shell=`, EditorConfig `shellcheck.shell`
and the shebang accept these dialects beyond upstream's sh, bash, dash, ksh and
busybox. Each is checked with the rules of its floor, the upstream shell its
grammar extends. No SC1071 or SC1008 is reported for them.

| Dialect      | Floor |
| ------------ | ----- |
| `zsh`        | bash  |
| `osh`        | bash  |
| `brush`      | bash  |
| `mksh`       | ksh   |
| `oksh`       | ksh   |
| `loksh`      | ksh   |
| `yash`       | sh    |
| `posh`       | sh    |
| `bosh`       | sh    |
| `freebsd-sh` | sh    |
| `netbsd-sh`  | sh    |

```sh
rshellcheck --shell zsh script.zsh
```

A dialect's own rules come from `validity/outcomes.toml`, where each diagnostic
is run in the real shell at each pinned version. `cargo validity rules` writes
them to `crates/rshellcheck-core/src/dialect_rules.rs`, one entry per code,
dialect, version and outcome. A code applies to a dialect when the table has no
entry for it, or when any version records `reproduces`; it is dropped when every
version records `absent`. Other outcomes carry no weight. The matrix runs each
shell with its default options. A script that runs `setopt`, `unsetopt`,
`emulate`, `eval`, `.`, `source`, `alias`, or `set` with an option flag keeps every code of its floor, also
behind a zsh precommand modifier such as `builtin`. So does a script whose
shebang passes the interpreter an option flag, as in `#!/bin/zsh -y` or
`#!/usr/bin/env -S zsh -y` (also `-Szsh -y`), or a zsh script that assigns to the special
`options` array. A zsh script with `options[shwordsplit]=on` keeps
SC2086. Writes to zsh's `functions`, `aliases`, `galiases`, `saliases` or their
`dis_` variants also keep floor codes: their values can define commands that change options.
Zsh `autoload` and its function-attribute equivalents (`functions -u`/`-U`,
or `typeset`, `declare` and `readonly` with `-f` and `-u`/`-U`) also keep floor
codes. Plain `functions`/`typeset` listings and ordinary variable attributes do not trigger this guard.
GNU `env -S` quoting, escapes and comments are decoded when identifying the
interpreter and checking its flags. Dynamic expansions or unsupported `env` arguments keep floor codes.
Upstream dialects
never consult the table. `tcsh` is not a dialect: its grammar is unrelated and
its shebang still draws SC1071.

## Clearer parser errors

`clarify-parse-errors` omits redundant enclosing-context notes at the same position
as the failed construct, describes `${ ..; }` as a command expansion with its
expected terminator, and fills empty SC1072 details. Codes and source positions of
retained diagnostics are unchanged. Upstream-compatible wording remains the default.

Unicode dashes used as arithmetic minus operators are diagnosed as SC1100 by
default. The parser recovers the arithmetic structure to avoid unrelated
command-substitution advice; the diagnostic still has error severity. Quoted
literal text is unaffected.

## Issue follow-up

For [#3](https://github.com/kjanat/shellcheck-rs/issues/3), interpreter-path checks,
clearer parser errors, and Unicode arithmetic diagnostics are implemented here.
Regression tests cover the upstream coprocess crash and out-of-range/surrogate
ANSI-C escape cases. Those escapes still use the documented lossy string decoder;
this is not a byte-exact emulation of Bash's non-Unicode strings. The existing
Bash `! # comment` correction remains covered by conformance tests.

Unterminated quotes in a test's operator position now name the missing closing
quote instead of asking for a comparison operator. Parse notes from complete,
separated top-level statements survive a later fatal parse; notes from unfinished
compound statements and speculative alternatives remain discarded. These fixes
apply by default. Zero-width insertion-point diagnostics retain their existing
spans. This work does not alter or claim to fix upstream Haskell itself.

For [#4](https://github.com/kjanat/shellcheck-rs/issues/4), SC9002 addresses the
signal-only cleanup-trap pattern. General resource-lifetime analysis remains
outside this check's scope.

## Trap expansion timing (SC2064)

Early expansion of a plain variable in a double-quoted trap action no longer
warns when its assignments precede the trap and no later writes are visible.
This includes a container engine selected by an earlier `if` and a container ID
captured before installing cleanup. Command substitutions and complex parameter
expansions in the action still warn.

The exemption is conservative: functions, loop-local traps, additional trap
registrations, source/eval, unresolved variable commands and variable-writing
builtins retain the warning. Resolvable variable commands must have only literal,
non-mutating command alternatives. Shell-maintained values such as `RANDOM`,
`SECONDS`, `PWD` and `REPLY` are not treated as stable. This is static analysis of
the visible script, not a guarantee about an externally customized shell environment.

SC2162 remains enabled for bare `read`, including discarded input: a trailing
backslash continues onto another line and changes how much input is consumed.
