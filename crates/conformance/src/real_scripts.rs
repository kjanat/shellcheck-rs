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
//!
//! Two tools that stop at the same place in a script agree, and neither has looked at the rest of
//! it. [`refused`] asks the shell about each script that the port does not read to the end. The run
//! names each of them, and fails when a shell accepts more of them than `--refused-ceiling`.
//!
//! A sanction is where the comparison trusts the port. The run prints, for each class, how many
//! scripts it sanctioned and how many findings only one tool gives in them. `--sanctioned-report`
//! writes each of those scripts with its classes and those findings to a file, for a reader to
//! check them. The file is there only when the run compared every script and wrote all of it, so
//! an empty file says that the run sanctioned nothing. Two runs can name the same file at the same
//! time. It then holds the whole report of one of them.
//!
//! `--formats-every` also compares what the two commands print for a part of the scripts (see
//! [`crate::formats`]).

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use actions_rs::Annotation;

use crate::Args;
use crate::CommentKey;
use crate::formats;
use crate::judge::Comparison;
use crate::judge::compare_with;
use crate::oracle;
use crate::port::Port;
use crate::script_files;

#[cfg(test)]
#[cfg(unix)]
mod fetcher;
mod refused;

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
    ("akinomyoga/ble.sh", 159),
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
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let tools = Tools {
        new_oracle: &|| oracle::Oracle::new(args.oracle()),
        any_version: args.any_oracle_version(),
        port: &Port::of_this_run()?,
    };
    run_with(args, workers, &tools)
}

/// [`run`] with `workers` workers, which compare with `tools`. The version that the oracle must
/// have is the one that was pinned when this binary was built: the mode reads nothing below
/// `--repo`, so it runs in any directory.
fn run_with(args: &Args, workers: usize, tools: &Tools) -> Result<bool, String> {
    if let Some(file) = &args.script_files.sanctioned_report {
        clear_report(file)?;
    }
    let named = (tools.new_oracle)()?;
    println!("{}", oracle::verify_pinned(&named, tools.any_version)?);
    drop(named);
    println!("{}", crate::shells::evidence());
    let (paths, left_out) = selection(args)?;
    let compared = compare_each(tools, &paths, args.shell.as_deref(), workers)?;

    let (mut identical, mut sanctioned, mut differing) = (0usize, 0usize, 0usize);
    let mut unanswered = 0usize;
    let mut port_unanswered = 0usize;
    let mut not_asked: BTreeMap<String, usize> = BTreeMap::new();
    let mut port_not_asked: BTreeMap<String, usize> = BTreeMap::new();
    let mut excused = Sanctions::new(args.script_files.sanctioned_report.is_some());
    for (path, comparison) in &compared {
        let path = path_on_one_line(path);
        match comparison {
            Comparison::Identical => identical += 1,
            Comparison::Sanctioned {
                classes: ids,
                port,
                oracle,
            } => {
                sanctioned += 1;
                excused.add(&path, ids, port, oracle);
            }
            Comparison::Differs { port, oracle } => {
                differing += 1;
                let difference = difference(&path, port, oracle);
                println!("\n{difference}");
                if crate::reports_to_ci() {
                    Annotation::new()
                        .title(format!("Divergence in {path}"))
                        .error(difference);
                }
            }
            Comparison::NoOracleAnswer(why) => {
                unanswered += 1;
                print_no_answer("ShellCheck", &path, why);
            }
            Comparison::NotAsked(why) => {
                unanswered += 1;
                *not_asked.entry(why.clone()).or_default() += 1;
            }
            Comparison::NoPortAnswer(why) => {
                port_unanswered += 1;
                print_no_answer("rshellcheck", &path, why);
            }
            Comparison::PortNotAsked(why) => {
                port_unanswered += 1;
                *port_not_asked.entry(why.clone()).or_default() += 1;
            }
        }
    }
    print_not_asked("ShellCheck", &not_asked);
    print_not_asked("rshellcheck", &port_not_asked);
    println!();
    for line in sanctioned_lines(&excused.classes) {
        println!("{line}");
    }
    // The report does not name a script without an answer from either tool, so it would pass for one
    // of a run that compared every script.
    if unanswered == 0
        && port_unanswered == 0
        && let (Some(file), Some(report)) = (&args.script_files.sanctioned_report, &excused.report)
    {
        write_report(file, report)?;
        println!(
            "each sanctioned script and what was excused: {}",
            file.display()
        );
    }
    // After the report: it is complete, whatever this meets.
    let refused = refused::Refused::among(&compared, args.shell.as_deref(), workers)?;
    refused.print();
    let summary = format!(
        "real scripts: {} scripts, {identical} identical, {sanctioned} sanctioned, {differing} differ, {unanswered} without an answer from ShellCheck, {port_unanswered} without an answer from rshellcheck, {left_out} left out",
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
            ("port_unanswered", &port_unanswered),
            ("left_out", &left_out),
            ("refused_but_valid", &refused.valid.len()),
        ],
    );
    all_answered(args, paths.len(), unanswered, port_unanswered)?;
    let every = args.script_files.formats_every;
    let sample = every.map(|every| formats::Sample::of(&compared, every));
    // Both run before either error ends the run, so neither hides what the other finds.
    let within = refused.within(args.script_files.refused_ceiling);
    let same_output = formats::run(args, sample.as_ref());
    let (within, same_output) = (within?, same_output?);
    Ok(differing == 0 && within && same_output)
}

/// The scripts below each `--scripts` directory, and how many are left out. A script that lies
/// below two of them is there once.
fn selection(args: &Args) -> Result<(Vec<PathBuf>, usize), String> {
    let pinned = pinned()?;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut left_out = 0usize;
    let mut seen = script_files::Seen::default();
    for directory in &args.script_files.scripts {
        let mut found = script_files::below(directory, is_shell_script)?;
        println!("{}", found_line(directory, found.scripts.len()));
        println!("{}", found.reasons().join("\n"));
        let scripts: Vec<PathBuf> = found.scripts.iter().map(|(path, _)| path.clone()).collect();
        for line in pins(&pinned, directory, &scripts)? {
            println!("{line}");
        }
        if let Some(line) = seen.leave_new(directory, &mut found)? {
            println!("{line}");
        }
        left_out += found.left_out();
        paths.extend(found.scripts.into_iter().map(|(path, _)| path));
    }
    if paths.is_empty() {
        return Err("no scripts to compare: name a directory with --scripts".to_string());
    }
    Ok((paths, left_out))
}

/// An error unless both tools gave an answer for each of `scripts` scripts.
fn all_answered(
    args: &Args,
    scripts: usize,
    unanswered: usize,
    port_unanswered: usize,
) -> Result<(), String> {
    for (tool, without) in [
        (args.oracle(), unanswered),
        ("rshellcheck", port_unanswered),
    ] {
        if without > 0 {
            return Err(format!(
                "{tool} gives no answer for {without} of {scripts} scripts, so they were not compared"
            ));
        }
    }
    Ok(())
}

/// Say that `tool` gave no answer for the script at `path`.
fn print_no_answer(tool: &str, path: &str, why: &str) {
    let why = on_one_line(why);
    println!("\n{path}\n  {tool} gives no answer: {why}");
    if crate::reports_to_ci() {
        Annotation::new()
            .title(format!("No answer from {tool} for {path}"))
            .error(why);
    }
}

/// Say how many scripts `tool` was not asked about, for each reason.
///
/// A worker that gives up on its oracle leaves the rest of its share, which can be a quarter of
/// the scripts. They have one reason, so they are counted and not listed.
fn print_not_asked(tool: &str, not_asked: &BTreeMap<String, usize>) {
    for (why, scripts) in not_asked {
        let why = on_one_line(why);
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
    /// Whether the oracle may be of another version than the pinned one.
    any_version: bool,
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
        any_version: false,
        port: &Port::of_this_run()?,
    };
    compare_each(&tools, paths, shell, workers)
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
/// repository lies inside this one. The names are absolute, so that git finds them from any
/// directory.
fn git(repository: &Path) -> Command {
    let repository = std::path::absolute(repository).unwrap_or_else(|_| repository.to_path_buf());
    let mut git = Command::new("git");
    // Git writes what it found into the index when it may, and this check only reads.
    git.arg("--no-optional-locks")
        .arg("--git-dir")
        .arg(repository.join(".git"))
        .arg("--work-tree")
        .arg(&repository)
        .stdin(Stdio::null());
    for variable in GIT_OF_A_HOOK {
        git.env_remove(variable);
    }
    git
}

/// What git prints for `arguments` in `repository`, or why it prints nothing.
fn git_says(repository: &Path, arguments: &[&str]) -> Result<String, String> {
    printed(git(repository).args(arguments)).map(|text| String::from_utf8_lossy(&text).into_owned())
}

/// What `git` prints, or why it prints nothing.
fn printed(git: &mut Command) -> Result<Vec<u8>, String> {
    let said = git
        .output()
        .map_err(|error| format!("git does not start: {error}"))?;
    if !said.status.success() {
        return Err(format!(
            "{}: {}",
            said.status,
            String::from_utf8_lossy(&said.stderr).trim()
        ));
    }
    Ok(said.stdout)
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
    marked.first().map_or(Ok(changed), |first| {
        Err(format!(
            "its index keeps git from looking at {} files, the first in git ls-files -v: {first}",
            marked.len()
        ))
    })
}

/// The number of names that one git process gets, because a command line can't have any length.
const NAMES_AT_ONCE: usize = 1000;

/// The names of the `scripts` in `repository` that do not hold the bytes that its revision has.
///
/// Git gives no line for such a file when it wrote the other bytes itself: `core.autocrlf` and an
/// attribute such as `eol=crlf` have it write another line end than the revision has.
fn with_other_bytes(repository: &Path, scripts: &[PathBuf]) -> Result<Vec<String>, String> {
    let tree = printed(git(repository).args(["ls-tree", "-r", "-z", "--full-tree", "HEAD"]))?;
    // An entry is its mode, its kind and its hash, then a tab and its name.
    let pinned: HashMap<&[u8], &[u8]> = tree
        .split(|byte| *byte == 0)
        .filter_map(|entry| {
            let tab = entry.iter().position(|byte| *byte == b'\t')?;
            let hash = entry[..tab].rsplit(|byte| *byte == b' ').next()?;
            Some((&entry[tab + 1..], hash))
        })
        .collect();
    let names: Vec<&Path> = scripts
        .iter()
        .filter_map(|script| script.strip_prefix(repository).ok())
        .collect();
    let mut other = Vec::new();
    for names in names.chunks(NAMES_AT_ONCE) {
        let hashes = printed(
            git(repository)
                .args(["hash-object", "--no-filters", "--"])
                .args(names)
                .current_dir(repository),
        )?;
        let mut hashes = hashes.split(|byte| *byte == b'\n');
        for name in names {
            let parts: Vec<&[u8]> = name.iter().map(std::ffi::OsStr::as_encoded_bytes).collect();
            let expected = pinned.get(parts.join(&b'/').as_slice()).copied();
            let hash = hashes.next();
            if expected.is_none() || hash != expected {
                other.push(path_on_one_line(name));
            }
        }
    }
    Ok(other)
}

/// The lines about the pins of the `scripts` below `directory`. It is an error when they are not
/// the pinned ones, as [`pinned_repositories`] says, or when one holds other bytes. A directory
/// without a pinned repository directly below it gets a line that says so. A fetched repository
/// that `--scripts` names itself is one of those.
fn pins(
    pinned: &[Pinned<'_>],
    directory: &Path,
    scripts: &[PathBuf],
) -> Result<Vec<String>, String> {
    let lines = pinned_repositories(pinned, directory, scripts, changed_files)?;
    if lines.is_empty() {
        return Ok(vec![NOT_PINNED.to_string()]);
    }
    let mut wrong = Vec::new();
    for (name, ..) in pinned {
        match with_other_bytes(&directory.join(name), scripts) {
            Ok(other) => {
                if let Some(first) = other.first() {
                    wrong.push(format!(
                        "{name} has {} scripts with other bytes than its revision, the first: \
                         {first}",
                        other.len()
                    ));
                }
            }
            Err(why) => wrong.push(format!(
                "{name} has no answer from git on the bytes of its scripts: {why}"
            )),
        }
    }
    if wrong.is_empty() {
        return Ok(lines);
    }
    Err(not_the_pinned(directory, &wrong))
}

/// What the run says about a `--scripts` directory that is not checked against the pins.
const NOT_PINNED: &str = "  pins not checked: no repository that tools/real-scripts.sh fetches is \
                          directly below this directory";

/// The error for a `directory` that holds other scripts than the pinned ones, with the reasons.
fn not_the_pinned(directory: &Path, wrong: &[String]) -> String {
    format!(
        "{} does not hold the pinned scripts:\n  {}\n  \
         Fetch them with tools/real-scripts.sh. When the selection or a pin changed on purpose, \
         move the numbers in real_scripts.rs.",
        directory.display(),
        wrong.join("\n  ")
    )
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
    Err(not_the_pinned(directory, &wrong))
}

/// A new file beside `file`, which holds its report until all of it is written.
///
/// It has a name of its own: another run can write a report for the same `file` at the same time,
/// and a file that is there already belongs to someone else.
fn unfinished(file: &Path) -> (PathBuf, std::io::Result<std::fs::File>) {
    static MADE: AtomicUsize = AtomicUsize::new(0);
    loop {
        let mut name = file.as_os_str().to_owned();
        name.push(format!(
            ".{}-{}.partial",
            std::process::id(),
            MADE.fetch_add(1, Ordering::Relaxed)
        ));
        let partial = PathBuf::from(name);
        match std::fs::File::create_new(&partial) {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            made => return (partial, made),
        }
    }
}

/// Write `text` to a new file beside `file`, and `finish` with that file. If either fails, no file
/// of this run stays beside `file`.
fn by_way_of_unfinished(
    file: &Path,
    text: &str,
    finish: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(), String> {
    use std::io::Write as _;
    let failed = |at: &Path, error: std::io::Error| format!("write {}: {error}", at.display());
    let (partial, made) = unfinished(file);
    let mut made = made.map_err(|error| failed(&partial, error))?;
    let written = made.write_all(text.as_bytes());
    drop(made);
    written
        .map_err(|error| failed(&partial, error))
        .and_then(|()| finish(&partial).map_err(|error| failed(file, error)))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&partial);
        })
}

/// Leave no report at `file` before the scripts are compared, so that a run that stops early has
/// none: not the report of an earlier run, and not an empty one.
///
/// A path that takes no report fails here, before the comparison and not after it. The file
/// beside it, which [`write_report`] writes first, is written with a line and removed again: an
/// empty write would pass where no content fits. `file` has to be the path of a regular file,
/// there or not: a report that is put in place would replace a device such as `/dev/null`, or the
/// link that `/dev/stdout` is.
fn clear_report(file: &Path) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("write {}: {error}", file.display());
    match std::fs::symlink_metadata(file) {
        Ok(found) if found.is_file() => std::fs::remove_file(file).map_err(failed)?,
        Ok(_) => return Err(format!("write {}: not a regular file", file.display())),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound && file.file_name().is_some() => {}
        Err(error) => return Err(failed(error)),
    }
    by_way_of_unfinished(file, "\n", |partial| std::fs::remove_file(partial))
}

/// Put `report` at `file` once all of it is written: a write that fails leaves no file there, and
/// none beside it.
fn write_report(file: &Path, report: &str) -> Result<(), String> {
    by_way_of_unfinished(file, report, |partial| std::fs::rename(partial, file))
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

/// The line that says how many scripts were found below `directory`. Like the path of each script,
/// it starts with what `--scripts` named.
fn found_line(directory: &Path, scripts: usize) -> String {
    format!("{}: {scripts} scripts", path_on_one_line(directory))
}

/// `text` with an escape for each character that ends a line or steers a terminal, and for each
/// backslash, so that two file names never print as the same text. A file name may hold a line
/// break, and GitHub Actions reads a line that starts with `::` as a command. It drops the white
/// space before the `::`, and a path starts with a directory of any name, so the first colon of
/// such a start has an escape too.
pub fn on_one_line(text: &str) -> String {
    bytes_on_one_line(text.as_bytes())
}

/// `path` as [`on_one_line`] gives text. A file name need not be UTF-8, and [`Path::display`]
/// gives U+FFFD for each byte that is not, as it does for a name that holds that character.
pub fn path_on_one_line(path: &Path) -> String {
    bytes_on_one_line(path.as_os_str().as_encoded_bytes())
}

/// What [`on_one_line`] gives, with `\x` and two digits for each byte that is not UTF-8.
fn bytes_on_one_line(bytes: &[u8]) -> String {
    let mut shown = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for character in chunk.valid().chars() {
            if character.is_control() || matches!(character, '\\' | '\u{2028}' | '\u{2029}') {
                shown.extend(character.escape_default());
            } else {
                shown.push(character);
            }
        }
        for byte in chunk.invalid() {
            let _ = write!(shown, "\\x{byte:02x}");
        }
    }
    let start = shown.len() - shown.trim_start().len();
    if shown[start..].starts_with("::") {
        shown.replace_range(start..=start, "\\u{3a}");
    }
    without_command(&shown)
}

/// `text` with an escape for the `[` of each `##[`. GitHub Actions also reads `##[name]` as a
/// command, wherever it stands in a line. A file name can hold one, and so can a message that
/// quotes the script.
fn without_command(text: &str) -> String {
    text.replace("##[", "##\\u{5b}")
}

/// The findings of `given` that `other` lacks. A finding that `given` holds more often is there
/// once for each copy that `other` lacks.
fn beyond<'key>(given: &'key [CommentKey], other: &[CommentKey]) -> Vec<&'key CommentKey> {
    let mut unmatched: HashMap<&CommentKey, usize> = HashMap::new();
    for key in other {
        *unmatched.entry(key).or_default() += 1;
    }
    let has_no_match = |key: &&CommentKey| match unmatched.get_mut::<CommentKey>(key) {
        Some(copies) if *copies > 0 => {
            *copies -= 1;
            false
        }
        _ => true,
    };
    given.iter().filter(has_no_match).collect()
}

/// One line for each finding that only one of the tools gives.
fn one_sided(port: &[CommentKey], oracle: &[CommentKey]) -> Vec<String> {
    let only = |tool: &str, these: &[CommentKey], those: &[CommentKey]| -> Vec<String> {
        beyond(these, those)
            .into_iter()
            .map(|key| {
                let finding = crate::render_keys(std::slice::from_ref(key));
                format!("  only {tool}: {}", without_command(&finding))
            })
            .collect()
    };
    let mut lines = only("ShellCheck", oracle, port);
    lines.extend(only("rshellcheck", port, oracle));
    lines
}

/// The lines of [`one_sided`], or the one line that says there are none.
fn or_another_order(mut lines: Vec<String>) -> Vec<String> {
    if lines.is_empty() {
        lines.push("  the same findings in another order".to_string());
    }
    lines
}

/// What a class of [`crate::deviations`] excused: the scripts that it sanctioned, and the findings
/// in them that only one tool gives. A script that several classes sanction counts for each of
/// them, with all its findings, and `shared` says for how many scripts of the class that holds.
#[derive(Debug, Default, PartialEq, Eq)]
struct Excused {
    scripts: usize,
    findings: usize,
    shared: usize,
}

/// What a run sanctioned: for each class what it excused, and the report of each script when the
/// run is to write one.
struct Sanctions {
    classes: BTreeMap<&'static str, Excused>,
    report: Option<String>,
}

impl Sanctions {
    fn new(with_report: bool) -> Self {
        Self {
            classes: BTreeMap::new(),
            report: with_report.then(String::new),
        }
    }

    /// Count the script at `path` for each of its classes, with the findings that only one tool
    /// gives in it, and add it to the report if there is one. A class that `ids` names twice counts
    /// it once.
    fn add(
        &mut self,
        path: &str,
        ids: &[&'static str],
        port: &[CommentKey],
        oracle: &[CommentKey],
    ) {
        let findings = beyond(oracle, port).len() + beyond(port, oracle).len();
        let classes: BTreeSet<&'static str> = ids.iter().copied().collect();
        for id in &classes {
            let excused = self.classes.entry(id).or_default();
            excused.scripts += 1;
            excused.findings += findings;
            excused.shared += usize::from(classes.len() > 1);
        }
        if let Some(report) = &mut self.report {
            report.push_str(&sanction(path, ids, one_sided(port, oracle)));
        }
    }
}

/// One line for each deviation class with what it excused.
fn sanctioned_lines(classes: &BTreeMap<&'static str, Excused>) -> Vec<String> {
    classes
        .iter()
        .map(|(id, excused)| {
            let Excused {
                scripts,
                findings,
                shared,
            } = excused;
            let mut line = format!(
                "sanctioned deviation [{id}]: {scripts} scripts, with {findings} findings that \
                 only one tool gives"
            );
            if *shared > 0 {
                let _ = write!(
                    line,
                    "; another class sanctions {shared} of these scripts too"
                );
            }
            line
        })
        .collect()
}

/// A sanctioned script for the report: its path, its classes with the outermost first, and every
/// line of `findings`.
fn sanction(path: &str, classes: &[&'static str], findings: Vec<String>) -> String {
    format!(
        "{path}\n  sanctioned by {}\n{}\n",
        classes.join(", "),
        or_another_order(findings).join("\n")
    )
}

/// The path of a script that differs, and up to [`SHOWN_PER_SCRIPT`] lines of [`one_sided`].
fn difference(path: &str, port: &[CommentKey], oracle: &[CommentKey]) -> String {
    let mut lines = or_another_order(one_sided(port, oracle));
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
    #[cfg(unix)]
    use crate::oracle::testing::ONE_AT_A_TIME;
    #[cfg(unix)]
    use crate::oracle::testing::SHORT;
    use crate::oracle::testing::Scratch;
    use crate::oracle::testing::fake_oracle;
    use crate::oracle::testing::fake_oracle_of;
    #[cfg(unix)]
    use crate::oracle::testing::with_ample_time;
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

    /// A finding of one tool was looked for in the whole list of the other, so twice the findings
    /// took four times as long. These took over half a minute. With one lookup each they take less
    /// than a second.
    #[test]
    fn many_findings_are_matched_with_one_lookup_each() {
        let port = crate::port_keys("echo $x\n", "-", Some("sh")).expect("port");
        let findings: Vec<CommentKey> = (0..100_000)
            .map(|line| CommentKey {
                line,
                ..port[0].clone()
            })
            .collect();
        let reversed: Vec<CommentKey> = findings.iter().rev().cloned().collect();
        let started = std::time::Instant::now();
        assert_eq!(beyond(&findings, &reversed), Vec::<&CommentKey>::new());
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(10), "{took:?}");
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
        let port = crate::port_keys("echo $x\n", "-", Some("sh")).expect("port");
        let report = difference(&shown, &port, &[]);
        assert_eq!(report.lines().count(), 1 + port.len(), "{report}");
        assert!(
            !report.lines().any(|line| line.starts_with("::")),
            "{report}"
        );
    }

    /// The older form of a command needs no line break: `##[error]` counts anywhere in a line.
    #[test]
    fn a_file_name_with_a_command_in_brackets_is_no_command() {
        assert_eq!(
            on_one_line("a##[error]b###[add-mask]c##[[d#[e]##.sh"),
            "a##\\u{5b}error]b###\\u{5b}add-mask]c##\\u{5b}[d#[e]##.sh"
        );
        let port = crate::port_keys("echo $x\n", "-", Some("sh")).expect("port");
        let mut quoting = port[0].clone();
        quoting.message = "Not following: a##[error]b was not specified as input".to_string();
        let report = difference(&on_one_line("a##[error]b.sh"), &[quoting], &port);
        assert_eq!(report.lines().count(), 1 + 1 + port.len(), "{report}");
        assert!(report.contains("Not following: a##\\u{5b}error]b was"));
        assert!(!report.contains("##["), "{report}");
    }

    /// The directory of `--scripts` starts each path, and GitHub Actions drops the white space
    /// before the `::` of a command.
    #[test]
    fn a_path_that_starts_with_two_colons_is_no_command() {
        assert_eq!(on_one_line("::error::x/a.sh"), "\\u{3a}:error::x/a.sh");
        assert_eq!(on_one_line(" \u{a0}::error::x"), " \u{a0}\\u{3a}:error::x");
        assert_eq!(on_one_line("\t::error::x"), "\\t::error::x");
        assert_eq!(on_one_line("a::error::x :b"), "a::error::x :b");
        assert_ne!(on_one_line("::a"), on_one_line("\\u{3a}:a"));
        let port = crate::port_keys("echo $x\n", "-", Some("sh")).expect("port");
        for directory in ["::error::x", "  ::warning title=a::x"] {
            let report = difference(&on_one_line(&format!("{directory}/a.sh")), &port, &[]);
            assert_eq!(report.lines().count(), 1 + port.len(), "{report}");
            let commands = report.lines().map(str::trim_start);
            assert_eq!(commands.filter(|line| line.starts_with("::")).count(), 0);
        }
        assert_eq!(
            found_line(Path::new("::error::x\n::error::y"), 3),
            "\\u{3a}:error::x\\n::error::y: 3 scripts"
        );
        assert_eq!(found_line(Path::new("x"), 0), "x: 0 scripts");
    }

    /// The escape of a line break is not what a file name with a backslash and an `n` prints as.
    #[test]
    fn two_file_names_never_print_as_the_same_text() {
        let shown = ["back\nslash.sh", "back\\nslash.sh", "back\\\\nslash.sh"].map(on_one_line);
        assert_eq!(
            shown,
            [
                "back\\nslash.sh",
                "back\\\\nslash.sh",
                "back\\\\\\\\nslash.sh"
            ]
        );
        assert_ne!(on_one_line("##[a]"), on_one_line("##\\u{5b}a]"));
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
      case $(cat "$f") in *hang*) exec sleep 300 ;; esac
    done
    printf '{"comments":[]}\n'"#;

    /// A worker gives up on its oracle after three scripts in a row without an answer. The
    /// scripts it had not asked about fail the run as those without an answer do, and the error
    /// counts them.
    #[cfg(unix)]
    #[test]
    fn scripts_that_the_oracle_was_not_asked_about_fail_the_run() {
        let scratch = Scratch::new("real-not-asked");
        let hangs = format!("{ONE_AT_A_TIME}{HANGING_ORACLE}");
        drop(fake_oracle(scratch.path(), &hangs));
        let directory = scratch.path().join("scripts");
        std::fs::create_dir_all(&directory).expect("create the directory");
        let texts = ["true", "# hang", "# hang", "# hang", "true"];
        for (index, text) in texts.iter().enumerate() {
            let mut script = format!("#!/bin/sh\n{text}\n");
            if *text == "true" {
                script = with_ample_time(&script);
            }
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
            Ok(oracle.with_allowance(SHORT))
        };
        let tools = Tools {
            new_oracle: &quick,
            any_version: false,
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
        let scratch = Scratch::new("real-port-hangs");
        drop(fake_oracle(scratch.path(), DIRTY_ORACLE));
        let port_scratch = Scratch::new("real-port-hangs-port");
        drop(fake_oracle(
            port_scratch.path(),
            r#"case $(cat) in *hang*) exec sleep 300 ;; esac; echo '{"comments":[]}'"#,
        ));
        let oracle = scratch.path().join("oracle");
        let tools = Tools {
            new_oracle: &|| oracle::Oracle::new(&oracle.to_string_lossy()),
            any_version: false,
            port: &Port::process(port_scratch.path().join("oracle"), SHORT),
        };
        let report = scratch.path().join("sanctioned.txt");
        let run_on = |scripts: &[&str]| {
            let directory = scratch.path().join(format!("scripts-{}", scripts.len()));
            std::fs::create_dir_all(&directory).expect("create the directory");
            for (index, text) in scripts.iter().enumerate() {
                let mut script = format!("#!/bin/sh\n{text}\n");
                if *text == "true" {
                    script = with_ample_time(&script);
                }
                std::fs::write(directory.join(format!("{index}.sh")), script).expect("write");
            }
            let args = Args::try_parse_from([
                "conformance".as_ref(),
                "real-scripts".as_ref(),
                "--scripts".as_ref(),
                directory.as_os_str(),
                "--sanctioned-report".as_ref(),
                report.as_os_str(),
            ])
            .expect("args");
            run_with(&args, 2, &tools)
        };
        assert_eq!(run_on(&["true"]), Ok(true));
        assert!(report.is_file());
        assert_eq!(
            run_on(&["true", "# hang", "true"]),
            Err(
                "rshellcheck gives no answer for 1 of 3 scripts, so they were not compared"
                    .to_string()
            )
        );
        // It would pass for the report of a run that compared every script.
        assert!(!report.exists());
    }

    /// A port that hangs on many scripts is given up on. The scripts after that count as not
    /// compared.
    #[cfg(unix)]
    #[test]
    fn a_port_that_hangs_on_many_scripts_is_given_up_on() {
        let scratch = Scratch::new("real-port-given-up");
        drop(fake_oracle(scratch.path(), DIRTY_ORACLE));
        let port_scratch = Scratch::new("real-port-given-up-port");
        let body = r#"case $(cat) in *hang*) exec sleep 300 ;; esac; echo '{"comments":[]}'"#;
        drop(fake_oracle(port_scratch.path(), body));
        let paths: Vec<PathBuf> = (0..13)
            .map(|index| {
                let path = scratch.path().join(format!("{index}.sh"));
                // A script with an answer among those that hang starts no new count.
                let script = if index == 5 {
                    with_ample_time("#!/bin/sh\ntrue\n")
                } else {
                    "#!/bin/sh\n# hang\n".to_string()
                };
                std::fs::write(&path, script).expect("write a script");
                path
            })
            .collect();
        let oracle = scratch.path().join("oracle");
        let port = Port::process(port_scratch.path().join("oracle"), SHORT);
        let tools = Tools {
            new_oracle: &|| oracle::Oracle::new(&oracle.to_string_lossy()),
            any_version: false,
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
        run_with_any_version(&args, any_version)
    }

    /// [`run`], where the caller and not the environment says whether the oracle may be of
    /// another version.
    #[cfg(unix)]
    fn run_with_any_version(args: &Args, any_version: bool) -> Result<bool, String> {
        let tools = Tools {
            new_oracle: &|| oracle::Oracle::new(args.oracle()),
            any_version,
            port: &Port::of_this_run()?,
        };
        run_with(args, 2, &tools)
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
    pub(super) fn run_git(directory: &Path, arguments: &[&str]) {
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
    pub(super) fn checkout(directory: &Path) -> String {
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

    /// Git takes a file that it wrote with another line end for unchanged. The comparison would
    /// read another text than the pinned one.
    #[cfg(unix)]
    #[test]
    fn a_script_with_other_bytes_than_its_revision_is_an_error() {
        let scratch = Scratch::new("pinned-bytes");
        let repository = scratch.path().join("a/b");
        std::fs::create_dir_all(repository.join("below")).expect("create the directories");
        let odd = "below/a \"b\"\n\t\u{e9}.sh";
        std::fs::write(repository.join(odd), "echo odd\n").expect("write a script");
        checkout(&repository);
        run_git(&repository, &["add", "--all"]);
        run_git(&repository, &["commit", "--quiet", "--message", "more"]);
        let head = std::fs::read_to_string(repository.join(".git/HEAD")).expect("a revision");
        let pinned = [("a/b", head.trim(), 2)];
        let scripts = [repository.join(odd), repository.join("x.sh")];
        let said = || pins(&pinned, scratch.path(), &scripts);
        let as_pinned = Ok(vec!["  a/b: 2 scripts, as pinned".to_string()]);
        assert_eq!(said(), as_pinned);

        let shown = on_one_line(odd);
        for plain in ["false", "input"] {
            run_git(&repository, &["config", "core.autocrlf", "true"]);
            std::fs::remove_file(repository.join(".git/index")).expect("remove the index");
            run_git(&repository, &["reset", "--quiet", "--hard"]);
            let bytes = std::fs::read(repository.join("x.sh")).expect("read the script");
            assert_eq!(bytes, b"echo x\r\n");
            assert_eq!(changed_files(&repository), Ok(String::new()));
            assert_eq!(
                reasons(&said().expect_err("other bytes")),
                [format!(
                    "a/b has 2 scripts with other bytes than its revision, the first: {shown}"
                )]
            );
            run_git(&repository, &["config", "core.autocrlf", plain]);
            std::fs::remove_file(repository.join(".git/index")).expect("remove the index");
            run_git(&repository, &["reset", "--quiet", "--hard"]);
            assert_eq!(said(), as_pinned);
        }
    }

    /// Only the repositories directly below a directory have pins. A run on one of them, on a part
    /// of one or on the owner of one compares them without that check, and says so.
    #[cfg(unix)]
    #[test]
    fn a_directory_whose_pins_are_not_checked_has_a_line_that_says_so() {
        let scratch = Scratch::new("pinned-directly");
        let repository = scratch.path().join("a/b");
        checkout(&repository);
        let pinned = [("a/b", "another revision", 5)];
        let scripts = [repository.join("x.sh")];
        for directory in [&repository, &scratch.path().join("a")] {
            assert_eq!(
                pins(&pinned, directory, &scripts),
                Ok(vec![NOT_PINNED.to_string()])
            );
        }
        assert!(pins(&pinned, scratch.path(), &scripts).is_err());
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

    #[test]
    fn each_deviation_class_has_what_it_excused() {
        let port = crate::port_keys("echo $x\n", "-", Some("sh")).expect("port");
        let [first, second] = port.as_slice() else {
            panic!("not two findings");
        };
        let mut excused = Sanctions::new(true);
        excused.add("a.sh", &["stable-trap-variables"], &port, &[]);
        let both = ["added-dialect", "stable-trap-variables"];
        excused.add("b.sh", &both, &port[..1], &port[1..]);
        excused.add("c.sh", &["stable-trap-variables"], &port, &port[..1]);
        let twice = ["equal-constants", "equal-constants"];
        excused.add("d.sh", &twice, &[], &port[1..]);
        let counted = |scripts, findings, shared| Excused {
            scripts,
            findings,
            shared,
        };
        assert_eq!(
            excused.classes,
            BTreeMap::from([
                ("added-dialect", counted(1, 2, 1)),
                ("equal-constants", counted(1, 1, 0)),
                ("stable-trap-variables", counted(3, 5, 1)),
            ])
        );
        assert_eq!(
            sanctioned_lines(&excused.classes),
            [
                "sanctioned deviation [added-dialect]: 1 scripts, with 2 findings that only one \
                 tool gives; another class sanctions 1 of these scripts too",
                "sanctioned deviation [equal-constants]: 1 scripts, with 1 findings that only one \
                 tool gives",
                "sanctioned deviation [stable-trap-variables]: 3 scripts, with 5 findings that \
                 only one tool gives; another class sanctions 1 of these scripts too"
            ]
        );
        assert_eq!(sanctioned_lines(&BTreeMap::new()), Vec::<String>::new());
        // A run without `--sanctioned-report` counts the same and keeps no text.
        let mut counted = Sanctions::new(false);
        counted.add("c.sh", &["stable-trap-variables"], &port, &port[..1]);
        assert_eq!(counted.classes["stable-trap-variables"].findings, 1);
        assert_eq!(counted.report, None);
        let (first, second) = (
            crate::render_keys(std::slice::from_ref(first)),
            crate::render_keys(std::slice::from_ref(second)),
        );
        assert_eq!(
            excused.report.expect("a report"),
            format!(
                "a.sh\n  sanctioned by stable-trap-variables\n  only rshellcheck: {first}\n  only \
                 rshellcheck: {second}\nb.sh\n  sanctioned by added-dialect, \
                 stable-trap-variables\n  only ShellCheck: {second}\n  only rshellcheck: \
                 {first}\nc.sh\n  sanctioned by stable-trap-variables\n  only rshellcheck: \
                 {second}\nd.sh\n  sanctioned by equal-constants, equal-constants\n  only \
                 ShellCheck: {second}\n"
            )
        );
    }

    /// An oracle that finds nothing in any script.
    #[cfg(unix)]
    const SILENT_ORACLE: &str = r#"printf '{"comments":[]}\n'"#;

    /// A script that only the port has a finding for, which `signal-only-cleanup-trap` sanctions.
    #[cfg(unix)]
    const CLEANUP_TRAP: &str = "#!/bin/sh\ntrap 'rm -f /tmp/x' INT TERM\n";

    /// `conformance real-scripts` with `--sanctioned-report`, over `scripts` in `scratch/scripts`
    /// and with the oracle that `scratch` holds. Returns the exit status, and the report when the
    /// run left one.
    #[cfg(unix)]
    fn report_for(
        scratch: &Scratch,
        scripts: &[(&str, &str)],
        report: &Path,
    ) -> (u8, Option<String>) {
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
            "--sanctioned-report".as_ref(),
            report.as_os_str(),
        ])
        .expect("args");
        let status = crate::status(&run(&args));
        let left = report.is_file().then(|| std::fs::read_to_string(report));
        (status, left.map(|text| text.expect("read the report")))
    }

    #[cfg(unix)]
    #[test]
    fn the_report_names_each_sanctioned_script_and_what_was_excused() {
        let scratch = Scratch::new("real-report");
        drop(fake_oracle(scratch.path(), SILENT_ORACLE));
        let file = scratch.path().join("sanctioned.txt");
        let scripts = [
            ("clean.sh", "#!/bin/sh\ntrue\n"),
            ("trap.sh", CLEANUP_TRAP),
            (
                "x\n::error title=injected::from a file name.sh",
                CLEANUP_TRAP,
            ),
        ];
        let (status, report) = report_for(&scratch, &scripts, &file);
        let report = report.expect("a report");
        assert_eq!(status, 0, "{report}");
        let port = crate::port_keys(CLEANUP_TRAP, "-", None).expect("port");
        assert_eq!(port.iter().map(|key| key.code).collect::<Vec<_>>(), [9002]);
        let excused = format!(
            "  sanctioned by signal-only-cleanup-trap\n  only rshellcheck: {}\n",
            crate::render_keys(&port)
        );
        let directory = scratch.path().join("scripts");
        let directory = directory.display();
        assert_eq!(
            report,
            format!(
                "{directory}/trap.sh\n{excused}{directory}/x\\n::error title=injected::from a \
                 file name.sh\n{excused}"
            )
        );
    }

    /// `Path::display` gives U+FFFD for each byte that is not UTF-8, and a file name can hold that
    /// character too.
    #[cfg(unix)]
    #[test]
    fn two_file_names_that_differ_in_a_byte_that_is_not_utf_8_print_differently() {
        use std::os::unix::ffi::OsStrExt;
        let scratch = Scratch::new("real-report-bytes");
        drop(fake_oracle(scratch.path(), SILENT_ORACLE));
        let directory = scratch.path().join("scripts");
        std::fs::create_dir_all(&directory).expect("create the directory");
        for name in [&b"caf\xe9.sh"[..], "caf\u{fffd}.sh".as_bytes()] {
            let path = directory.join(std::ffi::OsStr::from_bytes(name));
            std::fs::write(path, CLEANUP_TRAP).expect("write a script");
        }
        let shown = |name: &[u8]| path_on_one_line(Path::new(std::ffi::OsStr::from_bytes(name)));
        assert_eq!(
            shown(b"\xff\n\xe2\x82/\xe2\x82\xac"),
            "\\xff\\n\\xe2\\x82/\u{20ac}"
        );
        assert_eq!(shown(b"\\xff"), "\\\\xff");
        assert_eq!(shown(b"##\xff[a]##[b]"), "##\\xff[a]##\\u{5b}b]");
        let file = scratch.path().join("sanctioned.txt");
        let (status, report) = report_for(&scratch, &[], &file);
        let report = report.expect("a report");
        assert_eq!(status, 0, "{report}");
        let names = report.lines().filter(|line| !line.starts_with(' '));
        let directory = directory.display();
        assert_eq!(
            names.collect::<Vec<_>>(),
            [
                format!("{directory}/caf\\xe9.sh"),
                format!("{directory}/caf\u{fffd}.sh")
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_run_without_a_sanction_writes_an_empty_report() {
        let scratch = Scratch::new("real-report-empty");
        drop(fake_oracle(scratch.path(), SILENT_ORACLE));
        let file = scratch.path().join("sanctioned.txt");
        std::fs::write(&file, "of an earlier run\n").expect("write a report");
        let clean = ("clean.sh", "#!/bin/sh\ntrue\n");
        let empty = Some(String::new());
        assert_eq!(report_for(&scratch, &[clean], &file), (0, empty));
    }

    /// An empty report says that the run sanctioned nothing, so a run that stops early leaves no
    /// file at all: not the report of an earlier run, and not an empty one.
    #[cfg(unix)]
    #[test]
    fn a_run_that_stops_early_leaves_no_report() {
        let scratch = Scratch::new("real-report-stale");
        drop(fake_oracle(scratch.path(), SILENT_ORACLE));
        let file = scratch.path().join("sanctioned.txt");
        std::fs::write(&file, "of an earlier run\n").expect("write a report");
        let notes = ("notes.txt", "no script\n");
        assert_eq!(report_for(&scratch, &[notes], &file), (2, None));
        assert_eq!(files_in(scratch.path()), ["oracle", "scripts"]);
    }

    /// A script that ShellCheck gives no answer for is not in the report, so a report would not
    /// say that the run did not compare it. A script that differs was compared.
    #[cfg(unix)]
    #[test]
    fn a_run_with_a_script_without_an_answer_leaves_no_report() {
        let scratch = Scratch::new("real-report-mute");
        let file = scratch.path().join("sanctioned.txt");
        drop(fake_oracle(scratch.path(), DIRTY_ORACLE));
        let scripts = [
            ("trap.sh", CLEANUP_TRAP),
            ("dirty.sh", "#!/bin/sh\n# dirty\n"),
        ];
        let (status, report) = report_for(&scratch, &scripts, &file);
        let report = report.expect("a report");
        assert_eq!(status, 1, "{report}");
        assert!(report.contains("/trap.sh\n  sanctioned by "), "{report}");
        drop(fake_oracle(scratch.path(), MUTE_ORACLE));
        let mute = ("mute.sh", "#!/bin/sh\n# mute\n");
        assert_eq!(report_for(&scratch, &[mute], &file), (2, None));
        drop(fake_oracle(scratch.path(), "exit 1"));
        assert_eq!(report_for(&scratch, &[], &file), (2, None));
        assert_eq!(files_in(scratch.path()), ["oracle", "scripts"]);
    }

    /// The check of the refused scripts reads each file again, after all of them are compared. A
    /// file that is gone by then is an error of the run, and the report is of the comparison.
    #[cfg(unix)]
    #[test]
    fn a_script_that_cannot_be_read_again_fails_the_run_and_leaves_the_report() {
        let scratch = Scratch::new("real-report-gone");
        let script = scratch.path().join("scripts/trap.sh");
        let removes = format!("rm -f '{}'\n{SILENT_ORACLE}", script.display());
        drop(fake_oracle(scratch.path(), &removes));
        let file = scratch.path().join("sanctioned.txt");
        let (status, report) = report_for(&scratch, &[("trap.sh", CLEANUP_TRAP)], &file);
        assert_eq!(status, 2, "{report:?}");
        let report = report.expect("a report");
        assert!(report.contains("/trap.sh\n  sanctioned by "), "{report}");
    }

    /// The names of the files and directories in `directory`, sorted.
    #[cfg(unix)]
    fn files_in(directory: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(directory).expect("read the directory");
        let mut names: Vec<String> = entries
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    /// An oracle that finds nothing, and leaves a file behind when it is asked about a script.
    #[cfg(unix)]
    const ASKED_ORACLE: &str = ": > \"$0.asked\"\nprintf '{\"comments\":[]}\\n'";

    #[cfg(unix)]
    #[test]
    fn a_report_that_cannot_be_written_fails_the_run_before_it_compares() {
        let scratch = Scratch::new("real-report-unwritable");
        drop(fake_oracle(scratch.path(), ASKED_ORACLE));
        let asked = scratch.path().join("oracle.asked");
        let scripts = [("trap.sh", CLEANUP_TRAP)];
        let file = scratch.path().join("absent/sanctioned.txt");
        assert_eq!(report_for(&scratch, &scripts, &file), (2, None));
        assert!(!asked.exists(), "the oracle was asked about a script");
        let file = scratch.path().join("sanctioned.txt");
        assert_eq!(report_for(&scratch, &scripts, &file).0, 0);
        assert!(asked.exists(), "the oracle was not asked about a script");
        assert_eq!(
            files_in(scratch.path()),
            ["oracle", "oracle.asked", "sanctioned.txt", "scripts"]
        );
    }

    /// `/dev/full` takes an empty file and no report. A report that is put in place when it is
    /// complete would replace `/dev/null`, or the link that `/dev/stdout` is, so a path that names
    /// anything but a regular file is refused.
    #[cfg(unix)]
    #[test]
    fn a_report_that_is_no_regular_file_fails_the_run_before_it_compares() {
        let scratch = Scratch::new("real-report-device");
        drop(fake_oracle(scratch.path(), ASKED_ORACLE));
        let asked = scratch.path().join("oracle.asked");
        let scripts = [("trap.sh", CLEANUP_TRAP)];
        let linked = scratch.path().join("linked.txt");
        std::fs::write(&linked, "of an earlier run\n").expect("write a report");
        let link = scratch.path().join("link.txt");
        std::os::unix::fs::symlink(&linked, &link).expect("link the report");
        // For a device such as `/dev/null`: no test gives a file of the machine to the run.
        let socket = scratch.path().join("socket");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("make a socket");
        for file in [scratch.path(), &link, &socket] {
            let kind = std::fs::symlink_metadata(file)
                .expect("the file")
                .file_type();
            assert_eq!(report_for(&scratch, &scripts, file).0, 2, "{file:?}");
            assert!(!asked.exists(), "the oracle was asked with {file:?}");
            let left = std::fs::symlink_metadata(file)
                .expect("the file")
                .file_type();
            assert_eq!(left, kind, "{file:?}");
        }
        let left = std::fs::read_to_string(&linked).expect("read the report");
        assert_eq!(left, "of an earlier run\n");
        assert_eq!(
            files_in(scratch.path()),
            ["link.txt", "linked.txt", "oracle", "scripts", "socket"]
        );
    }

    /// Names the scratch directory of the test below for the process that it starts.
    #[cfg(unix)]
    const LIMITED_SCRATCH: &str = "CONFORMANCE_TEST_LIMITED_SCRATCH";

    /// A file size limit of 0 lets a file be made and takes no content, as a full disk does. The
    /// limit holds for a whole process, so this test runs itself again in one that has it.
    #[cfg(unix)]
    #[test]
    fn a_report_file_that_takes_no_content_is_refused_and_leaves_no_part_of_it() {
        if let Some(scratch) = std::env::var_os(LIMITED_SCRATCH) {
            let file = Path::new(&scratch).join("sanctioned.txt");
            assert!(clear_report(&file).is_err(), "a line fits in the file");
            assert!(write_report(&file, "a report\n").is_err(), "a report fits");
            return;
        }
        let scratch = Scratch::new("real-report-limited");
        let name = "real_scripts::tests::\
                    a_report_file_that_takes_no_content_is_refused_and_leaves_no_part_of_it";
        let limited = std::process::Command::new("sh")
            .args([
                "-c",
                "trap '' XFSZ; ulimit -f 0; exec \"$0\" --exact \"$1\"",
            ])
            .arg(std::env::current_exe().expect("the test program"))
            .arg(name)
            .env(LIMITED_SCRATCH, scratch.path())
            .output()
            .expect("run the test program");
        let output = String::from_utf8_lossy(&limited.stdout);
        assert!(limited.status.success(), "{output}");
        assert!(output.contains("1 passed"), "{output}");
        assert_eq!(files_in(scratch.path()), Vec::<String>::new());
    }

    /// An oracle that finds nothing, and puts a directory where the report of the run goes.
    #[cfg(unix)]
    const IN_THE_WAY_ORACLE: &str =
        "mkdir -p \"${0%/*}/sanctioned.txt\"\nprintf '{\"comments\":[]}\\n'";

    #[cfg(unix)]
    #[test]
    fn a_report_that_cannot_be_put_in_place_fails_the_run_and_leaves_no_part_of_it() {
        let scratch = Scratch::new("real-report-in-the-way");
        drop(fake_oracle(scratch.path(), IN_THE_WAY_ORACLE));
        let file = scratch.path().join("sanctioned.txt");
        let scripts = [("trap.sh", CLEANUP_TRAP)];
        assert_eq!(report_for(&scratch, &scripts, &file), (2, None));
        assert!(file.is_dir(), "the oracle was not asked about a script");
        assert_eq!(
            files_in(scratch.path()),
            ["oracle", "sanctioned.txt", "scripts"]
        );
    }

    /// The run removes no file that it did not make, and none is in the way of the unfinished
    /// report.
    #[cfg(unix)]
    #[test]
    fn a_file_beside_the_report_stays() {
        let scratch = Scratch::new("real-report-not-made-here");
        drop(fake_oracle(scratch.path(), SILENT_ORACLE));
        let file = scratch.path().join("sanctioned.txt");
        let other = scratch.path().join("sanctioned.txt.partial");
        std::fs::write(&other, "keep me\n").expect("write a file");
        let scripts = [("trap.sh", CLEANUP_TRAP)];
        let (status, report) = report_for(&scratch, &scripts, &file);
        assert_eq!(status, 0, "{report:?}");
        assert!(report.is_some_and(|text| text.contains("/trap.sh\n")));
        let left = std::fs::read_to_string(&other).expect("the file is still there");
        assert_eq!(left, "keep me\n");
        std::fs::remove_file(&other).expect("remove the file");
        std::fs::create_dir(&other).expect("create a directory");
        assert_eq!(report_for(&scratch, &scripts, &file).0, 0);
        assert!(other.is_dir());
        assert_eq!(
            files_in(scratch.path()),
            [
                "oracle",
                "sanctioned.txt",
                "sanctioned.txt.partial",
                "scripts"
            ]
        );
    }

    /// The name can be in use: the file of a run that was killed stays, and its number can be that
    /// of a later process.
    #[test]
    fn an_unfinished_report_takes_a_name_that_no_file_has() {
        let scratch = Scratch::new("real-report-names");
        let file = scratch.path().join("sanctioned.txt");
        let (first, made) = unfinished(&file);
        drop(made.expect("a file"));
        let name = first.to_string_lossy();
        let (start, number) = name.rsplit_once('-').expect("a number in the name");
        let number = number.trim_end_matches(".partial");
        let number: usize = number.parse().expect("a number");
        // Tests that run at the same time take some of the numbers.
        let used: Vec<PathBuf> = (number + 1..number + 100)
            .map(|at| PathBuf::from(format!("{start}-{at}.partial")))
            .collect();
        for used in &used {
            std::fs::write(used, "keep me\n").expect("write a file");
        }
        write_report(&file, "a report\n").expect("write the report");
        for used in &used {
            let left = std::fs::read_to_string(used).expect("the file is still there");
            assert_eq!(left, "keep me\n", "{}", used.display());
        }
        let report = std::fs::read_to_string(&file).expect("read the report");
        assert_eq!(report, "a report\n");
    }

    /// A directory that takes no file is named before the comparison.
    #[test]
    fn a_report_in_a_directory_that_is_not_there_is_named() {
        let scratch = Scratch::new("real-report-no-directory");
        let file = scratch.path().join("absent/sanctioned.txt");
        let refusal = clear_report(&file).expect_err("a refusal");
        let start = format!("write {}", file.display());
        assert!(refusal.starts_with(&start), "{refusal}");
    }

    /// Another run for the same file starts, or ends, while this one has its report written and not
    /// yet in place.
    #[test]
    fn two_runs_with_the_same_report_do_not_mix_their_texts() {
        let scratch = Scratch::new("real-report-two-runs");
        let file = scratch.path().join("sanctioned.txt");
        let read = || std::fs::read_to_string(&file).expect("a report");
        by_way_of_unfinished(&file, "of this run\n", |partial| {
            clear_report(&file).expect("the other run starts");
            std::fs::rename(partial, &file)
        })
        .expect("this run ends");
        assert_eq!(read(), "of this run\n");
        by_way_of_unfinished(&file, "of this run\n", |partial| {
            write_report(&file, "of the other run\n").expect("the other run ends");
            assert_eq!(read(), "of the other run\n");
            std::fs::rename(partial, &file)
        })
        .expect("this run ends");
        assert_eq!(read(), "of this run\n");
        let left = std::fs::read_dir(scratch.path()).expect("read the directory");
        assert_eq!(left.count(), 1);
    }

    /// A script below two of the directories is compared once, however they are written.
    #[cfg(unix)]
    #[test]
    fn a_script_below_two_directories_is_compared_once() {
        let scratch = Scratch::new("real-roots");
        let root = scratch.path().join("scripts");
        std::fs::create_dir_all(root.join("below")).expect("create the directories");
        std::fs::create_dir_all(scratch.path().join("other")).expect("create a directory");
        std::os::unix::fs::symlink(&root, scratch.path().join("link")).expect("link it");
        for name in ["scripts/a.sh", "scripts/below/b.sh", "other/a.sh"] {
            std::fs::write(scratch.path().join(name), "echo a\n").expect("write a script");
        }
        std::fs::write(root.join("below/nul.sh"), "echo \0\n").expect("write a script");
        let selected = |directories: &[&str]| {
            let mut arguments = vec!["conformance".into(), "real-scripts".into()];
            for directory in directories {
                arguments.push("--scripts".into());
                arguments.push(scratch.path().join(directory).into_os_string());
            }
            let args = Args::try_parse_from(arguments).expect("args");
            let (paths, left_out) = selection(&args).expect("a selection");
            let names: Vec<String> = paths
                .iter()
                .map(|path| path.strip_prefix(scratch.path()).expect("a name"))
                .map(|name| name.display().to_string())
                .collect();
            (names, left_out)
        };
        let both = ["scripts/a.sh", "scripts/below/b.sh"].map(str::to_string);
        for directories in [
            &["scripts"][..],
            &["scripts", "scripts"],
            &["scripts", "scripts/"],
            &["scripts", "scripts/below"],
            &["scripts", "scripts/below/.."],
            &["scripts", "link"],
            &["scripts", "link/below"],
        ] {
            assert_eq!(selected(directories), (both.to_vec(), 1), "{directories:?}");
        }
        let (names, left_out) = selected(&["scripts/below", "scripts", "other"]);
        assert_eq!(names, ["scripts/below/b.sh", "scripts/a.sh", "other/a.sh"]);
        assert_eq!(left_out, 1);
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
