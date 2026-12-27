# ShellCheck benchmark

Compare upstream ShellCheck with the handwritten Rust port and the GHC Core → Rust implementation. Measure output agreement, runtime, and peak memory on identical workloads, with uncertainty estimates and a compact report showing where to investigate next.

| Candidate          | Source                                                                |
| ------------------ | --------------------------------------------------------------------- |
| `upstream-release` | `koalaman/shellcheck` release binary selected by `mise.bench.toml`    |
| `upstream-head`    | `koalaman/shellcheck` default branch HEAD, built with Cabal; baseline |
| `rshellcheck`      | `master` branch, package `rshellcheck`                                |
| `h2r`              | `h2r-compiler` branch                                                 |

Requires Linux, [mise](https://mise.jdx.dev), git, and GNU time (`/usr/bin/time`). For cold upstream-head and h2r builds, install GHC's system dependencies (`libgmp-dev libnuma-dev zlib1g-dev pkg-config` on Debian/Ubuntu). The first h2r preparation can take several hours.

Run these commands from the repository root. The dedicated `bench` mise environment and Python package do not add a lockfile or change the root Python workspace. Candidate checkouts still honor their own existing toolchain locks.

Preparation resolves the upstream default branch once per run. When its HEAD is the commit of the release tag matching `upstream-release`, the plan drops `upstream-head` and `upstream-release` becomes the baseline. The plan, `run.json` and the report state which case applied, with the commits.

```sh
mise -E bench install
mise -E bench run bench
```

## Work independently

```sh
mise -E bench run bench -- prepare                           # resolve exact revisions; reuse or build
mise -E bench run bench -- corpus --out .bench/corpus         # generate repeatable workloads
mise -E bench run bench:run                                  # measure prepared binaries; no compilation
mise -E bench run bench -- report .bench/results/<run>        # report from recorded samples; no compilation
```

`bench` composes those stages. `mise -E bench run bench` invokes the same command. Each stage has `--help`. `bench prepare` writes the resolved plan to `.bench/plan.json`; `bench:run` uses that plan for candidate identities, baseline and notes. To use another plan, pass `mise -E bench run bench:run -- --plan path/to/plan.json`.

For a focused run:

```sh
mise -E bench run bench:run -- --scenarios startup,small --rounds 5 --runs 10 --warmup 3 --pin 2
```

Prepare an already-built binary or a local checkout:

```sh
mise -E bench run bench -- prepare --binary h2r=/path/to/rshellcheck
mise -E bench run bench -- prepare --candidates h2r --source h2r=ports/h2r
mise -E bench run bench -- prepare --verify
```

Explicit local binaries are labelled as supplied binaries. A local checkout records its revision, modified state, and source fingerprint. Preparation leaves that checkout's changes intact. Supply `--binary` and `--source` together when you can attest that the binary was built from that source. Paths and candidate names are defined in `src/bench/candidates.toml`.

## Read the report

The report starts with correctness failures, reliable runtime priorities, and observed memory costs. Its table shows each workload's output agreement, median time, runtime ratio with a 95% interval, peak RSS, memory ratio, and measurement status.

Both ratios are **candidate ÷ upstream**: `2×` means twice the cost; `0.5×` means half. Output differences have links to diffs and earn no speed verdict. Noisy, drifting, or undersampled timings request another measurement. A single over-budget pre-check run is labelled separately, without a confidence interval.

CI publishes its summary after uploading `bench-results`. Evidence links use that artifact's download URL and show the file path to open after extracting the ZIP. The bundled `report.md` keeps relative links for local reading; candidate and source revisions link directly to GitHub.

If a candidate exceeds its batch budget during repeated timing, the remaining candidates and workloads continue. Its completed raw samples remain available, and its report uses the initial full sweep as a single observation with the timeout reason, without a confidence interval or winner badge. Incomplete Hyperfine exports are kept as `.incomplete` files.

Workloads cover startup, small/medium/large scripts, JSON formatting, and a batch of 120 files. They are generated from a fixed seed and checked against their checksums before timing. The default command makes them again when the generator or the seed changed; `bench run` uses the corpus as it is. These are controlled workloads; their results do not establish performance on every real script.

## Omarchy: real shell workloads

CI also runs [Omarchy](https://github.com/omacom/omarchy) at the exact commit in [corpora.toml](src/bench/corpora.toml). The pinned snapshot contains **1,228 shell files and 119,468 lines**. Separate workloads cover runtime commands, installation scripts, migrations, tests, other shell files, the largest command, and the whole corpus in GCC and JSON formats. Test scripts are analyzed as source files; none of the Omarchy scripts are executed.

```sh
mise -E bench run bench -- corpus --omarchy --out .bench/corpus
mise -E bench run bench:run -- --scenarios omarchy-commands,omarchy-installation,omarchy-migrations
mise -E bench run bench -- report .bench/results/<run>
```

Use `mise -E bench run bench -- --omarchy` to compose preparation, corpus import, measurement, and reporting. An existing clean checkout at the pinned commit can supply the inputs with `bench corpus --omarchy --omarchy-source /path/to/omarchy --out .bench/corpus`; otherwise the importer uses `gh repo clone` and caches the checkout under `.bench/corpora/`. Authentication follows the normal `gh` configuration; CI supplies its read-only token.

Selection includes tracked shell extensions and shell shebangs, even without execute permission, plus the explicit Bash setup, UWSM, mkinitcpio, and Limine source patterns in `corpora.toml`. Readline `inputrc`, symlinks, and other languages are excluded. Every selected file gets a checksum. Reports show the source commit as a hyperlink, workload purpose, exact file and line counts, output diffs, and observed winners qualified by measurement status. Glob expansion uses the recorded input inventory, so unrelated files cannot enter a timed batch.

Routine CI runs **five shuffled rounds of four timed runs, with one warm-up per round**. Pull requests repeat only workload/candidate pairs whose initial sweep takes at most **five seconds**; manual runs default to **thirty seconds**. Upstream and the handwritten Rust port check every workload, including complete GCC and JSON sweeps of all 1,228 Omarchy files. Expensive completed workloads retain their timing, RSS, output, and diffs as single observations, without confidence intervals. Twenty samples remain available for cheaper workloads; noise and drift flags still qualify their results.

**h2r has a total measurement budget of 10 minutes**, including initial checks, warm-ups and timed samples across all workloads. Its complete Omarchy GCC sweep runs first, before overlapping groups can consume the budget. Every later process gets only the remaining allowance; reaching the cap kills the process group and skips subsequent h2r work. Reports show budget-limited and skipped rows explicitly. If the full sweep itself reaches the cap, coverage is incomplete; no successful sweep or output agreement is claimed. Other candidates continue. Compilation and cache restoration remain separate. `--h2r-budget-seconds` defaults to 600 locally, and CI explicitly sets 600.

Local defaults retain five rounds, ten timed runs, and three warm-ups, with sampling budgets of **60 seconds** for Omarchy and **15 seconds** for synthetic workloads. `--max-run-seconds` overrides all workload budgets; workflow inputs allow an explicitly larger benchmark. Initial output/RSS sweeps have a separate hard timeout: 20 minutes when Omarchy workloads are selected, or 10 minutes for synthetic-only runs; `--timeout` overrides that limit. The corpus is not part of a candidate's identity; CI caches the pinned Omarchy source separately.

The previous CI run spent **25 minutes** on h2r's initial checks alone. With the total h2r cap and routine sampling policy, its recorded timings predict the measurement stage to be shorter, but do not establish a runtime for the current workflow. Uncached h2r compilation adds its separate build time.

Every candidate runs on the same inputs, in shuffled rounds, under its own hyperfine process so peak RSS belongs to that candidate. Complete statistics and quality flags stay in `summary.json`.

### How a verdict is made

Runs of the same round share the state of the machine. Four runs in a slow moment say "slow" once, not four times, so a test over all runs finds differences that are only noise. The comparison therefore counts rounds, not runs:

1. Each round gives one ratio: the candidate's median time in that round, divided by the baseline's. Both ran next to each other, so what slows the whole round cancels out.
2. A paired t-test on the logarithms of these ratios, with one degree of freedom less than there are rounds, gives the 95% interval and the p-value. The time ratio in the table is their geometric mean. It can differ a little from the ratio of the two medians in the table, which cover all rounds.
3. "Faster" and "slower" need an interval that excludes 1 and a p-value below 0.05 after Holm's correction for all comparisons in the report.

A comparison needs at least two rounds. To find smaller differences, add rounds: more runs per round help much less. The test assumes that rounds are independent of each other. The intervals of a single candidate in `summary.json` describe its recorded runs only; no verdict uses them.

Preparation, builds, workloads, and runs live under ignored `.bench/`. Each completed run contains:

```text
run.json       immutable samples, settings, environment, and candidate identities
summary.json   derived statistics and quality flags
report.md      compact comparison and investigation priorities
raw/           hyperfine exports
precheck/      outputs, errors, and diffs; the judge's verdicts (*.judge.json)
               and its standard error (*.judge.stderr)
```

A `*.judge.json` file is there only when the judge ended by itself with one verdict for every file. In every other case its whole output is in `*.judge.stderr`.

An output directory belongs to one run. A second run that wants the same `--out` stops with an error, also while the first is still busy. Runs on the same corpus wait for each other, so with one corpus the error comes only after the first run has ended. After an interrupted run you can use the directory again: the next run first removes the raw and pre-check files of the old one. A timeout, Ctrl-C or an error also stops every process that the run started, and removes its temporary files.

`bench report` regenerates the report and statistics from `run.json`. For timing plots, use `uv run --no-project --with-editable "./benchmarks[plots]" bench report <run> --plots`. Archive a complete run under `benchmarks/results/`. The historical `2026-09-28-local` archive has no raw `run.json` and remains a historical snapshot.

## Expensive builds and caching

Preparation resolves refs once and builds the exact revision. Completed binaries and manifests are cached by source identity, platform/ABI, locked toolchain, and preparation recipe. A valid binary cache hit skips compilation. Changing report code or workloads does not invalidate builds of candidates from another repository or branch.

The source identity covers the commit and every file of the checkout. This benchmark lives in the same repository as `rshellcheck`, so a new commit here gives that candidate a new identity, even when the commit only touches `benchmarks/`. The build is then repeated, mostly from the cached layers. That costs some time, but it can never reuse a binary that belongs to other sources.

Tool versions come from the candidate's lockfile, with the harness mise environment supplying unlocked tools (upstream ShellCheck and the handwritten port have no lockfile). `upstream-release` is the mise-installed release binary and needs no build. A `build = "cabal"` candidate builds `<package>:exe:<binary>` with Cabal in the candidate's build directory and publishes the executable Cabal lists. Builds use two Cargo workers by default. Prepared binaries have content-addressed paths, so preparing a new revision preserves binaries referenced by earlier runs.

Candidate tools install with `mise install --locked` so setup preserves the recorded lockfile. Builds execute with explicit version pins outside locked mode, and toolchain hooks skip unrelated task auto-installs. Preparation checks source identity after toolchain setup, dependency preparation, and compilation; failures identify changed paths and publish no binary.

Compatible intermediate Cargo, h2r extraction, and Cabal state survives between builds at stable paths. Changed inputs may invalidate an entire extraction stage; restoring a cache does not guarantee a cheap rebuild. Failed builds retain their intermediate state and publish no completed binary.

On pull requests that touch benchmark or relevant Rust inputs, CI compares the base and merge revisions with the same benchmark suite from the workflow checkout. Dispatch Bench manually for the full upstream/Rust/h2r comparison. CI resolves candidates, prepares them in separate jobs, and measures all three together on one runner. It caches finished binaries separately from compatible build layers and dependency downloads, and preserves partial build state when failure handling can finish. A new commit supersedes the previous benchmark for the same PR.

The results go into one comment on the pull request. A new run first marks the numbers in it as old, and a run that fails takes them out. `.github/scripts/bench-comment.sh` and `bench-comment.jq` write the comment. CI runs them from the base branch, so a change of them shows in comments only after its merge. `tests/test_comment.py` runs them before that. They know the format versions of `run.json` and `summary.json`, and for any other version the comment is only a link to the run.

## Development

```sh
uv run --directory benchmarks --no-project --with-editable . python -m unittest discover -s tests -v
uv run --directory benchmarks --no-project --with-editable . --with ruff ruff check src tests
uv run --directory benchmarks --no-project --with-editable . --with ty ty check
mise -E bench run bench:selftest
kprint check
```

See [the architecture decisions](docs/design.md) for artifact contracts and cache boundaries.
