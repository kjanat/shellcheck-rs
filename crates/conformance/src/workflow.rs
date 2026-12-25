//! The conformance workflow: does a push to `master` that changes an input of its gates start it?
//!
//! A pull request always runs the workflow. A push runs it when it changes a path in the `paths`
//! list of the `push` trigger. A file that the job reads and the list leaves out can change on
//! `master` without a run, so the tests here hold the list to what the job reads.

use std::path::Path;

use crate::schemas;
use crate::validity;

const WORKFLOW: &str = ".github/workflows/rust.yml";

/// The `paths` of the `push` trigger, one `- "pattern"` per line. `None` without the list, where
/// every push starts the workflow. A trigger or a list in another form gives no path, and so does
/// `paths-ignore`.
fn push_paths(workflow: &str) -> Option<Vec<String>> {
    let mut trigger = workflow
        .lines()
        .skip_while(|line| !line.starts_with("  push:"));
    if trigger.next() != Some("  push:") {
        return Some(Vec::new());
    }
    let mut keys = trigger
        .take_while(|line| line.starts_with("    "))
        .skip_while(|line| !line.starts_with("    paths"));
    if keys.next()? != "    paths:" {
        return Some(Vec::new());
    }
    Some(
        keys.map_while(|line| line.strip_prefix("      - "))
            .map(|pattern| pattern.trim_matches('"').to_string())
            .collect(),
    )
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

/// What `cargo test -p conformance` and the gates read from the repository, apart from the crates
/// themselves, and the settings of the job that formats and lints: a file, or one file below a
/// directory.
fn files_read() -> Vec<String> {
    let below = |directory: &str| format!("{directory}/a-file");
    vec![
        WORKFLOW.to_string(),
        "Cargo.lock".to_string(),
        "Cargo.toml".to_string(),
        ".cargo/config.toml".to_string(),
        "crates/conformance/src/main.rs".to_string(),
        "rust/conformance-corpus.json".to_string(),
        "rust/snapshot.txt".to_string(),
        "tools/oracle.json".to_string(),
        below(schemas::DIR),
        validity::SOURCES.to_string(),
        validity::MATRIX.to_string(),
        validity::OUTCOMES.to_string(),
        validity::REPORT.to_string(),
        validity::RULES.to_string(),
        below(validity::SPECS),
        "clippy.toml".to_string(),
        "kprint.toml".to_string(),
        "rustfmt.toml".to_string(),
        "tombi.toml".to_string(),
    ]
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
fn a_push_that_changes_what_the_gates_read_starts_the_workflow() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let workflow = std::fs::read_to_string(root.join(WORKFLOW)).expect("read the workflow");
    let Some(paths) = push_paths(&workflow) else {
        return;
    };
    assert!(!paths.is_empty(), "no path read from the push trigger");
    for pattern in &paths {
        assert!(
            !pattern.contains(['!', '?', '+', '[']),
            "`matches` does not read {pattern}"
        );
    }
    let named = files_named(&workflow, &root);
    for script in ["tools/oracle.sh", "tools/real-scripts.sh"] {
        assert!(
            named.iter().any(|name| name == script),
            "{script} in {named:?}"
        );
    }
    let left_out: Vec<String> = named
        .into_iter()
        .chain(files_read())
        .filter(|file| !paths.iter().any(|pattern| matches(pattern, file)))
        .collect();
    assert!(
        left_out.is_empty(),
        "a push to master that changes only {left_out:?} starts no run of {WORKFLOW}"
    );
}
