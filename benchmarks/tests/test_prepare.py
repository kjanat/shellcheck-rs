"""Exercise preparation through the CLI with disposable repositories and a build fixture."""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from bench.candidates import read_manifest, source_identity


class PreparationTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.source = self.root / "source"
        self.source.mkdir()
        self.state = self.root / "state"
        self.prepared = self.root / "prepared"
        self.counter = self.root / "builds"
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.environment = os.environ.copy()
        self.environment.update(
            PATH=str(self.tools) + os.pathsep + self.environment["PATH"],
            TEST_BUILD_COUNTER=str(self.counter),
            TEST_BUILD_FAILURE=str(self.root / "fail"),
        )
        self.binary = self.root / "reference"
        self.binary.write_text(
            '#!/bin/sh\nif [ "$1" = "--version" ]; then echo "version: fixture"; fi\n'
        )
        self.binary.chmod(0o755)
        mise = self.tools / "mise"
        mise.write_text(f"""#!{sys.executable}
import os
import pathlib
import shutil
import sys
mutation = pathlib.Path({str(self.root / "mutation")!r})
with pathlib.Path({str(self.root / "mise-calls")!r}).open('a') as calls:
    calls.write(' '.join(sys.argv[1:]) + '\\n')
if sys.argv[1:] == ['ls', '--current', '--json']:
    rust = "1.9" if pathlib.Path('mise.bench.toml').exists() else "1.7"
    print('{{"rust": [{{"version": "' + rust + '"}}], "ghc": [{{"version": "9.6"}}]}}')
    sys.exit(0)
if sys.argv[1] == 'install' and mutation.exists() and mutation.read_text() == 'setup':
    pathlib.Path('main.rs').write_text('changed by setup')
if sys.argv[1] == 'exec' and '--no-deps' not in sys.argv[:sys.argv.index('--')]:
    print('mise exec prepared the candidate dependencies', file=sys.stderr)
    sys.exit(9)
if sys.argv[1:3] == ['which', 'shellcheck']:
    print({str(self.binary)!r})
    sys.exit(0)
if '--' in sys.argv and sys.argv[sys.argv.index('--') + 1] == 'cabal':
    arguments = sys.argv[sys.argv.index('--') + 2:]
    if arguments[:2] == ['path', '--remote-repo-cache']:
        print({str(self.root / "cabal-cache")!r})
        sys.exit(0)
    if arguments[0] == 'update':
        sys.exit(0)
    builddir = pathlib.Path(arguments[arguments.index('--builddir') + 1])
    if arguments[0] == 'list-bin':
        print(builddir / 'shellcheck')
        sys.exit(0)
    counter = pathlib.Path(os.environ['TEST_BUILD_COUNTER'])
    counter.write_text(str(int(counter.read_text()) + 1 if counter.exists() else 1))
    builddir.mkdir(parents=True, exist_ok=True)
    (builddir / 'partial').write_text('preserved')
    if pathlib.Path(os.environ['TEST_BUILD_FAILURE']).exists():
        sys.exit(7)
    shutil.copy2({str(self.binary)!r}, builddir / 'shellcheck')
    sys.exit(0)
if '--' in sys.argv and sys.argv[sys.argv.index('--') + 1] == 'cargo':
    counter = pathlib.Path(os.environ['TEST_BUILD_COUNTER'])
    counter.write_text(str(int(counter.read_text()) + 1 if counter.exists() else 1))
    target = pathlib.Path(os.environ['CARGO_TARGET_DIR'])
    target.mkdir(parents=True, exist_ok=True)
    (target / 'partial').write_text('preserved')
    if pathlib.Path(os.environ['TEST_BUILD_FAILURE']).exists():
        sys.exit(7)
    (target / 'release').mkdir(exist_ok=True)
    binary = target / 'release' / sys.argv[sys.argv.index('--bin') + 1]
    shutil.copy2({str(self.binary)!r}, binary)
    with binary.open('a') as output:
        output.write('# ' + pathlib.Path('main.rs').read_text() + '\\n')
    if mutation.exists() and mutation.read_text() == 'build':
        pathlib.Path('main.rs').write_text('changed by build')
""")
        mise.chmod(0o755)
        self.git("init", "-b", "main")
        self.git("config", "user.name", "Fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "tag.gpgSign", "false")
        (self.source / "main.rs").write_text("initial")
        (self.source / "Cargo.lock").write_text("version = 4\n")
        (self.source / "mise.toml").write_text('[tools]\nrust = "1.0"\n')
        (self.source / "mise.lock").write_text(
            '[[tools.rust]]\nversion = "1.0"\n'
            '[[tools.ghcup]]\nversion = "0.2"\n'
            '[[tools.ghc]]\nversion = "9.6"\n'
            '[[tools.cabal]]\nversion = "3.18"\n'
        )
        self.commit()
        self.config = self.root / "candidates.toml"
        self.config.write_text(f"""[candidates.upstream]
binary = "shellcheck"
tool = "shellcheck"
baseline = true
[candidates.rshellcheck]
repo = {json.dumps(str(self.source))}
ref = "main"
package = "rshellcheck"
tools = ["rust"]
""")
        self.flags = [
            "--config",
            str(self.config),
            "--state",
            str(self.state),
            "--prepared",
            str(self.prepared),
        ]

    def git(self, *arguments):
        return subprocess.run(
            ["git", "-C", str(self.source), *arguments],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()

    def commit(self):
        self.git("add", ".")
        self.git("-c", "commit.gpgsign=false", "commit", "-m", "Fixture change")

    def cli(self, *arguments, success=True):
        result = subprocess.run(
            [sys.executable, "-m", "bench.cli", *arguments],
            cwd=self.root,
            env=self.environment,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        if success:
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        return result

    def prepare(self, *arguments, success=True):
        return self.cli(
            "prepare",
            *self.flags,
            "--candidates",
            "rshellcheck",
            *arguments,
            success=success,
        )

    def manifest(self):
        return json.loads((self.prepared / "rshellcheck/manifest.json").read_text())

    def count(self):
        return int(self.counter.read_text()) if self.counter.exists() else 0

    def test_identical_input_executes_no_second_build(self):
        cold = self.prepare()
        first = self.manifest()
        self.assertIn("cold build", cold.stderr)
        (self.root / "report.md").write_text("a new rendering")
        warm = self.prepare()
        self.assertIn("binary cache hit", warm.stderr)
        self.assertEqual(self.count(), 1)
        self.assertEqual(first, self.manifest())

    def test_judge_is_built_from_the_candidate_revision_and_published(self):
        self.config.write_text(self.config.read_text() + 'judge = "conformance"\n')
        self.prepare()
        first = self.manifest()
        judge = self.prepared / "rshellcheck" / first["judge"]
        self.assertTrue(os.access(judge, os.X_OK))
        self.assertEqual(
            first["judge_sha256"], hashlib.sha256(judge.read_bytes()).hexdigest()
        )
        self.assertIn("# initial", judge.read_text())
        warm = self.prepare()
        self.assertIn("binary cache hit", warm.stderr)
        self.assertEqual(first, self.manifest())
        judge.write_text("tampered")
        with self.assertRaisesRegex(ValueError, "prepared judge checksum differs"):
            read_manifest(self.prepared / "rshellcheck")

    def test_baseline_resolves_pinned_mise_tool(self):
        self.cli("prepare", *self.flags, "--candidates", "upstream")
        manifest = json.loads((self.prepared / "upstream/manifest.json").read_text())
        self.assertEqual(manifest["kind"], "release")
        self.assertEqual(manifest["ref"], str(self.binary))
        self.assertEqual(self.count(), 0)

    def test_cabal_recipe_publishes_listed_executable_and_reuses_it(self):
        config = self.root / "cabal.toml"
        config.write_text(f"""[candidates.haskell]
repo = {json.dumps(str(self.source))}
ref = "main"
build = "cabal"
package = "ShellCheck"
binary = "shellcheck"
tools = ["ghcup", "ghc", "cabal"]
baseline = true
""")
        flags = ["--config", str(config), *self.flags[2:]]
        cold = self.cli("prepare", *flags, "--candidates", "haskell")
        self.assertIn("cold build", cold.stderr)
        manifest = json.loads((self.prepared / "haskell/manifest.json").read_text())
        self.assertEqual(manifest["kind"], "git")
        self.assertEqual(manifest["pin"], self.git("rev-parse", "HEAD"))
        self.assertEqual(manifest["version_output"], "version: fixture")
        self.assertFalse(manifest["dirty"])
        self.assertTrue((self.state / "build/haskell/partial").exists())
        self.assertEqual(self.count(), 1)
        warm = self.cli("prepare", *flags, "--candidates", "haskell")
        self.assertIn("binary cache hit", warm.stderr)
        self.assertEqual(self.count(), 1)
        self.cli("prepare", *flags, "--candidates", "haskell", "--verify")

    def upstream_config(self):
        config = self.root / "upstream.toml"
        config.write_text(f"""[candidates.upstream-release]
binary = "shellcheck"
tool = "shellcheck"
[candidates.upstream-head]
baseline = true
repo = {json.dumps(str(self.source))}
ref = "main"
build = "cabal"
package = "ShellCheck"
binary = "shellcheck"
release = "upstream-release"
tools = ["ghcup", "ghc", "cabal"]
[candidates.rshellcheck]
repo = {json.dumps(str(self.source))}
ref = "main"
package = "rshellcheck"
tools = ["rust"]
""")
        return ["--config", str(config), *self.flags[2:]]

    def test_head_at_release_tag_skips_the_source_build_and_rebases(self):
        flags = self.upstream_config()
        self.git("tag", "vfixture")
        head = self.git("rev-parse", "HEAD")
        plan_path = self.root / "plan.json"
        self.cli("prepare", *flags, "--resolve-only", "--plan", str(plan_path))
        plan = json.loads(plan_path.read_text())
        self.assertEqual(
            [build["name"] for build in plan["builds"]],
            ["upstream-release", "rshellcheck"],
        )
        self.assertEqual(plan["baseline"], "upstream-release")
        self.assertEqual(
            plan["notes"],
            [
                f"upstream-head skipped: default branch HEAD {head} is the vfixture release commit"
            ],
        )
        self.cli("prepare", *flags, "--plan", str(plan_path))
        self.assertEqual(self.count(), 1)
        self.cli("prepare", *flags, "--verify", "--plan", str(plan_path))
        corpus = self.root / "corpus"
        out = self.root / "run"
        self.cli("corpus", "--out", str(corpus))
        self.cli(
            "run",
            "--plan",
            str(plan_path),
            "--prepared",
            str(self.prepared),
            "--corpus",
            str(corpus),
            "--out",
            str(out),
            "--scenarios",
            "startup",
            "--rounds",
            "1",
            "--runs",
            "2",
            "--warmup",
            "0",
        )
        recorded = json.loads((out / "run.json").read_text())
        self.assertEqual(recorded["baseline"], "upstream-release")
        self.assertEqual(recorded["notes"], plan["notes"])
        self.cli("report", str(out))
        report = (out / "report.md").read_text()
        self.assertIn("Baseline: **upstream-release-vfixture**", report)
        self.assertIn(
            f"> [!NOTE]\n> upstream-head skipped: default branch HEAD `{head[:12]}` "
            "is the vfixture release commit\n",
            report,
        )

    def test_fresh_explicit_selection_accepts_automatic_deduplication(self):
        flags = self.upstream_config()
        self.git("tag", "vfixture")
        self.cli(
            "prepare",
            *flags,
            "--candidates",
            "upstream-head,upstream-release,rshellcheck",
        )
        self.assertEqual(self.count(), 1)
        self.cli("prepare", *flags[2:], "--verify")

    def test_local_overrides_do_not_get_release_provenance_or_deduplicate(self):
        flags = self.upstream_config()
        self.git("tag", "vfixture")
        self.cli("prepare", *flags, "--binary", f"upstream-release={self.binary}")
        prepared = read_manifest(self.prepared / "upstream-release")
        self.assertEqual(prepared.kind, "path")
        self.assertEqual(self.count(), 2)
        (self.source / "main.rs").write_text("locally modified")
        self.cli("prepare", *flags, "--source", f"upstream-head={self.source}")
        self.assertTrue(read_manifest(self.prepared / "upstream-head").dirty)

    def test_fingerprints_preserve_names_with_leading_whitespace(self):
        path = self.source / " leading"
        path.write_text("initial")
        self.commit()
        path.write_text("first edit")
        first = source_identity(self.source)
        path.write_text("another edit")
        self.assertNotEqual(first, source_identity(self.source))

    def test_relative_local_origin_survives_resolution_and_preparation(self):
        self.config.write_text(
            self.config.read_text().replace(json.dumps(str(self.source)), '"./source"')
        )
        self.prepare()
        self.assertEqual(self.manifest()["pin"], self.git("rev-parse", "HEAD"))

    def test_harness_backend_change_invalidates_both_keys(self):
        (self.source / "mise.lock").unlink()
        self.commit()
        config = self.root / "mise.toml"
        config.write_text('[tool_alias]\nrust = "github:owner/first"\n')
        self.prepare()
        saved = self.state / "plan.json"
        first = json.loads(saved.read_text())["builds"][0]
        config.write_text('[tool_alias]\nrust = "github:owner/second"\n')
        self.prepare()
        second = json.loads(saved.read_text())["builds"][0]
        for key in ("key", "layers_key"):
            self.assertNotEqual(first[key], second[key])
        self.assertEqual(self.count(), 2)

    def test_head_past_release_tag_keeps_the_source_build_as_baseline(self):
        flags = self.upstream_config()
        self.git("tag", "-a", "vfixture", "-m", "release")
        released = self.git("rev-parse", "HEAD")
        (self.source / "main.rs").write_text("after the release")
        self.commit()
        head = self.git("rev-parse", "HEAD")
        plan_path = self.root / "plan.json"
        self.cli("prepare", *flags, "--resolve-only", "--plan", str(plan_path))
        plan = json.loads(plan_path.read_text())
        self.assertEqual(
            [build["name"] for build in plan["builds"]],
            ["upstream-release", "upstream-head", "rshellcheck"],
        )
        self.assertEqual(plan["baseline"], "upstream-head")
        self.assertEqual(
            plan["notes"],
            [
                f"upstream-head: default branch HEAD {head} differs from the vfixture release commit {released}"
            ],
        )
        self.cli("prepare", *flags, "--plan", str(plan_path))
        self.assertEqual(self.count(), 2)
        manifest = json.loads(
            (self.prepared / "upstream-head/manifest.json").read_text()
        )
        self.assertEqual(manifest["pin"], head)

    def test_new_revision_reuses_build_directory_and_changes_binary_key(self):
        self.prepare()
        first = self.manifest()
        (self.source / "main.rs").write_text("new revision")
        self.commit()
        second = self.prepare()
        self.assertIn("incremental build", second.stderr)
        self.assertEqual(self.count(), 2)
        self.assertNotEqual(first["build_key"], self.manifest()["build_key"])
        self.assertNotEqual(first["binary_sha256"], self.manifest()["binary_sha256"])
        import hashlib

        old_binary = self.prepared / "rshellcheck" / first["binary"]
        self.assertEqual(
            hashlib.sha256(old_binary.read_bytes()).hexdigest(), first["binary_sha256"]
        )

    def test_local_modifications_are_identified_and_preserved(self):
        (self.source / "main.rs").write_text("modified")
        (self.source / "extra.rs").write_text("local addition")
        before = self.git("status", "--porcelain")
        self.prepare("--source", f"rshellcheck={self.source}")
        first = self.manifest()
        self.assertTrue(first["dirty"])
        self.assertEqual(before, self.git("status", "--porcelain"))
        (self.source / "extra.rs").write_text("different local addition")
        self.prepare("--source", f"rshellcheck={self.source}")
        self.assertNotEqual(first["build_key"], self.manifest()["build_key"])
        self.assertEqual(self.count(), 2)

    def test_locked_toolchain_change_invalidates_binary_and_layers_identity(self):
        plan = self.root / "plan.json"
        self.prepare("--resolve-only", "--plan", str(plan))
        first = json.loads(plan.read_text())["builds"][0]
        (self.source / "mise.lock").write_text('[[tools.rust]]\nversion = "2.0"\n')
        self.commit()
        self.prepare("--resolve-only", "--plan", str(plan))
        second = json.loads(plan.read_text())["builds"][0]
        self.assertNotEqual(first["key"], second["key"])
        self.assertNotEqual(first["layers_key"], second["layers_key"])

    def test_a_tool_the_candidate_does_not_lock_uses_the_harness_version(self):
        (self.source / "mise.lock").write_text('[[tools.ghc]]\nversion = "9.6"\n')
        self.commit()
        calls = self.root / "mise-calls"
        self.prepare()
        recorded = calls.read_text().splitlines()
        self.assertIn("ls --current --json", recorded)
        self.assertIn("install rust@1.7", recorded)
        self.assertNotIn("install --locked rust", recorded)
        self.assertTrue(
            any(
                line.startswith("exec --no-deps rust@1.7 -- cargo") for line in recorded
            ),
            recorded,
        )
        calls.unlink()
        (self.source / "mise.lock").write_text('[[tools.rust]]\nversion = "1.0"\n')
        self.commit()
        self.prepare()
        recorded = calls.read_text().splitlines()
        self.assertNotIn("ls --current --json", recorded)
        self.assertIn("install --locked rust", recorded)

    def test_a_candidate_with_the_active_mise_env_file_uses_its_own_pins(self):
        (self.source / "mise.lock").write_text('[[tools.ghc]]\nversion = "9.6"\n')
        (self.source / "mise.bench.toml").write_text('[tools]\nrust = "1.9"\n')
        self.commit()
        calls = self.root / "mise-calls"
        self.environment.pop("MISE_ENV", None)
        self.prepare()
        harness = self.manifest()["build_key"]
        recorded = calls.read_text().splitlines()
        self.assertIn("install rust@1.7", recorded)
        self.assertNotIn("trust -q", recorded[: recorded.index("ls --current --json")])
        calls.unlink()
        self.environment["MISE_ENV"] = "bench"
        self.prepare()
        recorded = calls.read_text().splitlines()
        self.assertIn("trust -q", recorded[: recorded.index("ls --current --json")])
        self.assertIn("install rust@1.9", recorded)
        self.assertNotEqual(harness, self.manifest()["build_key"])

    def test_plan_builds_resolved_sha_even_after_remote_branch_moves(self):
        plan = self.root / "plan.json"
        self.prepare("--resolve-only", "--plan", str(plan))
        resolved = json.loads(plan.read_text())["builds"][0]
        (self.source / "main.rs").write_text("branch moved")
        self.commit()
        self.prepare("--resolve-only", "--plan", str(self.root / "new.json"))
        self.assertNotEqual(resolved["pin"], self.git("rev-parse", "HEAD"))
        self.prepare("--plan", str(plan))
        self.assertEqual(resolved["pin"], self.manifest()["pin"])
        self.assertNotEqual(self.git("rev-parse", "HEAD"), self.manifest()["pin"])

    def test_saved_plan_rejects_binary_prepared_for_another_revision(self):
        plan = self.root / "saved.json"
        self.cli("prepare", *self.flags, "--resolve-only", "--plan", str(plan))
        (self.source / "main.rs").write_text("another revision")
        self.commit()
        self.cli("prepare", *self.flags)
        self.prepare("--verify")

        verification = self.prepare("--verify", "--plan", str(plan), success=False)
        self.assertIn(
            "rshellcheck: prepared build differs from plan", verification.stderr
        )
        corpus = self.root / "corpus"
        self.cli("corpus", "--out", str(corpus))
        result = self.cli(
            "run",
            "--plan",
            str(plan),
            "--prepared",
            str(self.prepared),
            "--corpus",
            str(corpus),
            success=False,
        )
        self.assertIn("rshellcheck: prepared build differs from plan", result.stderr)

    def test_source_change_after_resolution_rejects_publication(self):
        plan = self.root / "plan.json"
        self.prepare(
            "--source",
            f"rshellcheck={self.source}",
            "--resolve-only",
            "--plan",
            str(plan),
        )
        (self.source / "main.rs").write_text("changed after resolution")
        result = self.prepare("--plan", str(plan), success=False)
        self.assertIn("source changed after resolution", result.stderr)
        self.assertEqual(self.count(), 0)
        self.assertFalse((self.prepared / "rshellcheck/manifest.json").exists())

    def test_corrupt_binary_cache_is_rebuilt(self):
        self.prepare()
        key = self.manifest()["build_key"]
        (self.state / "cache/rshellcheck" / key / self.manifest()["binary"]).write_text(
            "corrupt"
        )
        self.prepare()
        self.assertEqual(self.count(), 2)
        self.prepare("--verify")

    def test_failed_build_preserves_partial_state_without_publishing(self):
        (self.root / "fail").touch()
        self.prepare(success=False)
        self.assertTrue((self.state / "build/rshellcheck/partial").exists())
        self.assertFalse((self.prepared / "rshellcheck/manifest.json").exists())
        self.assertFalse(any(self.state.glob("cache/*/*/manifest.json")))
        (self.root / "fail").unlink()
        result = self.prepare()
        self.assertIn("incremental build", result.stderr)
        self.assertEqual(self.count(), 2)

    def test_setup_mutation_fails_before_compilation_with_changed_paths(self):
        (self.root / "mutation").write_text("setup")
        result = self.prepare(success=False)
        self.assertIn("during toolchain setup", result.stderr)
        self.assertIn("main.rs", result.stderr)
        self.assertEqual(self.count(), 0)
        self.assertFalse((self.prepared / "rshellcheck/manifest.json").exists())

    def test_build_mutation_rejects_publication_with_changed_paths(self):
        (self.root / "mutation").write_text("build")
        result = self.prepare(success=False)
        self.assertIn("source changed during preparation", result.stderr)
        self.assertIn("main.rs", result.stderr)
        self.assertEqual(self.count(), 1)
        self.assertFalse((self.prepared / "rshellcheck/manifest.json").exists())

    def test_concurrent_preparation_builds_only_once(self):
        plan = self.root / "plan.json"
        self.prepare("--resolve-only", "--plan", str(plan))
        argv = [
            sys.executable,
            "-m",
            "bench.cli",
            "prepare",
            *self.flags,
            "--candidates",
            "rshellcheck",
            "--plan",
            str(plan),
        ]
        processes = [
            subprocess.Popen(
                argv,
                env=self.environment,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            for _ in range(2)
        ]
        for process in processes:
            stdout, stderr = process.communicate(timeout=30)
            self.assertEqual(process.returncode, 0, stdout + stderr)
        self.assertEqual(self.count(), 1)

    def test_supplied_binary_change_after_resolution_is_rejected(self):
        plan = self.root / "plan.json"
        self.prepare(
            "--binary",
            f"rshellcheck={self.binary}",
            "--resolve-only",
            "--plan",
            str(plan),
        )
        self.binary.write_text(self.binary.read_text() + "# changed\n")
        result = self.prepare("--plan", str(plan), success=False)
        self.assertIn("supplied binary changed", result.stderr)
        self.assertEqual(self.count(), 0)

    def test_run_and_report_do_not_invoke_preparation(self):
        self.prepare()
        self.cli(
            "prepare",
            *self.flags,
            "--candidates",
            "upstream",
            "--binary",
            f"upstream={self.binary}",
        )
        corpus = self.root / "corpus"
        out = self.root / "run"
        self.cli("corpus", "--out", str(corpus))
        # Fail if either command touches the build adapter.
        (self.tools / "mise").write_text("#!/bin/sh\nexit 99\n")
        self.cli(
            "run",
            "--config",
            str(self.config),
            "--prepared",
            str(self.prepared),
            "--corpus",
            str(corpus),
            "--out",
            str(out),
            "--scenarios",
            "startup",
            "--rounds",
            "2",
            "--runs",
            "2",
            "--warmup",
            "0",
            "--max-run-seconds",
            "2",
            "--timeout",
            "3",
        )
        raw = (out / "run.json").read_bytes()
        self.cli("report", str(out))
        report = (out / "report.md").read_bytes()
        summary = (out / "summary.json").read_bytes()
        self.cli("report", str(out))
        self.assertEqual(raw, (out / "run.json").read_bytes())
        self.assertEqual(report, (out / "report.md").read_bytes())
        self.assertEqual(summary, (out / "summary.json").read_bytes())
        self.assertEqual(self.count(), 1)
        result = self.cli(
            "run",
            "--config",
            str(self.config),
            "--prepared",
            str(self.prepared),
            "--corpus",
            str(corpus),
            "--out",
            str(out),
            success=False,
        )
        self.assertIn("already contains a run", result.stderr)

    def compose(self, output: Path):
        self.cli(
            *self.flags,
            "--binary",
            f"upstream={self.binary}",
            "--source",
            f"rshellcheck={self.source}",
            "--corpus",
            str(self.root / "corpus"),
            "--out",
            str(output),
            "--scenarios",
            "startup",
            "--rounds",
            "1",
            "--runs",
            "2",
            "--warmup",
            "0",
        )

    def test_default_command_composes_all_stages(self):
        output = self.root / "composed"
        self.compose(output)
        for filename in ("run.json", "summary.json", "report.md"):
            self.assertTrue((output / filename).is_file())
        self.assertEqual(self.count(), 1)

    def test_default_command_makes_a_corpus_of_another_generator_again(self):
        self.compose(self.root / "first")
        script = self.root / "corpus" / "startup.sh"
        manifest = self.root / "corpus" / "corpus.json"
        current, made = manifest.read_text(), script.stat().st_ino
        self.compose(self.root / "second")
        self.assertEqual(script.stat().st_ino, made)
        text = "#!/bin/sh\nfalse\n"
        entry = json.loads(current)["files"]["startup.sh"]
        old = {
            "generator": lambda stale: stale.update(generator="src/bench/corpus.py"),
            "seed": lambda stale: stale.update(seed=1),
        }
        for name, age in old.items():
            with self.subTest(name):
                stale = json.loads(current)
                age(stale)
                stale["files"]["startup.sh"] = entry | {
                    "sha256": hashlib.sha256(text.encode()).hexdigest()
                }
                script.write_text(text)
                manifest.write_text(json.dumps(stale))
                self.compose(self.root / name)
                self.assertEqual(script.read_text(), "#!/bin/sh\ntrue\n")
                self.assertEqual(manifest.read_text(), current)


if __name__ == "__main__":
    unittest.main()
