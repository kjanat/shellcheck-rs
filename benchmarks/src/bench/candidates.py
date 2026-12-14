"""Prepare exact candidate identities; reuse binaries before invoking build tools."""

import argparse
import fcntl
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib
from collections.abc import Generator
from contextlib import contextmanager
from pathlib import Path
from typing import Any

from pydantic import BaseModel

from bench.schema import CandidatesFile, CandidateSpec, Manifest

ROOT = Path.cwd()
STATE = ROOT / ".bench"
# Bump when the preparation recipe or its artifact contract changes.
RECIPE = 6


class Build(BaseModel):
    name: str
    spec: CandidateSpec
    source: str | None = None
    pin: str = ""
    dirty: bool = False
    source_sha256: str = ""
    binary: str | None = None
    binary_sha256: str | None = None
    managed: bool = False
    supplied: bool = False
    key: str
    layers_key: str


class Plan(BaseModel):
    version: int = RECIPE
    baseline: str
    builds: list[Build]
    notes: list[str] = []


def plan_table(plan: Plan) -> dict[str, CandidateSpec]:
    return {build.name: build.spec for build in plan.builds}


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def identity(data: object) -> str:
    return digest(json.dumps(data, sort_keys=True, separators=(",", ":")).encode())


def command(argv: list[str], cwd: Path | None = None) -> str:
    result = subprocess.run(
        argv, cwd=cwd, capture_output=True, text=True, check=False, timeout=120
    )
    if result.returncode:
        raise ValueError(f"{' '.join(argv)} failed:\n{result.stderr.strip()}")
    return result.stdout.strip()


def git(source: Path, *args: str) -> str:
    return command(["git", "-C", str(source), *args])


def git_bytes(source: Path, *args: str) -> bytes:
    return subprocess.run(
        ["git", "--no-replace-objects", "-C", str(source), *args],
        capture_output=True,
        check=True,
        timeout=120,
    ).stdout


def release_version(version_output: str) -> str:
    return next(
        (
            line.partition(":")[2].strip()
            for line in version_output.splitlines()
            if line.startswith("version:")
        ),
        version_output,
    )


def tag_commit(repo: str, tag: str) -> str:
    plain, peeled = f"refs/tags/{tag}", f"refs/tags/{tag}^{{}}"
    refs: dict[str, str] = {}
    for line in command(["git", "ls-remote", repo, plain, peeled]).splitlines():
        sha, _, ref = line.partition("\t")
        refs[ref] = sha
    sha = refs.get(peeled) or refs.get(plain)
    if not sha:
        raise ValueError(f"{repo} has no tag {tag}")
    return sha


@contextmanager
def locked(state: Path, name: str) -> Generator[None]:
    directory = state / "locks"
    directory.mkdir(parents=True, exist_ok=True)
    with (directory / f"{name}.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def write_model(path: Path, value: BaseModel) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(
        mode="w", dir=path.parent, prefix=f".{path.name}.", delete=False
    ) as file:
        temp = Path(file.name)
        try:
            _ = file.write(value.model_dump_json(indent=2) + "\n")
            file.close()
            temp.replace(path)
        finally:
            temp.unlink(missing_ok=True)


def specs(path: Path) -> dict[str, CandidateSpec]:
    with path.open("rb") as file:
        table = CandidatesFile.model_validate(tomllib.load(file)).candidates
    if not table or sum(spec.baseline for spec in table.values()) != 1:
        raise ValueError("candidate configuration needs exactly one baseline")
    for name in table:
        if not name or any(
            c not in "abcdefghijklmnopqrstuvwxyz0123456789-_" for c in name
        ):
            raise ValueError(f"invalid candidate name: {name!r}")
    return table


def selected(table: dict[str, CandidateSpec], names: str) -> list[str]:
    result = names.split(",") if names else list(table)
    unknown = set(result) - table.keys()
    if unknown:
        raise ValueError(f"unknown candidates: {', '.join(sorted(unknown))}")
    return list(dict.fromkeys(result))


def overrides(values: list[str], table: dict[str, CandidateSpec]) -> dict[str, Path]:
    result: dict[str, Path] = {}
    for value in values:
        name, separator, path = value.partition("=")
        if not separator or not path or name not in table or name in result:
            raise ValueError(f"expected a unique configured NAME=PATH, got {value!r}")
        result[name] = Path(path).resolve()
    return result


def source_identity(source: Path) -> tuple[str, bool, str]:
    pin = git(source, "rev-parse", "HEAD")
    dirty = bool(git(source, "status", "--porcelain", "--untracked-files=all"))
    # Include local additions and deletions, not just HEAD. Never print source contents.
    source = source.resolve()
    names = os.fsdecode(
        git_bytes(
            source, "ls-files", "--cached", "--others", "--exclude-standard", "-z"
        )
    )
    hashes: list[tuple[str, str]] = []
    for name in sorted(set(names.split("\0")) - {""}):
        path = source / name
        if path.name.startswith(".env") or path.suffix.lower() in (
            ".pem",
            ".key",
            ".p12",
            ".pfx",
        ):
            raise ValueError(
                f"protected file in source inputs: {name}; exclude it from the build checkout"
            )
        if path.is_symlink():
            target = path.resolve()
            if not target.is_relative_to(source):
                raise ValueError(f"source symlink points outside checkout: {name}")
            if not target.is_file():
                raise ValueError(
                    f"source symlink must resolve to a regular file: {name}"
                )
            if target.name.startswith(".env") or target.suffix.lower() in (
                ".pem",
                ".key",
                ".p12",
                ".pfx",
            ):
                raise ValueError(f"protected symlink target in source inputs: {name}")
            value = identity([
                os.readlink(path),
                digest(target.read_bytes()),
                target.stat().st_mode & 0o111,
            ])
        elif path.is_file():
            value = digest(path.read_bytes())
        else:
            value = "deleted"
        mode = str(path.lstat().st_mode & 0o111) if path.exists() else "0"
        hashes.append((name, value + ":" + mode))
    return pin, dirty, identity(hashes)


def local_origin(repo: str, base: Path = ROOT) -> str:
    # Git treats a colon before the first slash as a transport prefix.
    if ":" in repo.partition("/")[0]:
        return repo
    return str((base / repo).resolve())


def checkout_revision(
    source: Path, repo: str, ref: str, *, exact: bool = False
) -> None:
    def update(directory: Path) -> None:
        current = git(directory, "rev-parse", "HEAD")
        if exact:
            if current == ref:
                return
            if (
                subprocess.run(
                    [
                        "git",
                        "-C",
                        str(directory),
                        "cat-file",
                        "-e",
                        f"{ref}^{{commit}}",
                    ],
                    capture_output=True,
                    check=False,
                ).returncode
                == 0
            ):
                git(directory, "checkout", "--detach", ref)
                return
        command(["git", "-C", str(directory), "fetch", "--no-tags", "origin", ref])
        pin = git(directory, "rev-parse", "FETCH_HEAD")
        if exact and pin != ref:
            raise ValueError(f"{directory}: expected {ref}, fetched {pin}")
        git(directory, "checkout", "--detach", pin)

    repo = local_origin(repo)
    if source.exists():
        if (
            local_origin(git(source, "config", "--get", "remote.origin.url"), source)
            != repo
        ):
            raise ValueError(f"{source}: managed checkout origin differs from {repo}")
        if git(source, "status", "--porcelain", "--untracked-files=all"):
            raise ValueError(
                f"managed checkout {source} is dirty; use --source for local work"
            )
        update(source)
        return

    source.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=source.parent) as staging:
        clone = Path(staging) / "checkout"
        command([
            "git",
            "clone",
            "--no-checkout",
            "--filter=blob:none",
            repo,
            str(clone),
        ])
        if exact and git(clone, "rev-parse", "HEAD") == ref:
            git(clone, "checkout", "--detach", ref)
        else:
            update(clone)
        clone.rename(source)


def checkout(state: Path, name: str, spec: CandidateSpec) -> Path:
    source = state / "checkouts" / name
    checkout_revision(source, str(spec.repo), spec.ref)
    return source


def toolchain_root(source: Path) -> Path:
    """Where a candidate's unlocked tool versions come from.

    A candidate whose checkout ships the active `mise.<env>.toml` builds with
    its own pins, so a pull request that bumps them leaves its base revision
    on the old toolchain. Every other candidate uses the harness config.
    """
    environments = [name for name in os.environ.get("MISE_ENV", "").split(",") if name]
    if any((source / f"mise.{name}.toml").is_file() for name in environments):
        return source
    return ROOT


def harness_versions(root: Path = ROOT) -> dict[str, str]:
    if root != ROOT:
        command(["mise", "trust", "-q"], cwd=root)
    # Without a tool argument, `mise ls` also resolves tools whose backend
    # plugin is not installed yet.
    listing: dict[str, list[dict[str, Any]]] = json.loads(
        command(["mise", "ls", "--current", "--json"], cwd=root)
    )
    return {
        name: records[0]["version"]
        for name, records in listing.items()
        if len(records) == 1
    }


def mise_inputs(root: Path, tools: list[str]) -> dict[str, object]:
    config: dict[str, object] = {}
    active = [
        f"mise.{name}.toml"
        for name in os.environ.get("MISE_ENV", "").split(",")
        if name
    ]
    for filename in ("mise.toml", "mise.lock", *active):
        path = root / filename
        if path.exists():
            with path.open("rb") as file:
                contents = tomllib.load(file)
            config[filename] = {
                "tools": {
                    name: value
                    for name, value in contents.get("tools", {}).items()
                    if name in tools
                },
                "tool_alias": contents.get("tool_alias", {}),
                "plugins": contents.get("plugins", {}),
            }
    return config


def tool_inputs(source: Path, tools: list[str]) -> dict[str, object]:
    config = mise_inputs(source, tools)
    source_lock = {}
    if (source / "mise.lock").exists():
        with (source / "mise.lock").open("rb") as file:
            source_lock = tomllib.load(file).get("tools", {})
    unlocked = [name for name in tools if not source_lock.get(name)]
    root = toolchain_root(source)
    fallback = harness_versions(root) if unlocked else {}
    if unlocked and root != source:
        config["harness"] = mise_inputs(root, unlocked)
    locked_tools: dict[str, object] = {}
    versions: dict[str, str] = {}
    for name in tools:
        entries = source_lock.get(name) or (
            [{"version": fallback[name]}] if name in fallback else None
        )
        if not entries or len(entries) != 1:
            raise ValueError(
                f"{name}: need one version from the candidate mise.lock or the harness mise config"
            )
        locked_tools[name] = entries
        versions[name] = entries[0]["version"]
    config["locked_tools"] = locked_tools
    config["versions"] = versions
    return config


def cache_keys(
    spec: CandidateSpec,
    source: Path | None,
    pin: str,
    sha: str,
    binary_sha: str | None,
    *,
    checked_tools: dict[str, object] | None = None,
) -> tuple[str, str]:
    host = f"{platform.system().lower()}-{platform.machine()}"
    abi: dict[str, object] = {"libc": platform.libc_ver()}
    if platform.system() == "Linux":
        abi["distribution"] = {
            key: value
            for key, value in platform.freedesktop_os_release().items()
            if key in ("ID", "VERSION_ID")
        }
    tools = (
        checked_tools
        if checked_tools is not None
        else tool_inputs(source, spec.tools)
        if source
        else {}
    )
    inputs = {
        "recipe": RECIPE,
        "spec": spec.model_dump(),
        "host": host,
        "abi": abi,
        "tools": tools,
        "source": sha,
        "pin": pin,
        "binary": binary_sha,
    }
    layers = {
        "recipe": RECIPE,
        "host": host,
        "abi": abi,
        "tools": tools,
        "cargo_lock": digest((source / "Cargo.lock").read_bytes())
        if source and (source / "Cargo.lock").exists()
        else None,
    }
    return f"{host}-{identity(inputs)}", f"{host}-{identity(layers)}"


def resolve(
    table: dict[str, CandidateSpec],
    names: str,
    binaries: dict[str, Path],
    sources: dict[str, Path],
    state: Path,
) -> Plan:
    builds: list[Build] = []
    for name in selected(table, names):
        spec = table[name]
        with locked(state, name):
            source = sources.get(name)
            binary = binaries.get(name)
            if source is None and binary is None and spec.repo:
                source = checkout(state, name, spec)
            if source:
                pin, dirty, sha = source_identity(source)
            else:
                pin, dirty, sha = "", False, ""
            if binary is None and not spec.repo:
                found = (
                    command(["mise", "which", spec.binary], cwd=ROOT)
                    if spec.tool
                    else shutil.which(spec.binary)
                )
                if found is None:
                    raise ValueError(f"{spec.binary} is missing; run mise install")
                binary = Path(found).resolve()
            if binary:
                sha = digest(binary.read_bytes()) if source is None else sha
            binary_sha = digest(binary.read_bytes()) if binary else None
            key, layers_key = cache_keys(spec, source, pin, sha, binary_sha)
            builds.append(
                Build(
                    name=name,
                    spec=spec,
                    source=str(source) if source else None,
                    pin=pin,
                    dirty=dirty,
                    source_sha256=sha,
                    binary=str(binary) if binary else None,
                    binary_sha256=binary_sha,
                    managed=source is not None and name not in sources,
                    supplied=name in binaries,
                    key=key,
                    layers_key=layers_key,
                )
            )
    baseline = next(name for name, spec in table.items() if spec.baseline)
    notes: list[str] = []
    by_name = {build.name: build for build in builds}
    for build in list(builds):
        release = by_name.get(build.spec.release or "")
        if release is None or release.supplied or not build.managed or build.dirty:
            continue
        if release.binary is None or not build.spec.repo:
            raise ValueError(
                f"{build.name}: {release.name} must resolve to a binary and {build.name} to a repository"
            )
        tag = "v" + release_version(command([release.binary, "--version"]))
        released = tag_commit(build.spec.repo, tag)
        if released == build.pin:
            builds.remove(build)
            if baseline == build.name:
                baseline = release.name
            notes.append(
                f"{build.name} skipped: default branch HEAD {build.pin} is the {tag} release commit"
            )
        else:
            notes.append(
                f"{build.name}: default branch HEAD {build.pin} differs from the {tag} release commit {released}"
            )
    return Plan(baseline=baseline, builds=builds, notes=notes)


def read_manifest(directory: Path, *, expected_key: str | None = None) -> Manifest:
    manifest = Manifest.model_validate_json((directory / "manifest.json").read_text())
    if expected_key is not None and manifest.build_key != expected_key:
        raise ValueError(
            f"{manifest.name}: prepared build differs from plan; run bench prepare with the same plan"
        )
    path = Path(manifest.binary)
    path = path if path.is_absolute() else directory / path
    data = path.read_bytes()
    if digest(data) != manifest.binary_sha256 or len(data) != manifest.binary_bytes:
        raise ValueError(
            f"{manifest.name}: prepared binary checksum differs; run bench prepare"
        )
    if not os.access(path, os.X_OK):
        raise ValueError(f"{manifest.name}: prepared binary is not executable")
    update = {"binary": str(path.resolve())}
    if manifest.judge:
        judge = Path(manifest.judge)
        judge = judge if judge.is_absolute() else directory / judge
        if digest(judge.read_bytes()) != manifest.judge_sha256:
            raise ValueError(
                f"{manifest.name}: prepared judge checksum differs; run bench prepare"
            )
        if not os.access(judge, os.X_OK):
            raise ValueError(f"{manifest.name}: prepared judge is not executable")
        update["judge"] = str(judge.resolve())
    return manifest.model_copy(update=update)


def verify_source(build: Build, stage: str) -> None:
    if build.source is None:
        return
    source = Path(build.source)
    if source_identity(source) == (build.pin, build.dirty, build.source_sha256):
        return
    status = git(source, "status", "--porcelain", "--untracked-files=all")
    raise ValueError(
        f"{build.name}: source changed {stage}; binary was not published\n"
        + (status or "Source fingerprint or revision differs.")
    )


def publish(
    binary: Path, build: Build, directory: Path, judge: Path | None = None
) -> Manifest:
    directory.mkdir(parents=True, exist_ok=True)
    judge_relative: Path | None = None
    judge_sha: str | None = None
    with tempfile.TemporaryDirectory(dir=directory) as staging:
        staged = Path(staging) / "rshellcheck"
        shutil.copy2(binary, staged)
        data = staged.read_bytes()
        sha = digest(data)
        if build.binary_sha256 and sha != build.binary_sha256:
            raise ValueError(
                f"{build.name}: supplied binary changed during publication"
            )
        if not os.access(staged, os.X_OK):
            raise ValueError(f"{build.name}: staged binary is not executable")
        version = command([str(staged), "--version"])
        relative = Path(sha) / "rshellcheck"
        destination = directory / relative
        if judge:
            staged_judge = Path(staging) / "judge"
            shutil.copy2(judge, staged_judge)
            if not os.access(staged_judge, os.X_OK):
                raise ValueError(f"{build.name}: staged judge is not executable")
            judge_sha = digest(staged_judge.read_bytes())
            judge_relative = Path(judge_sha) / "judge"
            (directory / judge_relative).parent.mkdir(exist_ok=True)
            staged_judge.replace(directory / judge_relative)
        destination.parent.mkdir(exist_ok=True)
        staged.replace(destination)
    kind = (
        "path"
        if build.supplied
        else "git"
        if build.source
        else "path"
        if build.spec.repo
        else "release"
    )
    pin = release_version(version) if kind == "release" else build.pin
    manifest = Manifest(
        name=build.name,
        kind=kind,
        ref=build.spec.ref if build.source else build.binary or "",
        pin=pin,
        binary=str(relative),
        binary_sha256=digest(data),
        binary_bytes=len(data),
        version_output=version,
        repo=build.spec.repo
        or (
            "https://github.com/koalaman/shellcheck"
            if build.spec.tool == "shellcheck"
            else None
        ),
        source=build.source,
        dirty=build.dirty,
        source_sha256=build.source_sha256 or None,
        build_key=build.key,
        judge=str(judge_relative) if judge_relative else None,
        judge_sha256=judge_sha,
    )
    write_model(directory / "manifest.json", manifest)
    return read_manifest(directory)


def build_candidate(
    build: Build, state: Path, checked_tools: dict[str, object]
) -> tuple[Path, Path | None]:
    """The candidate's binary and, when its spec names one, its judge."""
    if build.binary:
        binary = Path(build.binary)
        if digest(binary.read_bytes()) != build.binary_sha256:
            raise ValueError(f"{build.name}: supplied binary changed after resolution")
        return binary, None
    if build.source is None:
        raise ValueError(f"{build.name}: missing source")
    source = Path(build.source)
    target = state / "build" / build.name
    environment = os.environ.copy()
    environment.update(
        CI="1",
        MISE_YES="1",
        CARGO_TARGET_DIR=str(target),
        CARGO_BUILD_BUILD_DIR=str(target),
        CARGO_HOME=str(state / "dependencies/cargo"),
        CARGO_BUILD_JOBS=str(build.spec.jobs),
        MISE_EXEC_AUTO_INSTALL="false",
        # Candidate postinstall tasks must not resolve unrelated tools.
        MISE_TASK_RUN_AUTO_INSTALL="false",
    )
    # Use the recorded recipe, rather than ambient profile/flag overrides.
    for name in list(environment):
        if name.startswith("CARGO_PROFILE_") or name in (
            "RUSTFLAGS",
            "CARGO_ENCODED_RUSTFLAGS",
            "RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
            "CARGO_BUILD_TARGET",
            "CARGO_BUILD_RUSTFLAGS",
            "CARGO_BUILD_RUSTC",
            "CFLAGS",
            "CXXFLAGS",
            "CPPFLAGS",
            "LDFLAGS",
        ):
            environment.pop(name)
    ghcup = Path.home() / ".ghcup" / "bin"
    if ghcup.is_dir():
        environment["PATH"] = environment.get("PATH", "") + os.pathsep + str(ghcup)

    def run(
        argv: list[str], cwd: Path = source, *, read_candidate_lock: bool = False
    ) -> None:
        env = (
            {**environment, "MISE_LOCKFILE": "1"}
            if read_candidate_lock
            else environment
        )
        subprocess.run(argv, cwd=cwd, env=env, check=True)

    run(["mise", "trust", "-q"])
    versions = checked_tools["versions"]
    assert isinstance(versions, dict)
    pinned = [f"{name}@{versions[name]}" for name in build.spec.tools]
    source_tools = {}
    if (source / "mise.lock").exists():
        with (source / "mise.lock").open("rb") as file:
            source_tools = tomllib.load(file).get("tools", {})
    for name in build.spec.tools:
        if source_tools.get(name):
            # Install from the lock without refreshing it. Keep locked mode scoped
            # to installation: explicit version overrides in `mise exec` need not
            # match the lockfile's configured request (for example `latest`).
            run(["mise", "install", "--locked", name], source, read_candidate_lock=True)
        else:
            run(["mise", "install", f"{name}@{versions[name]}"], toolchain_root(source))
    verify_source(build, "during toolchain setup")
    # A candidate's own `[deps]` (such as `uv sync`) needs tools the build
    # toolchain lacks, and the build needs none.
    execute = ["mise", "exec", "--no-deps", *pinned, "--"]
    if "cabal" in build.spec.tools:
        cache = subprocess.run(
            [*execute, "cabal", "path", "--remote-repo-cache"],
            cwd=source,
            env=environment,
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        if not (Path(cache) / "hackage.haskell.org/01-index.tar").exists():
            run([*execute, "cabal", "update"])
        if build.spec.build == "cargo":
            run(
                [
                    *execute,
                    "cabal",
                    "build",
                    "--only-dependencies",
                    "h2r-plugin",
                ],
                source / "compiler/canary",
            )
            verify_source(build, "during dependency preparation")
    if build.spec.build == "cabal":
        component = f"{build.spec.package}:exe:{build.spec.binary}"
        run([*execute, "cabal", "build", "--builddir", str(target), component])
        listed = subprocess.run(
            [*execute, "cabal", "list-bin", "--builddir", str(target), component],
            cwd=source,
            env=environment,
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        return Path(listed), None
    run([
        *execute,
        "cargo",
        "build",
        "--release",
        "--locked",
        "-p",
        build.spec.package,
        "--bin",
        build.spec.binary,
    ])
    judge = None
    if build.spec.judge:
        run([
            *execute,
            "cargo",
            "build",
            "--release",
            "--locked",
            "-p",
            build.spec.judge,
            "--bin",
            build.spec.judge,
        ])
        judge = target / "release" / build.spec.judge
    return target / "release" / build.spec.binary, judge


def prepare(plan: Plan, state: Path, prepared: Path, names: str = "") -> None:
    if plan.version != RECIPE:
        raise ValueError("preparation plan version differs; resolve it again")
    table = {build.name: build.spec for build in plan.builds}
    for name in selected(table, names):
        build = next(build for build in plan.builds if build.name == name)
        with locked(state, name):
            started = time.monotonic()
            if build.managed and build.source:
                checkout_revision(
                    Path(build.source), str(build.spec.repo), build.pin, exact=True
                )
            if (
                build.binary
                and digest(Path(build.binary).read_bytes()) != build.binary_sha256
            ):
                raise ValueError(f"{name}: supplied binary changed after resolution")
            if build.source and source_identity(Path(build.source)) != (
                build.pin,
                build.dirty,
                build.source_sha256,
            ):
                raise ValueError(
                    f"{name}: source changed after resolution; resolve again"
                )
            checked_tools = (
                tool_inputs(Path(build.source), build.spec.tools)
                if build.source
                else {}
            )
            expected = cache_keys(
                build.spec,
                Path(build.source) if build.source else None,
                build.pin,
                build.source_sha256,
                build.binary_sha256,
                checked_tools=checked_tools,
            )
            if expected != (build.key, build.layers_key):
                raise ValueError(
                    f"{name}: plan build inputs or platform differ; resolve again"
                )
            cache = state / "cache" / name / build.key
            manifest = None
            try:
                manifest = read_manifest(cache)
                if manifest.build_key != build.key:
                    manifest = None
            except OSError, ValueError:
                pass
            if manifest:
                print(f"{name}: binary cache hit", file=sys.stderr, flush=True)
                publish(
                    Path(manifest.binary),
                    build,
                    prepared / name,
                    Path(manifest.judge) if manifest.judge else None,
                )
            else:
                status = (
                    "supplied binary"
                    if build.binary
                    else "incremental build"
                    if (state / "build" / name).exists()
                    else "cold build"
                )
                print(
                    f"{name}: {status}"
                    + (
                        " (h2r can take hours)"
                        if name == "h2r" and not build.binary
                        else ""
                    ),
                    file=sys.stderr,
                    flush=True,
                )
                binary, judge = build_candidate(build, state, checked_tools)
                if (
                    build.source
                    and tool_inputs(Path(build.source), build.spec.tools)
                    != checked_tools
                ):
                    raise ValueError(f"{name}: toolchain changed during preparation")
                verify_source(build, "during preparation")
                publish(binary, build, cache, judge)
                cached = read_manifest(cache)
                publish(
                    Path(cached.binary),
                    build,
                    prepared / name,
                    Path(cached.judge) if cached.judge else None,
                )
            print(
                f"{name}: ready in {time.monotonic() - started:.1f}s",
                file=sys.stderr,
                flush=True,
            )


DEFAULT_CONFIG = Path(__file__).with_name("candidates.toml")


def add_arguments(parser: argparse.ArgumentParser, *, selection: bool = True) -> None:
    parser.add_argument("--config", type=Path)
    parser.add_argument("--state", type=Path, default=STATE)
    parser.add_argument("--prepared", type=Path, default=STATE / "prepared")
    if selection:
        parser.add_argument(
            "--candidates", default="", help="comma-separated candidate names"
        )
    parser.add_argument(
        "--binary",
        action="append",
        default=[],
        metavar="NAME=PATH",
        help="use an already-built executable",
    )
    parser.add_argument(
        "--source",
        action="append",
        default=[],
        metavar="NAME=PATH",
        help="build a local checkout, preserving its modifications",
    )


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    add_arguments(parser)
    parser.add_argument(
        "--plan",
        type=Path,
        help="consume a resolved plan; with --resolve-only or --verify, write or read it here",
    )
    parser.add_argument("--resolve-only", action="store_true")
    parser.add_argument(
        "--verify",
        action="store_true",
        help="verify prepared checksums without resolving or compiling",
    )
    args = parser.parse_args(argv)
    state = args.state.resolve()
    saved = state / "plan.json"
    table = specs(args.config or DEFAULT_CONFIG)
    if args.verify:
        plan_path = args.plan or (saved if not args.config and saved.exists() else None)
        plan = Plan.model_validate_json(plan_path.read_text()) if plan_path else None
        if plan:
            table = plan_table(plan)
        keys = {build.name: build.key for build in plan.builds} if plan else {}
        for name in selected(table, args.candidates):
            manifest = read_manifest(args.prepared / name, expected_key=keys.get(name))
            if manifest.name != name:
                raise ValueError(f"manifest name differs: {name}")
            print(f"{name}: verified {manifest.binary_sha256[:12]}")
        return
    reuse_plan = args.plan is not None and not args.resolve_only
    if reuse_plan:
        if args.binary or args.source:
            raise ValueError("--plan cannot be combined with --binary or --source")
        plan = Plan.model_validate_json(args.plan.read_text())
    else:
        plan = resolve(
            table,
            args.candidates,
            overrides(args.binary, table),
            overrides(args.source, table),
            state,
        )
        write_model(args.plan or state / "plan.json", plan)
    if not args.resolve_only:
        prepare(
            plan, state, args.prepared.resolve(), args.candidates if reuse_plan else ""
        )
