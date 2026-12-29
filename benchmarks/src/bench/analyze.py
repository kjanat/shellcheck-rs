"""Turn a run.json from bench/measure.py into statistics, a Markdown report and plots.

For every scenario and candidate:
  n, mean, standard deviation, coefficient of variation, median, MAD, min/max,
  5th/95th percentile, 95% bootstrap confidence intervals (BCa, 10 000
  resamples) for the mean and the median, peak RSS (per candidate, see below).

For every candidate against the baseline (and every other pair):
  speed-up = baseline time / candidate time, compared round by round, with a 95%
  interval and a p-value; Cliff's delta with its conventional magnitude label;
  Hedges' g.
  p-values are Holm-adjusted across every comparison in the report so scanning
  many scenarios does not manufacture significance.

The runs of one round share the state of the machine, so they are not
independent: four runs in a slow moment say "slow" once, not four times. A test
over all runs would call such a moment a difference. So every round gives one
number, the ratio of the two medians (or means) of that round. A paired t-test
on the logarithms of these ratios, with rounds - 1 degrees of freedom, gives the
p-value and the interval; their geometric mean is the speed-up. Both candidates
ran next to each other in a round, so what slows a whole round cancels out.
This needs two rounds, and more rounds help more than more runs per round.

A comparison only earns a "faster"/"slower" verdict when the Holm-adjusted p of
the medians is below 0.05 *and* the interval of the speed-up excludes 1.
Everything else is "no significant difference" at this number of rounds, and
the interval says how much could hide there.

The bootstrap intervals of a single candidate do take its runs as independent.
They describe the recorded runs, and no verdict uses them.

Quality flags per candidate x scenario: CV above 10 %, more than 5 % Tukey
outliers, drift across rounds (Kruskal-Wallis p < 0.01 and the round medians
more than 5 % apart: the machine changed while measuring), fewer than 20
samples, a single round (no comparison), output differing from the baseline
(not comparable), or excluded by the pre-check.

Peak RSS comes from hyperfine's `memory_usage_byte`, which is the cumulative
RUSAGE_CHILDREN maximum of the hyperfine process: with several commands in one
hyperfine invocation each later command reports at least the maximum of every
command before it. bench/measure.py therefore runs one hyperfine process per
candidate and the numbers are then per candidate (`config.memory_isolated`).
Results written by the older runner (several commands per process) are repaired
here: per candidate, the minimum of the per-round medians and the isolated
pre-check peak (see `peak_rss`).

    analyze [results-dir]         (default: newest under .bench/results)
Writes report.md, summary.json and plots/<scenario>.png next to run.json.
The bootstrap is seeded from run.json, so a rerun on the same run.json writes the same report.
"""

import argparse
import math
import platform
import re
import sys
import warnings
from dataclasses import dataclass
from importlib import metadata
from pathlib import Path
from typing import Literal

import numpy as np
import numpy.typing as npt
from scipy import stats

from bench.candidates import STATE
from bench.schema import (
    CandidateSummary,
    Comparison,
    Config,
    Descriptives,
    HyperfineExport,
    Precheck,
    Round,
    Run,
    Samples,
    Summary,
    Verdict,
)

warnings.filterwarnings("ignore", category=RuntimeWarning)
warnings.filterwarnings("ignore", category=stats.DegenerateDataWarning)

HERE = Path(__file__).resolve().parent
BENCH = STATE

ALPHA = 0.05
RESAMPLES = 10_000
CV_LIMIT = 0.10
OUTLIER_LIMIT = 0.05
DRIFT_P = 0.01
DRIFT_SPREAD = (
    0.05  # round medians must also differ by more than this to be worth a flag
)
MIN_N = 20

type FloatArray = npt.NDArray[np.float64]
type Stat = Literal["mean", "median"]


# --- statistics ---------------------------------------------------------------


def reduce(stat: Stat, x: FloatArray, axis: int = -1) -> FloatArray:
    return np.mean(x, axis=axis) if stat == "mean" else np.median(x, axis=axis)


def ci(
    x: FloatArray, stat: Stat, rng: np.random.Generator, resamples: int
) -> tuple[float, float]:
    if len(x) < 2 or np.ptp(x) == 0:
        v = float(reduce(stat, x))
        return v, v

    def f(v: FloatArray, axis: int = -1) -> FloatArray:
        return reduce(stat, v, axis)

    def interval(method: Literal["BCa", "percentile"]) -> tuple[float, float]:
        res = stats.bootstrap(
            (x,),
            f,
            n_resamples=resamples,
            batch=64,
            confidence_level=1 - ALPHA,
            method=method,
            rng=rng,
            vectorized=True,
        )
        lo, hi = res.confidence_interval
        return float(lo), float(hi)

    lo, hi = interval("percentile" if len(x) == 2 else "BCa")
    # scipy returns a NaN BCa interval (DegenerateDataWarning) and does not raise.
    if math.isnan(lo) or math.isnan(hi):
        return interval("percentile")
    return lo, hi


def by_round(
    a: list[FloatArray], b: list[FloatArray], stat: Stat
) -> tuple[float, tuple[float, float], float]:
    """statistic(a)/statistic(b) over two or more rounds, its 95% interval and its
    p-value. a[i] and b[i] hold the runs of the same round. One ratio per round
    enters a t-test, because the runs of one round are not independent."""
    logs = np.log([
        float(reduce(stat, x)) / float(reduce(stat, y))
        for x, y in zip(a, b, strict=True)
    ])
    ratio = math.exp(float(np.mean(logs)))
    if np.ptp(logs) == 0:
        return ratio, (ratio, ratio), 1.0 if ratio == 1 else 0.0
    res = stats.ttest_1samp(logs, 0.0)
    lo, hi = res.confidence_interval(1 - ALPHA)
    return ratio, (math.exp(float(lo)), math.exp(float(hi))), float(res.pvalue)


def describe(
    e: Samples, rss: tuple[float, str], rng: np.random.Generator, resamples: int
) -> Descriptives:
    x = np.asarray(e.times, dtype=np.float64)
    q1 = float(np.percentile(x, 25))
    q3 = float(np.percentile(x, 75))
    iqr = q3 - q1
    outliers = int(np.sum((x < q1 - 1.5 * iqr) | (x > q3 + 1.5 * iqr)))
    mean = float(np.mean(x))
    sd = float(np.std(x, ddof=1)) if len(x) > 1 else 0.0
    drift_p, drift_spread = drift(e.rounds)
    return Descriptives(
        n=len(x),
        mean=mean,
        sd=sd,
        cv=sd / mean if mean else 0.0,
        sem=sd / math.sqrt(len(x)) if len(x) else 0.0,
        median=float(np.median(x)),
        mad=float(stats.median_abs_deviation(x, scale="normal")) if len(x) > 1 else 0.0,
        min=float(np.min(x)),
        max=float(np.max(x)),
        p5=float(np.percentile(x, 5)),
        p95=float(np.percentile(x, 95)),
        ci_mean=ci(x, "mean", rng, resamples),
        ci_median=ci(x, "median", rng, resamples),
        outliers=outliers,
        outlier_frac=outliers / len(x) if len(x) else 0.0,
        peak_rss_median=rss[0],
        peak_rss_source=rss[1],
        exit_codes=sorted(set(e.exit_codes), key=lambda c: (c is None, c or 0)),
        drift_p=drift_p,
        drift_spread=drift_spread,
    )


def cliffs_delta(a: FloatArray, b: FloatArray) -> float:
    # P(a > b) - P(a < b), via the Mann-Whitney U statistic.
    u = float(stats.mannwhitneyu(a, b, alternative="two-sided").statistic)
    return 2 * u / (len(a) * len(b)) - 1


def cliff_label(d: float) -> str:
    d = abs(d)
    return (
        "negligible"
        if d < 0.147
        else "small"
        if d < 0.33
        else "medium"
        if d < 0.474
        else "large"
    )


def hedges_g(a: FloatArray, b: FloatArray) -> float:
    na, nb = len(a), len(b)
    if na < 2 or nb < 2:
        return 0.0
    pooled = math.sqrt(
        ((na - 1) * float(np.var(a, ddof=1)) + (nb - 1) * float(np.var(b, ddof=1)))
        / (na + nb - 2)
    )
    if pooled == 0:
        return 0.0
    g = (float(np.mean(a)) - float(np.mean(b))) / pooled
    j = 1 - 3 / (4 * (na + nb) - 9)
    return g * j


@dataclass(frozen=True)
class Pair:
    scenario: str
    candidate: str
    reference: str
    speedup_mean: float
    speedup_mean_ci: tuple[float, float]
    speedup_median: float
    speedup_median_ci: tuple[float, float]
    diff_mean: float
    round_p: float
    cliffs_delta: float
    hedges_g: float


def compare(
    scenario: str,
    candidate: str,
    reference: str,
    a_samples: Samples,
    b_samples: Samples,
) -> Pair | None:
    """a = candidate, b = baseline. speedup > 1 means a is faster. None when they
    share fewer than two rounds: one round cannot tell noise from a difference."""
    a = np.asarray(a_samples.times, dtype=np.float64)
    b = np.asarray(b_samples.times, dtype=np.float64)
    theirs = {r.round: r.times for r in b_samples.rounds if r.times}
    rounds = [
        (
            np.asarray(theirs[r.round], dtype=np.float64),
            np.asarray(r.times, dtype=np.float64),
        )
        for r in a_samples.rounds
        if r.times and r.round in theirs
    ]
    if len(rounds) < 2:
        return None
    b_rounds, a_rounds = [r[0] for r in rounds], [r[1] for r in rounds]
    mean, mean_ci, _ = by_round(b_rounds, a_rounds, "mean")
    median, median_ci, p = by_round(b_rounds, a_rounds, "median")
    return Pair(
        scenario=scenario,
        candidate=candidate,
        reference=reference,
        speedup_mean=mean,
        speedup_mean_ci=mean_ci,
        speedup_median=median,
        speedup_median_ci=median_ci,
        diff_mean=float(np.mean(a)) - float(np.mean(b)),
        round_p=p,
        cliffs_delta=cliffs_delta(a, b),
        hedges_g=hedges_g(a, b),
    )


def holm(pvalues: list[float]) -> list[float]:
    m = len(pvalues)
    order = sorted(range(m), key=lambda i: pvalues[i])
    adjusted = [0.0] * m
    running = 0.0
    for rank, i in enumerate(order):
        running = max(running, (m - rank) * pvalues[i])
        adjusted[i] = min(1.0, running)
    return adjusted


def drift(rounds: list[Round]) -> tuple[float | None, float]:
    """Kruskal-Wallis p across rounds and the spread of the round medians
    (max - min, relative to the overall median)."""
    groups = [
        np.asarray(r.times, dtype=np.float64) for r in rounds if len(r.times) >= 2
    ]
    if len(groups) < 2 or np.ptp(np.concatenate(groups)) == 0:
        return None, 0.0
    medians = [float(np.median(g)) for g in groups]
    typical = float(np.median(np.concatenate(groups)))
    if not typical:
        return None, 0.0
    spread = (max(medians) - min(medians)) / typical
    try:
        return float(stats.kruskal(*groups).pvalue), spread
    except ValueError:
        return None, spread


# --- peak RSS -----------------------------------------------------------------


def legacy_round_medians(results: Path | None, scenario: str, name: str) -> list[float]:
    """Per-round median `memory_usage_byte` of `name`, read from the old-style raw
    exports raw/roundNN-<scenario>.json (all candidates of a round in one file)."""
    raw = results / "raw" if results else None
    if raw is None or not raw.is_dir():
        return []
    pat = re.compile(rf"round\d+-{re.escape(scenario)}\.json")
    out: list[float] = []
    for f in sorted(raw.iterdir()):
        if not pat.fullmatch(f.name):
            continue
        try:
            data = HyperfineExport.model_validate_json(f.read_text())
        except OSError, ValueError:
            continue
        for res in data.results:
            if res.command == name and res.memory_usage_byte:
                out.append(float(np.median(res.memory_usage_byte)))
    return out


def peak_rss(
    entry: Samples,
    pre: Precheck,
    config: Config,
    results: Path | None = None,
    scenario: str = "",
    name: str = "",
) -> tuple[float, str]:
    """Peak RSS in bytes for one candidate x scenario, and where the number came from.

    hyperfine's memory_usage_byte is the RUSAGE_CHILDREN maximum of the hyperfine
    *process*, so it is only per candidate when each candidate had its own process
    (run.json config.memory_isolated, written by the current bench/measure.py).

    Older runs put every candidate of a round into one process; there a candidate's
    value is >= the true peak of everything that ran before it and is right only
    when it ran first. The cumulative values are upper bounds of the truth, so the
    best estimate is the smallest evidence: the minimum over rounds of the per-round
    median, and the pre-check's peak (one isolated wait4/rusage run), whichever is
    lower. Without any per-round data the pre-check value is used on its own.
    """
    pre_rss = float(pre.peak_rss_bytes)
    if config.memory_isolated:
        if entry.memory_bytes:
            return float(
                np.median(entry.memory_bytes)
            ), "per-candidate hyperfine process"
        return pre_rss, "pre-check (no hyperfine memory data)"
    per_round = [
        float(np.median(r.memory_bytes)) for r in entry.rounds if r.memory_bytes
    ]
    if not per_round:
        per_round = legacy_round_medians(results, scenario, name)
    if per_round:
        return min([
            *per_round,
            pre_rss,
        ]), "legacy cumulative hyperfine memory: min of pre-check and per-round medians"
    return pre_rss, "pre-check (legacy run, hyperfine memory is cumulative)"


# --- report -------------------------------------------------------------------


def fmt_p(p: float) -> str:
    if p < 1e-4:
        return "<0.0001"
    return f"{p:.4f}"


def verdict(
    p: Pair, round_p_adj: float, flags_a: list[str], flags_b: list[str]
) -> tuple[Verdict, str]:
    lo, hi = p.speedup_median_ci
    blocked = [
        f
        for f in flags_a + flags_b
        if f.startswith(("not comparable", "excluded", "timed once"))
    ]
    if blocked:
        return "n/a", blocked[0]
    if round_p_adj < ALPHA and (lo > 1 or hi < 1):
        if p.speedup_median > 1:
            return "faster", f"{(1 - 1 / p.speedup_median) * 100:.0f}% less time"
        return "slower", f"{(1 / p.speedup_median - 1) * 100:.0f}% more time"
    if lo <= 1 <= hi:
        return (
            "no significant difference",
            f"speed-up interval {lo:.2f}× to {hi:.2f}× includes 1",
        )
    return (
        "no significant difference",
        f"Holm-adjusted p over rounds = {round_p_adj:.3g} ≥ {ALPHA}",
    )


class Args(argparse.Namespace):
    results: Path | None = None
    plots: bool = False


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(
        description=(__doc__ or "").split("\n\n")[0],
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    _ = ap.add_argument("results", nargs="?", type=Path)
    _ = ap.add_argument("--plots", action="store_true")
    args = ap.parse_args(argv, namespace=Args())

    results = args.results
    if results is None:
        runs = (
            sorted(p for p in (BENCH / "results").glob("*/run.json"))
            if (BENCH / "results").exists()
            else []
        )
        if not runs:
            sys.exit(
                "bench: no results under .bench/results; run `mise -E bench exec -- bench run --plan .bench/plan.json` first"
            )
        results = runs[-1].parent
    analyze(results, plots=args.plots, resamples=RESAMPLES)


def analyze(results: Path, plots: bool, resamples: int) -> None:
    run = Run.model_validate_json((results / "run.json").read_text())
    rng = np.random.default_rng(run.config.seed)

    baseline = run.baseline
    names = [c.name for c in run.candidates]
    samples = run.samples
    pre = run.precheck

    # Per candidate x scenario descriptives and flags.
    desc: dict[str, dict[str, Descriptives | None]] = {}
    flags: dict[str, dict[str, list[str]]] = {}
    for s in run.scenarios:
        desc[s], flags[s] = {}, {}
        for n in names:
            e = samples[s][n]
            p = pre[s][n]
            fl: list[str] = []
            if e.stop_reason:
                fl.append(f"excluded: {e.stop_reason}")
            elif p.status == "slow":
                fl.append(f"timed once: {p.reason}")
            elif p.status != "ok":
                fl.append(f"excluded: {p.reason}")
            elif p.parity == "differs":
                fl.append(
                    f"not comparable: output differs from {baseline} ({p.diff_lines if p.diff_lines is not None else '?'} lines)"
                )
            if e.n and (set(e.exit_codes) - {p.exit}):
                fl.append("not comparable: exit status changed during timing")
            if e.n and p.parity == "unknown":
                fl.append("not comparable: output agreement is unknown")
            d: Descriptives | None = None
            if e.n and any(not math.isfinite(value) or value <= 0 for value in e.times):
                fl.append("not comparable: nonpositive or nonfinite wall-clock samples")
            elif e.n and not e.stop_reason:
                d = describe(
                    e, peak_rss(e, p, run.config, results, s, n), rng, resamples
                )
                if d.cv > CV_LIMIT:
                    fl.append(f"noisy: CV {d.cv * 100:.1f}%")
                if d.outlier_frac > OUTLIER_LIMIT:
                    fl.append(f"{d.outliers} outliers ({d.outlier_frac * 100:.0f}%)")
                if (
                    d.drift_p is not None
                    and d.drift_p < DRIFT_P
                    and d.drift_spread > DRIFT_SPREAD
                ):
                    fl.append(
                        f"drift between rounds: round medians spread {d.drift_spread * 100:.0f}% (Kruskal-Wallis p={fmt_p(d.drift_p)})"
                    )
                if d.n < MIN_N:
                    fl.append(f"only {d.n} samples")
                if len(e.rounds) < 2:
                    fl.append("only 1 round: a comparison needs two")
            desc[s][n] = d
            flags[s][n] = fl

    # Pairwise comparisons, then Holm across the whole report.
    raw: list[Pair] = []
    for s in run.scenarios:
        for i, a in enumerate(names):
            for b in names[i + 1 :]:
                if not (desc[s][a] and desc[s][b]):
                    continue
                # Orient every pair as (candidate, baseline) when the baseline is involved.
                cand, ref = (b, a) if a == baseline else (a, b)
                pair = compare(s, cand, ref, samples[s][cand], samples[s][ref])
                if pair:
                    raw.append(pair)
    adjusted = holm([p.round_p for p in raw])
    pairs: list[Comparison] = []
    for p, p_adj in zip(raw, adjusted, strict=True):
        v, detail = verdict(
            p, p_adj, flags[p.scenario][p.candidate], flags[p.scenario][p.reference]
        )
        pairs.append(
            Comparison(
                speedup_mean=p.speedup_mean,
                speedup_mean_ci=p.speedup_mean_ci,
                speedup_median=p.speedup_median,
                speedup_median_ci=p.speedup_median_ci,
                diff_mean=p.diff_mean,
                round_p=p.round_p,
                cliffs_delta=p.cliffs_delta,
                hedges_g=p.hedges_g,
                scenario=p.scenario,
                candidate=p.candidate,
                reference=p.reference,
                round_p_adj=p_adj,
                verdict=v,
                verdict_detail=detail,
            )
        )

    summary = Summary(
        results_dir=".",
        created=run.created,
        python=platform.python_version(),
        packages={
            name: metadata.version(name) for name in ("numpy", "pydantic", "scipy")
        },
        baseline=baseline,
        alpha=ALPHA,
        resamples=resamples,
        candidates={
            c.name: CandidateSummary.model_validate(c, from_attributes=True)
            for c in run.candidates
        },
        descriptives=desc,
        flags=flags,
        comparisons=pairs,
        environment=run.environment,
        config=run.config,
        corpus=run.corpus,
    )
    _ = (results / "summary.json").write_text(summary.model_dump_json(indent=1) + "\n")
    from bench.report import render

    plot_paths: dict[str, str] = {}
    if plots:
        from bench.plots import make_plots

        plot_paths = make_plots(results, run, names)
    report = render(run, summary, plot_paths)
    _ = (results / "report.md").write_text(report)
    print(report)
    print(
        f"\n(written to {results / 'report.md'} and {results / 'summary.json'})",
        file=sys.stderr,
    )


if __name__ == "__main__":
    main()
