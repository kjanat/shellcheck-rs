"""Import the pinned Omarchy shell corpus without running its scripts."""

import hashlib
import os
import re
import subprocess
import tempfile
import tomllib
from pathlib import Path, PurePosixPath

from pydantic import BaseModel

from bench.candidates import STATE, command, git, git_bytes, locked
from bench.schema import CorpusFile, CorpusSource

CONFIG = Path(__file__).with_name("corpora.toml")
CHECKOUT = STATE / "corpora/omarchy-source"


class CorporaFile(BaseModel):
    corpora: dict[str, CorpusSource]


def spec() -> CorpusSource:
    with CONFIG.open("rb") as file:
        return CorporaFile.model_validate(tomllib.load(file)).corpora["omarchy"]


def snapshot(source: Path, out: Path, identity: CorpusSource) -> dict[str, CorpusFile]:
    actual = git(source, "rev-parse", "HEAD")
    if actual != identity.pin:
        raise ValueError(f"Omarchy source is {actual}; expected {identity.pin}")
    if git(source, "status", "--porcelain", "--untracked-files=all"):
        raise ValueError(
            "Omarchy source has local changes; use a clean pinned snapshot"
        )
    entries: dict[str, CorpusFile] = {}
    tree = git_bytes(source, "ls-tree", "-r", "-z", identity.pin)
    for entry in tree.split(b"\0"):
        if not entry:
            continue
        info, raw_name = entry.split(b"\t", 1)
        mode, kind, blob = info.split()
        if kind != b"blob" or mode not in (b"100644", b"100755"):
            continue
        name = os.fsdecode(raw_name)
        relative_path = PurePosixPath(name)
        if any(relative_path.full_match(pattern) for pattern in identity.exclude_globs):
            continue
        data = git_bytes(source, "cat-file", "blob", blob.decode())
        header = data[:256].partition(b"\n")[0]
        if (
            relative_path.suffix not in (".sh", ".bash", ".ksh", ".zsh")
            and not re.match(rb"^#!.*\b(?:ba|da|k|z)?sh(?:\s|$)", header)
            and not any(
                relative_path.full_match(pattern) for pattern in identity.shell_globs
            )
        ):
            continue
        relative = f"{identity.prefix}/{name}"
        destination = out / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes(data)
        entries[relative] = CorpusFile(
            sha256=hashlib.sha256(data).hexdigest(),
            lines=len(data.splitlines()),
            bytes=len(data),
        )
    if not entries:
        raise ValueError("Omarchy snapshot contains no shell files")
    if git(source, "status", "--porcelain", "--untracked-files=all"):
        raise ValueError(
            "Omarchy source changed during import; no corpus manifest published"
        )
    return entries


def checkout_pin(checkout: Path, pin: str) -> None:
    if subprocess.run(
        [
            "git",
            "--no-replace-objects",
            "-C",
            str(checkout),
            "cat-file",
            "-e",
            f"{pin}^{{commit}}",
        ],
        capture_output=True,
        check=False,
    ).returncode:
        git(checkout, "fetch", "--no-tags", "origin", pin)
    git(checkout, "checkout", "--detach", pin)


def prepare(
    out: Path, source: Path | None = None
) -> tuple[dict[str, CorpusFile], CorpusSource]:
    identity = spec()
    with locked(STATE, "omarchy-corpus"):
        checkout = source or CHECKOUT
        cached = checkout.exists()
        if source is None:
            if not cached:
                checkout.parent.mkdir(parents=True, exist_ok=True)
                print(f"fetch Omarchy {identity.pin}", flush=True)
                with tempfile.TemporaryDirectory(dir=checkout.parent) as staging:
                    clone = Path(staging) / "checkout"
                    command([
                        "gh",
                        "repo",
                        "clone",
                        identity.repo,
                        str(clone),
                        "--",
                        "--no-checkout",
                        "--filter=blob:none",
                    ])
                    checkout_pin(clone, identity.pin)
                    clone.rename(checkout)
            elif git(checkout, "rev-parse", "HEAD") != identity.pin:
                if git(checkout, "status", "--porcelain", "--untracked-files=all"):
                    raise ValueError("cached Omarchy source has local changes")
                checkout_pin(checkout, identity.pin)
        entries = snapshot(checkout, out, identity)
    print(
        f"Omarchy {identity.pin[:12]}: {len(entries):,} shell files, "
        f"{sum(entry.lines for entry in entries.values()):,} lines "
        f"({'existing pinned source' if cached else 'fetched pinned source'})",
        flush=True,
    )
    return entries, identity
