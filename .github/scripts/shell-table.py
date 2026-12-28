"""Print the recorded shell runs as a Markdown table: one row per message, one column per shell."""

import sys
import tomllib
from collections import defaultdict
from pathlib import Path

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


def load(path: Path) -> dict:
    return tomllib.loads(path.read_text(encoding="utf-8"))


def table(validity: Path) -> str:
    runs: defaultdict[tuple[int, str], set[str]] = defaultdict(set)
    shells: list[str] = []
    for row in load(validity / "outcomes.toml")["row"]:
        runs[row["code"], row["shell"]].add(MARKS.get(row["outcome"], row["outcome"]))
        if row["shell"] not in shells:
            shells.append(row["shell"])
    claims = {
        spec["code"]: spec["claim"]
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
        LEGEND,
        "",
        *lines,
    ])


if __name__ == "__main__":
    print(table(Path(sys.argv[1])))
