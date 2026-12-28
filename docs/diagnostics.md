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
subshell ends. `kill -0` only asks whether a process lives, and is no cleanup either.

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
cleans up. So does one that calls a function of the script with such a command in
it, whatever its name, or with a call to another one that has. When the script replaces
the function for good by one that does nothing, as in `finish() { :; }`, it does not
count. The check does not look at a later command that removes the trap.

A trap that also names ERR, or RETURN inside a function, is left alone: bash runs it
when a command fails or the function returns, so it is not signal-only. EXIT still
covers more. An `exit` inside the function skips a RETURN trap. An ERR trap does not run
at a normal end or at `exit 1`, nor for a command that fails in a function without
`set -E`. Outside a function a RETURN trap only runs when a sourced file ends, so it
does not count. Nor does one that a subshell in a function sets: bash does not run it
when the subshell ends or when the function returns.

A subshell is `( )`, a command or process substitution, a part of a pipeline, a
background command or a coprocess. With `shopt -s lastpipe` the last part of a
pipeline is none, unless `set -m` is on or the option comes later in the script. An EXIT trap in a subshell covers nothing outside it. An EXIT trap
covers the signal traps in the pipelines, background commands, coprocesses and
process substitutions below it. `( )` and `$( )` need an EXIT trap of their own.

```sh
trap 'rm -f "$tmp"' EXIT
{ trap 'rm -f "$tmp"; exit 1' INT; work; } | tee log  # covered
(trap 'rm -f "$tmp"; exit 1' INT; work)               # warns
```

A function runs in the shell that calls it: an EXIT trap of the shell or function
that defines it covers a signal trap set inside it. An EXIT trap set inside a
function covers the shell or function that calls it, as in
`init() { trap 'rm -f "$tmp"' EXIT; }; init`. Without a call it covers nothing outside.

The check does not prove that registration executes, remains installed, or
releases a resource. Arbitrary helper names in a signal trap, dynamically assembled
actions, and resources without any cleanup trap remain outside its coverage.
[PARITY-NOTES](../PARITY-NOTES.md) lists its known limits. Suppress SC9002 when
signal-only cleanup is intentional.

## SC9003

An error for a bash script that ShellCheck's grammar accepts and bash refuses:

| Script              | What bash does                                                       |
| ------------------- | -------------------------------------------------------------------- |
| `git[ "$a"`         | Reads an array index from `git[` to the end of the script, and stops |
| `a=(1 [b)`          | The same, from bash 4.0 on                                           |
| `a=(1 (2 3))`       | Refuses the assignment, and goes on with the next line               |
| `a \| then b`       | Stops at a keyword that can't start a command                        |
| `[[ $a -xz $b ]]`   | Stops at an operator it does not know, and at `-a` and `-o`          |
| `time \|\| a`       | Stops at an operator after a `time` without a command                |
| `coproc f() { a; }` | Stops at the `(`: a coprocess can't define a function                |

The error stands at the text that bash refuses. Where another error covers the same text, such as
SC2108 for `-a`, only that error appears. `ParsedScript::syntax_error` returns the refusal as data.

[`validity/specs/SC9003.toml`](../validity/specs/SC9003.toml) runs one script of each kind in every
shell of the [validity matrix](validity.md). bash 4.0 to 5.3 refuse all of them. bash 3.2 accepts
`a=(1 [b)`.

The check reads scripts for bash only. It skips backticks and the text of a here document, which bash
parses when the command runs. It also skips the text of `${ ..; }`, which bash 5.2 reads as a
parameter expansion. In a plain word the first `}` ends that text, unless it is quoted, as in `'}'`,
`"}"` and `\}`, or belongs to an expansion inside, as in `${b}`. What follows that `}` is checked as
commands, so `echo ${ { a; } | then b; }` gets SC9003.

Bash also reads the rest as text, and the check gives nothing, where the `${ ..; }` stands in

- double quotes: `echo "${ { a; } | then b; }"`,
- arithmetic: `$(( .. ))`, `(( .. ))`, `$[ .. ]` and the three expressions of `for (( .. ))`,
- another expansion: `${x:-${ { a; } | then b; }}`,
- the index of an array: `x[${ { a; } | then b; }]=1`, but not after `declare` or another command,
- an argument of `let` in quotes: `let "x = ${ { a; } | then b; }"`,
- a group of a regular expression or an extended glob: `[[ a =~ (${ { a; } | then b; }) ]]`.

A `$(..)` in any of these is checked, except in a group outside double quotes. Commands start again
in it: `echo "$(echo ${ { a; } | then b; })"` gets SC9003. The same goes for `<(..)` and `>(..)`,
except in arithmetic, where they are text.

The check misses a `${ ..; }` in arithmetic that itself stands in the text of another `${ ..; }`.
Bash reads no arithmetic in that text, and refuses `${ (( x = (${ { a; } | then b; }) )); }`.

The check reports nothing when it can't tell how bash reads the text. `a[ # $(b | then) ]` is an
example: the parser reads a comment, and bash reads a command substitution in an array index. It also
reports nothing below a place where the parser took the text for something else than bash does, such as
a no-break space before a command (SC1018) or `if[` (SC1069).

## SC9004

An error for an assignment in `$(( ))`, `(( ))` or an array index to something that is no variable:

```sh
echo "$((a % 2 = 0))"    # SC9004 at the `=`: use == to compare
echo "$((a ? 1 : b = 2))"
```

The shell stops there when it reads the expression. An operand with an expansion can still give a
name, so `$n = 2` and `x$n = 2` are left alone, and `2$n = 2` is not.

The shells differ. ksh93 and bosh read `a ? 1 : b = 2` as `a ? 1 : (b = 2)`, and the others as
`(a ? 1 : b) = 2`. zsh, mksh, oksh, loksh, yash and posh take `(a) = 2`. The check follows the dialect
of the script.

## SC9005

An error for text behind the name in `${ }` that no shell can expand, such as `${a b}`, `${a!}`,
`${1 b}` and `${a;b}`. The shell stops with "bad substitution" when it gets there. ShellCheck reads
these as an expansion of `a`.

`${a.b}` is a variable of ksh93, so a ksh script gets no error for it.

## SC9006

A warning for an index in an index, in an arithmetic expression where the shell also expands something:

```sh
echo "$((a[b[0]] + ${1:-0}))"    # SC9006 at `b[0]`: write a[$((b[0]))]
echo "$((a[b[0]] + 1))"          # nothing is expanded here
[[ a[b[0]] -gt 1 ]]              # SC9006, with or without an expansion
```

The script is valid. Bash 5.2 to 5.3.2 stops at it with "invalid arithmetic operator", because it puts
backslashes before the brackets of `b[0]` and doesn't take them out again. Patch 3 of bash 5.3 fixes that.
Bash 4.0 to 5.1 has no such error. `a[$((b[0]))]` works in all of them. Where `b[0]` is not set, it reads 0,
and `a[${b[0]}]` stops at the empty index. With `set -u`, both stop there.

The shell reads `$((b[0]))` before the rest of the expression, so also in `$((0 && a[$((b[0]))]))`. Where that
matters, as with `set -u` or `b[i++]`, use an `if` around it.

The check is for bash scripts. It leaves `let`, `${a[b[0]]}` and associative arrays alone, which work.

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
busybox: `zsh`, `osh`, `brush`, `mksh`, `oksh`, `loksh`, `yash`, `posh`, `bosh`,
`freebsd-sh` and `netbsd-sh`. No SC1071 or SC1008 is reported for them.

Every check and the parser ask what that shell itself does. Each answer comes from a
run in every version that `validity/matrix.toml` pins, and is that of the newest one
where they differ. `echo a | read -r x; echo "$x"` gets SC2031 in bash, brush, mksh,
oksh, loksh, dash, busybox, yash and posh, and not in ksh, zsh, osh and bosh, which
print `a`. `f() echo hi` is a syntax error in bash and valid in dash.

```sh
rshellcheck --shell zsh script.zsh
```

Which codes a shell gets comes from `validity/outcomes.toml` too, where each diagnostic
is run in the real shell at each pinned version. `cargo validity rules` writes
them to `crates/rshellcheck-core/src/shells/recorded_outcomes.rs`, one entry per code,
dialect, version and outcome. A code applies to a dialect when the table has no
entry for it, or when any version records `reproduces`; it is dropped when every
version records `absent`. Other outcomes carry no weight. The matrix runs each
shell with its default options. A script that runs `setopt`, `unsetopt`,
`emulate`, `eval`, `.`, `source`, `alias`, or `set` with an option flag keeps every code, also
behind a zsh precommand modifier such as `builtin`. So does a script whose
shebang passes the interpreter an option flag, as in `#!/bin/zsh -y` or
`#!/usr/bin/env -S zsh -y` (also `-Szsh -y`), or a zsh script that assigns to the special
`options` array. A zsh script with `options[shwordsplit]=on` keeps
SC2086. Writes to zsh's `functions`, `aliases`, `galiases`, `saliases` or their
`dis_` variants also keep every code: their values can define commands that change options.
Zsh `autoload` and its function-attribute equivalents (`functions -u`/`-U`,
or `typeset`, `declare` and `readonly` with `-f` and `-u`/`-U`) also keep every
code. Plain `functions`/`typeset` listings and ordinary variable attributes do not trigger this guard.
GNU `env -S` quoting, escapes and comments are decoded when identifying the
interpreter and checking its flags. Dynamic expansions or unsupported `env` arguments keep every code.
Keeping every code has one exception. Such a zsh script gets none of SC3001 to SC3099 but SC3040,
because options of zsh change what these are about.
A text that `env` can't split, such as `-S 'zsh` with its open quote, names no interpreter and gets
SC1008. So does `-S '' zsh`: `env` splits it, and then looks for a program with an empty name. A
program that comes from a variable, as in `-S ${SHELL}`, is unknown and
gets no SC1008.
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
