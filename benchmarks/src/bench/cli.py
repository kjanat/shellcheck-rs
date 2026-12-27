"""Compare ShellCheck implementations: prepare, measure, and report."""

import subprocess
import sys
from pathlib import Path

from bench import candidates, corpus, measure, omarchy


class Args(measure.Args):
    omarchy: bool = False
    omarchy_source: Path | None = None


def main(argv: list[str] | None = None) -> None:
    arguments = list(sys.argv[1:] if argv is None else argv)
    try:
        if arguments and arguments[0] == "prepare":
            candidates.main(arguments[1:])
            return
        if arguments and arguments[0] == "run":
            measure.main(arguments[1:])
            return
        if arguments and arguments[0] == "report":
            from bench.analyze import main as report

            report(arguments[1:])
            return
        if arguments and arguments[0] == "summary":
            from bench.report import main as summary

            summary(arguments[1:])
            return
        if arguments and arguments[0] == "corpus":
            corpus.main(arguments[1:])
            return
        parser = measure.parser()
        parser.description = __doc__
        parser.epilog = "Stages: bench prepare --help; bench run --help; bench report --help; bench summary --help. The default command prepares, generates workloads, measures, and reports."
        # The default command shares run's flags and accepts preparation overrides.
        parser.add_argument("--state", type=Path, default=candidates.STATE)
        parser.add_argument(
            "--binary", action="append", default=[], metavar="NAME=PATH"
        )
        parser.add_argument(
            "--source", action="append", default=[], metavar="NAME=PATH"
        )
        parser.add_argument(
            "--omarchy", action="store_true", help="include pinned Omarchy workloads"
        )
        parser.add_argument("--omarchy-source", type=Path)
        args = parser.parse_args(arguments, namespace=Args())
        if args.omarchy_source and not args.omarchy:
            raise ValueError("--omarchy-source requires --omarchy")
        if args.plan:
            raise ValueError(
                "the default command resolves its own plan; use bench run --plan"
            )
        table = candidates.specs(args.config or candidates.DEFAULT_CONFIG)
        state = args.state.resolve()
        plan = candidates.resolve(
            table,
            args.candidates,
            candidates.overrides(args.binary, table),
            candidates.overrides(args.source, table),
            state,
        )
        args.prepared = args.prepared.resolve() / candidates.identity(plan.model_dump())
        candidates.prepare(plan, state, args.prepared)
        args.config = None
        args.candidates = ""
        if args.omarchy and args.corpus == measure.Args.corpus:
            args.corpus = args.corpus.with_name("corpus-omarchy")
        args.corpus = args.corpus.resolve()
        with corpus.corpus_lock(args.corpus):
            manifest = args.corpus / "corpus.json"
            cached = (
                measure.CorpusManifest.model_validate_json(manifest.read_text())
                if manifest.exists()
                else None
            )
            if (
                args.omarchy_source
                or cached is None
                or (cached.generator, cached.seed) != (corpus.generator(), corpus.SEED)
                or cached.sources.get("omarchy")
                != (omarchy.spec() if args.omarchy else None)
            ):
                corpus.publish(
                    corpus.Args(
                        omarchy=args.omarchy, omarchy_source=args.omarchy_source
                    ),
                    args.corpus,
                )
            results = measure.measure(args, plan)
        from bench.analyze import RESAMPLES, analyze

        analyze(results, plots=False, resamples=RESAMPLES)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"bench: {error}", file=sys.stderr)
        raise SystemExit(1) from error


if __name__ == "__main__":
    main()
