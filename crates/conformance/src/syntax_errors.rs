//! The typed syntax errors against bash: does [`SyntaxError::stops_the_shell`] say what bash does?
//!
//! `shells` compares whether a tool reads a script at all. This mode compares the verdict that
//! `ParsedScript::syntax_error` adds, with the host's `bash -O extglob -n`:
//!
//! * the property scripts and generated shell, where each disagreement is listed by kind;
//! * the bash scripts below each `--scripts` directory, where each disagreement fails the run and
//!   names the script. The run prints what [`script_files`] leaves out, and passes without it.
//!
//! An error whose offsets don't cut the script at characters fails the run as well. A run without
//! a script, or a directory without a bash script, compared nothing and ends with an error. So
//! does a run in which bash ends without a verdict on a script.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;
use std::process::Output;
use std::process::Stdio;

use rshellcheck_core::CheckSpec;
use rshellcheck_core::ParsedScript;
use rshellcheck_core::Severity;
use rshellcheck_core::Shell;
use rshellcheck_core::SyntaxError;

use crate::Args;
use crate::corpus;
use crate::fuzz::sample_scripts;
use crate::script_files;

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

    /// What the run prints before the name of a script from a directory that fails it.
    const fn failure(&self) -> Option<&'static str> {
        match self {
            Self::FalseStop(_) => Some("FALSE STOP"),
            Self::MissedStop(_) | Self::ErrorFromAnotherCheck | Self::NoError => {
                Some("MISSED STOP")
            }
            Self::BadOffsets => Some("BAD OFFSETS"),
            Self::Agree => None,
        }
    }
}

struct Judged<'script> {
    /// The place of the script in the list that was judged.
    index: usize,
    script: &'script str,
    outcome: Outcome,
    bash_says: Option<String>,
}

pub fn run(args: &Args) -> Result<bool, String> {
    println!("bash: {}", bash_asked()?);
    let src = Path::new(&args.repo).join("src/ShellCheck");
    let mut scripts: Vec<String> = corpus::extract(&src)?
        .into_iter()
        .map(|entry| entry.script)
        .collect();
    let generated = sample_scripts(&scripts, args.fuzzing.seed, args.fuzzing.iterations);
    scripts.extend(generated);
    scripts.retain(|script| is_for_bash(script));
    let mut compared = scripts.len();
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

    for directory in &args.script_files.scripts {
        let selection = script_files::below(directory, is_bash_script)?;
        let files = &selection.scripts;
        if files.is_empty() {
            return Err(format!(
                "{} holds no bash script, so nothing below it was compared with bash\n{}",
                directory.display(),
                selection.reasons().join("\n")
            ));
        }
        compared += files.len();
        let texts: Vec<String> = files.iter().map(|(_, text)| text.clone()).collect();
        println!();
        let (judged, offsets_fit) = report(&directory.display().to_string(), &texts)?;
        println!("{}", selection.reasons().join("\n"));
        passed &= offsets_fit;
        for found in judged.values().flatten() {
            if let Some(failure) = found.outcome.failure() {
                passed = false;
                let path = files[found.index].0.display();
                println!("  {failure} {path}: {}", found.outcome.title());
            }
        }
    }
    crate::compared_something("syntax-errors", compared)?;
    Ok(passed)
}

/// Judge the scripts and print one line about them. The flag is false for bad offsets.
fn report<'script>(
    name: &str,
    scripts: &'script [String],
) -> Result<(BTreeMap<Outcome, Vec<Judged<'script>>>, bool), String> {
    let mut judged: BTreeMap<Outcome, Vec<Judged<'script>>> = BTreeMap::new();
    for (index, script) in scripts.iter().enumerate() {
        let bash_says = bash_refusal(script)
            .map_err(|error| format!("{name}: {error}, for {}", start_of(script)))?;
        let outcome = judge(script, bash_says.is_some());
        judged.entry(outcome.clone()).or_default().push(Judged {
            index,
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

fn start_of(script: &str) -> String {
    let start: String = script.chars().take(100).collect();
    format!("{start:?}")
}

fn line_of(judged: &Judged<'_>) -> String {
    let mut line = start_of(judged.script);
    if let Some(message) = &judged.bash_says {
        let _ = write!(line, "  bash: {message}");
    }
    line
}

/// The options with which bash is asked about a script. A script can turn `extglob` on itself, and
/// `-n` doesn't run its `shopt`, so the option is on for each script.
pub const BASH_OPTIONS: [&str; 5] = ["--noprofile", "--norc", "-O", "extglob", "-n"];

/// The first line of `bash --version`, and the options. Another bash can judge a script
/// differently, and so can one with other options, so a run says what it asked.
fn bash_asked() -> Result<String, String> {
    let output = Command::new("bash")
        .arg("--version")
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("start bash: {error}"))?;
    let printed = String::from_utf8_lossy(&output.stdout);
    match printed.lines().next() {
        Some(version) if output.status.success() => {
            Ok(format!("{version}, with {}", BASH_OPTIONS.join(" ")))
        }
        _ => Err("bash --version gives no version".to_string()),
    }
}

/// What bash says about a script it refuses. A bash that ends without a verdict is an error.
pub fn bash_refusal(script: &str) -> Result<Option<String>, String> {
    let mut bash = Command::new("bash");
    bash.args(BASH_OPTIONS).stderr(Stdio::piped());
    let output = crate::shells::answer_on(&mut bash, script);
    let output = output.map_err(|error| format!("ask bash: {error}"))?;
    verdict_of(&output)
}

/// Whether bash warns that a here document has no line with this end token.
pub fn bash_wants(script: &str, token: &str) -> Option<bool> {
    let mut bash = Command::new("bash");
    bash.arg("-n").stderr(Stdio::piped());
    let output = crate::shells::answer_on(&mut bash, script).ok()?;
    let messages = String::from_utf8_lossy(&output.stderr);
    Some(messages.contains(&format!("(wanted `{token}')")))
}

/// Whether a script is valid as far as it goes: bash reads it, or refuses it only for its end. `None`
/// where bash gives no verdict.
pub fn bash_reads_to_the_end(script: &str) -> Option<bool> {
    let refusal = bash_refusal(script).ok()?;
    // The message can name a word of the script behind that.
    let is_for_the_end = |message: String| {
        let error = message.splitn(3, ": ").nth(2).unwrap_or_default();
        error.starts_with("syntax error: unexpected end of file")
            || error.starts_with("unexpected EOF while looking for")
    };
    Some(refusal.is_none_or(is_for_the_end))
}

/// [`bash_reads_to_the_end`] for `dash`, `busybox` and `ksh`. Ksh names an open quote or keyword as
/// unmatched.
pub fn reads_to_the_end(interpreter: &str, script: &str) -> Option<bool> {
    const ENDS: [&str; 7] = [
        "end of file unexpected",
        "unexpected end of file",
        "`end of file' unexpected",
        "nterminated quoted string",
        "EOF in ",
        "missing '",
        "' unmatched",
    ];
    let mut shell = Command::new(interpreter);
    if interpreter == "busybox" {
        shell.arg("sh");
    }
    shell.arg("-n").stderr(Stdio::piped());
    let output = crate::shells::answer_on(&mut shell, script).ok()?;
    let is_accepted = crate::shells::verdict(output.status.code()?)?;
    let message = String::from_utf8_lossy(&output.stderr);
    Some(is_accepted || ENDS.iter().any(|end| message.contains(end)))
}

/// Whether zsh reads each word of a script. It has no message for a script that ends too early: it
/// names the last word that it read.
pub fn zsh_reads_to_the_end(script: &str) -> Option<bool> {
    let output =
        crate::shells::answer_on(Command::new("zsh").arg("-n").stderr(Stdio::piped()), script)
            .ok()?;
    let is_accepted = crate::shells::verdict(output.status.code()?)?;
    let message = String::from_utf8_lossy(&output.stderr);
    let word = message
        .split_once("parse error near `")
        .and_then(|(_, word)| word.trim_end().strip_suffix('\''));
    let is_the_last = |word: &str| word == "\\n" || script.trim_end().ends_with(word);
    Some(is_accepted || message.contains("unmatched ") || word.is_some_and(is_the_last))
}

/// The message with which bash refuses a script, or `None` where it reads the script to its end.
/// An open here document gives a warning only. Bash names the line of a syntax error, so another
/// failure, such as a signal or a library that is missing, says nothing about the script.
fn verdict_of(output: &Output) -> Result<Option<String>, String> {
    let messages = String::from_utf8_lossy(&output.stderr);
    let refusal = messages
        .lines()
        .find(|line| !line.contains("warning: here-document"));
    // Bash 5.3 can return 0 after a syntax error in `[[ .. ]]`.
    let names_an_error = |line: &str| line.contains("syntax error") || line.contains("conditional");
    match refusal {
        Some(line) if output.status.success() => Ok(names_an_error(line).then(|| line.to_string())),
        None if output.status.success() => Ok(None),
        Some(line) if output.status.code().is_some() && line.starts_with("bash: line ") => {
            Ok(Some(line.to_string()))
        }
        _ => Err(format!(
            "bash gave no verdict ({}, {:?})",
            output.status,
            refusal.unwrap_or_default()
        )),
    }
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

/// Whether a file is a bash script, by its first line or else its extension.
fn is_bash_script(path: &Path, first_line: &str) -> bool {
    if first_line.starts_with("#!") {
        return first_line.contains("bash");
    }
    path.extension()
        .is_some_and(|extension| extension == "bash" || extension == "sh")
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::*;
    use crate::oracle::testing::Scratch;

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
        assert_eq!(judge("?(){ foo; }", true), Outcome::NoError);
    }

    #[test]
    fn bash_refuses_a_syntax_error_and_accepts_an_open_here_document() {
        assert_eq!(bash_refusal("cat <<EOF\nhello\n"), Ok(None));
        assert_eq!(bash_refusal("echo a"), Ok(None));
        assert!(bash_refusal("fi").is_ok_and(|refusal| refusal.is_some()));
        assert!(bash_refusal("[[ a $b c ]]").is_ok_and(|refusal| refusal.is_some()));
    }

    #[test]
    fn a_script_can_be_valid_as_far_as_it_goes() {
        for (script, bash, dash) in [
            ("echo a\n", true, true),
            ("f() if :; then for i in 1; ", true, true),
            ("f() if :; then for i in 1; {", true, false),
            ("echo 'a", true, true),
            ("x=`a", true, true),
            ("a\n)", false, false),
            ("fi", false, false),
            ("[[ $1 == ]]b\n", true, true),
            ("[[ a b ]]", false, true),
            ("f('unexpected EOF') { :; }\n!;", false, false),
            (
                "f('syntax error: unexpected end of file') { :; }",
                false,
                false,
            ),
        ] {
            assert_eq!(bash_reads_to_the_end(script), Some(bash), "bash: {script}");
            assert_eq!(
                reads_to_the_end("dash", script),
                Some(dash),
                "dash: {script}"
            );
        }
    }

    #[test]
    fn each_disagreement_below_a_directory_fails_the_run() {
        let kind = || "Unclosed".to_string();
        for (outcome, failure) in [
            (Outcome::FalseStop(kind()), Some("FALSE STOP")),
            (Outcome::BadOffsets, Some("BAD OFFSETS")),
            (Outcome::Agree, None),
            (Outcome::MissedStop(kind()), Some("MISSED STOP")),
            (Outcome::ErrorFromAnotherCheck, Some("MISSED STOP")),
            (Outcome::NoError, Some("MISSED STOP")),
        ] {
            assert_eq!(outcome.failure(), failure, "{}", outcome.title());
        }
    }

    /// What a stand-in for bash that runs `body` in `sh` says about a script.
    #[cfg(unix)]
    fn verdict_of_a_bash_that_runs(body: &str) -> Result<Option<String>, String> {
        let output = Command::new("sh").args(["-c", body]).output();
        verdict_of(&output.expect("start sh"))
    }

    #[cfg(unix)]
    #[test]
    fn a_bash_that_fails_for_another_reason_refuses_no_script() {
        let error = "bash: line 1: syntax error: unexpected end of file";
        let says_error = format!("echo '{error}' >&2");
        for (body, expected) in [
            (format!("{says_error}; exit 2"), Some(error)),
            (format!("{says_error}; exit 0"), Some(error)),
            ("exit 0".to_string(), None),
            (
                "echo 'bash: line 2: warning: here-document at line 1' >&2".to_string(),
                None,
            ),
        ] {
            assert_eq!(
                verdict_of_a_bash_that_runs(&body),
                Ok(expected.map(str::to_string)),
                "{body}"
            );
        }
        for body in [
            "exit 1".to_string(),
            "kill -9 $$".to_string(),
            format!("{says_error}; kill -9 $$"),
            "echo 'bash: error while loading shared libraries' >&2; exit 127".to_string(),
            "echo 'bash: line 2: warning: here-document at line 1' >&2; exit 1".to_string(),
        ] {
            assert!(verdict_of_a_bash_that_runs(&body).is_err(), "{body}");
        }
    }

    #[test]
    fn a_run_names_the_bash_that_it_asks_and_its_options() {
        let asked = bash_asked().expect("bash is installed");
        for part in ["bash", "version", "-O extglob -n"] {
            assert!(asked.contains(part), "{asked}");
        }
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

    /// `conformance syntax-errors` on a tree without a property, with these arguments.
    fn status_for(test: &str, arguments: &[&str], scripts: &[(&str, &str)]) -> u8 {
        let scratch = Scratch::new(test);
        let directory = scratch.path().join("scripts");
        for made in [&directory, &scratch.path().join("src/ShellCheck")] {
            std::fs::create_dir_all(made).expect("create the directory");
        }
        for (name, text) in scripts {
            std::fs::write(directory.join(name), text).expect("write a script");
        }
        let mut command: Vec<&std::ffi::OsStr> = vec![
            "conformance".as_ref(),
            "syntax-errors".as_ref(),
            "--quiet".as_ref(),
            "--repo".as_ref(),
            scratch.path().as_os_str(),
        ];
        command.extend(arguments.iter().map(AsRef::<std::ffi::OsStr>::as_ref));
        if !scripts.is_empty() {
            command.extend(["--scripts".as_ref(), directory.as_os_str()]);
        }
        let args = Args::try_parse_from(command).expect("args");
        crate::status(&run(&args))
    }

    #[test]
    fn a_run_without_a_script_ends_with_an_error() {
        assert_eq!(status_for("syntax-some", &["--iterations", "20"], &[]), 0);
        assert_eq!(status_for("syntax-none", &["--iterations", "0"], &[]), 2);
    }

    #[test]
    fn a_directory_without_a_bash_script_ends_with_an_error() {
        let generated = ["--iterations", "20"];
        let bash = ("a.sh", "#!/usr/bin/env bash\necho a\n");
        let dash = ("b.sh", "#!/bin/dash\necho b\n");
        let notes = ("notes.txt", "echo c\n");
        assert_eq!(status_for("syntax-bash", &generated, &[bash, dash]), 0);
        assert_eq!(status_for("syntax-other", &generated, &[dash, notes]), 2);
    }

    #[test]
    fn a_run_with_scripts_only_below_a_directory_compares_them() {
        let nothing_else = ["--iterations", "0"];
        let read = ("a.sh", "echo a\n");
        let refused = ("b.sh", "?(){ foo; }\n");
        let notes = ("notes.txt", "echo c\n");
        assert_eq!(status_for("syntax-only", &nothing_else, &[read]), 0);
        assert_eq!(status_for("syntax-only-b", &nothing_else, &[refused]), 1);
        assert_eq!(status_for("syntax-only-c", &nothing_else, &[notes]), 2);
    }

    #[test]
    fn a_script_that_only_bash_refuses_fails_the_run() {
        let generated = ["--iterations", "20"];
        let read = ("a.sh", "echo a\n");
        let refused = ("b.sh", "?(){ foo; }\n");
        assert_eq!(status_for("syntax-read", &generated, &[read]), 0);
        assert_eq!(status_for("syntax-missed", &generated, &[read, refused]), 1);
    }

    #[test]
    fn two_scripts_with_the_same_text_keep_their_own_place() {
        let scripts = ["echo a", "fi", "echo a"].map(str::to_string);
        let (judged, _) = report("same text", &scripts).expect("bash runs");
        let mut places: Vec<usize> = judged[&Outcome::Agree].iter().map(|j| j.index).collect();
        places.sort_unstable();
        assert_eq!(places, [0, 1, 2]);
    }

    #[test]
    fn a_shebang_decides_before_the_extension() {
        for (name, first_line, expected) in [
            ("a", "#!/usr/bin/env bash", true),
            ("b.sh", "echo b", true),
            ("c.sh", "#!/bin/dash", false),
            ("d.txt", "echo d", false),
            ("e.bash", "echo e", true),
        ] {
            assert_eq!(
                is_bash_script(Path::new(name), first_line),
                expected,
                "{name}"
            );
        }
    }
}
