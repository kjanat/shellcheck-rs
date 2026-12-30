# Rust port development

This repository ships Rust, with Go, Python and JavaScript WASM bindings.
Haskell reference source is fetched into an ignored cache; do not vendor it.

- Build: `cargo build --release --locked`.
- Unit tests: `cargo test --workspace --locked --lib --bins`.
- Behavior snapshots: `cargo conformance-snapshot` (offline, no oracle).
- Formatting: `kprint fmt`; lint: `cargo lint`.
- Oracle: `tools/oracle.sh` (requires GHC, Cabal and gh).
- Conformance: `cargo conformance-gate` and `cargo conformance-fuzz`.
- Both tools on real scripts: `tools/real-scripts.sh`, then `cargo conformance-real`.
- Typed syntax errors against bash: `cargo conformance-syntax`.

See UPSTREAM.md for the exact upstream revision, frozen corpus provenance and
intentional SC2164 difference. Keep rust/snapshot.txt unchanged unless behavior
changes are intentional. Preserve Rust regression tests when updating upstream.

## Source map

Ported Rust files name the ShellCheck module they come from. This prints the
current map:

```sh
rg --max-count 1 '^//! .*ShellCheck\.' crates
```

Ported functions mostly have the Haskell name in snake_case, so you can search
for it. The map only shows where code is today. [Layout](#layout) says where it
belongs.

## Layout

The checker is `crates/rshellcheck-core/src`. Each folder answers one question.
Put new code where it belongs here.

```text
shells/              What can each shell do?
  feature.rs           everything that shells differ in, as the enum `Feature`
  shell.rs             the trait `Shell`: what each shell answers
  bash.rs, zsh.rs, …   one file per shell, with its features and its behavior
  dialect.rs           the names of the shells, and the choice by name
  validity.rs          what the recorded runs of each shell showed

script/              What does the script say?
  tree.rs              the parsed script
  parser/              text to tree
  literals.rs          the text of a word
  commands.rs          a command's name, options and arguments
  which_shell.rs       the shell that the script is for
  editor_config.rs     the directives in an EditorConfig file

facts/               What is true about this script?
  command_effects.rs   the variables that a command sets or reads
  expansions.rs        what is inside `${..}`
  words.rs             what a word can become: wildcards, quotes and splitting
  variables.rs         where each variable is set and used
  compared_values.rs   whether a value can equal two constants, one after the other
  one_sided_variables.rs  the variables that are only set, or only read
  prefix_assignments.rs  what `x=1` in front of a command comes too late for
  quotes_in_values.rs  the variables with quotes in their value
  scopes.rs            what is left of a variable after a subshell or function
  places.rs            what a command or word is in, and whether it always runs
  redirections.rs      where a command reads its input and writes its output
  numbers.rs           what is a number, and which kind
  positional_parameters.rs  which functions use `$1`, `$2`, ..
  functions_and_aliases.rs  which ones there are, and what uses them too early
  subshells_with_tests.rs  the subshells that hold only tests
  returned_status.rs   whether a function returns the status of a command
  unread_status.rs     the commands whose status nobody reads
  control_flow.rs      which code runs after which
  data_flow.rs         what is in each variable when that code runs
  arrays.rs            which variables are arrays, and where one is used as text
  assignment_targets.rs  what an assignment in an arithmetic expression can set
  set_and_shopt.rs     the options that the script sets
  errexit.rs           where `set -e` does nothing
  traps.rs             what a `trap` sets, and what changes before it runs
  cleanup_traps.rs     which traps clean up, and when
  context.rs           all of the above for one script, for the checks

checks/              What is wrong with it?
  quoting/  variables/  conditions/  commands/  loops/
  pipes/  functions/  arithmetic/  portability/
  finding.rs           a finding and its fix
  registry.rs          all checks, in the order in which they run
  optional.rs          the checks that a user can turn on

report/              How do we tell the user?
  places.rs            where a finding is in the script
  turned_off.rs        the findings that a directive or an option turns off
  codes_per_shell.rs   the findings that say nothing about this shell
  syntax_errors.rs     how a syntax error reads
  order.rs             the order of the findings
```

Three kinds of files stay next to the folders: the public types that all folders
use (`interface.rs`), the function that runs the steps in order (`checker.rs`), and tools that
know nothing about shell scripts, such as the hasher.

### Rules

1. A folder uses only itself, the folders above it in this list and the files
   next to the folders.
2. A check decides and reports. It never works out a fact itself: it asks
   `facts/`. If the fact is missing, add it there.
3. Each fact has one place. Search for it before you write a function. If two
   places answer the same question, remove one.
4. A file in `checks/` holds one problem and is named after it, such as
   `quoting/unquoted_variable.rs`. Checks on one command share a file, such as
   `commands/find.rs`. The codes stand at the top and the tests at the bottom.
5. No file is named `common`, `lib`, `utils`, `data` or `extensions`. The crate's
   own `lib.rs` is the only exception.
6. Code that only serves the comparison with ShellCheck is in
   `crates/conformance`. Where it needs a part of a check, `checks/conformance.rs`
   exports that part behind the feature `conformance`, which is off by default.

### Shells

- Only `shells/` names a shell. Other code never asks `shell == Ksh`. Message
  texts and tests may name one.
- What a shell **has** is data: the enum `Feature` names each feature, and the
  shell says for each one whether it has it, and since or until which version.
  Anything that someone could want to compare between shells is a feature, so that
  one loop can compare them all.
- What a shell **does** in its own way is a method of the trait `Shell`. zsh reads
  `${(U)name}` in other steps than bash, so each has its own `read_expansion`.
  Shells that take the same steps call the same function.
- A method hides what it does. If it reads something that only some shells have,
  that is a feature too.
- No function has a branch per shell. If one grows them, make it a method.
- Every shell answers for every feature and every method. Neither has a default, so that a
  new one doesn't compile until each shell has an answer.
- A shell has one implementation for all its versions. What differs between them
  is in a struct of its own in the file of that shell, which says since or until
  which version something holds. There is no `Bash52` next to a `Bash53`.
- One `match` turns the name of a shell into its implementation. There is no
  second one.
- A shell can start from the answers of a related one and list what differs. Do
  that only if both were run.
- Handle a difference once, as early as possible. `facts/places.rs` knows that
  bash runs the `read` of `echo a | read x` in a subshell and ksh doesn't. A check
  only asks whether a command runs in a subshell.

## Tests

- Each upstream `prop_` becomes a `#[test] fn prop_<sameCamelName>()` in the
  `tests` module of the file holding the check. Keep upstream numbering.
- Rust-only regressions use a descriptive snake_case name in the same module.
- A deviation class carries two negative tests: a shifted
  span and an unrelated extra finding both break the sanction.

## Documents

| File                                   | Holds                                                                                           |
| -------------------------------------- | ----------------------------------------------------------------------------------------------- |
| `UPSTREAM.md`                          | Pinned upstream revision, commit table of each imported change, corpus provenance.              |
| `PARITY-NOTES.md`                      | Upstream oddities, reproduced on purpose or not, and every deliberate difference with evidence. |
| `docs/diagnostics.md`                  | Every SC9xxx code: trigger, message, how to enable.                                             |
| `docs/validity.md`                     | Validity matrix design: cells, specs, outcomes, gate, images, automation.                       |
| `validity/sources.toml`                | Hand-written: per shell, how to fetch and which versions. `cargo validity pin` resolves it.     |
| `validity/`                            | Generated `matrix.toml`, `outcomes.toml`, `REPORT.md`; hand-written `specs/SC<code>.toml`.      |
| `rust/snapshot.txt`                    | Frozen behaviour over `rust/conformance-corpus.json`.                                           |
| `rust/PERF.md`                         | Benchmark method and numbers.                                                                   |
| `CHANGELOG.md`                         | User-facing release notes.                                                                      |
| `crates/conformance/src/deviations.rs` | Module header states the fail-closed rule and the three-part procedure.                         |

Rules:

- The PARITY-NOTES header lists every class id in `deviations/classes.rs`. Adding a
  class updates the header and adds a section.
- A port bug gets a GitHub issue.
- A snapshot change ships in the same commit as the behaviour change, with
  one sentence in the commit body naming the codes that moved.
- Haskell source stays in `.cache/`. Never vendor it.

## Divergence policy

Correct output comes first. We follow ShellCheck for its ideas and to stay up to
date with its changes. We don't copy its mistakes.

- A false alarm, a missed bug or a refused valid script is a bug here too, also
  when ShellCheck has it. Run the script in the shell to find out who is right.
- Record the difference as a deviation class, so that the comparison
  still finds the ones nobody meant to make.
- Where both are right, keep ShellCheck's codes, messages, spans and order.

Dialects: upstream's set (sh, bash, dash, ksh, busybox) is the floor. The
port covers every shell the validity matrix runs: zsh native and
`emulate sh`, mksh, oksh, loksh, yash, posh, bosh, FreeBSD sh, NetBSD sh,
osh, brush, tcsh. A rule about a dialect is proven by executing it in that
shell at each version, with upstream as reference only for the floor. Added
dialects and their codes are ours and documented in `docs/diagnostics.md`.

A deviation class is a predicate, never a list of scripts.

## Adding a sanctioned deviation

1. Add a `Deviation` const in `deviations/classes.rs`, and a predicate in the file
   under `deviations/` for that subject. The predicate
   checks that all remaining findings equal the oracle's and fails closed
   when evidence is missing.
2. Add the two negative tests.
3. Add a port regression test pinning the better behaviour.
4. Add the PARITY-NOTES section with verbatim oracle output and shell
   behaviour, and list the id in the header.
5. Run `cargo conformance-gate` and `cargo conformance-fuzz`. Zero divergences.

## Syncing upstream

1. Move the pin in `UPSTREAM.md`, `tools/oracle.json` and
   `crates/rshellcheck/upstream.json`, and add one table row per imported
   commit. Record the new counts in `PINNED` in
   `crates/conformance/src/corpus.rs` and in `UPSTREAM.md`: the gate stops on
   a tree that gives others, and prints them.
2. Port each commit with its `prop_` tests.
3. Rebuild the oracle with `tools/oracle.sh`.
4. Run `cargo conformance-snapshot`, review the diff, commit it with the port.
5. Run `cargo conformance-gate` and `cargo conformance-fuzz`.
6. Preserve every Rust-only regression test and the SC2164 correction.

## Issues

Tracking issues in kjanat/shellcheck-rs carry checkbox lists. Each box names
one deliverable with a commit or upstream link once done.

- #3 tracks parser and conformance findings and the upstream reports still
  unfiled: the `\U110000` crash, the `exit ""` crash, and `! # comment`.
- #4 holds the zed-editor comparison. The SC2064 variable-flow refinement
  from it shipped as the `stable-trap-variables` deviation class.
- An upstream pull request we intend to port gets one issue here, labelled
  `conformance`, holding the PR link, the Rust locations it touches and the
  re-pin plan. Close it when the port lands with the moved pin.

Rules:

- `gh issue view --comments` prints only the comments when stdout is a pipe.
  Zero comments prints nothing. Read the body with `gh issue view <n>` and
  the comments with `gh api repos/{owner}/{repo}/issues/<n>/comments`.
  Never run `gh` under `script`.
- A commit that completes a box edits the issue in the same working session:
  tick the box, link the commit.
- An upstream report, once filed, gets its link in the issue and in the
  matching PARITY-NOTES entry.
- Close an issue only after reading it in full and confirming every box.
- Issue bodies carry only what the reader needs. Status headers carry a date.

## Gates before "done"

```sh
kprint fmt
cargo lint
cargo test --workspace --locked --lib --bins
cargo conformance-snapshot
```

Gate and fuzz run when the oracle is built. Report their result verbatim.
