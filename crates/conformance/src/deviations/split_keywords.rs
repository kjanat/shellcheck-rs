//! Keywords with a line continuation in them.

use super::agree_or_explain;
use super::classes::Deviation;
use super::classes::SPLIT_KEYWORD;
use super::dialects::shell_hint;
use super::except;
use super::oracle_on_a_twin;
use super::past;
use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::script::parser::ParseSpec;
use rshellcheck_core::script::parser::parse_script_detailed;
use rshellcheck_core::script::syntax_error::ErrorKind;

/// The classes of what else differs, where the oracle misses a keyword that a line continuation
/// splits. The evidence is the oracle's answer on the twin of the script, which has those keywords
/// in one piece. The port must find the same in both. Every shell removes a line continuation
/// before it reads a word, so the twin is the same script to all of them.
pub fn keywords_over_lines(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let (twin, keywords) = twin_with_whole_keywords(script, filename, shell)?;
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    let moved = port.iter().map(|k| {
        let is_the_keyword = |keyword: &&SplitKeyword| {
            (k.line, k.column) == keyword.start && (k.end_line, k.end_column) == keyword.end
        };
        let mut k = k.clone();
        if let Some(keyword) = keywords.iter().find(is_the_keyword) {
            (k.end_line, k.end_column) = keyword.end_in_the_twin;
        }
        k
    });
    if !moved.eq(keys.iter().cloned()) {
        return None;
    }
    let answer = oracle_on_a_twin(runner?, &twin, filename, shell)?;
    let others = except(classes, &SPLIT_KEYWORD);
    // The oracle reads the keywords in the script too, as in `then\` and ` a`, and the difference
    // has another cause. It also gives one answer to both where it refuses the shell of the script.
    let has_another_cause =
        || agree_or_explain(&others, script, filename, shell, port, oracle, runner).is_some();
    if answer == oracle && has_another_cause() {
        return None;
    }
    agree_or_explain(&others, &twin, filename, shell, &keys, &answer, runner)
}

/// Lines and columns of a keyword that a line continuation splits.
#[derive(Debug, PartialEq, Eq)]
struct SplitKeyword {
    start: (i64, i64),
    end: (i64, i64),
    end_in_the_twin: (i64, i64),
}

/// The script with each keyword in one piece that a line continuation splits, or that stands right
/// before one. The keyword stays at its start, with a space after it, and spaces take the place of
/// its letters on later lines. So what follows it keeps its place. `None` without such a keyword.
/// The port says where the shell reads a keyword, and at which word it stops. The same letters can
/// stand in a comment or a string, where a line continuation joins nothing or the added space is
/// text.
fn twin_with_whole_keywords(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<(String, Vec<SplitKeyword>)> {
    let parsed = parse_script_detailed(&ParseSpec {
        filename: filename.to_string(),
        script: script.to_string(),
        shell_flag_specified: shell.is_some(),
        shell_hint: shell_hint(filename, shell),
        ..ParseSpec::default()
    });
    let mut places = parsed.keywords;
    // A keyword that belongs to nothing stops the shell and is none that the parser read.
    let error = parsed.syntax_error.filter(|error| error.stops_the_shell);
    places.extend(error.and_then(|error| {
        let word = match &error.kind {
            ErrorKind::Unopened { closing, .. } => closing,
            ErrorKind::Unexpected { text } => text.as_str(),
            _ => return None,
        };
        let is_plain = word.chars().all(|c| c.is_ascii_lowercase());
        is_plain.then_some(error.byte_range)
    }));
    places.sort_by_key(|place| place.start);
    places.dedup();
    let mut twin = String::with_capacity(script.len());
    let mut keywords = Vec::new();
    let mut here = (1, 1);
    let mut copied = 0;
    for place in places {
        let written = script.get(place.clone())?;
        let keyword = written.replace("\\\n", "");
        if keyword == written && !script[place.end..].starts_with("\\\n") {
            continue;
        }
        // Upstream and the port read the `if` of `if\` and `#tag`, and the shell reads `if#tag`.
        if script[place.end..]
            .trim_start_matches("\\\n")
            .starts_with('#')
        {
            return None;
        }
        let before = script.get(copied..place.start)?;
        let start = past(here, before);
        here = past(start, written);
        copied = place.end;
        twin.push_str(before);
        twin.push_str(&keyword);
        twin.push(' ');
        let later = written.chars().skip_while(|c| *c != '\\');
        twin.extend(later.map(|c| if c.is_ascii_lowercase() { ' ' } else { c }));
        keywords.push(SplitKeyword {
            start,
            end: here,
            end_in_the_twin: past(start, &keyword),
        });
    }
    twin.push_str(&script[copied..]);
    (!keywords.is_empty()).then_some((twin, keywords))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::codes;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;

    #[test]
    fn a_keyword_over_lines_needs_the_oracles_answer_for_one_line() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, classes) in [
            (
                "#!/bin/bash\ni\\\nf true; th\\\nen echo $1; fi\n",
                vec!["split-keyword"],
            ),
            // ShellCheck finds no error in the syntax here, only commands with odd names.
            (
                "#!/bin/sh\ni\\\nf true; th\\\nen echo $1; f\\\ni\n",
                vec!["split-keyword"],
            ),
            // SC2034 has the span of the keyword.
            (
                "#!/bin/bash\nfo\\\nr x in $1; do echo a; done\n",
                vec!["split-keyword"],
            ),
            (
                "#!/bin/bash\nif true; then echo $1; fi\\\n; echo b\n",
                vec!["split-keyword"],
            ),
            // SC2034 has the span of a word that is no keyword, with the line continuation behind it.
            (
                "#!/bin/bash\ni\\\nf read -r if\\\n ; then echo; fi\n",
                vec!["split-keyword"],
            ),
            // The letters after the first `fi` and in the list are no keywords.
            (
                "#!/bin/bash\ni\\\nf true; then echo $1; fi # i\\\nf $x\n",
                vec!["split-keyword"],
            ),
            (
                "#!/bin/bash\nfor x in $1 d\\\no; do i\\\nf a; then b; fi; done\n",
                vec!["split-keyword"],
            ),
            // The `cd` is a difference of its own.
            (
                "#!/bin/bash\nf() {\n  i\\\nf true; then (cd $1; echo); fi\n}\nf\n",
                vec!["split-keyword", "upstream-function-tail-cd"],
            ),
            // ShellCheck stops at the `}`.
            (
                "#!/bin/bash\nco\\\nproc { echo $1; }\n",
                vec!["split-keyword"],
            ),
            // The word `function#tag` is no keyword, and stays as it is.
            (
                "#!/bin/bash\nfunction\\\n#tag $1\ni\\\nf true; then echo; fi\n",
                vec!["split-keyword"],
            ),
            // ShellCheck accepts these, and the shell stops as at the script on one line.
            (
                "#!/bin/bash\nwhile a; do b; d\\\none; done\n",
                vec!["split-keyword"],
            ),
            (
                "#!/bin/sh\nif a; then b; e\\\nlif c; fi\n",
                vec!["split-keyword"],
            ),
            ("#!/bin/sh\necho $1; d\\\none\n", vec!["split-keyword"]),
            // ShellCheck refuses the shell, with the keyword in one piece as well.
            (
                "#!/bin/zsh\ni\\\nf true; then echo $undefined; fi\n",
                vec!["split-keyword", "added-dialect"],
            ),
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, &oracle, runner))
            };
            assert_eq!(sanctions(&port, Some(&runner)), classes, "{script}");
            assert_eq!(sanctions(&port, None), [""; 0], "{script}");
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated, Some(&runner)), [""; 0], "{script}");
            let mut shifted = port;
            shifted[0].column += 1;
            assert_eq!(sanctions(&shifted, Some(&runner)), [""; 0], "{script}");
        }
    }

    /// The comment ends with its line, so the script has the command `f $x`.
    #[test]
    fn a_missed_finding_after_a_comment_is_no_keyword_over_lines() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\ntrue # i\\\nf $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(port, oracle);
        assert!(codes(&port).contains(&2086));
        let missed: Vec<_> = port.into_iter().filter(|k| k.code != 2086).collect();
        let classes = sanctioned(script, "-", None, &missed, &oracle, Some(&runner));
        assert_eq!(ids(&classes), [""; 0]);
    }

    #[test]
    fn a_keyword_over_lines_that_is_an_argument_explains_nothing() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\necho i\\\nf\nENGINE=podman; trap \"$ENGINE rm\" EXIT\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
        assert_eq!(ids(&classes), ["stable-trap-variables"]);
    }

    /// Both tools read an `if` here, and the shell reads the word `if#tag`. A space in between gives
    /// another script.
    #[test]
    fn a_keyword_that_a_hash_follows_over_lines_has_no_twin() {
        let twin = |script: &str| twin_with_whole_keywords(script, "-", Some("bash"));
        let split = "i\\\nf a; then b; fi";
        assert!(twin(split).is_some());
        for joined in ["if\\\n#tag\na; then b; fi", "if a; then b; fi\\\n#tag\n"] {
            assert_eq!(twin(&format!("{joined}\n{split}")), None, "{joined:?}");
        }
        // `function` is no keyword there, and nothing is added to it.
        let (script, _) = twin(&format!("function\\\n#tag\n{split}")).expect("a twin");
        assert!(script.starts_with("function\\\n#tag\nif "), "{script:?}");
    }

    #[test]
    fn a_twin_with_whole_keywords_keeps_what_follows_in_place() {
        let twin_of = |script: &str| twin_with_whole_keywords(script, "-", Some("bash"));
        let twin = |script: &str| twin_of(script).map(|(twin, _)| twin);
        assert_eq!(
            twin("é; i\\\nf a; t\\\nhe\\\nn(b); fi\\\n; c").as_deref(),
            Some("é; if \\\n  a; then \\\n  \\\n (b); fi \\\n; c")
        );
        assert_eq!(
            twin("a \"$(i\\\nf a; then b; fi)\"").as_deref(),
            Some("a \"$(if \\\n  a; then b; fi)\"")
        );
        // The shell stops at the word.
        assert_eq!(twin("a; d\\\none").as_deref(), Some("a; done \\\n   "));
        assert_eq!(
            twin("for x in a; do\\\nne").as_deref(),
            Some("for x in a; done \\\n  ")
        );
        for script in [
            "if a; then b; fi",
            "fi\\\nle",
            "xi\\\nf",
            "x\\\ni\\\nf",
            "i\\\\\nf",
            // Only text, or a word.
            "a # i\\\nf b",
            "a 'b i\\\nf '",
            "a $'b i\\\nf '",
            "a \"b i\\\nf \"",
            "a <<'E'\ni\\\nf\nE\n",
            "a <<E\ni\\\nf\nE\n",
            "a i\\\nf",
            "for x in a d\\\no; do b; done",
            "a; d\\\none\\\nx",
            "trap 'a; d\\\none' EXIT",
        ] {
            assert_eq!(twin(script), None, "{script:?}");
        }
        let (_, keywords) = twin_of("a;fo\\\nr x").expect("a twin");
        assert_eq!(
            keywords,
            [SplitKeyword {
                start: (1, 3),
                end: (2, 2),
                end_in_the_twin: (1, 6),
            }]
        );
    }
}
