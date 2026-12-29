//! A command's name, options and arguments (`ShellCheck.ASTLib`, `ShellCheck.AnalyzerLib`).
use crate::script::literals::get_leading_unquoted_string;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_literal_string_def;
use crate::script::literals::get_literal_string_ext;
use crate::script::literals::get_word_parts;
use crate::script::literals::only_literal_string;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::known_commands::FIND_ACTIONS_WITH_A_COMMAND;
use std::collections::HashMap;

/// `arguments`: the words after the command name.
pub(crate) fn word_args(words: &[Token]) -> &[Token] {
    words.get(1..).unwrap_or_default()
}

/// `getAllFlags`, for the words of a command.
pub(crate) fn word_flags(words: &[Token]) -> Vec<(&Token, String)> {
    get_flags_until_args(&|x| x == "--", word_args(words))
}

/// `getFlagsUntil stopCondition`: turn a simple command's arguments into
/// `(token, flag)` pairs the way `ASTLib` does — `-avz` yields `a`, `v`, `z`;
/// `--bar=baz` yields `bar`; a non-flag argument yields `""`. From the first
/// argument satisfying `stop` onward, everything (that argument included) is
/// a non-flag, so for `get_all_flags` nothing at or after `--` is a flag.
/// Argument text comes from `oversimplify`, as in Haskell.
pub(crate) fn get_flags_until<'a>(
    stop: &dyn Fn(&str) -> bool,
    t: &'a Token,
) -> Vec<(&'a Token, String)> {
    get_flags_until_args(stop, arguments(t))
}

/// The body of `getFlagsUntil` over an already-extracted argument list, for
/// checks that (like `checkCommand`'s `builtin x ..` rewrite) operate on a
/// word slice rather than the `T_SimpleCommand` token.
pub(crate) fn get_flags_until_args<'a>(
    stop: &dyn Fn(&str) -> bool,
    args: &'a [Token],
) -> Vec<(&'a Token, String)> {
    let texts: Vec<(&Token, String)> = args.iter().map(|x| (x, oversimplify(x).concat())).collect();
    let split = texts
        .iter()
        .position(|(_, s)| stop(s))
        .unwrap_or(texts.len());
    let mut out = Vec::new();
    for (x, s) in &texts[..split] {
        if let Some(arg) = s.strip_prefix("--") {
            out.push((*x, arg.split('=').next().unwrap_or("").to_string()));
        } else if let Some(group) = s.strip_prefix('-') {
            for c in group.chars() {
                out.push((*x, c.to_string()));
            }
        } else {
            out.push((*x, String::new()));
        }
    }
    for (x, _) in &texts[split..] {
        out.push((*x, String::new()));
    }
    out
}

/// `getAllFlags`: all flags in the GNU way, up until `--`.
pub(crate) fn get_all_flags(t: &Token) -> Vec<(&Token, String)> {
    get_flags_until(&|s| s == "--", t)
}

// command-name resolution

/// `getCommand`.
pub(crate) fn get_command(mut t: &Token) -> Option<&Token> {
    loop {
        t = match &*t.inner {
            InnerToken::T_Redirecting { cmd, .. } => cmd,
            InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => return Some(t),
            InnerToken::T_Annotation { token, .. } => token,
            _ => return None,
        };
    }
}

/// The command of a pipeline that has only one.
pub(crate) fn only_command(t: &Token) -> Option<&Token> {
    match &*t.inner {
        InnerToken::T_Pipeline { commands, .. } => match commands.as_slice() {
            [command] => Some(command),
            _ => None,
        },
        _ => None,
    }
}

/// The argument that a program such as `sudo`, `xargs` or `find -exec` runs as a command.
pub(crate) fn argument_run_by<'t>(program: &str, args: &'t [Token]) -> Option<&'t Token> {
    let behind_the_options = || {
        args.iter()
            .skip_while(|arg| only_literal_string(arg).starts_with('-'))
    };
    match program {
        "chroot" | "screen" | "sudo" | "doas" | "run0" | "xargs" | "tmux" => {
            behind_the_options().next()
        }
        "timeout" | "ssh" => behind_the_options().nth(1),
        "find" => args
            .iter()
            .skip_while(|arg| {
                !FIND_ACTIONS_WITH_A_COMMAND.contains(&only_literal_string(arg).as_str())
            })
            .nth(1),
        _ => None,
    }
}

/// The words of the command that `builtin` and `command` run: `read x` for `command -p read x`.
/// `command -v` runs nothing.
pub(crate) fn without_prefixes(mut words: &[Token]) -> &[Token] {
    let is = |word: &Token, text: &str| literal_text(word).as_deref() == Some(text);
    while let [prefix, behind @ ..] = words
        && (is(prefix, "builtin") || is(prefix, "command"))
    {
        let mut run = behind;
        if is(prefix, "command") {
            while let [option, behind @ ..] = run
                && is(option, "-p")
            {
                run = behind;
            }
            if let [option, behind @ ..] = run
                && is(option, "--")
            {
                run = behind;
            }
        }
        if run.first().is_none_or(is_flag) {
            break;
        }
        words = run;
    }
    words
}

fn get_effective_command_token<'a>(name: &str, words: &'a [Token]) -> Option<&'a Token> {
    let args = words.get(1..)?;
    match name {
        "builtin" | "command" => {
            let command = without_prefixes(words);
            (command.len() < words.len()).then(|| command.first())?
        }
        "busybox" | "run" => args.first().filter(|arg| !is_flag(arg)),
        "exec" => {
            let opts = get_bsd_opts("cla:", args)?;
            let (_, (t, _)) = opts.into_iter().find(|(name, _)| name.is_empty())?;
            // find the token in args by identity
            args.iter().find(|x| x.id() == t.id())
        }
        _ => None,
    }
}

pub(crate) fn get_command_name_and_token(direct: bool, t: &Token) -> (Option<String>, &Token) {
    let (name, token) = command_name_and_token(direct, t);
    (name.map(std::borrow::Cow::into_owned), token)
}

/// [`get_command_name_and_token`], with the name borrowed from the tree when
/// the command word is a single literal.
pub(crate) fn command_name_and_token(
    direct: bool,
    t: &Token,
) -> (Option<std::borrow::Cow<'_, str>>, &Token) {
    if let Some(cmd) = get_command(t)
        && let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner
        && let Some(w) = words.first()
        && let Some(s) = literal_text(w)
    {
        if !direct && let Some(actual) = get_effective_command_token(&s, words) {
            return (literal_text(actual), actual);
        }
        return (Some(s), w);
    }
    (None, t)
}

/// `getLiteralString w`, borrowed from the tree when `w` is a word of one
/// plain literal.
fn literal_text(w: &Token) -> Option<std::borrow::Cow<'_, str>> {
    if let InnerToken::T_NormalWord(parts) = &*w.inner
        && let [part] = parts.as_slice()
        && let InnerToken::T_Literal(s)
        | InnerToken::T_SingleQuoted(s)
        | InnerToken::T_ParamSubSpecialChar(s) = &*part.inner
    {
        return Some(std::borrow::Cow::Borrowed(s));
    }
    get_literal_string(w).map(std::borrow::Cow::Owned)
}

/// `getCommandName`.
pub(crate) fn get_command_name(t: &Token) -> Option<String> {
    get_command_name_and_token(false, t).0
}

/// `getCommandTokenOrThis`.
pub(crate) fn get_command_token_or_this(t: &Token) -> &Token {
    command_name_and_token(false, t).1
}

/// `getCommandBasename`.
pub(crate) fn get_command_basename(t: &Token) -> Option<String> {
    command_name_and_token(false, t)
        .0
        .map(|s| s.rsplit('/').next().unwrap_or(&s).to_string())
}

/// `isCommandMatch`.
pub(crate) fn is_command_match(t: &Token, matcher: impl Fn(&str) -> bool) -> bool {
    command_name_and_token(false, t)
        .0
        .is_some_and(|s| matcher(&s))
}

/// `isCommand token str` (also matches `/usr/bin/str`).
pub(crate) fn is_command(t: &Token, str: &str) -> bool {
    is_command_match(t, |cmd| {
        cmd.strip_suffix(str)
            .is_some_and(|dir| dir.is_empty() || dir.ends_with('/'))
    })
}

/// The flags of `getAllFlags`, for the words of a command.
pub(crate) fn command_flag_strings(words: &[Token]) -> Vec<String> {
    let flags = word_flags(words).into_iter();
    flags.map(|(_, flag)| flag).collect()
}

// helpers consolidated from the check batches (ports of AnalyzerLib)

/// The words after the command name of a `T_SimpleCommand`.
pub(crate) fn arguments(t: &Token) -> &[Token] {
    match &*t.inner {
        InnerToken::T_SimpleCommand { words, .. } => word_args(words),
        InnerToken::T_AnonymousFunction { arguments, .. } => arguments,
        _ => &[],
    }
}

/// The words behind the name that `getCommandName` gives: `-e` for `builtin set -e`.
pub(crate) fn effective_arguments(t: &Token) -> &[Token] {
    let name = get_command_token_or_this(t).id();
    let words = arguments(t);
    let at = words.iter().position(|word| word.id() == name);
    at.map_or(words, |at| &words[at + 1..])
}

/// `isUnqualifiedCommand token str` — exact command-name match.
pub(crate) fn is_unqualified_command(t: &Token, str: &str) -> bool {
    get_command_name(t).as_deref() == Some(str)
}

/// The names that `alias` with these arguments gives a meaning, each with its argument. A part that the
/// script doesn't show is a `-` in the name.
pub(crate) fn names_of_aliases(args: &[Token]) -> impl Iterator<Item = (String, &Token)> {
    args.iter().filter_map(|arg| {
        let text = get_literal_string_def("-", arg);
        let (name, _) = text.split_once('=')?;
        Some((name.to_string(), arg))
    })
}

pub(crate) fn head_id(t: &Token) -> Id {
    match &*t.inner {
        InnerToken::T_NormalWord(list) if !list.is_empty() => list[0].id(),
        _ => t.id(),
    }
}

/// `isTestCommand`.
pub(crate) fn is_test_command(mut t: &Token) -> bool {
    use InnerToken::T_Annotation;
    use InnerToken::T_Condition;
    use InnerToken::T_Redirecting;
    use InnerToken::T_SimpleCommand;
    loop {
        t = match &*t.inner {
            T_Condition { .. } => return true,
            T_SimpleCommand { .. } => return is_command(t, "test"),
            T_Redirecting { cmd, .. } => cmd,
            T_Annotation { token, .. } => token,
            _ => match only_command(t) {
                Some(command) => command,
                None => return false,
            },
        };
    }
}

/// `getLeadingFlags`: flags in the BSD way, up until the first non-flag argument or `--`.
pub(crate) fn get_leading_flags(t: &Token) -> Vec<(&Token, String)> {
    get_flags_until(&|x| x == "--" || !x.starts_with('-'), t)
}

pub(crate) fn simple_command_words(t: &Token) -> Option<&Vec<Token>> {
    let cmd = get_command(t)?;
    if let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner {
        Some(words)
    } else {
        None
    }
}

/// `hasFlag`.
pub(crate) fn has_flag(t: &Token, flag: &str) -> bool {
    get_all_flags(t).iter().any(|(_, f)| f == flag)
}

/// `isFlag`: word whose first part is a `-`-prefixed literal.
pub(crate) fn is_flag(t: &Token) -> bool {
    get_word_parts(t)
        .first()
        .is_some_and(|p| matches!(&*p.inner, InnerToken::T_Literal(s) if s.starts_with('-')))
}

/// `ShellCheck.ASTLib.isUnquotedFlag`.
pub(crate) fn is_unquoted_flag(t: &Token) -> bool {
    matches!(get_leading_unquoted_string(t), Some(s) if s.starts_with('-'))
}

/// `getCommandSequences`.
pub(crate) fn get_command_sequences(mut t: &Token) -> Vec<&[Token]> {
    use InnerToken::T_Annotation;
    use InnerToken::T_Backticked;
    use InnerToken::T_BraceGroup;
    use InnerToken::T_DollarBraceCommandExpansion;
    use InnerToken::T_DollarExpansion;
    use InnerToken::T_ForArithmetic;
    use InnerToken::T_ForIn;
    use InnerToken::T_IfExpression;
    use InnerToken::T_Script;
    use InnerToken::T_Subshell;
    use InnerToken::T_UntilExpression;
    use InnerToken::T_WhileExpression;
    while let T_Annotation { token, .. } = &*t.inner {
        t = token;
    }
    match &*t.inner {
        T_Script { commands, .. } => vec![&commands[..]],
        T_BraceGroup(cmds) | T_Subshell(cmds) | T_DollarExpansion(cmds) | T_Backticked(cmds) => {
            vec![&cmds[..]]
        }
        T_WhileExpression { condition, body } | T_UntilExpression { condition, body } => {
            vec![&condition[..], &body[..]]
        }
        T_ForIn { body, .. } | T_ForArithmetic { body, .. } => vec![&body[..]],
        T_IfExpression { clauses, elses } => {
            let mut out: Vec<&[Token]> = vec![];
            for (a, b) in clauses {
                out.push(&a[..]);
                out.push(&b[..]);
            }
            out.push(&elses[..]);
            out
        }
        T_DollarBraceCommandExpansion { list, .. } => vec![&list[..]],
        _ => vec![],
    }
}

// getOpts family

pub(crate) fn lookup(key: &str, flags: &[(String, (Token, Token))]) -> Option<(Token, Token)> {
    flags.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

pub(crate) fn get_gnu_opts(spec: &str, args: &[Token]) -> Option<Vec<(String, (Token, Token))>> {
    get_opts(true, false, spec, &[], args)
}

pub(crate) fn get_bsd_opts(spec: &str, args: &[Token]) -> Option<Vec<(String, (Token, Token))>> {
    get_opts(false, false, spec, &[], args)
}

fn build_flag_map(spec: &str, longopts: &[(String, bool)]) -> HashMap<String, bool> {
    let mut m: HashMap<String, bool> = HashMap::new();
    m.insert(String::new(), false);
    let chars: Vec<char> = spec.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if i + 1 < chars.len() && chars[i + 1] == ':' {
            m.insert(c.to_string(), true);
            i += 2;
        } else {
            m.insert(c.to_string(), false);
            i += 1;
        }
    }
    for (name, takes) in longopts {
        m.insert(name.clone(), *takes);
    }
    m
}

pub(crate) fn get_opts(
    gnu: bool,
    arbitrary_long_opts: bool,
    spec: &str,
    longopts: &[(String, bool)],
    args: &[Token],
) -> Option<Vec<(String, (Token, Token))>> {
    fn list_to_args(list: &[Token]) -> Vec<(String, (Token, Token))> {
        list.iter()
            .map(|x| (String::new(), (x.clone(), x.clone())))
            .collect()
    }

    // `process` and `shortToOpts` call each other once per argument and per
    // clustered flag, and each call prepends what it read. This loop reads the
    // arguments in order and appends instead. It returns `Nothing` wherever
    // either function would.
    let flag_map = build_flag_map(spec, longopts);
    let mut out = Vec::new();
    let mut args = args;
    loop {
        // process
        let Some((token, rest)) = args.split_first() else {
            return Some(out);
        };
        let s = get_literal_string_def("\0", token);
        if s == "--" {
            out.extend(list_to_args(rest));
            return Some(out);
        }
        if let Some(word) = s.strip_prefix("--") {
            // span (/= '=')
            let (name, arg) = word
                .find('=')
                .map_or((word, ""), |idx| (&word[..idx], &word[idx..]));
            let needs_arg = if arbitrary_long_opts {
                *flag_map.get(name).unwrap_or(&false)
            } else {
                *flag_map.get(name)?
            };
            if needs_arg && arg.is_empty() {
                let (argtok, rest2) = rest.split_first()?;
                out.push((name.to_string(), (token.clone(), argtok.clone())));
                args = rest2;
            } else {
                out.push((name.to_string(), (token.clone(), token.clone())));
                args = rest;
            }
        } else if let Some(opts) = s.strip_prefix('-') {
            // `'-':opts -> shortToOpts opts token rest` (also covers bare "-").
            let opts: Vec<char> = opts.chars().collect();
            args = rest;
            for (k, c) in opts.iter().enumerate() {
                let needs_arg = *flag_map.get(&c.to_string())?;
                if needs_arg && k + 1 == opts.len() {
                    let (next, rest2) = args.split_first()?;
                    out.push((c.to_string(), (token.clone(), next.clone())));
                    args = rest2;
                    break;
                }
                out.push((c.to_string(), (token.clone(), token.clone())));
                if needs_arg {
                    break;
                }
            }
        } else if gnu {
            out.push((String::new(), (token.clone(), token.clone())));
            args = rest;
        } else {
            out.extend(list_to_args(args));
            return Some(out);
        }
    }
}

/// `getGenericOpts`.
///
/// Upstream recurses once per argument, prepending what each one read; this
/// loop appends the same pairs in the same order.
pub(crate) fn get_generic_opts(args: &[Token]) -> Vec<(String, (Token, Token))> {
    let flag = |c: &char, token: &Token| (c.to_string(), (token.clone(), token.clone()));
    let mut out = Vec::new();
    let mut args = args;
    while let Some((token, rest)) = args.split_first() {
        let s = get_literal_string_def("\0", token);
        if s == "--" {
            out.extend(rest.iter().map(|c| (String::new(), (c.clone(), c.clone()))));
            break;
        }
        if let Some(word) = s.strip_prefix("--") {
            let name: String = word
                .chars()
                .take_while(|c| *c != '\0' && *c != '=')
                .collect();
            out.push((name, (token.clone(), token.clone())));
            args = rest;
            continue;
        }
        let Some(optstring) = s.strip_prefix('-') else {
            out.push((String::new(), (token.clone(), token.clone())));
            args = rest;
            continue;
        };
        // Only if not "--" (handled) — a bare "-" gives empty opts.
        let opt_chars: Vec<char> = optstring.chars().take_while(|c| *c != '\0').collect();
        match rest.first() {
            Some(next) if get_literal_string_def("\0", next).starts_with('-') => {
                out.extend(opt_chars.iter().map(|c| flag(c, token)));
                args = rest;
            }
            Some(next) => {
                if let Some((last, initial)) = opt_chars.split_last() {
                    out.extend(initial.iter().map(|c| flag(c, token)));
                    out.push((last.to_string(), (token.clone(), next.clone())));
                }
                args = &rest[1..];
            }
            None => {
                out.extend(opt_chars.iter().map(|c| flag(c, token)));
                break;
            }
        }
    }
    out
}

/// `getAssociativeArrays`: the names that `declare`, `local` or `typeset` gets
/// with `-A`, also behind `builtin` and `command`.
pub(crate) fn get_associative_arrays(root: &Token) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    root.visit_preorder(&mut |t| {
        if !matches!(&*t.inner, InnerToken::T_SimpleCommand { .. })
            || !matches!(
                command_name_and_token(false, t).0.as_deref(),
                Some("declare" | "local" | "typeset")
            )
        {
            return;
        }
        let flags = get_all_flags(t);
        if !flags.iter().any(|(_, flag)| flag == "A") {
            return;
        }
        names.extend(flags.iter().filter(|(_, flag)| flag.is_empty()).filter_map(
            |(argument, _)| {
                get_literal_string_ext(argument, &|part| match part {
                    InnerToken::T_Assignment { var, .. } => Some(var.clone()),
                    _ => None,
                })
            },
        ));
    });
    names
}
