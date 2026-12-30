//! What the tests of several classes share.

use super::CARRIAGE_RETURN;
use super::classes::CLASSES;
use super::classes::Deviation;
use super::codes;
use super::sanctioned;
use crate::CommentKey;
use crate::oracle::Oracle;

pub fn ids(deviations: &[&Deviation]) -> Vec<&'static str> {
    deviations.iter().map(|d| d.id).collect()
}

pub fn key(code: i64) -> CommentKey {
    CommentKey {
        line: 1,
        column: 1,
        end_line: 1,
        end_column: 1,
        level: "error".to_string(),
        code,
        message: String::new(),
        fix: None,
    }
}

/// The json1 comment of `key`, for the file `@FILE@`.
#[cfg(unix)]
pub fn json1(key: &CommentKey) -> serde_json::Value {
    let replacement = |r: &crate::ReplacementKey| {
        serde_json::json!({
            "line": r.line,
            "endLine": r.end_line,
            "column": r.column,
            "endColumn": r.end_column,
            "insertionPoint": r.insertion_point,
            "precedence": r.precedence,
            "replacement": r.replacement,
        })
    };
    let fix = key.fix.as_ref().map(|replacements| {
        let replacements: Vec<_> = replacements.iter().map(replacement).collect();
        serde_json::json!({ "replacements": replacements })
    });
    serde_json::json!({
        "file": "@FILE@",
        "line": key.line,
        "endLine": key.end_line,
        "column": key.column,
        "endColumn": key.end_column,
        "level": key.level,
        "code": key.code,
        "message": key.message,
        "fix": fix,
    })
}

/// The part of a fake oracle's body that gives these findings for the script itself, where
/// `--shell` is there as it is here.
#[cfg(unix)]
pub fn on_itself(
    scratch: &crate::oracle::testing::Scratch,
    (script, shell): (&str, Option<&str>),
    oracle: &[CommentKey],
) -> String {
    let itself = scratch.path().join("itself");
    std::fs::write(&itself, script).expect("write the script");
    let comments: Vec<_> = oracle.iter().map(json1).collect();
    let report = serde_json::json!({ "comments": comments });
    format!(
        "for file; do :; done\ncase $* in *--shell=*) named=true ;; *) named=false ;; esac\n\
         if [ $named = {} ] && cmp -s \"$file\" '{}'; then\n\
         sed \"s|@FILE@|$file|g\" <<'JSON'\n{report}\nJSON\nexit {}\nfi\n",
        shell.is_some(),
        itself.display(),
        i32::from(!oracle.is_empty())
    )
}

/// A stand-in for the oracle. It answers a script that holds `text` with `keys`, and ends
/// with 2 where `fails`, else as ShellCheck ends. It finds nothing in any other script.
#[cfg(unix)]
pub fn answering(
    scratch: &crate::oracle::testing::Scratch,
    itself: &str,
    answers: &[(&str, &[CommentKey], bool)],
) -> Oracle {
    let answer = |(text, keys, fails): &(&str, &[CommentKey], bool)| {
        let comments: Vec<_> = keys.iter().map(json1).collect();
        let report = serde_json::json!({ "comments": comments });
        let status = if *fails {
            2
        } else {
            i32::from(!keys.is_empty())
        };
        format!(
            "if grep -qF -e '{text}' \"$file\"; then\nsed \"s|@FILE@|$file|g\" <<'JSON'\n\
             {report}\nJSON\nexit {status}\nfi\n"
        )
    };
    let answers: Vec<_> = answers.iter().map(answer).collect();
    let body = format!(
        "{itself}for file; do :; done\n{}echo '{{\"comments\":[]}}'",
        answers.concat()
    );
    crate::oracle::testing::fake_oracle(scratch.path(), &body)
}

/// The classes for a difference, where the oracle's answer to each probe is one of `answers`.
#[cfg(unix)]
pub fn sanctions_with_answers(
    test: &str,
    (script, filename, shell): (&str, &str, Option<&str>),
    port: &[CommentKey],
    oracle: &[CommentKey],
    answers: &[(&str, &[CommentKey], bool)],
) -> Vec<&'static str> {
    let scratch = crate::oracle::testing::Scratch::new(test);
    let itself = on_itself(&scratch, (script, shell), oracle);
    let runner = answering(&scratch, &itself, answers);
    ids(&sanctioned(
        script,
        filename,
        shell,
        port,
        oracle,
        Some(&runner),
    ))
}

pub const SC2064: &str =
    "Use single quotes, otherwise this expands now rather than when signalled.";

pub const STABLE_TRAP: &str = "ENGINE=podman; trap \"$ENGINE rm -f x\" EXIT\n";

pub fn sc2064(column: i64, end_column: i64) -> CommentKey {
    CommentKey {
        column,
        end_column,
        level: "warning".to_string(),
        message: SC2064.to_string(),
        ..key(2064)
    }
}

pub const CLEANUP_TRAP: &str = "trap 'cleanup' INT\n";

pub fn without(excluded: &[&Deviation]) -> Vec<&'static Deviation> {
    CLASSES
        .iter()
        .copied()
        .filter(|c| excluded.iter().all(|e| e.id != c.id))
        .collect()
}

/// The port's and the oracle's findings, and the classes for a changed pair of them.
pub fn assert_only_the_exact_findings_are_sanctioned(runner: &Oracle, shell: &str, script: &str) {
    let port = crate::port_keys(script, "-", Some(shell)).expect("port");
    let (comments, _) = runner.check_one(script, Some(shell)).expect("oracle runs");
    let oracle = crate::oracle_keys(&comments);
    assert_ne!(port, oracle, "{shell}: {script}");
    assert!(!codes(&port).contains(&1072), "{shell}: {script}");
    let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
        ids(&sanctioned(script, "-", Some(shell), port, oracle, runner))
    };
    assert_eq!(
        sanctions(&port, &oracle, Some(runner)),
        ["upstream-false-parse-error"],
        "{shell}: {script}"
    );
    assert_eq!(sanctions(&port, &oracle, None), [""; 0], "{script}");
    let unrelated = |keys: &[CommentKey]| [keys, &[key(9999)]].concat();
    let changed = [
        (unrelated(&port), oracle.clone()),
        (port.clone(), unrelated(&oracle)),
    ];
    for (port, oracle) in changed {
        assert_eq!(sanctions(&port, &oracle, Some(runner)), [""; 0], "{script}");
    }
    for index in 0..port.len() {
        let mut shifted = port.clone();
        shifted[index].column += 1;
        assert_eq!(
            sanctions(&shifted, &oracle, Some(runner)),
            [""; 0],
            "{script}"
        );
    }
}

/// Whether both tools refuse the script and the port does so later, at `stop`, where the shell
/// does. No other difference counts as one of the class.
pub fn assert_a_later_stop(runner: &Oracle, shell: &str, script: &str, stop: (i64, i64)) {
    let (port, oracle) = both(script, Some(shell), runner);
    let is_a_stop = |k: &&CommentKey| [1072, 1088, 1089].contains(&k.code);
    let ours = port.iter().find(is_a_stop).expect("a stop");
    assert_eq!((ours.line, ours.column), stop, "{shell}: {script}");
    let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
        ids(&sanctioned(
            script,
            "-",
            Some(shell),
            port,
            oracle,
            Some(runner),
        ))
    };
    let expected = ["later-parse-stop"];
    assert_eq!(sanctions(&port, &oracle), expected, "{shell}: {script}");
    let unrelated = |keys: &[CommentKey]| [keys, &[key(9999)]].concat();
    for (port, oracle) in [
        (unrelated(&port), oracle.clone()),
        (port.clone(), unrelated(&oracle)),
    ] {
        assert_eq!(sanctions(&port, &oracle), [""; 0], "{shell}: {script}");
    }
    for (change, port) in doctored(&port, &oracle) {
        let ids = sanctions(&port, &oracle);
        assert_eq!(ids, [""; 0], "{shell}: {script}: {change}");
    }
    for (change, oracle) in doctored(&oracle, &port) {
        let ids = sanctions(&port, &oracle);
        assert_eq!(ids, [""; 0], "{shell}: {script}: {change}");
    }
}

/// Whether ShellCheck refuses the script for its carriage returns alone, and the class for that
/// covers nothing else.
pub fn assert_a_false_parse_error(runner: &Oracle, script: &str, others: &str) {
    let port = crate::port_keys(script, "-", None).expect("port");
    let (comments, _) = runner.check_one(script, None).expect("oracle runs");
    let oracle = crate::oracle_keys(&comments);
    let classes = |port: &[CommentKey], oracle: &[CommentKey]| {
        let mut ids = ids(&sanctioned(script, "-", None, port, oracle, Some(runner)));
        ids.sort_unstable();
        // The script can have several places of this class.
        ids.dedup();
        ids
    };
    let mut expected = vec!["upstream-false-parse-error"];
    expected.extend((!others.is_empty()).then_some(others));
    expected.sort_unstable();
    assert_eq!(classes(&port, &oracle), expected, "{script:?}");
    let mut unrelated = port.clone();
    unrelated.push(key(9999));
    assert_eq!(classes(&unrelated, &oracle), [] as [&str; 0], "{script:?}");
    let mut unrelated = oracle.clone();
    unrelated.push(key(9999));
    assert_eq!(classes(&port, &unrelated), [] as [&str; 0], "{script:?}");
    for finding in 0..port.len() {
        let mut shifted = port.clone();
        shifted[finding].column += 1;
        assert_eq!(classes(&shifted, &oracle), [] as [&str; 0], "{script:?}");
    }
    for finding in (0..port.len()).filter(|at| port[*at].code == CARRIAGE_RETURN) {
        let mut lost = port.clone();
        lost.remove(finding);
        let mut doubled = port.clone();
        doubled.insert(finding, port[finding].clone());
        let mut longer = port.clone();
        longer[finding].end_column += 1;
        let mut reworded = port.clone();
        reworded[finding].message.push('.');
        let mut milder = port.clone();
        milder[finding].level = "warning".to_string();
        for wrong in [lost, doubled, longer, reworded, milder] {
            assert_eq!(classes(&wrong, &oracle), [] as [&str; 0], "{script:?}");
        }
    }
}

/// The port's and the oracle's findings for a script that names its own dialect.
pub fn both(
    script: &str,
    shell: Option<&str>,
    runner: &Oracle,
) -> (Vec<CommentKey>, Vec<CommentKey>) {
    let port = crate::port_keys(script, "-", shell).expect("port");
    let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
    (port, crate::oracle_keys(&comments))
}

/// The findings with one more that nothing explains, and with the first one of `codes` a
/// column further.
pub fn changed(keys: &[CommentKey], codes: &[i64]) -> [Vec<CommentKey>; 2] {
    let mut unrelated = keys.to_vec();
    unrelated.push(key(9999));
    let mut shifted = keys.to_vec();
    if let Some(k) = shifted.iter_mut().find(|k| codes.contains(&k.code)) {
        k.column += 1;
    } else {
        shifted.push(key(9998));
    }
    [unrelated, shifted]
}

/// The findings with one of them changed: each time another part of one finding, one finding
/// twice, or one finding less where `other` has it too. Each comes with what was changed.
pub fn doctored(keys: &[CommentKey], other: &[CommentKey]) -> Vec<(String, Vec<CommentKey>)> {
    let mut all = Vec::new();
    for (index, k) in keys.iter().enumerate() {
        let changes = [
            (
                "column",
                CommentKey {
                    column: k.column + 1,
                    ..k.clone()
                },
            ),
            (
                "line",
                CommentKey {
                    line: k.line + 1,
                    ..k.clone()
                },
            ),
            (
                "end column",
                CommentKey {
                    end_column: k.end_column + 1,
                    ..k.clone()
                },
            ),
            (
                "end line",
                CommentKey {
                    end_line: k.end_line + 1,
                    ..k.clone()
                },
            ),
            (
                "level",
                CommentKey {
                    level: "style?".to_string(),
                    ..k.clone()
                },
            ),
            (
                "message",
                CommentKey {
                    message: format!("{}?", k.message),
                    ..k.clone()
                },
            ),
            (
                "fix",
                CommentKey {
                    fix: Some(Vec::new()),
                    ..k.clone()
                },
            ),
        ];
        for (what, changed) in changes {
            let mut with_it = keys.to_vec();
            with_it[index] = changed;
            all.push((format!("SC{} with another {what}", k.code), with_it));
        }
        let mut twice = keys.to_vec();
        twice.insert(index, k.clone());
        all.push((format!("SC{} twice", k.code), twice));
        if other.contains(k) {
            let mut without = keys.to_vec();
            without.remove(index);
            all.push((format!("no SC{}", k.code), without));
        }
    }
    all
}

/// The changes of [`doctored`] to the findings of either tool that are still sanctioned, and
/// an SC1009 of the port that nothing explains.
pub fn sanctioned_all_the_same(
    script: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: &Oracle,
) -> Vec<String> {
    let of_the_port = doctored(port, oracle)
        .into_iter()
        .chain(std::iter::once(("one more SC1009".to_string(), {
            let mut more = vec![key(1009)];
            more.extend_from_slice(port);
            more
        })))
        .map(|(what, port)| (format!("port: {what}"), port, oracle.to_vec()));
    let of_the_oracle = doctored(oracle, port)
        .into_iter()
        .map(|(what, oracle)| (format!("oracle: {what}"), port.to_vec(), oracle));
    of_the_port
        .chain(of_the_oracle)
        .filter(|(_, port, oracle)| {
            !sanctioned(script, "-", shell, port, oracle, Some(runner)).is_empty()
        })
        .map(|(what, ..)| what)
        .collect()
}
