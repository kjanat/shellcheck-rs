//! File workers must preserve ordered diagnostics, configuration and stream behavior.
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::process::Output;
use std::process::Stdio;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "shellcheck-parallel-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path)
            .unwrap_or_else(|error| panic!("fixture operation failed: {error}"));
        Self(path)
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text)
            .unwrap_or_else(|error| panic!("fixture operation failed: {error}"));
    }
    fn run(&self, jobs: &str, args: &[&str], stdin: &str) -> Output {
        let worker_args = if jobs.is_empty() {
            vec![]
        } else {
            vec!["--jobs", jobs]
        };
        let mut child = Command::new(env!("CARGO_BIN_EXE_rshellcheck"))
            .current_dir(&self.0)
            .env_remove("SHELLCHECK_OPTS")
            .args(worker_args)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("fixture operation failed: {error}"));
        // A run whose inputs are all files never reads stdin and may close it
        // first.
        child
            .stdin
            .take()
            .unwrap_or_else(|| panic!("stdin pipe missing"))
            .write_all(stdin.as_bytes())
            .or_else(|error| match error.kind() {
                std::io::ErrorKind::BrokenPipe => Ok(()),
                _ => Err(error),
            })
            .unwrap_or_else(|error| panic!("fixture operation failed: {error}"));
        child
            .wait_with_output()
            .unwrap_or_else(|error| panic!("fixture operation failed: {error}"))
    }
    fn compare(&self, args: &[&str], stdin: &str) -> Output {
        let serial = self.run("1", args, stdin);
        for jobs in ["4", ""] {
            let parallel = self.run(jobs, args, stdin);
            assert_eq!(serial.status, parallel.status, "{jobs}: {args:?}");
            assert_eq!(serial.stdout, parallel.stdout, "{jobs}: {args:?}");
            assert_eq!(serial.stderr, parallel.stderr, "{jobs}: {args:?}");
        }
        serial
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn workers_preserve_all_formats_and_cross_file_sources() {
    let f = Fixture::new();
    f.write("a.sh", "#!/bin/bash\nsource lib.sh\necho $a\n");
    f.write("b.sh", "#!/bin/bash\necho `date`\n");
    f.write("lib.sh", "#!/bin/bash\necho $library\n");
    for format in ["gcc", "json", "json1", "checkstyle", "diff", "tty", "quiet"] {
        let result = f.compare(
            &[
                "--norc",
                "-a",
                "-P",
                "SCRIPTDIR",
                "-f",
                format,
                "a.sh",
                "b.sh",
                "lib.sh",
                "a.sh",
            ],
            "",
        );
        assert_eq!(result.status.code(), Some(1));
        if format == "gcc" {
            assert!(!String::from_utf8_lossy(&result.stdout).contains("SC1091"));
        }
    }
}

#[test]
fn worker_configuration_is_resolved_once_in_input_order() {
    let f = Fixture::new();
    f.write("a.sh", "#!/bin/bash\necho $a\n");
    f.write("b.sh", "#!/bin/bash\necho $b\n");
    let output = f.compare(&["--rcfile", "missing.rc", "-f", "gcc", "a.sh", "b.sh"], "");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr)
            .matches("Warning: unable to read")
            .count(),
        1
    );
    f.write("config.rc", "disable=SC2086\n");
    f.write(
        ".editorconfig",
        "root = true\n[*.sh]\nshellcheck.disable = SC2154\n",
    );
    let output = f.compare(
        &["--rcfile", "config.rc", "-f", "json1", "a.sh", "b.sh"],
        "",
    );
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn streams_missing_files_and_empty_work_are_handled() {
    let f = Fixture::new();
    f.write("a.sh", "#!/bin/bash\necho $a\n");
    assert_eq!(
        f.compare(
            &["--norc", "-f", "gcc", "a.sh", "-", "-"],
            "#!/bin/bash\necho $stdin\n"
        )
        .status
        .code(),
        Some(1)
    );
    assert_eq!(
        f.compare(&["--norc", "-f", "gcc", "missing.sh", "a.sh"], "")
            .status
            .code(),
        Some(2)
    );
    f.write("empty", "");
    assert_eq!(
        f.compare(&["--files-from", "empty"], "").status.code(),
        Some(0)
    );
}

/// The parser reads the script again behind the directive, and the format shows the line of a finding.
/// A pipe has nothing to give by then.
#[cfg(unix)]
#[test]
fn a_pipe_is_read_once() {
    let f = Fixture::new();
    f.write(
        "a.sh",
        "#!/bin/sh\n. /dev/stdin\n{ echo \"$value\"\n# shellcheck disable=2086\n}\n",
    );
    let output = f.compare(&["-x", "-a", "-f", "tty", "a.sh"], "value=1; echo $1\n");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("In /dev/stdin line 1:\nvalue=1; echo $1\n"),
        "{text}"
    );
    assert!(
        text.contains("SC1123") && !text.contains("SC2154"),
        "{text}"
    );
}

/// The contents of a pipe that `-x` allowed are no way around `external-sources=false`.
#[cfg(unix)]
#[test]
fn a_pipe_that_was_read_still_needs_permission() {
    let f = Fixture::new();
    f.write(
        "a.sh",
        "#!/bin/sh\n. /dev/stdin\n# shellcheck external-sources=false\n. /dev/stdin\n",
    );
    let output = f.compare(&["-x", "-f", "gcc", "a.sh"], "value=1; echo \"$value\"\n");
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(text.matches("SC1091").count(), 1, "{text}");
    assert!(text.contains("a.sh:4:"), "{text}");
}

/// The writer opens both pipes before it writes to one, so the read of one waits for the other.
#[cfg(unix)]
#[test]
fn workers_read_two_pipes_at_once() {
    // One worker reads one pipe at a time.
    if std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get) < 2 {
        return;
    }
    let f = Fixture::new();
    let pipes = ["one", "two"].map(|name| f.0.join(name));
    let made = Command::new("mkfifo")
        .args(&pipes)
        .status()
        .unwrap_or_else(|error| panic!("fixture operation failed: {error}"));
    assert!(made.success());
    f.write("a.sh", "#!/bin/sh\n. ./one\n");
    f.write("b.sh", "#!/bin/sh\n. ./two\n");
    let mut child = Command::new(env!("CARGO_BIN_EXE_rshellcheck"))
        .current_dir(&f.0)
        .env_remove("SHELLCHECK_OPTS")
        .args(["--jobs", "2", "--norc", "-x", "-f", "gcc", "a.sh", "b.sh"])
        .stdin(Stdio::null())
        .spawn()
        .unwrap_or_else(|error| panic!("fixture operation failed: {error}"));
    std::thread::spawn(move || {
        let open = |pipe| std::fs::OpenOptions::new().write(true).open(pipe);
        let mut writers = pipes.map(open);
        for writer in writers.iter_mut().flatten() {
            let _ = writer.write_all(b"true\n");
        }
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let status = loop {
        let status = child
            .try_wait()
            .unwrap_or_else(|error| panic!("fixture operation failed: {error}"));
        if status.is_some() || std::time::Instant::now() >= deadline {
            break status;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert_eq!(status.and_then(|status| status.code()), Some(0));
}

#[test]
fn quiet_workers_do_not_read_stdin_after_a_finding() {
    let f = Fixture::new();
    f.write("bad.sh", "#!/bin/bash\necho $bad\n");
    let mut child = Command::new(env!("CARGO_BIN_EXE_rshellcheck"))
        .current_dir(&f.0)
        .env_remove("SHELLCHECK_OPTS")
        .args(["--jobs", "4", "--norc", "-f", "quiet", "bad.sh", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|error| panic!("fixture operation failed: {error}"));
    // Keep stdin open: reading it would block. Bound the test and reap on failure.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(status) = child
            .try_wait()
            .unwrap_or_else(|error| panic!("fixture operation failed: {error}"))
        {
            assert_eq!(status.code(), Some(1));
            break;
        }
        if std::time::Instant::now() >= deadline {
            child
                .kill()
                .unwrap_or_else(|error| panic!("fixture operation failed: {error}"));
            child
                .wait()
                .unwrap_or_else(|error| panic!("fixture operation failed: {error}"));
            panic!("quiet mode read later stdin");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn worker_count_must_be_positive() {
    let f = Fixture::new();
    for value in ["0", "-1", "no", "99999999999999999999999999"] {
        assert_eq!(f.run(value, &["--norc", "-"], "").status.code(), Some(3));
    }
}

#[test]
fn more_inputs_than_queue_slots_keep_their_order() {
    let f = Fixture::new();
    let names: Vec<String> = (0..40).map(|i| format!("input-{i}.sh")).collect();
    for (i, name) in names.iter().enumerate() {
        let script = if i == 0 {
            format!(
                "#!/bin/bash\n{}echo $first\n{}",
                "if true; then\n".repeat(800),
                "fi\n".repeat(800)
            )
        } else {
            format!("#!/bin/bash\necho $value_{i}\n")
        };
        f.write(name, &script);
    }
    let mut args = vec!["--norc", "-f", "json1"];
    args.extend(names.iter().map(String::as_str));
    assert_eq!(f.compare(&args, "").status.code(), Some(1));
}

#[test]
fn deeply_nested_single_inputs_work_in_serial_and_quiet_modes() {
    let f = Fixture::new();
    let script = format!(
        "#!/bin/bash\n{}echo $nested\n{}",
        "if true; then\n".repeat(800),
        "fi\n".repeat(800)
    );
    f.write("deep.sh", &script);
    for format in ["json1", "quiet"] {
        for input in ["deep.sh", "-"] {
            let output = f.run("1", &["--norc", "-f", format, input], &script);
            assert_eq!(
                output.status.code(),
                Some(1),
                "{format}: {input}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
