import contextlib
import io
import os
import tempfile
import unittest
from pathlib import Path
from typing import override
from unittest.mock import patch

from bench.cli import main
from bench.report import actions_summary


class SummaryTests(unittest.TestCase):
    def test_ci_links_download_existing_evidence_and_keep_revision_links(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            diff = "precheck/omarchy-commands/rshellcheck.diff"
            (root / diff).parent.mkdir(parents=True)
            for file in (diff, "run.json", "summary.json", "timing.svg"):
                (root / file).write_text("evidence")
            revision = "https://github.com/omacom/omarchy/commit/abc123"
            report = (
                f"[source]({revision})\n"
                f"[output diff]({diff})\n"
                f"| rshellcheck | [diff]({diff}) |\n"
                "[raw run](run.json), [statistics](summary.json), [plot](timing.svg)\n"
            )
            (root / "report.md").write_text(report)
            artifact = (
                "https://github.com/kjanat/shellcheck-rs/actions/runs/123/artifacts/456"
            )
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                main(["summary", str(root), "--artifact-url", artifact])
            rendered = output.getvalue()
            self.assertIn(f"[source]({revision})", rendered)
            self.assertIn(f'| rshellcheck | [diff]({artifact} "{diff}") |', rendered)
            self.assertIn(f'[output diff]({artifact} "{diff}")', rendered)
            for file in (diff, "run.json", "summary.json", "timing.svg"):
                self.assertIn(f'({artifact} "{file}")', rendered)
                self.assertNotIn(f"]({file})", rendered)
            self.assertIn("hover text names the file", rendered)
            self.assertEqual((root / "report.md").read_text(), report)

    def test_code_spans_are_not_links_and_balanced_destinations_are_complete(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "case(1).txt").write_text("evidence")
            (root / "report.md").write_text("`[x](y)` and [evidence](case(1).txt)")
            artifact = "https://github.com/repo/artifacts/123"
            report = actions_summary(root, artifact)
            self.assertIn("`[x](y)`", report)
            self.assertIn(f'[evidence]({artifact} "case(1).txt")', report)

    def test_missing_evidence_cannot_be_published_as_a_working_link(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "report.md").write_text("[diff](precheck/missing.diff)")
            with self.assertRaisesRegex(ValueError, "linked evidence is missing"):
                actions_summary(root, "https://github.com/repo/artifacts/123")

    def test_relative_artifact_url_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "absolute HTTPS URL"):
            actions_summary(Path("unused"), "actions/runs/123/artifacts/456")


class FormatterTests(unittest.TestCase):
    """`bench summary` in a directory with its own settings for `kprint`."""

    root: Path = Path()

    @override
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        (self.root / "report.md").write_text("THE REPORT\n")

    def summary(self, path: str) -> tuple[str, str]:
        output, errors = io.StringIO(), io.StringIO()
        with (
            contextlib.chdir(self.root),
            patch.dict(os.environ, {"PATH": path}),
            contextlib.redirect_stdout(output),
            contextlib.redirect_stderr(errors),
        ):
            main(["summary", ".", "--artifact-url", "https://github.com/a/artifacts/1"])
        return output.getvalue(), errors.getvalue()

    def test_settings_that_cannot_be_downloaded_do_not_lose_the_summary(self):
        # The real `kprint`, and a port on which nothing listens.
        (self.root / "kprint.toml").write_text(
            'extends = "http://127.0.0.1:1/a.json"\n'
        )
        output, errors = self.summary(os.environ["PATH"])
        self.assertIn("THE REPORT", output)
        self.assertIn("the summary is not formatted: ", errors)
        self.assertIn("http://127.0.0.1:1/a.json", errors)

    def test_a_missing_formatter_does_not_lose_the_summary(self):
        output, errors = self.summary(str(self.root))
        self.assertIn("THE REPORT", output)
        self.assertIn("the summary is not formatted: ", errors)

    def test_the_formatted_text_is_the_summary(self):
        # A stand-in, because the real one has to download its Markdown plugin.
        formatter = self.root / "kprint"
        formatter.write_text(
            '#!/bin/sh\n[ "$*" = "fmt --stdin md" ] || exit 2\necho FORMATTED; cat\n'
        )
        formatter.chmod(0o755)
        output, errors = self.summary(f"{self.root}:/usr/bin:/bin")
        self.assertTrue(output.startswith("FORMATTED\n📦"), output)
        self.assertIn("THE REPORT", output)
        self.assertEqual(errors, "")
