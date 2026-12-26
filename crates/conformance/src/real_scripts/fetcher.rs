//! Tests of `tools/real-scripts.sh`, which fetches the repositories and undoes each change in them.
//!
//! Each test runs a copy of the script in a scratch directory. The copy has one pin, for a
//! repository that the test makes, and it fetches from there and not from GitHub.

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Output;

use super::Pinned;
use super::pins;
use super::tests::checkout;
use super::tests::run_git;
use crate::oracle::testing::Scratch;

/// The copy of the script, its one repository `a/b` with the revision `pin`, and the checkout that
/// the script leaves.
struct Fetcher {
    scratch: Scratch,
    origin: PathBuf,
    pin: String,
    source: PathBuf,
}

impl Fetcher {
    fn new(test: &str) -> Self {
        let scratch = Scratch::new(&format!("fetcher-{test}"));
        let origin = scratch.path().join("origin/a/b.git");
        let pin = checkout(&origin);
        let script = include_str!("../../../../tools/real-scripts.sh");
        let (start, rest) = script.split_once("revisions=(\n").expect("the pins");
        let (_, end) = rest.split_once("\n)\n").expect("the end of the pins");
        let script = format!("{start}revisions=(\n[\"a/b\"]={pin}\n)\n{end}");
        let tools = scratch.path().join("repo/tools");
        std::fs::create_dir_all(&tools).expect("create a directory");
        std::fs::write(tools.join("real-scripts.sh"), script).expect("write the script");
        let source = scratch.path().join("repo/.cache/real-scripts/a/b");
        Self {
            scratch,
            origin,
            pin,
            source,
        }
    }

    /// Run the script with these git settings of the user.
    fn run_with(&self, settings: &[(&str, &str)]) -> Output {
        let from = format!("url.file://{}/origin/.insteadOf", self.path("").display());
        let mut command = Command::new("bash");
        command
            .arg(self.path("repo/tools/real-scripts.sh"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_COUNT", (settings.len() + 1).to_string());
        let github = (from.as_str(), "https://github.com/");
        for (index, (name, value)) in settings.iter().chain([&github]).enumerate() {
            command.env(format!("GIT_CONFIG_KEY_{index}"), name);
            command.env(format!("GIT_CONFIG_VALUE_{index}"), value);
        }
        command.output().expect("run the script")
    }

    fn path(&self, name: &str) -> PathBuf {
        self.scratch.path().join(name)
    }

    /// The script ends well, and the comparison accepts what it left: the text of the revision.
    fn accepts(&self, settings: &[(&str, &str)]) {
        let output = self.run_with(settings);
        assert!(output.status.success(), "{settings:?}: {output:?}");
        let scripts = [self.source.join("x.sh")];
        let text = std::fs::read(&scripts[0]).expect("read the script");
        assert_eq!(text, b"echo x\n", "{settings:?}");
        let pinned: [Pinned<'_>; 1] = [("a/b", &self.pin, 1)];
        assert_eq!(
            pins(&pinned, &self.path("repo/.cache/real-scripts"), &scripts),
            Ok(vec!["  a/b: 1 scripts, as pinned".to_string()]),
            "{settings:?}"
        );
    }

    /// The script stops with a message that names the checkout and holds `reason`.
    fn refuses(&self, reason: &str) {
        let output = self.run_with(&[]);
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{said}");
        assert!(said.contains(reason), "{said}");
        let advice = format!("; remove {}\n", self.source.display());
        assert!(said.ends_with(&advice), "{said}");
    }
}

/// Work that no revision holds, in `directory`: an added file and a change to `x.sh`.
fn put_work_in(directory: &Path) {
    std::fs::create_dir_all(directory).expect("create a directory");
    for name in ["precious.txt", "x.sh"] {
        std::fs::write(directory.join(name), "keep me\n").expect("write a file");
    }
}

fn has_work_in(directory: &Path) -> bool {
    ["precious.txt", "x.sh"]
        .iter()
        .all(|name| std::fs::read(directory.join(name)).is_ok_and(|text| text == b"keep me\n"))
}

#[test]
fn the_script_fetches_a_repository_and_undoes_each_change_in_it() {
    let fetcher = Fetcher::new("again");
    fetcher.accepts(&[]);
    // A second run undoes what changed, whatever the index says about the file.
    for mark in ["--skip-worktree", "--assume-unchanged"] {
        run_git(&fetcher.source, &["update-index", mark, "x.sh"]);
        put_work_in(&fetcher.source);
        fetcher.accepts(&[]);
        assert!(!fetcher.source.join("precious.txt").exists(), "{mark}");
    }
    // An unfinished first run left no revision.
    std::fs::remove_file(fetcher.source.join(".git/HEAD")).expect("remove the revision");
    fetcher.accepts(&[]);
}

/// The settings of the user and the attributes in the repository can make git write another text
/// than the revision has.
#[test]
fn the_script_leaves_the_bytes_of_the_revision() {
    let crlf = [("core.autocrlf", "true")];
    let fetcher = Fetcher::new("bytes");
    fetcher.accepts(&crlf);
    fetcher.accepts(&[("core.ignoreStat", "true")]);

    // A checkout of an older version of the script, with the other text in the work tree already.
    std::fs::remove_file(fetcher.source.join(".git/info/attributes")).expect("remove a file");
    std::fs::remove_file(fetcher.source.join(".git/index")).expect("remove the index");
    let reset = ["-c", "core.autocrlf=true", "reset", "--quiet", "--hard"];
    run_git(&fetcher.source, &reset);
    let text = std::fs::read(fetcher.source.join("x.sh")).expect("read the script");
    assert_eq!(text, b"echo x\r\n");
    fetcher.accepts(&crlf);
    fetcher.accepts(&[]);
}

#[test]
fn attributes_in_the_repository_do_not_change_the_bytes() {
    let mut fetcher = Fetcher::new("attributes");
    let origin = &fetcher.origin;
    std::fs::write(origin.join(".gitattributes"), "*.sh text eol=crlf\n").expect("write a file");
    run_git(origin, &["add", ".gitattributes"]);
    run_git(origin, &["commit", "--quiet", "--message", "attributes"]);
    let head = std::fs::read_to_string(origin.join(".git/HEAD")).expect("a revision");
    let script = fetcher.path("repo/tools/real-scripts.sh");
    let text = std::fs::read_to_string(&script).expect("read the script");
    std::fs::write(&script, text.replace(&fetcher.pin, head.trim())).expect("move the pin");
    fetcher.pin = head.trim().to_string();
    fetcher.accepts(&[]);
}

/// `git reset --hard` and `git clean` work on the directory that the settings name.
#[test]
fn a_checkout_whose_work_tree_is_another_directory_is_refused() {
    let fetcher = Fetcher::new("worktree");
    fetcher.accepts(&[]);
    let elsewhere = fetcher.path("elsewhere");
    put_work_in(&elsewhere);
    let name = elsewhere.display().to_string();
    run_git(&fetcher.source, &["config", "core.worktree", &name]);
    fetcher.refuses("the work tree of ");
    assert!(has_work_in(&elsewhere));

    // Also for a revision that it still has to fetch.
    run_git(&fetcher.source, &["update-ref", "--no-deref", "-d", "HEAD"]);
    fetcher.refuses("the work tree of ");
    assert!(has_work_in(&elsewhere));

    // The setting can stand in the file for one work tree as well.
    let git = |arguments: &[&str]| run_git(&fetcher.source, arguments);
    git(&["config", "--unset", "core.worktree"]);
    git(&["config", "extensions.worktreeConfig", "true"]);
    git(&["config", "--worktree", "core.worktree", &name]);
    fetcher.refuses("the work tree of ");
    assert!(has_work_in(&elsewhere));
    git(&["config", "--worktree", "--unset", "core.worktree"]);
    fetcher.accepts(&[]);
}

/// The comparison reads the revision in `.git/HEAD`, so it refuses such a checkout too.
#[test]
fn a_checkout_whose_git_directory_is_elsewhere_is_refused() {
    let fetcher = Fetcher::new("linked");
    let (origin, source) = (&fetcher.origin, &fetcher.source);
    let name = source.display().to_string();
    std::fs::create_dir_all(source.parent().expect("an owner")).expect("create a directory");
    run_git(origin, &["worktree", "add", "--quiet", "--detach", &name]);
    assert!(source.join(".git").is_file());
    put_work_in(source);
    fetcher.refuses("/.git is no directory of this checkout");
    assert!(has_work_in(source));

    // A link to the directory of another repository.
    std::fs::remove_file(source.join(".git")).expect("remove the file");
    std::os::unix::fs::symlink(origin.join(".git"), source.join(".git")).expect("link it");
    fetcher.refuses("/.git is no directory of this checkout");
    assert!(has_work_in(source));

    // A directory whose parts are links to that of another repository.
    std::fs::remove_file(source.join(".git")).expect("remove the link");
    std::fs::create_dir(source.join(".git")).expect("create a directory");
    for part in ["config", "HEAD", "info", "objects", "refs"] {
        let part = Path::new(".git").join(part);
        std::os::unix::fs::symlink(origin.join(&part), source.join(&part)).expect("link it");
    }
    fetcher.refuses("/.git/info is no directory of this checkout");
    assert!(has_work_in(source));
}
