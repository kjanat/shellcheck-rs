//! The conformance gate for the ShellCheck Rust port.
//!
//! It runs the Haskell binary (the **oracle**) and the Rust port over the same
//! input and fails unless they agree exactly — same code, severity, span,
//! message, autofix and order, as `--format=json1` reports them.
//!
//! Two sources of input, because they catch different things:
//!
//! * `gate` replays ShellCheck's own `prop_` properties, extracted straight
//!   from `src/ShellCheck/**/*.hs` (see [`corpus`]). These are the cases the
//!   upstream authors considered decisive for each check, so they are the
//!   sharpest per-check signal available — but they only cover what somebody
//!   already thought to write a test for.
//!
//! * `fuzz` generates and mutates shell that nobody wrote a test for, which is
//!   where real divergence hides: a check firing on input the oracle ignores,
//!   or a parse failure handled differently. A green `gate` with a divergent
//!   `fuzz` is the normal state of an incomplete port, and the reason `gate`
//!   alone must never be read as "parity".
//!
//! The port runs in-process (`rshellcheck_core::check_script`); only the oracle
//! costs a process, and those are batched. `real-scripts` and `judge` read
//! scripts that people wrote, and there the port has a process and a deadline
//! for each script (see [`port`]). [`formats`] compares what the
//! `rshellcheck` command prints.
//!
//! A script that ShellCheck gives no answer for was not compared, and it fails
//! either run with a harness error (see [`unanswered`]).
//!
//! Exit codes: 0 = agreement, 1 = at least one divergence, 2 = harness error.

mod bench;
mod corpus;
mod delta;
mod deviations;
mod formats;
mod fuzz;
mod judge;
mod oracle;
mod port;
mod real_scripts;
mod schemas;
mod script_files;
mod shells;
mod snapshot;
mod syntax_errors;
mod unanswered;
mod validity;
#[cfg(test)]
mod workflow;

use std::process::ExitCode;
use std::rc::Rc;

use actions_rs::Annotation;
use actions_rs::Cell;
use actions_rs::Summary;
use actions_rs::log;
use actions_rs::output;
use clap::ArgAction;
use clap::Parser;
use clap::ValueEnum;
use rshellcheck::formatter::fixer;
use rshellcheck::formatter::json1;
use rshellcheck::options::parse_dialect;
use rshellcheck_core::checker::ParsedScript;
use rshellcheck_core::interface::CheckSpec;
use rshellcheck_core::interface::NoExternalSources;
use rshellcheck_core::interface::PositionedComment;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

// Comparison keys

/// One replacement in a fix, in comparison order.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReplacementKey {
    line: i64,
    column: i64,
    end_line: i64,
    end_column: i64,
    insertion_point: String,
    precedence: i64,
    replacement: String,
}

/// The per-comment comparison key: everything a user can observe.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CommentKey {
    line: i64,
    column: i64,
    end_line: i64,
    end_column: i64,
    level: String,
    /// The SC code.
    pub code: i64,
    message: String,
    fix: Option<Vec<ReplacementKey>>,
}

/// True iff the two ordered key sequences are identical (order included).
fn keys_match(port: &[CommentKey], oracle: &[CommentKey]) -> bool {
    port == oracle
}

/// A compact one-line rendering of a key sequence, for divergence reports.
fn render_keys(keys: &[CommentKey]) -> String {
    if keys.is_empty() {
        return "[]".to_string();
    }
    let parts: Vec<String> = keys
        .iter()
        .map(|k| {
            let fix = k
                .fix
                .as_ref()
                .map_or_else(|| "-".to_string(), |reps| render_fix(reps));
            format!(
                "SC{} {} {}:{}-{}:{} {:?} {}",
                k.code, k.level, k.line, k.column, k.end_line, k.end_column, k.message, fix
            )
        })
        .collect();
    format!("[{}]", parts.join(" | "))
}

fn render_fix(reps: &[ReplacementKey]) -> String {
    let inner: Vec<String> = reps
        .iter()
        .map(|r| {
            format!(
                "{}:{}-{}:{} {} p{} {:?}",
                r.line,
                r.column,
                r.end_line,
                r.end_column,
                r.insertion_point,
                r.precedence,
                r.replacement
            )
        })
        .collect();
    format!("fix[{}]", inner.join(", "))
}

fn as_i64(v: &Value, field: &str) -> i64 {
    v.get(field).and_then(Value::as_i64).unwrap_or(0)
}

fn as_str(v: &Value, field: &str) -> String {
    v.get(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Build a `CommentKey` from a json1-shaped comment, used for both sides so
/// the extraction can never differ between them.
fn key_from_value(v: &Value) -> CommentKey {
    let fix = match v.get("fix") {
        None | Some(Value::Null) => None,
        Some(f) => {
            let reps = f
                .get("replacements")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Some(
                reps.iter()
                    .map(|r| ReplacementKey {
                        line: as_i64(r, "line"),
                        column: as_i64(r, "column"),
                        end_line: as_i64(r, "endLine"),
                        end_column: as_i64(r, "endColumn"),
                        insertion_point: as_str(r, "insertionPoint"),
                        precedence: as_i64(r, "precedence"),
                        replacement: as_str(r, "replacement"),
                    })
                    .collect(),
            )
        }
    };
    CommentKey {
        line: as_i64(v, "line"),
        column: as_i64(v, "column"),
        end_line: as_i64(v, "endLine"),
        end_column: as_i64(v, "endColumn"),
        level: as_str(v, "level"),
        code: as_i64(v, "code"),
        message: as_str(v, "message"),
        fix,
    }
}

/// Run the port over `script` exactly as the CLI's json1 path does.
///
/// `filename` matters: both tools may infer a dialect from it, so the caller
/// passes whatever path the oracle saw.
///
/// # Errors
///
/// When a comment does not serialize to json1.
pub fn port_keys(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Result<Vec<CommentKey>, String> {
    port_keys_with(script, filename, shell, &[])
}

/// As [`port_keys`], with optional checks enabled — what `--enable` passes.
///
/// # Errors
///
/// When a comment does not serialize to json1.
pub fn port_keys_with(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    optional: &[String],
) -> Result<Vec<CommentKey>, String> {
    json1_keys(
        &port_comments(script, filename, shell, optional),
        script,
        filename,
    )
}

/// As [`port_keys`], where the port refuses all that upstream refuses.
///
/// # Errors
///
/// When a comment does not serialize to json1.
pub fn port_keys_as_upstream(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Result<Vec<CommentKey>, String> {
    let spec = CheckSpec {
        filename: filename.to_string(),
        script: script.to_string(),
        ..CheckSpec::default()
    };
    let dialect = shell.and_then(parse_dialect);
    let parsed = ParsedScript::parse_as_upstream(Rc::new(NoExternalSources), &spec, dialect);
    json1_keys(&parsed.check().comments, script, filename)
}

/// The port's comments on `script`, which [`port_keys_with`] turns into keys.
fn port_comments(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    optional: &[String],
) -> Vec<PositionedComment> {
    let spec = CheckSpec {
        filename: filename.to_string(),
        script: script.to_string(),
        optional_checks: optional.to_vec(),
        ..CheckSpec::default()
    };
    let result = rshellcheck_core::checker::check_script_as(
        Rc::new(NoExternalSources),
        &spec,
        shell.and_then(parse_dialect),
    );
    result.comments
}

fn json1_keys(
    comments: &[PositionedComment],
    script: &str,
    filename: &str,
) -> Result<Vec<CommentKey>, String> {
    fixer::make_non_virtual(comments, script)
        .iter()
        .map(|pc| {
            serde_json::to_value(json1::to_comment(pc))
                .map(|v| key_from_value(&v))
                .map_err(|e| format!("{filename}: a json1 comment does not serialize: {e}"))
        })
        .collect()
}

/// The oracle's comments for one script, as comparison keys.
fn oracle_keys(comments: &[Value]) -> Vec<CommentKey> {
    comments.iter().map(key_from_value).collect()
}

/// Whether this run reports to a GitHub Actions job: annotations, step outputs and the job
/// summary.
///
/// A test runs the commands inside the job that tests them, and it leaves that job alone. What a
/// test finds is no finding of the job, and tests run side by side: two that write step outputs
/// at once break the file that GitHub reads them from, and the step fails with every test
/// passing.
pub(crate) fn reports_to_ci() -> bool {
    #[expect(
        clippy::disallowed_methods,
        reason = "the one place that asks; see clippy.toml"
    )]
    let in_a_job = actions_rs::env::is_github_actions();
    in_a_job && !cfg!(test)
}

/// Publish a run's numbers as step outputs and a job-summary table.
pub fn job_summary(headline: &str, stats: &[(&str, &dyn std::fmt::Display)]) {
    if !reports_to_ci() {
        return;
    }
    for (name, value) in stats {
        if let Err(e) = output::set_output(name, value) {
            log::warning(format!("could not set output {name}: {e}"));
        }
    }
    let mut s = Summary::new();
    s.heading("Conformance", 2);
    s.raw(headline, true);
    s.table(
        std::iter::once(vec![Cell::header("Measure"), Cell::header("Count")]).chain(
            stats
                .iter()
                .map(|(n, v)| vec![Cell::new(*n), Cell::new(v.to_string())]),
        ),
    );
    if let Err(e) = s.write() {
        log::warning(format!("could not write the job summary: {e}"));
    }
}

/// A run that compared nothing has not shown that the tools agree.
fn compared_something(run: &str, compared: usize) -> Result<(), String> {
    if compared == 0 {
        return Err(format!("{run} compared nothing, so it shows no agreement"));
    }
    Ok(())
}

/// Stop unless the oracle answers in the dialect that `--shell` names.
///
/// The port has dialects that ShellCheck lacks, such as mksh and zsh.
/// ShellCheck answers nothing for those, so nothing would be compared.
fn oracle_has_dialect(oracle: &oracle::Oracle, shell: Option<&str>) -> Result<(), String> {
    let Some(shell) = shell else {
        return Ok(());
    };
    oracle
        .check_one("true\n", Some(shell))
        .map(drop)
        .map_err(|why| {
            format!(
                "ShellCheck gives no answer with --shell={shell} ({why}), so the port has nothing \
                 to be compared with in that dialect"
            )
        })
}

// gate: ShellCheck's own prop_ properties

fn gate(args: &Args) -> Result<bool, String> {
    gate_on(args, &corpus::PINNED)
}

/// The gate, on a tree that holds `pinned`.
fn gate_on(args: &Args, pinned: &corpus::Extent) -> Result<bool, String> {
    let shell = args.shell.as_deref();
    let src = std::path::Path::new(&args.repo).join("src/ShellCheck");
    let coverage = corpus::coverage(&src)?;
    let optional = corpus::optional_examples(&src)?;
    pinned.check(&corpus::Extent::of(&coverage, &optional), &src)?;
    // Say what the corpus cannot reach before saying how well it did on the
    // rest: "2026 agree" means nothing without the denominator it left out.
    println!("{}", coverage.summary());
    // The denominator the summary table needs: properties the corpus cannot
    // reach at all, which a count of agreements would otherwise hide.
    let coverage_skipped = coverage.skipped.len();
    let mut entries = coverage.entries;
    if let Some(n) = args.limit.filter(|n| *n < entries.len()) {
        println!(
            "gate: --limit keeps the first {n} of {} properties",
            entries.len()
        );
        entries.truncate(n);
    }
    if args.limit == Some(0) {
        return Err("gate: --limit 0 keeps no property, so it compares nothing".to_string());
    }
    if entries.is_empty() {
        return Err(format!("no prop_ properties found under {}", src.display()));
    }

    // Where each property is defined, so a divergence annotates the Haskell
    // line that produced it rather than floating free in the log. Built before
    // the entries are consumed by the comparison.
    let where_of: std::collections::HashMap<String, (String, usize)> = entries
        .iter()
        .map(|e| (e.id.clone(), (e.path.clone(), e.line)))
        .collect();

    let oracle = oracle::Oracle::new(args.oracle())?;
    println!(
        "{}",
        oracle::verify(&oracle, &args.repo, args.any_oracle_version())?
    );
    oracle_has_dialect(&oracle, shell)?;
    // Name each script after its property so a divergence names itself.
    let named: Vec<(String, String)> = entries
        .iter()
        .map(|e| (oracle.name(), e.script.clone()))
        .collect();
    let (by_name, mut reasons) = oracle_answers(&oracle, &entries, &named, shell)?;

    let mut unanswered = unanswered::Unanswered::default();
    let mut divergent: Vec<(String, Vec<CommentKey>, Vec<CommentKey>)> = Vec::new();
    let mut deviations: Vec<(String, Vec<&'static deviations::Deviation>)> = Vec::new();
    let mut compared = 0usize;
    for (entry, (name, script)) in entries.iter().zip(&named) {
        let Some(ocomments) = by_name.get(name) else {
            let enable = entry.enable.as_deref();
            let why = reasons.get_mut(&enable).map(|why| why.of(script));
            let why = why.unwrap_or_default();
            unanswered.record(&oracle, &entry.id, script, shell, enable, why);
            continue;
        };
        compared += 1;
        let path = oracle.dir().join(name).to_string_lossy().into_owned();
        let ok = oracle_keys(ocomments);
        let pk = port_keys_with(script, &path, shell, entry.enable.as_slice())?;
        if keys_match(&pk, &ok) {
            continue;
        }
        // A difference the port is entitled to is not a divergence.
        match deviations::decided(script, &path, shell, &pk, &ok, &oracle) {
            Ok(sanction) if sanction.is_empty() => divergent.push((entry.id.clone(), pk, ok)),
            Ok(sanction) => deviations.push((entry.id.clone(), sanction)),
            // The oracle left a question of a class without an answer, which decides nothing.
            Err(why) => {
                compared -= 1;
                let enable = entry.enable.as_deref();
                unanswered.record(&oracle, &entry.id, script, shell, enable, why);
            }
        }
    }

    let optional_checked =
        compare_optional(&oracle, &optional, shell, &mut divergent, &mut unanswered)?;

    if !args.quiet {
        print_divergences(
            &divergent,
            &deviations,
            &where_of,
            args.fuzzing.max_findings,
        );
    }
    unanswered.report(args.fuzzing.max_findings, args.quiet);
    let agree = compared + optional_checked - divergent.len() - deviations.len();
    let line = format!(
        "gate: {compared} properties + {optional_checked} optional-check examples, \
         {agree} agree, {} diverge, {} sanctioned deviations",
        divergent.len(),
        deviations.len()
    );
    println!("{line}");
    job_summary(
        &line,
        &[
            ("properties", &compared),
            ("optional_examples", &optional_checked),
            ("agree", &agree),
            ("divergences", &divergent.len()),
            ("deviations", &deviations.len()),
            ("oracle_crashes", &unanswered.known()),
            ("unanswered", &unanswered.unexplained()),
            ("unreplayable_properties", &coverage_skipped),
        ],
    );
    unanswered.verdict(args.oracle(), entries.len() + 2 * optional.len())?;
    compared_something("gate", compared + optional_checked)?;
    Ok(divergent.is_empty())
}

/// Compare the examples of the optional checks, which no property spells out:
/// `prop_verifyOptionalExamples` reads them from the table. Both of upstream's
/// examples per check, with that check enabled on both sides, as the
/// properties about such a check run. Returns how many examples the oracle
/// answered for.
fn compare_optional(
    oracle: &oracle::Oracle,
    optional: &[corpus::OptionalExample],
    shell: Option<&str>,
    divergent: &mut Vec<(String, Vec<CommentKey>, Vec<CommentKey>)>,
    unanswered: &mut unanswered::Unanswered,
) -> Result<usize, String> {
    let mut optional_checked = 0usize;
    for ex in optional {
        for (kind, script) in [("positive", &ex.positive), ("negative", &ex.negative)] {
            let name = oracle.name();
            let named = [(name.clone(), script.clone())];
            let enable = Some(ex.name.as_str());
            let (by_name, mut reasons) = unanswered::check(oracle, &named, shell, enable)?;
            let Some(ocomments) = by_name.get(&name) else {
                let example = format!("--enable={} ({kind})", ex.name);
                let why = reasons.of(script);
                unanswered.record(oracle, &example, script, shell, enable, why);
                continue;
            };
            optional_checked += 1;
            let path = oracle.dir().join(&name);
            let ok = oracle_keys(ocomments);
            let pk = port_keys_with(
                script,
                &path.to_string_lossy(),
                shell,
                std::slice::from_ref(&ex.name),
            )?;
            if !keys_match(&pk, &ok) {
                divergent.push((format!("--enable={} ({kind})", ex.name), pk, ok));
            }
        }
    }
    Ok(optional_checked)
}

/// ShellCheck's comments on each script that it answered for, by file name.
type Answers = std::collections::HashMap<String, Vec<Value>>;

/// ShellCheck's reasons for the scripts without an answer, by the optional
/// check they ran with.
type ReasonsByCheck<'a> = std::collections::BTreeMap<Option<&'a str>, unanswered::Reasons>;

/// ShellCheck's answers for `named`, the scripts of `entries` in the same
/// order, and its reasons for the scripts without one, by the optional check
/// they ran with.
///
/// A property about an optional check runs with that check on, as the port
/// does for it. The others run in one batch with the default checks.
fn oracle_answers<'a>(
    oracle: &oracle::Oracle,
    entries: &'a [corpus::Entry],
    named: &[(String, String)],
    shell: Option<&str>,
) -> Result<(Answers, ReasonsByCheck<'a>), String> {
    // The batch without a check sorts first.
    let mut batches: std::collections::BTreeMap<Option<&str>, Vec<(String, String)>> =
        std::collections::BTreeMap::new();
    for (entry, script) in entries.iter().zip(named) {
        let batch = batches.entry(entry.enable.as_deref()).or_default();
        batch.push(script.clone());
    }
    let mut answers = std::collections::HashMap::new();
    let mut reasons = std::collections::BTreeMap::new();
    for (enable, scripts) in &batches {
        let (by_name, why) = unanswered::check(oracle, scripts, shell, *enable)?;
        answers.extend(by_name);
        reasons.insert(*enable, why);
    }
    Ok((answers, reasons))
}

/// The gate's divergences and sanctioned deviations, at most `max` of each,
/// with an annotation on the defining Haskell line of each in CI.
fn print_divergences(
    divergent: &[(String, Vec<CommentKey>, Vec<CommentKey>)],
    deviations: &[(String, Vec<&'static deviations::Deviation>)],
    where_of: &std::collections::HashMap<String, (String, usize)>,
    max: usize,
) {
    let ci = reports_to_ci();
    let report = || {
        for (id, port, oracle) in divergent.iter().take(max) {
            println!("DIVERGE {id}");
            println!("  oracle: {}", render_keys(oracle));
            println!("  port:   {}", render_keys(port));
            if ci {
                let mut a = Annotation::new().title(format!("Divergence: {id}"));
                if let Some((file, line)) = where_of.get(id) {
                    a = a.file(file).line(u32::try_from(*line).unwrap_or(u32::MAX));
                }
                a.error(format!(
                    "oracle: {}\nport:   {}",
                    render_keys(oracle),
                    render_keys(port)
                ));
            }
        }
        if divergent.len() > max {
            println!("... and {} more", divergent.len() - max);
        }
        for (id, sanction) in deviations.iter().take(max) {
            let ids: Vec<_> = sanction.iter().map(|d| d.id).collect();
            let whats: Vec<_> = sanction.iter().map(|d| d.what).collect();
            let (ids, whats) = (ids.join(", "), whats.join("; "));
            println!("DEVIATION {id} [{ids}]: {whats}");
            if ci {
                log::notice(format!("Sanctioned deviation {id} [{ids}]: {whats}"));
            }
        }
    };
    if ci {
        log::group("Divergences".to_string(), report);
    } else {
        report();
    }
}

// audit: the `try` emulation

/// Report every `reset` site that rewinds over a commitment.
///
/// The port emulates Parsec's `try` with an explicit commitment flag: a
/// production that fails after consuming input sets it, and `problem_at` then
/// reports nothing, because Haskell's parse is over at that point. `try_parse`
/// puts the flag back; a bare `mark`/`reset` does not. Wherever the Haskell
/// wraps an attempt in `try` and the port used `reset`, the parse stays
/// committed and every diagnostic after it is silently dropped -- which is
/// exactly how SC1019 went missing on `[ -n $(`.
///
/// This runs the corpus through a debug build and prints the sites reached, so
/// the list is generated rather than eyeballed over 130-odd `mark()` calls.
/// Each is either a genuine `try` in the Haskell (fix it) or a production that
/// cannot commit (harmless). Needs no oracle.
fn audit(args: &Args) -> Result<bool, String> {
    #[cfg(not(debug_assertions))]
    {
        let _ = args;
        Err(
            "audit needs a debug build (drop --release): the instrumentation is \
             behind debug_assertions"
                .to_string(),
        )
    }
    #[cfg(debug_assertions)]
    {
        let src = std::path::Path::new(&args.repo).join("src/ShellCheck");
        let coverage = corpus::coverage(&src)?;
        let mut sites: std::collections::BTreeMap<String, (usize, String)> =
            std::collections::BTreeMap::new();
        let mut scripts: Vec<String> = coverage.entries.iter().map(|e| e.script.clone()).collect();
        // The generated corpus reaches recovery paths the properties never do.
        let generated =
            fuzz::sample_scripts(&scripts.clone(), args.fuzzing.seed, args.fuzzing.iterations);
        scripts.extend(generated);
        for script in &scripts {
            for site in rshellcheck_core::parser::audit_commitment_backtracks("-", script) {
                let e = sites.entry(site).or_insert_with(|| (0, script.clone()));
                e.0 += 1;
                if script.len() < e.1.len() {
                    e.1.clone_from(script);
                }
            }
        }
        println!(
            "audit: {} scripts, {} reset site(s) rewound over a commitment",
            scripts.len(),
            sites.len()
        );
        for (site, (hits, smallest)) in &sites {
            println!("  {site}  ({hits} hits)");
            println!("    smallest input: {smallest:?}");
        }
        Ok(sites.is_empty())
    }
}

// Arguments

/// What to run. `gate` when nothing is named, since that is the check that
/// must pass.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum Command {
    /// Replay upstream's `prop_` scripts through both tools.
    #[default]
    Gate,
    /// Generated and mutated shell through both tools.
    Fuzz,
    /// External validity: both tools against the shells, not against each other.
    Shells,
    /// The typed syntax errors against bash: does a script stop where they say?
    SyntaxErrors,
    /// List the property corpus the gate replays.
    Extract,
    /// Where the port rewinds over a commitment instead of using a `try`.
    Audit,
    /// Freeze the port's own behaviour, or check nothing changed since.
    Snapshot,
    /// Where the port's time goes, phase by phase, against the oracle's.
    Bench,
    /// Each diagnostic's reproducer and fix, run in real shells per version.
    Validity,
    /// Write the JSON Schemas of the files and messages the crates own.
    Schemas,
    /// Classify files named on standard input: identical, sanctioned or differs.
    Judge,
    /// Both tools on the scripts below each `--scripts` directory.
    RealScripts,
    /// The port on the script on standard input, in the process that `real-scripts` and
    /// `judge` start for each script.
    #[value(hide = true)]
    Port,
    /// The deviation classes on the difference on standard input, in a process that
    /// `real-scripts` and `judge` start.
    #[value(hide = true)]
    Classes,
}

#[derive(Parser)]
#[command(
    name = "conformance",
    about = "Differential conformance for the ShellCheck Rust port",
    long_about = "Runs the Haskell ShellCheck (the oracle) and the Rust port over the same \
                  input and reports every disagreement.\n\n\
                  Exit codes: 0 = agreement, 1 = at least one divergence, 2 = harness error.",
    disable_help_subcommand = true,
    args_override_self = true
)]
/// The command line.
pub struct Args {
    /// What to run: the property gate, the fuzzer, or a listing of the corpus.
    #[arg(value_enum, env = "CONFORMANCE_CMD", default_value_t)]
    cmd: Command,

    /// Which validity step: run (default), pin, build or cells.
    #[arg(value_enum, default_value_t)]
    step: validity::Step,

    /// ShellCheck to trust as the oracle: a path, or a name to find on PATH.
    ///
    /// Unset, it is the binary built from this tree if there is one, else
    /// whatever `shellcheck` is installed.
    #[arg(long, env = "ORACLE")]
    oracle: Option<String>,

    /// Corpus root: frozen Rust fixtures by default, or an upstream source checkout.
    #[arg(long, env = "REPO", default_value = ".")]
    pub repo: String,

    /// Write extracted properties and coverage metadata as JSON (extract only).
    #[arg(long)]
    corpus_output: Option<std::path::PathBuf>,

    /// Check only the first N properties (gate), or list N of them (extract).
    ///
    /// Not read from the environment: a variable left there would shorten the
    /// gate without a word on the command line.
    #[arg(long)]
    limit: Option<usize>,

    /// Dialect to check as, as `--shell` would name it to either tool.
    #[arg(long, env = "CONFORMANCE_SHELL")]
    shell: Option<String>,

    /// The file name that `port` and `classes` check their script under.
    #[arg(long = "as", value_name = "NAME", hide = true)]
    checked_as: Option<String>,

    /// The process that started `port` or `classes`. They end when it is gone.
    #[arg(long, value_name = "PID", hide = true)]
    harness: Option<u32>,

    /// Print only the verdict.
    #[arg(long, env = "QUIET")]
    quiet: bool,

    /// Compare against an oracle whose version is not this tree's.
    ///
    /// The banner then says MISMATCH, because the numbers describe that
    /// binary rather than this source. `ORACLE_ANY_VERSION` in the
    /// environment does the same, for any value but `0`, `false` or empty.
    #[arg(long, action = ArgAction::SetTrue)]
    any_oracle_version: bool,

    /// The generator's options.
    #[command(flatten)]
    pub fuzzing: Fuzzing,

    /// Where the modes that read real scripts find them.
    #[command(flatten)]
    pub script_files: ScriptFileArgs,

    /// The snapshot's options.
    #[command(flatten)]
    pub snapshot: SnapshotArgs,

    /// The benchmark's options.
    #[command(flatten)]
    pub bench: BenchArgs,

    /// The validity matrix's options.
    #[command(flatten)]
    pub validity: validity::ValidityArgs,
}

/// The options under the "Fuzzing" heading.
#[derive(clap::Args)]
pub struct Fuzzing {
    /// Seed for the generator, so a run can be replayed.
    #[arg(long, env = "SEED", default_value_t = 0, help_heading = "Fuzzing")]
    pub seed: u64,

    /// How many generated scripts to check.
    #[arg(
        long,
        env = "ITERATIONS",
        default_value_t = 2000,
        help_heading = "Fuzzing"
    )]
    pub iterations: usize,

    /// Stop after this many distinct divergences.
    #[arg(
        long,
        env = "MAX_FINDINGS",
        default_value_t = 50,
        help_heading = "Fuzzing"
    )]
    pub max_findings: usize,

    /// Check each round of scripts in every upstream dialect rather than in one.
    ///
    /// `--iterations` still counts scripts, so the run takes six times as long.
    #[arg(long, env = "ALL_SHELLS", help_heading = "Fuzzing")]
    pub all_shells: bool,
}

/// The options under the "Real scripts" heading.
#[derive(clap::Args)]
pub struct ScriptFileArgs {
    /// Read the scripts below this directory. Repeatable: a script below two of them is read once.
    #[arg(long, value_name = "DIR", help_heading = "Real scripts")]
    pub scripts: Vec<std::path::PathBuf>,

    /// Write each sanctioned script to this file, with its deviation classes and each finding
    /// that only one tool gives (real-scripts only). The file is there only when the run
    /// compared every script and wrote all of it. It has to be the path of a regular file: no
    /// device and no link.
    #[arg(long, value_name = "FILE", help_heading = "Real scripts")]
    pub sanctioned_report: Option<std::path::PathBuf>,

    /// Also compare the output of the `rshellcheck` command with ShellCheck's, byte for byte in
    /// every `--format`, for every Nth script (real-scripts only). 1 takes every script.
    #[arg(long, value_name = "N", help_heading = "Real scripts")]
    pub formats_every: Option<std::num::NonZeroUsize>,

    /// The `rshellcheck` binary for `--formats-every`. Unset, cargo builds it from this tree.
    #[arg(long, value_name = "FILE", help_heading = "Real scripts")]
    pub port_binary: Option<std::path::PathBuf>,

    /// Fail when rshellcheck does not read more than this many scripts to the end although a
    /// shell accepts them (real-scripts only).
    #[arg(
        long,
        value_name = "N",
        default_value_t = 0,
        help_heading = "Real scripts"
    )]
    pub refused_ceiling: usize,
}

/// The options under the "Snapshot" heading.
#[derive(clap::Args)]
pub struct SnapshotArgs {
    /// Re-freeze the snapshot instead of checking against it.
    ///
    /// Every write is a claim that the behaviour change is intended, so the
    /// diff of `rust/snapshot.txt` belongs in the commit that causes it.
    #[arg(long, env = "WRITE", help_heading = "Snapshot")]
    pub write: bool,

    /// Write the added dialects' findings over the corpus, and the codes the
    /// recorded table drops for them, as JSON to this file.
    #[arg(
        long,
        value_name = "PATH",
        help_heading = "Snapshot",
        conflicts_with_all = ["write", "explain"]
    )]
    pub findings: Option<std::path::PathBuf>,

    /// Print as Markdown what the added dialects drop and find now, against
    /// a file `--findings` wrote earlier.
    #[arg(
        long,
        value_name = "PATH",
        help_heading = "Snapshot",
        conflicts_with = "write"
    )]
    pub explain: Option<std::path::PathBuf>,
}

/// The options under the "Bench" heading.
#[derive(clap::Args)]
pub struct BenchArgs {
    /// Lines of generated shell to benchmark.
    #[arg(long, env = "LINES", default_value_t = 4000, help_heading = "Bench")]
    pub lines: usize,

    /// Benchmark this file instead of generated shell.
    #[arg(long, env = "INPUT", help_heading = "Bench")]
    pub input: Option<String>,

    /// Time the port this many times and keep the fastest run.
    #[arg(long, env = "REPEAT", default_value_t = 3, help_heading = "Bench")]
    pub repeat: usize,

    /// Write the benchmarked script here, so it can be re-run by hand.
    #[arg(long, env = "DUMP", help_heading = "Bench")]
    pub dump: Option<String>,
}

impl Args {
    /// Where the oracle comes from when `--oracle`/`$ORACLE` says nothing: the
    /// binary built from this tree if it is there, else whatever `shellcheck`
    /// is on `PATH`. The latter is what makes an installed release usable as
    /// the oracle with no build of its own.
    #[must_use]
    pub fn oracle_path(&self) -> &str {
        self.oracle()
    }

    fn oracle(&self) -> &str {
        // An empty `ORACLE=` reads as "not set", so it can be cleared in a
        // shell without naming a binary called "".
        match self.oracle.as_deref() {
            Some(explicit) if !explicit.is_empty() => explicit,
            _ => {
                let built = ".cache/shellcheck-oracle";
                if std::path::Path::new(built).is_file() {
                    built
                } else {
                    "shellcheck"
                }
            }
        }
    }

    /// The flag, or `ORACLE_ANY_VERSION` in the environment. Read here rather
    /// than through clap's `env`, which for a flag insists on the literal
    /// `true`/`false` and would reject the `=1` this has always accepted.
    #[must_use]
    pub fn any_oracle_version(&self) -> bool {
        self.any_oracle_version
            || std::env::var("ORACLE_ANY_VERSION")
                .is_ok_and(|v| !matches!(v.as_str(), "" | "0" | "false"))
    }
}

fn main() -> ExitCode {
    let args = Args::parse();
    let res = match args.cmd {
        Command::Gate => gate(&args),
        Command::Fuzz => fuzz::run(&args),
        Command::Shells => shells::run(&args),
        Command::SyntaxErrors => syntax_errors::run(&args),
        Command::Audit => audit(&args),
        Command::Snapshot => snapshot::run(&args),
        Command::Bench => bench::run(&args),
        Command::Validity => validity::run(args.step, &args.validity),
        Command::Schemas => schemas::run(),
        Command::Judge => judge::run(&args),
        Command::RealScripts => real_scripts::run(&args),
        Command::Port => port::run(&args),
        Command::Classes => port::run_classes(&args),
        Command::Extract => {
            let src = std::path::Path::new(&args.repo).join("src/ShellCheck");
            corpus::coverage(&src).and_then(|coverage| {
                if let Some(path) = &args.corpus_output {
                    let json =
                        serde_json::to_string_pretty(&coverage).map_err(|e| e.to_string())?;
                    std::fs::write(path, format!("{json}\n")).map_err(|e| e.to_string())?;
                }
                let e = coverage.entries;
                println!("{} properties", e.len());
                for entry in e.iter().take(args.limit.unwrap_or(0)) {
                    println!("{}\t{}\t{:?}", entry.id, entry.helper, entry.script);
                }
                Ok(true)
            })
        }
    };
    if let Err(msg) = &res {
        eprintln!("conformance: {msg}");
    }
    ExitCode::from(status(&res))
}

/// The exit status for a command's outcome: 0 when it passed, 1 when it
/// found a difference, 2 when the harness itself failed.
const fn status(res: &Result<bool, String>) -> u8 {
    match res {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(_) => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The CI job runs this test too, and there the answer must still be no.
    #[test]
    fn a_test_never_reports_to_the_ci_job() {
        assert!(!reports_to_ci());
    }

    fn ck(code: i64, msg: &str) -> CommentKey {
        CommentKey {
            line: 1,
            column: 1,
            end_line: 1,
            end_column: 1,
            level: "warning".to_string(),
            code,
            message: msg.to_string(),
            fix: None,
        }
    }

    #[test]
    fn identical_sequences_match() {
        let a = vec![ck(2086, "Double quote"), ck(2148, "Add shebang")];
        let b = vec![ck(2086, "Double quote"), ck(2148, "Add shebang")];
        assert!(keys_match(&a, &b));
    }

    #[test]
    fn order_matters() {
        let a = vec![ck(2086, "a"), ck(2148, "b")];
        let b = vec![ck(2148, "b"), ck(2086, "a")];
        assert!(!keys_match(&a, &b));
    }

    #[test]
    fn different_length_mismatches() {
        let a = vec![ck(2086, "a")];
        let b = vec![ck(2086, "a"), ck(2148, "b")];
        assert!(!keys_match(&a, &b));
    }

    #[test]
    fn key_from_value_extracts_fields_and_fix() {
        let v: Value = serde_json::from_str(
            r#"{"file":"-","line":2,"endLine":2,"column":3,"endColumn":9,
                "level":"style","code":2086,"message":"m",
                "fix":{"replacements":[{"line":2,"column":3,"endLine":2,"endColumn":3,
                       "insertionPoint":"beforeStart","precedence":7,"replacement":"\""}]}}"#,
        )
        .unwrap();
        let k = key_from_value(&v);
        assert_eq!((k.line, k.column, k.end_column), (2, 3, 9));
        assert_eq!(k.code, 2086);
        let reps = k.fix.expect("fix present");
        assert_eq!(reps[0].precedence, 7);
    }

    #[test]
    fn key_from_value_null_fix_is_none() {
        let v: Value = serde_json::from_str(
            r#"{"line":1,"endLine":1,"column":1,"endColumn":1,
                "level":"error","code":2148,"message":"x","fix":null}"#,
        )
        .unwrap();
        assert!(key_from_value(&v).fix.is_none());
    }

    #[test]
    fn render_keys_smoke() {
        assert_eq!(render_keys(&[]), "[]");
        assert!(render_keys(&[ck(2086, "hi")]).contains("SC2086"));
    }

    fn parse(argv: &[&str]) -> Args {
        Args::try_parse_from(std::iter::once("conformance").chain(argv.iter().copied())).unwrap()
    }

    #[test]
    fn args_default_to_gate() {
        assert!(parse(&[]).cmd == Command::Gate);
    }

    #[test]
    fn args_take_a_subcommand_and_flags() {
        let a = parse(&["fuzz", "--seed", "7"]);
        assert!(a.cmd == Command::Fuzz);
        assert_eq!(a.fuzzing.seed, 7);
    }

    #[test]
    fn schemas_is_a_command() {
        assert!(parse(&["schemas"]).cmd == Command::Schemas);
    }

    #[test]
    fn a_later_flag_overrides_an_alias_default() {
        let a = parse(&["shells", "--iterations", "300", "--iterations", "50"]);
        assert_eq!(a.fuzzing.iterations, 50);
    }

    #[test]
    fn unknown_argument_is_an_error() {
        assert!(Args::try_parse_from(["conformance", "--nope"]).is_err());
    }

    /// The oracle falls back to PATH only when nothing names one, and an empty
    /// `ORACLE=` counts as naming nothing.
    #[test]
    fn oracle_default_and_override() {
        assert_eq!(parse(&["--oracle", "/bin/sc"]).oracle(), "/bin/sc");
        let mut a = parse(&[]);
        a.oracle = Some(String::new());
        assert!(matches!(
            a.oracle(),
            ".cache/shellcheck-oracle" | "shellcheck"
        ));
    }

    /// ShellCheck gets the optional check of a property, and only for that
    /// property. The fake oracle writes down what it was asked.
    #[cfg(unix)]
    #[test]
    fn a_property_about_an_optional_check_reaches_the_oracle_with_it_on() {
        use oracle::testing::Scratch;
        use oracle::testing::fake_oracle;

        let scratch = Scratch::new("gate-optional");
        let log = scratch.path().join("asked");
        let oracle = fake_oracle(
            scratch.path(),
            &format!(
                r#"enable=default
                for a; do case $a in --enable=*) enable=${{a#--enable=}} ;; esac; done
                for f; do
                  case $f in --*) continue ;; esac
                  printf '%s: %s\n' "$enable" "$(cat "$f")" >> '{}'
                done
                printf '{{"comments":[]}}\n'"#,
                log.display()
            ),
        );
        let entry = |id: &str, script: &str, enable: Option<&str>| corpus::Entry {
            id: id.to_string(),
            file: "Analytics.hs".to_string(),
            line: 1,
            path: "src/ShellCheck/Analytics.hs".to_string(),
            helper: "verify".to_string(),
            script: script.to_string(),
            enable: enable.map(str::to_string),
        };
        let entries = [
            entry("prop_checkFoo1", "echo a", None),
            entry(
                "prop_checkUuoc1",
                "cat foo | grep bar",
                Some("useless-use-of-cat"),
            ),
            entry("prop_checkFoo2", "echo b", None),
        ];
        let named: Vec<(String, String)> = entries
            .iter()
            .map(|e| (oracle.name(), e.script.clone()))
            .collect();
        let (answers, _) = oracle_answers(&oracle, &entries, &named, None).unwrap();
        assert!(named.iter().all(|(name, _)| answers.contains_key(name)));
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "default: echo a\ndefault: echo b\nuseless-use-of-cat: cat foo | grep bar\n"
        );

        // The port finds SC2002 only with what the entry names.
        let uuoc = &entries[1];
        let script = format!("#!/bin/sh\n{}\n", uuoc.script);
        let codes = |optional: &[String]| -> Vec<i64> {
            port_keys_with(&script, "-", None, optional)
                .unwrap()
                .iter()
                .map(|k| k.code)
                .collect()
        };
        assert_eq!(codes(&[]), Vec::<i64>::new());
        assert_eq!(codes(uuoc.enable.as_slice()), [2002]);
    }

    /// clap validates the definition itself: conflicting flags, a bad default,
    /// a duplicated long name.
    #[test]
    fn command_definition_is_well_formed() {
        use clap::CommandFactory;
        Args::command().debug_assert();
    }

    /// The arguments of `conformance <command>` with `flags`, against an upstream tree in
    /// `scratch` that holds a property for each of `scripts` and an optional check for each pair
    /// in `optional`, with `oracle` as the body of the oracle.
    #[cfg(unix)]
    fn args_in(
        scratch: &oracle::testing::Scratch,
        (command, flags): (&str, &[&str]),
        oracle: &str,
        scripts: &[&str],
        optional: &[(&str, &str)],
    ) -> Args {
        drop(oracle::testing::fake_oracle(scratch.path(), oracle));
        corpus::testing::upstream_tree(scratch.path(), scripts, optional);
        let (oracle, repo) = (scratch.path().join("oracle"), scratch.path());
        let fixed = [
            "conformance".as_ref(),
            command.as_ref(),
            "--quiet".as_ref(),
            "--oracle".as_ref(),
            oracle.as_os_str(),
            "--repo".as_ref(),
            repo.as_os_str(),
        ];
        let flags = flags.iter().map(std::ffi::OsStr::new);
        Args::try_parse_from(fixed.into_iter().chain(flags)).expect("args")
    }

    /// The exit status of `conformance <command>` with `flags`, as [`args_in`] sets it up. The
    /// gate holds the tree to the properties and optional checks it was given.
    #[cfg(unix)]
    fn status_of(
        command: &str,
        flags: &[&str],
        oracle: &str,
        scripts: &[&str],
        optional: &[(&str, &str)],
    ) -> u8 {
        static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let run = RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let scratch = oracle::testing::Scratch::new(&format!("status-of-{command}-{run}"));
        let args = args_in(&scratch, (command, flags), oracle, scripts, optional);
        let pinned = corpus::Extent {
            replayable: scripts.len(),
            unreplayable: 0,
            optional_checks: optional.len(),
            about_optional: 0,
        };
        status(&match args.cmd {
            Command::Gate => gate_on(&args, &pinned),
            Command::Fuzz => fuzz::run(&args),
            _ => unreachable!("{command} is not a command these tests run"),
        })
    }

    #[cfg(unix)]
    const CLEAN: &str = "#!/bin/sh\ntrue";

    #[cfg(unix)]
    #[test]
    fn a_property_without_an_answer_fails_the_gate_with_an_error() {
        let mute = unanswered::testing::dies_on("mute", 3);
        assert_eq!(status_of("gate", &[], &mute, &[CLEAN], &[]), 0);
        assert_eq!(
            status_of("gate", &[], &mute, &[CLEAN, "#!/bin/sh\n# mute"], &[]),
            2
        );
        assert_eq!(status_of("gate", &[], "exit 2", &[CLEAN], &[]), 2);
    }

    #[cfg(unix)]
    #[test]
    fn an_optional_example_without_an_answer_fails_the_gate_with_an_error() {
        let mute = unanswered::testing::dies_on("mute", 3);
        assert_eq!(
            status_of("gate", &[], &mute, &[CLEAN], &[(CLEAN, CLEAN)]),
            0
        );
        for optional in [("#!/bin/sh\n# mute", CLEAN), (CLEAN, "#!/bin/sh\n# mute")] {
            assert_eq!(status_of("gate", &[], &mute, &[CLEAN], &[optional]), 2);
        }
    }

    /// A property that a recorded crash of ShellCheck leaves without an answer is counted, and
    /// the gate passes on the others. The same property fails the gate when ShellCheck ends
    /// another way than a crash does.
    #[cfg(unix)]
    #[test]
    fn a_known_crash_of_shellcheck_does_not_fail_the_gate() {
        let empty_status = "#!/bin/sh\nexit \"\"";
        let dies = |status| unanswered::testing::dies_on("exit \"\"", status);
        assert_eq!(
            status_of("gate", &[], &dies(1), &[CLEAN, empty_status], &[]),
            0
        );
        assert_eq!(
            status_of("gate", &[], &dies(3), &[CLEAN, empty_status], &[]),
            2
        );
    }

    /// A deviation class asks the oracle about a twin of the property's script. Without an
    /// answer the property was not compared, which is an error and no divergence.
    #[cfg(unix)]
    #[test]
    fn a_class_question_without_an_answer_fails_the_gate_with_an_error() {
        use oracle::testing::BACKTICKS_OVER_LINES;
        use oracle::testing::asked_about_the_twin;
        let gate = |oracle: &str| status_of("gate", &[], oracle, &[BACKTICKS_OVER_LINES], &[]);
        assert_eq!(gate(&asked_about_the_twin(true, "exit 1")), 0);
        let refused = asked_about_the_twin(false, "printf '{\"comments\":[]}\\n'; exit 0");
        assert_eq!(gate(&refused), 1);
        assert_eq!(gate(&asked_about_the_twin(false, "exit 3")), 2);
        assert_eq!(gate(&asked_about_the_twin(true, "exit 2")), 2);
    }

    /// A property about an optional check keeps ShellCheck's reason when it has no answer: the
    /// recorded crash is counted with that check on, and another end fails the gate.
    #[cfg(unix)]
    #[test]
    fn a_property_about_an_optional_check_without_an_answer_keeps_its_reason() {
        let empty_status = "#!/bin/sh\nexit \"\"";
        let gate_when_shellcheck_ends_with = |status_of_oracle: u8| {
            let scratch =
                oracle::testing::Scratch::new(&format!("gate-optional-{status_of_oracle}"));
            let dies = unanswered::testing::dies_on("exit \"\"", status_of_oracle);
            let optional = [(CLEAN, CLEAN)];
            let args = args_in(&scratch, ("gate", &[]), &dies, &[CLEAN, CLEAN], &optional);
            // The table of the optional checks and the properties about them share a file.
            let commands = scratch.path().join("src/ShellCheck/Checks/Commands.hs");
            let table = std::fs::read_to_string(&commands).expect("the tree");
            let property =
                format!("prop_checkFakeOptional1 = verify checkFakeOptional1 {empty_status:?}\n");
            std::fs::write(&commands, table + &property).expect("write the tree");
            let pinned = corpus::Extent {
                replayable: 3,
                unreplayable: 0,
                optional_checks: 1,
                about_optional: 1,
            };
            status(&gate_on(&args, &pinned))
        };
        assert_eq!(gate_when_shellcheck_ends_with(1), 0);
        assert_eq!(gate_when_shellcheck_ends_with(3), 2);
    }

    #[cfg(unix)]
    #[test]
    fn inputs_without_an_answer_fail_the_fuzzer_with_an_error() {
        assert_eq!(status_of("fuzz", &[], "exit 2", &[CLEAN], &[]), 2);
    }

    /// The oracle answers, and the tree holds less than the pinned tree does.
    #[cfg(unix)]
    #[test]
    fn a_tree_that_is_not_the_pinned_one_fails_the_gate_with_an_error() {
        let scratch = oracle::testing::Scratch::new("gate-extent");
        let finds_nothing = unanswered::testing::dies_on("mute", 3);
        let args = args_in(&scratch, ("gate", &[]), &finds_nothing, &[CLEAN], &[]);
        let refused = gate(&args).expect_err("a tree with one property");
        assert!(
            refused.contains("holds 1 properties with a script, 0 without and 0 optional checks that 0 properties are about"),
            "{refused}"
        );
    }

    /// Every property is a known crash, so the oracle answered for none.
    #[cfg(unix)]
    #[test]
    fn a_gate_that_compared_nothing_fails_with_an_error() {
        let dies = unanswered::testing::dies_on("exit \"\"", 1);
        let empty_status = "#!/bin/sh\nexit \"\"";
        assert_eq!(status_of("gate", &[], &dies, &[empty_status], &[]), 2);
        assert_eq!(
            status_of("gate", &["--limit", "0"], &dies, &[CLEAN], &[]),
            2
        );
        assert_eq!(
            status_of("gate", &["--limit", "1"], &dies, &[CLEAN], &[]),
            0
        );
    }

    /// The error of `--limit 0` names the flag, not the tree.
    #[cfg(unix)]
    #[test]
    fn a_limit_of_zero_is_refused_by_name() {
        let scratch = oracle::testing::Scratch::new("gate-limit-0");
        let finds_nothing = unanswered::testing::dies_on("mute", 3);
        let flags: &[&str] = &["--limit", "0"];
        let args = args_in(&scratch, ("gate", flags), &finds_nothing, &[CLEAN], &[]);
        let pinned = corpus::Extent {
            replayable: 1,
            unreplayable: 0,
            optional_checks: 0,
            about_optional: 0,
        };
        let refused = gate_on(&args, &pinned).expect_err("no property");
        assert!(refused.starts_with("gate: --limit 0 "), "{refused}");
    }

    #[cfg(unix)]
    #[test]
    fn a_fuzz_run_without_inputs_or_seeds_fails_with_an_error() {
        let finds_nothing = unanswered::testing::dies_on("mute", 3);
        let scratch = oracle::testing::Scratch::new("fuzz-no-inputs");
        let flags: &[&str] = &["--iterations", "0"];
        let args = args_in(&scratch, ("fuzz", flags), &finds_nothing, &[CLEAN], &[]);
        let refused = fuzz::run(&args).expect_err("no inputs");
        assert!(refused.contains("checks nothing"), "{refused}");
        let scratch = oracle::testing::Scratch::new("fuzz-no-seeds");
        let args = args_in(&scratch, ("fuzz", &[]), &finds_nothing, &[], &[]);
        let refused = fuzz::run(&args).expect_err("no seeds");
        assert!(refused.ends_with("to mutate"), "{refused}");
    }

    /// The gate stops at a dialect ShellCheck lacks before it replays a property.
    #[cfg(unix)]
    #[test]
    fn a_dialect_the_oracle_lacks_is_refused_before_the_gate_runs() {
        let lacks_mksh = r#"echo run >> "${0%/*}/runs"
            case " $* " in *" --shell=mksh "*) echo 'Unknown shell: mksh' >&2; exit 4 ;; esac
            printf '{"comments":[]}\n'"#;
        let pinned = corpus::Extent {
            replayable: 2,
            unreplayable: 0,
            optional_checks: 0,
            about_optional: 0,
        };
        let gate_as = |shell: &str| {
            let scratch = oracle::testing::Scratch::new(&format!("gate-as-{shell}"));
            let flags: &[&str] = &["--shell", shell];
            let args = args_in(&scratch, ("gate", flags), lacks_mksh, &[CLEAN, CLEAN], &[]);
            let outcome = gate_on(&args, &pinned);
            let runs = std::fs::read_to_string(scratch.path().join("runs")).expect("the log");
            (outcome, runs.lines().count())
        };
        // One run to ask for the dialect and one for the properties.
        assert_eq!(gate_as("dash"), (Ok(true), 2));
        let (refused, runs) = gate_as("mksh");
        let refused = refused.expect_err("a dialect the oracle lacks");
        assert!(
            refused.starts_with(
                "ShellCheck gives no answer with --shell=mksh (exit 4: Unknown shell: mksh)"
            ),
            "{refused}"
        );
        assert_eq!(runs, 1);
    }

    /// A variable left in the environment must not shorten the gate.
    #[test]
    fn the_limit_is_not_read_from_the_environment() {
        use clap::CommandFactory;
        let command = Args::command();
        let limit = command
            .get_arguments()
            .find(|argument| argument.get_id() == "limit")
            .expect("--limit");
        assert_eq!(limit.get_env(), None);
    }
}
