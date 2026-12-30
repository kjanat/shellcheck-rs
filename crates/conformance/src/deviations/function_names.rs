//! Names of functions with a `#` in them.

use super::agree_or_explain;
use super::classes::Deviation;
use super::dialects::shell_accepts;
use super::oracle_on_a_twin;
use crate::CommentKey;
use crate::oracle::Oracle;

/// The oracle ends the name after `function` at a `#`. This is the script with `@` for `#` in those
/// names, and the port's findings on it. `None` where the script has no such name, where the port
/// reports something else for the script itself, or where bash refuses a name.
fn twin_without_hashes(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
) -> Option<(String, Vec<CommentKey>)> {
    let mut names: Vec<&str> = names_with_a_hash(script)
        .into_iter()
        .map(|name| &script[name])
        .collect();
    if names.is_empty() {
        return None;
    }
    // A name can start with another one.
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    names.dedup();
    let without_hash = |text: &str| {
        names.iter().fold(text.to_string(), |text, name| {
            text.replace(name, &name.replace('#', "@"))
        })
    };
    let twin = without_hash(script);
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    let is_the_same = keys.iter().cloned().eq(port.iter().map(|k| CommentKey {
        message: without_hash(&k.message),
        ..k.clone()
    }));
    let bash_accepts =
        |name: &&str| shell_accepts(&format!("function {name} {{ :; }}\n"), "bash") == Some(true);
    (is_the_same && names.iter().all(bash_accepts)).then_some((twin, keys))
}

/// Whether the oracle reads the `#` in each of those names as the start of a comment, and reports
/// nothing else than that explains.
fn reads_hashes_as_comments(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    oracle: &[CommentKey],
    runner: &Oracle,
) -> bool {
    let mut with_comments = script.to_string();
    for name in names_with_a_hash(script).into_iter().rev() {
        if let Some(hash) = script[name.clone()].find('#') {
            // A space before the comment, and one character less in it: the end of the file
            // stays in its column.
            let hash = name.start + hash;
            let dropped = script[hash + 1..]
                .chars()
                .next()
                .filter(|next| !matches!(next, '\n' | '\r'));
            let end = hash + 1 + dropped.map_or(0, char::len_utf8);
            let comment = if dropped.is_some() { " #" } else { " " };
            with_comments.replace_range(hash..end, comment);
        }
    }
    oracle_on_a_twin(runner, &with_comments, filename, shell).is_some_and(|keys| keys == oracle)
}

/// Where the names with a `#` that follow the word `function` are.
fn names_with_a_hash(script: &str) -> Vec<std::ops::Range<usize>> {
    let mut names = Vec::new();
    let mut follows_function = false;
    let mut start = 0;
    for word in script.split(char::is_whitespace) {
        if follows_function {
            let end = word
                .find(|c: char| !(c.is_ascii_alphanumeric() || "_#:+?-./^@,[]*=!".contains(c)))
                .unwrap_or(word.len());
            if word[..end].contains('#') && !word.starts_with('#') {
                names.push(start..start + end);
            }
        }
        follows_function = word == "function" || (follows_function && word.is_empty());
        start += word.len();
        start += script[start..].chars().next().map_or(0, char::len_utf8);
    }
    names
}

/// The script with each name in front of a `(` as `f`, `ff` and so on, as long as the name. `!(a)` is
/// a pattern, and `for((` starts a loop.
pub fn with_function_names(script: &str) -> String {
    const RESERVED_WORDS: [&str; 14] = [
        "case", "do", "done", "elif", "else", "esac", "fi", "for", "function", "if", "in", "then",
        "until", "while",
    ];
    let is_in_a_name = |c: &char| !c.is_whitespace() && !"$`'\"\\<>(){}[];&|=#!?*+@".contains(*c);
    let mut renamed: Vec<char> = script.chars().collect();
    for bracket in 0..renamed.len() {
        if renamed[bracket] == '(' {
            let before = renamed[..bracket].iter().rev();
            let start = bracket - before.take_while(|c| is_in_a_name(c)).count();
            let name: String = renamed[start..bracket].iter().collect();
            if !RESERVED_WORDS.contains(&name.as_str()) {
                renamed[start..bracket].fill('f');
            }
        }
    }
    renamed.into_iter().collect()
}

/// The classes of what else differs, where the oracle ends a function's name at a `#`.
pub fn hash_in_a_function_name(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let (twin, keys) = twin_without_hashes(script, filename, shell, port)?;
    if !reads_hashes_as_comments(script, filename, shell, oracle, runner?) {
        return None;
    }
    let answer = oracle_on_a_twin(runner?, &twin, filename, shell)?;
    // The names stand in a comment or a text, and the difference has another cause.
    if answer == oracle {
        return None;
    }
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::changed;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;
    use crate::deviations::testing::sanctions_with_answers;

    /// Both answers about a `#` in a function's name are the oracle's: the one for the name as a
    /// comment, and the one for the twin. A run that failed gives neither.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_explains_no_hash_in_a_function_name() {
        if shell_accepts("function a#b { :; }\n", "bash") != Some(true) {
            return;
        }
        let script = "#!/bin/bash\nfunction a#b {\n  echo\n}\na#b\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let (twin, on_the_twin) = twin_without_hashes(script, "-", None, &port).expect("a twin");
        assert!(twin.contains("a@b"), "{twin}");
        // A code that is not one of a refusal, so that the answer of bash alone explains nothing.
        let oracle = [key(1073), key(1064), key(1072)];
        let sanctions = |comment_fails, twin_fails| {
            let answers: [(&str, &[CommentKey], bool); 2] = [
                ("a # {", &oracle, comment_fails),
                ("a@b", &on_the_twin, twin_fails),
            ];
            sanctions_with_answers("probe-hash", (script, "-", None), &port, &oracle, &answers)
        };
        assert_eq!(sanctions(false, false), ["upstream-false-parse-error"]);
        assert_eq!(sanctions(true, false), [""; 0]);
        assert_eq!(sanctions(false, true), [""; 0]);
    }

    /// ShellCheck takes `#` in a name before `()`, and stops at it after `function`.
    #[test]
    fn a_hash_in_the_name_after_function_is_a_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\nfunction a#b {\n  echo\n}\na#b\n",
            // ShellCheck reads the `((` as the function's body and stops at the `}`.
            "#!/bin/bash\nfunction a#b {\n  ((x=1))\n}\necho $x\n",
            // SC2120 names the function.
            "#!/bin/bash\nfunction a#b { echo \"$1\"; }\na#b\n",
            // ShellCheck stops at the assignment to `$n[i]` too.
            "#!/bin/bash\nfunction a#b {\n  echo\n}\n(($n[i]=(1>2?1:2)+1))\n",
            // The `cd` is a difference of its own.
            "#!/bin/bash\nfunction a#b {\n  (cd /missing; echo)\n}\na#b\n",
            // Both tools report the carriage return behind the name.
            "#!/bin/bash\r\nfunction a#b {\r\n  echo\r\n}\r\na#b\r\n",
            // The file ends in the comment, and the error is at its end.
            "#!/bin/bash\nfunction f#(){ e;}",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_ne!(port, oracle, "{script}");
            let classes = ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner),
            ));
            assert_eq!(classes[0], "upstream-false-parse-error", "{script}");
            assert_eq!(
                classes.contains(&"upstream-function-tail-cd"),
                script.contains("cd"),
                "{script}"
            );
            let mut extra = port;
            extra.push(key(9999));
            assert!(sanctioned(script, "-", None, &extra, &oracle, Some(&runner)).is_empty());
            extra.pop();
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            let mut shifted = oracle;
            shifted[0].column += 1;
            for oracle in [unrelated, shifted] {
                assert!(sanctioned(script, "-", None, &extra, &oracle, Some(&runner)).is_empty());
            }
        }
    }

    #[test]
    fn a_hash_in_a_function_name_keeps_the_dialect_of_the_file_name() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "function a#b { echo $1; }\na#b\n";
        for filename in ["a.bash", "a.ksh"] {
            let port = crate::port_keys(script, filename, None).expect("port");
            let oracle = oracle_on_a_twin(&runner, script, filename, None).expect("oracle");
            assert_ne!(port, oracle);
            let sanctions = |port: &[CommentKey]| {
                ids(&sanctioned(
                    script,
                    filename,
                    None,
                    port,
                    &oracle,
                    Some(&runner),
                ))
            };
            assert_eq!(sanctions(&port), ["upstream-false-parse-error"]);
            for port in changed(&port, &[2086]) {
                assert_eq!(sanctions(&port), [""; 0]);
            }
        }
    }

    #[test]
    fn a_name_with_a_hash_in_a_comment_explains_nothing() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\n# function a#b\nENGINE=podman; trap \"$ENGINE rm -f x\" EXIT\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["stable-trap-variables"]
        );
    }

    #[test]
    fn a_hash_counts_only_inside_the_name_after_function() {
        let names = |script: &'static str| -> Vec<&str> {
            names_with_a_hash(script)
                .into_iter()
                .map(|name| &script[name])
                .collect()
        };
        assert_eq!(
            names("é function  a#b() { c#d; }\nfunction e {\n#f\n}\nfunction \ta#g\n"),
            ["a#b", "a#g"]
        );
        assert_eq!(names("function #a\nfunction"), Vec::<&str>::new());
    }
}
