//! The port in a process of its own.
//!
//! The gate and the fuzzer run the port in the process of the harness, on scripts of a few lines.
//! A script that people wrote can make the port run for minutes, use up the memory, or panic.
//! In the process of the harness that ends the run without a word about the script, or never
//! ends it. So `real-scripts` and `judge` start this binary again for each script, as
//! `conformance port`, and kill it at a deadline, as they do with ShellCheck. On Linux the process
//! also has a limit on its memory. A script that the port gives no answer for is named with the
//! reason, and the run goes on to the next.
//!
//! The process reads the script from standard input and prints the port's findings as a `json1`
//! report, the format that the harness reads from ShellCheck.

use std::io::Read;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use rshellcheck::formatter::fixer;
use rshellcheck::formatter::json1;

use crate::Args;
use crate::CommentKey;
use crate::oracle;

/// How long the port may take for one script, before what each kilobyte of the script adds
/// ([`oracle::PER_KILOBYTE`]). The slowest of the pinned real scripts takes it about ten
/// seconds on an idle machine, and ShellCheck has a minute for one script.
const ALLOWANCE: Duration = Duration::from_secs(120);

/// How much address space the port's process may have. The hungriest of the pinned real scripts
/// takes it one gigabyte. Without a limit, a script that needs more than the machine has can end
/// the run, or the machine, before the deadline does.
#[cfg(target_os = "linux")]
const MEMORY: u64 = 4 << 30;

/// The port's findings on a script, or why it has none.
pub type Answer = Result<Vec<CommentKey>, String>;

/// The port's findings on a script, checked under a file name, as `--shell` names the dialect.
#[cfg(test)]
type Check = fn(&str, &str, Option<&str>) -> Result<Vec<CommentKey>, String>;

/// How a run reaches the port.
pub struct Port(How);

enum How {
    /// A process of `program` for each script, killed after `allowance` and `per_kilobyte` for
    /// each kilobyte of the script.
    Process {
        program: PathBuf,
        allowance: Duration,
        per_kilobyte: Duration,
    },
    /// In the process of the caller, as the gate does.
    #[cfg(test)]
    Here(Check),
}

impl Port {
    /// The port of a run: this binary, started again for each script.
    #[cfg(not(test))]
    pub fn of_this_run() -> Result<Self, String> {
        let program = std::env::current_exe()
            .map_err(|e| format!("finding this binary to run the port with: {e}"))?;
        Ok(Self(How::Process {
            program,
            allowance: ALLOWANCE,
            per_kilobyte: oracle::PER_KILOBYTE,
        }))
    }

    /// The port of a run in a test: in the process of the test, because a test binary is no
    /// `conformance` that could be started again.
    #[cfg(test)]
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the signature it has outside a test"
    )]
    pub fn of_this_run() -> Result<Self, String> {
        Ok(Self::here(crate::port_keys))
    }

    /// A port that is a process of `program` for each script, killed after `allowance`,
    /// whatever the size of the script.
    #[cfg(test)]
    pub const fn process(program: PathBuf, allowance: Duration) -> Self {
        Self(How::Process {
            program,
            allowance,
            per_kilobyte: Duration::ZERO,
        })
    }

    /// A port that is `check`, called in the process of the test.
    #[cfg(test)]
    pub const fn here(check: Check) -> Self {
        Self(How::Here(check))
    }

    /// The port's findings on `script`, checked as the file `filename`.
    ///
    /// The inner error says why the port gave no answer: it ran out of time, it died, or it
    /// printed no report for the file. The outer error is one of the harness: the process could
    /// not be started.
    pub fn keys(
        &self,
        script: &str,
        filename: &str,
        shell: Option<&str>,
    ) -> Result<Answer, String> {
        match &self.0 {
            How::Process {
                program,
                allowance,
                per_kilobyte,
            } => {
                let mut command = Command::new(program);
                command.args(["port", "--as", filename]);
                // The dialect comes from the caller alone.
                command.env_remove("CONFORMANCE_SHELL");
                if let Some(shell) = shell {
                    command.args(["--shell", shell]);
                }
                let kilobytes = u32::try_from(script.len() / 1024).unwrap_or(u32::MAX);
                let limit = allowance.saturating_add(per_kilobyte.saturating_mul(kilobytes));
                let run = oracle::Oracle::run_within(&mut command, Some(script), limit)?;
                let comments = (run.code() == 0)
                    .then(|| oracle::json1_report(&run.stdout, &[filename.to_string()]))
                    .flatten()
                    .and_then(|mut by_path| by_path.pop());
                Ok(comments
                    .map(|comments| crate::oracle_keys(&comments))
                    .ok_or_else(|| run.failure()))
            }
            #[cfg(test)]
            How::Here(check) => check(script, filename, shell).map(Ok),
        }
    }
}

/// `conformance port`: the port's findings on the script on standard input, as a `json1` report.
pub fn run(args: &Args) -> Result<bool, String> {
    limit_memory()?;
    run_on(args, std::io::stdin().lock(), &mut std::io::stdout().lock())
}

/// Hold this process to [`MEMORY`], or to the limit it was started with if that is lower. An
/// allocation past it aborts this process and no other.
#[cfg(target_os = "linux")]
fn limit_memory() -> Result<(), String> {
    use rustix::process::Resource;
    use rustix::process::Rlimit;
    let given = rustix::process::getrlimit(Resource::As);
    let current = given.current.map_or(MEMORY, |given| given.min(MEMORY));
    let limit = Rlimit {
        current: Some(current),
        maximum: given.maximum,
    };
    rustix::process::setrlimit(Resource::As, limit)
        .map_err(|e| format!("port: limiting the memory: {e}"))
}

/// Elsewhere only the deadline holds.
#[cfg(not(target_os = "linux"))]
#[expect(clippy::unnecessary_wraps, reason = "the signature it has on Linux")]
const fn limit_memory() -> Result<(), String> {
    Ok(())
}

/// [`run`], reading the script from `input` and writing the report to `out`.
fn run_on(args: &Args, mut input: impl Read, out: &mut impl Write) -> Result<bool, String> {
    let Some(filename) = args.checked_as.as_deref() else {
        return Err("port: --as names the file that the script is checked as".to_string());
    };
    let mut script = String::new();
    input
        .read_to_string(&mut script)
        .map_err(|e| format!("reading the script from standard input: {e}"))?;
    let comments = crate::port_comments(&script, filename, args.shell.as_deref(), &[]);
    let report = json1::render(&fixer::make_non_virtual(&comments, &script), &[])
        .map_err(|e| format!("{filename}: the json1 report does not serialize: {e}"))?;
    writeln!(out, "{report}").map_err(|e| format!("writing the report: {e}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oracle::testing::Scratch;
    use clap::Parser;

    /// What `conformance port` prints for `script`, checked as `filename`.
    fn report(script: &str, filename: &str, shell: Option<&str>) -> Vec<u8> {
        let shell = shell.map(|shell| ["--shell", shell]);
        let flags = ["conformance", "port", "--as", filename];
        let args = Args::try_parse_from(flags.into_iter().chain(shell.into_iter().flatten()))
            .expect("args");
        let mut out = Vec::new();
        assert_eq!(run_on(&args, script.as_bytes(), &mut out), Ok(true));
        out
    }

    /// The findings pass through the report unchanged: codes, spans, fixes, and the dialect that
    /// the file name or `--shell` selects.
    #[test]
    fn the_report_of_the_process_holds_the_findings_of_the_port() {
        for (script, filename, shell) in [
            ("#!/bin/sh\necho $1 `date`\n", "/tmp/s000001/a", None),
            ("echo $1\n", "/tmp/s000001/a.bash", None),
            ("echo $1\n", "/tmp/s000001/a", None),
            ("echo $1\nlocal x\n", "/tmp/s000001/a", Some("dash")),
            ("#!/bin/sh\necho 'caf\u{e9}\n", "/tmp/s000001/a", None),
            ("#!/bin/sh\ntrue\n", "/tmp/s000001/a", None),
        ] {
            let printed = report(script, filename, shell);
            let comments = oracle::json1_report(&printed, &[filename.to_string()])
                .and_then(|mut by_path| by_path.pop())
                .expect("a report for the file");
            assert_eq!(
                crate::oracle_keys(&comments),
                crate::port_keys(script, filename, shell).expect("port"),
                "{script:?} as {filename}"
            );
        }
        let with_a_fix = crate::port_keys("#!/bin/sh\necho $1 `date`\n", "a", None).expect("port");
        assert!(crate::render_keys(&with_a_fix).contains("afterEnd"));
    }

    #[test]
    fn the_process_needs_the_name_of_the_file() {
        let args = Args::try_parse_from(["conformance", "port"]).expect("args");
        let refused = run_on(&args, &b"true\n"[..], &mut Vec::new());
        assert!(refused.is_err_and(|why| why.contains("--as")));
    }

    /// A port that is the shell script `body`, with a tenth of a second for each script.
    #[cfg(unix)]
    fn fake_port(scratch: &Scratch, body: &str) -> Port {
        drop(oracle::testing::fake_oracle(scratch.path(), body));
        Port::process(scratch.path().join("oracle"), Duration::from_millis(100))
    }

    /// The body of a port that finds nothing in the file that `--as` names.
    #[cfg(unix)]
    const FINDS_NOTHING: &str = r#"cat >/dev/null; echo '{"comments":[]}'"#;

    #[cfg(unix)]
    #[test]
    fn a_port_process_answers_with_its_report() {
        let scratch = Scratch::new("port-answers");
        let port = fake_port(&scratch, FINDS_NOTHING);
        assert_eq!(port.keys("true\n", "/tmp/a", None), Ok(Ok(Vec::new())));
        let reports = r#"[ "$1 $2" = "port --as" ] || exit 9
          printf '{"comments":[{"file":"%s","line":1,"endLine":1,"column":1,"endColumn":2,"level":"style","code":2086,"message":"%s","fix":null}]}\n' "$3" "$4 $5: $(cat)""#;
        let scratch = Scratch::new("port-reports");
        let port = fake_port(&scratch, reports);
        let keys = port.keys("true", "/tmp/a", Some("dash")).expect("starts");
        let keys = keys.expect("an answer");
        assert_eq!(keys.len(), 1);
        assert!(crate::render_keys(&keys).contains("--shell dash: true"));
    }

    /// The reason says how the process ended and holds the first line it wrote to standard
    /// error. A report from a process that did not end well is no answer.
    #[cfg(unix)]
    #[test]
    fn a_port_process_without_an_answer_has_the_reason() {
        for (body, why) in [
            ("exec sleep 30", "no answer within 100ms: "),
            (
                "echo 'memory allocation of 1073741824 bytes failed' >&2; kill -ABRT $$",
                "killed by a signal: memory allocation of 1073741824 bytes failed",
            ),
            (
                "echo \"thread 'main' panicked at src/a.rs:1:1:\" >&2; exit 101",
                "exit 101: thread 'main' panicked at src/a.rs:1:1:",
            ),
            ("echo nothing", "exit 0: no json1 report for the file"),
            (r#"echo '{"comments":[]}'; exit 1"#, "exit 1: "),
            (
                r#"echo '{"comments":[]}'; exec sleep 30"#,
                "no answer within 100ms: ",
            ),
            (
                r#"echo '{"comments":[{"file":"/tmp/b","line":1,"endLine":1,"column":1,"endColumn":2,"level":"style","code":2086,"message":"m","fix":null}]}'"#,
                "exit 0: no json1 report for the file",
            ),
        ] {
            let scratch = Scratch::new("port-no-answer");
            let port = fake_port(&scratch, body);
            let answer = port.keys("true\n", "/tmp/a", None).expect("starts");
            let reason = answer.expect_err("no answer");
            assert!(reason.starts_with(why), "{body}: {reason}");
        }
    }

    /// A process that reads none of a script larger than a pipe holds is still killed at its
    /// deadline.
    #[cfg(unix)]
    #[test]
    fn a_port_process_that_reads_nothing_does_not_outlast_the_deadline() {
        let scratch = Scratch::new("port-reads-nothing");
        let port = fake_port(&scratch, "exec sleep 30");
        let script = "true\n".repeat(200_000);
        let started = std::time::Instant::now();
        let answer = port.keys(&script, "/tmp/a", None).expect("starts");
        assert!(answer.is_err_and(|why| why.starts_with("no answer within 100ms: ")));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// A large script has more time: a process that outlasts the allowance of a small one still
    /// answers for a script of two kilobytes.
    #[cfg(unix)]
    #[test]
    fn the_deadline_of_a_port_process_grows_with_the_script() {
        let scratch = Scratch::new("port-large-script");
        drop(oracle::testing::fake_oracle(
            scratch.path(),
            r#"cat >/dev/null; sleep 0.5; echo '{"comments":[]}'"#,
        ));
        let port = Port(How::Process {
            program: scratch.path().join("oracle"),
            allowance: Duration::from_millis(100),
            per_kilobyte: Duration::from_secs(10),
        });
        let small = port.keys("true\n", "/tmp/a", None).expect("starts");
        assert!(small.is_err_and(|why| why.starts_with("no answer within 100ms: ")));
        let large = "true\n".repeat(500);
        assert_eq!(port.keys(&large, "/tmp/a", None), Ok(Ok(Vec::new())));
    }

    #[test]
    fn a_port_that_cannot_be_started_is_a_harness_error() {
        let port = Port::process(PathBuf::from("/absent/conformance"), ALLOWANCE);
        let refused = port.keys("true\n", "/tmp/a", None);
        assert!(refused.is_err_and(|why| why.starts_with("running /absent/conformance: ")));
    }
}
