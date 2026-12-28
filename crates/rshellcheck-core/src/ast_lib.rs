//! Port of selected `ShellCheck.ASTLib` helpers (grown as checks need them).

use crate::regex_lib::mk_regex;
use crate::script::tree::Annotation;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

/// `getLiteralString`: the literal string of a word, or None if any part is
/// non-literal (an expansion, glob, etc.).
#[must_use]
pub fn get_literal_string(t: &Token) -> Option<String> {
    get_literal_string_ext(t, &|_| None)
}

/// `getLiteralStringExt`: like `getLiteralString` but a fallback decides what
/// non-literal parts contribute (used e.g. to treat globs as "*").
pub fn get_literal_string_ext(
    t: &Token,
    fallback: &dyn Fn(&InnerToken) -> Option<String>,
) -> Option<String> {
    literal_string(
        t,
        &PartReaders {
            fallback,
            ansi_c: &decode_escapes,
        },
    )
}

/// How to read the parts of a word that `literal_string` can't take as they are.
struct PartReaders<'a> {
    fallback: &'a dyn Fn(&InnerToken) -> Option<String>,
    /// Reads the text between the quotes of `$'..'`.
    ansi_c: &'a dyn Fn(&str) -> String,
}

fn literal_string(t: &Token, readers: &PartReaders<'_>) -> Option<String> {
    // The walk visits the word's parts depth-first, left to right. When the
    // fallback declines a part, the whole string is `Nothing`.
    fn go(t: &Token, readers: &PartReaders<'_>, out: &mut String, budget: usize) -> Option<()> {
        let Some(budget) = budget.checked_sub(1) else {
            return listed(t, readers, out);
        };
        match &*t.inner {
            InnerToken::T_NormalWord(parts)
            | InnerToken::T_DoubleQuoted(parts)
            | InnerToken::T_DollarDoubleQuoted(parts)
            | InnerToken::TA_Expansion(parts) => {
                for p in parts {
                    go(p, readers, out, budget)?;
                }
                Some(())
            }
            other => part(other, readers, out),
        }
    }
    // The same walk with every pending part on a work list.
    fn listed(t: &Token, readers: &PartReaders<'_>, out: &mut String) -> Option<()> {
        let mut pending = vec![t];
        while let Some(t) = pending.pop() {
            match &*t.inner {
                InnerToken::T_NormalWord(parts)
                | InnerToken::T_DoubleQuoted(parts)
                | InnerToken::T_DollarDoubleQuoted(parts)
                | InnerToken::TA_Expansion(parts) => pending.extend(parts.iter().rev()),
                other => part(other, readers, out)?,
            }
        }
        Some(())
    }
    // A part that holds no other parts.
    fn part(t: &InnerToken, readers: &PartReaders<'_>, out: &mut String) -> Option<()> {
        match t {
            InnerToken::T_Literal(s)
            | InnerToken::T_SingleQuoted(s)
            | InnerToken::T_ParamSubSpecialChar(s) => out.push_str(s),
            InnerToken::T_DollarSingleQuoted(s) => out.push_str(&(readers.ansi_c)(s)),
            other => out.push_str(&(readers.fallback)(other)?),
        }
        Some(())
    }
    let mut out = String::new();
    go(t, readers, &mut out, crate::script::tree::RECURSION_BUDGET)?;
    Some(out)
}

/// The value of a word without expansions, to compare with another one from the same script.
///
/// Shells read some escapes in `$'..'` differently, such as `\cA`. A string with one stays as it
/// is written, between two NULs, so it only equals the same text. With `control_characters`,
/// `\c` and a letter is the control character that bash reads there.
#[must_use]
pub(crate) fn comparable_literal_string(t: &Token, control_characters: bool) -> Option<String> {
    let ansi_c = |s: &str| {
        let decoded = decode(s, control_characters);
        if decoded.shells_agree {
            decoded.text
        } else {
            format!("\0{s}\0")
        }
    };
    literal_string(
        t,
        &PartReaders {
            fallback: &|_| None,
            ansi_c: &ansi_c,
        },
    )
}

/// `$'..'` decoding, after `decodeEscapes` from `getLiteralStringExt`.
///
/// `\x` reads up to 2 hex digits, `\u` up to 4 and `\U` up to 8. An octal escape reads up to 3
/// digits, modulo 256. Other escapes, and those without digits, stay as they are written.
/// There is no `\c` (control char) case.
#[must_use]
pub fn decode_escapes(s: &str) -> String {
    decode(s, false).text
}

struct Decoded {
    text: String,
    /// Whether bash, ksh, mksh and zsh all read the string as `text`.
    shells_agree: bool,
}

fn decode(s: &str, control_characters: bool) -> Decoded {
    let mut text = String::new();
    let mut shells_agree = true;
    let mut rest = s;
    while let Some(at) = rest.find('\\') {
        text.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let Some(c) = rest.chars().next() else {
            text.push('\\');
            shells_agree = false;
            break;
        };
        let after = &rest[c.len_utf8()..];
        if let Some(simple) = simple_escape(c) {
            text.push(simple);
            rest = after;
            continue;
        }
        if control_characters
            && c == 'c'
            && let Some(letter) = after.bytes().next().filter(u8::is_ascii_alphabetic)
        {
            text.push(char::from(letter.to_ascii_uppercase() & 0x1F));
            rest = &after[1..];
            continue;
        }
        let (digits, radix, width) = match c {
            'x' => (after, 16, 2),
            'u' => (after, 16, 4),
            'U' => (after, 16, 8),
            _ => (rest, 8, 3),
        };
        let count = digits
            .chars()
            .take(width)
            .take_while(|digit| digit.is_digit(radix))
            .count();
        let Ok(value) = u32::from_str_radix(&digits[..count], radix) else {
            text.push('\\');
            text.push(c);
            shells_agree = false;
            rest = after;
            continue;
        };
        rest = &digits[count..];
        let highest_shared = if matches!(c, 'u' | 'U') { 0xFFFF } else { 0x7F };
        // ksh93 and mksh read every hex digit after `\x`.
        let goes_on = c == 'x' && rest.starts_with(|next: char| next.is_ascii_hexdigit());
        shells_agree &= (1..=highest_shared).contains(&value) && !goes_on;
        // Haskell's `chr` accepts surrogates and fails past U+10FFFF. Both contribute nothing here.
        match char::from_u32(if radix == 8 { value % 256 } else { value }) {
            Some(decoded) => text.push(decoded),
            None => shells_agree = false,
        }
    }
    text.push_str(rest);
    Decoded { text, shells_agree }
}

const fn simple_escape(c: char) -> Option<char> {
    Some(match c {
        'a' => '\u{07}',
        'b' => '\u{08}',
        'e' | 'E' => '\u{1B}',
        'f' => '\u{0C}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\u{0B}',
        '\\' | '\'' | '"' | '?' => c,
        _ => return None,
    })
}

/// Whether the shell that runs `t` runs what `t` holds, itself and whatever happened before.
pub(crate) fn always_runs_what_it_holds(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_Script { .. }
        | InnerToken::T_Annotation { .. }
        | InnerToken::T_BraceGroup(_)
        | InnerToken::T_Include(_)
        | InnerToken::T_SourceCommand { .. }
        | InnerToken::T_Redirecting { .. }
        | InnerToken::T_Banged(_) => true,
        InnerToken::T_Pipeline { commands, .. } => commands.len() == 1,
        _ => false,
    }
}

/// `oversimplify`: flatten a token to its most literal string forms.
///
/// Faithful to `ShellCheck.ASTLib.oversimplify`: words concatenate their parts,
/// expansions become `"${VAR}"`, globs and literals pass through, and a
/// single-element pipeline / redirected / annotated command is looked through.
/// This is the single implementation in the crate; `cfg::oversimplify`
/// delegates here.
pub fn oversimplify(t: &Token) -> Vec<String> {
    use InnerToken::T_Annotation;
    use InnerToken::T_Backticked;
    use InnerToken::T_DollarArithmetic;
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DollarExpansion;
    use InnerToken::T_DollarSingleQuoted;
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_Glob;
    use InnerToken::T_Literal;
    use InnerToken::T_NormalWord;
    use InnerToken::T_ParamSubSpecialChar;
    use InnerToken::T_Pipeline;
    use InnerToken::T_Redirecting;
    use InnerToken::T_SimpleCommand;
    use InnerToken::T_SingleQuoted;
    use InnerToken::TA_Expansion;
    use InnerToken::TA_Sequence;
    /// Evaluate a token, or fold everything produced since `start` into one
    /// string (`[concat $ concatMap oversimplify l]`).
    enum Step<'a> {
        Eval(&'a Token),
        Join(usize),
    }
    // Every case concatenates the results of its children. The whole walk
    // therefore appends its results to one list in order.
    let mut out: Vec<String> = Vec::new();
    let mut pending = vec![Step::Eval(t)];
    while let Some(step) = pending.pop() {
        let t = match step {
            Step::Join(start) => {
                let joined: String = out.drain(start..).collect();
                out.push(joined);
                continue;
            }
            Step::Eval(t) => t,
        };
        match &*t.inner {
            T_NormalWord(l) | T_DoubleQuoted(l) => {
                pending.push(Step::Join(out.len()));
                pending.extend(l.iter().rev().map(Step::Eval));
            }
            T_SingleQuoted(s)
            | T_Glob(s)
            | T_Literal(s)
            | T_ParamSubSpecialChar(s)
            | T_DollarSingleQuoted(s) => out.push(s.clone()),
            T_DollarBraced { .. }
            | T_DollarArithmetic(_)
            | T_DollarExpansion(_)
            | T_Backticked(_) => out.push("${VAR}".to_string()),
            T_Pipeline { commands, .. } if commands.len() == 1 => {
                pending.push(Step::Eval(&commands[0]));
            }
            T_SimpleCommand { words, .. } => pending.extend(words.iter().rev().map(Step::Eval)),
            T_Redirecting { cmd, .. } => pending.push(Step::Eval(cmd)),
            T_Annotation { token, .. } => pending.push(Step::Eval(token)),
            // Workaround for `let "foo = bar"` parsing (as in the Haskell source).
            TA_Sequence(seq) if seq.len() == 1 && matches!(&*seq[0].inner, TA_Expansion(_)) => {
                if let TA_Expansion(v) = &*seq[0].inner {
                    pending.extend(v.iter().rev().map(Step::Eval));
                }
            }
            _ => {}
        }
    }
    out
}

/// `onlyLiteralString = getLiteralStringDef ""`: definitely get a literal
/// string, treating every non-literal part as the empty string.
#[must_use]
pub fn only_literal_string(t: &Token) -> String {
    get_literal_string_ext(t, &|_| Some(String::new())).unwrap_or_default()
}

/// `braceExpand`: return the list of `T_NormalWord`s that a word would produce
/// under brace expansion.
///
/// For each part, a `T_BraceExpansion` chooses one of its
/// elements (recursively expanded) while any other part passes through
/// unchanged; the result is the cartesian product, capped at 1000 like Haskell's
/// `take 1000`. Non-`T_NormalWord` input returns the single token. The produced
/// words reuse the original word's id.
#[must_use]
pub fn brace_expand(word: &Token) -> Vec<Token> {
    // A brace element is itself a word to expand, and nested braces form a
    // tree. The expansion runs bottom-up. It first lists every word, parents
    // before their elements, and then expands the words in reverse order.
    // Each word finds the expansions of its elements already done.
    let mut words = Vec::new();
    let mut pending = vec![word];
    while let Some(w) = pending.pop() {
        words.push(w);
        if let InnerToken::T_NormalWord(list) = &*w.inner {
            for part in list {
                if let InnerToken::T_BraceExpansion(items) = &*part.inner {
                    pending.extend(items);
                }
            }
        }
    }
    let mut expanded: std::collections::HashMap<*const Token, Vec<Token>> =
        std::collections::HashMap::new();
    for w in words.into_iter().rev() {
        let result = brace_expand_word(w, &expanded);
        expanded.insert(std::ptr::from_ref(w), result);
    }
    expanded
        .remove(&std::ptr::from_ref(word))
        .unwrap_or_default()
}

/// One step of [`brace_expand`]: `word`'s expansion, given those of the
/// words inside its brace expansions.
fn brace_expand_word(
    word: &Token,
    expanded: &std::collections::HashMap<*const Token, Vec<Token>>,
) -> Vec<Token> {
    let (id, list) = match &*word.inner {
        InnerToken::T_NormalWord(list) => (word.id, list),
        _ => return vec![word.clone()],
    };
    // Cartesian product over the parts, in Haskell list-monad order.
    let mut results: Vec<Vec<Token>> = vec![Vec::new()];
    for part in list {
        let choices = part_choices(part, expanded);
        let mut next: Vec<Vec<Token>> = Vec::new();
        'outer: for acc in &results {
            for ch in &choices {
                let mut v = acc.clone();
                v.push(ch.clone());
                next.push(v);
                if next.len() >= 1000 {
                    break 'outer;
                }
            }
        }
        results = next;
    }
    results
        .into_iter()
        .take(1000)
        .map(|items| Token::new(id, InnerToken::T_NormalWord(items)))
        .collect()
}

/// The list of alternative tokens a single word-part contributes to brace
/// expansion: a `T_BraceExpansion` yields, for each of its element words, all of
/// that element's own brace-expanded `T_NormalWord`s; anything else yields itself.
fn part_choices(
    part: &Token,
    expanded: &std::collections::HashMap<*const Token, Vec<Token>>,
) -> Vec<Token> {
    match &*part.inner {
        InnerToken::T_BraceExpansion(items) => items
            .iter()
            .flat_map(|item| {
                expanded
                    .get(&std::ptr::from_ref(item))
                    .cloned()
                    .unwrap_or_default()
            })
            .collect(),
        _ => vec![part.clone()],
    }
}

/// `basename = reverse . takeWhile (/= '/') . reverse`: the part after the
/// last `/` (the whole string if there is none).
pub(crate) fn basename(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

/// `executableFromShebang`: extract the interpreter name from a shebang string.
pub fn executable_from_shebang(sb: &str) -> String {
    use std::sync::OnceLock;
    static ENV_RE: OnceLock<regex::Regex> = OnceLock::new();
    if let Some((first, rest)) = sb.trim_start().split_once(char::is_whitespace)
        && basename(first) == "env"
        && let Some(executable) = from_split_env(rest)
    {
        return executable;
    }
    // `re = mkRegex "/env +(-S|--split-string=?)? *(.*)"`, unanchored and
    // applied to the whole string, so it is the *path* `/env` that selects the
    // env form -- not the word `env` appearing anywhere. `#!n\tenv bash` is an
    // interpreter called `n`, not bash.
    let env_re = ENV_RE.get_or_init(|| mk_regex(r"/env +(-S|--split-string=?)? *(.*)"));
    if let Some(caps) = env_re.captures(sb) {
        let rest = caps.get(2).map_or("", |m| m.as_str());
        let args: Vec<&str> = rest.split_whitespace().collect();
        return from_env_args(&args);
    }
    let words: Vec<&str> = sb.split_whitespace().collect();
    match words.as_slice() {
        [] => String::new(),
        [x] => basename(x),
        [first, second, ..] if basename(first) == "busybox" => match basename(second).as_str() {
            "sh" => "busybox sh".to_string(),
            "ash" => "busybox ash".to_string(),
            other => other.to_string(),
        },
        // `(first:args) | basename first == "env" -> fromEnvArgs args`: only
        // the leading word counts, and only once the regex above has declined.
        [first, args @ ..] if basename(first) == "env" => from_env_args(args),
        [first, ..] => basename(first),
    }
}

/// Decode an explicit split-string payload before selecting its interpreter.
/// Other env invocations retain the upstream interpretation below.
fn from_split_env(mut rest: &str) -> Option<String> {
    loop {
        rest = rest.trim_start();
        let (word, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        // `-S` can end a group of flags, as in `-iS`.
        let flags = rest
            .strip_prefix('-')
            .map(|flags| flags.trim_start_matches(['i', 'v', '0']));
        let payload = flags
            .and_then(|flags| flags.strip_prefix('S'))
            .or_else(|| rest.strip_prefix("--split-string="))
            .or_else(|| (word == "--split-string").then_some(tail));
        if let Some(payload) = payload {
            let words = crate::script::env_split::split_prefix(payload);
            if let Some(program) = program_of_env(&words) {
                return Some(basename(program)).filter(|name| !name.is_empty());
            }
            // The program comes from a variable, so its name is unknown. Otherwise `env` starts no
            // shell: the text is as upstream reads it, and no name of an interpreter.
            return crate::script::env_split::stops_at_an_expansion(payload).then(String::new);
        }
        if !ENV_FLAGS.contains(&word) {
            return None;
        }
        rest = tail;
    }
}

/// The options of `env` that only change how it runs the program.
pub(crate) const ENV_FLAGS: [&str; 4] = ["-i", "--ignore-environment", "-v", "--debug"];

/// The program that `env` runs for these words: the first one that is no option, no operand of one
/// and no `VAR=val`. ShellCheck takes the `X` in `env -S -u X bash` for it.
fn program_of_env(words: &[String]) -> Option<&str> {
    let mut words = words.iter().map(String::as_str).peekable();
    while let Some(option) = words.next_if(|word| word.starts_with('-')) {
        // The operand can also follow in the same word, as in `-uX` and `--unset=X`.
        let takes_the_next_word = matches!(option, "--unset" | "--chdir" | "--argv0")
            || (!option.starts_with("--")
                && option.find(['u', 'C', 'a']) == Some(option.len() - 1));
        if takes_the_next_word {
            words.next();
        }
    }
    words.find(|word| !word.contains('='))
}

/// `fromEnvArgs args = fromMaybe "" $ find (notElem '=') $ skipFlags args`.
///
/// Drop the leading flags, then take the first argument that is not a `VAR=val`
/// assignment. The word is returned as written -- upstream applies no
/// `basename` here, so `env /bin/bash` yields `/bin/bash` and is unrecognized.
fn from_env_args(args: &[&str]) -> String {
    args.iter()
        .skip_while(|a| a.starts_with('-'))
        .find(|a| !a.contains('='))
        .map_or_else(String::new, |a| (*a).to_string())
}

// helpers consolidated from the check batches (ports of ASTLib)

/// `getWordParts`.
pub(crate) fn get_word_parts(t: &Token) -> Vec<&Token> {
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_NormalWord;
    use InnerToken::TA_Expansion;
    let mut out = Vec::new();
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            T_NormalWord(l) | TA_Expansion(l) => pending.extend(l.iter().rev()),
            T_DoubleQuoted(l) => out.extend(l),
            _ => out.push(t),
        }
    }
    out
}

pub(crate) fn has_split_range(l: &[Token]) -> bool {
    let after: Vec<&Token> = l
        .iter()
        .skip_while(|t| !matches!(&*t.inner, InnerToken::T_Literal(s) if s == "["))
        .collect();
    after
        .iter()
        .any(|t| matches!(&*t.inner, InnerToken::T_Literal(s) if s.contains(']')))
}

/// Faithful port of `ShellCheck.ASTLib.isGlob`.
pub(crate) fn is_glob(t: &Token) -> bool {
    use InnerToken::T_Extglob;
    use InnerToken::T_Glob;
    use InnerToken::T_NormalWord;
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            T_Extglob { .. } | T_Glob(_) => return true,
            T_NormalWord(l) if has_split_range(l) => return true,
            T_NormalWord(l) => pending.extend(l),
            _ => {}
        }
    }
    false
}

/// `isFlag`: word whose first part is a `-`-prefixed literal.
pub(crate) fn is_flag(t: &Token) -> bool {
    get_word_parts(t)
        .first()
        .is_some_and(|p| matches!(&*p.inner, InnerToken::T_Literal(s) if s.starts_with('-')))
}

/// Faithful port of `ShellCheck.ASTLib.isConstant`.
pub(crate) fn is_constant(token: &Token) -> bool {
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_Literal;
    use InnerToken::T_NormalWord;
    use InnerToken::T_SingleQuoted;
    let mut pending = vec![token];
    while let Some(token) = pending.pop() {
        match &*token.inner {
            // This ignores some cases like ~"foo": a word whose first part is a
            // literal starting with '~' is treated as non-constant.
            T_NormalWord(l) => {
                if let Some(first) = l.first()
                    && let T_Literal(s) = &*first.inner
                    && s.starts_with('~')
                {
                    return false;
                }
                pending.extend(l);
            }
            T_DoubleQuoted(l) => pending.extend(l),
            T_SingleQuoted(_) | T_Literal(_) => {}
            _ => return false,
        }
    }
    true
}

/// `getLeadingUnquotedString`.
pub(crate) fn get_leading_unquoted_string(t: &Token) -> Option<String> {
    if let InnerToken::T_NormalWord(list) = &*t.inner
        && let Some((first, rest)) = list.split_first()
        && let InnerToken::T_Literal(s) = &*first.inner
    {
        let mut out = s.clone();
        for p in rest {
            match &*p.inner {
                InnerToken::T_Literal(s2) => out.push_str(s2),
                _ => break,
            }
        }
        return Some(out);
    }
    None
}

/// `ShellCheck.ASTLib.isUnquotedFlag`.
pub(crate) fn is_unquoted_flag(t: &Token) -> bool {
    matches!(get_leading_unquoted_string(t), Some(s) if s.starts_with('-'))
}

/// `isLiteral t = isJust $ getLiteralString t`.
pub(crate) fn is_literal(t: &Token) -> bool {
    get_literal_string(t).is_some()
}

/// `isOnlyRedirection` (`ASTLib`).
pub(crate) fn is_only_redirection(mut t: &Token) -> bool {
    loop {
        t = match &*t.inner {
            InnerToken::T_Pipeline { commands, .. } if commands.len() == 1 => &commands[0],
            InnerToken::T_Annotation { token, .. } => token,
            InnerToken::T_Redirecting { redirs, cmd } if !redirs.is_empty() => cmd,
            InnerToken::T_SimpleCommand { assignments, words } => {
                return assignments.is_empty() && words.is_empty();
            }
            _ => return false,
        };
    }
}

/// `isAssignment`.
pub(crate) fn is_assignment(mut t: &Token) -> bool {
    loop {
        t = match &*t.inner {
            InnerToken::T_Redirecting { cmd, .. } => cmd,
            InnerToken::T_SimpleCommand { assignments, words } => {
                return !assignments.is_empty() && words.is_empty();
            }
            InnerToken::T_Assignment { .. } => return true,
            InnerToken::T_Annotation { token, .. } => token,
            _ => return false,
        };
    }
}

/// The `#!` line of the script. The shell doesn't read the one of a sourced file.
pub(crate) fn script_shebang(mut root: &Token) -> Option<&str> {
    loop {
        root = match &*root.inner {
            InnerToken::T_Annotation { token, .. } => token,
            InnerToken::T_Script { shebang, .. } => {
                return match &*shebang.inner {
                    InnerToken::T_Literal(line) => Some(line),
                    _ => None,
                };
            }
            _ => return None,
        };
    }
}

/// `isFunction`.
pub(crate) fn is_function(t: &Token) -> bool {
    matches!(&*t.inner, InnerToken::T_Function { .. })
}

/// `isQuotes` (`ASTLib`).
pub(crate) fn is_quotes(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_DoubleQuoted(_) | InnerToken::T_SingleQuoted(_)
    )
}

/// `isAnnotationIgnoringCode code t`.
#[must_use]
pub fn is_annotation_ignoring_code(code: i64, t: &Token) -> bool {
    if let InnerToken::T_Annotation { annotations, .. } = &*t.inner {
        annotations.iter().any(|a| match a {
            Annotation::DisableComment(from, to) => code >= *from && code < *to,
            _ => false,
        })
    } else {
        false
    }
}

/// `escapeForMessage` (`e4m`).
pub(crate) fn e4m(s: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{1B}' => out.push_str("\\e"),
            _ => {
                let should_escape = c.is_control() || (!c.is_ascii() && !c.is_alphabetic());
                if should_escape {
                    let n = c as u32;
                    if n < 256 {
                        let _ = write!(out, "\\x{n:02X}");
                    } else {
                        let _ = write!(out, "\\U{n:04X}");
                    }
                } else {
                    out.push(c);
                }
            }
        }
    }
    out
}

/// `ShellCheck.ASTLib.isCommandSubstitution`.
pub(crate) fn is_command_substitution(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_DollarExpansion(_)
            | InnerToken::T_DollarBraceCommandExpansion { .. }
            | InnerToken::T_Backticked(_)
    )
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

/// `getLiteralStringDef def`: the literal string of a word, with `def` standing in for every non-literal part.
pub(crate) fn get_literal_string_def(def: &str, t: &Token) -> String {
    get_literal_string_ext(t, &|_| Some(def.to_string())).unwrap_or_default()
}

/// `willSplit`.
pub(crate) fn will_split(t: &Token) -> bool {
    use InnerToken::T_Backticked;
    use InnerToken::T_BraceExpansion;
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DollarExpansion;
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_Extglob;
    use InnerToken::T_Glob;
    use InnerToken::T_NormalWord;
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            T_DollarBraced { .. }
            | T_DollarExpansion(_)
            | T_Backticked(_)
            | T_BraceExpansion(_)
            | T_Glob(_)
            | T_Extglob { .. } => return true,
            T_DoubleQuoted(l)
                if l.iter()
                    .any(crate::facts::control_flow::will_become_multiple_args) =>
            {
                return true;
            }
            T_NormalWord(l) => pending.extend(l),
            _ => {}
        }
    }
    false
}

/// `isQuoteableExpansion`.
pub(crate) fn is_quoteable_expansion(t: &Token) -> bool {
    matches!(&*t.inner, InnerToken::T_DollarBraced { .. }) || is_command_substitution(t)
}

/// `concat $ oversimplify t`, the form nearly every caller wants.
pub(crate) fn oversimplify_concat(t: &Token) -> String {
    let mut out = String::new();
    oversimplify_into(t, &mut out, crate::script::tree::RECURSION_BUDGET);
    out
}

/// Appends `concat $ oversimplify t` to `out`. The walk descends `budget`
/// levels on the call stack and hands deeper tokens to [`oversimplify`].
fn oversimplify_into(t: &Token, out: &mut String, budget: usize) {
    use InnerToken::T_Annotation;
    use InnerToken::T_Backticked;
    use InnerToken::T_DollarArithmetic;
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DollarExpansion;
    use InnerToken::T_DollarSingleQuoted;
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_Glob;
    use InnerToken::T_Literal;
    use InnerToken::T_NormalWord;
    use InnerToken::T_ParamSubSpecialChar;
    use InnerToken::T_Pipeline;
    use InnerToken::T_Redirecting;
    use InnerToken::T_SimpleCommand;
    use InnerToken::T_SingleQuoted;
    use InnerToken::TA_Expansion;
    use InnerToken::TA_Sequence;
    let Some(budget) = budget.checked_sub(1) else {
        out.extend(oversimplify(t));
        return;
    };
    match &*t.inner {
        T_NormalWord(l) | T_DoubleQuoted(l) => {
            for c in l {
                oversimplify_into(c, out, budget);
            }
        }
        T_SingleQuoted(s)
        | T_Glob(s)
        | T_Literal(s)
        | T_ParamSubSpecialChar(s)
        | T_DollarSingleQuoted(s) => out.push_str(s),
        T_DollarBraced { .. } | T_DollarArithmetic(_) | T_DollarExpansion(_) | T_Backticked(_) => {
            out.push_str("${VAR}");
        }
        T_Pipeline { commands, .. } if commands.len() == 1 => {
            oversimplify_into(&commands[0], out, budget);
        }
        T_SimpleCommand { words, .. } => {
            for w in words {
                oversimplify_into(w, out, budget);
            }
        }
        T_Redirecting { cmd, .. } => oversimplify_into(cmd, out, budget),
        T_Annotation { token, .. } => oversimplify_into(token, out, budget),
        // Workaround for `let "foo = bar"` parsing (as in the Haskell source).
        TA_Sequence(seq) if seq.len() == 1 && matches!(&*seq[0].inner, TA_Expansion(_)) => {
            if let TA_Expansion(v) = &*seq[0].inner {
                for c in v {
                    oversimplify_into(c, out, budget);
                }
            }
        }
        _ => {}
    }
}

/// `getTrailingUnquotedLiteral`: the word's last part, when it is an unquoted
/// literal.
#[must_use]
pub fn get_trailing_unquoted_literal(t: &Token) -> Option<&Token> {
    if let InnerToken::T_NormalWord(list) = t.inner() {
        let last = list.last()?;
        if matches!(last.inner(), InnerToken::T_Literal(_)) {
            return Some(last);
        }
    }
    None
}

/// The commands that make the variables that they name local to `t`.
pub(crate) fn commands_for_locals(dialect: Dialect, t: &Token) -> &'static [&'static str] {
    match &*t.inner {
        // In ksh93, `typeset` does so only in a function with the keyword. It has no `local`, and a
        // script that uses it means one.
        InnerToken::T_Function { keyword: false, .. } if dialect == Dialect::Ksh => &["local"],
        InnerToken::T_Function { .. }
        | InnerToken::T_AnonymousFunction { .. }
        | InnerToken::T_BatsTest { .. } => &["local", "declare", "typeset"],
        _ => &[],
    }
}

/// `isArrayExpansion`.
pub(crate) fn is_array_expansion(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_DollarBraced { op, .. } => {
            let s = oversimplify_concat(op);
            s.starts_with('@') || (!s.starts_with('#') && s.contains("[@]"))
        }
        _ => false,
    }
}

/// `isClosingFileOp`: `>&-` or `<&-`.
pub(crate) fn is_closing_file_op(op: &Token) -> bool {
    match &*op.inner {
        InnerToken::T_IoDuplicate { op: inner, num } if num == "-" => {
            matches!(
                &*inner.inner,
                InnerToken::T_GREATAND | InnerToken::T_LESSAND
            )
        }
        _ => false,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::facts::control_flow::get_braced_modifier;
    use crate::facts::control_flow::get_braced_reference;
    use crate::facts::control_flow::get_index_references;
    use crate::facts::control_flow::get_offset_references;
    use crate::facts::control_flow::is_variable_name;
    use crate::script::tree::Id;
    use crate::script::tree::InnerToken;
    use crate::script::tree::Token;
    use crate::shells::dialect::Dialect;

    fn lit(s: &str) -> Token {
        Token::new(Id(0), InnerToken::T_Literal(s.to_string()))
    }

    fn dsq(s: &str) -> Token {
        Token::new(Id(0), InnerToken::T_DollarSingleQuoted(s.to_string()))
    }

    #[test]
    fn prop_getLiteralString1() {
        assert_eq!(get_literal_string(&dsq("\\x01")).as_deref(), Some("\u{1}"));
    }

    #[test]
    fn prop_getLiteralString2() {
        assert_eq!(get_literal_string(&dsq("\\xyz")).as_deref(), Some("\\xyz"));
    }

    #[test]
    fn prop_getLiteralString3() {
        assert_eq!(get_literal_string(&dsq("\\x1")).as_deref(), Some("\u{1}"));
    }

    #[test]
    fn prop_getLiteralString4() {
        assert_eq!(get_literal_string(&dsq("\\x1y")).as_deref(), Some("\u{1}y"));
    }

    #[test]
    fn prop_getLiteralString5() {
        assert_eq!(get_literal_string(&dsq("\\xy")).as_deref(), Some("\\xy"));
    }

    #[test]
    fn prop_getLiteralString6() {
        assert_eq!(get_literal_string(&dsq("\\x")).as_deref(), Some("\\x"));
    }

    #[test]
    fn prop_getLiteralString7() {
        assert_eq!(get_literal_string(&dsq("\\1x")).as_deref(), Some("\u{1}x"));
    }

    #[test]
    fn prop_getLiteralString8() {
        assert_eq!(get_literal_string(&dsq("\\12x")).as_deref(), Some("\u{a}x"));
    }

    #[test]
    fn prop_getLiteralString9() {
        assert_eq!(
            get_literal_string(&dsq("\\123x")).as_deref(),
            Some("\u{53}x")
        );
    }

    #[test]
    fn prop_getLiteralString10() {
        assert_eq!(
            get_literal_string(&dsq("\\1234")).as_deref(),
            Some("\u{53}4")
        );
    }

    #[test]
    fn prop_getLiteralString11() {
        assert_eq!(get_literal_string(&dsq("\\1")).as_deref(), Some("\u{1}"));
    }

    #[test]
    fn prop_getLiteralString12() {
        assert_eq!(get_literal_string(&dsq("\\12")).as_deref(), Some("\u{a}"));
    }

    #[test]
    fn prop_getLiteralString13() {
        assert_eq!(get_literal_string(&dsq("\\123")).as_deref(), Some("\u{53}"));
    }

    #[test]
    fn prop_getLiteralString14() {
        assert_eq!(
            get_literal_string(&dsq("\\e[1mfoo\\E[0mbar")).as_deref(),
            Some("\u{1b}[1mfoo\u{1b}[0mbar")
        );
    }

    #[test]
    fn prop_getLiteralString15() {
        assert_eq!(get_literal_string(&dsq("\\?")).as_deref(), Some("?"));
    }

    #[test]
    fn prop_getLiteralString16() {
        assert_eq!(get_literal_string(&dsq("\\u9")).as_deref(), Some("\t"));
    }

    #[test]
    fn prop_getLiteralString17() {
        assert_eq!(get_literal_string(&dsq("\\u2F")).as_deref(), Some("/"));
    }

    #[test]
    fn prop_getLiteralString18() {
        assert_eq!(
            get_literal_string(&dsq("\\u100")).as_deref(),
            Some("\u{100}")
        );
    }

    #[test]
    fn prop_getLiteralString19() {
        assert_eq!(
            get_literal_string(&dsq("\\u1d00")).as_deref(),
            Some("\u{1d00}")
        );
    }

    #[test]
    fn prop_getLiteralString20() {
        assert_eq!(
            get_literal_string(&dsq("\\u1D56C")).as_deref(),
            Some("\u{1d56}C")
        );
    }

    #[test]
    fn prop_getLiteralString21() {
        assert_eq!(get_literal_string(&dsq("\\U9z")).as_deref(), Some("\tz"));
    }

    #[test]
    fn prop_getLiteralString22() {
        assert_eq!(
            get_literal_string(&dsq("\\u1d00.")).as_deref(),
            Some("\u{1d00}.")
        );
    }

    #[test]
    fn prop_getLiteralString23() {
        assert_eq!(
            get_literal_string(&dsq("\\U1D56C")).as_deref(),
            Some("\u{1d56c}")
        );
    }

    #[test]
    fn get_literal_string_keeps_unrecognised_escapes() {
        for (src, want) in [
            ("plain text", "plain text"),
            ("\\cA", "\\cA"),
            ("\\8", "\\8"),
            ("\\", "\\"),
            ("a\\", "a\\"),
            ("\\n\\t\\r\\a\\b\\v\\f", "\n\t\r\u{7}\u{8}\u{b}\u{c}"),
            ("\\\\\\'\\\"", "\\'\""),
        ] {
            assert_eq!(
                get_literal_string(&dsq(src)).as_deref(),
                Some(want),
                "for {src:?}"
            );
        }
    }

    // The decoded value is what a surrounding word reports, too.
    #[test]
    fn an_escape_after_a_short_one_is_decoded() {
        for (escaped, decoded) in [
            ("\\x1\\n", "\u{1}\n"),
            ("\\1\\n", "\u{1}\n"),
            ("\\u41\\t", "A\t"),
            ("\\u", "\\u"),
            ("\\Uz", "\\Uz"),
            ("\\U110000z", "z"),
            ("\\é", "\\é"),
        ] {
            assert_eq!(decode_escapes(escaped), decoded, "{escaped}");
        }
    }

    #[test]
    fn only_the_same_text_equals_an_escape_that_shells_read_differently() {
        for escaped in [
            "\\cA", "\\x", "\\z", "\\0", "\\400", "\\x80", "\\x414", "\\U1F600", "\\uD800",
        ] {
            assert_eq!(
                comparable_literal_string(&dsq(escaped), false),
                Some(format!("\0{escaped}\0"))
            );
        }
        for (escaped, decoded) in [
            ("\\x41z", "Az"),
            ("\\1012", "A2"),
            ("\\u00e9", "é"),
            ("\\e", "\u{1b}"),
        ] {
            assert_eq!(
                comparable_literal_string(&dsq(escaped), false).as_deref(),
                Some(decoded)
            );
        }
    }

    /// Bash gives the letter's code and 0x1f for `\c` and a letter, in upper and lower case.
    #[test]
    fn a_control_character_is_decoded_as_bash_reads_it() {
        for (escaped, decoded) in [
            ("\\cA", "\u{1}"),
            ("\\ca", "\u{1}"),
            ("\\cJx", "\nx"),
            ("\\cZ\\x41", "\u{1a}A"),
        ] {
            assert_eq!(
                comparable_literal_string(&dsq(escaped), true).as_deref(),
                Some(decoded)
            );
        }
        for escaped in ["\\c", "\\c@", "\\c?", "\\c1", "\\cA\\x80"] {
            assert_eq!(
                comparable_literal_string(&dsq(escaped), true),
                Some(format!("\0{escaped}\0"))
            );
        }
    }

    #[test]
    fn dollar_single_quoted_decodes_inside_words() {
        let word = Token::new(
            Id(1),
            InnerToken::T_NormalWord(vec![dsq("\\x65cho"), lit("!")]),
        );
        assert_eq!(get_literal_string(&word).as_deref(), Some("echo!"));
    }

    #[test]
    fn prop_executableFromShebang1() {
        assert_eq!(executable_from_shebang("/bin/sh"), "sh");
    }

    #[test]
    fn prop_executableFromShebang2() {
        assert_eq!(executable_from_shebang("/bin/bash"), "bash");
    }

    #[test]
    fn prop_executableFromShebang3() {
        assert_eq!(executable_from_shebang("/usr/bin/env ksh"), "ksh");
    }

    #[test]
    fn prop_executableFromShebang4() {
        assert_eq!(
            executable_from_shebang("/usr/bin/env -S foo=bar bash -x"),
            "bash"
        );
    }

    #[test]
    fn prop_executableFromShebang5() {
        assert_eq!(
            executable_from_shebang("/usr/bin/env --split-string=bash -x"),
            "bash"
        );
    }

    #[test]
    fn prop_executableFromShebang6() {
        assert_eq!(
            executable_from_shebang("/usr/bin/env --split-string=foo=bar bash -x"),
            "bash"
        );
    }

    #[test]
    fn prop_executableFromShebang7() {
        assert_eq!(
            executable_from_shebang("/usr/bin/env --split-string bash -x"),
            "bash"
        );
    }

    #[test]
    fn prop_executableFromShebang8() {
        assert_eq!(
            executable_from_shebang("/usr/bin/env --split-string foo=bar bash -x"),
            "bash"
        );
    }

    #[test]
    fn prop_executableFromShebang9() {
        assert_eq!(executable_from_shebang("/usr/bin/env foo=bar dash"), "dash");
    }

    #[test]
    fn prop_executableFromShebang10() {
        assert_eq!(executable_from_shebang("/bin/busybox sh"), "busybox sh");
    }

    #[test]
    fn prop_executableFromShebang11() {
        assert_eq!(executable_from_shebang("/bin/busybox ash"), "busybox ash");
    }

    #[test]
    fn env_split_decodes_a_quoted_interpreter() {
        for shebang in [
            "/usr/bin/env -S 'zsh' -y",
            "/usr/bin/env -S \"zsh\"",
            "/usr/bin/env -Sz'sh'",
            "/usr/bin/env --split-string='zsh' -y",
            "/usr/bin/env --split-string 'zsh' -y",
            "env -S LC_ALL=C 'zsh'",
            "/usr/bin/env -v -S 'zsh'",
            "/usr/bin/env -S 'zsh' ${FLAGS}",
            "/usr/bin/env -S zsh\\_-y",
            "/usr/bin/env -S '/bin/zsh' -y",
        ] {
            assert_eq!(executable_from_shebang(shebang), "zsh", "{shebang}");
        }
    }

    /// GNU `env` runs the shell for each of these. `-a` is from version 9.5, the rest was run with
    /// 9.4.
    #[test]
    fn an_operand_of_an_env_option_is_not_the_program() {
        for options in [
            "-S -u X",
            "-S -uX",
            "-S -iu X",
            "-S -C /",
            "-S --unset X",
            "-S --unset=X",
            "-S --chdir /",
            "-S -a ''",
            "-S -u X -i A=''",
            "-iS -u X",
            "-vS",
        ] {
            let shebang = |program| format!("/usr/bin/env {options} {program}");
            assert_eq!(
                executable_from_shebang(&shebang("bash")),
                "bash",
                "{options}"
            );
            assert_eq!(
                executable_from_shebang(&shebang("${SHELL}")),
                "",
                "{options}"
            );
        }
        // The operand is unknown, and so is where it ends.
        assert_eq!(executable_from_shebang("/usr/bin/env -S -u ${X} bash"), "");
        // `env` refuses the open quote.
        assert_eq!(
            executable_from_shebang("/usr/bin/env -S ${SHELL} \""),
            "${SHELL}"
        );
    }

    #[test]
    fn env_interpreter_decoding_requires_split_syntax_and_complete_words() {
        assert_eq!(executable_from_shebang("/usr/bin/env 'zsh'"), "'zsh'");
        // `env` starts no shell for these: it stops at the quote, looks for a program
        // without a name, or runs nothing. The text is no name of a shell, so SC1008 follows.
        for (shebang, text) in [
            ("/usr/bin/env -S 'zsh", "'zsh"),
            ("/usr/bin/env -S $SHELL", "$SHELL"),
            ("/usr/bin/env -S '' ${SHELL}", "''"),
            ("/usr/bin/env -S # zsh", "#"),
            ("/usr/bin/env -S '' zsh", "''"),
            ("/usr/bin/env -S'", "'"),
        ] {
            assert_eq!(executable_from_shebang(shebang), text, "{shebang}");
        }
        assert_eq!(executable_from_shebang("/usr/bin/env -S"), "");
        // `env` runs these with the value of the variable, and nothing here knows it.
        for shebang in [
            "/usr/bin/env -S z${SHELL}",
            "/usr/bin/env -S ${SHELL} -e",
            "/usr/bin/env -S -i ${B}/bash",
            "/usr/bin/env -S A=1 ${SHELL}",
        ] {
            assert!(executable_from_shebang(shebang).is_empty(), "{shebang}");
        }
    }

    #[test]
    fn prop_isVariableName1() {
        assert!(is_variable_name(Dialect::Bash, "_fo123"));
    }

    #[test]
    fn prop_isVariableName2() {
        assert!(!is_variable_name(Dialect::Bash, "4"));
    }

    #[test]
    fn prop_isVariableName3() {
        assert!(!is_variable_name(Dialect::Bash, "test: "));
    }

    #[test]
    fn prop_getBracedReference1() {
        assert_eq!(get_braced_reference(Dialect::Bash, "foo"), "foo");
    }

    #[test]
    fn prop_getBracedReference2() {
        assert_eq!(get_braced_reference(Dialect::Bash, "#foo"), "foo");
    }

    #[test]
    fn prop_getBracedReference3() {
        assert_eq!(get_braced_reference(Dialect::Bash, "#"), "#");
    }

    #[test]
    fn prop_getBracedReference4() {
        assert_eq!(get_braced_reference(Dialect::Bash, "##"), "#");
    }

    #[test]
    fn prop_getBracedReference5() {
        assert_eq!(get_braced_reference(Dialect::Bash, "#!"), "!");
    }

    #[test]
    fn prop_getBracedReference6() {
        assert_eq!(get_braced_reference(Dialect::Bash, "!#"), "#");
    }

    #[test]
    fn prop_getBracedReference7() {
        assert_eq!(get_braced_reference(Dialect::Bash, "!foo#?"), "foo");
    }

    #[test]
    fn prop_getBracedReference8() {
        assert_eq!(get_braced_reference(Dialect::Bash, "foo-bar"), "foo");
    }

    #[test]
    fn prop_getBracedReference9() {
        assert_eq!(get_braced_reference(Dialect::Bash, "foo:-bar"), "foo");
    }

    #[test]
    fn prop_getBracedReference10() {
        assert_eq!(get_braced_reference(Dialect::Bash, "foo: -1"), "foo");
    }

    #[test]
    fn prop_getBracedReference11() {
        assert_eq!(get_braced_reference(Dialect::Bash, "!os*"), "");
    }

    #[test]
    fn prop_getBracedReference11b() {
        assert_eq!(get_braced_reference(Dialect::Bash, "!os@"), "");
    }

    #[test]
    fn prop_getBracedReference12() {
        assert_eq!(get_braced_reference(Dialect::Bash, "!os?bar**"), "");
    }

    #[test]
    fn prop_getBracedReference13() {
        assert_eq!(get_braced_reference(Dialect::Bash, "foo[bar]"), "foo");
    }

    #[test]
    fn prop_getBracedModifier1() {
        assert_eq!(
            get_braced_modifier(Dialect::Bash, "foo:bar:baz"),
            ":bar:baz"
        );
    }

    #[test]
    fn prop_getBracedModifier2() {
        assert_eq!(get_braced_modifier(Dialect::Bash, "!var:-foo"), ":-foo");
    }

    #[test]
    fn prop_getBracedModifier3() {
        assert_eq!(get_braced_modifier(Dialect::Bash, "foo[bar]"), "[bar]");
    }

    #[test]
    fn prop_getBracedModifier4() {
        assert_eq!(get_braced_modifier(Dialect::Bash, "foo[@]@Q"), "[@]@Q");
    }

    #[test]
    fn prop_getBracedModifier5() {
        assert_eq!(get_braced_modifier(Dialect::Bash, "@@Q"), "@Q");
    }

    #[test]
    fn prop_getIndexReferences1() {
        assert_eq!(
            get_index_references(Dialect::Bash, "var[x+y+1]"),
            ["x", "y"]
        );
    }

    #[test]
    fn prop_getOffsetReferences1() {
        assert_eq!(get_offset_references(Dialect::Bash, ":bar"), ["bar"]);
    }

    #[test]
    fn prop_getOffsetReferences2() {
        assert_eq!(
            get_offset_references(Dialect::Bash, ":bar:baz"),
            ["bar", "baz"]
        );
    }

    #[test]
    fn prop_getOffsetReferences3() {
        assert_eq!(get_offset_references(Dialect::Bash, "[foo]:bar"), ["bar"]);
    }

    #[test]
    fn prop_getOffsetReferences4() {
        assert_eq!(
            get_offset_references(Dialect::Bash, "[foo]:bar:baz"),
            ["bar", "baz"]
        );
    }

    // It is the path `/env` that makes a shebang an env shebang. A word `env`
    // that is not the interpreter (here the argument of an interpreter called
    // `n`) must not be mistaken for one, or the script looks like bash and the
    // unrecognized-shebang warning never fires.
    #[test]
    fn executable_from_shebang_only_treats_leading_env_as_env() {
        assert_eq!(executable_from_shebang("n\tenv bash"), "n");
        assert_eq!(executable_from_shebang("/usr/bin/foo env bash"), "foo");
        assert_eq!(executable_from_shebang("env bash"), "bash");
        assert_eq!(executable_from_shebang("env"), "env");
        assert_eq!(executable_from_shebang(""), "");
    }

    // getLiteralStringExt handles TA_Expansion by concatenating its literal parts
    // (mirrors Haskell `g (TA_Expansion _ l) = allInList l`). Regression guard for
    // SC2181 on `(( $? == 0 ))`, whose RHS `0` is a TA_Expansion.
    #[test]
    fn prop_getLiteralString_ta_expansion_literal() {
        let t = Token::new(Id(1), InnerToken::TA_Expansion(vec![lit("0")]));
        assert_eq!(get_literal_string(&t), Some("0".to_string()));
    }

    #[test]
    fn prop_getLiteralString_ta_expansion_multipart() {
        let t = Token::new(Id(1), InnerToken::TA_Expansion(vec![lit("1"), lit("2")]));
        assert_eq!(get_literal_string(&t), Some("12".to_string()));
    }

    // A non-literal part (here a bare expansion) makes the whole thing non-literal.
    #[test]
    fn prop_getLiteralString_ta_expansion_nonliteral() {
        let expansion = Token::new(Id(2), InnerToken::T_DollarExpansion(vec![]));
        let t = Token::new(Id(1), InnerToken::TA_Expansion(vec![lit("0"), expansion]));
        assert_eq!(get_literal_string(&t), None);
    }

    // getLiteralStringExt returns the raw string of T_ParamSubSpecialChar
    // (Haskell `g (T_ParamSubSpecialChar _ s) = return s`).
    #[test]
    fn prop_getLiteralString_param_sub_special_char() {
        let t = Token::new(Id(1), InnerToken::T_ParamSubSpecialChar("%".to_string()));
        assert_eq!(get_literal_string(&t), Some("%".to_string()));
    }
}
