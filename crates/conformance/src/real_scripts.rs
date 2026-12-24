//! `real-scripts`: both tools on the shell scripts below each `--scripts` directory.
//!
//! The gate and the fuzzer replay property scripts and generated shell. Scripts that people wrote
//! hold spellings neither contains. A finding that only one tool gives fails the run, unless
//! [`crate::deviations`] sanctions it. A script that ShellCheck gives no answer for was not
//! compared, and it fails the run with an error.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use actions_rs::Annotation;

use crate::Args;
use crate::CommentKey;
use crate::judge::Comparison;
use crate::judge::compare;
use crate::oracle;
use crate::script_files;

/// A parse error in one tool can hide hundreds of findings in it.
const SHOWN_PER_SCRIPT: usize = 10;

pub fn run(args: &Args) -> Result<bool, String> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for directory in &args.script_files.scripts {
        let found = script_files::below(directory, is_shell_script)?;
        println!("{}: {} scripts", directory.display(), found.len());
        paths.extend(found.into_iter().map(|(path, _)| path));
    }
    if paths.is_empty() {
        return Err("no scripts to compare: name a directory with --scripts".to_string());
    }
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let compared = compare_in_parallel(args.oracle(), &paths, args.shell.as_deref(), workers)?;

    let (mut identical, mut sanctioned, mut differing) = (0usize, 0usize, 0usize);
    let mut unanswered = 0usize;
    let mut classes: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (path, comparison) in compared {
        let path = on_one_line(&path.display().to_string());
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
                let difference = difference(&path, &port, &oracle);
                println!("\n{difference}");
                if actions_rs::env::is_github_actions() {
                    Annotation::new()
                        .title(format!("Divergence in {path}"))
                        .error(difference);
                }
            }
            Comparison::NoOracleAnswer(why) => {
                unanswered += 1;
                let why = on_one_line(&why);
                println!("\n{path}\n  ShellCheck gives no answer: {why}");
                if actions_rs::env::is_github_actions() {
                    Annotation::new()
                        .title(format!("No answer from ShellCheck for {path}"))
                        .error(why);
                }
            }
        }
    }
    println!();
    for (id, scripts) in &classes {
        println!("sanctioned deviation [{id}]: {scripts} scripts");
    }
    let summary = format!(
        "real scripts: {} scripts, {identical} identical, {sanctioned} sanctioned, {differing} differ, {unanswered} without an answer from ShellCheck",
        paths.len()
    );
    println!("{summary}");
    crate::job_summary(
        &summary,
        &[
            ("scripts", &paths.len()),
            ("identical", &identical),
            ("sanctioned", &sanctioned),
            ("differing", &differing),
            ("unanswered", &unanswered),
        ],
    );
    if unanswered > 0 {
        return Err(format!(
            "{} gives no answer for {unanswered} of {} scripts, so they were not compared",
            args.oracle(),
            paths.len()
        ));
    }
    Ok(differing == 0)
}

/// Each path with its comparison, in order. A worker takes every `workers`th path and has an oracle
/// of its own.
fn compare_in_parallel<'path>(
    oracle: &str,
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
                compare(&oracle::Oracle::new(oracle)?, &share, shell)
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

/// `text` with an escape for each character that ends a line or steers a terminal. A file name
/// may hold a line break, and GitHub Actions reads a line that starts with `::` as a command.
fn on_one_line(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() || matches!(character, '\u{2028}' | '\u{2029}') {
            shown.extend(character.escape_default());
        } else {
            shown.push(character);
        }
    }
    shown
}

/// The findings of `given` that `other` lacks. A finding that `given` holds more often is there
/// once for each copy that `other` lacks.
fn beyond<'key>(given: &'key [CommentKey], other: &[CommentKey]) -> Vec<&'key CommentKey> {
    let mut unmatched: Vec<&CommentKey> = other.iter().collect();
    let has_no_match = |key: &&CommentKey| {
        let matched = unmatched.iter().position(|candidate| candidate == key);
        matched.map(|at| unmatched.swap_remove(at)).is_none()
    };
    given.iter().filter(has_no_match).collect()
}

/// One line for each finding that only one of the tools gives.
fn difference(path: &str, port: &[CommentKey], oracle: &[CommentKey]) -> String {
    let only = |tool: &str, these: &[CommentKey], those: &[CommentKey]| -> Vec<String> {
        beyond(these, those)
            .into_iter()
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

    /// ShellCheck gives a finding once. A tool that gave it twice would differ by the second copy.
    #[test]
    fn a_difference_counts_each_copy_of_a_finding() {
        let port = crate::port_keys("echo $x\n", "-", Some("sh")).expect("port");
        let twice = [port.clone(), port.clone()].concat();
        let more = difference("a.sh", &twice, &port);
        assert_eq!(more.lines().count(), 1 + port.len(), "{more}");
        assert!(
            more.lines()
                .skip(1)
                .all(|line| line.starts_with("  only rshellcheck: ")),
            "{more}"
        );
        let fewer = difference("a.sh", &port, &twice);
        assert_eq!(fewer.lines().count(), 1 + port.len(), "{fewer}");
        assert!(
            fewer
                .lines()
                .skip(1)
                .all(|line| line.starts_with("  only ShellCheck: ")),
            "{fewer}"
        );
        let [first, second, ..] = port.as_slice() else {
            panic!("fewer than two findings");
        };
        let these = [first.clone(), second.clone(), first.clone()];
        assert_eq!(beyond(&these, &port[..2]), [first]);
        assert_eq!(beyond(&these, &these), Vec::<&CommentKey>::new());
    }

    #[test]
    fn a_file_name_with_a_line_break_stays_on_one_line() {
        let name = "x\n::error title=injected::from a file name\r\u{1b}[2J\u{2028}é.sh";
        let shown = on_one_line(name);
        assert_eq!(
            shown,
            "x\\n::error title=injected::from a file name\\r\\u{1b}[2J\\u{2028}é.sh"
        );
        assert_eq!(on_one_line(&shown), shown);
        let port = crate::port_keys("echo $x\n", "-", Some("sh")).expect("port");
        let report = difference(&shown, &port, &[]);
        assert_eq!(report.lines().count(), 1 + port.len(), "{report}");
        assert!(
            !report.lines().any(|line| line.starts_with("::")),
            "{report}"
        );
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
