"""The Bench comment on pull requests: `.github/scripts/bench-comment.jq` and
`.github/scripts/bench-comment.sh`. The script runs with the real `gh`, which talks
to a small GitHub on a socket, and with the real report command."""

import contextlib
import io
import json
import os
import re
import subprocess
import tempfile
import threading
import unittest
from fnmatch import fnmatch
from functools import cache
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from socketserver import ThreadingUnixStreamServer
from typing import Any, override
from urllib.parse import parse_qs, urlsplit

import numpy as np

from bench.analyze import analyze
from bench.schema import Precheck, Round, Samples, Scenario
from tests.test_memory import MIB, SELFTEST_ORDERS, _synthetic_run

ROOT = Path(__file__).resolve().parents[2]
RENDERER = ROOT / ".github/scripts/bench-comment.jq"
SCRIPT = ROOT / ".github/scripts/bench-comment.sh"
WORKFLOW = ROOT / ".github/workflows/bench.yml"
HEAD, MERGE, BASE = "a" * 40, "b" * 40, "c" * 40
REPO = "https://github.com/kjanat/shellcheck-rs"
START, END = "<!-- rshellcheck-bench:start -->", "<!-- rshellcheck-bench:end -->"
RUN_URL = f"{REPO}/actions/runs/123"
ARTIFACT_URL = f"{RUN_URL}/artifacts/456"

type Results = tuple[dict[str, Any], dict[str, Any]]


def check(parity: str, status: str = "ok", reason: str | None = None) -> Precheck:
    return Precheck.model_validate({
        "exit": 0,
        "signal": None,
        "wall_s": 6.2 if status == "slow" else 0.1,
        "peak_rss_bytes": 100 * MIB,
        "killed": None,
        "stdout_bytes": 0,
        "stdout_sha256": "",
        "stderr_head": "",
        "status": status,
        "reason": reason,
        "parity": parity,
        "deviations": ["better-rule"] if parity == "sanctioned" else [],
    })


def sampled(median: float, spread: float = 0.002, drift: float = 0.0) -> Samples:
    """Five rounds of four runs around `median`. `spread` is relative, and with
    `drift` each round is that much slower than the one before."""
    offsets = np.linspace(-spread, spread, 4)
    rounds = [
        Round(
            round=n + 1,
            position=0,
            times=[float(median * (1 + n * drift) * (1 + o)) for o in offsets],
        )
        for n in range(5)
    ]
    return Samples(
        times=[time for r in rounds for time in r.times],
        memory_bytes=[100 * MIB] * 20,
        exit_codes=[0] * 20,
        rounds=rounds,
    )


# Scenario: the output check and the samples of the pull request. Master takes
# one second, on `once` it takes 2.7.
CASES = {
    "same": (check("identical"), sampled(1.0)),
    "slower": (check("identical"), sampled(2.0)),
    "judged": (check("sanctioned"), sampled(1.0)),
    "changed": (check("differs"), sampled(3.0)),
    "broken": (check("unknown", "failed", "exit code 2"), Samples()),
    "once": (check("identical", "slow", "one run took 6.2s"), Samples()),
    "noisy": (check("identical"), sampled(4.0, spread=0.3)),
    "drifting": (check("identical"), sampled(5.0, drift=0.05)),
}


@cache
def measured(*names: str) -> str:
    """`[run.json, summary.json, report.md]` as the harness writes them for these
    cases, the last one as a string."""
    run, _ = _synthetic_run(True, SELFTEST_ORDERS)
    manifest = run.candidates[0]
    git = {"kind": "git", "repo": f"{REPO}.git"}
    run.candidates = [
        manifest.model_copy(update={"name": "master", "pin": BASE, **git}),
        manifest.model_copy(update={"name": "pr", "pin": MERGE, **git}),
    ]
    run.baseline = "master"
    run.scenarios = {
        name: Scenario(description="", args=[], format="gcc", label=name.title())
        for name in names
    }
    run.precheck = {
        name: {"master": check("baseline"), "pr": CASES[name][0]} for name in names
    }
    run.samples = {
        name: {
            "master": sampled(2.7 if name == "once" else 1.0),
            "pr": CASES[name][1],
        }
        for name in names
    }
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "run.json").write_text(run.model_dump_json())
        with (
            contextlib.redirect_stdout(io.StringIO()),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            analyze(root, plots=False, resamples=200)
        return json.dumps(
            [
                json.loads((root / name).read_text())
                for name in ("run.json", "summary.json")
            ]
            + [(root / "report.md").read_text()]
        )


def results(*names: str) -> Results:
    run, summary, _ = json.loads(measured(*names))
    return run, summary


def write(root: Path, found: Results) -> None:
    for name, value in zip(("run.json", "summary.json"), found, strict=True):
        (root / name).write_text(json.dumps(value))


def jq(found: Results) -> subprocess.CompletedProcess[str]:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        write(root, found)
        return subprocess.run(
            [
                *("jq", "-r", "--arg", "pr", "7", "--arg", "head", HEAD),
                *("--slurpfile", "run", root / "run.json"),
                *("-f", RENDERER, root / "summary.json"),
            ],
            capture_output=True,
            text=True,
            check=False,
        )


class RendererTests(unittest.TestCase):
    rendered: str = ""

    def headline(self, found: Results) -> list[str]:
        """The list between the title and the charts."""
        result = jq(found)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.rendered = result.stdout
        return result.stdout.split("Ratios are")[0].splitlines()

    def test_a_clean_run_is_reported_as_clean(self):
        lines = self.headline(results("same"))
        self.assertIn("- **Output** matches master exactly on 1 workload", lines)
        self.assertIn("- **Time** shows no significant change on 1 workload", lines)
        self.assertIn("x-axis", self.rendered)

    def test_the_measured_revisions_are_visible(self):
        self.headline(results("same"))
        for sha in (HEAD, MERGE, BASE):
            self.assertIn(f"[`{sha[:12]}`]({REPO}/commit/{sha})", self.rendered)

    def test_each_kind_of_output_evidence_has_its_own_line(self):
        lines = self.headline(results("same", "judged", "changed", "broken"))
        self.assertIn("- **Output differs** from master on 1 of 4 workloads", lines)
        self.assertIn("  - **differs**: Changed (GCC)", lines)
        self.assertIn(
            "  - sanctioned differences only: Judged (GCC), `better-rule`", lines
        )
        self.assertIn("  - not checked: Broken (GCC), exit code 2", lines)

    def test_sanctioned_and_unchecked_output_is_no_match_and_no_difference(self):
        lines = self.headline(results("same", "judged", "broken"))
        self.assertIn("- **Output** matches master exactly on 1 of 3 workloads", lines)
        lines = self.headline(results("judged"))
        self.assertIn(
            "- **Output** has no exact match with master on 1 workload", lines
        )

    def test_equal_findings_in_other_bytes_are_not_called_a_deviation(self):
        run, summary = results("judged")
        run["precheck"]["judged"]["pr"]["deviations"] = []
        lines = self.headline((run, summary))
        self.assertIn("  - same findings, other bytes: Judged (GCC)", lines)

    def test_a_steady_change_is_listed_with_its_interval(self):
        lines = self.headline(results("same", "slower"))
        self.assertIn("- **Time** changed on 1 of 2 workloads", lines)
        self.assertTrue(
            any(l.startswith("  - **slower** Slower (GCC): **2.00×** [") for l in lines)
        )

    def test_a_comparison_that_the_analysis_refused_is_not_a_result(self):
        lines = self.headline(results("changed"))
        self.assertIn("- **Time** has no steady comparison", lines)
        self.assertTrue(
            any(
                l.startswith("  - no comparison: Changed (GCC), not comparable: ")
                for l in lines
            )
        )
        self.assertIn("- **Peak memory** was not compared", lines)
        self.assertNotIn("xychart", self.rendered)

    def test_a_workload_timed_once_shows_its_ratio(self):
        lines = self.headline(results("same", "once"))
        self.assertIn(
            "- **Time** shows no significant change on 1 of 2 workloads", lines
        )
        self.assertIn(
            "  - timed once, no interval: Once (GCC): about **2.30×**, 6.20 s against 2.70 s",
            lines,
        )

    def test_noise_and_drift_ask_for_another_measurement(self):
        lines = self.headline(results("same", "noisy", "drifting"))
        self.assertIn(
            "- **Time** shows no significant change on 1 of 3 workloads", lines
        )
        self.assertTrue(
            any(l.startswith("  - measure again (noisy): Noisy (GCC): ") for l in lines)
        )
        self.assertTrue(
            any(
                l.startswith("  - measure again (drift): Drifting (GCC): ")
                for l in lines
            )
        )

    def test_a_run_without_workloads_claims_nothing(self):
        run, summary = results("same")
        for part in ("scenarios", "precheck"):
            run[part] = {}
        summary.update(descriptives={}, flags={}, comparisons=[])
        lines = self.headline((run, summary))
        self.assertIn("- **Output** was not checked on any workload", lines)
        self.assertIn("- **Time** has no steady comparison", lines)

    def test_missing_numbers_leave_out_one_workload_only(self):
        for peak in (None, 0):
            run, summary = results("same", "slower")
            summary["descriptives"]["same"]["master"]["peak_rss_median"] = peak
            lines = self.headline((run, summary))
            self.assertIn(
                "- **Peak memory** is at most **1.00×** that of master on 1 of 2 workloads, the most on Slower (GCC)",
                lines,
            )
        for interval in (None, [None, None], [0, 1]):
            run, summary = results("same", "slower")
            pair = next(c for c in summary["comparisons"] if c["scenario"] == "same")
            pair["speedup_median_ci"] = interval
            lines = self.headline((run, summary))
            self.assertIn("- **Time** changed on 1 of 2 workloads", lines)
            self.assertIn("  - no comparison: Same (GCC), no usable interval", lines)

    def test_a_workload_that_was_not_timed_says_so(self):
        run, summary = results("same")
        summary["descriptives"]["same"] = {"pr": None, "master": None}
        summary["comparisons"] = []
        lines = self.headline((run, summary))
        self.assertIn("  - no comparison: Same (GCC), no timed runs", lines)

    def test_a_failure_of_master_is_not_blamed_on_the_pull_request(self):
        run, summary = results("same")
        reason = "killed by signal 9"
        run["precheck"]["same"]["master"].update(status="failed", reason=reason)
        run["precheck"]["same"]["pr"]["parity"] = "unknown"
        summary["descriptives"]["same"]["master"] = None
        summary["flags"]["same"]["master"] = [f"excluded: {reason}"]
        summary["comparisons"] = []
        lines = self.headline((run, summary))
        self.assertIn(f"  - not checked: Same (GCC), master: {reason}", lines)
        self.assertIn(
            f"  - no comparison: Same (GCC), master: excluded: {reason}", lines
        )

    def test_an_unknown_format_is_refused(self):
        for part in (0, 1):
            found = results("same")
            found[part]["version"] += 1
            result = jq(found)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("unknown result format", result.stderr)
            self.assertEqual(result.stdout, "")


BOT = "github-actions[bot]"
COMMENTS = "/repos/kjanat/shellcheck-rs/issues/7/comments"
COMMENT = "/repos/kjanat/shellcheck-rs/issues/comments/"


class GitHub(ThreadingUnixStreamServer):
    """The comments of pull request 7, two on a page. Everything else is a 404."""

    daemon_threads: bool = True

    def __init__(self, socket: Path) -> None:
        self.comments: list[dict[str, Any]] = []
        self.writes: list[str] = []
        super().__init__(str(socket), Requests)

    def add(self, login: str, body: str) -> int:
        number = 100 + len(self.comments)
        self.comments.append({
            "id": number,
            "user": {"login": login},
            "body": body,
            "html_url": f"{REPO}/pull/7#issuecomment-{number}",
        })
        return number

    def body(self, number: int) -> str:
        return next(c["body"] for c in self.comments if c["id"] == number)


class Requests(BaseHTTPRequestHandler):
    server: GitHub

    @override
    def log_message(self, format: str, *args: Any) -> None:
        pass

    def answer(self, status: int, value: Any, **headers: str) -> None:
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        for name, text in headers.items():
            self.send_header(name, text)
        self.end_headers()
        self.wfile.write(body)

    def one(self) -> dict[str, Any] | None:
        return next(
            (c for c in self.server.comments if self.path == f"{COMMENT}{c['id']}"),
            None,
        )

    def sent(self) -> str:
        self.server.writes.append(f"{self.command} {self.path}")
        sent = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        return sent["body"]

    def do_GET(self) -> None:
        url = urlsplit(self.path)
        if url.path == COMMENTS:
            page = int(parse_qs(url.query).get("page", ["1"])[0])
            following = (
                f'<https://api.github.com{COMMENTS}?page={page + 1}>; rel="next"'
            )
            more = {"Link": following} if len(self.server.comments) > page * 2 else {}
            self.answer(200, self.server.comments[page * 2 - 2 : page * 2], **more)
        elif comment := self.one():
            self.answer(200, comment)
        else:
            self.answer(404, {"message": "Not Found"})

    def do_PATCH(self) -> None:
        body = self.sent()
        if comment := self.one():
            comment["body"] = body
            self.answer(200, comment)
        else:
            self.answer(404, {"message": "Not Found"})

    def do_POST(self) -> None:
        body = self.sent()
        if self.path == COMMENTS:
            self.server.add(BOT, body)
            self.answer(201, self.server.comments[-1])
        else:
            self.answer(404, {"message": "Not Found"})


class PostTests(unittest.TestCase):
    root: Path = Path()
    old: str = f"before\n{START}\nOLD NUMBERS\n{END}\nafter\n"

    @override
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.github = GitHub(self.root / "socket")
        self.addCleanup(self.github.server_close)
        threading.Thread(target=self.github.serve_forever, daemon=True).start()
        self.addCleanup(self.github.shutdown)
        (self.root / "config.yml").write_text(
            f"http_unix_socket: {self.root / 'socket'}\n"
        )
        # The real one downloads its settings, and no test may depend on that.
        kprint = self.root / "kprint"
        kprint.write_text("#!/bin/sh\nexec cat\n")
        kprint.chmod(0o755)
        write(self.root, results("same"))
        (self.root / "report.md").write_text(json.loads(measured("same"))[2])

    def run_script(self, *arguments: str, result: str = "success") -> None:
        done = subprocess.run(
            ["bash", SCRIPT, *arguments],
            cwd=ROOT,
            env={
                **os.environ,
                "PATH": f"{self.root}:{os.environ['PATH']}",
                "GH_CONFIG_DIR": str(self.root),
                "GH_TOKEN": "token",
                "GITHUB_REPOSITORY": "kjanat/shellcheck-rs",
                "PR": "7",
                "HEAD_SHA": HEAD,
                "RUN_URL": RUN_URL,
                "ARTIFACT_URL": ARTIFACT_URL,
                "RESULT": result,
            },
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )
        self.assertEqual(done.returncode, 0, done.stderr)

    def posted(self, result: str = "success") -> str:
        """The Bench comment after a run, when it had old numbers."""
        number = self.github.add(BOT, self.old)
        self.run_script("result", str(self.root), result=result)
        self.assertEqual(self.github.writes.pop(), f"PATCH {COMMENT}{number}")
        return self.github.body(number)

    def test_only_the_last_bench_comment_of_the_bot_changes(self):
        self.github.add(BOT, self.old)
        self.github.add("kjanat", "first page")
        bench = self.github.add(BOT, self.old)
        self.github.add(BOT, "another report of the bot")
        self.github.add("kjanat", f"a quote of {self.old}")
        before = {c["id"]: c["body"] for c in self.github.comments}
        for arguments in (["pending"], ["result", str(self.root)]):
            self.run_script(*arguments)
            after = {c["id"]: c["body"] for c in self.github.comments}
            self.assertNotEqual(after.pop(bench), before[bench])
            self.assertEqual(after, {k: v for k, v in before.items() if k != bench})
        self.assertEqual(self.github.writes, [f"PATCH {COMMENT}{bench}"] * 2)

    def test_the_first_results_make_a_comment_and_the_next_ones_change_it(self):
        self.github.add("kjanat", f"a quote of {self.old}")
        self.run_script("result", str(self.root))
        self.run_script("result", str(self.root))
        self.assertEqual(
            self.github.writes, [f"POST {COMMENTS}", f"PATCH {COMMENT}101"]
        )
        body = self.github.body(101)
        self.assertTrue(body.startswith(f"{START}\n## PR #7 against master"))
        self.assertEqual(body.count(START), 1)

    def test_a_new_run_marks_the_old_numbers_once(self):
        bench = self.github.add(BOT, self.old)
        for _ in range(2):
            self.run_script("pending")
            body = self.github.body(bench)
            self.assertEqual(body.count("These numbers are old"), 1)
            self.assertIn("OLD NUMBERS", body)
            self.assertIn(f"[A newer run]({RUN_URL}) measures `{HEAD[:12]}`", body)
            self.assertLess(
                body.index("These numbers are old"), body.index("OLD NUMBERS")
            )
        self.run_script("result", str(self.root))
        self.assertNotIn("These numbers are old", self.github.body(bench))
        self.assertNotIn("OLD NUMBERS", self.github.body(bench))

    def test_without_a_comment_only_results_make_one(self):
        self.github.add("kjanat", "a remark")
        self.run_script("pending")
        for result in ("failure", "skipped", "cancelled"):
            self.run_script("result", str(self.root), result=result)
        self.assertEqual(self.github.writes, [])

    def test_results_replace_only_the_marked_section(self):
        body = self.posted()
        self.assertTrue(body.startswith(f"before\n{START}\n## PR #7 against master"))
        self.assertTrue(body.rstrip().endswith(f"{END}\nafter"))
        self.assertIn("<details><summary>Full report</summary>", body)
        self.assertIn("# 🏁 ShellCheck benchmark", body)
        self.assertIn(f"[Download benchmark evidence]({ARTIFACT_URL})", body)

    def test_a_failed_run_removes_the_old_numbers(self):
        for result in ("failure", "skipped", "cancelled"):
            body = self.posted(result)
            self.assertNotIn("OLD NUMBERS", body)
            self.assertIn(f"**No result** for `{HEAD[:12]}`: the benchmark did", body)
            self.assertIn(RUN_URL, body)

    def test_results_that_master_cannot_read_become_a_link(self):
        run, summary = results("same")
        write(self.root, (run, {**summary, "version": 99}))
        unknown = self.posted()
        # A known version, but not the promised shape.
        write(self.root, (run, {**summary, "comparisons": [{"scenario": "same"}, 1]}))
        broken = self.posted()
        (self.root / "summary.json").unlink()
        for body in (unknown, broken, self.posted()):
            self.assertIn("cannot be shown here", body)
            self.assertIn(ARTIFACT_URL, body)
            self.assertNotIn("OLD NUMBERS", body)
            self.assertEqual(body.count("## PR #7"), 1)

    def test_a_missing_full_report_keeps_the_headline(self):
        (self.root / "report.md").unlink()
        body = self.posted()
        self.assertIn("matches master exactly on 1 workload", body)
        self.assertIn("The full report could not be shown here", body)
        self.assertNotIn("<details>", body)


class WorkflowTests(unittest.TestCase):
    def test_a_change_of_the_comment_starts_the_workflow(self):
        paths = WORKFLOW.read_text().split("paths: [", 1)[1].split("]", 1)[0]
        patterns = re.findall(r'"(.+?)"', paths)
        for file in (RENDERER, SCRIPT):
            name = str(file.relative_to(ROOT))
            self.assertTrue(any(fnmatch(name, pattern) for pattern in patterns), name)

    def test_the_comment_job_also_runs_after_a_failure(self):
        job = WORKFLOW.read_text().split("\n  comment:\n", 1)[1]
        self.assertRegex(job, r"\n    if: \$\{\{ !cancelled\(\) && ")
        self.assertIn("RESULT: ${{ needs.measure.result }}", job)


if __name__ == "__main__":
    unittest.main()
