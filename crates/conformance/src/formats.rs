//! The output of the `rshellcheck` command in every `--format`, compared with ShellCheck's.
//!
//! The other comparisons call the port as a library and read json1 from ShellCheck. They never
//! start the command, so its formatters, its stderr and its exit status are outside them. Here
//! both commands read the same file, one file in each run, because a run over several files has
//! one footer and one exit status for all of them. Stdout, stderr and the exit status have to be
//! the same bytes. The `sources` list that the port adds to json1 is left out.
//!
//! `real-scripts --formats-every N` runs this on a sample: every Nth of its scripts in the order
//! of their paths, from the first one on. Two tools with other findings print other text, so a
//! sampled script whose findings differ is skipped, and the summary counts it. Those findings are
//! what `real-scripts` reports.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use actions_rs::Annotation;
use serde_json::Value;

use crate::Args;
use crate::judge::Comparison;
use crate::oracle::Oracle;
use crate::oracle::Reach;
use crate::oracle::Run;
use crate::real_scripts::on_one_line;
use crate::real_scripts::path_on_one_line;

/// Every format, with both answers to `--color` where the format has colours.
const FORMATS: [&[&str]; 9] = [
    &["--format=checkstyle"],
    &["--format=diff", "--color=never"],
    &["--format=diff", "--color=always"],
    &["--format=gcc"],
    &["--format=json"],
    &["--format=json1"],
    &["--format=quiet"],
    &["--format=tty", "--color=never"],
    &["--format=tty", "--color=always"],
];

/// How long one run may take. ShellCheck needs a quarter of a minute for the largest scripts, and
/// more on a machine that does other work.
const LIMIT: Duration = Duration::from_secs(300);

/// The scripts to compare the output for.
pub struct Sample {
    every: NonZeroUsize,
    scripts: Vec<PathBuf>,
    /// How many scripts of the sample have other findings in the two tools.
    skipped: usize,
}

impl Sample {
    /// Every `every`th script of `compared`, without those whose findings differ.
    pub fn of(compared: &[(&Path, Comparison)], every: NonZeroUsize) -> Self {
        let sampled: Vec<_> = compared.iter().step_by(every.get()).collect();
        let scripts: Vec<PathBuf> = sampled
            .iter()
            .filter(|(_, comparison)| matches!(comparison, Comparison::Identical))
            .map(|(path, _)| path.to_path_buf())
            .collect();
        Self {
            every,
            skipped: sampled.len() - scripts.len(),
            scripts,
        }
    }
}

/// What the two commands printed for one script in one format.
enum Printed {
    Same,
    /// What differs, on lines that each start with two spaces.
    Differs(String),
    /// ShellCheck did not check the script to its end, for this reason.
    NoOracleAnswer(String),
}

/// Compare the output for each script of `sample` in every format, and print each difference.
/// Without a sample, print that the output was not compared.
pub fn run(args: &Args, sample: Option<&Sample>) -> Result<bool, String> {
    let Some(sample) = sample else {
        println!("output formats: not compared, --formats-every compares them");
        return Ok(true);
    };
    let port = match &args.script_files.port_binary {
        Some(binary) => binary.clone(),
        None => build_port()?,
    };
    println!("output formats: {} is the port", path_on_one_line(&port));
    let oracle = Oracle::new(args.oracle())?.binary().to_path_buf();
    let runs: Vec<(&Path, &[&str])> = sample
        .scripts
        .iter()
        .flat_map(|script| FORMATS.map(|format| (script.as_path(), format)))
        .collect();
    let shell = args.shell.as_deref();
    let printed = in_parallel(&runs, |(script, format)| {
        compare(&oracle, &port, format, shell, script)
    })?;

    let (mut differing, mut unanswered) = (0usize, 0usize);
    for ((script, format), printed) in runs.iter().zip(printed) {
        let (title, text) = match printed {
            Printed::Same => continue,
            Printed::Differs(difference) => {
                differing += 1;
                ("Other output", difference)
            }
            Printed::NoOracleAnswer(why) => {
                unanswered += 1;
                let why = on_one_line(&why);
                (
                    "No output from ShellCheck",
                    format!("  ShellCheck gives no answer: {why}"),
                )
            }
        };
        if differing + unanswered <= args.fuzzing.max_findings {
            let run = format!("{} {}", path_on_one_line(script), format.join(" "));
            println!("\n{run}\n{text}");
            if crate::reports_to_ci() {
                Annotation::new()
                    .title(format!("{title} for {run}"))
                    .error(text);
            }
        }
    }
    let summary = format!(
        "output formats: 1 of {} scripts sampled, {} compared in {} formats, {} skipped because \
         their findings differ, {differing} outputs differ, {unanswered} without an answer from \
         ShellCheck",
        sample.every,
        sample.scripts.len(),
        FORMATS.len(),
        sample.skipped,
    );
    println!("{summary}");
    crate::job_summary(
        &summary,
        &[
            ("format_scripts", &sample.scripts.len()),
            ("format_scripts_skipped", &sample.skipped),
            ("format_differences", &differing),
            ("format_unanswered", &unanswered),
        ],
    );
    if unanswered > 0 {
        return Err(format!(
            "{} gives no answer for {unanswered} of {} outputs, so they were not compared",
            args.oracle(),
            runs.len()
        ));
    }
    crate::compared_something("output formats", sample.scripts.len())?;
    Ok(differing == 0)
}

/// Build the `rshellcheck` command from this tree and return its path. A binary that an earlier
/// build left would show what an older port prints.
fn build_port() -> Result<PathBuf, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let built = Command::new(cargo)
        .args(["build", "--release", "--locked", "--bin", "rshellcheck"])
        // With this crate, so that the build shares what `cargo run` has compiled for it.
        .args(["--package", "rshellcheck", "--package", "conformance"])
        .arg("--message-format=json-render-diagnostics")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("cargo does not start: {error}"))?;
    if !built.status.success() {
        return Err(format!(
            "cargo does not build rshellcheck: {}",
            built.status
        ));
    }
    built_binary(&String::from_utf8_lossy(&built.stdout))
        .ok_or_else(|| "cargo names no rshellcheck binary that it built".to_string())
}

/// The path of the `rshellcheck` binary in the JSON `messages` of cargo.
fn built_binary(messages: &str) -> Option<PathBuf> {
    messages
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| message["target"]["name"] == "rshellcheck")
        .find_map(|message| message["executable"].as_str().map(PathBuf::from))
}

/// What `work` gives for each of `items`, in order.
fn in_parallel<Item: Sync, Done: Send>(
    items: &[Item],
    work: impl Fn(&Item) -> Result<Done, String> + Sync,
) -> Result<Vec<Done>, String> {
    let workers = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let next = AtomicUsize::new(0);
    let shares: Vec<Result<Vec<(usize, Done)>, String>> = std::thread::scope(|scope| {
        let mut running = Vec::with_capacity(workers);
        for _ in 0..workers {
            running.push(scope.spawn(|| {
                let mut done = Vec::new();
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else {
                        return Ok(done);
                    };
                    done.push((index, work(item)?));
                }
            }));
        }
        running
            .into_iter()
            .map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    let mut done = Vec::with_capacity(items.len());
    for share in shares {
        done.extend(share?);
    }
    done.sort_unstable_by_key(|(index, _)| *index);
    Ok(done.into_iter().map(|(_, done)| done).collect())
}

/// Run both commands on `script` in one format.
fn compare(
    oracle: &Path,
    port: &Path,
    format: &[&str],
    shell: Option<&str>,
    script: &Path,
) -> Result<Printed, String> {
    let output_of = |binary: &Path| {
        let mut command = Command::new(binary);
        command.arg("--norc").args(format);
        if let Some(shell) = shell {
            command.arg(format!("--shell={shell}"));
        }
        // ShellCheck writes the text of a script in the encoding of the locale.
        command
            .arg("--")
            .arg(script)
            .env_remove("SHELLCHECK_OPTS")
            .env("LC_ALL", "C.UTF-8");
        Oracle::run_within(&mut command, None, LIMIT, Reach::Leader)
    };
    let expected = output_of(oracle)?;
    if !expected.checked() {
        return Ok(Printed::NoOracleAnswer(expected.failure()));
    }
    let mut given = output_of(port)?;
    if format.contains(&"--format=json1") {
        drop_sources(&mut given.stdout);
    }
    Ok(if given == expected {
        Printed::Same
    } else {
        Printed::Differs(difference(&given, &expected))
    })
}

/// Take the `sources` list out of a json1 document of the port. A comment can't hold the text
/// that starts the list, because a string has a backslash before each quote. Nothing is taken out
/// when something else than the end of the document follows the list, and that end stays as it is.
fn drop_sources(document: &mut Vec<u8>) {
    const LIST: &[u8] = br#","sources":["#;
    if let Some(at) = document
        .windows(LIST.len())
        .rposition(|bytes| bytes == LIST)
        && serde_json::from_slice::<BTreeMap<String, Vec<String>>>(
            &[b"{", &document[at + 1..]].concat(),
        )
        .is_ok_and(|tail| tail.len() == 1)
        && let Some(end) = document.iter().rposition(|byte| *byte == b']')
    {
        document.drain(at..=end);
    }
}

/// The first line of each stream that differs, and how the runs ended when that differs.
fn difference(port: &Run, oracle: &Run) -> String {
    let mut lines = Vec::new();
    if port.ended != oracle.ended {
        lines.push(format!(
            "  ShellCheck ends with {:?}, and rshellcheck with {:?}",
            oracle.ended, port.ended
        ));
    }
    for (stream, port, oracle) in [
        ("stdout", &port.stdout, &oracle.stdout),
        ("stderr", &port.stderr, &oracle.stderr),
    ] {
        if port == oracle {
            continue;
        }
        let split = |bytes: &[u8]| -> Vec<Vec<u8>> {
            bytes
                .split_inclusive(|byte| *byte == b'\n')
                .map(<[u8]>::to_vec)
                .collect()
        };
        let (port, oracle) = (split(port), split(oracle));
        let at = port
            .iter()
            .zip(&oracle)
            .take_while(|(port, oracle)| port == oracle)
            .count();
        let line = |lines: &[Vec<u8>]| {
            lines.get(at).map_or_else(
                || "nothing".to_string(),
                |line| on_one_line(&String::from_utf8_lossy(line)),
            )
        };
        lines.push(format!("  {stream} line {}", at + 1));
        lines.push(format!("    ShellCheck:  {}", line(&oracle)));
        lines.push(format!("    rshellcheck: {}", line(&port)));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_of_the_command_is_compared() {
        let mut compared: Vec<&str> = FORMATS
            .iter()
            .filter_map(|arguments| arguments.first()?.strip_prefix("--format="))
            .collect();
        compared.dedup();
        assert_eq!(compared, rshellcheck::options::SUPPORTED_FORMATS);
    }

    #[test]
    fn a_sample_holds_every_nth_script_with_equal_findings() {
        let paths: Vec<PathBuf> = (0..8).map(|n| PathBuf::from(format!("{n}.sh"))).collect();
        let compared: Vec<(&Path, Comparison)> = paths
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let comparison = if index == 3 {
                    Comparison::Sanctioned {
                        classes: vec!["equal-constants"],
                        port: Vec::new(),
                        oracle: Vec::new(),
                    }
                } else {
                    Comparison::Identical
                };
                (path.as_path(), comparison)
            })
            .collect();
        let of = |every| Sample::of(&compared, NonZeroUsize::new(every).expect("not zero"));
        assert_eq!(of(3).scripts, [paths[0].clone(), paths[6].clone()]);
        assert_eq!(of(3).skipped, 1);
        assert_eq!((of(1).scripts.len(), of(1).skipped), (7, 1));
        assert_eq!((of(9).scripts.len(), of(9).skipped), (1, 0));
    }

    #[test]
    fn the_sources_of_the_port_are_no_difference() {
        for (document, expected) in [
            (r#"{"comments":[],"sources":[]}"#, r#"{"comments":[]}"#),
            (
                r#"{"comments":[{"message":",\"sources\":["}],"sources":["a","b"]}"#,
                r#"{"comments":[{"message":",\"sources\":["}]}"#,
            ),
            (r#"{"comments":[]}"#, r#"{"comments":[]}"#),
            (r#"{"comments":[],"sources":["]"] }"#, r#"{"comments":[] }"#),
            (
                r#"{"comments":[],"sources":[],"more":["a"]}"#,
                r#"{"comments":[],"sources":[],"more":["a"]}"#,
            ),
        ] {
            for end in ["\n", "", "\n\n", " \r\n"] {
                let mut document = format!("{document}{end}").into_bytes();
                drop_sources(&mut document);
                assert_eq!(document, format!("{expected}{end}").into_bytes());
            }
        }
    }

    #[test]
    fn the_messages_of_cargo_name_the_binary() {
        let library =
            r#"{"reason":"compiler-artifact","target":{"name":"rshellcheck"},"executable":null}"#;
        let binary = r#"{"reason":"compiler-artifact","target":{"name":"rshellcheck"},"executable":"/t/rshellcheck"}"#;
        let other = r#"{"reason":"compiler-artifact","target":{"name":"x"},"executable":"/t/x"}"#;
        assert_eq!(
            built_binary(&[other, library, "", binary].join("\n")),
            Some(PathBuf::from("/t/rshellcheck"))
        );
        assert_eq!(built_binary(&[other, library].join("\n")), None);
    }

    /// Two fake commands that print `$f`, the format of the run, in different ways.
    #[cfg(unix)]
    mod with_fakes {
        use super::*;
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::fake_oracle;
        use clap::Parser;

        /// ShellCheck without a finding. A script with `mute` ends it with an error in tty.
        const CLEAN: &str = r#"for a; do
          case $a in --format=*) f=${a#*=} ;; esac
          last=$a
        done
        case $f$(cat "$last") in tty*mute*) echo stuck >&2; exit 3 ;; esac
        case $f in
          json1) printf '{"comments":[]}\n' ;;
          *) printf 'one\n%s\n' "$f" ;;
        esac"#;

        /// `real-scripts` over a clean script and those in `more`, with every format of every
        /// script compared between the oracle [`CLEAN`] and the port `port`.
        fn status_for(test: &str, port: &str, more: &[(&str, &str)]) -> u8 {
            let scratch = Scratch::new(test);
            drop(fake_oracle(scratch.path(), CLEAN));
            let [scripts, ported] = ["scripts", "port"].map(|name| scratch.path().join(name));
            for directory in [&scripts, &ported] {
                std::fs::create_dir_all(directory).expect("create a directory");
            }
            drop(fake_oracle(&ported, port));
            let clean = ("a.sh", "#!/bin/sh\ntrue\n");
            for (name, text) in std::iter::once(&clean).chain(more) {
                std::fs::write(scripts.join(name), text).expect("write a script");
            }
            let args = Args::try_parse_from([
                "conformance".as_ref(),
                "real-scripts".as_ref(),
                "--oracle".as_ref(),
                scratch.path().join("oracle").as_os_str(),
                "--scripts".as_ref(),
                scripts.as_os_str(),
                "--formats-every".as_ref(),
                "1".as_ref(),
                "--port-binary".as_ref(),
                ported.join("oracle").as_os_str(),
            ])
            .expect("args");
            crate::status(&crate::real_scripts::run(&args))
        }

        #[test]
        fn the_same_output_in_every_format_passes() {
            assert_eq!(status_for("formats-same", CLEAN, &[]), 0);
            let sources = CLEAN.replace(r#""comments":[]"#, r#""comments":[],"sources":[]"#);
            assert_ne!(sources, CLEAN);
            assert_eq!(status_for("formats-sources", &sources, &[]), 0);
        }

        /// The findings are equal, and one format prints another line, another error or exits
        /// with another status.
        #[test]
        fn a_format_with_other_output_fails_the_run() {
            for (test, format, then) in [
                ("formats-line", "checkstyle", "echo more"),
                ("formats-stderr", "gcc", "echo more >&2"),
                ("formats-status", "quiet", "exit 1"),
                ("formats-json1", "json1", "echo more"),
            ] {
                let port = format!("{CLEAN}\ncase $f in {format}) {then} ;; esac");
                assert_eq!(status_for(test, &port, &[]), 1, "{test}");
            }
        }

        #[test]
        fn a_format_without_an_answer_from_shellcheck_fails_with_an_error() {
            let mute = ("mute.sh", "#!/bin/sh\n# mute\n");
            assert_eq!(status_for("formats-mute", CLEAN, &[mute]), 2);
        }

        #[test]
        fn a_port_that_does_not_start_fails_with_an_error() {
            let scratch = Scratch::new("formats-absent");
            let oracle = fake_oracle(scratch.path(), CLEAN);
            let absent = scratch.path().join("absent");
            let compared = compare(
                oracle.binary(),
                &absent,
                FORMATS[0],
                None,
                Path::new("a.sh"),
            );
            assert!(compared.is_err());
        }

        /// A sample whose scripts are all skipped shows no agreement.
        #[test]
        fn a_sample_without_a_script_to_compare_fails_with_an_error() {
            let scratch = Scratch::new("formats-none");
            drop(fake_oracle(scratch.path(), CLEAN));
            let oracle = scratch.path().join("oracle");
            let args = Args::try_parse_from([
                "conformance".as_ref(),
                "real-scripts".as_ref(),
                "--oracle".as_ref(),
                oracle.as_os_str(),
                "--port-binary".as_ref(),
                oracle.as_os_str(),
            ])
            .expect("args");
            let sample = Sample {
                every: NonZeroUsize::MIN,
                scripts: Vec::new(),
                skipped: 1,
            };
            let error = run(&args, Some(&sample)).expect_err("nothing was compared");
            assert!(error.contains("compared nothing"), "{error}");
        }

        #[test]
        fn a_difference_names_the_first_line_of_each_stream() {
            let scratch = Scratch::new("formats-difference");
            let print = |name: &str, body: &str| {
                let directory = scratch.path().join(name);
                std::fs::create_dir_all(&directory).expect("create a directory");
                let fake = fake_oracle(&directory, body);
                Oracle::run_within(&mut Command::new(fake.binary()), None, LIMIT, Reach::Leader)
                    .expect("run")
            };
            let oracle = print("a", "printf 'x\\ny\\n'; echo e >&2");
            let port = print("b", "printf 'x\\nz'; exit 1");
            assert_eq!(
                difference(&port, &oracle),
                "  ShellCheck ends with Exited(0), and rshellcheck with Exited(1)\n  \
                 stdout line 2\n    ShellCheck:  y\\n\n    rshellcheck: z\n  \
                 stderr line 1\n    ShellCheck:  e\\n\n    rshellcheck: nothing"
            );
        }
    }
}
