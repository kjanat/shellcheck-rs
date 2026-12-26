//! What the harness prints for `--scripts` directories that overlap.

use std::path::Path;
use std::process::Command;

/// `syntax-errors` judges a script below two of the directories once. The second directory still
/// has bash scripts, so it is no error.
#[test]
fn the_syntax_check_judges_a_script_below_two_directories_once() {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join("syntax-roots");
    let scripts = scratch.join("scripts");
    let below = scripts.join("below");
    for made in [&below, &scratch.join("src/ShellCheck")] {
        std::fs::create_dir_all(made).expect("create the directory");
    }
    for script in [scripts.join("a.sh"), below.join("b.sh")] {
        std::fs::write(script, "echo a\n").expect("write a script");
    }
    let output = Command::new(env!("CARGO_BIN_EXE_conformance"))
        .args(["syntax-errors", "--iterations", "0", "--repo"])
        .arg(&scratch)
        .arg("--scripts")
        .arg(&scripts)
        .arg("--scripts")
        .arg(&below)
        .output()
        .expect("run the harness");
    let printed = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    for line in [
        format!("{}: 2 scripts, 2 agree with bash", scripts.display()),
        format!("{}: 0 scripts, 0 agree with bash", below.display()),
        "  counted before: 1 scripts, also below another --scripts directory".to_string(),
    ] {
        assert!(printed.lines().any(|printed| printed == line), "{printed}");
    }
}
