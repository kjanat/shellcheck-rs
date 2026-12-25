//! The harness binary starting itself as the port, which a unit test cannot do.

#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::path::PathBuf;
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
    harness(name, script, first)?.1.output()
}

/// The command that [`real_scripts_with`] runs, and the directory that holds the oracle.
fn harness(name: &str, script: &str, first: &str) -> std::io::Result<(PathBuf, Command)> {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let scripts = scratch.join("scripts");
    std::fs::create_dir_all(&scripts)?;
    std::fs::write(scripts.join("a.sh"), script)?;
    let oracle = scratch.join("oracle");
    let version = "[ \"$1\" = --version ] && echo 'version: fake' && exit 0";
    let body = format!("#!/bin/sh\n{version}\n{first}\necho '{{\"comments\":[]}}'\n");
    std::fs::write(&oracle, body)?;
    std::fs::set_permissions(&oracle, std::fs::Permissions::from_mode(0o755))?;
    // A process that another test forks can hold the new file open until it runs its own program,
    // and until then the oracle does not start.
    wait_for(|| {
        let started = Command::new(&oracle).arg("--version").output();
        let busy = std::io::ErrorKind::ExecutableFileBusy;
        (!started.is_err_and(|error| error.kind() == busy)).then_some(())
    })
    .ok_or(std::io::ErrorKind::ExecutableFileBusy)?;
    let mut command = Command::new(HARNESS);
    command.arg("real-scripts").arg("--oracle").arg(oracle);
    command.arg("--any-oracle-version");
    command.arg("--scripts").arg(scripts);
    Ok((scratch, command))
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

/// The state, the parent and the group of a process, or none once it is gone.
fn process(pid: u32) -> Option<(char, u32, u32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name of the program comes before them, in parentheses.
    let mut fields = stat.rsplit(") ").next()?.split(' ');
    let state = fields.next()?.chars().next()?;
    let mut number = || fields.next()?.parse().ok();
    Some((state, number()?, number()?))
}

/// Wait until `what` returns something.
fn wait_for<T>(mut what: impl FnMut() -> Option<T>) -> Option<T> {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(60) {
        if let Some(result) = what() {
            return Some(result);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

/// Ctrl-C reaches the group of the harness: the harness and the ShellCheck that it asks. The
/// process that runs the classes has a group of its own, with the ShellCheck that it asks. That
/// group ends when the harness is gone, however it went.
#[test]
fn a_harness_that_is_killed_leaves_no_process_behind() {
    // The first ShellCheck writes its id and waits for the file `go`. The one that a class asks
    // about the twin of the script writes its id and hangs.
    let first = "here=${0%/*}
        for f; do :; done
        if grep -q 'a `b`' \"$f\"; then echo $$ >\"$here/twin\"; exec sleep 600; fi
        echo $$ >\"$here/direct\"
        until [ -e \"$here/go\" ]; do sleep 0.01; done";
    let backticks = "#!/bin/sh\necho 'a\n`b`'\n";
    let (scratch, mut command) = harness("harness-killed", backticks, first).expect("prepare");
    for file in ["twin", "direct", "go"] {
        let _ = std::fs::remove_file(scratch.join(file));
    }
    // A harness that is killed can't remove its directories.
    let temporary = scratch.join("temporary");
    std::fs::create_dir_all(&temporary).expect("create a directory");
    let mut harness = command
        .env("TMPDIR", &temporary)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the harness");
    let asked = |file: &str| {
        let id = wait_for(|| {
            let id = std::fs::read_to_string(scratch.join(file)).ok()?;
            id.trim().parse().ok()
        });
        id.expect("the id of a ShellCheck")
    };
    let direct: u32 = asked("direct");
    let of_direct = process(direct);
    let of_harness = process(harness.id());
    std::fs::write(scratch.join("go"), "").expect("let the first ShellCheck answer");
    let twin: u32 = asked("twin");
    let of_twin = process(twin);
    let classes = of_twin.map_or(0, |(_, parent, _)| parent);
    let of_classes = process(classes);
    harness.kill().expect("kill the harness");
    harness.wait().expect("the harness ends");
    for pid in [twin, classes] {
        let ended = wait_for(|| process(pid).is_none_or(|it| it.0 == 'Z').then_some(()));
        if ended.is_none() {
            // The test leaves none behind either.
            let _ = Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status();
        }
        assert!(ended.is_some(), "process {pid} goes on");
    }
    std::fs::remove_dir_all(&temporary).expect("remove the directory");
    let group = |of: Option<(char, u32, u32)>| of.expect("a running process").2;
    assert_eq!(group(of_direct), group(of_harness));
    assert_ne!(classes, harness.id());
    assert_eq!((group(of_twin), group(of_classes)), (classes, classes));
}

/// ShellCheck is asked about every script before the port is. A script that ShellCheck gives no
/// answer for is on standard error then, and not only after the scripts before it are compared.
#[test]
fn a_script_without_an_answer_from_shellcheck_is_named_before_the_comparison() {
    // A class asks about the twin of the first script, and waits until the file `go` is there.
    let first = "here=${0%/*}
        for f; do
          if grep -q mute \"$f\" 2>/dev/null; then echo dead >&2; exit 3; fi
        done
        if grep -q 'a `b`' \"$f\"; then
          echo $$ >\"$here/twin\"
          until [ -e \"$here/go\" ]; do sleep 0.01; done
        fi";
    let backticks = "#!/bin/sh\necho 'a\n`b`'\n";
    let (scratch, _) = harness("named-early", backticks, first).expect("prepare");
    for file in ["twin", "go"] {
        let _ = std::fs::remove_file(scratch.join(file));
    }
    let scripts = scratch.join("scripts");
    std::fs::write(scripts.join("b.sh"), "#!/bin/sh\n# mute\n").expect("write a script");
    let said = scratch.join("said");
    let mut judge = Command::new(HARNESS)
        .arg("judge")
        .arg("--oracle")
        .arg(scratch.join("oracle"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&said).expect("create a file"))
        .spawn()
        .expect("start the harness");
    let paths = ["a.sh", "b.sh"].map(|name| format!("{}\n", scripts.join(name).display()));
    let mut stdin = judge.stdin.take().expect("its standard input");
    stdin.write_all(paths.concat().as_bytes()).expect("write");
    drop(stdin);
    let twin = wait_for(|| std::fs::metadata(scratch.join("twin")).ok());
    let said = std::fs::read_to_string(said).expect("what the harness said");
    std::fs::write(scratch.join("go"), "").expect("let ShellCheck answer");
    let status = judge.wait().expect("the harness ends");
    assert!(twin.is_some(), "no class asked about the twin: {said}");
    assert!(
        said.contains("/b.sh: ShellCheck gives no answer: exit 3: dead"),
        "{said}"
    );
    assert_eq!(status.code(), Some(1));
}

/// Each process of the port ends itself once the harness that `--harness` names is not its
/// parent, also while it waits for its input.
#[test]
fn a_port_process_ends_without_its_harness() {
    let mut gone = Command::new("true").spawn().expect("start a process");
    gone.wait().expect("the process ends");
    for mode in ["port", "classes"] {
        let mut port = Command::new(HARNESS)
            .args([mode, "--as", "a.sh", "--harness", &gone.id().to_string()])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .expect("start the port");
        let ended = wait_for(|| port.try_wait().expect("look at the port"));
        port.kill().expect("stop the port");
        port.wait().expect("the port ends");
        let signal = ended.expect("the port ends by itself").signal();
        assert_eq!(signal, Some(9), "{mode}");
    }
}

/// Without a group of its own it would end the group of the process that started it.
#[test]
fn a_port_process_with_a_harness_needs_a_group_of_its_own() {
    for mode in ["port", "classes"] {
        let refused = Command::new(HARNESS)
            .args([mode, "--as", "a.sh"])
            .args(["--harness", &std::process::id().to_string()])
            .stdin(Stdio::null())
            .output()
            .expect("run the port");
        let said = String::from_utf8_lossy(&refused.stderr);
        assert_eq!(refused.status.code(), Some(2), "{mode}: {said}");
        assert!(said.contains("a group of its own"), "{mode}: {said}");
    }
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
