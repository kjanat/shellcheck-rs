//! `real-scripts`: both tools on the shell scripts below each `--scripts` directory.
//!
//! The gate and the fuzzer replay property scripts and generated shell. Scripts that people wrote
//! hold spellings neither contains. A finding that only one tool gives fails the run, unless
//! [`crate::deviations`] sanctions it. A script that ShellCheck gives no answer for was not
//! compared, and it fails the run with an error.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;

use actions_rs::Annotation;

use crate::Args;
use crate::CommentKey;
use crate::judge::Comparison;
use crate::judge::compare;
use crate::oracle;
use crate::script_files;

/// A parse error in one tool can hide hundreds of findings in it.
const SHOWN_PER_SCRIPT: usize = 10;

/// A repository that `tools/real-scripts.sh` fetches: its name, its revision there, and the number
/// of scripts that the comparison reads in it.
type Pinned<'pin> = (&'pin str, &'pin str, usize);

/// The number of scripts in each fetched repository. A change to what counts as a script moves a
/// number here, and so does a new revision. Fewer scripts for any other reason mean that some
/// were not compared.
const PINNED_SCRIPTS: [(&str, usize); 10] = [
    ("Bash-it/bash-it", 384),
    ("akinomyoga/ble.sh", 158),
    ("community-scripts/ProxmoxVE", 1591),
    ("dokku/dokku", 680),
    ("git/git", 1356),
    ("ko1nksm/shellspec", 286),
    ("omacom/omarchy", 1807),
    ("openwrt/openwrt", 562),
    ("pyenv/pyenv", 118),
    ("scop/bash-completion", 567),
];

/// The fetched repositories. The fetcher holds the revisions, one `["name"]=revision` each.
fn pinned() -> Result<Vec<Pinned<'static>>, String> {
    let fetcher = include_str!("../../../tools/real-scripts.sh");
    let revisions: Vec<(&str, &str)> = fetcher
        .lines()
        .filter_map(|line| line.trim().strip_prefix("[\"")?.split_once("\"]="))
        .collect();
    let named = |wanted: &str| revisions.iter().find(|(name, _)| *name == wanted);
    if let Some((name, _)) = revisions
        .iter()
        .find(|(name, _)| !PINNED_SCRIPTS.iter().any(|(pinned, _)| pinned == name))
    {
        return Err(format!(
            "real_scripts.rs pins no number of scripts for {name}"
        ));
    }
    PINNED_SCRIPTS
        .iter()
        .map(|(name, scripts)| {
            let (_, revision) = named(name)
                .ok_or_else(|| format!("tools/real-scripts.sh pins no revision for {name}"))?;
            Ok((*name, *revision, *scripts))
        })
        .collect()
}

pub fn run(args: &Args) -> Result<bool, String> {
    run_with(args, args.any_oracle_version())
}

/// [`run`], which takes an oracle of another version than the pinned one when `any_version` is
/// set. The pin is the one this binary was built with: the mode reads nothing below `--repo`, so
/// it runs in any directory.
fn run_with(args: &Args, any_version: bool) -> Result<bool, String> {
    let named = oracle::Oracle::new(args.oracle())?;
    println!("{}", oracle::verify_pinned(&named, any_version)?);
    drop(named);
    println!("{}", crate::shells::evidence());
    let pinned = pinned()?;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut left_out = 0usize;
    for directory in &args.script_files.scripts {
        let found = script_files::below(directory, is_shell_script)?;
        println!("{}: {} scripts", directory.display(), found.scripts.len());
        println!("{}", found.reasons().join("\n"));
        left_out += found.left_out();
        let scripts: Vec<PathBuf> = found.scripts.into_iter().map(|(path, _)| path).collect();
        for line in pinned_repositories(&pinned, directory, &scripts, changed_files)? {
            println!("{line}");
        }
        paths.extend(scripts);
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
            Comparison::NoOracleAnswer(why) => {
                unanswered += 1;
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
        "real scripts: {} scripts, {identical} identical, {sanctioned} sanctioned, {differing} differ, {unanswered} without an answer from ShellCheck, {left_out} left out",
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
            ("left_out", &left_out),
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

/// The variables that git sets for a hook, as `git rev-parse --local-env-vars` lists them. With
/// one of them, git answers for the repository of the hook. The settings among them
/// (`GIT_CONFIG` and the like) stay, as in the fetcher.
const GIT_OF_A_HOOK: [&str; 12] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

/// Git for the checkout in `repository` and for no other. Both directories are named, because git
/// would otherwise answer for a repository around a directory that is no checkout, and a fetched
/// repository lies inside this one.
fn git(repository: &Path) -> Command {
    let mut git = Command::new("git");
    // Git writes what it found into the index when it may, and this check only reads.
    git.arg("--no-optional-locks")
        .arg("--git-dir")
        .arg(repository.join(".git"))
        .arg("--work-tree")
        .arg(repository)
        .stdin(Stdio::null());
    for variable in GIT_OF_A_HOOK {
        git.env_remove(variable);
    }
    git
}

/// What git prints for `arguments` in `repository`, or why it prints nothing.
fn git_says(repository: &Path, arguments: &[&str]) -> Result<String, String> {
    let said = git(repository)
        .args(arguments)
        .output()
        .map_err(|error| format!("git does not start: {error}"))?;
    if !said.status.success() {
        return Err(format!(
            "{}: {}",
            said.status,
            String::from_utf8_lossy(&said.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&said.stdout).into_owned())
}

/// One line of `git status` for each file in `repository` that is not as its revision has it:
/// changed, removed or added, also when the repository ignores it. The fetcher leaves none.
///
/// Git has no line for a file that the index marks as one it is not to look at, whatever the text
/// of the file is: `git update-index --assume-unchanged` and `--skip-worktree` set such a mark.
/// So a mark is an error when git lists no file. `git ls-files -v` gives `H` to an entry without
/// a mark, and every other letter is taken for one.
fn changed_files(repository: &Path) -> Result<String, String> {
    let changed = git_says(
        repository,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored",
        ],
    )?;
    if !changed.is_empty() {
        return Ok(changed);
    }
    let entries = git_says(repository, &["ls-files", "-v", "-z"])?;
    let marked: Vec<&str> = entries
        .split('\0')
        .filter(|entry| !entry.is_empty() && !entry.starts_with("H "))
        .collect();
    match marked.first() {
        Some(first) => Err(format!(
            "its index keeps git from looking at {} files, the first in git ls-files -v: {first}",
            marked.len()
        )),
        None => Ok(changed),
    }
}

/// One line for each of the `pinned` repositories below `directory`, with its number of
/// `scripts`. It is an error when one of them is missing, is at another revision, holds a file
/// that `changed` lists or has another number of scripts, and when a script is in none of them:
/// the run would compare other scripts than the pinned ones, or fewer, and its summary would not
/// say so. A directory that holds none of the repositories has scripts of another origin, and no
/// number is known for those.
fn pinned_repositories(
    pinned: &[Pinned<'_>],
    directory: &Path,
    scripts: &[PathBuf],
    changed: fn(&Path) -> Result<String, String>,
) -> Result<Vec<String>, String> {
    if !pinned
        .iter()
        .any(|(name, ..)| directory.join(name).is_dir())
    {
        return Ok(Vec::new());
    }
    let (mut lines, mut wrong) = (Vec::new(), Vec::new());
    let mut outside = scripts.len();
    for (name, revision, expected) in pinned {
        let repository = directory.join(name);
        if !repository.is_dir() {
            wrong.push(format!("{name} is missing"));
            continue;
        }
        // The fetcher checks a revision out without a branch, so `HEAD` holds the revision. When
        // it can't be read, the line says why: a directory that is no checkout is one reason, and
        // a file that this user may not read is another.
        let head = repository.join(".git/HEAD");
        let head = std::fs::read_to_string(&head)
            .unwrap_or_else(|error| format!("no revision (read {}: {error})", head.display()));
        if head.trim() == *revision {
            // The revision and the number of scripts stay when the text of a script changes.
            match changed(&repository) {
                Ok(files) => {
                    if let Some(first) = files.lines().next() {
                        wrong.push(format!(
                            "{name} has {} changed files, the first in git status: {}",
                            files.lines().count(),
                            first.trim()
                        ));
                    }
                }
                // No answer is not the answer that nothing changed.
                Err(why) => wrong.push(format!(
                    "{name} has no answer from git on its changed files: {why}"
                )),
            }
        } else {
            let head = head.lines().next().unwrap_or("no revision");
            wrong.push(format!("{name} is at {head}, and {revision} is pinned"));
        }
        let found = scripts
            .iter()
            .filter(|script| script.starts_with(&repository))
            .count();
        outside -= found;
        if found != *expected {
            wrong.push(format!(
                "{name} has {found} scripts, and {expected} are pinned"
            ));
        }
        lines.push(format!("  {name}: {found} scripts, as pinned"));
    }
    if outside > 0 {
        wrong.push(format!("{outside} scripts are in no pinned repository"));
    }
    if wrong.is_empty() {
        return Ok(lines);
    }
    Err(format!(
        "{} does not hold the pinned scripts:\n  {}\n  \
         Fetch them with tools/real-scripts.sh. When the selection or a pin changed on purpose, \
         move the numbers in real_scripts.rs.",
        directory.display(),
        wrong.join("\n  ")
    ))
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
    use crate::oracle::testing::fake_oracle_of;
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

    /// `conformance real-scripts` over the scripts in `scratch/scripts`, with `oracle` as the body
    /// of the oracle.
    #[cfg(unix)]
    fn status_for(test: &str, oracle: &str, scripts: &[(&str, &str)]) -> u8 {
        let scratch = Scratch::new(test);
        drop(fake_oracle(scratch.path(), oracle));
        status_in(&scratch, scripts, false)
    }

    /// The exit status of [`outcome_in`].
    #[cfg(unix)]
    fn status_in(scratch: &Scratch, scripts: &[(&str, &str)], any_version: bool) -> u8 {
        crate::status(&outcome_in(scratch, scripts, any_version))
    }

    /// `conformance real-scripts` over the scripts in `scratch/scripts`, with the oracle that
    /// `scratch` holds, of any version when `any_version` is set. The tests run in the directory
    /// of this crate, which is not the root of the repository, and name no `--repo`.
    #[cfg(unix)]
    fn outcome_in(
        scratch: &Scratch,
        scripts: &[(&str, &str)],
        any_version: bool,
    ) -> Result<bool, String> {
        let directory = scratch.path().join("scripts");
        for (name, text) in scripts {
            let script = directory.join(name);
            std::fs::create_dir_all(script.parent().expect("a directory")).expect("create it");
            std::fs::write(script, text).expect("write a script");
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
        run_with(&args, any_version)
    }

    #[test]
    fn each_repository_that_the_fetcher_names_has_its_number_of_scripts() {
        let pinned = pinned().expect("the pins");
        let names: Vec<&str> = pinned.iter().map(|(name, ..)| *name).collect();
        assert_eq!(names, PINNED_SCRIPTS.map(|(name, _)| name));
        for (name, revision, scripts) in pinned {
            assert_eq!(revision.len(), 40, "{name}");
            assert!(
                revision.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "{name}"
            );
            assert!(scripts > 0, "{name}");
        }
    }

    /// The scripts `names` below a scratch directory that holds the repository `a/b` at revision
    /// `1f` and `c/d` at `2e`, and what [`pinned_repositories`] says about them when no file in
    /// them has changed.
    fn pinned_for(
        test: &str,
        pinned: &[Pinned<'_>],
        names: &[&str],
    ) -> Result<Vec<String>, String> {
        pinned_with(test, pinned, names, |_| Ok(String::new()))
    }

    /// [`pinned_for`], where `changed` lists the changed files of a repository.
    fn pinned_with(
        test: &str,
        pinned: &[Pinned<'_>],
        names: &[&str],
        changed: fn(&Path) -> Result<String, String>,
    ) -> Result<Vec<String>, String> {
        let scratch = Scratch::new(test);
        for (repository, revision) in [("a/b", "1f"), ("c/d", "2e")] {
            let git = scratch.path().join(repository).join(".git");
            std::fs::create_dir_all(&git).expect("create a repository");
            std::fs::write(git.join("HEAD"), format!("{revision}\n")).expect("write its revision");
        }
        let scripts: Vec<PathBuf> = names.iter().map(|name| scratch.path().join(name)).collect();
        pinned_repositories(pinned, scratch.path(), &scripts, changed)
            .map_err(|error| error.replace(&scratch.path().display().to_string(), "DIR"))
    }

    /// The lines of an error of [`pinned_repositories`] that each say what is wrong.
    fn reasons(error: &str) -> Vec<String> {
        let lines: Vec<&str> = error.lines().collect();
        let [first, wrong @ .., last] = lines.as_slice() else {
            panic!("{error}");
        };
        assert!(
            first.ends_with(" does not hold the pinned scripts:"),
            "{first}"
        );
        assert!(
            last.starts_with("  Fetch them with tools/real-scripts.sh."),
            "{last}"
        );
        wrong.iter().map(|line| line.trim().to_string()).collect()
    }

    #[test]
    fn the_pinned_repositories_have_their_revision_and_their_number_of_scripts() {
        let pinned = [("a/b", "1f", 2), ("c/d", "2e", 1)];
        let names = ["a/b/x.sh", "a/b/y/z.sh", "c/d/x.sh"];
        assert_eq!(
            pinned_for("pinned-same", &pinned, &names),
            Ok(vec![
                "  a/b: 2 scripts, as pinned".to_string(),
                "  c/d: 1 scripts, as pinned".to_string()
            ])
        );
        // No repository of the table is there: the scripts have another origin.
        let elsewhere = [("e/f", "1f", 2)];
        assert_eq!(
            pinned_for("pinned-none", &elsewhere, &names),
            Ok(Vec::new())
        );

        let wrong = |test: &str, pinned: &[Pinned<'_>], names: &[&str]| -> Vec<String> {
            let error = pinned_for(test, pinned, names).expect_err("not the pinned scripts");
            assert!(
                error.starts_with("DIR does not hold the pinned scripts:\n"),
                "{error}"
            );
            reasons(&error)
        };
        assert_eq!(
            wrong("pinned-fewer", &pinned, &names[1..]),
            ["a/b has 1 scripts, and 2 are pinned"]
        );
        assert_eq!(
            wrong(
                "pinned-more",
                &pinned,
                &[&names[..], &["c/d/y.sh"]].concat()
            ),
            ["c/d has 2 scripts, and 1 are pinned"]
        );
        assert_eq!(
            wrong(
                "pinned-outside",
                &pinned,
                &[&names[..], &["c/x.sh", "y.sh"]].concat()
            ),
            ["2 scripts are in no pinned repository"]
        );
        let moved = [("a/b", "1f", 2), ("c/d", "3d", 1)];
        assert_eq!(
            wrong("pinned-moved", &moved, &names),
            ["c/d is at 2e, and 3d is pinned"]
        );
        let more = [("a/b", "1f", 2), ("c/d", "2e", 1), ("e/f", "4c", 3)];
        assert_eq!(wrong("pinned-missing", &more, &names), ["e/f is missing"]);
    }

    #[test]
    fn a_pinned_repository_with_a_changed_file_is_an_error() {
        let pinned = [("a/b", "1f", 2), ("c/d", "2e", 1)];
        let names = ["a/b/x.sh", "a/b/y/z.sh", "c/d/x.sh"];
        let wrong = |test: &str,
                     pinned: &[Pinned<'_>],
                     changed: fn(&Path) -> Result<String, String>|
         -> Vec<String> {
            reasons(&pinned_with(test, pinned, &names, changed).expect_err("a changed file"))
        };
        // The revision and the number of scripts are the pinned ones, and a script has other text.
        assert_eq!(
            wrong("pinned-changed", &pinned, |repository| {
                Ok(if repository.ends_with("c/d") {
                    " M x.sh\n?? notes.txt\n".to_string()
                } else {
                    String::new()
                })
            }),
            ["c/d has 2 changed files, the first in git status: M x.sh"]
        );
        // Git gives no answer: nothing says that the files are the pinned ones.
        assert_eq!(
            wrong("pinned-unasked", &pinned, |repository| {
                if repository.ends_with("a/b") {
                    Err("exit status: 128: fatal".to_string())
                } else {
                    Ok(String::new())
                }
            }),
            ["a/b has no answer from git on its changed files: exit status: 128: fatal"]
        );
        // A repository at another revision has that one reason: the fetcher moves it anyway.
        let moved = [("a/b", "1f", 2), ("c/d", "3d", 1)];
        assert_eq!(
            wrong("pinned-moved-and-changed", &moved, |_| Ok(
                " M x.sh\n".to_string()
            )),
            [
                "a/b has 1 changed files, the first in git status: M x.sh",
                "c/d is at 2e, and 3d is pinned"
            ]
        );
    }

    /// Git with `arguments` for the repository in `directory`. The settings of the user who runs
    /// the tests are no part of that repository.
    #[cfg(unix)]
    fn run_git(directory: &Path, arguments: &[&str]) {
        let output = git(directory)
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(arguments)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("run git");
        assert!(output.status.success(), "git {arguments:?}: {output:?}");
    }

    /// A repository in `directory` that holds `x.sh` in its one revision and ignores `*.log`,
    /// checked out without a branch as the fetcher does. It gives the revision.
    #[cfg(unix)]
    fn checkout(directory: &Path) -> String {
        std::fs::create_dir_all(directory).expect("create a directory");
        let run = |arguments: &[&str]| run_git(directory, arguments);
        run(&["init", "--quiet"]);
        // [`changed_files`] asks git with the settings of that user, and the names that the user
        // ignores in every repository are among them. This repository ignores `*.log` alone.
        run(&["config", "core.excludesFile", "/dev/null"]);
        std::fs::write(directory.join("x.sh"), "echo x\n").expect("write a script");
        std::fs::write(directory.join(".gitignore"), "*.log\n").expect("write the ignored names");
        run(&["add", "x.sh", ".gitignore"]);
        run(&["commit", "--quiet", "--message", "revision"]);
        run(&["checkout", "--quiet", "--detach"]);
        let head = std::fs::read_to_string(directory.join(".git/HEAD")).expect("a revision");
        head.trim().to_string()
    }

    #[cfg(unix)]
    #[test]
    fn git_names_each_file_of_a_checkout_that_is_not_as_its_revision_has_it() {
        let scratch = Scratch::new("pinned-git");
        let repository = scratch.path().join("a/b");
        let revision = checkout(&repository);
        assert_eq!(revision.len(), 40, "{revision}");
        let pinned = [("a/b", revision.as_str(), 1)];
        let scripts = [repository.join("x.sh")];
        let said = || pinned_repositories(&pinned, scratch.path(), &scripts, changed_files);
        let wrong = || reasons(&said().expect_err("a changed file"));
        let as_pinned = Ok(vec!["  a/b: 1 scripts, as pinned".to_string()]);
        assert_eq!(said(), as_pinned);

        std::fs::write(repository.join("x.sh"), "echo another\n").expect("change the script");
        assert_eq!(
            wrong(),
            ["a/b has 1 changed files, the first in git status: M x.sh"]
        );
        std::fs::write(repository.join("x.sh"), "echo x\n").expect("write the script again");
        assert_eq!(said(), as_pinned);

        // A file that the revision does not have, also one that the repository ignores.
        std::fs::write(repository.join("notes.txt"), "").expect("add a file");
        assert_eq!(
            wrong(),
            ["a/b has 1 changed files, the first in git status: ?? notes.txt"]
        );
        std::fs::write(repository.join("a.log"), "").expect("add a file");
        assert_eq!(
            wrong(),
            ["a/b has 2 changed files, the first in git status: ?? notes.txt"]
        );
        std::fs::remove_file(repository.join("notes.txt")).expect("remove a file");
        assert_eq!(
            wrong(),
            ["a/b has 1 changed files, the first in git status: !! a.log"]
        );
        std::fs::remove_file(repository.join("a.log")).expect("remove a file");
        assert_eq!(said(), as_pinned);

        // The index can mark a file as one that git is not to look at. Git then has no line for
        // the file, with the text of the revision or with another one.
        for (mark, letter) in [("skip-worktree", 'S'), ("assume-unchanged", 'h')] {
            let unseen = [format!(
                "a/b has no answer from git on its changed files: its index keeps git from \
                 looking at 1 files, the first in git ls-files -v: {letter} x.sh"
            )];
            run_git(&repository, &["update-index", &format!("--{mark}"), "x.sh"]);
            assert_eq!(wrong(), unseen, "{mark}");
            std::fs::write(repository.join("x.sh"), "echo another\n").expect("change the script");
            assert_eq!(wrong(), unseen, "{mark}");
            run_git(
                &repository,
                &["update-index", &format!("--no-{mark}"), "x.sh"],
            );
            assert_eq!(
                wrong(),
                ["a/b has 1 changed files, the first in git status: M x.sh"],
                "{mark}"
            );
            std::fs::write(repository.join("x.sh"), "echo x\n").expect("write the script again");
            assert_eq!(said(), as_pinned, "{mark}");
        }

        // What git can't answer for is not unchanged.
        std::fs::remove_dir_all(repository.join(".git/objects")).expect("break the repository");
        let [reason] = &wrong()[..] else {
            panic!("more than one reason");
        };
        assert!(
            reason.starts_with("a/b has no answer from git on its changed files: exit status: "),
            "{reason}"
        );
    }

    #[test]
    fn a_repository_whose_revision_is_not_read_has_the_reason() {
        let scratch = Scratch::new("pinned-unread");
        let git = scratch.path().join("a/b/.git");
        let pinned = [("a/b", "1f", 0)];
        let wrong = || -> String {
            let error = pinned_repositories(&pinned, scratch.path(), &[], |_| {
                Err("asked for a repository without a revision".to_string())
            })
            .expect_err("no revision");
            let line = error.lines().nth(1).expect("a reason");
            line.replace(&scratch.path().display().to_string(), "DIR")
        };
        // A directory that is no checkout: the system says why there is nothing to read.
        std::fs::create_dir_all(git.parent().expect("a repository")).expect("create a directory");
        let (start, end) = (
            "  a/b is at no revision (read DIR/a/b/.git/HEAD: ",
            "), and 1f is pinned",
        );
        let line = wrong();
        assert!(line.starts_with(start) && line.ends_with(end), "{line}");
        assert!(line.len() > start.len() + end.len(), "{line}");
        // A checkout whose `HEAD` is a file without a revision.
        std::fs::create_dir_all(&git).expect("create a repository");
        std::fs::write(git.join("HEAD"), "").expect("write no revision");
        assert_eq!(wrong(), "  a/b is at no revision, and 1f is pinned");
    }

    #[cfg(unix)]
    #[test]
    fn a_fetched_repository_with_another_number_of_scripts_fails_the_run() {
        let clean = "#!/bin/sh\ntrue\n";
        let (name, revision, expected) = pinned().expect("the pins")[0];
        let head = (format!("{name}/.git/HEAD"), format!("{revision}\n"));
        let script = (format!("{name}/clean.sh"), clean.to_string());
        let scratch = Scratch::new("real-pinned");
        drop(fake_oracle(scratch.path(), DIRTY_ORACLE));
        let files = [(head.0.as_str(), head.1.as_str()), (&script.0, &script.1)];
        // The scratch directory is no checkout that git answers for, which is one more reason. The
        // number of scripts is the one this test is about.
        let error = outcome_in(&scratch, &files, false).expect_err("not the pinned scripts");
        let fewer = format!("\n  {name} has 1 scripts, and {expected} are pinned\n");
        assert!(error.contains(&fewer), "{error}");
        assert_eq!(crate::status(&Err(error)), 2);
        let scratch = Scratch::new("real-not-pinned");
        drop(fake_oracle(scratch.path(), DIRTY_ORACLE));
        assert_eq!(status_in(&scratch, &[("other/clean.sh", clean)], false), 0);
    }

    #[cfg(unix)]
    #[test]
    fn an_oracle_of_another_version_fails_the_run_unless_it_is_allowed() {
        let clean = ("clean.sh", "#!/bin/sh\ntrue\n");
        let scratch = Scratch::new("real-version");
        drop(fake_oracle_of(scratch.path(), "0.9.0", DIRTY_ORACLE));
        assert_eq!(status_in(&scratch, &[clean], false), 2);
        assert_eq!(status_in(&scratch, &[clean], true), 0);
        drop(fake_oracle(scratch.path(), DIRTY_ORACLE));
        assert_eq!(status_in(&scratch, &[clean], false), 0);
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
