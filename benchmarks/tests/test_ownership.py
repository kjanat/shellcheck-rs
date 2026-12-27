"""What a run starts, writes and holds is its own, and goes when the run does."""

import contextlib
import io
import os
import signal
import sys
import tempfile
import threading
import time
import unittest
from collections.abc import Callable
from pathlib import Path
from unittest.mock import patch

from bench.measure import TimedRoundTimeout, hyperfine_one, judged, main, run_guarded
from bench.schema import CorpusManifest, HyperfineResult, Scenario
from tests.test_memory import SELFTEST_ORDERS, _synthetic_run


def running(pid: int) -> bool:
    try:
        stat = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
        return stat.rsplit(")", 1)[1].split()[0] != "Z"
    except FileNotFoundError:
        return False


class ProcessTests(unittest.TestCase):
    """The tool leaves a file in its scratch directory, and two processes in groups
    of their own that keep the tool's output open. One of them has a TMPDIR in
    that directory, as a worker of the judge has."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.told = self.root / "told"
        self.tool = self.root / "tool"
        self.tool.write_text(f"""#!{sys.executable}
import os, pathlib, sys, tempfile, time
print("first", file=sys.stderr, flush=True)
scratch = tempfile.mkdtemp(prefix="oracle-")
child = os.fork()
if child == 0:
    os.setsid()
    time.sleep(60)
worker = os.fork()
if worker == 0:
    os.setsid()
    os.execve("/bin/sleep", ["sleep", "60"], {{"TMPDIR": scratch}})
told = pathlib.Path({str(self.told)!r})
told.with_name("telling").write_text(f"{{os.getpid()}} {{child}} {{worker}} {{scratch}}")
told.with_name("telling").replace(told)
time.sleep(60)
""")
        self.tool.chmod(0o755)
        self.addCleanup(self.kill)

    def pids(self) -> list[int]:
        return [int(pid) for pid in self.told.read_text().split()[:-1]]

    def kill(self) -> None:
        for pid in self.pids() if self.told.exists() else []:
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)

    def assert_nothing_is_left(self) -> None:
        self.assertEqual([pid for pid in self.pids() if running(pid)], [])
        self.assertFalse(Path(self.told.read_text().split()[-1]).exists())

    def starters(self, limit: float) -> dict[str, Callable[[], object]]:
        scenario = Scenario(description="judged", args=["a.sh"], format="gcc")
        tool, root = str(self.tool), self.root
        return {
            "judge": lambda: judged(
                tool, "oracle", scenario, root, root / "port.judge.json", limit
            ),
            "pre-check": lambda: run_guarded(
                [tool], root, limit, 2**30, root / "out", root / "err"
            ),
            "timed round": lambda: hyperfine_one(
                tool, root, root / "raw.json", 0, 1, "port", ["x"], wall_timeout=limit
            ),
        }

    def test_ctrl_c_stops_every_process_and_removes_its_scratch_directory(self):
        def interrupt() -> None:
            while not self.told.exists():
                time.sleep(0.01)
            os.kill(os.getpid(), signal.SIGINT)

        handler = signal.signal(signal.SIGINT, signal.default_int_handler)
        self.addCleanup(signal.signal, signal.SIGINT, handler)
        for name, start in self.starters(30).items():
            with self.subTest(name):
                self.told.unlink(missing_ok=True)
                threading.Thread(target=interrupt, daemon=True).start()
                with self.assertRaises(KeyboardInterrupt):
                    start()
                self.assert_nothing_is_left()
                self.kill()

    def test_a_timeout_stops_every_process_and_removes_its_scratch_directory(self):
        for name, start in self.starters(3).items():
            with (
                self.subTest(name),
                patch("bench.measure.DRAIN_S", 1.0),
                contextlib.redirect_stderr(io.StringIO()),
                contextlib.suppress(TimedRoundTimeout),
            ):
                self.told.unlink(missing_ok=True)
                start()
            with self.subTest(name):
                self.assert_nothing_is_left()
                self.kill()

    def test_a_judge_whose_output_stays_open_says_that_it_is_incomplete(self):
        with (
            patch("bench.measure.DRAIN_S", 0.5),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            self.assertIsNone(self.starters(2)["judge"]())
        self.assertEqual(
            (self.root / "port.judge.stderr").read_text(),
            "first\n\njudge timed out\noutput is incomplete: "
            "a process that the judge started kept it open\n",
        )


class OutputDirectoryTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.out = self.root / "result"
        self.fixture, _ = _synthetic_run(True, SELFTEST_ORDERS)

    def run_into(self, corpus: str, rounds: int, timed: Callable[..., object]) -> Path:
        directory = self.root / corpus
        directory.mkdir(exist_ok=True)
        (directory / "corpus.json").write_text(
            CorpusManifest(
                generator="fixture", seed=1, sha256="fixture", files={}
            ).model_dump_json()
        )
        run = self.fixture
        with (
            patch(
                "bench.measure.load_candidates",
                return_value=(run.candidates, run.baseline, []),
            ),
            patch("bench.measure.load_scenarios", return_value=run.scenarios),
            patch("bench.measure.environment", return_value=run.environment),
            patch("bench.measure.precheck", return_value=run.precheck),
            patch("bench.measure.hyperfine_one", side_effect=timed),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            return main([
                *("--corpus", str(directory), "--out", str(self.out)),
                *("--rounds", str(rounds), "--runs", "10", "--warmup", "0"),
            ])

    @staticmethod
    def timed(_tool, _cwd, export, _warmup, runs, name, *_rest, **_limits):
        export.write_text("{}")
        return HyperfineResult(
            command=name,
            mean=0.01,
            user=0.0,
            system=0.0,
            times=[0.01] * runs,
            exit_codes=[1] * runs,
        )

    def test_a_second_run_cannot_enter_the_directory_of_an_active_run(self):
        refused: list[str] = []

        def meanwhile(*args, **limits):
            if not refused:
                refused.append("")
                try:
                    self.run_into("other-corpus", 1, self.timed)
                except ValueError as error:
                    refused.append(str(error))
            return self.timed(*args, **limits)

        self.run_into("corpus", 2, meanwhile)
        self.assertEqual(
            refused[1:],
            [
                (
                    f"another run is writing to {self.out.resolve()}; "
                    "choose a new output directory"
                )
            ],
        )
        self.assertEqual(len(list((self.out / "raw").iterdir())), 6)

    def test_a_retry_succeeds_after_the_record_was_cut_off(self):
        written = Path.write_text

        def cut_off(path: Path, text: str, *args, **options):
            written(path, text[:20] if path.name == "run.json" else text)
            if path.name == "run.json":
                raise OSError("No space left on device")

        with (
            patch.object(Path, "replace", side_effect=OSError("No space left")),
            patch.object(Path, "write_text", cut_off),
            self.assertRaisesRegex(OSError, "No space left"),
        ):
            self.run_into("corpus", 1, self.timed)
        self.run_into("corpus", 1, self.timed)
        self.assertTrue((self.out / "run.json").exists())

    def test_a_retry_removes_the_raw_files_of_the_interrupted_attempt(self):
        def interrupted(*args, **limits):
            export = args[2]
            if export.name.startswith("round03"):
                export.with_suffix(".incomplete").write_text("{")
                raise KeyboardInterrupt
            return self.timed(*args, **limits)

        with self.assertRaises(KeyboardInterrupt):
            self.run_into("corpus", 3, interrupted)
        note = self.out / "raw" / "notes.md"
        note.write_text("mine")
        self.run_into("corpus", 1, self.timed)
        names = {path.name for path in (self.out / "raw").iterdir()}
        self.assertEqual(
            names,
            {f"round01-medium-{c.name}.json" for c in self.fixture.candidates}
            | {"notes.md"},
        )


if __name__ == "__main__":
    unittest.main()
