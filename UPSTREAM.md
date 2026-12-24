# Upstream source baseline

The upstream source baseline and oracle are pinned to
[koalaman/shellcheck@5e068a5](https://github.com/koalaman/shellcheck/commit/5e068a5700cfc7e21db525029ec393626d36fbd4)
(2026-12-02), the ShellCheck
[v0.12.0](https://github.com/koalaman/shellcheck/releases/tag/v0.12.0) release.
rshellcheck's own version number is independent of the upstream version;
`rshellcheck --version` prints both, the upstream one from `tools/oracle.json`.

The December sync reviews [all changes after 919d37c](https://github.com/koalaman/shellcheck/compare/919d37c4d77a7ce16cfc76ebdd781dd6e8081fa5...v0.12.0):
72 ordinary commits and 43 merge commits. The 50 behavioral commits listed
below are implemented in Rust with their `prop_` tests. The frozen snapshot was
regenerated against the unchanged 4,067 inputs: 205 rows changed. The oracle
gate covers 2,251 upstream properties and 24 optional-check examples: 2,274
agree, none diverge, and one has the sanctioned added-dialect difference.
`cargo conformance-fuzz` reports `2000 inputs checked, 0 distinct
divergences`. The full property extractor skips 324 properties without a
replayable script.

| Commit                                                                                                                                                                                                                                                                         | Upstream behavioral change                                                                                                                                                                                                                    |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [8ef590a8](https://github.com/koalaman/shellcheck/commit/8ef590a8), [2d323d4f](https://github.com/koalaman/shellcheck/commit/2d323d4f), [400706c3](https://github.com/koalaman/shellcheck/commit/400706c3)                                                                     | `--extended-analysis`, the rc key and the directive take `full`, `local` or `none`; `true` is `full` and `false` is `none`. `local` runs the dataflow analysis per file and leaves sourced files out of the control flow graph.               |
| [800bf091](https://github.com/koalaman/shellcheck/commit/800bf091)                                                                                                                                                                                                             | An unknown key in a shellcheckrc file gives SC1107 at its position in that file.                                                                                                                                                              |
| [5220b883](https://github.com/koalaman/shellcheck/commit/5220b883), [0cdd52c8](https://github.com/koalaman/shellcheck/commit/0cdd52c8)                                                                                                                                         | `--enable` with an unknown check name prints `Unrecognized optional checks: NAME` and exits 4.                                                                                                                                                |
| [0c4fc32a](https://github.com/koalaman/shellcheck/commit/0c4fc32a)                                                                                                                                                                                                             | A shellcheckrc file that exists and cannot be read makes the run exit 2.                                                                                                                                                                      |
| [d0ea54b8](https://github.com/koalaman/shellcheck/commit/d0ea54b8)                                                                                                                                                                                                             | `--shell` accepts the dialect names `sh`, `bash`, `dash`, `ksh` and `busybox`; interpreter names such as `ash` or `ksh93` print `Unknown shell: NAME` and exit 4.                                                                             |
| [733f7c06](https://github.com/koalaman/shellcheck/commit/733f7c06), [071cc91b](https://github.com/koalaman/shellcheck/commit/071cc91b), [ed21bc53](https://github.com/koalaman/shellcheck/commit/ed21bc53)                                                                     | An escaped or quoted `!` in `[ ]` is a negation, and the left operand before a binary operator: `[ \! -e foo ]` negates, `[ '!' = "$x" ]` compares.                                                                                           |
| [24604cb6](https://github.com/koalaman/shellcheck/commit/24604cb6), [91ba752b](https://github.com/koalaman/shellcheck/commit/91ba752b)                                                                                                                                         | SC1072 for an invalid `disable=` value names the value.                                                                                                                                                                                       |
| [6031a67d](https://github.com/koalaman/shellcheck/commit/6031a67d)                                                                                                                                                                                                             | In ksh, `\|&` ends a command as a coprocess separator.                                                                                                                                                                                        |
| [33f73e21](https://github.com/koalaman/shellcheck/commit/33f73e21), [cd4b07db](https://github.com/koalaman/shellcheck/commit/cd4b07db)                                                                                                                                         | A leading `# /path` comment, or `#  !` with no path after it, is a comment and no shebang. The malformed-shebang warnings for `# /path` remain.                                                                                               |
| [30bb1760](https://github.com/koalaman/shellcheck/commit/30bb1760)                                                                                                                                                                                                             | The `builtin` look-ahead runs only for `builtin`, so nested command substitutions parse in linear time.                                                                                                                                       |
| [4ca1377c](https://github.com/koalaman/shellcheck/commit/4ca1377c)                                                                                                                                                                                                             | `checkExpansionWithRedirection` accepts any last pipeline element, so `x=$(coproc foo)` and `x=$(. ./lib.sh)` no longer crash.                                                                                                                |
| [566b2953](https://github.com/koalaman/shellcheck/commit/566b2953), [618c36a9](https://github.com/koalaman/shellcheck/commit/618c36a9)                                                                                                                                         | The CFG records the exit code of built-in handlers (`printf`, `read`, `declare` and others) under the id of the simple command.                                                                                                               |
| [75ebc729](https://github.com/koalaman/shellcheck/commit/75ebc729), [d8d72516](https://github.com/koalaman/shellcheck/commit/d8d72516), [d52cd8ba](https://github.com/koalaman/shellcheck/commit/d52cd8ba)                                                                     | The CFG tracks `readonly`, `declare -r`, `typeset -r` and `local -r`. SC2064 is silent for a variable that is readonly on every path to the `trap`.                                                                                           |
| [e1e1267a](https://github.com/koalaman/shellcheck/commit/e1e1267a), [d0cab099](https://github.com/koalaman/shellcheck/commit/d0cab099), [862be9c8](https://github.com/koalaman/shellcheck/commit/862be9c8)                                                                     | The case CFG lets the last clause fall through when its pattern fails, so SC2317 accepts code after a catch-all followed by `;;&` and a non-default final clause. The CFG canonicalizer is fixed.                                             |
| [bc5cded2](https://github.com/koalaman/shellcheck/commit/bc5cded2), [396c7440](https://github.com/koalaman/shellcheck/commit/396c7440)                                                                                                                                         | SC2319 and SC2320 are silent when `$?` is assigned to a variable. SC2320 is silent for `echo` or `printf` with a redirection.                                                                                                                 |
| [b5ffafce](https://github.com/koalaman/shellcheck/commit/b5ffafce), [a7398dae](https://github.com/koalaman/shellcheck/commit/a7398dae)                                                                                                                                         | `compgen -V NAME` assigns the array `NAME`.                                                                                                                                                                                                   |
| [9329e4d0](https://github.com/koalaman/shellcheck/commit/9329e4d0)                                                                                                                                                                                                             | SC2218 requires every definition of the function to follow the call.                                                                                                                                                                          |
| [ed6cc9be](https://github.com/koalaman/shellcheck/commit/ed6cc9be)                                                                                                                                                                                                             | SC2016 treats `yq` like `jq`.                                                                                                                                                                                                                 |
| [3e245fff](https://github.com/koalaman/shellcheck/commit/3e245fff)                                                                                                                                                                                                             | SC2147 checks `PATH=` arguments of `export`, `declare`, `typeset` and `local`.                                                                                                                                                                |
| [524be670](https://github.com/koalaman/shellcheck/commit/524be670)                                                                                                                                                                                                             | SC2145 ignores line continuations after a quoted array.                                                                                                                                                                                       |
| [ac96bd31](https://github.com/koalaman/shellcheck/commit/ac96bd31), [421481ee](https://github.com/koalaman/shellcheck/commit/421481ee), [f98c5280](https://github.com/koalaman/shellcheck/commit/f98c5280)                                                                     | SC2164 is silent for the statement before a closing bare `return`, `exit`, `return $?` or `exit $?` in a function body.                                                                                                                       |
| [c1a2a87e](https://github.com/koalaman/shellcheck/commit/c1a2a87e), [779c539b](https://github.com/koalaman/shellcheck/commit/779c539b), [e42df6bd](https://github.com/koalaman/shellcheck/commit/e42df6bd)                                                                     | `set -o NAME` and `shopt -s NAME` enable only the named option; `set +o` and `shopt -u` disable it.                                                                                                                                           |
| [9d22e98d](https://github.com/koalaman/shellcheck/commit/9d22e98d), [f4f835c6](https://github.com/koalaman/shellcheck/commit/f4f835c6)                                                                                                                                         | Haskell renames and `tail` to `drop 1`, with identical output.                                                                                                                                                                                |
| [ac89b24c](https://github.com/koalaman/shellcheck/commit/ac89b24c), [54cd891f](https://github.com/koalaman/shellcheck/commit/54cd891f), [306549c8](https://github.com/koalaman/shellcheck/commit/306549c8), [f34a872a](https://github.com/koalaman/shellcheck/commit/f34a872a) | SC2114 and SC2115 resolve `.` and `..` in the path, also across glob segments, and warn on `rm` of a system directory glob without `-r`.                                                                                                      |
| [c4da0ec1](https://github.com/koalaman/shellcheck/commit/c4da0ec1)                                                                                                                                                                                                             | SC2185 accepts `find -files0-from FILE` as a starting point.                                                                                                                                                                                  |
| [cf65d794](https://github.com/koalaman/shellcheck/commit/cf65d794), [25f0a99c](https://github.com/koalaman/shellcheck/commit/25f0a99c)                                                                                                                                         | `exit` and `return` with a status outside 0-255 give SC3426 in sh, SC2339 for a negative value in dash and busybox, SC2340 for a wrapping `exit` and SC2341 for a wrapping `return`. SC2152 and SC2242 remain for a value that is no integer. |
| [f84ab9b9](https://github.com/koalaman/shellcheck/commit/f84ab9b9)                                                                                                                                                                                                             | SC2337 for `grep -m` or `-L` fires only under errexit or in a condition.                                                                                                                                                                      |

The port's SC2164 function-tail rule stays stricter than upstream's. Upstream
exempts a `cd` anywhere inside the last statement of a function body, or inside
the statement before a closing `return` or `exit`; the port exempts it only when
the status of the `cd` reaches the end of the function. `PARITY-NOTES.md`
compares both on the same scripts.

Upstream v0.12.0 crashes on `exit ""` in every dialect and on `return ""` in
sh, bash and busybox. The port reports SC2242 and SC2152 there
(`PARITY-NOTES.md` item 10).

The remaining 22 ordinary commits are documentation and Haskell build updates:

- Four manpage commits,
  [koalaman/shellcheck@8962d00](https://github.com/koalaman/shellcheck/commit/8962d003d537c70534844e936f2eb42bd1692f55),
  [koalaman/shellcheck@4318daa](https://github.com/koalaman/shellcheck/commit/4318daa9bedc8fffaa6581235369c0c823514a66),
  [koalaman/shellcheck@3205634](https://github.com/koalaman/shellcheck/commit/32056346d0b034d8d6a44bf841c4a0f2659c181c) and
  [koalaman/shellcheck@c21eeb5](https://github.com/koalaman/shellcheck/commit/c21eeb541eff22aae512a09d738c0a23554f1bc7),
  document the default shellcheckrc paths, the `source-path` directive behind
  `--source-path`, every `--format=json1` field and `-C` for diff output.
  [koalaman/shellcheck@5e068a5](https://github.com/koalaman/shellcheck/commit/5e068a5700cfc7e21db525029ec393626d36fbd4)
  is the v0.12.0 release: version 0.12.0 in the Cabal file and the
  CHANGELOG, and the 2026 copyright in the manpage. `shellcheck.1.md` carries
  these changes and the `--extended-analysis=full/local/none` text of
  [koalaman/shellcheck@8ef590a](https://github.com/koalaman/shellcheck/commit/8ef590a822538051c03de1d17eb455e7f4cc8b52) and
  [koalaman/shellcheck@2d323d4](https://github.com/koalaman/shellcheck/commit/2d323d4f75887c21176f209e62c725649e1ab6b7).
- [koalaman/shellcheck@7de9817](https://github.com/koalaman/shellcheck/commit/7de9817ffe6c06e7e02b11007b3c96d344586669)
  corrects two README gallery lines that no longer warn.
- [koalaman/shellcheck@12ac0a2](https://github.com/koalaman/shellcheck/commit/12ac0a27be0a02e5ada356e379923d93878a1173)
  updates upstream's CHANGELOG; `CHANGELOG.md` here carries the
  port's own entry.
- Fifteen commits change the Haskell build: new Linux x86_64, aarch64
  (Ubuntu 26.04, GHC 9.14.1), armv6hf (cross-compiled), riscv64, Windows
  (GNU ld) and Darwin builder images, cross-compilers in perf mode,
  `cabal.project` replacing `CABALOPTS`, fewer build options, a `directory`
  version bound, the Snapcraft build and builder documentation. The Rust build
  and release workflow stay as they are.

The November 2 sync reviews [all changes after c36c85a](https://github.com/koalaman/shellcheck/compare/c36c85a05ed3a1560e31bf7d89db040f84ef4556...919d37c4d77a7ce16cfc76ebdd781dd6e8081fa5):
24 ordinary commits and 21 merge commits. The behavioral changes listed below
are implemented in Rust, including Bats variable-flow and control-flow handling.
The frozen snapshot was regenerated against the unchanged 4,067 inputs: four
rows changed, and the subsequent snapshot check reported zero drift. The verified
oracle gate covers 2,102 upstream properties and 24 optional-check examples:
2,125 agree, none diverge, and one has the sanctioned added-dialect difference.
A focused comparison of all 44 newly added properties and the 24 optional-check
examples also passes without deviations. The full property extractor skips 292
properties without a replayable script; these results do not establish parity
for arbitrary inputs.

| Commit                                                                                                                                                                                                     | Upstream behavioral change                                                                                                                                                                                                                                                                                                                                   |
| ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| [c868fcbc](https://github.com/koalaman/shellcheck/commit/c868fcbc)                                                                                                                                         | SC2030/SC2031: analyze function bodies independently of preceding subshell assignments and do not attribute function assignments to their enclosing definition-time subshell. Preserve effects of subshells inside functions. Plain `export`/`declare` assignments do not read the previous value; append assignments still do.                              |
| [612e8a9f](https://github.com/koalaman/shellcheck/commit/612e8a9f)                                                                                                                                         | SC2218: Bats tests may call functions defined later outside tests, including in setup helpers. Calls at top level or before a definition within the same test still warn.                                                                                                                                                                                    |
| [2af55458](https://github.com/koalaman/shellcheck/commit/2af55458)                                                                                                                                         | SC2016: recognize single-quoted shell scripts passed through wrappers to a shell with a `-c` option, including combined flags and shell paths. Only the script argument is exempt.                                                                                                                                                                           |
| [2be06cc7](https://github.com/koalaman/shellcheck/commit/2be06cc7)                                                                                                                                         | Bats `run` sets `status`, `output`, and `lines`, plus `stderr` and `stderr_lines` with `--separate-stderr`. These implicit assignments and those attributed to `@test` are exempt from SC2034; explicit assignments remain checked. Remove globally predefined stderr variables and pretend Bats references, affecting SC2154 and subshell analysis as well. |
| [7a43730f](https://github.com/koalaman/shellcheck/commit/7a43730f)                                                                                                                                         | SC2312: treat `command \|\| echo ...` as deliberate return-status handling, including inside command substitutions passed to `eval`.                                                                                                                                                                                                                         |
| [f4d10519](https://github.com/koalaman/shellcheck/commit/f4d10519), [9ac74744](https://github.com/koalaman/shellcheck/commit/9ac74744), [32442c3a](https://github.com/koalaman/shellcheck/commit/32442c3a) | Optional-check descriptions gain diagnostic IDs; `--list-optional` prints `id:` and `wiki:` fields. Examples cover both SC2310/SC2311 and SC2243/SC2244; upstream tests verify the exact advertised codes.                                                                                                                                                   |
| [83ad2576](https://github.com/koalaman/shellcheck/commit/83ad2576)                                                                                                                                         | SC2236/SC2237: diagnose unnecessary `-n`/`-z` negation in `test ! ...` and `! test ...` commands.                                                                                                                                                                                                                                                            |
| [5f51b960](https://github.com/koalaman/shellcheck/commit/5f51b960), [776ed08f](https://github.com/koalaman/shellcheck/commit/776ed08f)                                                                     | SC2114: expand protected system directories (`/opt`, `/proc`, `/root`, `/run`, `/sbin`, `/srv`, `/sys`, and additional `/usr` directories) and recognize glob arguments such as `rm -rf /boot/*`.                                                                                                                                                            |

The remaining 13 ordinary commits are documentation and infrastructure updates:

- Seven manpage commits document `--help`, the default of three wiki links,
  `--norc` skipping both `.shellcheckrc` and `.editorconfig` and overriding
  `--rcfile`, half-open disable ranges, the GCC diagnostic suffix, the current
  bashism-disable range, and a duplicated-word correction. These changes are
  incorporated into `shellcheck.1.md`.
- Four README commits add upstream's mise installation instructions and Linux
  riscv64 binary link, and remove the obsolete Apple Silicon binary caveat.
  These describe upstream distribution, so they do not replace this port's
  installation instructions.
- The two builder Dockerfiles receive a comment typo correction, and distro
  tests move into a GitHub Actions workflow. These upstream Haskell build
  changes do not alter the Rust build or release workflow.

The October 15 integration imports the changes after [koalaman/shellcheck@98deabe](https://github.com/koalaman/shellcheck/commit/98deabe126a26861fb02aa2b431eaf31e39e6abe): one ordinary
commit and its merge commit.

| Commit                                                             | Change                                                                                       |
| ------------------------------------------------------------------ | -------------------------------------------------------------------------------------------- |
| [814a2d24](https://github.com/koalaman/shellcheck/commit/814a2d24) | SC2292 fix adds no `]` when the test was closed with `]]`; `T_Condition` records the closer. |

The October 11 integration imports the changes after [koalaman/shellcheck@6dce0df](https://github.com/koalaman/shellcheck/commit/6dce0df7c535dd7157af8bd98d2f0ad302148bf5): nine ordinary
commits and three merge commits. The Rust SC2164 function-tail correction is preserved. The oracle now uses
pristine upstream source, so it does not contain that local correction.

| Commit                                                             | Change                                                                           |
| ------------------------------------------------------------------ | -------------------------------------------------------------------------------- |
| [d260dd9c](https://github.com/koalaman/shellcheck/commit/d260dd9c) | Fix SC2016 false positives in sed address blocks; ported to Rust.                |
| [e8a68fac](https://github.com/koalaman/shellcheck/commit/e8a68fac) | Add SC2218 coverage for command substitutions after return; also tested in Rust. |
| [b7918ab3](https://github.com/koalaman/shellcheck/commit/b7918ab3) | Require fgl 5.8.1.1 or newer.                                                    |
| [e4e02750](https://github.com/koalaman/shellcheck/commit/e4e02750) | Update Stack to lts-22.6.                                                        |
| [db4cd9b2](https://github.com/koalaman/shellcheck/commit/db4cd9b2) | Document recently added upstream features.                                       |
| [facfe1d1](https://github.com/koalaman/shellcheck/commit/facfe1d1) | Rename Haskell SetE helpers to Errexit; Rust keeps its existing public names.    |
| [2ed8c311](https://github.com/koalaman/shellcheck/commit/2ed8c311) | Share long/short option detection; Rust uses a shared helper too.                |
| [2d5cc896](https://github.com/koalaman/shellcheck/commit/2d5cc896) | Suppress SC2034 when allexport is mentioned anywhere; ported to Rust.            |
| [bd642d27](https://github.com/koalaman/shellcheck/commit/bd642d27) | Update distro tests and Arch Cabal configuration.                                |

The allexport check follows upstream's whole-script approximation, including
short flags and shebang options. It does not track where the option is enabled
or disabled at runtime.

## Oracle and snapshot corpus

`tools/oracle.json` pins the external oracle source, and
`crates/rshellcheck/upstream.json` carries the same pin into the published
`rshellcheck` package. A conformance test fails when the two differ. Run `tools/oracle.sh`
with GHC, Cabal and `gh` installed to fetch and build it. The helper refuses a
modified or differently pinned checkout, and records the source revision and
binary SHA-256. `--verify-only` checks that record without rebuilding.
No Haskell compiler is installed by the ordinary project mise configuration.

`rust/conformance-corpus.json` preserves the 2,067 extracted scripts and skipped
property metadata from this repository at [kjanat/shellcheck-rs@c488d7f](https://github.com/kjanat/shellcheck-rs/commit/c488d7fb9c25aa008c2799651efa0d00fcce7e41), before source removal.
It includes nine local SC2164 regressions alongside upstream properties. This
keeps all 4,067 snapshot inputs unchanged and lets snapshots run offline with
Rust alone. Source paths and line numbers in this corpus refer to that historical
revision, not files in the current checkout.

The gate and fuzz aliases explicitly extract their corpus from the pristine
upstream checkout. Rust unit tests and the frozen snapshots retain coverage for
the intentional SC2164 difference; the upstream oracle remains unmodified.
To inspect or export a newly pinned corpus, use:

```sh
cargo run --release -p conformance -- extract --repo .cache/upstream-shellcheck --corpus-output /tmp/upstream-corpus.json
```

Review corpus and snapshot changes together when updating the pin. Do not replace
the frozen corpus blindly: doing so also changes the generated fuzz seeds.
