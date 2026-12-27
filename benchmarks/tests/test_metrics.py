import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import numpy as np

from bench.analyze import Summary, analyze
from bench.measure import TimedRoundTimeout, classify, main, run_guarded
from bench.schema import (
    CorpusManifest,
    HyperfineExport,
    HyperfineResult,
    Round,
    Run,
    Samples,
)
from tests.test_memory import SELFTEST_ORDERS, _synthetic_run


class MetricsTests(unittest.TestCase):
    def test_later_batch_timeout_preserves_samples_and_finishes_other_workloads(self):
        fixture, _ = _synthetic_run(True, SELFTEST_ORDERS)
        scenarios = fixture.scenarios | {"after": fixture.scenarios["medium"]}
        checks = fixture.precheck | {"after": fixture.precheck["medium"]}
        calls: list[tuple[str, str]] = []

        def timed(_tool, _cwd, export, _warmup, runs, name, _cmd, _timeout, **_limits):
            calls.append((export.name, name))
            if export.name == "round02-medium-upstream.json":
                raise TimedRoundTimeout(
                    "upstream: timed round exceeded its 790s execution budget"
                )
            return HyperfineResult(
                command=name,
                mean=0.01,
                user=0.0,
                system=0.0,
                times=[0.01] * runs,
                memory_usage_byte=[100] * runs,
                exit_codes=[checks["medium"][name].exit] * runs,
            )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "corpus.json").write_text(
                CorpusManifest(
                    generator="fixture", seed=1, sha256="fixture", files={}
                ).model_dump_json()
            )
            with (
                patch(
                    "bench.measure.load_candidates",
                    return_value=(fixture.candidates, fixture.baseline, []),
                ),
                patch("bench.measure.load_scenarios", return_value=scenarios),
                patch("bench.measure.environment", return_value=fixture.environment),
                patch("bench.measure.precheck", return_value=checks),
                patch("bench.measure.hyperfine_one", side_effect=timed),
                contextlib.redirect_stdout(io.StringIO()),
                contextlib.redirect_stderr(io.StringIO()),
            ):
                out = main([
                    "--corpus",
                    str(root),
                    "--out",
                    str(root / "result"),
                    "--rounds",
                    "3",
                    "--runs",
                    "10",
                    "--warmup",
                    "0",
                ])
            run = Run.model_validate_json((out / "run.json").read_text())
        stopped = run.samples["medium"]["upstream"]
        self.assertEqual(stopped.n, 10)
        self.assertEqual(len(stopped.rounds), 1)
        self.assertIn("round 2", stopped.stop_reason or "")
        self.assertEqual(run.precheck["medium"]["upstream"].status, "ok")
        self.assertEqual(
            run.precheck["medium"]["upstream"].wall_s,
            fixture.precheck["medium"]["upstream"].wall_s,
        )
        self.assertNotIn(("round03-medium-upstream.json", "upstream"), calls)
        self.assertEqual(run.samples["after"]["upstream"].n, 30)
        self.assertEqual(run.samples["medium"]["rshellcheck"].n, 30)
        summary, report = self.analyze_run(run)
        self.assertIsNone(summary.descriptives["medium"]["upstream"])
        self.assertFalse(
            any(
                pair.scenario == "medium" and pair.reference == "upstream"
                for pair in summary.comparisons
            )
        )
        row = next(
            line for line in report.splitlines() if line.startswith("| upstream |")
        )
        self.assertTrue(
            row.endswith(
                "| sampling stopped in round 2: upstream: timed round exceeded its 790s execution budget |"
            ),
            row,
        )
        self.assertNotIn("🏆", row)

    def test_hyperfine_export_versions_preserve_units_samples_and_exit_status(self):
        legacy = HyperfineExport.model_validate({
            "results": [
                {
                    "command": "fixture",
                    "mean": 2.0,
                    "user": 0.5,
                    "system": 0.1,
                    "times": [1.0, 3.0],
                    "memory_usage_byte": [100, 200],
                    "exit_codes": [0, 1],
                }
            ]
        })

        def export(unit: str):
            return {
                "schema_version": 2,
                "results": [
                    {
                        "command": "fixture",
                        "measurements": [
                            {
                                "time_wall_clock": {"value": wall, "unit": unit},
                                "time_user": {"value": 0.5, "unit": "second"},
                                "time_system": {"value": 0.1, "unit": "second"},
                                "memory_peak_resident": {
                                    "value": memory,
                                    "unit": "byte",
                                },
                                "exit_code": code,
                            }
                            for wall, memory, code in ((1.0, 100, 0), (3.0, 200, 1))
                        ],
                    }
                ],
            }

        self.assertEqual(legacy, HyperfineExport.model_validate(export("second")))
        with self.assertRaises(ValueError):
            HyperfineExport.model_validate(export("millisecond"))

    def analyze_run(self, run):
        with tempfile.TemporaryDirectory() as directory:
            results = Path(directory)
            (results / "run.json").write_text(run.model_dump_json())
            with (
                contextlib.redirect_stdout(io.StringIO()),
                contextlib.redirect_stderr(io.StringIO()),
            ):
                analyze(results, plots=False, resamples=200)
            return Summary.model_validate_json(
                (results / "summary.json").read_text()
            ), (results / "report.md").read_text()

    def run_with_shared_noise(
        self, seed: int, factors: dict[str, float], *, batch: float, machine: float
    ) -> Run:
        """Five rounds of ten runs. `machine` is the noise that all candidates of
        a round share, `batch` the noise that the runs of one candidate share."""
        run, _ = _synthetic_run(True, SELFTEST_ORDERS)
        rng = np.random.default_rng(seed)
        run.samples["medium"] = {name: Samples() for name in factors}
        for number in range(1, 6):
            state = 0.1 * np.exp(rng.normal(0, machine))
            for name, factor in factors.items():
                level = state * factor * np.exp(rng.normal(0, batch))
                times = [float(level * np.exp(rng.normal(0, 0.002))) for _ in range(10)]
                entry = run.samples["medium"][name]
                entry.times += times
                entry.exit_codes += [1] * 10
                entry.rounds.append(Round(round=number, position=0, times=times))
        return run

    def test_noise_shared_by_a_round_earns_no_verdict(self):
        equal = {"upstream": 1.0, "rshellcheck": 1.0, "h2r": 1.0}
        wrong = 0
        for seed in range(20):
            run = self.run_with_shared_noise(seed, equal, batch=0.05, machine=0.0)
            summary, _ = self.analyze_run(run)
            wrong += any(
                pair.verdict != "no significant difference"
                for pair in summary.comparisons
            )
        # One of twenty may be wrong at p < 0.05. A test that takes the runs as
        # independent is wrong in sixteen of these.
        self.assertLessEqual(wrong, 2)

    def test_a_real_difference_is_found_under_noise_that_a_round_shares(self):
        factors = {"upstream": 1.0, "rshellcheck": 1.1, "h2r": 0.5}
        for seed in range(5):
            run = self.run_with_shared_noise(seed, factors, batch=0.005, machine=0.1)
            summary, report = self.analyze_run(run)
            pairs = {
                pair.candidate: pair
                for pair in summary.comparisons
                if pair.reference == "upstream"
            }
            for name, verdict in (("rshellcheck", "slower"), ("h2r", "faster")):
                with self.subTest(seed=seed, name=name):
                    pair = pairs[name]
                    self.assertEqual(pair.verdict, verdict)
                    self.assertAlmostEqual(
                        1 / pair.speedup_median, factors[name], delta=0.03
                    )
                    low, high = pair.speedup_median_ci
                    row = next(
                        line
                        for line in report.splitlines()
                        if line.startswith(f"| {name} |")
                    )
                    self.assertIn(
                        f"{1 / pair.speedup_median:.2f}× [{1 / high:.2f}, {1 / low:.2f}]",
                        row,
                    )

    def test_one_round_is_too_few_for_a_comparison(self):
        run, _ = _synthetic_run(True, SELFTEST_ORDERS)
        for entry in run.samples["medium"].values():
            entry.rounds = entry.rounds[:1]
            entry.times = entry.rounds[0].times
        summary, report = self.analyze_run(run)
        self.assertEqual(summary.comparisons, [])
        row = next(
            line for line in report.splitlines() if line.startswith("| rshellcheck |")
        )
        self.assertTrue(row.endswith("| repeat: few samples |"), row)

    def test_mismatched_output_never_earns_speed_verdict(self):
        run, _ = _synthetic_run(True, SELFTEST_ORDERS)
        run.precheck["medium"]["rshellcheck"].parity = "differs"
        summary, report = self.analyze_run(run)
        comparisons = [
            pair
            for pair in summary.comparisons
            if pair.candidate == "rshellcheck" and pair.reference == "upstream"
        ]
        self.assertEqual(comparisons[0].verdict, "n/a")
        row = next(
            line for line in report.splitlines() if line.startswith("| rshellcheck |")
        )
        self.assertIn("not comparable", row)
        self.assertNotIn("🏆", row)
        self.assertIn(
            "  - Output differs from the baseline\n"
            "    - **synthetic** ([diff](precheck/medium/rshellcheck.diff))\n",
            report,
        )

    def test_changed_exit_status_during_timing_is_not_comparable(self):
        run, _ = _synthetic_run(True, SELFTEST_ORDERS)
        run.samples["medium"]["rshellcheck"].exit_codes.append(2)
        summary, report = self.analyze_run(run)
        comparisons = [
            pair
            for pair in summary.comparisons
            if pair.candidate == "rshellcheck" and pair.reference == "upstream"
        ]
        self.assertEqual(comparisons[0].verdict, "n/a")
        self.assertIn(
            "exit status changed", " ".join(summary.flags["medium"]["rshellcheck"])
        )
        row = next(
            line for line in report.splitlines() if line.startswith("| rshellcheck |")
        )
        self.assertNotIn("faster", row)
        self.assertNotIn("🏆", row)

    def test_ratio_direction_and_intervals_match_recorded_statistics(self):
        run, _ = _synthetic_run(True, SELFTEST_ORDERS)
        summary, report = self.analyze_run(run)
        base = summary.descriptives["medium"]["upstream"]
        candidate = summary.descriptives["medium"]["rshellcheck"]
        self.assertIsNotNone(base)
        self.assertIsNotNone(candidate)
        assert base and candidate
        row = next(
            line for line in report.splitlines() if line.startswith("| rshellcheck |")
        )
        self.assertIn(f"{candidate.median / base.median:.2f}×", row)
        self.assertIn(f"{candidate.peak_rss_median / base.peak_rss_median:.2f}×", row)
        pair = next(
            pair
            for pair in summary.comparisons
            if pair.candidate == "rshellcheck" and pair.reference == "upstream"
        )
        low, high = pair.speedup_median_ci
        self.assertIn(f"[{1 / high:.2f}, {1 / low:.2f}]", row)

    def test_a_noisy_fastest_result_keeps_its_highlight_and_verdict(self):
        run, _ = _synthetic_run(True, SELFTEST_ORDERS)
        samples = run.samples["medium"]["rshellcheck"]
        for round_ in samples.rounds:
            round_.times = [0.001 if i % 2 else 0.009 for i in range(len(round_.times))]
        samples.times = [time for round_ in samples.rounds for time in round_.times]
        summary, report = self.analyze_run(run)
        self.assertTrue(
            any(
                flag.startswith("noisy")
                for flag in summary.flags["medium"]["rshellcheck"]
            )
        )
        row = next(
            line for line in report.splitlines() if line.startswith("| rshellcheck |")
        )
        self.assertIn("🏆", row)
        self.assertTrue(row.endswith("| faster (noisy, drift) |"), row)
        self.assertNotIn(
            "🏆",
            next(
                line for line in report.splitlines() if line.startswith("| upstream |")
            ),
        )

    def test_noise_without_a_verdict_asks_for_a_repeat(self):
        run, _ = _synthetic_run(True, SELFTEST_ORDERS)
        samples = run.samples["medium"]["rshellcheck"]
        baseline = run.samples["medium"]["upstream"]
        for round_, base in zip(samples.rounds, baseline.rounds, strict=True):
            round_.times = [
                time * (0.5 if i % 2 else 1.5) for i, time in enumerate(base.times)
            ]
        samples.times = [time for round_ in samples.rounds for time in round_.times]
        summary, report = self.analyze_run(run)
        pair = next(
            pair
            for pair in summary.comparisons
            if pair.candidate == "rshellcheck" and pair.reference == "upstream"
        )
        self.assertEqual(pair.verdict, "no significant difference")
        self.assertTrue(
            any(
                flag.startswith("noisy")
                for flag in summary.flags["medium"]["rshellcheck"]
            )
        )
        row = next(
            line for line in report.splitlines() if line.startswith("| rshellcheck |")
        )
        self.assertTrue(row.endswith("| repeat: noise/drift |"), row)

    def test_baseline_alone_earns_no_trophy(self):
        run, _ = _synthetic_run(True, SELFTEST_ORDERS)
        for name in ("rshellcheck", "h2r"):
            run.precheck["medium"][name].parity = "differs"
        _, report = self.analyze_run(run)
        rows = [line for line in report.splitlines() if line.startswith("| ")]
        self.assertTrue(any(row.startswith("| upstream | baseline |") for row in rows))
        self.assertNotIn("🏆", "\n".join(rows))

    def test_two_eligible_candidates_award_the_faster_one(self):
        run, _ = _synthetic_run(True, SELFTEST_ORDERS)
        run.precheck["medium"]["h2r"].parity = "differs"
        samples = run.samples["medium"]["rshellcheck"]
        for round_ in samples.rounds:
            round_.times = [time / 2 for time in round_.times]
        samples.times = [time for round_ in samples.rounds for time in round_.times]
        _, report = self.analyze_run(run)
        rows = {
            name: next(
                line for line in report.splitlines() if line.startswith(f"| {name} |")
            )
            for name in ("upstream", "rshellcheck", "h2r")
        }
        self.assertIn("🏆", rows["rshellcheck"])
        self.assertNotIn("🏆", rows["upstream"])
        self.assertNotIn("🏆", rows["h2r"])

    def test_unrepresentable_rss_limit_does_not_create_run_output(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            output = path / "run"
            with self.assertRaisesRegex(ValueError, "positive byte limit"):
                main([
                    "--corpus",
                    str(path),
                    "--out",
                    str(output),
                    "--max-rss-gib",
                    "1e308",
                ])
            self.assertFalse(output.exists())

    def test_timeout_kills_candidate_and_fast_children_are_reaped_once(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            result = run_guarded(
                ["sh", "-c", "sleep 10"], path, 0.1, 2**30, path / "out", path / "err"
            )
            self.assertIn("timeout", result.killed or "")
            self.assertLess(result.wall_s, 2)
            for _ in range(10):
                result = run_guarded(
                    ["true"], path, 1, 2**30, path / "out", path / "err"
                )
                self.assertEqual(result.exit, 0)

    def test_memory_guard_kills_large_candidate_without_publishing_a_success(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            result = run_guarded(
                [
                    sys.executable,
                    "-S",
                    "-c",
                    "import time; data=bytearray(80*1024*1024); time.sleep(2)",
                ],
                path,
                5,
                32 * 2**20,
                path / "out",
                path / "err",
            )
            self.assertIn("process-tree RSS exceeded", result.killed or "")
            self.assertEqual(classify(result, max_run=5)[0], "failed")
            self.assertGreater(result.peak_rss_bytes, 32 * 2**20)


if __name__ == "__main__":
    unittest.main()
