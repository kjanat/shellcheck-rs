import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

from bench.measure import judged, precheck
from bench.schema import Manifest, Scenario
from tests.test_memory import SELFTEST_ORDERS, _synthetic_run


class JudgeTests(unittest.TestCase):
    """A candidate whose output differs from the baseline asks its own judge
    whether every file differs only by sanctioned deviations."""

    def exercise(
        self, verdicts: list[dict[str, object]], exit_code: int, *, valid: bool
    ):
        fixture, _ = _synthetic_run(True, SELFTEST_ORDERS)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ("a.sh", "b.sh"):
                (root / name).write_text("echo $x\n")
            baseline = root / "baseline"
            baseline.write_text("#!/bin/sh\necho upstream\nexit 1\n")
            port = root / "port"
            port.write_text("#!/bin/sh\necho port\nexit 1\n")
            calls = root / "calls.json"
            judge = root / "judge"
            judge.write_text(f"""#!{sys.executable}
import json, pathlib, sys
pathlib.Path({str(calls)!r}).write_text(json.dumps({{"argv": sys.argv[1:], "stdin": sys.stdin.read()}}))
print("oracle: version 1", file=sys.stderr)
print(json.dumps({{"files": {json.dumps(verdicts)}}}))
sys.exit({exit_code})
""")
            for path in (baseline, port, judge):
                path.chmod(0o755)
            old = [
                root / "precheck/s/h2r.judge.json",
                root / "precheck/s/h2r.judge.stderr",
                root / "precheck/s/h2r.diff",
                root / "precheck/other/rshellcheck.stdout",
            ]
            for path in old:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("of a run that was cut off")
            kept = root / "precheck/s/notes.md"
            kept.write_text("mine")
            binaries = {"upstream": baseline, "rshellcheck": port, "h2r": baseline}
            candidates: list[Manifest] = [
                c.model_copy(
                    update={
                        "binary": str(binaries[c.name]),
                        "judge": str(judge) if c.name == "rshellcheck" else None,
                    }
                )
                for c in fixture.candidates
            ]
            scenario = Scenario(
                description="judged",
                args=["-s", "bash", "-f", "gcc", "a.sh", "b.sh"],
                format="gcc",
            )
            with contextlib.redirect_stderr(io.StringIO()):
                checks = precheck(
                    candidates,
                    "upstream",
                    {"s": scenario},
                    root,
                    root,
                    5,
                    2**30,
                    None,
                    15,
                )
            call = json.loads(calls.read_text())
            self.assertEqual(
                call["argv"], ["judge", "--oracle", str(baseline), "--shell", "bash"]
            )
            self.assertEqual(call["stdin"], "a.sh\nb.sh\n")
            self.assertEqual(checks["s"]["h2r"].parity, "identical")
            self.assertTrue((root / "precheck/s/rshellcheck.diff").is_file())
            self.assertEqual([path for path in old if path.exists()], [])
            self.assertTrue(kept.is_file())
            report = root / "precheck/s/rshellcheck.judge.json"
            notes = report.with_suffix(".stderr").read_text()
            if valid:
                self.assertEqual(json.loads(report.read_text()), {"files": verdicts})
                self.assertEqual(notes, "oracle: version 1\n")
            else:
                self.assertFalse(report.exists())
                self.assertEqual(
                    notes, json.dumps({"files": verdicts}) + "\noracle: version 1\n"
                )
            return checks["s"]["rshellcheck"]

    def test_sanctioned_files_make_the_output_comparable(self):
        check = self.exercise(
            [
                {
                    "path": "a.sh",
                    "verdict": "sanctioned",
                    "deviations": ["stable-trap-variables"],
                },
                {
                    "path": "b.sh",
                    "verdict": "sanctioned",
                    "deviations": ["signal-only-cleanup-trap", "stable-trap-variables"],
                },
            ],
            0,
            valid=True,
        )
        self.assertEqual(check.parity, "sanctioned")
        self.assertEqual(
            check.deviations, ["signal-only-cleanup-trap", "stable-trap-variables"]
        )

    def test_one_differing_file_keeps_the_output_different(self):
        check = self.exercise(
            [
                {
                    "path": "a.sh",
                    "verdict": "sanctioned",
                    "deviations": ["stable-trap-variables"],
                },
                {"path": "b.sh", "verdict": "differs", "deviations": []},
            ],
            1,
            valid=True,
        )
        self.assertEqual(check.parity, "differs")
        self.assertEqual(check.deviations, [])

    def test_missing_or_duplicate_verdicts_cannot_sanction_a_difference(self):
        first = {"path": "a.sh", "verdict": "identical", "deviations": []}
        second = {"path": "b.sh", "verdict": "differs", "deviations": []}
        for report in ([], [first, first], [first, second]):
            with self.subTest(report=report):
                check = self.exercise(report, 0, valid=False)
                self.assertEqual(check.parity, "differs")

    def test_a_judge_that_fails_keeps_the_output_different(self):
        check = self.exercise([], 2, valid=False)
        self.assertEqual(check.parity, "differs")

    def test_a_judge_without_a_report_leaves_its_reason_and_no_json(self):
        for commands, limit, notes, warning in (
            ("echo gone >&2; exit 2", 60, "gone\n", "judge exited 2"),
            ("echo gone >&2; exit 1", 60, "gone\n", "judge exited 1"),
            (
                "echo gone >&2; echo '{'",
                60,
                "{\ngone\n",
                "judge returned invalid JSON",
            ),
            (
                "echo gone >&2; echo '{'; exec sleep 60",
                5,
                "{\ngone\n\njudge timed out\n",
                "judge timed out after 5s",
            ),
        ):
            with (
                self.subTest(commands=commands),
                tempfile.TemporaryDirectory() as directory,
            ):
                root = Path(directory)
                judge = root / "judge"
                judge.write_text(f"#!/bin/sh\n{commands}\n")
                judge.chmod(0o755)
                report = root / "port.judge.json"
                report.write_text("of an earlier run")
                scenario = Scenario(description="judged", args=["a.sh"], format="gcc")
                said = io.StringIO()
                with contextlib.redirect_stderr(said):
                    verdict = judged(
                        str(judge), "oracle", scenario, root, report, limit
                    )
                self.assertIsNone(verdict)
                self.assertFalse(report.exists())
                kept = root / "port.judge.stderr"
                self.assertEqual(kept.read_text(), notes)
                self.assertIn(f"{warning}; see {kept}", said.getvalue())

    def test_only_a_complete_report_with_its_exit_status_becomes_the_json(self):
        def report(*files: tuple[str, str], extra: str = "") -> str:
            listed = ", ".join(
                f'{{"path": "{path}", "verdict": "{verdict}"}}'
                for path, verdict in files
            )
            return f'{{"files": [{listed}]{extra}}}'

        same, other = ("a.sh", "identical"), ("b.sh", "identical")
        for printed, then, limit, warning in (
            (report(same), "exit 1", 60, "did not report once on every workload file"),
            (report(same), "exec sleep 60", 2, "timed out after 2s"),
            (report(same, other), "exit 1", 60, "exited 1 against its own report"),
            (report(same, other, extra=', "x": NaN'), "exit 0", 60, None),
        ):
            with (
                self.subTest(printed=printed, then=then),
                tempfile.TemporaryDirectory() as directory,
            ):
                root = Path(directory)
                judge = root / "judge"
                judge.write_text(f"#!/bin/sh\necho '{printed}'\n{then}\n")
                judge.chmod(0o755)
                path = root / "port.judge.json"
                scenario = Scenario(
                    description="judged", args=["a.sh", "b.sh"], format="gcc"
                )
                said = io.StringIO()
                with contextlib.redirect_stderr(said):
                    verdict = judged(str(judge), "oracle", scenario, root, path, limit)
                notes = root / "port.judge.stderr"
                if warning is None:
                    self.assertEqual(verdict, [])
                    self.assertEqual(said.getvalue(), "")
                    # `json` reads NaN, which no other reader has to.
                    self.assertNotIn("NaN", path.read_text())
                    self.assertEqual(len(json.loads(path.read_text())["files"]), 2)
                else:
                    self.assertIsNone(verdict)
                    self.assertFalse(path.exists())
                    self.assertTrue(notes.read_text().startswith(printed + "\n"))
                    self.assertIn(f"judge {warning}; see {notes}", said.getvalue())

    def test_a_judge_that_is_killed_keeps_what_it_printed_last(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            judge = root / "judge"
            # The second process is in a group of its own, so it outlives the
            # judge, and prints when that is gone.
            judge.write_text(f"""#!{sys.executable}
import os, sys, time
print("first", file=sys.stderr, flush=True)
judge = os.getpid()
if os.fork() == 0:
    os.setsid()
    while os.getppid() == judge:
        time.sleep(0.01)
    print("last", file=sys.stderr, flush=True)
else:
    time.sleep(60)
""")
            judge.chmod(0o755)
            report = root / "port.judge.json"
            scenario = Scenario(description="judged", args=["a.sh"], format="gcc")
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertIsNone(
                    judged(str(judge), "oracle", scenario, root, report, 5)
                )
            self.assertEqual(
                (root / "port.judge.stderr").read_text(),
                "first\nlast\n\njudge timed out\n",
            )


if __name__ == "__main__":
    unittest.main()
