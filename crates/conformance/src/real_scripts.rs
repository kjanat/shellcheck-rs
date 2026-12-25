//! `real-scripts`: both tools on the shell scripts below each `--scripts` directory.
//!
//! The gate and the fuzzer replay property scripts and generated shell. Scripts that people wrote
//! hold spellings neither contains. A finding that only one tool gives fails the run, unless
//! [`crate::deviations`] sanctions it. A script that ShellCheck gives no answer for was not
//! compared, and it fails the run with an error. So does a script that ShellCheck was not asked
//! about, because a worker gave up on it first.
//!
//! The port has a process of its own for each script, and a deadline (see [`crate::port`]). So have
//! the deviation classes. A script that either gives no answer for is named, and it fails the run
//! with an error too. So does a script that the port was not asked about, because it hung on too
//! many before.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use actions_rs::Annotation;

use crate::Args;
use crate::CommentKey;
use crate::judge::Comparison;
use crate::judge::compare_with;
use crate::oracle;
use crate::port::Port;
use crate::script_files;

/// A parse error in one tool can hide hundreds of findings in it.
const SHOWN_PER_SCRIPT: usize = 10;

pub fn run(args: &Args) -> Result<bool, String> {
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let tools = Tools {
        new_oracle: &|| oracle::Oracle::new(args.oracle()),
        port: &Port::of_this_run()?,
    };
    run_with(args, workers, &tools)
}

/// [`run`] with `workers` workers, which compare with `tools`.
fn run_with(args: &Args, workers: usize, tools: &Tools) -> Result<bool, String> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for directory in &args.script_files.scripts {
        let found = script_files::below(directory, is_shell_script)?;
        println!("{}: {} scripts", directory.display(), found.len());
        paths.extend(found.into_iter().map(|(path, _)| path));
    }
    if paths.is_empty() {
        return Err("no scripts to compare: name a directory with --scripts".to_string());
    }
    let compared = compare_each(tools, &paths, args.shell.as_deref(), workers)?;

    let (mut identical, mut sanctioned, mut differing) = (0usize, 0usize, 0usize);
    let mut unanswered = 0usize;
    let mut port_unanswered = 0usize;
    let mut not_asked: BTreeMap<String, usize> = BTreeMap::new();
    let mut port_not_asked: BTreeMap<String, usize> = BTreeMap::new();
    let mut classes: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (path, comparison) in compared {
        let path = path.display();
        match comparison {
            Comparison::Identical => identical += 1,
            Comparison::Sanctioned(ids) => {
                sanctioned += 1;
                for id in ids {
                    *classes.entry(id).or_default() += 1;
                }
            }
            Comparison::Differs { port, oracle } => {
                differing += 1;
                let difference = difference(&path.to_string(), &port, &oracle);
                println!("\n{difference}");
                if crate::reports_to_ci() {
                    Annotation::new()
                        .title(format!("Divergence in {path}"))
                        .error(difference);
                }
            }
            Comparison::NoOracleAnswer(why) => {
                unanswered += 1;
                println!("\n{path}\n  ShellCheck gives no answer: {why}");
                if crate::reports_to_ci() {
                    Annotation::new()
                        .title(format!("No answer from ShellCheck for {path}"))
                        .error(why);
                }
            }
            Comparison::NotAsked(why) => {
                unanswered += 1;
                *not_asked.entry(why).or_default() += 1;
            }
            Comparison::NoPortAnswer(why) => {
                port_unanswered += 1;
                print_no_port_answer(&path, &why);
            }
            Comparison::PortNotAsked(why) => {
                port_unanswered += 1;
                *port_not_asked.entry(why).or_default() += 1;
            }
        }
    }
    print_not_asked("ShellCheck", &not_asked);
    print_not_asked("rshellcheck", &port_not_asked);
    println!();
    for (id, scripts) in &classes {
        println!("sanctioned deviation [{id}]: {scripts} scripts");
    }
    let summary = format!(
        "real scripts: {} scripts, {identical} identical, {sanctioned} sanctioned, {differing} differ, {unanswered} without an answer from ShellCheck",
        paths.len()
    );
    let summary = format!("{summary}, {port_unanswered} without an answer from rshellcheck");
    println!("{summary}");
    crate::job_summary(
        &summary,
        &[
            ("scripts", &paths.len()),
            ("identical", &identical),
            ("sanctioned", &sanctioned),
            ("differing", &differing),
            ("unanswered", &unanswered),
            ("port_unanswered", &port_unanswered),
        ],
    );
    if unanswered > 0 {
        return Err(format!(
            "{} gives no answer for {unanswered} of {} scripts, so they were not compared",
            args.oracle(),
            paths.len()
        ));
    }
    if port_unanswered > 0 {
        return Err(format!(
            "rshellcheck gives no answer for {port_unanswered} of {} scripts, so they were not compared",
            paths.len()
        ));
    }
    Ok(differing == 0)
}

/// Say that the port gave no answer for the script at `path`, as the run says it for ShellCheck.
fn print_no_port_answer(path: &std::path::Display, why: &str) {
    println!("\n{path}\n  rshellcheck gives no answer: {why}");
    if crate::reports_to_ci() {
        Annotation::new()
            .title(format!("No answer from rshellcheck for {path}"))
            .error(why);
    }
}

/// Say how many scripts `tool` was not asked about, for each reason.
///
/// A worker that gives up on its oracle leaves the rest of its share, which can be a quarter of
/// the scripts. They have one reason, so they are counted and not listed.
fn print_not_asked(tool: &str, not_asked: &BTreeMap<String, usize>) {
    for (why, scripts) in not_asked {
        println!("\n{scripts} scripts were not given to {tool}: {why}");
        if crate::reports_to_ci() {
            Annotation::new()
                .title(format!("{scripts} scripts not given to {tool}"))
                .error(why);
        }
    }
}

/// What the workers compare the scripts with.
struct Tools<'a> {
    /// Makes the oracle of one worker.
    new_oracle: &'a (dyn Fn() -> Result<oracle::Oracle, String> + Sync),
    port: &'a Port,
}

/// [`compare_each`] with the oracle that a path names, for the tests.
#[cfg(test)]
fn compare_in_parallel<'path>(
    oracle: &str,
    paths: &'path [PathBuf],
    shell: Option<&str>,
    workers: usize,
) -> Result<Vec<(&'path Path, Comparison)>, String> {
    let tools = Tools {
        new_oracle: &|| oracle::Oracle::new(oracle),
        port: &Port::of_this_run()?,
    };
    compare_each(&tools, paths, shell, workers)
}

/// Each path with its comparison, in order. A worker takes every `workers`th path and has an oracle
/// of its own.
fn compare_each<'path>(
    tools: &Tools,
    paths: &'path [PathBuf],
    shell: Option<&str>,
    workers: usize,
) -> Result<Vec<(&'path Path, Comparison)>, String> {
    let shares: Result<Vec<_>, String> = std::thread::scope(|scope| {
        let mut running = Vec::with_capacity(workers);
        for worker in 0..workers {
            running.push(scope.spawn(move || {
                let share: Vec<PathBuf> = paths
                    .iter()
                    .skip(worker)
                    .step_by(workers)
                    .cloned()
                    .collect();
                compare_with(&(tools.new_oracle)()?, tools.port, &share, shell)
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
    let mut shares: Vec<_> = shares?.into_iter().map(Vec::into_iter).collect();
    Ok(paths
        .iter()
        .enumerate()
        .filter_map(|(index, path)| Some((path.as_path(), shares[index % workers].next()?)))
        .collect())
}

/// Whether a file is a script in a shell the port knows, by its first line or else its extension.
fn is_shell_script(path: &Path, first_line: &str) -> bool {
    if let Some(interpreter) = first_line.strip_prefix("#!") {
        let executable = rshellcheck_core::ast_lib::executable_from_shebang(interpreter.trim());
        return crate::parse_dialect(&executable).is_some();
    }
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| crate::parse_dialect(extension).is_some())
}

/// One line for each finding that only one of the tools gives.
fn difference(path: &str, port: &[CommentKey], oracle: &[CommentKey]) -> String {
    let only = |tool: &str, these: &[CommentKey], those: &[CommentKey]| -> Vec<String> {
        these
            .iter()
            .filter(|key| !those.contains(key))
            .map(|key| {
                format!(
                    "  only {tool}: {}",
                    crate::render_keys(std::slice::from_ref(key))
                )
            })
            .collect()
    };
    let mut lines = only("ShellCheck", oracle, port);
    lines.extend(only("rshellcheck", port, oracle));
    if lines.is_empty() {
        lines.push("  the same findings in another order".to_string());
    }
    let hidden = lines.len().saturating_sub(SHOWN_PER_SCRIPT);
    if hidden > 0 {
        lines.truncate(SHOWN_PER_SCRIPT);
        lines.push(format!("  and {hidden} more"));
    }
    format!("{path}\n{}", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oracle::testing::DIRTY_ORACLE;
    use crate::oracle::testing::Scratch;
    use crate::oracle::testing::fake_oracle;
    use clap::Parser;

    #[test]
    fn a_script_names_its_shell_in_the_first_line_or_the_extension() {
        for (name, first_line, expected) in [
            ("a", "#!/bin/sh", true),
            ("b", "#!/usr/bin/env -S bash -e", true),
            ("c", "#!/bin/zsh", true),
            ("c", "#! /bin/bash", true),
            ("c", "#!zsh", true),
            ("d.sh", "#!/usr/bin/python3", false),
            ("e.sh", "echo e", true),
            ("f.ksh", "", true),
            ("g.py", "import g", false),
            ("h", "echo h", false),
        ] {
            assert_eq!(
                is_shell_script(Path::new(name), first_line),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn a_difference_names_the_tool_that_gives_each_finding() {
        let port = crate::port_keys("echo $x\n", "-", Some("sh")).expect("port");
        let [first, rest @ ..] = port.as_slice() else {
            panic!("no findings");
        };
        assert_ne!(rest, []);
        let less = difference("a.sh", rest, &port);
        assert_eq!(less.lines().count(), 2, "{less}");
        assert!(less.starts_with("a.sh\n  only ShellCheck: "), "{less}");
        assert!(less.contains(&format!("SC{}", first.code)), "{less}");
        assert!(difference("a.sh", &port, rest).contains("\n  only rshellcheck: "));
        let mut reversed = port.clone();
        reversed.reverse();
        assert_eq!(
            difference("a.sh", &port, &reversed),
            "a.sh\n  the same findings in another order"
        );
        let many = difference("a.sh", &vec![first.clone(); SHOWN_PER_SCRIPT + 2], &[]);
        assert_eq!(many.lines().count(), SHOWN_PER_SCRIPT + 2, "{many}");
        assert!(many.ends_with("\n  and 2 more"), "{many}");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_name_that_is_not_utf_8_is_compared() {
        use std::os::unix::ffi::OsStrExt;
        let scratch = Scratch::new("real-latin1");
        drop(fake_oracle(scratch.path(), DIRTY_ORACLE));
        let path = scratch
            .path()
            .join(std::ffi::OsStr::from_bytes(b"caf\xe9.sh"));
        std::fs::write(&path, "#!/bin/sh\ntrue\n").expect("write a script");
        let longest = [vec![0xe9; 251], b".zsh".to_vec()].concat();
        let longest = scratch.path().join(std::ffi::OsStr::from_bytes(&longest));
        std::fs::write(&longest, "#!/bin/sh\ntrue\n").expect("write a script");
        let oracle = scratch.path().join("oracle").to_string_lossy().into_owned();
        let paths = [path, longest];
        let compared = compare_in_parallel(&oracle, &paths, None, 1).expect("compare");
        assert!(matches!(
            compared[..],
            [(_, Comparison::Identical), (_, Comparison::Identical)]
        ));
    }

    /// An oracle that answers for no script in a run with one that contains `mute`.
    #[cfg(unix)]
    const MUTE_ORACLE: &str = r#"for f; do
      case $f in --*) continue ;; esac
      case $(cat "$f") in *mute*) exit 1 ;; esac
    done
    printf '{"comments":[]}\n'"#;

    #[cfg(unix)]
    #[test]
    fn a_script_without_an_answer_fails_the_run_with_an_error() {
        let clean = ("clean.sh", "#!/bin/sh\ntrue\n");
        let mute = ("mute.sh", "#!/bin/sh\n# mute\n");
        assert_eq!(status_for("real-silent", "exit 1", &[clean]), 2);
        assert_eq!(status_for("real-answered", MUTE_ORACLE, &[clean]), 0);
        assert_eq!(status_for("real-mute", MUTE_ORACLE, &[clean, mute]), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_script_without_an_answer_has_the_reason() {
        let scratch = Scratch::new("real-reason");
        drop(fake_oracle(scratch.path(), MUTE_ORACLE));
        let paths = ["clean", "mute"].map(|name| scratch.path().join(format!("{name}.sh")));
        for path in &paths {
            let name = path.file_stem().expect("a name").to_string_lossy();
            std::fs::write(path, format!("#!/bin/sh\n# {name}\n")).expect("write a script");
        }
        let oracle = scratch.path().join("oracle").to_string_lossy().into_owned();
        let compared = compare_in_parallel(&oracle, &paths, None, 1).expect("compare");
        let [
            (_, Comparison::Identical),
            (_, Comparison::NoOracleAnswer(why)),
        ] = &compared[..]
        else {
            panic!("the second script has an answer");
        };
        assert!(why.starts_with("exit 1: "), "{why}");
    }

    #[cfg(unix)]
    #[test]
    fn scripts_with_the_same_text_each_have_their_own_reason() {
        let scratch = Scratch::new("real-twins");
        drop(fake_oracle(
            scratch.path(),
            r#"for f; do
              case $f in --*) continue ;; esac
              echo "nothing for $f" >&2
              exit 2
            done"#,
        ));
        let paths = ["a.sh", "b.sh"].map(|name| scratch.path().join(name));
        for path in &paths {
            std::fs::write(path, "#!/bin/sh\ntrue\n").expect("write a script");
        }
        let oracle = scratch.path().join("oracle").to_string_lossy().into_owned();
        let compared = compare_in_parallel(&oracle, &paths, None, 1).expect("compare");
        let [
            (_, Comparison::NoOracleAnswer(first)),
            (_, Comparison::NoOracleAnswer(second)),
        ] = &compared[..]
        else {
            panic!("a script has an answer");
        };
        assert!(first.ends_with("/a.sh"), "{first}");
        assert!(second.ends_with("/b.sh"), "{second}");
    }

    /// A deviation class asks the oracle about a twin of the script. Without an answer the
    /// script was not compared, which is an error of the run and no divergence of the port.
    #[cfg(unix)]
    #[test]
    fn a_class_question_without_an_answer_fails_the_run_with_an_error() {
        use crate::oracle::testing::BACKTICKS_OVER_LINES;
        use crate::oracle::testing::asked_about_the_twin;
        let script = ("backticks.sh", BACKTICKS_OVER_LINES);
        let answered = asked_about_the_twin(true, "exit 1");
        assert_eq!(status_for("real-question", &answered, &[script]), 0);
        let refused = asked_about_the_twin(false, "printf '{\"comments\":[]}\\n'; exit 0");
        assert_eq!(status_for("real-question-no", &refused, &[script]), 1);
        let died = asked_about_the_twin(false, "echo died >&2; exit 3");
        assert_eq!(status_for("real-question-died", &died, &[script]), 2);
    }

    /// An oracle that never answers once a script of the run contains `hang`.
    #[cfg(unix)]
    const HANGING_ORACLE: &str = r#"for f; do
      case $f in --*) continue ;; esac
      case $(cat "$f") in *hang*) exec sleep 30 ;; esac
    done
    printf '{"comments":[]}\n'"#;

    /// A worker gives up on its oracle after three scripts in a row without an answer. The
    /// scripts it had not asked about fail the run as those without an answer do, and the error
    /// counts them.
    #[cfg(unix)]
    #[test]
    fn scripts_that_the_oracle_was_not_asked_about_fail_the_run() {
        use std::time::Duration;
        let scratch = Scratch::new("real-not-asked");
        drop(fake_oracle(scratch.path(), HANGING_ORACLE));
        let directory = scratch.path().join("scripts");
        std::fs::create_dir_all(&directory).expect("create the directory");
        let texts = ["true", "# hang", "# hang", "# hang", "true"];
        for (index, text) in texts.iter().enumerate() {
            let script = format!("#!/bin/sh\n{text}\n");
            std::fs::write(directory.join(format!("{index}.sh")), script).expect("write a script");
        }
        let oracle = scratch.path().join("oracle");
        let args = Args::try_parse_from([
            "conformance".as_ref(),
            "real-scripts".as_ref(),
            "--oracle".as_ref(),
            oracle.as_os_str(),
            "--scripts".as_ref(),
            directory.as_os_str(),
        ])
        .expect("args");
        let quick = || {
            let oracle = oracle::Oracle::new(&oracle.to_string_lossy())?;
            Ok(oracle.with_allowance(Duration::from_millis(100), Duration::ZERO))
        };
        let tools = Tools {
            new_oracle: &quick,
            port: &Port::of_this_run().expect("port"),
        };
        let error = run_with(&args, 1, &tools).expect_err("a script was not compared");
        assert!(
            error.ends_with("gives no answer for 4 of 5 scripts, so they were not compared"),
            "{error}"
        );
    }

    /// The port runs out of time on one script. The run names it, compares the others, and ends
    /// with an error, because that script was not compared.
    #[cfg(unix)]
    #[test]
    fn a_script_the_port_gives_no_answer_for_fails_the_run_with_an_error() {
        use std::time::Duration;
        let scratch = Scratch::new("real-port-hangs");
        drop(fake_oracle(scratch.path(), DIRTY_ORACLE));
        let port_scratch = Scratch::new("real-port-hangs-port");
        drop(fake_oracle(
            port_scratch.path(),
            r#"case $(cat) in *hang*) exec sleep 30 ;; esac; echo '{"comments":[]}'"#,
        ));
        let oracle = scratch.path().join("oracle");
        let tools = Tools {
            new_oracle: &|| oracle::Oracle::new(&oracle.to_string_lossy()),
            port: &Port::process(
                port_scratch.path().join("oracle"),
                Duration::from_millis(100),
            ),
        };
        let run_on = |scripts: &[&str]| {
            let directory = scratch.path().join(format!("scripts-{}", scripts.len()));
            std::fs::create_dir_all(&directory).expect("create the directory");
            for (index, text) in scripts.iter().enumerate() {
                let script = format!("#!/bin/sh\n{text}\n");
                std::fs::write(directory.join(format!("{index}.sh")), script).expect("write");
            }
            let args = Args::try_parse_from([
                "conformance".as_ref(),
                "real-scripts".as_ref(),
                "--scripts".as_ref(),
                directory.as_os_str(),
            ])
            .expect("args");
            run_with(&args, 2, &tools)
        };
        assert_eq!(run_on(&["true"]), Ok(true));
        assert_eq!(
            run_on(&["true", "# hang", "true"]),
            Err(
                "rshellcheck gives no answer for 1 of 3 scripts, so they were not compared"
                    .to_string()
            )
        );
    }

    /// A port that hangs on many scripts is given up on. The scripts after that count as not
    /// compared.
    #[cfg(unix)]
    #[test]
    fn a_port_that_hangs_on_many_scripts_is_given_up_on() {
        use std::time::Duration;
        let scratch = Scratch::new("real-port-given-up");
        drop(fake_oracle(scratch.path(), DIRTY_ORACLE));
        let port_scratch = Scratch::new("real-port-given-up-port");
        let body = r#"case $(cat) in *hang*) exec sleep 30 ;; esac; echo '{"comments":[]}'"#;
        drop(fake_oracle(port_scratch.path(), body));
        let paths: Vec<PathBuf> = (0..13)
            .map(|index| {
                let path = scratch.path().join(format!("{index}.sh"));
                // A script with an answer among those that hang starts no new count.
                let text = if index == 5 { "true" } else { "# hang" };
                std::fs::write(&path, format!("#!/bin/sh\n{text}\n")).expect("write a script");
                path
            })
            .collect();
        let oracle = scratch.path().join("oracle");
        let port = Port::process(
            port_scratch.path().join("oracle"),
            Duration::from_millis(100),
        );
        let tools = Tools {
            new_oracle: &|| oracle::Oracle::new(&oracle.to_string_lossy()),
            port: &port,
        };
        let compared = compare_each(&tools, &paths, None, 1).expect("compare");
        for (index, (_, comparison)) in compared.iter().enumerate() {
            let expected = match (index, comparison) {
                (5, Comparison::Identical) => true,
                (5, _) => false,
                (0..=10, Comparison::NoPortAnswer(why)) => why.starts_with("no answer within"),
                (11.., Comparison::PortNotAsked(why)) => {
                    why == "rshellcheck ran out of time for 10 scripts"
                }
                _ => false,
            };
            assert!(expected, "script {index}");
        }
    }

    /// `conformance real-scripts` over the scripts in `scratch/scripts`, with `oracle` as the body
    /// of the oracle.
    #[cfg(unix)]
    fn status_for(test: &str, oracle: &str, scripts: &[(&str, &str)]) -> u8 {
        let scratch = Scratch::new(test);
        drop(fake_oracle(scratch.path(), oracle));
        let directory = scratch.path().join("scripts");
        std::fs::create_dir_all(&directory).expect("create the directory");
        for (name, text) in scripts {
            std::fs::write(directory.join(name), text).expect("write a script");
        }
        let oracle = scratch.path().join("oracle");
        let args = Args::try_parse_from([
            "conformance".as_ref(),
            "real-scripts".as_ref(),
            "--oracle".as_ref(),
            oracle.as_os_str(),
            "--scripts".as_ref(),
            directory.as_os_str(),
        ])
        .expect("args");
        crate::status(&run(&args))
    }

    #[cfg(unix)]
    #[test]
    fn a_script_with_a_difference_fails_the_run() {
        let clean = ("clean.sh", "#!/bin/sh\ntrue\n");
        let dirty = ("dirty.sh", "#!/bin/sh\n# dirty\n");
        assert_eq!(status_for("real-clean", DIRTY_ORACLE, &[clean]), 0);
        assert_eq!(status_for("real-dirty", DIRTY_ORACLE, &[clean, dirty]), 1);
        let notes = ("notes.txt", "dirty\n");
        assert_eq!(status_for("real-none", DIRTY_ORACLE, &[notes]), 2);
    }

    #[cfg(unix)]
    #[test]
    fn each_path_keeps_its_own_comparison_with_any_number_of_workers() {
        let scratch = Scratch::new("real-workers");
        drop(fake_oracle(scratch.path(), DIRTY_ORACLE));
        let paths: Vec<PathBuf> = (0..7)
            .map(|index| {
                let path = scratch.path().join(format!("{index}.sh"));
                let comment = if index % 3 == 0 { "# dirty\n" } else { "" };
                std::fs::write(&path, format!("#!/bin/sh\n{comment}true\n")).expect("write");
                path
            })
            .collect();
        let oracle = scratch.path().join("oracle").to_string_lossy().into_owned();
        for workers in [1, 2, 3, 10] {
            let compared = compare_in_parallel(&oracle, &paths, None, workers).expect("compare");
            let names: Vec<_> = compared.iter().map(|(path, _)| *path).collect();
            assert_eq!(names, paths, "{workers} workers");
            let differing: Vec<_> = compared
                .iter()
                .map(|(_, comparison)| matches!(comparison, Comparison::Differs { .. }))
                .collect();
            assert_eq!(
                differing,
                [true, false, false, true, false, false, true],
                "{workers} workers"
            );
        }
        assert!(compare_in_parallel("/absent/shellcheck", &paths, None, 2).is_err());
    }
}
