"""Time every built candidate on every scenario and record the raw samples.

Design, in the order it happens:

1. Pre-check. Each candidate runs each scenario once, under a wall-clock
   timeout and a peak-RSS watchdog. Its stdout and exit code are compared with
   the baseline's (JSON formats are compared structurally). A candidate that
   crashes, hangs or blows the memory cap is *excluded from timing* for that
   scenario and the report says so; a candidate whose output differs is still
   timed but flagged, because a faster program that computes something else is
   not a faster ShellCheck.

2. Timing. `rounds` rounds; in each round every scenario is run through one
   hyperfine invocation (`-N`, no shell) *per candidate*, with `runs` timed
   runs after `warmup` untimed ones. The candidate order is re-shuffled every
   round from a seeded PRNG, so slow drift of the machine (thermal state,
   background load, page cache) spreads evenly over all candidates. Rounds are kept apart in
   the output so the analysis can test for that drift.

   Why one hyperfine process per candidate: hyperfine reports memory from
   getrusage(RUSAGE_CHILDREN).ru_maxrss, which is the maximum over *all*
   children the hyperfine process has reaped so far. With
   several commands in one invocation every later command would report at
   least the largest peak of the commands before it (a small candidate that
   ran after a big one inherits the big one's number). A fresh hyperfine
   process per candidate makes each `memory_usage_byte` the candidate's own.
   The timing statistics are unaffected: same runs, warm-up, order and flags.

3. Everything (samples, per-run memory, exit codes, the pre-check, the
   environment, the candidate manifests, the corpus checksum) goes into
   <out>/run.json for analyze.py.

    bench run [--rounds 5] [--runs 10] [--warmup 3] [--seed 1] [--pin CPU]
          [--scenarios a,b] [--candidates x,y] [--max-rss-gib 4] [--timeout 600]
          [--corpus .bench/corpus] [--out .bench/results/<ts>]
"""

import argparse
import difflib
import fcntl
import hashlib
import json
import math
import os
import platform
import random
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
from collections.abc import Generator
from contextlib import contextmanager
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path, PurePosixPath
from typing import Any

from pydantic import JsonValue, TypeAdapter

from bench.candidates import STATE, Plan, write_model
from bench.schema import (
    Config,
    CorpusManifest,
    CorpusRef,
    Environment,
    HyperfineExport,
    HyperfineResult,
    JudgeReport,
    Manifest,
    Precheck,
    Round,
    Run,
    Samples,
    Scenario,
    ScenariosFile,
    Status,
)

HERE = Path(__file__).resolve().parent
BENCH = STATE
JSON: TypeAdapter[JsonValue] = TypeAdapter(JsonValue)
# How long a killed judge's pipes may stay open, and killed processes may take to go.
DRAIN_S = 5.0


def log(msg: str) -> None:
    print(f"\033[1;34m==> {msg}\033[0m", file=sys.stderr, flush=True)


def warn(msg: str) -> None:
    print(f"\033[1;33mwarning: {msg}\033[0m", file=sys.stderr, flush=True)


# --- processes and directories ------------------------------------------------


def kill_group(proc: subprocess.Popen[Any]) -> None:
    # Once the leader is reaped, its number can belong to somebody else.
    if proc.returncode is None:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def uses(pid: int, scratch: str) -> bool:
    """Whether the process was started with `scratch`, or a directory in it, as
    its TMPDIR. `conformance judge` gives its workers a directory in its own."""
    mark = f"TMPDIR={scratch}/".encode()
    try:
        environ = Path(f"/proc/{pid}/environ").read_bytes()
    except OSError:
        return False  # It is gone, or it is not ours.
    return any((entry + b"/").startswith(mark) for entry in environ.split(b"\0"))


def users_of(scratch: str) -> list[int]:
    pids = [int(entry.name) for entry in Path("/proc").glob("[0-9]*")]
    return [pid for pid in pids if uses(pid, scratch)]


def kill_user(pid: int, scratch: str) -> None:
    # The handle keeps meaning this process when its number gets a new owner.
    try:
        handle = os.pidfd_open(pid)
    except ProcessLookupError:
        return
    try:
        if uses(pid, scratch):
            signal.pidfd_send_signal(handle, signal.SIGKILL)
    except ProcessLookupError:
        pass
    finally:
        os.close(handle)


@contextmanager
def owned(argv: list[str], **options: Any) -> Generator[subprocess.Popen[Any]]:
    """Start `argv` in a process group and with a scratch directory of its own.

    Both are gone when the block ends, for whatever reason: a timeout, Ctrl-C
    (which never reaches another group), an error or a normal end. Every process
    below `argv` inherits the directory as TMPDIR, so that one which moved to
    another group is found as well."""
    with (
        tempfile.TemporaryDirectory(
            prefix="bench-", ignore_cleanup_errors=True
        ) as scratch,
        subprocess.Popen(
            argv,
            env={**os.environ, "TMPDIR": scratch},
            start_new_session=True,
            **options,
        ) as proc,
    ):
        try:
            yield proc
        finally:
            kill_group(proc)
            _ = proc.wait()
            deadline = time.monotonic() + DRAIN_S
            while (left := users_of(scratch)) and time.monotonic() < deadline:
                for pid in left:
                    kill_user(pid, scratch)
                time.sleep(0.01)


@contextmanager
def reserved(out: Path) -> Generator[None]:
    """Hold `out` for one run, without the files of an attempt that was cut off."""
    out.mkdir(parents=True, exist_ok=True)
    directory = os.open(out, os.O_RDONLY)
    try:
        try:
            # The lock ends with this process, however that ends.
            fcntl.flock(directory, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise ValueError(
                f"another run is writing to {out}; choose a new output directory"
            ) from error
        if (out / "run.json").exists():
            raise ValueError(
                f"{out} already contains a run; choose a new output directory"
            )
        (out / "raw").mkdir(exist_ok=True)
        for old in (out / "raw").glob("round[0-9]*-*"):
            if old.suffix in (".json", ".incomplete"):
                old.unlink()
        yield
    finally:
        os.close(directory)


# --- inputs -----------------------------------------------------------------


def load_candidates(
    prepared: Path,
    only: list[str] | None,
    config: Path | None = None,
    plan: Path | Plan | None = None,
) -> tuple[list[Manifest], str, list[str]]:
    from bench.candidates import plan_table, read_manifest, selected, specs

    notes: list[str] = []
    keys: dict[str, str] = {}
    if plan:
        if config is not None:
            raise ValueError("--config cannot be combined with --plan")
        resolved = (
            plan
            if isinstance(plan, Plan)
            else Plan.model_validate_json(plan.read_text())
        )
        table = plan_table(resolved)
        baseline = resolved.baseline
        notes = resolved.notes
        keys = {build.name: build.key for build in resolved.builds}
    else:
        table = specs(config or HERE / "candidates.toml")
        baseline = next(name for name, spec in table.items() if spec.baseline)
    names = selected(table, ",".join(only or []))
    if baseline not in names or len(names) < 2:
        raise ValueError(f"select {baseline} and at least one other candidate")
    found = [
        read_manifest(prepared / name, expected_key=keys.get(name)) for name in names
    ]
    if [manifest.name for manifest in found] != names:
        raise ValueError("prepared manifest names do not match candidate selection")
    return found, baseline, notes


def load_scenarios(
    corpus: Path, only: list[str] | None, manifest: CorpusManifest | None = None
) -> dict[str, Scenario]:
    with open(HERE / "scenarios.toml", "rb") as f:
        table = ScenariosFile.model_validate(tomllib.load(f)).scenarios
    if manifest is None:
        manifest = CorpusManifest.model_validate_json(
            (corpus / "corpus.json").read_text()
        )
    if only and set(only) - table.keys():
        raise ValueError(
            "unknown scenarios: " + ", ".join(sorted(set(only) - table.keys()))
        )
    out: dict[str, Scenario] = {}
    for name, sc in table.items():
        if only and name not in only:
            continue
        if sc.dataset and sc.dataset not in manifest.sources:
            if only:
                raise ValueError(
                    f"{name}: {sc.dataset} inputs missing; run bench corpus --omarchy --out {corpus}"
                )
            continue
        args: list[str] = []
        for a in sc.args:
            if any(ch in a for ch in "*?["):
                matches = sorted(
                    filename
                    for filename in manifest.files
                    if PurePosixPath(filename).full_match(a)
                )
                if not matches:
                    sys.exit(
                        f"bench: scenario {name}: glob {a!r} matches nothing in {corpus}"
                    )
                args.extend(matches)
            else:
                args.append(a)
        fmt = "tty"
        if "-f" in args:
            fmt = args[args.index("-f") + 1]
        out[name] = Scenario(
            description=sc.description,
            args=args,
            format=fmt,
            label=sc.label,
            cwd=manifest.sources[sc.dataset].prefix if sc.dataset else "",
            max_run_seconds=sc.max_run_seconds,
        )
    if not out:
        sys.exit("bench: no scenarios selected")
    return out


def environment(hyperfine: str) -> Environment:
    try:
        version: str | None = subprocess.run(
            [hyperfine, "--version"], capture_output=True, text=True, check=True
        ).stdout.strip()
    except OSError:
        version = None
    cpu_model: str | None = None
    try:
        with open("/proc/cpuinfo") as f:
            for line in f:
                if line.startswith("model name"):
                    cpu_model = line.split(":", 1)[1].strip()
                    break
    except OSError:
        pass
    mem_total_kib: int | None = None
    try:
        with open("/proc/meminfo") as f:
            for line in f:
                if line.startswith("MemTotal"):
                    mem_total_kib = int(line.split()[1])
                    break
    except OSError:
        pass
    loadavg: tuple[float, float, float] | None = None
    try:
        loadavg = os.getloadavg()
    except OSError:
        pass
    gov = Path("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor")
    return Environment(
        hostname=platform.node(),
        kernel=platform.release(),
        os=platform.platform(),
        arch=platform.machine(),
        python=platform.python_version(),
        cpu_count=os.cpu_count(),
        ci=bool(os.environ.get("CI")),
        github={
            k: os.environ[k]
            for k in (
                "GITHUB_RUN_ID",
                "GITHUB_REPOSITORY",
                "GITHUB_SHA",
                "RUNNER_NAME",
                "ImageOS",
            )
            if k in os.environ
        },
        hyperfine=version,
        cpu_model=cpu_model,
        mem_total_kib=mem_total_kib,
        loadavg_at_start=loadavg,
        cpu_governor=gov.read_text().strip() if gov.exists() else None,
    )


# --- pre-check ----------------------------------------------------------------


@dataclass(frozen=True)
class Guarded:
    exit: int | None
    signal: int | None
    wall_s: float
    peak_rss_bytes: int
    killed: str | None


@dataclass
class WatchdogState:
    reason: str | None = None
    peak_rss: int = 0


@dataclass
class CandidateBudget:
    seconds: float
    spent_s: float = 0.0
    exhausted: bool = False

    @property
    def remaining(self) -> float:
        # Leave time for process-group termination and reaping at the boundary.
        return (
            0.0
            if self.exhausted
            else max(0.0, self.seconds - self.spent_s - min(0.1, self.seconds / 10))
        )

    @property
    def reason(self) -> str:
        return f"total candidate measurement budget of {self.seconds:g}s exhausted"


def run_guarded(
    cmd: list[str], cwd: Path, timeout: float, max_rss: int, stdout: Path, stderr: Path
) -> Guarded:
    """Measure from a small native supervisor, avoiding Python's pre-exec RSS floor.

    GNU time records the completed command's peak. The watchdog bounds elapsed
    time and process-tree RSS, retaining sampled memory when the group is killed.
    """
    timer = Path("/usr/bin/time")
    if not timer.is_file():
        found = shutil.which("gtime") or shutil.which("time")
        if not found:
            raise ValueError("pre-check memory accounting requires GNU time")
        timer = Path(found)
    memory = stdout.with_suffix(".rss").resolve()
    memory.unlink(missing_ok=True)
    watch = WatchdogState()
    done = threading.Event()
    start = time.perf_counter()
    with (
        open(stdout, "wb") as out,
        open(stderr, "wb") as err,
        owned(
            [str(timer), "-q", "-f", "%M", "-o", str(memory), "--", *cmd],
            cwd=cwd,
            stdout=out,
            stderr=err,
        ) as proc,
    ):
        own_pid = os.getpid()
        have_children = Path(f"/proc/{own_pid}/task/{own_pid}/children").is_file()

        def watchdog() -> None:
            while not done.is_set():
                total = 0
                if have_children:
                    pending = [proc.pid]
                else:
                    pending = []
                    for stat in Path("/proc").glob("[0-9]*/stat"):
                        try:
                            fields = stat.read_text().rsplit(")", 1)[1].split()
                            # After comm: state, ppid, pgrp.
                            if int(fields[2]) == proc.pid:
                                pending.append(int(stat.parent.name))
                        except OSError, IndexError, ValueError:
                            continue
                seen: set[int] = set()
                while pending:
                    pid = pending.pop()
                    if pid in seen:
                        continue
                    seen.add(pid)
                    try:
                        for line in (
                            Path(f"/proc/{pid}/status").read_text().splitlines()
                        ):
                            if line.startswith("VmRSS:"):
                                total += int(line.split()[1]) * 1024
                        if have_children:
                            pending.extend(
                                int(child)
                                for child in Path(f"/proc/{pid}/task/{pid}/children")
                                .read_text()
                                .split()
                            )
                    except OSError:
                        pass
                watch.peak_rss = max(watch.peak_rss, total)
                if time.perf_counter() - start > timeout:
                    watch.reason = f"timeout after {timeout:g}s"
                elif total > max_rss:
                    watch.reason = f"process-tree RSS exceeded {max_rss / 2**30:g} GiB"
                if watch.reason:
                    kill_group(proc)
                    return
                done.wait(0.02)

        thread = threading.Thread(target=watchdog, daemon=True)
        thread.start()
        try:
            proc.wait(timeout=max(0, timeout - (time.perf_counter() - start)))
        except subprocess.TimeoutExpired:
            kill_group(proc)
            proc.wait()
        finally:
            wall = time.perf_counter() - start
            done.set()
            thread.join()
    if watch.reason or wall >= timeout:
        rss = watch.peak_rss
    else:
        value = memory.read_text().strip() if memory.is_file() else ""
        if not value.isdecimal():
            raise ValueError("GNU time did not record a valid peak RSS")
        rss = int(value) * 1024
    if not watch.reason:
        if wall >= timeout:
            watch.reason = f"timeout after {timeout:g}s"
        elif rss > max_rss:
            watch.reason = f"recorded peak RSS exceeded {max_rss / 2**30:g} GiB"
    return Guarded(
        exit=proc.returncode if proc.returncode >= 0 else None,
        signal=-proc.returncode if proc.returncode < 0 else None,
        wall_s=wall,
        peak_rss_bytes=rss,
        killed=watch.reason,
    )


def classify(g: Guarded, max_run: float) -> tuple[Status, str | None]:
    # ShellCheck exits 0 (clean) or 1 (findings); anything else is a failure.
    if g.killed:
        return "failed", g.killed
    if g.signal is not None:
        return "failed", f"killed by signal {g.signal}"
    if g.exit not in (0, 1):
        return "failed", f"exit code {g.exit}"
    if g.wall_s > max_run:
        # Correct but too slow to sample dozens of times inside the budget:
        # keep this one measurement, skip the rounds.
        return (
            "slow",
            f"one run took {g.wall_s:.1f}s, over the {max_run:g}s per-run budget; timed once only",
        )
    return "ok", None


def canonical(fmt: str, data: bytes) -> bytes:
    if fmt in ("json", "json1"):
        try:
            return json.dumps(
                JSON.validate_json(data), sort_keys=True, indent=1
            ).encode()
        except ValueError:
            return data
    return data


def precheck(
    candidates: list[Manifest],
    baseline: str,
    scenarios: dict[str, Scenario],
    corpus: Path,
    out: Path,
    timeout: float,
    max_rss: int,
    pin: str | None,
    max_run: float,
    budgets: dict[str, CandidateBudget] | None = None,
) -> dict[str, dict[str, Precheck]]:
    budgets = budgets or {}
    results: dict[str, dict[str, Precheck]] = {s: {} for s in scenarios}
    # A run that was cut off left its evidence here, and a file that this run
    # does not write again would pass for its own.
    for old in (out / "precheck").glob("*/*"):
        if old.name.endswith((".stdout", ".stderr", ".rss", ".diff", ".judge.json")):
            old.unlink()

    def check(sname: str, c: Manifest) -> None:
        sc = scenarios[sname]
        pdir = out / "precheck" / sname
        pdir.mkdir(parents=True, exist_ok=True)
        budget = budgets.get(c.name)
        if budget and budget.remaining <= 0:
            results[sname][c.name] = Precheck(
                exit=None,
                signal=None,
                wall_s=0,
                peak_rss_bytes=0,
                killed=None,
                stdout_bytes=0,
                stdout_sha256="",
                stderr_head="",
                status="skipped",
                reason=budget.reason,
                parity="unknown",
            )
            log(f"pre-check {sname:12s} {c.name:10s} skipped: {budget.reason}")
            return
        limit = min(timeout, budget.remaining) if budget else timeout
        started = time.perf_counter()
        try:
            g = run_guarded(
                scenario_command(c, sc, pin),
                corpus / sc.cwd,
                limit,
                max_rss,
                pdir / f"{c.name}.stdout",
                pdir / f"{c.name}.stderr",
            )
        finally:
            if budget:
                budget.spent_s += time.perf_counter() - started
        stdout = (pdir / f"{c.name}.stdout").read_bytes()
        status, reason = classify(g, sc.max_run_seconds or max_run)
        if budget and limit < timeout and g.killed and g.killed.startswith("timeout"):
            status, reason = "limited", budget.reason + "; sweep did not complete"
            budget.exhausted = True
        r = Precheck(
            exit=g.exit,
            signal=g.signal,
            wall_s=g.wall_s,
            peak_rss_bytes=g.peak_rss_bytes,
            killed=g.killed,
            stdout_bytes=len(stdout),
            stdout_sha256=hashlib.sha256(stdout).hexdigest(),
            stderr_head=(pdir / f"{c.name}.stderr").read_text(errors="replace")[:2000],
            status=status,
            reason=reason,
            parity="unknown",
        )
        results[sname][c.name] = r
        log(
            f"pre-check {sname:12s} {c.name:10s} {r.status:6s} {r.wall_s:7.3f}s  rss {r.peak_rss_bytes / 2**20:8.1f} MiB  exit {r.exit}  {r.reason or ''}"
        )

    # Give a capped candidate its complete GCC sweep before overlapping groups
    # can spend the allowance. All other candidates retain the normal order.
    if "omarchy-all" in scenarios:
        for c in candidates:
            if c.name in budgets:
                check("omarchy-all", c)

    for sname, sc in scenarios.items():
        pdir = out / "precheck" / sname
        for c in candidates:
            if c.name not in results[sname]:
                check(sname, c)

        base = results[sname][baseline]
        oracle = next(c.binary for c in candidates if c.name == baseline)
        base_out = (
            canonical(sc.format, (pdir / f"{baseline}.stdout").read_bytes())
            if base.status in ("ok", "slow")
            else b""
        )
        for c in candidates:
            r = results[sname][c.name]
            if c.name == baseline:
                r.parity = "baseline"
                continue
            if base.status not in ("ok", "slow") or r.status not in ("ok", "slow"):
                continue
            mine = canonical(sc.format, (pdir / f"{c.name}.stdout").read_bytes())
            same = mine == base_out and r.exit == base.exit
            r.parity = "identical" if same else "differs"
            if not same and r.exit == base.exit and c.judge:
                budget = budgets.get(c.name)
                limit = min(timeout, budget.remaining) if budget else timeout
                if limit > 0:
                    started = time.perf_counter()
                    try:
                        sanctioned = judged(
                            c.judge,
                            oracle,
                            sc,
                            corpus / sc.cwd,
                            pdir / f"{c.name}.judge.json",
                            limit,
                        )
                    finally:
                        if budget:
                            budget.spent_s += time.perf_counter() - started
                    if sanctioned is not None:
                        r.parity = "sanctioned"
                        r.deviations = sanctioned
            if not same:
                diff = difflib.unified_diff(
                    base_out.decode(errors="replace").splitlines(),
                    mine.decode(errors="replace").splitlines(),
                    fromfile=f"{baseline} (exit {base.exit})",
                    tofile=f"{c.name} (exit {r.exit})",
                    lineterm="",
                    n=1,
                )
                lines = list(diff)
                r.diff_lines = sum(
                    1 for l in lines if l[:1] in "+-" and l[:3] not in ("+++", "---")
                )
                _ = (pdir / f"{c.name}.diff").write_text("\n".join(lines) + "\n")
                if r.parity == "sanctioned":
                    log(
                        f"{sname}: {c.name} differs from {baseline} only by sanctioned deviations: {', '.join(r.deviations)}"
                    )
                else:
                    warn(
                        f"{sname}: {c.name} output differs from {baseline} ({r.diff_lines} lines; see {pdir / (c.name + '.diff')})"
                    )
    return results


# --- timing -------------------------------------------------------------------


def wrap(pin: str | None, cmd: list[str]) -> list[str]:
    return ["taskset", "-c", pin, *cmd] if pin else cmd


def scenario_args(scenario: Scenario) -> list[str]:
    """The scenario's arguments relative to its working directory."""
    prefix = scenario.cwd.rstrip("/") + "/" if scenario.cwd else ""
    return [arg.removeprefix(prefix) if prefix else arg for arg in scenario.args]


def scenario_command(
    candidate: Manifest, scenario: Scenario, pin: str | None
) -> list[str]:
    return wrap(pin, [candidate.binary, *scenario_args(scenario)])


def judged(
    judge: str, oracle: str, scenario: Scenario, cwd: Path, report: Path, timeout: float
) -> list[str] | None:
    """The sanctioned deviation ids when the judge finds every file of the
    scenario identical to the oracle or sanctioned, else None.

    `report` exists only when the judge ended by itself, with one verdict for
    every file and the exit status that belongs to them. The judge's standard
    error goes to `*.judge.stderr` next to it. A judge that did anything else
    leaves no JSON; all that it printed is in the second file."""
    notes = report.with_suffix(".stderr")
    report.unlink(missing_ok=True)
    shell: str | None = None
    files: list[str] = []
    args = iter(scenario_args(scenario))
    for arg in args:
        if arg in ("-s", "--shell"):
            shell = next(args, None)
        elif arg in ("-f", "--format"):
            _ = next(args, None)
        elif not arg.startswith("-"):
            files.append(arg)
    argv = [judge, "judge", "--oracle", oracle]
    if shell:
        argv += ["--shell", shell]
    problem: str | None = None
    with owned(
        argv,
        cwd=cwd,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    ) as proc:
        try:
            stdout, stderr = proc.communicate(
                ("\n".join(files) + "\n").encode(), timeout=timeout
            )
        except subprocess.TimeoutExpired:
            problem = f"timed out after {timeout:g}s"
            kill_group(proc)
            # What the pipes still hold is part of the evidence. A process that
            # the judge started in another group can keep them open.
            incomplete = b""
            try:
                stdout, stderr = proc.communicate(timeout=DRAIN_S)
            except subprocess.TimeoutExpired as error:
                stdout, stderr = error.stdout or b"", error.stderr or b""
                incomplete = b"output is incomplete: a process that the judge started kept it open\n"
            stderr += b"\njudge timed out\n" + incomplete
    try:
        verdicts = JudgeReport.model_validate_json(stdout)
    except ValueError:
        verdicts = JudgeReport(files=[])
        problem = problem or (
            f"exited {proc.returncode}" if proc.returncode else "returned invalid JSON"
        )
    differs = any(file.verdict == "differs" for file in verdicts.files)
    if problem is None:
        if proc.returncode not in (0, 1):
            problem = f"exited {proc.returncode}"
        elif not files or sorted(file.path for file in verdicts.files) != sorted(
            set(files)
        ):
            problem = "did not report once on every workload file"
        elif proc.returncode != int(differs):
            # The judge ends with 1 after a report with a difference, and only then.
            problem = f"exited {proc.returncode} against its own report"
    if problem:
        _ = notes.write_bytes(stdout + stderr)
        warn(f"judge {problem}; see {notes}")
        return None
    _ = notes.write_bytes(stderr)
    write_model(report, verdicts)
    if differs:
        return None
    return sorted({d for f in verdicts.files for d in f.deviations})


class TimedRoundTimeout(ValueError):
    """A candidate outgrew its sampling budget; its pre-check remains valid."""

    def __init__(self, message: str, candidate_limited: bool = False):
        super().__init__(message)
        self.candidate_limited = candidate_limited


def hyperfine_one(
    hyperfine: str,
    corpus: Path,
    export: Path,
    warmup: int,
    runs: int,
    name: str,
    cmd: list[str],
    timeout: float = 600.0,
    *,
    wall_timeout: float | None = None,
) -> HyperfineResult:
    """One hyperfine process for ONE command, so its `memory_usage_byte` (the
    cumulative RUSAGE_CHILDREN maximum of that process) belongs to this command
    alone. Returns the command's entry of hyperfine's JSON export."""
    argv = [
        hyperfine,
        "-N",
        "--warmup",
        str(warmup),
        "--runs",
        str(runs),
        "--ignore-failure",
        "--style",
        "none",
        "--output",
        "null",
        "--export-json",
        str(export),
        "-n",
        name,
        shlex.join(cmd),
    ]
    # hyperfine warns about every non-zero exit (ShellCheck exits 1 on findings); keep its stderr unless it actually fails.
    batch_limit = (runs + warmup) * timeout + 10
    limit = min(batch_limit, wall_timeout) if wall_timeout is not None else batch_limit
    try:
        with owned(
            argv,
            cwd=corpus,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        ) as proc:
            _, stderr = proc.communicate(timeout=limit)
    except subprocess.TimeoutExpired as error:
        if export.exists():
            export.rename(export.with_suffix(".incomplete"))
        raise TimedRoundTimeout(
            f"{name}: timed round exceeded its {error.timeout:g}s execution budget",
            candidate_limited=wall_timeout is not None and wall_timeout <= batch_limit,
        ) from error
    if proc.returncode != 0:
        raise ValueError(f"hyperfine failed ({proc.returncode}):\n{stderr}")
    return HyperfineExport.model_validate_json(export.read_text()).results[0]


class Args(argparse.Namespace):
    config: Path | None = None
    plan: Path | None = None
    prepared: Path = BENCH / "prepared"
    corpus: Path = BENCH / "corpus"
    out: Path | None = None
    rounds: int = 5
    runs: int = 10
    warmup: int = 3
    seed: int = 1
    scenarios: str = ""
    candidates: str = ""
    pin: str | None = None
    max_rss_gib: float | None = None
    timeout: float | None = None
    max_run_seconds: float | None = None
    h2r_budget_seconds: float = 600.0
    hyperfine: str = shutil.which("hyperfine") or "hyperfine"


def parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(
        description=(__doc__ or "").split("\n\n")[0],
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    _ = ap.add_argument("--config", type=Path)
    _ = ap.add_argument(
        "--plan",
        type=Path,
        help="resolved plan written by bench prepare; supplies candidates, baseline and notes",
    )
    _ = ap.add_argument("--prepared", type=Path)
    _ = ap.add_argument("--corpus", type=Path)
    _ = ap.add_argument("--out", type=Path)
    _ = ap.add_argument("--rounds", type=int)
    _ = ap.add_argument("--runs", type=int)
    _ = ap.add_argument("--warmup", type=int)
    _ = ap.add_argument("--seed", type=int)
    _ = ap.add_argument("--scenarios", help="comma-separated subset")
    _ = ap.add_argument("--candidates", help="comma-separated subset")
    _ = ap.add_argument(
        "--pin", help="CPU to pin every benchmarked process to (taskset)"
    )
    _ = ap.add_argument(
        "--max-rss-gib",
        type=float,
        help="pre-check memory cap (default: physical RAM minus 1 GiB)",
    )
    _ = ap.add_argument(
        "--timeout",
        type=float,
        help="override pre-check wall-clock cap, seconds (default: 600 synthetic-only, 1200 with Omarchy)",
    )
    _ = ap.add_argument(
        "--max-run-seconds",
        type=float,
        help="override workload sampling budgets (default: 15s synthetic, 60s Omarchy); slower candidates are timed once only",
    )
    _ = ap.add_argument("--hyperfine")
    _ = ap.add_argument(
        "--h2r-budget-seconds",
        type=float,
        help="total h2r measurement time across pre-checks, warm-ups and timed runs (default: 600s); prioritize the complete Omarchy GCC sweep",
    )
    return ap


def main(argv: list[str] | None = None) -> Path:
    args = parser().parse_args(argv, namespace=Args())
    from bench.corpus import corpus_lock

    with corpus_lock(args.corpus):
        return measure(args)


def measure(args: Args, resolved_plan: Plan | None = None) -> Path:
    if args.warmup < 0 or any(
        value is not None and (not math.isfinite(value) or value <= 0)
        for value in (
            args.timeout,
            args.max_run_seconds,
            args.max_rss_gib,
            args.h2r_budget_seconds,
        )
    ):
        raise ValueError(
            "warmup must be nonnegative and execution limits must be positive"
        )
    if args.rounds < 1 or args.runs < 1:
        sys.exit("bench: --rounds and --runs must be at least 1")
    if args.rounds * args.runs < 20:
        warn(
            f"only {args.rounds * args.runs} samples per candidate; confidence intervals will be wide"
        )
    if args.pin is not None and not shutil.which("taskset"):
        sys.exit("bench: --pin needs taskset (util-linux)")

    max_rss_gib = args.max_rss_gib
    if max_rss_gib is None:
        total = 0
        try:
            with open("/proc/meminfo") as f:
                total = next(
                    int(ln.split()[1]) * 1024 for ln in f if ln.startswith("MemTotal")
                )
        except OSError, StopIteration:
            pass
        max_rss_gib = max(1.0, total / 2**30 - 1) if total else 4.0

    bytes_limit = max_rss_gib * 2**30
    if not math.isfinite(bytes_limit) or bytes_limit < 1:
        raise ValueError("--max-rss-gib must represent a finite positive byte limit")
    max_rss_bytes = int(bytes_limit)

    corpus_manifest = args.corpus / "corpus.json"
    if not corpus_manifest.exists():
        sys.exit(
            f"bench: {corpus_manifest} missing; run `mise -E bench exec -- bench corpus --out .bench/corpus` first"
        )
    corpus_info = CorpusManifest.model_validate_json(corpus_manifest.read_text())

    out = (
        args.out or BENCH / "results" / datetime.now(UTC).strftime("%Y%m%dT%H%M%S.%fZ")
    ).resolve()
    with reserved(out):
        return record(args, resolved_plan, corpus_info, out, max_rss_gib, max_rss_bytes)


def record(
    args: Args,
    resolved_plan: Plan | None,
    corpus_info: CorpusManifest,
    out: Path,
    max_rss_gib: float,
    max_rss_bytes: int,
) -> Path:
    """Measure into `out`, which the caller holds."""
    corpus = args.corpus.resolve()
    only_c = [s for s in args.candidates.split(",") if s] or None
    only_s = [s for s in args.scenarios.split(",") if s] or None
    candidates, baseline, notes = load_candidates(
        args.prepared, only_c, args.config, resolved_plan or args.plan
    )
    scenarios = load_scenarios(corpus, only_s, corpus_info)
    timeout = args.timeout or (
        1200.0 if any(scenario.cwd for scenario in scenarios.values()) else 600.0
    )
    if args.max_run_seconds is not None:
        scenarios = {
            name: scenario.model_copy(update={"max_run_seconds": args.max_run_seconds})
            for name, scenario in scenarios.items()
        }
    for filename, entry in corpus_info.files.items():
        if hashlib.sha256((corpus / filename).read_bytes()).hexdigest() != entry.sha256:
            raise ValueError(f"corpus file changed: {filename}; regenerate the corpus")
    env = environment(args.hyperfine)
    log(
        f"{len(candidates)} candidates ({', '.join(c.name for c in candidates)}; baseline {baseline}), "
        + f"{len(scenarios)} scenarios, {args.rounds} rounds x {args.runs} runs (+{args.warmup} warm-up) -> {out}"
    )
    if env.loadavg_at_start and env.loadavg_at_start[0] > 1.0:
        warn(
            f"1-minute load average is {env.loadavg_at_start[0]:.2f}; something else is using this machine"
        )

    budgets = {
        c.name: CandidateBudget(args.h2r_budget_seconds)
        for c in candidates
        if c.name == "h2r"
    }
    checks = precheck(
        candidates,
        baseline,
        scenarios,
        corpus,
        out,
        timeout,
        max_rss_bytes,
        args.pin,
        args.max_run_seconds or 15.0,
        budgets,
    )

    rng = random.Random(args.seed)
    samples: dict[str, dict[str, Samples]] = {
        s: {c.name: Samples() for c in candidates} for s in scenarios
    }
    eligible = {
        s: [c for c in candidates if checks[s][c.name].status == "ok"]
        for s in scenarios
    }
    for s, cs in eligible.items():
        if len(cs) < 2:
            warn(
                f"scenario {s}: fewer than two candidates passed the pre-check; it will be measured but not compared"
            )

    started = time.time()
    for rnd in range(1, args.rounds + 1):
        for sname, sc in scenarios.items():
            order = eligible[sname][:]
            rng.shuffle(order)
            if not order:
                continue
            summary: list[str] = []
            for pos, c in enumerate(order):
                cmd = scenario_command(c, sc, args.pin)
                export = out / "raw" / f"round{rnd:02d}-{sname}-{c.name}.json"
                entry = samples[sname][c.name]
                budget = budgets.get(c.name)
                if budget and budget.remaining <= 0:
                    entry.stop_reason = budget.reason + "; showing initial sweep only"
                    eligible[sname].remove(c)
                    continue
                kwargs = {"wall_timeout": budget.remaining} if budget else {}
                candidate_started = time.perf_counter()
                try:
                    res = hyperfine_one(
                        args.hyperfine,
                        corpus / sc.cwd,
                        export,
                        args.warmup,
                        args.runs,
                        c.name,
                        cmd,
                        min(
                            timeout, sc.max_run_seconds or args.max_run_seconds or 15.0
                        ),
                        **kwargs,
                    )
                except TimedRoundTimeout as error:
                    if budget and error.candidate_limited:
                        budget.exhausted = True
                    entry.stop_reason = (
                        f"sampling stopped in round {rnd}: {budget.reason if budget and error.candidate_limited else error}; "
                        f"{entry.n} completed samples retained in raw data; showing initial sweep only"
                    )
                    eligible[sname].remove(c)
                    warn(f"{sname}: {entry.stop_reason}")
                    summary.append(f"{c.name} sampling stopped")
                    continue
                finally:
                    if budget:
                        budget.spent_s += time.perf_counter() - candidate_started
                entry.times.extend(res.times)
                entry.memory_bytes.extend(res.memory_usage_byte)
                entry.exit_codes.extend(res.exit_codes)
                entry.rounds.append(
                    Round(
                        round=rnd,
                        position=pos,
                        times=res.times,
                        memory_bytes=res.memory_usage_byte,
                        user_mean=res.user,
                        system_mean=res.system,
                    )
                )
                summary.append(f"{c.name} {res.mean * 1000:8.1f}ms")
            elapsed = time.time() - started
            log(
                f"round {rnd}/{args.rounds} {sname:12s} [{' > '.join(c.name for c in order)}]  "
                + "  ".join(summary)
                + f"   ({elapsed:.0f}s elapsed)"
            )

    run = Run(
        version=2,
        created=datetime.now(UTC).isoformat(timespec="seconds"),
        config=Config(
            rounds=args.rounds,
            runs=args.runs,
            warmup=args.warmup,
            seed=args.seed,
            pin=args.pin,
            max_rss_gib=max_rss_gib,
            timeout_s=timeout,
            max_run_s=args.max_run_seconds or 15.0,
            hyperfine_flags=["-N", "--ignore-failure", "--output", "null"],
            # one hyperfine process per candidate per round: memory_bytes are per candidate
            memory_isolated=True,
            candidate_budget_s={
                name: budget.seconds for name, budget in budgets.items()
            },
        ),
        environment=env,
        baseline=baseline,
        candidates=candidates,
        corpus=CorpusRef(
            dir=str(corpus),
            sha256=corpus_info.sha256,
            seed=corpus_info.seed,
            files={k: v.lines for k, v in corpus_info.files.items()},
            sources=corpus_info.sources,
        ),
        scenarios=scenarios,
        precheck=checks,
        samples=samples,
        elapsed_s=time.time() - started,
        candidate_elapsed_s={name: budget.spent_s for name, budget in budgets.items()},
        notes=notes,
    )
    # `reserved` takes this file as a finished run, so half of one must not exist.
    write_model(out / "run.json", run)
    log(f"wrote {out / 'run.json'} ({run.elapsed_s:.0f}s of timing)")
    return out


if __name__ == "__main__":
    main()
