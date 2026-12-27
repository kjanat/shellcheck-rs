//! The conformance workflow: does a push to `master` that changes an input of its gates start it?
//!
//! A pull request always runs the workflow. A push runs it when it changes a path in the `paths`
//! list of the `push` trigger. A file that the job reads and the list leaves out can change on
//! `master` without a run, so the tests here hold the list to what the job reads.

use std::path::Path;

use crate::schemas;
use crate::validity;

const WORKFLOW: &str = ".github/workflows/rust.yml";

/// The `paths` of the `push` trigger, or `None` where every push to `master` starts the workflow.
///
/// The trigger is read in one form: `branches: [master]` or nothing, then `paths:` or nothing, with
/// one `- "pattern"` per line. Blank lines and comment lines are skipped. A trigger with anything
/// else in it, or a pattern that `matches` does not read, gives no path at all: a part of a list
/// can lack an exclusion. So does a workflow with a character that ends a line for some readers of
/// YAML and not for `str::lines`, because a comment then hides what they read behind it.
fn push_paths(workflow: &str) -> Option<Vec<String>> {
    let other_line_ends = ['\r', '\u{85}', '\u{2028}', '\u{2029}'];
    if workflow.replace("\r\n", "\n").contains(other_line_ends) {
        return Some(Vec::new());
    }
    // Only spaces and tabs are blank in YAML. A no-break space is text.
    let is_text = |line: &&str| {
        let text = line.trim_start_matches([' ', '\t']);
        !text.is_empty() && !text.starts_with('#')
    };
    // The next key of `on`, or of the workflow, ends the trigger. Another indentation does not.
    let is_next_key = |line: &str| {
        let key = line.strip_prefix("  ").unwrap_or(line);
        key.starts_with(|c: char| c.is_ascii_alphabetic())
    };
    let mut on = workflow
        .lines()
        .filter(is_text)
        .skip_while(|line| *line != "on:")
        .skip(1)
        .skip_while(|line| line.starts_with("  ") && *line != "  push:");
    if on.next() != Some("  push:") {
        return Some(Vec::new());
    }
    let mut trigger = on.take_while(|line| !is_next_key(line)).peekable();
    trigger.next_if_eq(&"    branches: [master]");
    if trigger.next()? != "    paths:" {
        return Some(Vec::new());
    }
    Some(
        trigger
            .map(pattern_of)
            .collect::<Option<_>>()
            .unwrap_or_default(),
    )
}

/// The pattern of one line of the list, in double quotes or in none, where a `*` at the start is
/// an alias of YAML.
fn pattern_of(line: &str) -> Option<String> {
    let item = line.strip_prefix("      - ")?;
    let quoted = item
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'));
    let pattern = quoted.or_else(|| (!item.starts_with('*')).then_some(item))?;
    let is_read = |c: char| c.is_ascii_alphanumeric() || "._/-*".contains(c);
    (!pattern.is_empty() && pattern.chars().all(is_read)).then(|| pattern.to_string())
}

/// Whether a path filter of GitHub Actions matches a path: `*` stops at a `/`, `**` does not, and
/// `**/` is any number of directories, none included. Every other character stands for itself.
fn matches(pattern: &str, path: &str) -> bool {
    let from = |start: usize| path.get(start..);
    if let Some(rest) = pattern.strip_prefix("**/") {
        return matches(rest, path)
            || path
                .match_indices('/')
                .any(|(slash, _)| from(slash + 1).is_some_and(|below| matches(rest, below)));
    }
    if let Some(rest) = pattern.strip_prefix("**") {
        return (0..=path.len()).any(|start| from(start).is_some_and(|tail| matches(rest, tail)));
    }
    if let Some(rest) = pattern.strip_prefix('*') {
        let name = path.find('/').unwrap_or(path.len());
        return (0..=name).any(|start| from(start).is_some_and(|tail| matches(rest, tail)));
    }
    let mut pattern_chars = pattern.chars();
    let mut path_chars = path.chars();
    match (pattern_chars.next(), path_chars.next()) {
        (None, None) => true,
        (Some(expected), Some(found)) if expected == found => {
            matches(pattern_chars.as_str(), path_chars.as_str())
        }
        _ => false,
    }
}

/// The files of the repository that the workflow names, in a step or in a cache key. What the job
/// fetches and builds is below `.cache`, and it is no file of the repository.
fn files_named(workflow: &str, root: &Path) -> Vec<String> {
    let is_part_of_a_path = |c: char| c.is_ascii_alphanumeric() || "._/-".contains(c);
    let mut named: Vec<String> = workflow
        .split(|c: char| !is_part_of_a_path(c))
        .filter(|name| !name.is_empty() && !name.starts_with(".cache/"))
        .filter(|name| root.join(name).is_file())
        .map(str::to_string)
        .collect();
    named.sort();
    named.dedup();
    named
}

/// The files in a directory of the repository, which has no directory of its own.
fn files_in(directory: &str, root: &Path) -> Vec<String> {
    std::fs::read_dir(root.join(directory))
        .expect("read the directory")
        .map(|entry| entry.expect("read the directory").file_name())
        .map(|name| format!("{directory}/{}", name.display()))
        .collect()
}

/// What `cargo test -p conformance` and the gates read from the repository, apart from the crates
/// themselves, and the settings of the job that formats and lints.
fn files_read(root: &Path) -> Vec<String> {
    let mut files = files_in(schemas::DIR, root);
    files.extend(files_in(validity::SPECS, root));
    let named = [
        WORKFLOW,
        "Cargo.lock",
        "Cargo.toml",
        ".cargo/config.toml",
        "crates/conformance/src/main.rs",
        "rust/conformance-corpus.json",
        "rust/snapshot.txt",
        "tools/oracle.json",
        validity::SOURCES,
        validity::MATRIX,
        validity::OUTCOMES,
        validity::REPORT,
        validity::RULES,
        "mise.toml",
        "clippy.toml",
        "kprint.toml",
        "rustfmt.toml",
        "tombi.toml",
    ];
    files.extend(named.map(str::to_string));
    files
}

#[test]
fn a_path_filter_matches_as_github_actions_reads_it() {
    for (pattern, path, expected) in [
        ("mise.toml", "mise.toml", true),
        ("mise.toml", "benchmarks/mise.toml", false),
        ("crates/**", "crates/conformance/src/main.rs", true),
        ("crates/**", "bindings/crates/a.rs", false),
        ("**/Cargo.*", "Cargo.lock", true),
        ("**/Cargo.*", "crates/conformance/Cargo.toml", true),
        ("**/Cargo.*", "crates/conformance/Cargo.toml/a", false),
        ("tools/oracle*", "tools/oracle.sh", true),
        ("tools/oracle*", "tools/real-scripts.sh", false),
        ("tools/*", "tools/below/a.sh", false),
        ("tools/**", "tools/below/a.sh", true),
        ("**.md", "docs/validity.md", true),
    ] {
        assert_eq!(matches(pattern, path), expected, "{pattern} on {path}");
    }
}

#[test]
fn the_paths_of_the_push_trigger_are_read_from_the_workflow() {
    let filtered = "on:\n  push:\n    branches: [master]\n    paths:\n      - \"a/**\"\n      - b\n  pull_request: null\n\njobs:\n  a:\n    paths:\n      - c\n";
    assert_eq!(
        push_paths(filtered),
        Some(vec!["a/**".to_string(), "b".to_string()])
    );
    let every_push =
        "on:\n  push:\n    branches: [master]\n  pull_request:\n    paths:\n      - c\n";
    assert_eq!(push_paths(every_push), None);
    for another_form in [
        "on:\n  push: { branches: [master], paths: [a] }\n",
        "on:\n  push:\n    paths: [a]\n",
        "on:\n  push:\n    paths-ignore:\n      - a\n",
        "on:\n  pull_request: null\n",
    ] {
        assert_eq!(push_paths(another_form), Some(Vec::new()), "{another_form}");
    }
}

#[test]
fn a_blank_line_or_a_comment_ends_neither_the_push_trigger_nor_its_list() {
    for between in ["", "  ", "# why", "  # why", "        # why"] {
        let workflow = format!(
            "on:\n{between}\n  push:\n{between}\n    branches: [master]\n{between}\n    paths:\n{between}\n      - a\n{between}\n      - b\n{between}\n  pull_request: null\n"
        );
        let expected = Some(vec!["a".to_string(), "b".to_string()]);
        assert_eq!(push_paths(&workflow), expected, "{between:?}");
        let with_crlf = workflow.replace('\n', "\r\n");
        assert_eq!(push_paths(&with_crlf), expected, "{between:?} with CRLF");
    }
}

/// A reader that takes one of these for a trigger without a filter, or that drops a part of the
/// list, such as an exclusion, would pass a workflow that some input does not start.
#[test]
fn a_push_trigger_in_a_form_that_is_not_read_gives_no_path() {
    for trigger in [
        "   paths:\n     - a\n",
        "      paths:\n        - a\n",
        "    \"paths\":\n      - a\n",
        "    paths: # why\n      - a\n",
        "    paths :\n      - a\n",
        "    branches: [\nmaster]\n    paths:\n      - a\n",
        "    branches:\n      - master\n    paths:\n      - a\n",
        "    branches: [main]\n",
        "    tags: [v1]\n",
        "    paths:\n    - a\n    - \"!a\"\n",
        "    paths:\n      - a\n      -   b\n",
        "    paths:\n      - a\n      -\tb\n",
        "    paths:\n      - a\n      -\n        b\n",
        "    paths:\n      - a\n        b\n",
        "    paths:\n      - a\n      - \n",
        "    paths:\n      - a\n    tags: [v1]\n",
        "    paths:\n      - a\n      - 'b'\n",
        "    paths:\n      - a\n      - \"b\" # why\n",
        "    paths:\n      - a\n      - b # why\n",
        "    paths:\n      - a\n      - \"\\x62\"\n",
        "    paths:\n      - a\n      - *b\n",
        "    paths:\n      - a\n      - \"!b\"\n",
        "    paths:\n      - a\n      - \"b?\"\n",
        "    paths:\n      - a\n      - \"b+\"\n",
        "    paths:\n      - a\n      - \"[bc]\"\n",
        // A no-break space is text in YAML, so this line goes on with the pattern above it.
        "    paths:\n      - a\n        \u{a0}\n",
        "    paths:\n      - a\n        \u{3000}\n",
        // Some readers of YAML end the comment at these characters, and read the exclusion.
        "    paths:\n      - a\n    # why\r      - \"!a\"\n",
        "    paths:\n      - a\n    # why\u{85}      - \"!a\"\n",
        "    paths:\n      - a\n    # why\u{2028}      - \"!a\"\n",
        "    paths:\n      - a\n    # why\u{2029}      - \"!a\"\n",
    ] {
        let workflow = format!("on:\n  push:\n{trigger}  pull_request: null\n");
        assert_eq!(push_paths(&workflow), Some(Vec::new()), "{workflow}");
    }
    // The trigger is a key of `on`. A job can have the same name.
    for on in [
        "\"on\":\n  push:\n    paths: [a]\n",
        "on:\n  \"push\":\n    paths: [a]\n",
    ] {
        let workflow = format!("{on}jobs:\n  push:\n    runs-on: ubuntu-latest\n");
        assert_eq!(push_paths(&workflow), Some(Vec::new()), "{workflow}");
    }
}

/// A name that stands for the files of a directory would let a filter pass that starts no run for
/// any of them.
#[test]
fn the_files_that_the_gates_read_are_files_of_the_repository() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = files_read(&root);
    for file in &read {
        assert!(root.join(file).is_file(), "{file} is no file");
    }
    for file in [
        "schemas/json1-output.schema.json",
        "validity/specs/SC2086.toml",
    ] {
        assert!(read.iter().any(|name| name == file), "{file} in {read:?}");
    }
}

#[test]
fn a_push_that_changes_what_the_gates_read_starts_the_workflow() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let workflow = std::fs::read_to_string(root.join(WORKFLOW)).expect("read the workflow");
    let Some(paths) = push_paths(&workflow) else {
        return;
    };
    assert!(
        !paths.is_empty(),
        "the push trigger of {WORKFLOW} has no `paths` in the form that `push_paths` reads"
    );
    let named = files_named(&workflow, &root);
    for script in ["tools/oracle.sh", "tools/real-scripts.sh"] {
        assert!(
            named.iter().any(|name| name == script),
            "{script} in {named:?}"
        );
    }
    let left_out: Vec<String> = named
        .into_iter()
        .chain(files_read(&root))
        .filter(|file| !paths.iter().any(|pattern| matches(pattern, file)))
        .collect();
    assert!(
        left_out.is_empty(),
        "a push to master that changes only {left_out:?} starts no run of {WORKFLOW}"
    );
}

#[test]
fn a_push_that_changes_only_a_workflow_starts_the_job_that_lints_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let workflow = std::fs::read_to_string(root.join(WORKFLOW)).expect("read the workflow");
    let Some(paths) = push_paths(&workflow) else {
        return;
    };
    let left_out: Vec<String> = std::fs::read_dir(root.join(".github/workflows"))
        .expect("read the workflows")
        .map(|entry| entry.expect("read the workflows").file_name())
        .map(|name| format!(".github/workflows/{}", name.display()))
        .chain([".github/actionlint.yaml".to_string()])
        .filter(|file| !paths.iter().any(|pattern| matches(pattern, file)))
        .collect();
    assert!(
        left_out.is_empty(),
        "a push to master that changes only {left_out:?} starts no run of {WORKFLOW}"
    );
}
