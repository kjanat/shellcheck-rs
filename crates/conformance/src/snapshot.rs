//! Characterization testing: freeze what the port *does*, so a refactor that
//! changes it says so.
//!
//! `gate` and `fuzz` ask whether the port agrees with the oracle. During a
//! refactor that is the wrong question: the port differs from the oracle on
//! purpose in places (`PARITY-NOTES.md`), so "still diverges the same way" is
//! success and a comparison against the oracle cannot express it. The question
//! a refactor needs answered is narrower and stricter: *did any observable
//! behaviour change at all?*
//!
//! So this records the port's own answer for every input in a fixed corpus, and
//! fails on any difference. It needs no oracle, runs in seconds, and covers the
//! divergences too -- which is exactly where an oracle-based check is blind.
//!
//! The file is line-per-input and sorted, so `git diff` on it reads as a list of
//! behaviour changes: the codes are spelled out next to the payload hash that
//! actually decides the comparison.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use rshellcheck_core::Dialect;

use crate::Args;
use crate::port_keys;

/// The corpus a snapshot covers, as (label, script) pairs.
///
/// Two sources, for two different kinds of coverage: every upstream property
/// script (what the checks are *for*), and a deterministic slice of the
/// generator (the parse-recovery paths no property reaches). The default
/// property inputs are frozen in rust/conformance-corpus.json; --repo can
/// explicitly select an upstream checkout instead.
fn corpus_for(args: &Args) -> Result<Vec<(String, String)>, String> {
    let src = std::path::Path::new(&args.repo).join("src/ShellCheck");
    let coverage = crate::corpus::coverage(&src)?;
    let mut out: Vec<(String, String)> = coverage
        .entries
        .iter()
        .map(|e| (e.id.clone(), e.script.clone()))
        .collect();
    let seeds: Vec<String> = out.iter().map(|(_, s)| s.clone()).collect();
    for (i, s) in crate::fuzz::sample_scripts(&seeds, args.fuzzing.seed, args.fuzzing.iterations)
        .into_iter()
        .enumerate()
    {
        out.push((format!("gen/{}/{i:05}", args.fuzzing.seed), s));
    }
    Ok(out)
}

/// FNV-1a of a string. Not a digest, just a compact identity for a payload.
fn fnv(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// One input's recorded behaviour: the exact payload hash, and a readable
/// summary of it so a diff of the file is worth reading.
struct Entry {
    payload: String,
    summary: String,
}

/// Run the port over every dialect it can be asked for, so a change that only
/// shows in one of them cannot hide.
fn dialects() -> impl Iterator<Item = Option<&'static str>> {
    std::iter::once(None).chain(Dialect::ALL.iter().map(|d| Some(d.name())))
}

fn record(script: &str) -> Result<Entry, String> {
    let mut payload = String::new();
    let mut messages = String::new();
    let mut codes: Vec<String> = Vec::new();
    for shell in dialects() {
        let keys = port_keys(script, "-", shell)?;
        let _ = write!(payload, "[{}]", shell.unwrap_or("-"));
        for k in &keys {
            // Everything a user can observe, in the order they see it.
            let _ = write!(
                payload,
                "{}:{}:{}:{}:{}:{}:{}:{:?};",
                k.code, k.level, k.line, k.column, k.end_line, k.end_column, k.message, k.fix
            );
            messages.push_str(&k.message);
            // The summary carries code and span, so the common changes (a check
            // that stops firing, a span that moves) are legible in the diff
            // rather than only in the hash.
            codes.push(format!("{}@{}:{}", k.code, k.line, k.column));
        }
    }
    codes.sort_unstable();
    codes.dedup();
    Ok(Entry {
        payload: fnv(&payload),
        // A message-only change would otherwise move nothing but the payload
        // hash, so its own short hash rides along.
        summary: format!("{} msg:{}", codes.join(","), &fnv(&messages)[..8]),
    })
}

/// Every corpus input under the key its snapshot line carries.
pub fn inputs(args: &Args) -> Result<Vec<(String, String)>, String> {
    Ok(corpus_for(args)?
        .into_iter()
        // The script is part of the key: an input that changed is a different
        // input, reported as added/removed rather than as a behaviour change.
        .map(|(label, script)| (format!("{label} {}", fnv(&script)), script))
        .collect())
}

fn build(args: &Args) -> Result<BTreeMap<String, Entry>, String> {
    let mut map = BTreeMap::new();
    for (key, script) in inputs(args)? {
        map.insert(key, record(&script)?);
    }
    Ok(map)
}

fn path(args: &Args) -> std::path::PathBuf {
    std::path::Path::new(&args.repo).join("rust/snapshot.txt")
}

fn serialize(map: &BTreeMap<String, Entry>) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "# Behaviour of the Rust port, frozen. Regenerate: conformance snapshot --write"
    );
    let _ = writeln!(
        s,
        "# <property-or-generated id> <input hash> <output hash> <codes seen, any dialect>"
    );
    for (k, e) in map {
        let _ = writeln!(s, "{k} {} {}", e.payload, e.summary);
    }
    s
}

fn parse(text: &str) -> BTreeMap<String, (String, String)> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        // `<id> <input hash> <output hash> <summary...>`: split from the left,
        // because the summary itself contains spaces.
        let mut it = line.splitn(4, ' ');
        let id = it.next().unwrap_or("");
        let input = it.next().unwrap_or("");
        let payload = it.next().unwrap_or("").to_string();
        let summary = it.next().unwrap_or("").to_string();
        map.insert(format!("{id} {input}"), (payload, summary));
    }
    map
}

/// Write or check the snapshot. `--write` re-freezes; otherwise any difference
/// is an error, with the changed entries spelled out.
///
/// An input the file does not pin, or a line for an input the corpus does not
/// have, is a difference too. The corpus is frozen in the repository, so
/// neither is expected, and an input without a line is not checked at all.
pub fn run(args: &Args) -> Result<bool, String> {
    if let Some(path) = &args.snapshot.findings {
        return crate::delta::write(args, path).map(|()| true);
    }
    if let Some(path) = &args.snapshot.explain {
        print!("{}", crate::delta::explain_since(args, path)?);
        return Ok(true);
    }
    let current = build(args)?;
    let file = path(args);
    if args.snapshot.write {
        std::fs::write(&file, serialize(&current))
            .map_err(|e| format!("{}: {e}", file.display()))?;
        println!(
            "snapshot: wrote {} entries to {}",
            current.len(),
            file.display()
        );
        return Ok(true);
    }
    let text = std::fs::read_to_string(&file).map_err(|e| {
        format!(
            "{}: {e}\n  Create it first: conformance snapshot --write",
            file.display()
        )
    })?;
    let previous = parse(&text);

    let mut changed: Vec<(&String, &str, &str)> = Vec::new();
    let mut added: Vec<&String> = Vec::new();
    for (k, e) in &current {
        match previous.get(k) {
            None => added.push(k),
            Some((payload, summary)) => {
                if *payload != e.payload {
                    changed.push((k, summary, &e.summary));
                }
            }
        }
    }
    let removed: Vec<&String> = previous
        .keys()
        .filter(|k| !current.contains_key(*k))
        .collect();

    if !args.quiet {
        for (k, was, now) in changed.iter().take(args.fuzzing.max_findings) {
            println!("CHANGED {k}");
            println!("  was: {was}");
            println!("  now: {now}");
        }
        if changed.len() > args.fuzzing.max_findings {
            println!("... and {} more", changed.len() - args.fuzzing.max_findings);
        }
        for k in added.iter().take(5) {
            println!("ADDED   {k}");
        }
        for k in removed.iter().take(5) {
            println!("REMOVED {k}");
        }
    }
    println!(
        "snapshot: {} entries, {} changed, {} added, {} removed",
        current.len(),
        changed.len(),
        added.len(),
        removed.len()
    );
    if !added.is_empty() || !removed.is_empty() {
        println!(
            "  (an added entry is an input the snapshot does not pin, a removed \
             one a line for an input the corpus does not have: re-freeze with \
             --write when the corpus was meant to move)"
        );
        // `ITERATIONS` and `SEED` left over from a fuzz run move the generated
        // inputs, and the file is frozen with the defaults.
        println!(
            "  (the generated inputs are those of --iterations {} and --seed {}, \
             which ITERATIONS and SEED in the environment set too)",
            args.fuzzing.iterations, args.fuzzing.seed
        );
    }
    Ok(changed.is_empty() && added.is_empty() && removed.is_empty())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use clap::Parser as _;
    use rshellcheck_core::Dialect;

    use crate::Args;
    use crate::CommentKey;
    use crate::deviations::depends_on_the_shell;
    use crate::deviations::worded_for;
    use crate::oracle::testing::Scratch;
    use crate::port_keys;

    /// A corpus of two scripts and no generated ones, frozen below `scratch`.
    fn two_script_corpus(scratch: &Scratch) -> Args {
        let entry = |id: &str, script: &str| crate::corpus::Entry {
            id: id.to_string(),
            file: "X.hs".to_string(),
            line: 1,
            path: "src/ShellCheck/X.hs".to_string(),
            helper: "verify".to_string(),
            script: script.to_string(),
            enable: None,
        };
        let corpus = crate::corpus::Coverage {
            entries: vec![entry("prop_a", "echo $a"), entry("prop_b", "echo \"$b\"")],
            skipped: Vec::new(),
        };
        std::fs::create_dir_all(scratch.path().join("rust")).unwrap();
        std::fs::write(
            scratch.path().join("rust/conformance-corpus.json"),
            serde_json::to_string(&corpus).unwrap(),
        )
        .unwrap();
        Args::try_parse_from([
            "conformance",
            "snapshot",
            "--quiet",
            "--iterations",
            "0",
            "--repo",
            &scratch.path().to_string_lossy(),
        ])
        .unwrap()
    }

    fn freeze(args: &mut Args) -> String {
        args.snapshot.write = true;
        assert_eq!(super::run(args), Ok(true));
        args.snapshot.write = false;
        std::fs::read_to_string(super::path(args)).unwrap()
    }

    #[test]
    fn an_input_the_snapshot_does_not_pin_fails_the_check() {
        let scratch = Scratch::new("snapshot-unpinned");
        let mut args = two_script_corpus(&scratch);
        let frozen = freeze(&mut args);
        assert_eq!(super::run(&args), Ok(true));

        let without_a: String = frozen
            .split_inclusive('\n')
            .filter(|line| !line.starts_with("prop_a "))
            .collect();
        assert_ne!(without_a, frozen);
        std::fs::write(super::path(&args), without_a).unwrap();
        assert_eq!(super::run(&args), Ok(false));

        std::fs::write(super::path(&args), "").unwrap();
        assert_eq!(super::run(&args), Ok(false));
    }

    #[test]
    fn a_line_for_an_input_the_corpus_does_not_have_fails_the_check() {
        let scratch = Scratch::new("snapshot-stale-line");
        let mut args = two_script_corpus(&scratch);
        let frozen = freeze(&mut args);
        let line_b = frozen
            .lines()
            .find(|line| line.starts_with("prop_b "))
            .unwrap();
        let with_c = format!("{frozen}{}\n", line_b.replacen("prop_b ", "prop_c ", 1));
        std::fs::write(super::path(&args), with_c).unwrap();
        assert_eq!(super::run(&args), Ok(false));
    }

    fn frozen_corpus() -> Vec<String> {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/ShellCheck");
        let seeds: Vec<String> = crate::corpus::coverage(&src)
            .unwrap()
            .entries
            .into_iter()
            .map(|e| e.script)
            .collect();
        let mut scripts = seeds.clone();
        scripts.extend(crate::fuzz::sample_scripts(&seeds, 0, 2000));
        scripts
    }

    #[test]
    fn corpus_scripts_naming_an_added_dialect_lose_only_the_codes_the_table_drops() {
        let fails_to_return =
            |script: &str| crate::deviations::with_false_for_return(script, "-", None).is_some();
        let mut scripts_losing = 0;
        let mut scripts_that_go_on = 0;
        let mut scripts_naming_the_shell = 0;
        // What the shell takes and its floor does not.
        let mut the_shell_has = BTreeSet::new();
        for script in frozen_corpus() {
            let Some(root) =
                rshellcheck_core::script::parser::parse_script_with("-", &script, false, None).root
            else {
                continue;
            };
            let Some(dialect) = rshellcheck_core::script::which_shell::named_dialect(&root)
                .filter(|d| d.is_added())
            else {
                continue;
            };
            let checked = port_keys(&script, "-", None).unwrap();
            let floor =
                port_keys(&script, "-", Some(Dialect::from(dialect.floor()).name())).unwrap();
            let policy = rshellcheck_core::report::codes_per_shell::Policy::of(dialect, &root);
            let kept: Vec<_> = floor
                .iter()
                // SC9003 is about bash itself, and the dialect is another shell.
                .filter(|k| k.code != 9003 && policy.includes(k.code))
                .cloned()
                .collect();
            // Bash alone goes on after a `return` that fails.
            let is_reached_in_bash =
                |k: &&CommentKey| k.code == 2317 && !floor.contains(k) && fails_to_return(&script);
            let (reached, checked): (Vec<_>, Vec<_>) = checked.iter().partition(is_reached_in_bash);
            scripts_that_go_on += usize::from(!reached.is_empty());
            // What a shell has not, each shell answers for itself. The finding is the one for `sh`,
            // which has the least, with the name of the shell.
            let is_by_shell = |k: &&CommentKey| depends_on_the_shell(k.code);
            let (by_shell, checked): (Vec<_>, Vec<_>) = checked.into_iter().partition(is_by_shell);
            let for_sh = port_keys(&script, "-", Some("sh")).unwrap();
            let for_sh: Vec<_> = for_sh.iter().map(|k| worded_for(dialect, k)).collect();
            for k in &by_shell {
                assert!(for_sh.contains(k), "{script:?}: {k:?}");
            }
            scripts_naming_the_shell += usize::from(!by_shell.is_empty());
            let (of_the_floor, kept_apart): (Vec<_>, Vec<_>) = kept.iter().partition(is_by_shell);
            assert_eq!(checked, kept_apart, "{script:?}");
            for k in of_the_floor {
                if !by_shell.contains(&&worded_for(dialect, k)) {
                    the_shell_has.insert((dialect.name(), k.code));
                }
            }
            if floor.len() > kept.len() {
                scripts_losing += 1;
            }
        }
        assert!(scripts_losing > 0);
        assert!(scripts_that_go_on > 0);
        assert!(scripts_naming_the_shell > 0);
        assert_eq!(the_shell_has, BTreeSet::from([("zsh", 2168)]));
    }
}
