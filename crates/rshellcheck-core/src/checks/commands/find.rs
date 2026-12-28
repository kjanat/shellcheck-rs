//! `find`: patterns, `-exec`, `-o` and the order of its arguments.
//!
//! SC2014, SC2061, SC2067, SC2146, SC2150, SC2156, SC2185, SC2227

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::places::get_closest_command;
use crate::facts::words::is_glob;
use crate::script::commands::is_command;
use crate::script::commands::simple_command_words;
use crate::script::commands::word_args;
use crate::script::commands::word_flags;
use crate::script::literals::basename;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_literal_string_def;
use crate::script::literals::only_literal_string;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::known_commands::FIND_ACTIONS_WITH_A_COMMAND;

pub fn check_find_exec(_params: &Parameters, t: &Token, out: &mut Out) {
    fn should_warn(x: &Token) -> bool {
        matches!(
            &*x.inner,
            InnerToken::T_DollarExpansion(_)
                | InnerToken::T_Backticked(_)
                | InnerToken::T_Glob(_)
                | InnerToken::T_Extglob { .. }
        )
    }
    fn from_word(x: &Token) -> &[Token] {
        match &*x.inner {
            InnerToken::T_NormalWord(l) => l,
            _ => &[],
        }
    }

    let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
        return;
    };
    if words.is_empty() || !is_command(t, "find") {
        return;
    }

    // broken over words[1..]
    let r = &words[1..];
    let mut v = false;
    for w in r {
        if v {
            for part in from_word(w) {
                if should_warn(part) {
                    info(
                        out,
                        part.id(),
                        2014,
                        "This will expand once before find runs, not per file found.",
                    );
                }
            }
        }
        v = match get_literal_string(w).as_deref() {
            Some(action) if FIND_ACTIONS_WITH_A_COMMAND.contains(&action) => true,
            Some("+" | ";") => false,
            _ => v,
        };
    }
    // last of t (== words, since assignments precede words but Haskell `t`
    // here is the words list `(h:r)`).
    if v && let Some(last) = words.last() {
        err(
            out,
            last.id(),
            2067,
            "Missing ';' or + terminating -exec. You can't use |/||/&&, and ';' has to be a separate, quoted argument.",
        );
    }
}

pub fn check_find_name_glob() -> CommandCheck {
    CommandCheck::new(Basename("find"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        let args = word_args(words);
        // Consecutive pairs (a, b): warn on b when a is a glob-accepting flag and b is a glob.
        for pair in args.windows(2) {
            let a = &pair[0];
            let b = &pair[1];
            if let Some(s) = get_literal_string(a)
                && find_accepts_glob(&s)
                && is_glob(b)
            {
                warn(
                    out,
                    b.id(),
                    2061,
                    &format!("Quote the parameter to {s} so the shell won't interpret it."),
                );
            }
        }
    })
}

pub fn check_find_exec_with_single_argument() -> CommandCheck {
    CommandCheck::new(Basename("find"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        let args = word_args(words);
        // mapMaybe check . tails
        for i in 0..args.len() {
            let window = &args[i..];
            if window.len() < 3 {
                continue;
            }
            let exec = &window[0];
            let arg = &window[1];
            let term = &window[2];
            let Some(exec_s) = get_literal_string(exec) else {
                continue;
            };
            let Some(term_s) = get_literal_string(term) else {
                continue;
            };
            let cmd_s = get_literal_string_def(" ", arg);
            if !FIND_ACTIONS_WITH_A_COMMAND.contains(&exec_s.as_str()) {
                continue;
            }
            if !matches!(term_s.as_str(), ";" | "+") {
                continue;
            }
            if !cmd_s.chars().any(|c| c == ' ' || c == '|' || c == ';') {
                continue;
            }
            warn(
                out,
                exec.id(),
                2150,
                &format!("{exec_s} does not invoke a shell. Rewrite or use {exec_s} sh -c .. ."),
            );
        }
    })
}

pub fn check_injectable_find_sh() -> CommandCheck {
    CommandCheck::new(Basename("find"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        let id_strings: Vec<(Id, String)> = word_args(words)
            .iter()
            .map(|x| (x.id(), only_literal_string(x)))
            .collect();
        injectable_match(0, &id_strings, out);
    })
}

pub fn check_find_action_precedence() -> CommandCheck {
    CommandCheck::new(Basename("find"), |_p, t, out| {
        // pattern = [isMatch, const True, isParam ["-o","-or"], isMatch, const True, isAction]
        const PLEN: usize = 6;
        let Some(words) = simple_command_words(t) else {
            return;
        };
        let list: Vec<&Token> = word_args(words).iter().collect();
        let mut start = 0;
        while start + PLEN <= list.len() {
            let w = &list[start..start + PLEN];
            if fap_is_match(w[0])
                && fap_is_param(w[2], &["-o", "-or"])
                && fap_is_match(w[3])
                && fap_is_action(w[5])
            {
                warn(
                    out,
                    w[5].id(),
                    2146,
                    "This action ignores everything before the -o. Use \\( \\) to group.",
                );
                return;
            }
            start += 1;
        }
    })
}

pub fn check_find_without_path() -> CommandCheck {
    CommandCheck::new(Basename("find"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        let cmd = &words[0];
        let args = word_args(words);
        if !(word_has_flag(words, "help") || find_has_path(args)) {
            info(
                out,
                cmd.id(),
                2185,
                "Some finds don't have a default path. Specify '.' explicitly.",
            );
        }
    })
}

pub fn check_find_redirections() -> CommandCheck {
    CommandCheck::new(Basename("find"), |params, t, out| {
        let Some(redirecting) = get_closest_command(params, t) else {
            return;
        };
        if let InnerToken::T_Redirecting { redirs, cmd } = &*redirecting.inner
            && let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner
            && words.len() >= 2
            && let Some(min_redir) = redirs.iter().map(Token::id).min()
            && let Some(max_arg) = words.iter().map(Token::id).max()
            && min_redir < max_arg
        {
            warn(
                out,
                min_redir,
                2227,
                "Redirection applies to the find command itself. Rewrite to work per action (or move to end).",
            );
        }
    })
}

pub fn word_has_flag(words: &[Token], flag: &str) -> bool {
    word_flags(words).iter().any(|(_, f)| f == flag)
}

fn find_accepts_glob(s: &str) -> bool {
    matches!(
        s,
        "-ilname"
            | "-iname"
            | "-ipath"
            | "-iregex"
            | "-iwholename"
            | "-lname"
            | "-name"
            | "-path"
            | "-regex"
            | "-wholename"
    )
}

fn find_has_path(mut args: &[Token]) -> bool {
    while let Some((first, rest)) = args.split_first() {
        let flag = get_literal_string_def("___", first);
        if flag == "-files0-from" {
            return !rest.is_empty();
        }
        if !flag.starts_with('-') {
            return true;
        }
        if !find_is_leading_flag(&flag) {
            return false;
        }
        args = rest;
    }
    false
}

fn find_is_leading_flag(flag: &str) -> bool {
    const LEADING: &str = "-EHLPXdfsxO0123456789";
    flag.chars().count() <= 2 || flag.chars().all(|c| LEADING.contains(c))
}

fn injectable_pred(idx: usize, arg: &str) -> bool {
    match idx {
        0 => FIND_ACTIONS_WITH_A_COMMAND.contains(&arg),
        1 => Dialect::from_name(&basename(arg)).is_some(),
        2 => arg == "-c",
        _ => false,
    }
}

const INJECTABLE_PATTERN_LEN: usize = 3;

/// Faithful port of the recursive `match` in checkInjectableFindSh.
///
/// Each call either matches the head against the pattern, or fires the
/// action once the pattern is used up. A match continues with both the next
/// pattern element and the same one. The calls still to make wait on a
/// stack, with the call upstream makes first on top. Every path therefore
/// runs in the upstream order and fires the same warnings.
fn injectable_match(test_idx: usize, items: &[(Id, String)], out: &mut Out) {
    let mut pending = vec![(test_idx, items)];
    while let Some((test_idx, items)) = pending.pop() {
        let Some(((id, arg), rest)) = items.split_first() else {
            continue;
        };
        if test_idx >= INJECTABLE_PATTERN_LEN {
            // The pattern is used up. Fire `action` on the current head.
            if arg.contains("{}") {
                warn(
                    out,
                    *id,
                    2156,
                    "Injecting filenames is fragile and insecure. Use parameters.",
                );
            }
            continue;
        }
        pending.push((test_idx, rest));
        if injectable_pred(test_idx, arg) {
            pending.push((test_idx + 1, rest));
        }
    }
}

fn fap_is_param(t: &Token, strs: &[&str]) -> bool {
    get_literal_string(t).is_some_and(|s| strs.contains(&s.as_str()))
}

fn fap_is_match(t: &Token) -> bool {
    get_literal_string(t).is_some_and(|s| find_accepts_glob(&s))
}

fn fap_is_action(t: &Token) -> bool {
    fap_is_param(t, &FIND_ACTIONS_WITH_A_COMMAND)
        || fap_is_param(
            t,
            &[
                "-delete", "-fls", "-fprint", "-fprint0", "-fprintf", "-ls", "-print", "-print0",
                "-printf",
            ],
        )
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_find_action_precedence;
    use super::check_find_exec;
    use super::check_find_exec_with_single_argument;
    use super::check_find_name_glob;
    use super::check_find_redirections;
    use super::check_find_without_path;
    use super::check_injectable_find_sh;
    use crate::test_support::emits;

    #[test]
    fn prop_checkFindExec1() {
        assert!(emits(check_find_exec, "find / -name '*.php' -exec rm {};"));
    }

    #[test]
    fn prop_checkFindExec2() {
        assert!(emits(check_find_exec, "find / -exec touch {} && ls {} \\;"));
    }

    #[test]
    fn prop_checkFindExec3() {
        assert!(emits(
            check_find_exec,
            "find / -execdir cat {} | grep lol +"
        ));
    }

    #[test]
    fn prop_checkFindExec4() {
        assert!(!emits(
            check_find_exec,
            "find / -name '*.php' -exec foo {} +"
        ));
    }

    #[test]
    fn prop_checkFindExec5() {
        assert!(!emits(
            check_find_exec,
            "find / -execdir bash -c 'a && b' \\;"
        ));
    }

    #[test]
    fn prop_checkFindExec6() {
        assert!(emits(
            check_find_exec,
            "find / -type d -execdir rm *.jpg \\;"
        ));
    }

    #[test]
    fn prop_checkFindNameGlob1() {
        assert!(emits(check_find_name_glob(), "find / -name *.php"));
    }

    #[test]
    fn prop_checkFindNameGlob2() {
        assert!(emits(
            check_find_name_glob(),
            "find / -type f -ipath *(foo)"
        ));
    }

    #[test]
    fn prop_checkFindNameGlob3() {
        assert!(!emits(check_find_name_glob(), "find * -name '*.php'"));
    }

    #[test]
    fn prop_checkFindWithoutPath1() {
        assert!(emits(check_find_without_path(), "find -type f"));
    }

    #[test]
    fn prop_checkFindWithoutPath2() {
        assert!(emits(check_find_without_path(), "find"));
    }

    #[test]
    fn prop_checkFindWithoutPath3() {
        assert!(!emits(check_find_without_path(), "find . -type f"));
    }

    #[test]
    fn prop_checkFindWithoutPath4() {
        assert!(!emits(
            check_find_without_path(),
            "find -H -L \"$path\" -print"
        ));
    }

    #[test]
    fn prop_checkFindWithoutPath5() {
        assert!(!emits(check_find_without_path(), "find -O3 ."));
    }

    #[test]
    fn prop_checkFindWithoutPath6() {
        assert!(!emits(check_find_without_path(), "find -D exec ."));
    }

    #[test]
    fn prop_checkFindWithoutPath7() {
        assert!(!emits(check_find_without_path(), "find --help"));
    }

    #[test]
    fn prop_checkFindWithoutPath8() {
        assert!(!emits(check_find_without_path(), "find -Hx . -print"));
    }

    #[test]
    fn prop_checkFindWithoutPath9() {
        assert!(!emits(
            check_find_without_path(),
            "find -files0-from - < file"
        ));
    }

    #[test]
    fn prop_checkFindWithoutPath10() {
        assert!(!emits(
            check_find_without_path(),
            "find -files0-from 'paths list.nul' -print"
        ));
    }

    #[test]
    fn prop_checkFindWithoutPath11() {
        assert!(!emits(
            check_find_without_path(),
            "find -L '-files0-from' \"$paths\" -print"
        ));
    }

    #[test]
    fn prop_checkFindWithoutPath12() {
        assert!(emits(check_find_without_path(), "find -L"));
    }

    #[test]
    fn prop_checkFindWithoutPath13() {
        assert!(emits(check_find_without_path(), "find -L -files0-from"));
    }

    #[test]
    fn prop_checkFindWithoutPath14() {
        assert!(emits(
            check_find_without_path(),
            "find -name '-files0-from' -print"
        ));
    }

    #[test]
    fn prop_checkFindWithoutPath15() {
        assert!(emits(
            check_find_without_path(),
            "find -exec echo -files0-from {} \\;"
        ));
    }

    #[test]
    fn prop_checkFindExecWithSingleArgument1() {
        assert!(emits(
            check_find_exec_with_single_argument(),
            "find . -exec 'cat {} | wc -l' \\;"
        ));
    }

    #[test]
    fn prop_checkFindExecWithSingleArgument2() {
        assert!(emits(
            check_find_exec_with_single_argument(),
            "find . -execdir 'cat {} | wc -l' +"
        ));
    }

    #[test]
    fn prop_checkFindExecWithSingleArgument3() {
        assert!(!emits(
            check_find_exec_with_single_argument(),
            "find . -exec wc -l {} \\;"
        ));
    }

    #[test]
    fn prop_checkInjectableFindSh1() {
        assert!(emits(
            check_injectable_find_sh(),
            "find . -exec sh -c 'echo {}' \\;"
        ));
    }

    #[test]
    fn prop_checkInjectableFindSh2() {
        assert!(emits(
            check_injectable_find_sh(),
            "find . -execdir bash -c 'rm \"{}\"' ';'"
        ));
    }

    #[test]
    fn prop_checkInjectableFindSh3() {
        assert!(!emits(
            check_injectable_find_sh(),
            "find . -ok sh -c 'rm \"$@\"' _ {} \\;"
        ));
    }

    #[test]
    fn prop_checkFindActionPrecedence1() {
        assert!(emits(
            check_find_action_precedence(),
            "find . -name '*.wav' -o -name '*.au' -exec rm {} +"
        ));
    }

    #[test]
    fn prop_checkFindActionPrecedence2() {
        assert!(!emits(
            check_find_action_precedence(),
            "find . -name '*.wav' -o \\( -name '*.au' -exec rm {} + \\)"
        ));
    }

    #[test]
    fn prop_checkFindActionPrecedence3() {
        assert!(!emits(
            check_find_action_precedence(),
            "find . -name '*.wav' -o -name '*.au'"
        ));
    }

    #[test]
    fn prop_checkFindRedirections1() {
        assert!(emits(
            check_find_redirections(),
            "find . -exec echo {} > file \\;"
        ));
    }

    #[test]
    fn prop_checkFindRedirections2() {
        assert!(!emits(
            check_find_redirections(),
            "find . -exec echo {} \\; > file"
        ));
    }

    #[test]
    fn prop_checkFindRedirections3() {
        assert!(!emits(
            check_find_redirections(),
            "find . -execdir sh -c 'foo > file' \\;"
        ));
    }

    // SC2176/2177 checkTimedCommand
}
