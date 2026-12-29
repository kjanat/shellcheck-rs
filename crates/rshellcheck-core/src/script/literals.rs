//! The text of a word that the script has written out (`ShellCheck.ASTLib.getLiteralString`).
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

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

/// `onlyLiteralString = getLiteralStringDef ""`: definitely get a literal
/// string, treating every non-literal part as the empty string.
#[must_use]
pub fn only_literal_string(t: &Token) -> String {
    get_literal_string_ext(t, &|_| Some(String::new())).unwrap_or_default()
}

/// `basename = reverse . takeWhile (/= '/') . reverse`: the part after the
/// last `/` (the whole string if there is none).
pub(crate) fn basename(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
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

/// `isLiteral t = isJust $ getLiteralString t`.
pub(crate) fn is_literal(t: &Token) -> bool {
    get_literal_string(t).is_some()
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

/// `getLiteralStringDef def`: the literal string of a word, with `def` standing in for every non-literal part.
pub(crate) fn get_literal_string_def(def: &str, t: &Token) -> String {
    get_literal_string_ext(t, &|_| Some(def.to_string())).unwrap_or_default()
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

/// `getUnquotedLiteral`.
pub(crate) fn get_unquoted_literal(t: &Token) -> Option<String> {
    match &*t.inner {
        InnerToken::T_NormalWord(list) => {
            let mut out = String::new();
            for p in list {
                match &*p.inner {
                    InnerToken::T_Literal(s) => out.push_str(s),
                    _ => return None,
                }
            }
            Some(out)
        }
        _ => None,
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

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::comparable_literal_string;
    use super::decode_escapes;
    use super::get_literal_string;
    use crate::script::tree::Id;
    use crate::script::tree::InnerToken;
    use crate::script::tree::Token;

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
