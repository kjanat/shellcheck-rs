//! `tools/oracle.sh` in a directory of its own, with stand-ins for `gh` and `cabal`: it needs no
//! network and no GHC, and it never touches the `.cache` of this repository.

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use crate::oracle::testing::Scratch;
use crate::real_scripts::GIT_OF_A_HOOK;

/// Makes the directory `$1`: the script `$2` with a pin, a repository in place of ShellCheck's, and
/// the two programs. A process of its own writes the programs, so no process that another test
/// starts can hold one of them open when the script runs it.
const SETUP: &str = r#"
set -euo pipefail
mkdir -p "$1/tools" "$1/bin" "$1/upstream"
cp "$2" "$1/tools/oracle.sh"

cd "$1/upstream"
git init -q
echo dist-newstyle >.gitignore
echo 'main = pure ()' >shellcheck.hs
git add .
git commit -qm upstream
jq -n --arg repository "$1/upstream" --arg revision "$(git rev-parse HEAD)" \
	'{repository: $repository, revision: $revision, version: "1.2.3"}' >"$1/tools/oracle.json"

cat >"$1/bin/gh" <<'GH'
#!/bin/sh
[ "$1 $2" = "repo clone" ] || exit 64
git clone -q --no-checkout "$3" "$4"
GH
cat >"$1/bin/cabal" <<'CABAL'
#!/bin/sh
case "$*" in
	"build exe:shellcheck")
		mkdir -p dist-newstyle
		printf '#!/bin/sh\necho "version: 1.2.3"\n' >dist-newstyle/shellcheck
		chmod +x dist-newstyle/shellcheck
		;;
	"list-bin exe:shellcheck") echo "$PWD/dist-newstyle/shellcheck" ;;
	*) exit 64 ;;
esac
CABAL
chmod +x "$1/bin/gh" "$1/bin/cabal"
"#;

const SOURCE: &str = "upstream-shellcheck";
const BINARY: &str = "shellcheck-oracle";
const METADATA: &str = "shellcheck-oracle.json";

struct Checkout(Scratch);

impl Checkout {
    fn new(name: &str) -> Self {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/oracle.sh");
        let checkout = Self(Scratch::new(&format!("oracle-script-{name}")));
        let made = checkout
            .command("bash")
            .args(["-c", SETUP, "setup"])
            .arg(checkout.path())
            .arg(script)
            .output()
            .expect("start bash");
        let said = String::from_utf8_lossy(&made.stderr);
        assert!(made.status.success(), "the setup needs git and jq: {said}");
        checkout
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    /// A checkout in which the script has built the oracle.
    fn built(name: &str) -> Self {
        let checkout = Self::new(name);
        checkout.accepts(&[]);
        checkout
    }

    fn command(&self, program: &str) -> Command {
        let path = std::env::var("PATH").expect("PATH");
        let mut command = Command::new(program);
        for variable in GIT_OF_A_HOOK {
            command.env_remove(variable);
        }
        command
            .env(
                "PATH",
                format!("{}:{path}", self.path().join("bin").display()),
            )
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        for role in ["AUTHOR", "COMMITTER"] {
            command
                .env(format!("GIT_{role}_NAME"), "Test")
                .env(format!("GIT_{role}_EMAIL"), "test@example.invalid");
        }
        command
    }

    fn cached(&self, name: &str) -> PathBuf {
        self.path().join(".cache").join(name)
    }

    /// The exit status of the script, and what it printed on both streams.
    fn run(&self, arguments: &[&str]) -> (Option<i32>, String) {
        let ran = self
            .command("bash")
            .arg(self.path().join("tools/oracle.sh"))
            .args(arguments)
            .output()
            .expect("start bash");
        let printed = [ran.stdout, ran.stderr].concat();
        (
            ran.status.code(),
            String::from_utf8_lossy(&printed).into_owned(),
        )
    }

    fn accepts(&self, arguments: &[&str]) -> String {
        let (status, printed) = self.run(arguments);
        assert_eq!(status, Some(0), "{arguments:?}: {printed}");
        printed
    }

    fn refuses(&self, arguments: &[&str], reason: &str) {
        let (status, printed) = self.run(arguments);
        assert_eq!(status, Some(1), "{arguments:?}: {printed}");
        assert!(printed.contains(reason), "{arguments:?}: {printed}");
    }

    /// The names in `.cache`, sorted.
    fn cache(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.path().join(".cache")).expect("read .cache");
        let mut names: Vec<String> = entries
            .map(|entry| entry.expect("an entry").file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

#[test]
fn a_build_leaves_the_source_the_binary_and_its_record_only() {
    let checkout = Checkout::new("build");
    checkout.accepts(&["--fetch-only"]);
    assert_eq!(checkout.cache(), [SOURCE]);

    let checkout = Checkout::built("first-build");
    assert_eq!(checkout.cache(), [BINARY, METADATA, SOURCE]);
    let printed = checkout.accepts(&["--verify-only"]);
    assert!(printed.contains("identity verified"), "{printed}");
    checkout.accepts(&[]);
    assert_eq!(checkout.cache(), [BINARY, METADATA, SOURCE]);
}

#[test]
fn a_run_that_fails_leaves_no_temporary_directory() {
    let checkout = Checkout::new("failed-fetch");
    std::fs::remove_dir_all(checkout.path().join("upstream")).expect("remove the repository");
    let (status, printed) = checkout.run(&[]);
    assert_ne!(status, Some(0), "{printed}");
    assert_eq!(checkout.cache(), [""; 0]);

    let checkout = Checkout::new("another-version");
    let pin = checkout.path().join("tools/oracle.json");
    let text = std::fs::read_to_string(&pin).expect("read the pin");
    std::fs::write(&pin, text.replace("1.2.3", "1.2.4")).expect("write the pin");
    checkout.refuses(&[], "version differs from the pin");
    assert_eq!(checkout.cache(), [SOURCE]);
}

#[test]
fn arguments_other_than_one_mode_are_refused_before_anything_is_fetched() {
    let checkout = Checkout::new("arguments");
    for arguments in [
        &["--bogus"][..],
        &["--fetch-only", "--bogus"],
        &["--fetch-only", "--verify-only"],
        &["--verify-only", "--fetch-only"],
        &["--verify-only", ""],
        &["", "--verify-only"],
        &[""],
    ] {
        checkout.refuses(arguments, "usage: tools/oracle.sh");
        assert!(!checkout.path().join(".cache").exists(), "{arguments:?}");
    }
}

#[test]
fn only_one_record_that_fits_the_binary_is_verified() {
    let checkout = Checkout::built("metadata");
    let metadata = checkout.cached(METADATA);
    let right = std::fs::read_to_string(&metadata).expect("read the record");
    let wrong = "{\"wrong\": true}\n";
    for text in [
        String::new(),
        wrong.to_string(),
        format!("{wrong}{right}"),
        format!("{right}{wrong}"),
        format!("{right}{right}"),
        format!("[{right}]"),
    ] {
        std::fs::write(&metadata, &text).expect("write the record");
        let (status, printed) = checkout.run(&["--verify-only"]);
        assert_eq!(status, Some(1), "{text}: {printed}");
        assert!(printed.contains("does not match"), "{text}: {printed}");
    }
    std::fs::remove_file(&metadata).expect("remove the record");
    checkout.refuses(&["--verify-only"], "does not match");
    std::fs::write(&metadata, right).expect("write the record");
    checkout.accepts(&["--verify-only"]);
}

#[test]
fn a_changed_or_missing_binary_is_not_verified() {
    let checkout = Checkout::built("binary");
    let binary = checkout.cached(BINARY);
    std::fs::write(&binary, "another\n").expect("write the binary");
    checkout.refuses(&["--verify-only"], "does not match");
    std::fs::remove_file(&binary).expect("remove the binary");
    checkout.refuses(&["--verify-only"], BINARY);
}

#[test]
fn a_source_that_is_not_the_pinned_one_is_refused_in_every_mode() {
    let checkout = Checkout::built("source");
    let source = checkout.cached(SOURCE);
    let git = |arguments: &[&str]| {
        let mut command = checkout.command("git");
        let status = command.arg("-C").arg(&source).args(arguments).status();
        assert!(status.expect("start git").success(), "{arguments:?}");
    };
    let refused = |reason: &str| {
        for arguments in [&[][..], &["--fetch-only"], &["--verify-only"]] {
            checkout.refuses(arguments, reason);
        }
    };
    let new = source.join("new.hs");
    std::fs::write(&new, "").expect("write a new file");
    refused("has local changes");
    std::fs::remove_file(&new).expect("remove the new file");
    std::fs::write(source.join("shellcheck.hs"), "main = fail\n").expect("change a file");
    refused("has local changes");
    git(&["commit", "-qam", "another revision"]);
    refused("has a different revision");
    git(&["checkout", "-q", "HEAD~1"]);
    checkout.accepts(&["--verify-only"]);
}

/// A hook of git, such as `pre-push`, can run these tests. Its variables name its own repository,
/// and the setup commits.
#[test]
fn a_run_from_a_git_hook_leaves_the_repository_of_the_hook_alone() {
    let hook = Checkout::new("hook");
    let repository = hook.path().join("upstream/.git");
    let head = || {
        let mut git = hook.command("git");
        git.arg("--git-dir").arg(&repository);
        git.args(["rev-parse", "HEAD"]).output().expect("start git")
    };
    let before = head();
    assert!(before.status.success(), "{before:?}");
    let another_test =
        "oracle_script::arguments_other_than_one_mode_are_refused_before_anything_is_fetched";
    let ran = Command::new(std::env::current_exe().expect("this test binary"))
        .args(["--exact", another_test])
        .env("GIT_DIR", &repository)
        .output()
        .expect("start this test binary");
    let printed = String::from_utf8_lossy(&ran.stdout);
    assert_eq!(head(), before, "{printed}");
    assert!(printed.contains("1 passed"), "{printed}");
}
