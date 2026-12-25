//! The conformance corpus, derived directly from ShellCheck's own test suite.
//!
//! Every check in `src/ShellCheck/**/*.hs` carries `prop_` properties holding
//! the exact shell snippets its author considered decisive:
//!
//! ```haskell
//! prop_checkEchoWc3   = verify      checkEchoWc  "n=$(echo $foo | wc -c)"
//! prop_checkSudoArgs1 = verify     (checkSudoArgs "sudo") "sudo cd /root"
//! prop_checkEqualsInCommand1a = verifyCodes checkEqualsInCommand [2277] "#!/bin/bash\n0='foo'"
//! prop_checkFunctionsUsedExternally1 =
//!     verifyTree checkFunctionsUsedExternally "foo() { :; }; sudo foo"
//! ```
//!
//! Those snippets *are* the corpus: this module reads the Haskell sources and
//! extracts them, rather than depending on a generated JSON file that can drift
//! away from the sources it was generated from. The only input is the Haskell
//! tree that is already in this repository.
//!
//! The extraction is a small Haskell-string-literal lexer. After the helper
//! and its check, the (possibly continued) property line holds the script and
//! nothing else, apart from the codes of a `verifyCodes` and the fixed text of
//! a `verifyTreeFix`. The script is one string literal, or the lines of an
//! `unlines`:
//!
//! ```haskell
//! prop_checkConcatenatedDollarAt6 =
//!     verifyNot checkConcatenatedDollarAt $ unlines ["echo \"${@}\"\\", "    | cat"]
//! ```
//!
//! A literal is unescaped per the Haskell report — `\n`, `\\`, `\"`, `\x41`,
//! `\o17`, `\123`, ASCII mnemonics like `\NUL`, and string gaps (`\   \`).
//!
//! Checker.hs states its properties about the codes of a whole run instead:
//!
//! ```haskell
//! prop_findsParseIssue = check "echo \"$12\"" == [1037]
//! prop_commentDisablesParseIssue1 =
//!     null $ check "#shellcheck disable=SC1037\necho \"$12\""
//! prop_hereDocsAreParsedWithoutTrailingLinefeed = 1044 `elem` result
//!   where
//!     result = check "cat << eof"
//! ```
//!
//! There the script is the literal that `check` is applied to.
//!
//! A property that names one of these helpers and holds a string literal, and
//! still gives no script, stops the extraction: its form is one this module
//! has to learn, and passing it over would take it out of the gate unseen.

use std::path::Path;
use std::path::PathBuf;

/// One extracted property: an id, the helper that consumes it, and the script.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    /// The Haskell property name, e.g. `prop_checkEchoWc3`.
    pub id: String,
    /// Source file the property came from, e.g. `Analytics.hs`.
    pub file: String,
    /// 1-based line the property is defined on, so a divergence can be
    /// annotated against the property that produced it.
    pub line: usize,
    /// The file's path as the repository spells it, e.g.
    /// `src/ShellCheck/Checks/Commands.hs`. [`Entry::file`] is only the base
    /// name (it is what an id is qualified with), which is not a path: three
    /// of the modules live under `Checks/`.
    pub path: String,
    /// `verify`, `verifyNot`, `verifyTree`, `verifyNotTree`, `verifyTreeFix`,
    /// `verifyCodes`, one of Parser.hs's `isOk`, `isWarning` and `isNotOk`, or
    /// Checker.hs's `check`.
    pub helper: String,
    /// The shell script under test, with Haskell escapes resolved.
    pub script: String,
    /// The optional check the property is about, as `--enable` names it.
    /// A run with the default checks does not reach that check, so the gate
    /// turns it on in both tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable: Option<String>,
}

const HELPERS: [&str; 9] = [
    "verifyNotTree",
    "verifyNot",
    "verifyTreeFix",
    "verifyTree",
    "verifyCodes",
    "verify",
    // Parser.hs states its properties with these instead, and they are the
    // only tests upstream has for the parser itself.
    "isNotOk",
    "isWarning",
    "isOk",
];

/// Checker.hs's helper. It runs the whole checker on its argument, and a
/// property compares the codes it returns: `check "echo $1" == [2086]`.
const CHECK: &str = "check";

/// ASCII mnemonic escapes, longest first so `\SOH` wins over `\SO`.
const MNEMONICS: [(&str, char); 24] = [
    ("NUL", '\0'),
    ("SOH", '\u{1}'),
    ("STX", '\u{2}'),
    ("ETX", '\u{3}'),
    ("EOT", '\u{4}'),
    ("ENQ", '\u{5}'),
    ("ACK", '\u{6}'),
    ("BEL", '\u{7}'),
    ("BS", '\u{8}'),
    ("HT", '\u{9}'),
    ("LF", '\u{a}'),
    ("VT", '\u{b}'),
    ("FF", '\u{c}'),
    ("CR", '\u{d}'),
    ("SO", '\u{e}'),
    ("SI", '\u{f}'),
    ("DLE", '\u{10}'),
    ("ESC", '\u{1b}'),
    ("SP", ' '),
    ("DEL", '\u{7f}'),
    ("EM", '\u{19}'),
    ("SUB", '\u{1a}'),
    ("FS", '\u{1c}'),
    ("GS", '\u{1d}'),
];

/// Unescape one Haskell string literal body (the text between the quotes).
fn unescape(body: &str) -> String {
    let c: Vec<char> = body.chars().collect();
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    while i < c.len() {
        if c[i] != '\\' {
            out.push(c[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= c.len() {
            break;
        }
        let e = c[i];
        // String gap: a backslash, whitespace, and a closing backslash, which
        // stands for nothing at all.
        if e.is_whitespace() {
            while i < c.len() && c[i].is_whitespace() {
                i += 1;
            }
            if i < c.len() && c[i] == '\\' {
                i += 1;
            }
            continue;
        }
        // `\&` is the empty string (used to break up numeric escapes).
        if e == '&' {
            i += 1;
            continue;
        }
        // Numeric escapes.
        if e == 'x' || e == 'o' || e.is_ascii_digit() {
            let (radix, start) = match e {
                'x' => (16, i + 1),
                'o' => (8, i + 1),
                _ => (10, i),
            };
            let mut j = start;
            while j < c.len() && c[j].is_digit(radix) {
                j += 1;
            }
            if j > start {
                let digits: String = c[start..j].iter().collect();
                if let Some(ch) = u32::from_str_radix(&digits, radix)
                    .ok()
                    .and_then(char::from_u32)
                {
                    out.push(ch);
                    i = j;
                    continue;
                }
            }
            // Not a valid numeric escape: fall through to the literal below.
        }
        // ASCII mnemonics.
        if e.is_ascii_uppercase() {
            let rest: String = c[i..].iter().collect();
            if let Some((name, ch)) = MNEMONICS
                .iter()
                .filter(|(n, _)| rest.starts_with(n))
                .max_by_key(|(n, _)| n.len())
            {
                out.push(*ch);
                i += name.len();
                continue;
            }
        }
        let simple = match e {
            'n' => Some('\n'),
            't' => Some('\t'),
            'r' => Some('\r'),
            'f' => Some('\u{c}'),
            'v' => Some('\u{b}'),
            'a' => Some('\u{7}'),
            'b' => Some('\u{8}'),
            '\\' => Some('\\'),
            '"' => Some('"'),
            '\'' => Some('\''),
            _ => None,
        };
        if let Some(ch) = simple {
            out.push(ch);
        } else {
            // Anything else: keep the backslash and the character, which is
            // what an unrecognized sequence means in practice.
            out.push('\\');
            out.push(e);
        }
        i += 1;
    }
    out
}

/// A stretch of Haskell source: code, or one string literal.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    /// Code between two literals, without its `--` line comments.
    Code(String),
    /// The unescaped body of a string literal.
    Literal(String),
}

/// `text` as code and string literals in source order.
fn pieces(text: &str) -> Vec<Piece> {
    let c: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut code = String::new();
    let mut i = 0;
    while i < c.len() {
        // A Haskell line comment runs to end of line.
        if c[i] == '-' && i + 1 < c.len() && c[i + 1] == '-' {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // A character literal can hold a quote: '"' must not open a string.
        if c[i] == '\'' {
            let mut j = i + 1;
            let mut n = 0;
            while j < c.len() && c[j] != '\'' && n < 6 {
                if c[j] == '\\' {
                    j += 1;
                }
                j += 1;
                n += 1;
            }
            if j < c.len() && c[j] == '\'' && n > 0 {
                code.extend(&c[i..=j]);
                i = j + 1;
                continue;
            }
        }
        if c[i] != '"' {
            code.push(c[i]);
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut j = start;
        while j < c.len() {
            if c[j] == '\\' {
                j += 2;
                continue;
            }
            if c[j] == '"' {
                break;
            }
            j += 1;
        }
        if j >= c.len() {
            break; // unterminated
        }
        let body: String = c[start..j.min(c.len())].iter().collect();
        out.push(Piece::Code(std::mem::take(&mut code)));
        out.push(Piece::Literal(unescape(&body)));
        i = j + 1;
    }
    out.push(Piece::Code(code));
    out
}

/// Every top-level string literal in `text`, as unescaped bodies, skipping
/// anything inside a `--` line comment.
fn string_literals(text: &str) -> Vec<String> {
    pieces(text)
        .into_iter()
        .filter_map(|piece| match piece {
            Piece::Literal(body) => Some(body),
            Piece::Code(_) => None,
        })
        .collect()
}

/// True for a helper the gate replays, and for a variant that Haskell names after one, such as
/// `verify'` or `verifyTree2`. The gate replays no variant, so a property with one is reported.
fn names_a_helper(identifier: &str) -> bool {
    HELPERS.iter().chain([&CHECK]).any(|helper| {
        identifier
            .strip_prefix(helper)
            .is_some_and(|rest| !rest.starts_with(char::is_alphabetic))
    })
}

/// Whether Haskell reads this as a part of a name that has started.
fn is_in_a_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '\''
}

/// How often `pieces` name a helper the gate replays, outside the literals.
fn helper_uses(pieces: &[Piece]) -> usize {
    pieces
        .iter()
        .filter_map(|piece| match piece {
            Piece::Code(code) => Some(code),
            Piece::Literal(_) => None,
        })
        .flat_map(|code| code.split(|c: char| !is_in_a_name(c)))
        .filter(|identifier| names_a_helper(identifier))
        .count()
}

/// The literals `check` is applied to: each one that follows the word
/// directly.
fn checked_literals(pieces: &[Piece]) -> Vec<&str> {
    pieces
        .windows(2)
        .filter_map(|pair| match pair {
            [Piece::Code(code), Piece::Literal(script)] => {
                let before = code.trim_end().strip_suffix(CHECK)?;
                let whole = !before.ends_with(is_in_a_name);
                whole.then_some(script.as_str())
            }
            _ => None,
        })
        .collect()
}

/// One `prop_` definition as the source spells it.
struct Property {
    id: String,
    /// 1-based line the definition starts on.
    line: usize,
    /// What follows the `=`, up to the `where` block if there is one. With
    /// `head`, what follows the name.
    body: String,
    /// The `where` block, or nothing.
    local: String,
    /// True if something stands between the name and its `=`: a parameter, a
    /// guard, or a type. Such a property gives no entry, since its script can
    /// depend on what stands there.
    head: bool,
}

/// Every `prop_` definition in `text`, one for each line [`property_names`]
/// takes a name from.
fn properties(text: &str) -> Vec<Property> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if !line.starts_with("prop_") {
            i += 1;
            continue;
        }
        let defined_at = i + 1;
        // Haskell layout: a property continues on the indented lines below
        // it, also past blank lines and comments in the first column. The
        // lines keep their ends, so that a comment ends with its own.
        let mut body = line.to_string();
        let mut local = String::new();
        let mut in_where = false;
        let mut j = i + 1;
        while let Some(next) = lines[j..]
            .iter()
            .position(|line| !line.trim().is_empty() && !line.starts_with("--"))
            .map(|past| j + past)
            .filter(|&next| lines[next].starts_with(char::is_whitespace))
        {
            j = next;
            in_where |= lines[j].trim_start().starts_with("where");
            let part = if in_where { &mut local } else { &mut body };
            part.push('\n');
            part.push_str(lines[j].trim_start());
            j += 1;
        }
        i = j;

        // The name ends where the identifier does. The `=` follows with or
        // without spaces around it: upstream writes `prop_a =verify` and
        // `prop_b= verify` too.
        let name_len = body
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '\''))
            .unwrap_or(body.len());
        let after_name = body[name_len..].trim_start();
        let plain = after_name.strip_prefix('=');
        out.push(Property {
            id: body[..name_len].to_string(),
            line: defined_at,
            body: plain.unwrap_or(after_name).to_string(),
            local,
            head: plain.is_none(),
        });
    }
    out
}

/// What the gate needs of a property to run it again.
struct Replay {
    /// The helper the property states itself with.
    helper: &'static str,
    /// The check the helper is applied to, such as `checkUuoc`, or
    /// `checkUnassignedReferences' True` for a parenthesised one. Empty for
    /// `check`, which runs them all.
    target: String,
    script: String,
}

/// How many bytes the character literal at the start of `code` takes, such as
/// `'('` or `'\''`. A quote that ends a name starts none.
fn char_literal(code: &str) -> Option<usize> {
    let inner = code.strip_prefix('\'')?;
    let first = inner.chars().next()?;
    let fixed = match first {
        '\'' => return None,
        // What stands behind the backslash can be a quote itself.
        '\\' => 1 + inner[1..].chars().next()?.len_utf8(),
        _ => first.len_utf8(),
    };
    let more = inner[fixed..].find('\'')?;
    (more == 0 || first == '\\').then_some(1 + fixed + more + 1)
}

/// The first argument in `arguments`, and what follows it. The argument is a
/// name, or what one pair of parentheses holds, without its string literals:
/// `(checkSudoArgs "sudo")` is `checkSudoArgs`.
fn first_argument(arguments: &[Piece]) -> Option<(String, Vec<Piece>)> {
    let after = |at: usize, rest: &str| {
        let mut following = vec![Piece::Code(rest.to_string())];
        following.extend_from_slice(&arguments[at + 1..]);
        following
    };
    let Some(Piece::Code(first)) = arguments.first() else {
        return None;
    };
    let first = first.trim_start();
    if !first.starts_with('(') {
        let end = first
            .find(|c: char| !is_in_a_name(c))
            .unwrap_or(first.len());
        return (end > 0).then(|| (first[..end].to_string(), after(0, &first[end..])));
    }
    let mut argument = String::new();
    let mut depth = 0usize;
    for (at, piece) in arguments.iter().enumerate() {
        let Piece::Code(code) = piece else {
            continue;
        };
        let mut literal_ends = 0;
        let mut in_name = false;
        for (i, c) in code.char_indices() {
            if i < literal_ends {
                continue;
            }
            if !in_name && let Some(length) = char_literal(&code[i..]) {
                literal_ends = i + length;
                continue;
            }
            in_name = c.is_alphanumeric() || c == '_' || (in_name && c == '\'');
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if c == ')' && depth == 0 {
                argument.push_str(&code[..i]);
                let inner = argument.trim_start().strip_prefix('(')?.trim();
                return Some((inner.to_string(), after(at, &code[i + 1..])));
            }
        }
        argument.push_str(code);
    }
    None
}

/// The script in `arguments`, which follow the helper and its check. The
/// forms are those of the pinned tree. Any other gives nothing, also when it
/// holds a literal: `"echo " ++ "$1"` is not the script `$1`.
fn script_argument(helper: &str, arguments: Vec<Piece>) -> Option<String> {
    let shape: Vec<Piece> = arguments
        .into_iter()
        .map(|piece| match piece {
            Piece::Code(code) => Piece::Code(code.split_whitespace().collect()),
            literal @ Piece::Literal(_) => literal,
        })
        .filter(|piece| *piece != Piece::Code(String::new()))
        .collect();
    match (helper, &shape[..]) {
        // The script, and the script after its fixes.
        ("verifyTreeFix", [Piece::Literal(script), Piece::Literal(_)]) => Some(script.clone()),
        (
            "verifyCodes",
            [Piece::Code(codes), Piece::Literal(script)]
            | [Piece::Literal(script), Piece::Code(codes)],
        ) if is_code_list(codes) => Some(script.clone()),
        ("verifyTreeFix" | "verifyCodes", _) => None,
        (_, [Piece::Literal(script)]) => Some(script.clone()),
        (_, [Piece::Code(open), lines @ .., Piece::Code(close)])
            if open == "$unlines[" && close == "]" =>
        {
            unlines(lines)
        }
        _ => None,
    }
}

/// True for a list of codes without its blanks: `[2277,2278]` or `[]`.
fn is_code_list(code: &str) -> bool {
    code.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(|codes| codes.chars().all(|c| c.is_ascii_digit() || c == ','))
}

/// What `unlines` makes of a list of literals: each one and a line feed.
fn unlines(list: &[Piece]) -> Option<String> {
    let mut out = String::new();
    for (at, piece) in list.iter().enumerate() {
        match piece {
            Piece::Literal(line) if at % 2 == 0 => {
                out.push_str(line);
                out.push('\n');
            }
            Piece::Code(comma) if at % 2 == 1 && comma == "," => {}
            _ => return None,
        }
    }
    (list.len() % 2 == 1).then_some(out)
}

/// The helper a property states itself with, its check and its script.
fn replayable(property: &Property) -> Option<Replay> {
    // `unreadable` reports one that carries a script.
    if property.head {
        return None;
    }
    let body = pieces(&property.body);
    let local = pieces(&property.local);
    // The helper is the leading identifier of the body.
    let leading = match body.first() {
        Some(Piece::Code(code)) => code.trim_start(),
        _ => "",
    };
    let leading = leading
        .strip_prefix("not $ isOk")
        .map_or_else(|| leading.to_string(), |rest| format!("isNotOk{rest}"));
    let helper = HELPERS
        .iter()
        .find(|h| leading.starts_with(**h) && !leading[h.len()..].starts_with(is_in_a_name));
    // Two helpers in one property are two scripts, and one entry would lose
    // the other, also where a `where` block holds them. No property has them,
    // and `unreadable` reports one that does.
    if helper_uses(&body) + helper_uses(&local) > 1 {
        return None;
    }
    let Some(helper) = helper.copied() else {
        let mut checked = checked_literals(&body);
        checked.extend(checked_literals(&local));
        let [script] = checked[..] else {
            return None;
        };
        return Some(Replay {
            helper: CHECK,
            target: String::new(),
            script: script.to_string(),
        });
    };
    // What a `where` block defines can be the check or the script.
    if !property.local.is_empty() {
        return None;
    }
    let mut arguments = vec![Piece::Code(leading[helper.len()..].to_string())];
    arguments.extend_from_slice(&body[1..]);
    let (target, rest) = first_argument(&arguments)?;
    Some(Replay {
        helper,
        target,
        script: script_argument(helper, rest)?,
    })
}

/// The check behind each optional check, with its `--enable` name.
///
/// `optionalTreeChecks` and `optionalCommandChecks` pair a description with
/// the check it turns on:
///
/// ```haskell
///     (newCheckDescription {
///         cdName = "useless-use-of-cat",
///         ...
///     }, nodeChecksToTreeCheck [checkUuoc])
/// ```
///
/// # Errors
///
/// When a description names no check: a property about that check would then
/// run without it, and agree on everything but its subject.
fn optional_checks(text: &str) -> Result<Vec<(String, String)>, String> {
    let unclosed = |name: &str| format!("optional check {name}: no check after its description");
    let mut out = Vec::new();
    let mut name: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("cdName") {
            let Some(rest) = rest.trim_start().strip_prefix('=') else {
                continue;
            };
            if let Some(name) = &name {
                return Err(unclosed(name));
            }
            // `newCheckDescription` itself has the empty name, and no check.
            name = string_literals(rest)
                .into_iter()
                .find(|name| !name.is_empty());
            continue;
        }
        let Some(rest) = line.strip_prefix("},") else {
            continue;
        };
        let Some(name) = name.take() else {
            continue;
        };
        let check = rest.trim().trim_end_matches(')').trim_end();
        // A node check is wrapped: `nodeChecksToTreeCheck [checkUuoc]`.
        let check = check
            .split_once('[')
            .and_then(|(_, list)| list.split_once(']'))
            .map_or(check, |(inner, _)| inner.trim());
        if check.is_empty() {
            return Err(unclosed(&name));
        }
        out.push((check.to_string(), name));
    }
    name.map_or(Ok(out), |name| Err(unclosed(&name)))
}

/// True if `property` names a helper the gate replays and holds a string
/// literal: it carries a script, whatever [`replayable`] made of it.
fn carries_a_script(property: &Property) -> bool {
    let all = pieces(&format!("{}\n{}", property.body, property.local));
    helper_uses(&all) > 0 && all.iter().any(|piece| matches!(piece, Piece::Literal(_)))
}

/// The properties of one source file that carry a script and gave none.
fn unreadable(text: &str) -> Vec<String> {
    properties(text)
        .into_iter()
        .filter(|property| replayable(property).is_none() && carries_a_script(property))
        .map(|property| property.id)
        .collect()
}

/// Extract every property from one Haskell source file's text.
fn extract_text(file: &str, text: &str) -> Vec<Entry> {
    // `coverage` reports a table this cannot read.
    let optional = optional_checks(text).unwrap_or_default();
    properties(text)
        .into_iter()
        .filter_map(|property| {
            let replay = replayable(&property)?;
            let enable = optional
                .iter()
                .find(|(check, _)| *check == replay.target)
                .map(|(_, name)| name.clone());
            Some(Entry {
                id: property.id,
                file: file.to_string(),
                line: property.line,
                // Filled in by `coverage`, which is the only caller that knows
                // where the file sits in the tree.
                path: String::new(),
                helper: replay.helper.to_string(),
                script: replay.script,
                enable,
            })
        })
        .collect()
}

/// One optional check, as its `CheckDescription` declares it: the `--enable`
/// name and the two example scripts upstream holds it to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalExample {
    pub name: String,
    /// `cdPositive`: this must produce the check's diagnostic.
    pub positive: String,
    /// `cdNegative`: this must not.
    pub negative: String,
}

/// Read the optional-check catalog out of the Haskell sources.
///
/// These are the checks `--enable` turns on. A property about one of them
/// runs with it on ([`Entry::enable`]); with the default check set an optional
/// check that does nothing at all would agree with the oracle on every script
/// in the corpus. Upstream also holds them to `prop_verifyOptionalExamples`,
/// which names no script; this extracts the same examples so the gate can.
pub fn optional_examples(src_dir: &Path) -> Result<Vec<OptionalExample>, String> {
    let mut out = Vec::new();
    for file in ["Analytics.hs", "Checks/Commands.hs"] {
        let path = src_dir.join(file);
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut name: Option<String> = None;
        let mut positive: Option<String> = None;
        for line in text.lines() {
            let line = line.trim();
            let field = |key: &str| -> Option<String> {
                let rest = line.strip_prefix(key)?.trim_start();
                let rest = rest.strip_prefix('=')?;
                string_literals(rest).into_iter().next()
            };
            if let Some(s) = field("cdName") {
                name = Some(s);
                continue;
            }
            if let Some(s) = field("cdPositive") {
                positive = Some(s);
                continue;
            }
            // `cdNegative` closes the description: the three belong to one
            // check, and nothing is taken until all three are in hand.
            let Some(negative) = field("cdNegative") else {
                continue;
            };
            let (Some(name), Some(positive)) = (name.take(), positive.take()) else {
                continue;
            };
            out.push(OptionalExample {
                name,
                positive,
                negative,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Every `prop_` name a Haskell source defines, whether or not it names a
/// script: a definition starts at the beginning of a line.
fn property_names(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("prop_")?;
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '\''))
                .unwrap_or(rest.len());
            Some(format!("prop_{}", &rest[..end]))
        })
        .collect()
}

/// What the corpus covers, and what it does not.
///
/// Not every `prop_` property names a shell script: many test the Fixer, the
/// Checker's IO, `ASTLib` helpers or the formatters, and there is nothing to
/// replay through a shell linter. Counting them here keeps the gap visible
/// rather than leaving "2026 properties" to be read as "all of them".
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Coverage {
    /// Properties with a script, which is what the gate replays.
    pub entries: Vec<Entry>,
    /// Property names with no extractable script, by the file defining them.
    pub skipped: Vec<(String, String)>,
}

impl Coverage {
    /// One line for the gate and fuzz banners.
    pub fn summary(&self) -> String {
        let total = self.entries.len() + self.skipped.len();
        let mut by_file: std::collections::BTreeMap<&str, usize> =
            std::collections::BTreeMap::new();
        for (file, _) in &self.skipped {
            *by_file.entry(file.as_str()).or_default() += 1;
        }
        let mut worst: Vec<(&&str, &usize)> = by_file.iter().collect();
        worst.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let where_ = worst
            .iter()
            .take(3)
            .map(|(f, n)| format!("{f} {n}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "corpus: {} of {total} properties have a script to replay; \
             {} have none ({where_}, ...)",
            self.entries.len(),
            self.skipped.len(),
        )
    }
}

/// How much an upstream tree holds for the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    /// Properties with a script to replay.
    pub replayable: usize,
    /// Properties without one.
    pub unreplayable: usize,
    /// Optional checks, each with a positive and a negative example.
    pub optional_checks: usize,
    /// Properties with a script that run with an optional check on. A table
    /// of optional checks that is spelled another way gives fewer, and those
    /// properties would run without their check.
    pub about_optional: usize,
}

/// What the pinned upstream tree holds. A pin move changes these numbers with
/// the pin, so a tree that gives other numbers is not the pinned one, or the
/// extraction no longer reads it.
pub const PINNED: Extent = Extent {
    replayable: 2287,
    unreplayable: 288,
    optional_checks: 12,
    about_optional: 121,
};

impl Extent {
    /// What `coverage` and `optional` hold.
    pub fn of(coverage: &Coverage, optional: &[OptionalExample]) -> Self {
        let about_optional = coverage.entries.iter().filter(|e| e.enable.is_some());
        Self {
            replayable: coverage.entries.len(),
            unreplayable: coverage.skipped.len(),
            optional_checks: optional.len(),
            about_optional: about_optional.count(),
        }
    }

    /// Stop unless the tree at `src_dir` gave `found`, when this is what it
    /// should hold.
    pub fn check(&self, found: &Self, src_dir: &Path) -> Result<(), String> {
        if found == self {
            return Ok(());
        }
        let counts = |extent: &Self| {
            format!(
                "{} properties with a script, {} without and {} optional checks \
                 that {} properties are about",
                extent.replayable,
                extent.unreplayable,
                extent.optional_checks,
                extent.about_optional
            )
        };
        Err(format!(
            "{} holds {}, and the pinned tree holds {}.\n  \
             Fetch the pinned tree:\n    tools/oracle.sh --fetch-only\n  \
             After a pin move, record the new numbers in `PINNED` in \
             crates/conformance/src/corpus.rs.",
            src_dir.display(),
            counts(found),
            counts(self)
        ))
    }
}

/// Read every `prop_` property out of the Haskell tree rooted at `src_dir`
/// (normally `<repo>/src/ShellCheck`), sorted by id for a stable order.
pub fn extract(src_dir: &Path) -> Result<Vec<Entry>, String> {
    Ok(coverage(src_dir)?.entries)
}

/// The property scripts of the tree at `src_dir`, as input for generated
/// scripts. Without a tree there are none, and a line on standard error says
/// so. A tree that cannot be read is an error: other input would go under the
/// same seed and size.
pub fn seeds(src_dir: &Path) -> Result<Vec<String>, String> {
    if !src_dir.is_dir() && !frozen(src_dir).is_file() {
        eprintln!(
            "no upstream tree at {}: the generated scripts hold no property scripts",
            src_dir.display()
        );
        return Ok(Vec::new());
    }
    Ok(extract(src_dir)?.into_iter().map(|e| e.script).collect())
}

/// Where a repository keeps its frozen corpus, from its Haskell tree.
fn frozen(src_dir: &Path) -> PathBuf {
    src_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or(src_dir)
        .join("rust/conformance-corpus.json")
}

/// Load frozen corpus data when present, otherwise extract the external Haskell
/// source, including metadata for properties without replayable scripts.
pub fn coverage(src_dir: &Path) -> Result<Coverage, String> {
    let frozen = frozen(src_dir);
    if frozen.is_file() {
        let json = std::fs::read_to_string(&frozen).map_err(|e| e.to_string())?;
        return serde_json::from_str(&json).map_err(|e| format!("{}: {e}", frozen.display()));
    }
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    let mut stack = vec![src_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rd = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for ent in rd {
            let ent = ent.map_err(|e| format!("{}: {e}", dir.display()))?;
            let p = ent.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "hs") {
                files.push(p);
            }
        }
    }
    files.sort();
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    let mut unread = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display()))?;
        let name = f
            .file_name()
            .map_or_default(|s| s.to_string_lossy().into_owned());
        // `src/ShellCheck/...` as the repository spells it, so an annotation
        // can name a file GitHub can find. `src_dir` is the tree's
        // `src/ShellCheck`, which is the prefix to restore.
        let rel = f.strip_prefix(src_dir).map_or_else(
            |_| f.to_string_lossy().into_owned(),
            |p| format!("src/ShellCheck/{}", p.to_string_lossy()),
        );
        let mut entries = extract_text(&name, &text);
        for e in &mut entries {
            e.path.clone_from(&rel);
        }
        unread.extend(
            unreadable(&text)
                .into_iter()
                .map(|id| format!("{rel} {id}")),
        );
        optional_checks(&text).map_err(|e| format!("{rel}: {e}"))?;
        // Every property the file defines, so the ones with no script to
        // replay are counted rather than passed over in silence.
        let extracted: std::collections::HashSet<&str> =
            entries.iter().map(|e| e.id.as_str()).collect();
        for prop in property_names(&text) {
            if !extracted.contains(prop.as_str()) {
                skipped.push((name.clone(), prop));
            }
        }
        out.extend(entries);
    }
    if !unread.is_empty() {
        return Err(format!(
            "{} properties name a helper the gate replays and hold a string literal, but \
             gave no script. Teach `replayable` in crates/conformance/src/corpus.rs their \
             form:\n  {}",
            unread.len(),
            unread.join("\n  ")
        ));
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    // Two modules can define the same property name -- Analytics.hs and
    // Checks/Commands.hs both have `prop_checkPS13`, and there are a dozen more
    // like it. Dropping either would silently cost the gate a property, so
    // qualify both with the file they came from instead.
    let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for e in &out {
        *seen.entry(e.id.as_str()).or_default() += 1;
    }
    let dupes: std::collections::HashSet<String> = seen
        .iter()
        .filter(|(_, n)| **n > 1)
        .map(|(k, _)| (*k).to_string())
        .collect();
    for e in &mut out {
        if dupes.contains(&e.id) {
            e.id = format!("{}:{}", e.file, e.id);
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    skipped.sort();
    Ok(Coverage {
        entries: out,
        skipped,
    })
}

/// Fixtures the tests of this crate share.
#[cfg(test)]
pub mod testing {
    use super::*;

    /// Write an upstream tree at `root` whose version is the pinned one, which the fake oracle
    /// reports: one property for each of `scripts`, and one optional check for each pair of a
    /// positive and a negative example.
    pub fn upstream_tree(root: &Path, scripts: &[&str], optional: &[(&str, &str)]) {
        let src = root.join("src/ShellCheck");
        std::fs::create_dir_all(src.join("Checks")).expect("create the tree");
        let version = crate::oracle::testing::pinned();
        std::fs::write(
            root.join("ShellCheck.cabal"),
            format!("Version: {version}\n"),
        )
        .expect("write the tree");
        let properties: Vec<String> = (1..)
            .zip(scripts)
            .map(|(n, script)| format!("prop_checkFake{n} = verify checkFake {script:?}\n"))
            .collect();
        std::fs::write(src.join("Analytics.hs"), properties.concat()).expect("write the tree");
        let checks: Vec<String> = (1..)
            .zip(optional)
            .map(|(n, (positive, negative))| {
                format!(
                    "    cdName = \"fake-{n}\",\n    cdPositive = {positive:?},\n    cdNegative = {negative:?}\n    }}, checkFakeOptional{n})\n"
                )
            })
            .collect();
        std::fs::write(src.join("Checks/Commands.hs"), checks.concat()).expect("write the tree");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_property() {
        let e = extract_text("X.hs", r#"prop_checkFoo1 = verify checkFoo "echo $x""#);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].id, "prop_checkFoo1");
        assert_eq!(e[0].helper, "verify");
        assert_eq!(e[0].script, "echo $x");
    }

    // The line a property is defined on is what a CI annotation points at, and
    // an annotation on the wrong line is worse than none: it blames code that
    // is fine. 1-based, and counted from the property's first line even when
    // the definition continues onto following ones.
    #[test]
    fn property_line_is_where_the_definition_starts() {
        let text = "module X where\n\
                    \n\
                    prop_a = verify checkFoo \"one\"\n\
                    prop_b = verify checkFoo\n    \"two\"\n\
                    prop_c = verify checkFoo \"three\"\n";
        let e = extract_text("X.hs", text);
        let at = |id: &str| e.iter().find(|x| x.id == id).map(|x| x.line);
        assert_eq!(at("prop_a"), Some(3));
        assert_eq!(
            at("prop_b"),
            Some(4),
            "the first line, not the continuation"
        );
        assert_eq!(at("prop_c"), Some(6));
    }

    #[test]
    fn frozen_corpus_retains_snapshot_inputs() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let corpus = coverage(&root.join("src/ShellCheck")).expect("frozen corpus");
        assert_eq!(corpus.entries.len(), 2067);
        assert_eq!(corpus.skipped.len(), 290);
        assert!(corpus.entries.windows(2).all(|p| p[0].id < p[1].id));
        assert!(
            corpus
                .entries
                .iter()
                .any(|e| e.id.ends_with("prop_checkUncheckedCdInFunction10"))
        );
    }

    /// The numbers the gate holds a tree to are those of the pinned tree.
    #[test]
    fn the_pinned_tree_holds_the_recorded_extent() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.cache/upstream-shellcheck");
        let src = src.join("src/ShellCheck");
        if !src.is_dir() {
            assert!(
                !crate::oracle::oracle_required(),
                "CONFORMANCE_REQUIRE_ORACLE is set and there is no upstream tree at {} \
                 (fetch it: tools/oracle.sh --fetch-only)",
                src.display()
            );
            println!("skipped: no upstream tree at {}", src.display());
            return;
        }
        let coverage = coverage(&src).expect("the pinned tree");
        let optional = optional_examples(&src).expect("the optional checks");
        assert_eq!(Extent::of(&coverage, &optional), PINNED);
    }

    #[test]
    fn a_tree_with_another_extent_is_refused() {
        let src = Path::new("upstream/src/ShellCheck");
        assert_eq!(PINNED.check(&PINNED, src), Ok(()));
        for found in [
            Extent {
                replayable: PINNED.replayable - 1,
                ..PINNED
            },
            Extent {
                unreplayable: PINNED.unreplayable + 1,
                ..PINNED
            },
            Extent {
                optional_checks: 0,
                ..PINNED
            },
            Extent {
                about_optional: PINNED.about_optional - 1,
                ..PINNED
            },
        ] {
            let refused = PINNED.check(&found, src).expect_err("another extent");
            assert!(
                refused.starts_with("upstream/src/ShellCheck holds "),
                "{refused}"
            );
            assert!(
                refused.contains("the pinned tree holds 2287 properties with a script, 288 without and 12 optional checks that 121 properties are about"),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_literal_in_a_parenthesised_target_is_not_the_script() {
        let e = extract_text(
            "X.hs",
            r#"prop_checkSudoArgs1 = verify (checkSudoArgs "sudo") "sudo cd /root""#,
        );
        assert_eq!(e[0].script, "sudo cd /root");
        let e = extract_text(
            "X.hs",
            r#"prop_x = isOk (foo (bar "a") (string "b") >> baz) "script""#,
        );
        assert_eq!(e[0].script, "script");
    }

    #[test]
    fn a_parenthesis_in_a_character_literal_ends_no_target() {
        for target in [
            "(char '(')",
            "(char ')')",
            r"(char '\'' >> char ')')",
            r"(char '\\' >> char '(')",
            r"(oneOf ['(', '\x29', '\SOH'] >> foldl' (f ')'))",
            "(verse' True)",
            "(a' (b' c))",
        ] {
            let e = extract_text("X.hs", &format!("prop_x = isOk {target} \"script\""));
            assert_eq!(e.len(), 1, "{target}");
            assert_eq!(e[0].script, "script", "{target}");
            let (name, _) = first_argument(&pieces(&format!("{target} x"))).expect("a target");
            assert_eq!(name, target[1..target.len() - 1], "{target}");
        }
    }

    #[test]
    fn unlines_ends_each_line_with_a_line_feed() {
        let e = extract_text(
            "X.hs",
            r#"prop_x = verifyNot checkFoo $ unlines ["a\\", "  | b"]"#,
        );
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].helper, "verifyNot");
        assert_eq!(e[0].script, "a\\\n  | b\n");
    }

    /// The pinned tree has none of these forms, and in most of them the last
    /// literal is not the script.
    #[test]
    fn a_script_in_another_form_is_named() {
        for form in [
            r#"verify checkFoo ("echo " ++ "$1")"#,
            r#"verify checkFoo $ "echo " ++ "$1""#,
            r#"verify checkFoo $ unlines ["echo", "$1"] ++ "a""#,
            r#"verify checkFoo $ unlines ["echo" ++ "$1"]"#,
            r#"verify checkFoo $ unlines ["echo", script]"#,
            r#"verify checkFoo $ unlines (tail ["echo", "$1"])"#,
            r#"verify checkFoo $ unwords ["echo", "$1"]"#,
            r#"verify (checkFoo "x") script where script = "echo real""#,
            "verify (checkFoo \"x\") script\n  where\n    script = \"echo real\"",
            "verify target \"echo\"\n  where\n    target = checkFoo \"x\"",
            r#"verify (checkFoo "x") script"#,
            r#"verify (checkFoo "x""#,
            r#"verify $ foo "x""#,
            r#"verifyCodes checkFoo codes "echo""#,
            r#"verifyCodes checkFoo "echo" (code "2086")"#,
            r#"verifyTreeFix checkFoo ("a" ++ "b") "c""#,
            r#"verifyTreeFix checkFoo "a" "b" "c""#,
            r#"verifyTreeFix checkFoo "only""#,
            r#"verify' checkFoo "a""#,
            r#"verify_ checkFoo "a""#,
            r#"verifyTree2 checkFoo "a""#,
        ] {
            let text = format!("prop_x = {form}\n");
            assert_eq!(extract_text("X.hs", &text), Vec::<Entry>::new(), "{form}");
            assert_eq!(unreadable(&text), ["prop_x"], "{form}");
        }
    }

    #[test]
    fn a_variant_of_a_helper_is_reported_with_every_form() {
        for helper in HELPERS.iter().chain([&CHECK]) {
            for suffix in ["'", "_", "2", "''", "_tree"] {
                for arguments in [r#""a""#, r#"(checkFoo) "a""#, r#"checkFoo [1] "a""#] {
                    let text = format!("prop_x = {helper}{suffix} {arguments}\n");
                    assert_eq!(extract_text("X.hs", &text), Vec::<Entry>::new(), "{text}");
                    assert_eq!(unreadable(&text), ["prop_x"], "{text}");
                }
            }
        }
    }

    #[test]
    fn verify_codes_list_is_skipped() {
        let e = extract_text(
            "X.hs",
            r##"prop_x = verifyCodes checkEqualsInCommand [2277] "#!/bin/bash\n0='foo'""##,
        );
        assert_eq!(e[0].helper, "verifyCodes");
        assert_eq!(e[0].script, "#!/bin/bash\n0='foo'");
        for codes in ["[1]", "[1, 2]", "[]"] {
            let text = format!("prop_x = verifyCodes checkFoo \"x\" {codes} -- why\n");
            let e = extract_text("X.hs", &text);
            assert_eq!(e.len(), 1, "{text}");
            assert_eq!(e[0].script, "x");
        }
    }

    #[test]
    fn continuation_line_is_joined() {
        let e = extract_text(
            "X.hs",
            "prop_checkFunctionsUsedExternally1 =\n    verifyTree checkFunctionsUsedExternally \"foo() { :; }; sudo foo\"\n",
        );
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].helper, "verifyTree");
        assert_eq!(e[0].script, "foo() { :; }; sudo foo");
    }

    /// Neither a blank line nor a comment in the first column ends a Haskell
    /// definition whose next line is indented.
    #[test]
    fn a_property_goes_on_after_a_blank_line_and_a_comment() {
        for between in ["\n", "  \n", "-- why\n", "\n-- why\n\n-- more\n"] {
            let text = format!(
                "prop_a = verify checkFoo\n{between}    \"one\"\n\
                 \n-- | Not a part of either.\n\
                 prop_b = verify checkFoo \"two\"\n\
                 \n-- | A check.\n\
                 checkFoo = bar\n    \"three\"\n"
            );
            let e = extract_text("X.hs", &text);
            let found: Vec<_> = e.iter().map(|x| (x.id.as_str(), &*x.script)).collect();
            assert_eq!(found, [("prop_a", "one"), ("prop_b", "two")], "{text}");
        }
    }

    #[test]
    fn negated_is_ok_is_is_not_ok() {
        let e = extract_text(
            "Parser.hs",
            r#"prop_readCondition27 = not $ isOk readConditionCommand "[[ x ]] foo""#,
        );
        assert_eq!(e[0].helper, "isNotOk");
        assert_eq!(e[0].script, "[[ x ]] foo");
    }

    #[test]
    fn the_equals_sign_needs_no_spaces() {
        let e = extract_text(
            "X.hs",
            "prop_a =verifyNotTree checkFoo \"one\"\n\
             prop_b= verify checkFoo \"two\"\n\
             prop_c=verify checkFoo \"three\"\n",
        );
        let found: Vec<_> = e
            .iter()
            .map(|x| (x.id.as_str(), x.helper.as_str(), x.script.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("prop_a", "verifyNotTree", "one"),
                ("prop_b", "verify", "two"),
                ("prop_c", "verify", "three"),
            ]
        );
    }

    #[test]
    fn a_fix_property_names_the_script_before_its_fixed_text() {
        let e = extract_text(
            "X.hs",
            r#"prop_x = verifyTreeFix checkFoo "[ -x foo ]" "[[ -x foo ]]""#,
        );
        assert_eq!(e[0].helper, "verifyTreeFix");
        assert_eq!(e[0].script, "[ -x foo ]");
        let e = extract_text("X.hs", r#"prop_x = verifyTreeFix checkFoo "only""#);
        assert_eq!(e, Vec::<Entry>::new());
    }

    #[test]
    fn a_comment_line_ends_with_its_line() {
        let e = extract_text(
            "X.hs",
            "prop_x =\n    -- expects \"this\" to pass\n    verify checkFoo \"script\"\n",
        );
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].script, "script");
    }

    #[test]
    fn a_checker_property_names_the_script_check_is_applied_to() {
        let text = "prop_a = check \"echo \\\"$12\\\"\" == [1037]\n\
                    prop_b =\n    null $ check \"true\"\n\
                    prop_c = [2086] == check \"echo $1\"\n\
                    prop_d = null $\n    check \"#!/bin/sh\\ntrue\"\n";
        let found: Vec<_> = extract_text("Checker.hs", text)
            .into_iter()
            .map(|x| (x.id, x.helper, x.script))
            .collect();
        let entry =
            |id: &str, script: &str| (id.to_string(), "check".to_string(), script.to_string());
        assert_eq!(
            found,
            [
                entry("prop_a", "echo \"$12\""),
                entry("prop_b", "true"),
                entry("prop_c", "echo $1"),
                entry("prop_d", "#!/bin/sh\ntrue"),
            ]
        );
    }

    #[test]
    fn a_checker_property_can_name_its_script_in_a_where_block() {
        let text = "prop_a = 1044 `elem` result\n  where\n    result = check \"cat << eof\"\n\
                    prop_b = verify checkFoo \"next\"\n";
        let e = extract_text("Checker.hs", text);
        assert_eq!(e.len(), 2);
        assert_eq!((e[0].id.as_str(), e[0].line), ("prop_a", 1));
        assert_eq!(e[0].script, "cat << eof");
        assert_eq!((e[1].id.as_str(), e[1].line), ("prop_b", 4));
    }

    // These run the checker with other files, another file name or an rc
    // file. One script does not replay them, and no entry is the honest
    // answer.
    #[test]
    fn a_checker_property_with_more_than_a_script_gives_no_entry() {
        let text = "prop_a =\n    null $ checkWithIncludes [(\"lib\", \"bar=1\")] \"source lib\"\n\
                    prop_b = null result\n  where\n    result = checkWithSpec [] emptyCheckSpec {\n        \
                    csFilename = \"file.ksh\",\n        csScript = \"(( 3.14 ))\"\n    }\n\
                    prop_c = all check optionalTreeChecks\n  where\n    check (desc, check) =\n        \
                    verifyNotTree check (cdNegative desc)\n";
        assert_eq!(extract_text("Checker.hs", text), Vec::<Entry>::new());
        assert_eq!(unreadable(text), Vec::<String>::new());
    }

    #[test]
    fn a_property_with_a_script_and_no_entry_is_named() {
        let text = "prop_plain = verify checkFoo \"fine\"\n\
                    prop_both = and [verify checkFoo \"a\", verifyNot checkFoo \"b\"]\n\
                    prop_and = verify checkFoo \"a\" && verifyNot checkFoo \"b\"\n\
                    prop_twice = check \"a\" == check \"b\"\n\
                    prop_negated = not (isOk readFoo \"x\")\n\
                    prop_where = null result\n  where\n    result = check \"a\" ++ check (\"b\")\n\
                    prop_mixed = check \"a\" == other\n  where\n    other = check (\"b\")\n\
                    prop_pure = groupByLink (==) \"ab\" == [\"a\", \"b\"]\n";
        assert_eq!(
            unreadable(text),
            [
                "prop_both",
                "prop_and",
                "prop_twice",
                "prop_negated",
                "prop_where",
                "prop_mixed"
            ]
        );
    }

    // A parameter or a guard can decide the script, so such a property gives
    // no entry. It is named like any other that carries a script.
    #[test]
    fn a_property_with_a_parameter_or_a_guard_is_named() {
        let text = "prop_param a = verify checkFoo \"arg\"\n\
                    prop_guard\n    | True = verify checkFoo \"guarded\"\n\
                    prop_unit () = check \"echo $1\" == [2086]\n\
                    prop_pure kvs targets =\n  smart kvs targets == dumb kvs targets\n\
                    prop_typed :: Bool\n\
                    prop_plain = verify checkFoo \"fine\"\n";
        let entries = extract_text("X.hs", text);
        let ids: Vec<_> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["prop_plain"]);
        assert_eq!(unreadable(text), ["prop_param", "prop_guard", "prop_unit"]);
    }

    #[test]
    fn extraction_stops_at_a_property_it_cannot_read() {
        let scratch = crate::oracle::testing::Scratch::new("corpus-unreadable");
        let src = scratch.path().join("src/ShellCheck");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("X.hs"), "prop_a = verify checkFoo \"one\"\n").unwrap();
        assert_eq!(coverage(&src).map(|c| c.entries.len()), Ok(1));

        std::fs::write(
            src.join("X.hs"),
            "prop_a = verify checkFoo \"one\"\nprop_b = id $ verify checkFoo \"two\"\n",
        )
        .unwrap();
        let refused = coverage(&src).map(|c| c.entries.len()).unwrap_err();
        assert!(refused.contains("src/ShellCheck/X.hs prop_b"), "{refused}");
    }

    /// `bench` and `shells` generate from these. They can do without a tree,
    /// but not take a tree that is refused for one that is not there.
    #[test]
    fn a_refused_tree_is_not_a_tree_without_seeds() {
        let scratch = crate::oracle::testing::Scratch::new("corpus-seeds");
        let src = scratch.path().join("src/ShellCheck");
        assert_eq!(seeds(&src), Ok(Vec::new()));

        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("X.hs"), "prop_a = verify checkFoo \"one\"\n").unwrap();
        assert_eq!(seeds(&src), Ok(vec!["one".to_string()]));

        std::fs::write(
            src.join("X.hs"),
            "prop_a = verify checkFoo \"one\"\nprop_b = id $ verify checkFoo \"two\"\n",
        )
        .unwrap();
        let refused = seeds(&src).unwrap_err();
        assert!(refused.contains("src/ShellCheck/X.hs prop_b"), "{refused}");
    }

    const OPTIONAL_TABLE: &str = "optionalTreeChecks = [\n    \
        (newCheckDescription {\n        cdName = \"useless-use-of-cat\",\n        \
        cdPositive = \"cat foo | grep bar\",\n        cdNegative = \"grep bar < foo\"\n    \
        }, nodeChecksToTreeCheck [checkUuoc])\n    \
        ,(newCheckDescription {\n        cdName = \"check-unassigned-uppercase\",\n        \
        cdPositive = \"echo $VAR\",\n        cdNegative = \"VAR=hello; echo $VAR\"\n    \
        }, checkUnassignedReferences' True)\n    \
        ,(newCheckDescription {\n        cdName = \"require-double-brackets\",\n        \
        cdPositive = \"[ -e /etc/issue ]\",\n        cdNegative = \"[[ -e /etc/issue ]]\"\n    \
        }, checkRequireDoubleBracket)\n    ]\n";

    #[test]
    fn an_optional_check_is_named_with_the_check_behind_it() {
        let pair = |check: &str, name: &str| (check.to_string(), name.to_string());
        assert_eq!(
            optional_checks(OPTIONAL_TABLE),
            Ok(vec![
                pair("checkUuoc", "useless-use-of-cat"),
                pair(
                    "checkUnassignedReferences' True",
                    "check-unassigned-uppercase"
                ),
                pair("checkRequireDoubleBracket", "require-double-brackets"),
            ])
        );
        let unclosed = "    cdName = \"\",\n    }\n    cdName = \"first\",\n    \
                        cdName = \"second\",\n    }, checkSecond)\n";
        assert_eq!(
            optional_checks(unclosed),
            Err("optional check first: no check after its description".to_string())
        );
    }

    #[test]
    fn a_property_about_an_optional_check_names_it() {
        let text = format!(
            "{OPTIONAL_TABLE}\
             prop_checkUuoc1 = verify checkUuoc \"cat foo | grep bar\"\n\
             prop_checkUnassignedReferences1 = verifyNotTree checkUnassignedReferences \"echo $VAR\"\n\
             prop_checkUnassignedReferences38 = verifyTree (checkUnassignedReferences' True) \"echo $VAR\"\n\
             prop_checkRequireDoubleBracket5 = verifyTreeFix checkRequireDoubleBracket \"[ -x foo ]\" \"[[ -x foo ]]\"\n\
             prop_checkSudoArgs1 = verify (checkSudoArgs \"sudo\") \"sudo cd /root\"\n\
             prop_findsAnalysisIssue = check \"echo $1\" == [2086]\n"
        );
        let enabled: Vec<_> = extract_text("Analytics.hs", &text)
            .into_iter()
            .map(|x| (x.id, x.enable))
            .collect();
        let entry = |id: &str, enable: Option<&str>| (id.to_string(), enable.map(str::to_string));
        assert_eq!(
            enabled,
            [
                entry("prop_checkUuoc1", Some("useless-use-of-cat")),
                entry("prop_checkUnassignedReferences1", None),
                entry(
                    "prop_checkUnassignedReferences38",
                    Some("check-unassigned-uppercase")
                ),
                entry(
                    "prop_checkRequireDoubleBracket5",
                    Some("require-double-brackets")
                ),
                entry("prop_checkSudoArgs1", None),
                entry("prop_findsAnalysisIssue", None),
            ]
        );
    }

    /// The extent counts the properties that name an optional check, so a
    /// table entry that no property matches any more changes it.
    #[test]
    fn the_extent_counts_the_properties_about_an_optional_check() {
        let scratch = crate::oracle::testing::Scratch::new("corpus-optional");
        let src = scratch.path().join("src/ShellCheck");
        std::fs::create_dir_all(&src).unwrap();
        let properties = "prop_checkUuoc1 = verify checkUuoc \"cat foo | grep bar\"\n\
                          prop_checkSudoArgs1 = verify checkSudoArgs \"sudo cd /\"\n";
        let about_optional = |table: &str| {
            std::fs::write(src.join("Analytics.hs"), format!("{table}{properties}")).unwrap();
            let coverage = coverage(&src).unwrap();
            Extent::of(&coverage, &[]).about_optional
        };
        assert_eq!(about_optional(OPTIONAL_TABLE), 1);
        let respelled = OPTIONAL_TABLE.replace("[checkUuoc]", "[checkUuoc params]");
        assert_eq!(about_optional(&respelled), 0);
    }

    #[test]
    fn the_frozen_corpus_names_no_optional_check() {
        let entry: Entry = serde_json::from_str(
            r#"{"id":"prop_a","file":"X.hs","line":1,"path":"src/ShellCheck/X.hs","helper":"verify","script":"true"}"#,
        )
        .unwrap();
        assert_eq!(entry.enable, None);
        assert!(!serde_json::to_string(&entry).unwrap().contains("enable"));
    }

    #[test]
    fn verify_not_is_not_read_as_verify() {
        let e = extract_text("X.hs", r#"prop_x = verifyNot checkFoo "ok""#);
        assert_eq!(e[0].helper, "verifyNot");
        let e = extract_text("X.hs", r#"prop_x = verifyNotTree checkFoo "ok""#);
        assert_eq!(e[0].helper, "verifyNotTree");
    }

    #[test]
    fn escapes() {
        assert_eq!(unescape(r"a\nb"), "a\nb");
        assert_eq!(unescape(r#"say \"hi\""#), "say \"hi\"");
        assert_eq!(unescape(r"back\\slash"), r"back\slash");
        assert_eq!(unescape(r"\x41\x42"), "AB");
        assert_eq!(unescape(r"\o101"), "A");
        assert_eq!(unescape(r"\65"), "A");
        assert_eq!(unescape(r"\NUL"), "\0");
        assert_eq!(unescape(r"\ESC[0m"), "\u{1b}[0m");
        // A shell backslash-escape survives as a literal backslash pair.
        assert_eq!(unescape(r"echo \\e"), r"echo \e");
    }

    #[test]
    fn string_gap_vanishes() {
        assert_eq!(unescape("one\\   \\two"), "onetwo");
    }

    #[test]
    fn comments_do_not_yield_literals() {
        let lits = string_literals(r#"foo "keep" -- "dropped""#);
        assert_eq!(lits, vec!["keep".to_string()]);
    }

    #[test]
    fn quote_char_literal_does_not_open_a_string() {
        let lits = string_literals(r#"f '"' "real""#);
        assert_eq!(lits, vec!["real".to_string()]);
    }

    #[test]
    fn non_property_lines_are_ignored() {
        assert_eq!(
            extract_text("X.hs", "checkFoo = doStuff \"not a prop\""),
            Vec::<Entry>::new()
        );
    }
}
