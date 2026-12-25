//! The harness binary starting itself as the port, which a unit test cannot do.

#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::process::Output;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

const HARNESS: &str = env!("CARGO_BIN_EXE_conformance");

/// `real-scripts` on one script with the text `script`, against an oracle that finds nothing.
fn real_scripts(name: &str, script: &str) -> std::io::Result<Output> {
    real_scripts_with(name, script, "")
}

/// [`real_scripts`], with an oracle that runs `first` before it answers.
fn real_scripts_with(name: &str, script: &str, first: &str) -> std::io::Result<Output> {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let scripts = scratch.join("scripts");
    std::fs::create_dir_all(&scripts)?;
    std::fs::write(scripts.join("a.sh"), script)?;
    let oracle = scratch.join("oracle");
    let body = format!("#!/bin/sh\n{first}\necho '{{\"comments\":[]}}'\n");
    std::fs::write(&oracle, body)?;
    std::fs::set_permissions(&oracle, std::fs::Permissions::from_mode(0o755))?;
    Command::new(HARNESS)
        .arg("real-scripts")
        .arg("--oracle")
        .arg(oracle)
        .arg("--scripts")
        .arg(scripts)
        .output()
}

/// The run takes the findings from a process of its own binary: a clean script is identical, and
/// a finding that the oracle lacks is a difference.
#[test]
fn a_run_reads_the_findings_of_the_port_it_starts() {
    let clean = real_scripts("port-clean", "#!/bin/sh\ntrue\n").expect("run the harness");
    let printed = String::from_utf8_lossy(&clean.stdout);
    assert_eq!(clean.status.code(), Some(0), "{printed}");
    assert!(printed.contains("1 scripts, 1 identical"), "{printed}");
    let dirty = real_scripts("port-dirty", "#!/bin/sh\necho $1\n").expect("run the harness");
    let printed = String::from_utf8_lossy(&dirty.stdout);
    assert_eq!(dirty.status.code(), Some(1), "{printed}");
    assert!(printed.contains("only rshellcheck: [SC2086"), "{printed}");
}

/// The deviation classes run in a process of the binary too, with the oracle of the run. A
/// question that the oracle leaves open is named with the script on standard error.
#[test]
fn a_run_reads_the_classes_of_a_difference_from_a_process() {
    let trap = "#!/bin/sh\ntrap 'rm -f x' INT TERM\n";
    let sanctioned = real_scripts("classes-sanctioned", trap).expect("run the harness");
    let printed = String::from_utf8_lossy(&sanctioned.stdout);
    assert_eq!(sanctioned.status.code(), Some(0), "{printed}");
    let class = "sanctioned deviation [signal-only-cleanup-trap]: 1 scripts";
    assert!(printed.contains(class), "{printed}");

    let backticks = "#!/bin/sh\necho 'a\n`b`'\n";
    let on_the_twin = "for f; do :; done; if grep -q 'a `b`' \"$f\"; then \
                       echo \"limits $(ulimit -t) $(ulimit -v)\" >&2; exit 3; fi";
    let open = real_scripts_with("classes-open", backticks, on_the_twin).expect("run the harness");
    let said = String::from_utf8_lossy(&open.stderr);
    assert_eq!(open.status.code(), Some(2), "{said}");
    assert!(
        said.contains("/a.sh: ShellCheck gives no answer: "),
        "{said}"
    );
    // The oracle has the limits of the process that asks it: a minute more than the 120 seconds
    // of the port and the 62 seconds of ShellCheck, and 4 gigabytes.
    assert!(said.contains("exit 3: limits 242 4194304"), "{said}");
}

/// The process limits its memory before it reads the script.
#[test]
fn the_port_process_limits_its_memory() {
    let mut port = Command::new(HARNESS)
        .args(["port", "--as", "a.sh"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("start the port");
    let limits = format!("/proc/{}/limits", port.id());
    let started = Instant::now();
    let limited = loop {
        let limits = std::fs::read_to_string(&limits).expect("the limits of the process");
        let soft = limits
            .lines()
            .find_map(|line| line.strip_prefix("Max address space"))
            .and_then(|line| line.split_whitespace().next())
            .and_then(|soft| soft.parse::<u64>().ok());
        if soft.is_some_and(|soft| soft <= 4 << 30) {
            break true;
        }
        if started.elapsed() > Duration::from_secs(60) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    port.kill().expect("stop the port");
    port.wait().expect("the port ends");
    assert!(limited);
}
