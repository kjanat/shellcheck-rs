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
//! The extraction is a small Haskell-string-literal lexer: the script is the
//! last string literal on the (possibly continued) property line, unescaped
//! per the Haskell report — `\n`, `\\`, `\"`, `\x41`, `\o17`, `\123`, ASCII
//! mnemonics like `\NUL`, and string gaps (`\   \`).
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

/// How often `pieces` name a helper the gate replays, outside the literals.
fn helper_uses(pieces: &[Piece]) -> usize {
    pieces
        .iter()
        .filter_map(|piece| match piece {
            Piece::Code(code) => Some(code),
            Piece::Literal(_) => None,
        })
        .flat_map(|code| code.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\'')))
        .filter(|identifier| HELPERS.contains(identifier) || *identifier == CHECK)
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
                let whole = !before.ends_with(|c: char| c.is_alphanumeric() || c == '_');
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
    /// What follows the `=`, up to the `where` block if there is one.
    body: String,
    /// The `where` block, or nothing.
    local: String,
}

/// Every `prop_` definition in `text` that has a body.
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
        // it. The lines keep their ends, so that a comment ends with its own.
        let mut body = line.to_string();
        let mut local = String::new();
        let mut in_where = false;
        let mut j = i + 1;
        while j < lines.len() && !lines[j].is_empty() && lines[j].starts_with(char::is_whitespace) {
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
        let Some(rest) = body[name_len..].trim_start().strip_prefix('=') else {
            continue;
        };
        out.push(Property {
            id: body[..name_len].to_string(),
            line: defined_at,
            body: rest.to_string(),
            local,
        });
    }
    out
}

/// The helper a property states itself with, and the script it is about.
fn replayable(property: &Property) -> Option<(&'static str, String)> {
    let body = pieces(&property.body);
    // The helper is the leading identifier of the body.
    let leading = match body.first() {
        Some(Piece::Code(code)) => code.trim_start(),
        _ => "",
    };
    let leading = leading
        .strip_prefix("not $ isOk")
        .map_or_else(|| leading.to_string(), |rest| format!("isNotOk{rest}"));
    let helper = HELPERS.iter().find(|h| {
        leading.starts_with(**h) && !leading[h.len()..].starts_with(|c: char| c.is_alphanumeric())
    });
    let literals: Vec<&str> = body
        .iter()
        .filter_map(|piece| match piece {
            Piece::Literal(literal) => Some(literal.as_str()),
            Piece::Code(_) => None,
        })
        .collect();
    // Two helpers in one property are two scripts, and one entry would lose
    // the other. No property has them, and `unreadable` reports one that
    // does.
    if helper_uses(&body) > 1 {
        return None;
    }
    match helper {
        // `verifyTreeFix check script expected`: the last literal is the
        // script after its fixes, and the one before it is the script.
        Some(&"verifyTreeFix") => {
            let script = literals.len().checked_sub(2).map(|at| literals[at])?;
            Some(("verifyTreeFix", script.to_string()))
        }
        // The script is the last string literal on the line: a parenthesised
        // target like `(checkSudoArgs "sudo")` contributes an earlier one.
        Some(helper) => Some((*helper, (*literals.last()?).to_string())),
        None => {
            let local = pieces(&property.local);
            let mut checked = checked_literals(&body);
            checked.extend(checked_literals(&local));
            let [script] = checked[..] else {
                return None;
            };
            Some((CHECK, script.to_string()))
        }
    }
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
    properties(text)
        .into_iter()
        .filter_map(|property| {
            let (helper, script) = replayable(&property)?;
            Some(Entry {
                id: property.id,
                file: file.to_string(),
                line: property.line,
                // Filled in by `coverage`, which is the only caller that knows
                // where the file sits in the tree.
                path: String::new(),
                helper: helper.to_string(),
                script,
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
/// These are the checks `--enable` turns on, and nothing else in the gate
/// reaches them: a property's script runs with the default check set, so an
/// optional check that does nothing at all agrees with the oracle on every
/// script in the corpus. Upstream holds them to `prop_verifyOptionalExamples`;
/// this extracts the same examples so the gate can.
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
}

/// What the pinned upstream tree holds. A pin move changes these numbers with
/// the pin, so a tree that gives other numbers is not the pinned one, or the
/// extraction no longer reads it.
pub const PINNED: Extent = Extent {
    replayable: 2287,
    unreplayable: 288,
    optional_checks: 12,
};

impl Extent {
    /// What `coverage` and `optional` hold.
    pub const fn of(coverage: &Coverage, optional: &[OptionalExample]) -> Self {
        Self {
            replayable: coverage.entries.len(),
            unreplayable: coverage.skipped.len(),
            optional_checks: optional.len(),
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
                "{} properties with a script, {} without and {} optional checks",
                extent.replayable, extent.unreplayable, extent.optional_checks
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

/// Load frozen corpus data when present, otherwise extract the external Haskell
/// source, including metadata for properties without replayable scripts.
pub fn coverage(src_dir: &Path) -> Result<Coverage, String> {
    let frozen = src_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or(src_dir)
        .join("rust/conformance-corpus.json");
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

    /// Write an upstream tree at `root` whose version is `fake`: one property for each of
    /// `scripts`, and one optional check for each pair of a positive and a negative example.
    pub fn upstream_tree(root: &Path, scripts: &[&str], optional: &[(&str, &str)]) {
        let src = root.join("src/ShellCheck");
        std::fs::create_dir_all(src.join("Checks")).expect("create the tree");
        std::fs::write(root.join("ShellCheck.cabal"), "Version: fake\n").expect("write the tree");
        let properties: Vec<String> = (1..)
            .zip(scripts)
            .map(|(n, script)| format!("prop_checkFake{n} = verify checkFake {script:?}\n"))
            .collect();
        std::fs::write(src.join("Analytics.hs"), properties.concat()).expect("write the tree");
        let checks: Vec<String> = (1..)
            .zip(optional)
            .map(|(n, (positive, negative))| {
                format!(
                    "    cdName = \"fake-{n}\",\n    cdPositive = {positive:?},\n    cdNegative = {negative:?}\n"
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
        ] {
            let refused = PINNED.check(&found, src).expect_err("another extent");
            assert!(
                refused.starts_with("upstream/src/ShellCheck holds "),
                "{refused}"
            );
            assert!(
                refused.contains("the pinned tree holds 2287 properties with a script, 288 without and 12 optional checks"),
                "{refused}"
            );
        }
    }

    #[test]
    fn parenthesised_target_takes_the_last_literal() {
        let e = extract_text(
            "X.hs",
            r#"prop_checkSudoArgs1 = verify (checkSudoArgs "sudo") "sudo cd /root""#,
        );
        assert_eq!(e[0].script, "sudo cd /root");
    }

    #[test]
    fn verify_codes_list_is_skipped() {
        let e = extract_text(
            "X.hs",
            r##"prop_x = verifyCodes checkEqualsInCommand [2277] "#!/bin/bash\n0='foo'""##,
        );
        assert_eq!(e[0].helper, "verifyCodes");
        assert_eq!(e[0].script, "#!/bin/bash\n0='foo'");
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
                    prop_pure = groupByLink (==) \"ab\" == [\"a\", \"b\"]\n";
        assert_eq!(
            unreadable(text),
            ["prop_both", "prop_and", "prop_twice", "prop_negated"]
        );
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
