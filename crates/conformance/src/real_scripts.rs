//! `real-scripts`: both tools on the shell scripts below each `--scripts` directory.
//!
//! The gate and the fuzzer replay property scripts and generated shell. Scripts that people wrote
//! hold spellings neither contains. A finding that only one tool gives fails the run, unless
//! [`crate::deviations`] sanctions it.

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
                if actions_rs::env::is_github_actions() {
                    Annotation::new()
                        .title(format!("Divergence in {path}"))
                        .error(difference);
                }
            }
            Comparison::NoOracleAnswer => {
                unanswered += 1;
                println!("\n{path}\n  ShellCheck gives no answer");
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
    if unanswered == paths.len() {
        return Err(format!("{} answers for no script", args.oracle()));
    }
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

    #[cfg(unix)]
    #[test]
    fn an_oracle_that_answers_for_no_script_fails_the_run() {
        let scratch = Scratch::new("real-silent");
        drop(fake_oracle(scratch.path(), "exit 1"));
        let directory = scratch.path().join("scripts");
        std::fs::create_dir_all(&directory).expect("create the directory");
        std::fs::write(directory.join("a.sh"), "#!/bin/sh\ntrue\n").expect("write a script");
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
        assert_eq!(crate::status(&run(&args)), 2);
    }

    /// `conformance real-scripts` over the scripts in `scratch/scripts`, with an oracle that has a
    /// finding for each script that contains `dirty`.
    #[cfg(unix)]
    fn status_for(test: &str, scripts: &[(&str, &str)]) -> u8 {
        let scratch = Scratch::new(test);
        drop(fake_oracle(scratch.path(), DIRTY_ORACLE));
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
        assert_eq!(status_for("real-clean", &[clean]), 0);
        assert_eq!(status_for("real-dirty", &[clean, dirty]), 1);
        assert_eq!(status_for("real-none", &[("notes.txt", "dirty\n")]), 2);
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
