"""Print the recorded shell runs as a Markdown table: one row per message, one column per shell."""

import sys
import tomllib
from collections import defaultdict
from datetime import date, datetime, time
from pathlib import Path

type Toml = (
    str | int | float | bool | datetime | date | time | list[Toml] | dict[str, Toml]
)

MARKS = {
    "reproduces": "❌",
    "absent": "✅",
    "unparsable": "🚫",
    "differs": "➖",
    "timeout": "⏱️",
    "port-miss": "⚠️",
}
LEGEND = (
    "❌ the problem happens in this shell · ✅ the shell does not have it · "
    "🚫 the shell refuses the script · ➖ something else happens · "
    "two marks: it depends on the version"
)


def load(path: Path) -> dict[str, Toml]:
    return tomllib.loads(path.read_text(encoding="utf-8"))


def text(table: dict[str, Toml], key: str) -> str:
    value = table[key]
    if not isinstance(value, str):
        raise TypeError(f"`{key}` is not a string: {value!r}")
    return value


def number(table: dict[str, Toml], key: str) -> int:
    value = table[key]
    if isinstance(value, bool) or not isinstance(value, int):
        raise TypeError(f"`{key}` is not an integer: {value!r}")
    return value


def tables(table: dict[str, Toml], key: str) -> list[dict[str, Toml]]:
    value = table[key]
    if not isinstance(value, list):
        raise TypeError(f"`{key}` is not an array: {value!r}")
    found: list[dict[str, Toml]] = []
    for item in value:
        if not isinstance(item, dict):
            raise TypeError(f"`{key}` holds a value that is not a table: {item!r}")
        found.append(item)
    return found


def table(validity: Path) -> str:
    runs: defaultdict[tuple[int, str], set[str]] = defaultdict(set)
    shells: list[str] = []
    for row in tables(load(validity / "outcomes.toml"), "row"):
        shell = text(row, "shell")
        outcome = text(row, "outcome")
        runs[number(row, "code"), shell].add(MARKS.get(outcome, outcome))
        if shell not in shells:
            shells.append(shell)
    claims = {
        number(spec, "code"): text(spec, "claim")
        for spec in map(load, (validity / "specs").glob("*.toml"))
    }
    lines = [
        "| Message | " + " | ".join(shells) + " | What goes wrong |",
        "| --- |" + " :-: |" * len(shells) + " --- |",
    ]
    for code in sorted({code for code, _ in runs}):
        cells = ["".join(sorted(runs[code, shell])) for shell in shells]
        claim = claims.get(code, "").replace("|", "\\|")
        lines.append(f"| SC{code} | " + " | ".join(cells) + f" | {claim} |")
    return "\n".join([
        "## 🐚 Every message, run in every shell",
        "",
        "<details><summary>Show the table</summary>",
        "",
        LEGEND,
        "",
        *lines,
        "",
        "</details>",
    ])


if __name__ == "__main__":
    print(table(Path(sys.argv[1])))
