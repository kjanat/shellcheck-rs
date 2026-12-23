//! The typed syntax errors against bash: does [`SyntaxError::stops_the_shell`] say what bash does?
//!
//! `shells` compares whether a tool reads a script at all. This mode compares the verdict that
//! `ParsedScript::syntax_error` adds, with the host's `bash -n`:
//!
//! * the property scripts and generated shell, where each disagreement is listed by kind;
//! * the bash scripts below each `--scripts` directory. They run on this machine, so a script that
//!   bash accepts and the port says stops the shell fails the run.
//!
//! An error whose offsets don't cut the script at characters fails the run as well.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rshellcheck_core::{CheckSpec, ParsedScript, Severity, Shell, SyntaxError};

use crate::fuzz::sample_scripts;
use crate::{Args, corpus};

/// A file above this size is generated shell more often than a script.
const LARGEST_SCRIPT: u64 = 300_000;

/// How bash and the port judge one script.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    Agree,
    /// Bash reads the script, and the port says that it stops.
    FalseStop(String),
    /// Bash refuses the script, and the port says that it goes on.
    MissedStop(String),
    /// Bash refuses the script, and only another check gives an error.
    ErrorFromAnotherCheck,
    /// Bash refuses the script, and the port gives no error.
    NoError,
    BadOffsets,
}

impl Outcome {
    fn title(&self) -> String {
        match self {
            Self::Agree => "agree".to_string(),
            Self::FalseStop(kind) => format!("bash goes on, the port says it stops: {kind}"),
            Self::MissedStop(kind) => format!("bash stops, the port says it goes on: {kind}"),
            Self::ErrorFromAnotherCheck => {
                "bash stops, no syntax error, but an error from another check".to_string()
            }
            Self::NoError => "bash stops, no error at all".to_string(),
            Self::BadOffsets => "offsets that don't fit the script".to_string(),
        }
    }
}

struct Judged<'script> {
    script: &'script str,
    outcome: Outcome,
    bash_says: Option<String>,
}

pub fn run(args: &Args) -> Result<bool, String> {
    let src = Path::new(&args.repo).join("src/ShellCheck");
    let mut scripts: Vec<String> = corpus::extract(&src)?
        .into_iter()
        .map(|entry| entry.script)
        .collect();
    let generated = sample_scripts(&scripts, args.fuzzing.seed, args.fuzzing.iterations);
    scripts.extend(generated);
    scripts.retain(|script| is_for_bash(script));
    let (judged, mut passed) = report("generated and property scripts", &scripts)?;
    for (outcome, found) in &judged {
        if *outcome == Outcome::Agree {
            continue;
        }
        println!("\n{}: {}", outcome.title(), found.len());
        if args.quiet {
            continue;
        }
        for judged in found.iter().take(args.fuzzing.max_findings) {
            println!("  {}", line_of(judged));
        }
    }

    for directory in &args.syntax_errors.scripts {
        let mut files = Vec::new();
        bash_scripts_below(directory, &mut files)
            .map_err(|error| format!("read {}: {error}", directory.display()))?;
        let texts: Vec<String> = files.iter().map(|(_, text)| text.clone()).collect();
        println!();
        let (judged, offsets_fit) = report(&directory.display().to_string(), &texts)?;
        passed &= offsets_fit;
        for found in judged.values().flatten() {
            if matches!(found.outcome, Outcome::FalseStop(_)) {
                passed = false;
                let file = files.iter().find(|(_, text)| text == found.script);
                let name = file.map_or_else(String::new, |(path, _)| path.display().to_string());
                println!("  FALSE STOP {name}: {}", found.outcome.title());
            }
        }
    }
    Ok(passed)
}

/// Judge the scripts and print one line about them. The flag is false for bad offsets.
fn report<'script>(
    name: &str,
    scripts: &'script [String],
) -> Result<(BTreeMap<Outcome, Vec<Judged<'script>>>, bool), String> {
    let mut judged: BTreeMap<Outcome, Vec<Judged<'script>>> = BTreeMap::new();
    for script in scripts {
        let bash_says = bash_refusal(script)?;
        let outcome = judge(script, bash_says.is_some());
        judged.entry(outcome.clone()).or_default().push(Judged {
            script,
            outcome,
            bash_says,
        });
    }
    for found in judged.values_mut() {
        found.sort_by_key(|judged| judged.script.len());
    }
    let agreeing = judged.get(&Outcome::Agree).map_or(0, Vec::len);
    println!(
        "{name}: {} scripts, {agreeing} agree with bash",
        scripts.len()
    );
    let offsets_fit = !judged.contains_key(&Outcome::BadOffsets);
    Ok((judged, offsets_fit))
}

fn judge(script: &str, bash_refuses: bool) -> Outcome {
    let spec = CheckSpec {
        script: script.to_string(),
        shell_type_override: Some(Shell::Bash),
        ..CheckSpec::default()
    };
    let parsed = ParsedScript::parse(&spec);
    match parsed.syntax_error() {
        Some(error) if !offsets_fit(script, error) => Outcome::BadOffsets,
        Some(error) if error.stops_the_shell == bash_refuses => Outcome::Agree,
        Some(error) if bash_refuses => Outcome::MissedStop(kind_of(error)),
        Some(error) => Outcome::FalseStop(kind_of(error)),
        None if !bash_refuses => Outcome::Agree,
        None => {
            let gives_an_error = parsed
                .check()
                .comments
                .iter()
                .any(|comment| comment.comment.severity == Severity::ErrorC);
            if gives_an_error {
                Outcome::ErrorFromAnotherCheck
            } else {
                Outcome::NoError
            }
        }
    }
}

fn offsets_fit(script: &str, error: &SyntaxError) -> bool {
    let is_boundary = |offset: usize| script.is_char_boundary(offset);
    script
        .get(error.byte_range.clone())
        .is_some_and(|blamed| !blamed.is_empty())
        && is_boundary(error.stopped_at)
        && error
            .open_constructs
            .iter()
            .all(|open| is_boundary(open.start))
}

/// The name of the kind, without its fields.
fn kind_of(error: &SyntaxError) -> String {
    let kind = format!("{:?}", error.kind);
    kind.split(' ').next().unwrap_or_default().to_string()
}

fn line_of(judged: &Judged<'_>) -> String {
    let start: String = judged.script.chars().take(100).collect();
    let mut line = format!("{start:?}");
    if let Some(message) = &judged.bash_says {
        let _ = write!(line, "  bash: {message}");
    }
    line
}

/// What bash says about a script it refuses. An open here document gives a warning only.
fn bash_refusal(script: &str) -> Result<Option<String>, String> {
    let mut child = Command::new("bash")
        .args(["--noprofile", "--norc", "-O", "extglob", "-n"])
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("start bash: {error}"))?;
    let input = child.stdin.take();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || {
            // Bash closes the pipe where it gives up on a long script.
            input.map(|mut input| input.write_all(script.as_bytes()))
        });
        child.wait_with_output()
    })
    .map_err(|error| format!("wait for bash: {error}"))?;
    let messages = String::from_utf8_lossy(&output.stderr);
    let refusal = messages
        .lines()
        .find(|line| !line.contains("warning: here-document"));
    // Bash 5.3 can return 0 after a syntax error in `[[ .. ]]`.
    let refuses = !output.status.success()
        || refusal
            .is_some_and(|line| line.contains("syntax error") || line.contains("conditional"));
    Ok(refuses.then(|| refusal.unwrap_or_default().to_string()))
}

/// Whether bash is the shell that the script names, if it names one. A NUL byte never reaches it.
fn is_for_bash(script: &str) -> bool {
    let names_another_shell = script
        .lines()
        .next()
        .is_some_and(|line| line.starts_with("#!") && !line.contains("bash"));
    !names_another_shell
        && !["\0", "\r", "shell=", "disable=", "@test"]
            .iter()
            .any(|text| script.contains(text))
}

/// Collect the scripts below a directory. A directory further down that can't be read gets a line
/// in the output.
fn bash_scripts_below(directory: &Path, found: &mut Vec<(PathBuf, String)>) -> std::io::Result<()> {
    let mut entries = std::fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::path);
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let name = entry.file_name();
            if !["node_modules", "target", ".git"]
                .iter()
                .any(|skipped| name == *skipped)
            {
                bash_scripts_below(&path, found)
                    .unwrap_or_else(|error| println!("skipped {}: {error}", path.display()));
            }
        } else if kind.is_file()
            && entry
                .metadata()
                .is_ok_and(|metadata| metadata.len() <= LARGEST_SCRIPT)
            && let Ok(text) = std::fs::read_to_string(&path)
            && !text.contains('\0')
        {
            let first = text.lines().next().unwrap_or_default();
            let names_bash = first.starts_with("#!") && first.contains("bash");
            let is_named_as_one = path
                .extension()
                .is_some_and(|extension| extension == "bash" || extension == "sh")
                && !first.starts_with("#!");
            if names_bash || is_named_as_one {
                found.push((path, text));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_verdict_compares_the_typed_error_with_bash() {
        assert_eq!(judge("echo a", false), Outcome::Agree);
        assert_eq!(judge("fi", true), Outcome::Agree);
        assert_eq!(
            judge("fi", false),
            Outcome::FalseStop("Unopened".to_string())
        );
        assert_eq!(
            judge("[ a", true),
            Outcome::MissedStop("Unclosed".to_string())
        );
        assert_eq!(judge("a &; b", true), Outcome::ErrorFromAnotherCheck);
        assert_eq!(judge("x=(1 [2]=(3 4))", true), Outcome::NoError);
    }

    #[test]
    fn bash_refuses_a_syntax_error_and_accepts_an_open_here_document() {
        assert_eq!(bash_refusal("cat <<EOF\nhello\n"), Ok(None));
        assert_eq!(bash_refusal("echo a"), Ok(None));
        assert!(bash_refusal("fi").is_ok_and(|refusal| refusal.is_some()));
        assert!(bash_refusal("[[ a $b c ]]").is_ok_and(|refusal| refusal.is_some()));
    }

    #[test]
    fn bash_can_say_more_than_a_pipe_holds_before_it_has_read_the_script() {
        let script = format!(
            "echo {} )\n{}",
            "a".repeat(100_000),
            "echo b\n".repeat(10_000)
        );
        assert!(bash_refusal(&script).is_ok_and(|refusal| refusal.is_some()));
    }

    #[test]
    fn a_directory_gives_its_bash_scripts() {
        let directory = std::env::temp_dir().join(format!("syntax-errors-{}", std::process::id()));
        let below = directory.join("below");
        std::fs::create_dir_all(&below).expect("create the directory");
        for (name, text) in [
            ("a", "#!/usr/bin/env bash\necho a\n"),
            ("b.sh", "echo b\n"),
            ("c.sh", "#!/bin/dash\necho c\n"),
            ("d.txt", "echo d\n"),
            ("below/e.bash", "echo e\n"),
        ] {
            std::fs::write(directory.join(name), text).expect("write a script");
        }
        let mut found = Vec::new();
        bash_scripts_below(&directory, &mut found).expect("read the directory");
        std::fs::remove_dir_all(&directory).expect("remove the directory");
        assert!(bash_scripts_below(&directory, &mut Vec::new()).is_err());
        let names: Vec<_> = found
            .iter()
            .filter_map(|(path, _)| path.file_name()?.to_str())
            .collect();
        assert_eq!(names, ["a", "b.sh", "e.bash"]);
    }
}
