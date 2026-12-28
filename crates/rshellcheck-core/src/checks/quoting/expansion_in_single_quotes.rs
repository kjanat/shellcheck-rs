//! `'$x'`, which stays as it is.
//!
//! SC2016

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::commands::get_closest_command;
use crate::facts::commands::get_command_basename;
use crate::facts::commands::simple_command_words;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::regex_lib::mk_regex;
use crate::script::literals::basename;
use crate::script::literals::get_literal_string;
use crate::script::names::is_variable_start_char;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;
use crate::shells::known_commands::FIND_ACTIONS_WITH_A_COMMAND;
use crate::shells::known_variables::PROMPT_VARIABLES;
use std::sync::LazyLock;

pub fn check_single_quoted_variables(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_SingleQuoted(s) = &*t.inner else {
        return;
    };
    if !matches_expansion_re(params.dialect, s) {
        return;
    }

    let closest = get_closest_command(params, t);

    let command_name: String = closest
        .and_then(|cmd| get_command_basename(cmd).map(|name| (cmd, name)))
        .map_or_default(|(cmd, name)| {
            if name == "find" {
                get_find_command(cmd)
            } else if name == "git" {
                get_git_command(cmd)
            } else if name == "mumps" {
                get_mumps_command(cmd)
            } else {
                name
            }
        });

    let show = |out: &mut Out| {
        info(
            out,
            t.id(),
            2016,
            "Expressions don't expand in single quotes, use double quotes for that.",
        );
    };

    if command_name == "sed" {
        if !matches_sed_contra(params.dialect, s) {
            show(out);
        }
        return;
    }

    // isProbablyOk
    let ok_assignment = {
        // any isOkAssignment (NE.take 3 $ getPath parents t)
        let mut ok = false;
        let mut cur = Some(t);
        for _ in 0..3 {
            match cur {
                Some(node) => {
                    match &*node.inner {
                        InnerToken::T_Assignment { var, .. }
                            if PROMPT_VARIABLES.contains(&var.as_str()) =>
                        {
                            ok = true;
                            break;
                        }
                        InnerToken::TC_Unary { op, .. } if op == "-v" => {
                            ok = true;
                            break;
                        }
                        _ => {}
                    }
                    cur = params.parent(node);
                }
                None => break,
            }
        }
        ok
    };

    let is_probably_ok = ok_assignment
        || SC2016_OK_COMMANDS.contains(&command_name.as_str())
        || command_name.ends_with("awk")
        || command_name.starts_with("perl")
        || is_shell_script_argument(params, t);

    if !is_probably_ok {
        show(out);
    }
}

/// Recognize shell scripts passed through wrappers, e.g. `runc exec ctr sh -c 'echo $HOME'`.
fn is_shell_script_argument(params: &Parameters, t: &Token) -> bool {
    let Some(command) = get_closest_command(params, t) else {
        return false;
    };
    let InnerToken::T_Redirecting { cmd, .. } = &*command.inner else {
        return false;
    };
    let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner else {
        return false;
    };
    let path = get_path(params, t);
    let before: Vec<String> = words
        .iter()
        .take_while(|word| !path.iter().any(|node| node.id() == word.id()))
        .map(|word| get_literal_string(word).unwrap_or_default())
        .collect();
    before.iter().enumerate().any(|(index, word)| {
        Dialect::from_name(&basename(word)).is_some()
            && shell_options_end_with_dash_c(&before[index + 1..])
    })
}

fn shell_options_end_with_dash_c(mut options: &[String]) -> bool {
    while let Some((flag, rest)) = options.split_first() {
        if rest.is_empty() {
            return flag.strip_prefix('-').is_some_and(|letters| {
                letters.contains('c') && letters.bytes().all(|byte| byte.is_ascii_alphabetic())
            });
        }
        if matches!(flag.as_str(), "-o" | "+o" | "-O" | "+O") {
            options = &rest[1..];
        } else if flag.starts_with(['-', '+']) {
            options = rest;
        } else {
            return false;
        }
    }
    false
}

/// Text that expands in double quotes.
fn matches_expansion_re(dialect: Dialect, s: &str) -> bool {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| mk_regex(r"\$[{(0-9a-zA-Z_]|`[^`]+`"));
    let has_another_letter = || {
        dialect.has(Feature::LettersOutsideAsciiWithoutBraces)
            && s.split('$')
                .skip(1)
                .any(|rest| rest.starts_with(|c| is_variable_start_char(dialect, c)))
    };
    RE.is_match(s) || has_another_letter() || has_backticked_command_on_several_lines(s)
}

/// Text over several lines can hold backticks that belong to no command, as in the drawing of a
/// tree with `` `-- ``. So the backticks must come in pairs, and the text between them must start with
/// a command name. A backtick next to another one belongs to a code fence of Markdown.
fn has_backticked_command_on_several_lines(s: &str) -> bool {
    let mut backticks = Vec::new();
    let mut escaped = false;
    for (at, c) in s.char_indices() {
        if c == '`' && !escaped {
            backticks.push(at);
        }
        escaped = c == '\\' && !escaped;
    }
    let holds_the_whole_text = matches!(backticks[..], [open, close]
        if s[..open].trim().is_empty() && s[close + 1..].trim().is_empty());
    backticks.len().is_multiple_of(2)
        && backticks.as_chunks::<2>().0.iter().any(|&[open, close]| {
            let command = &s[open + 1..close];
            command.contains('\n')
                && starts_with_a_command_name(command, holds_the_whole_text)
                && !is_in_a_comment(&s[..open])
                && !s[..open].ends_with('`')
                && !s[close + 1..].starts_with('`')
        })
}

/// Whether what follows `before` is in a comment of a quoted script.
fn is_in_a_comment(before: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or_default();
    line.starts_with('#') || line.contains(" #") || line.contains("\t#")
}

fn starts_with_a_command_name(text: &str, is_the_whole_text: bool) -> bool {
    static NAME: LazyLock<regex::Regex> =
        LazyLock::new(|| mk_regex(r"^\.{0,2}/?[0-9a-zA-Z_][-+./0-9a-zA-Z_]*([[:space:];|&<>]|$)"));
    // Blanks and line breaks can stand before a command. They can also follow the last backtick of a
    // name in prose or in SQL, or open a template literal of JavaScript. So they only count where the
    // backticks hold the whole text.
    let text = if is_the_whole_text {
        text.trim_start()
    } else {
        text
    };
    text.lines().next().is_some_and(|line| NAME.is_match(line))
}

/// Upstream's sed address/command exceptions to SC2016. A letter outside ASCII that the dialect
/// takes in a name is part of the name in `$pé`, as `q` is in `$pq`.
fn matches_sed_contra(dialect: Dialect, s: &str) -> bool {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        mk_regex(r"\$[acdgGilpPsxy]($|[^a-zA-Z])|\$\{[[:space:]]*($|/|[acdgGilpPsxy]($|[^a-zA-Z]))")
    });
    if !dialect.has(Feature::LettersOutsideAsciiInNames) || s.is_ascii() {
        return RE.is_match(s);
    }
    let without_braces = dialect.has(Feature::LettersOutsideAsciiWithoutBraces);
    RE.find_iter(s).any(|exception| {
        let is_a_name = exception
            .as_str()
            .ends_with(|c: char| !c.is_ascii() && is_variable_start_char(dialect, c));
        !is_a_name || !(without_braces || exception.as_str().starts_with("${"))
    })
}

fn get_find_command(cmd: &Token) -> String {
    let Some(words) = simple_command_words(cmd) else {
        return "find".to_string();
    };
    let lits: Vec<Option<String>> = words.iter().map(get_literal_string).collect();
    // dropWhile (not in execFlags)
    let start = lits.iter().position(|x| {
        x.as_deref()
            .is_some_and(|s| FIND_ACTIONS_WITH_A_COMMAND.contains(&s))
    });
    start.map_or_else(
        || "find".to_string(),
        |idx| {
            // cmd is at idx+1 (flag:cmd:rest)
            match lits.get(idx + 1) {
                Some(Some(c)) => c.clone(),
                _ => "find".to_string(),
            }
        },
    )
}

fn get_git_command(cmd: &Token) -> String {
    if let Some(words) = simple_command_words(cmd) {
        let lits: Vec<Option<String>> = words.iter().map(get_literal_string).collect();
        if lits.first().and_then(|x| x.as_deref()) == Some("git")
            && lits.get(1).and_then(|x| x.as_deref()) == Some("filter-branch")
        {
            return "git filter-branch".to_string();
        }
    }
    "git".to_string()
}

fn get_mumps_command(cmd: &Token) -> String {
    if let Some(words) = simple_command_words(cmd) {
        let lits: Vec<Option<String>> = words.iter().map(get_literal_string).collect();
        if lits.first().and_then(|x| x.as_deref()) == Some("mumps")
            && lits.get(1).and_then(|x| x.as_deref()) == Some("-run")
        {
            match lits.get(2).and_then(|x| x.as_deref()) {
                Some("%XCMD") => return "mumps -run %XCMD".to_string(),
                Some("LOOP%XCMD") => return "mumps -run LOOP%XCMD".to_string(),
                _ => {}
            }
        }
    }
    "mumps".to_string()
}

const SC2016_OK_COMMANDS: &[&str] = &[
    "trap",
    "sh",
    "bash",
    "ksh",
    "zsh",
    "ssh",
    "eval",
    "xprop",
    "alias",
    "sudo",
    "doas",
    "run0",
    "docker",
    "podman",
    "oc",
    "dpkg-query",
    "jq",
    "yq",
    "rename",
    "rg",
    "unset",
    "git filter-branch",
    "mumps -run %XCMD",
    "mumps -run LOOP%XCMD",
];

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_single_quoted_variables;
    use crate::test_support::emits;

    #[test]
    fn prop_checkSingleQuotedVariables() {
        assert!(emits(check_single_quoted_variables, "echo '$foo'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables2() {
        assert!(emits(check_single_quoted_variables, "echo 'lol$1.jpg'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables3() {
        assert!(!emits(check_single_quoted_variables, "sed 's/foo$/bar/'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables3a() {
        assert!(emits(check_single_quoted_variables, "sed 's/${foo}/bar/'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables3b() {
        assert!(emits(
            check_single_quoted_variables,
            "sed 's/$(echo cow)/bar/'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables3c() {
        assert!(emits(
            check_single_quoted_variables,
            "sed 's/$((1+foo))/bar/'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables4() {
        assert!(!emits(check_single_quoted_variables, "awk '{print $1}'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables5() {
        assert!(!emits(
            check_single_quoted_variables,
            "trap 'echo $SECONDS' EXIT"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables6() {
        assert!(!emits(check_single_quoted_variables, "sed -n '$p'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables6a() {
        assert!(emits(check_single_quoted_variables, "sed -n '$pattern'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables6b() {
        assert!(!emits(
            check_single_quoted_variables,
            "sed -n -e '/foo/h; ${ g; }'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables6c() {
        assert!(!emits(
            check_single_quoted_variables,
            "sed -e '${a\\\nEOF' -e '}'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables6d() {
        assert!(!emits(
            check_single_quoted_variables,
            "sed -n -e '/0$/h; 42,${' -e G -e '}'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables7() {
        assert!(!emits(check_single_quoted_variables, "PS1='$PWD \\$ '"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables8() {
        assert!(emits(
            check_single_quoted_variables,
            "find . -exec echo '$1' {} +"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables9() {
        assert!(!emits(
            check_single_quoted_variables,
            "find . -exec awk '{print $1}' {} \\;"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables10() {
        assert!(emits(check_single_quoted_variables, "echo '`pwd`'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables11() {
        assert!(!emits(check_single_quoted_variables, "sed '${/lol/d}'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables12() {
        assert!(!emits(check_single_quoted_variables, "eval 'echo $1'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables13() {
        assert!(!emits(
            check_single_quoted_variables,
            "busybox awk '{print $1}'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables14() {
        assert!(!emits(check_single_quoted_variables, "[ -v 'bar[$foo]' ]"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables15() {
        assert!(!emits(
            check_single_quoted_variables,
            "git filter-branch 'test $GIT_COMMIT'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables16() {
        assert!(emits(check_single_quoted_variables, "git '$a'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables17() {
        assert!(!emits(
            check_single_quoted_variables,
            "rename 's/(.)a/$1/g' *"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables18() {
        assert!(!emits(check_single_quoted_variables, "echo '``'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables19() {
        assert!(!emits(check_single_quoted_variables, "echo '```'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables20() {
        assert!(!emits(
            check_single_quoted_variables,
            "mumps -run %XCMD 'W $O(^GLOBAL(5))'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables21() {
        assert!(!emits(
            check_single_quoted_variables,
            "mumps -run LOOP%XCMD --xec 'W $O(^GLOBAL(6))'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables22() {
        assert!(!emits(check_single_quoted_variables, "jq '$__loc__'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables23() {
        assert!(!emits(
            check_single_quoted_variables,
            "command jq '$__loc__'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables24() {
        assert!(!emits(check_single_quoted_variables, "exec jq '$__loc__'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables25() {
        assert!(!emits(
            check_single_quoted_variables,
            "exec -c -a foo jq '$__loc__'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables26() {
        assert!(!emits(
            check_single_quoted_variables,
            "runc exec ctr sh -c 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables27() {
        assert!(!emits(
            check_single_quoted_variables,
            "run -0 nsenter -t 1 -m /bin/bash -eu -o pipefail -c 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables28() {
        assert!(!emits(
            check_single_quoted_variables,
            "kubectl exec pod -- sh -euc 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables29() {
        assert!(emits(
            check_single_quoted_variables,
            "runc exec ctr sh -c 'echo $HOME' 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables30() {
        assert!(emits(
            check_single_quoted_variables,
            "runc exec ctr sh -x 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables31() {
        assert!(emits(
            check_single_quoted_variables,
            "runc exec ctr sh script -c 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables32() {
        assert!(emits(
            check_single_quoted_variables,
            "echo sh --rcfile 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables33() {
        assert!(!emits(
            check_single_quoted_variables,
            "chroot /mnt /bin/ksh93 -c 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables34() {
        assert!(!emits(check_single_quoted_variables, "yq '.a as $x | $x'"));
    }

    #[test]
    fn sed_end_address_blocks_do_not_expand_variables() {
        assert!(emits(check_single_quoted_variables, "sed '${variable}'"));
    }
}
