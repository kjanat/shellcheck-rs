//! Differential fuzzing: shell nobody wrote a test for.
//!
//! `gate` replays ShellCheck's own properties, so it can only ever prove that
//! the port handles what upstream already thought to test. Divergences have
//! shipped straight through a green gate: a check that fired SC2066 on
//! `for x in "a b"`, three codes emitted twice from two modules, five checks
//! missing outright. None of those shapes appear in the property corpus.
//!
//! This module produces shapes that are not in any corpus — generated from a
//! shell-flavoured grammar, and mutated out of the property scripts — runs both
//! tools over each round of them in one of upstream's dialects, or in every one
//! with `--all-shells`, and reports any difference in the full json1 payload.
//! Each distinct divergence is then shrunk, by removing lines
//! and then character runs, to the smallest input that still diverges, so the
//! report is a set of minimal reproducers rather than a pile of noise.

use std::collections::BTreeMap;
use std::collections::HashSet;

use actions_rs::Annotation;

use crate::Args;
use crate::CommentKey;
use crate::corpus;
use crate::keys_match;
use crate::oracle::Oracle;
use crate::port_keys;
use crate::render_keys;
use crate::unanswered::Unanswered;

/// A divergence as the search records it: signature, dialect, the input that
/// produced it, and both sides' answers.
type Finding = (
    String,
    Option<String>,
    String,
    Vec<CommentKey>,
    Vec<CommentKey>,
);

// Deterministic RNG (xorshift64*), so a seed reproduces a run exactly.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(2_685_821_657_736_338_717).max(1))
    }
    const fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(2_685_821_657_736_338_717)
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let Ok(i) = usize::try_from(self.next_u64() % n as u64) else {
            unreachable!("a remainder below {n} fits in usize")
        };
        i
    }
    fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + self.below(hi - lo + 1)
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len())]
    }
    /// True with probability `num/100`.
    const fn chance(&mut self, pct: u64) -> bool {
        self.next_u64() % 100 < pct
    }
}

// Vocabulary
/// Upstream's dialects, and `None` for the one a script names itself.
const SHELLS: [Option<&str>; 6] = [
    None,
    Some("bash"),
    Some("sh"),
    Some("dash"),
    Some("ksh"),
    Some("busybox"),
];

const WORDS: [&str; 9] = [
    "foo", "bar", "$var", "\"$var\"", "'lit'", "*.txt", "$(cmd)", "`cmd`", "--",
];

/// Texts for quotes with a line feed that a pattern of a check must not cross.
const TEXTS_OVER_LINES: [&str; 4] = ["a\nb", "a `b\nc` d", "a*\n*", "a'\nb"];

const EXPANSIONS: [&str; 24] = [
    "$var",
    "${var}",
    "\"$var\"",
    "${var:-def}",
    "${var:1:2}",
    "${var//a/b}",
    "${var^^}",
    "${!var}",
    "${#var}",
    "${arr[@]}",
    "\"${arr[@]}\"",
    "${arr[*]}",
    "$@",
    "\"$@\"",
    "$*",
    "$?",
    "$$",
    "$!",
    "$(cmd)",
    "`cmd`",
    "$((1+2))",
    "$[1+2]",
    "$(<file)",
    "${!pre@}",
];

const CMDS: [&str; 40] = [
    "echo", "printf", "read", "eval", "export", "local", "declare", "readonly", "unset", "trap",
    "alias", "source", ".", "cd", "exit", "return", "set", "let", "getopts", "grep", "sed", "awk",
    "find", "tr", "ls", "rm", "cp", "mv", "ln", "mkdir", "chmod", "xargs", "sudo", "su", "ssh",
    "which", "expr", "test", "time", "builtin",
];

const REDIRS: [&str; 13] = [
    "> out",
    ">> out",
    "< in",
    "2> err",
    "2>&1",
    "&> both",
    ">& both",
    "<<< 'here'",
    "3< f",
    "{fd}> f",
    "10> f",
    "> /dev/null",
    "> /dev/tcp/h/80",
];

const TEST_OPS: [&str; 12] = [
    "-eq", "-ne", "-lt", "-gt", "=", "==", "!=", "=~", "<", ">", "-nt", "-ef",
];

const UNARY_OPS: [&str; 10] = ["-z", "-n", "-e", "-f", "-d", "-v", "-a", "-o", "-r", "-x"];

const SHEBANGS: [&str; 7] = [
    "#!/bin/sh",
    "#!/bin/bash",
    "#!/bin/dash",
    "#!/bin/ksh",
    "#!/usr/bin/env bash",
    "#!/bin/bash -e",
    "#!/bin/zsh",
];

/// What can stand between two parts of a `case`. An operator at the start of a line is an error.
const BREAKS: [&str; 8] = [" ", " ", " ", "\n", " # a\n", "\n\n", "\n| ", "\n&>f "];

const INSERTS: [&str; 34] = [
    "\"", "'", "`", "$", "\\", "{", "}", "(", ")", "[", "]", ";", "|", "&", "<", ">", "#", "\n",
    " ", "\t", "$(", "${", "$((", "[[", "]]", "done", "fi", "esac", "!", "*", "@", "+=", "--",
    " \\\n ",
];

/// Letters outside ASCII for the names in one input of sixteen: three that have a case, which
/// upstream takes in the name of a variable, and one that has none.
const LETTERS: [&str; 4] = ["é", "ß", "Σ", "日"];

/// The input with one of [`LETTERS`] for the names `var` and `my_func` and for the `i` of a loop.
/// The text of the input picks, so the other fifteen stay what they were. Only `run` asks for
/// it: the inputs of [`sample_scripts`], which the snapshot freezes, have no such letter.
fn with_a_letter_outside_ascii(script: String) -> String {
    let hash = script
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    if !hash.is_multiple_of(16) {
        return script;
    }
    let letter = LETTERS[usize::try_from((hash >> 8) % 4).unwrap_or(0)];
    script
        .replace("var", letter)
        .replace("my_func", letter)
        .replace("for i in", &format!("for {letter} in"))
        .replace("$i", &format!("${letter}"))
}

/// The line that starts a here document, and what ends it. Backticks read the document with a
/// parser of their own.
const HERE_DOCUMENTS: [(&str, &str); 10] = [
    ("cat <<EOF", "EOF"),
    ("cat <<'EOF'", "EOF"),
    ("cat <<\"EOF\"", "EOF"),
    ("cat <<-EOF", "EOF"),
    ("cat <<-EOF", "\tEOF"),
    ("x=`cat <<EOF", "EOF`"),
    ("x=`cat <<-EOF", "\tEOF\n`"),
    ("echo \"`cat <<EOF", "EOF`\""),
    ("x=`cat <<EOF; cat <<'END'", "EOF\n$var\nEND`"),
    ("cat <<EOF\n`cat <<END", "END`\nEOF"),
];

/// The line of a here document. A line that starts with the end token and does not end the
/// document gets a note, and a tab before the note moves its column.
const HERE_LINES: [&str; 13] = [
    "plain",
    "$var",
    "`cmd`",
    "$var ${x:-$(cmd)} $((1+2)) $undefined",
    "\\$var \\`cmd\\` \\\\",
    "\"$var\" '$x'",
    "\tEOF x",
    "\t\tEOF #x",
    "\tEOF;",
    "\tEOF)",
    "\tEOF ",
    "EOF\tx",
    "\t EOF",
];

// Generation
fn word(r: &mut Rng, depth: usize) -> String {
    match r.below(100) {
        0..=34 => r.pick(&WORDS).to_string(),
        35..=64 => r.pick(&EXPANSIONS).to_string(),
        65..=74 => format!(
            "\"{}{}\"",
            r.pick(&EXPANSIONS),
            r.pick(&["", " x", "/y", "=z"])
        ),
        75..=79 => format!("'{}'", r.pick(&["a b", "$novar", "*"])),
        80 => format!("'{}'", r.pick(&TEXTS_OVER_LINES)),
        81 => format!("\"{}\"", r.pick(&TEXTS_OVER_LINES)),
        82..=87 => r
            .pick(&["{a,b}", "{1..3}", "[ab]*", "!(x)", "?(y)", "*"])
            .to_string(),
        88..=93 if depth < 2 => format!("$({})", simple(r, depth + 1)),
        _ => r
            .pick(&["-r", "-e", "-n", "--flag=val", "-abc"])
            .to_string(),
    }
}

fn condition(r: &mut Rng, depth: usize) -> String {
    let style = *r.pick(&["[", "[[", "test"]);
    let space = if r.chance(10) { " \\\n  " } else { " " };
    let body = match r.below(100) {
        0..=39 => format!(
            " {}{space}{}{space}{}",
            word(r, depth),
            r.pick(&TEST_OPS),
            word(r, depth)
        ),
        40..=69 => format!(" {} {}", r.pick(&UNARY_OPS), word(r, depth)),
        70..=84 => format!(" {}", word(r, depth)),
        _ => format!(
            " {} {}{space}{} {}{space}{} {}",
            r.pick(&UNARY_OPS),
            word(r, depth),
            r.pick(&["-a", "-o", "&&", "||"]),
            word(r, depth),
            r.pick(&TEST_OPS),
            word(r, depth)
        ),
    };
    match style {
        "[" => format!("[{body} ]"),
        "[[" => format!("[[{body} ]]"),
        _ => format!("test{body}"),
    }
}

fn assignment(r: &mut Rng, depth: usize) -> String {
    let v = *r.pick(&["var", "x", "arr", "PATH", "IFS", "PS1"]);
    match r.below(100) {
        0..=14 => format!("{v}=({} {})", word(r, depth), word(r, depth)),
        15..=24 => format!("{v}+={}", word(r, depth)),
        25..=34 => format!("{v}[{}]={}", r.pick(&["0", "$i", "x"]), word(r, depth)),
        35..=44 => format!(
            "{} {v}={}",
            r.pick(&rshellcheck_core::shells::known_commands::DECLARATION_COMMANDS),
            word(r, depth)
        ),
        45..=54 => format!(
            "{}{} -A {v}; {v}=([{}]={})",
            r.pick(&["", "builtin ", "command "]),
            r.pick(&["local", "declare", "typeset"]),
            r.pick(&["0", "$i", "key"]),
            word(r, depth)
        ),
        _ => format!("{v}={}", word(r, depth)),
    }
}

fn simple(r: &mut Rng, depth: usize) -> String {
    let mut parts = vec![r.pick(&CMDS).to_string()];
    for _ in 0..r.below(4) {
        parts.push(word(r, depth));
    }
    if r.chance(25) {
        parts.push(r.pick(&REDIRS).to_string());
    }
    parts.join(" ")
}

fn pipeline(r: &mut Rng, depth: usize) -> String {
    let sep = *r.pick(&["|", "|&", "&&", "||"]);
    let n = r.range(1, 3);
    let cmds: Vec<String> = (0..n).map(|_| simple(r, depth)).collect();
    let mut s = cmds.join(&format!(" {sep} "));
    if r.chance(10) {
        s = format!("! {s}");
    }
    if r.chance(5) {
        s = format!("! ! {s}");
    }
    s
}

fn compound(r: &mut Rng, depth: usize) -> String {
    let body = stmt(r, depth + 1);
    match *r.pick(&[
        "if", "while", "until", "for", "forc", "case", "func", "sub", "group", "select", "arith",
        "coproc", "heredoc",
    ]) {
        "if" => {
            let els = if r.chance(40) {
                format!("else {}; ", stmt(r, depth + 1))
            } else {
                String::new()
            };
            format!("if {}; then {body}; {els}fi", condition(r, depth))
        }
        k @ ("while" | "until") => format!("{k} {}; do {body}; done", condition(r, depth)),
        "for" => {
            let n = r.range(1, 3);
            let items: Vec<String> = (0..n).map(|_| word(r, depth)).collect();
            format!(
                "for {} in {}; do {body}; done",
                r.pick(&["i", "f", "x"]),
                items.join(" ")
            )
        }
        "forc" => format!("for ((i=0; i<{}; i++)); do {body}; done", r.range(1, 9)),
        "case" => format!(
            "case {} in{}{}){}{body};;{}esac",
            word(r, depth),
            r.pick(&BREAKS),
            r.pick(&["a", "*", "[ab]", "$x"]),
            r.pick(&BREAKS),
            r.pick(&BREAKS)
        ),
        "func" => {
            let name = *r.pick(&["f", "foo-bar", "my_func", "a.b"]);
            if r.chance(50) {
                format!("{name}() {{ {body}; }}")
            } else {
                format!("function {name} {{ {body}; }}")
            }
        }
        "sub" => format!("( {body} )"),
        "group" => format!("{{ {body}; }}"),
        "select" if r.chance(20) => format!("select x{}do {body}; done", r.pick(&BREAKS)),
        "select" => format!("select x in {}; do {body}; done", word(r, depth)),
        "arith" => r
            .pick(&[
                "(( i++ ))",
                "(( x = 1 ))",
                "(( a**b ))",
                "(( 1.5*2 ))",
                "(( 010 + 1 ))",
                "let i=i+1",
                "let x++",
            ])
            .to_string(),
        "coproc" => format!("coproc {} {{ {body}; }}", r.pick(&["foo", "NAME"])),
        _ => here_document(r),
    }
}

fn here_document(r: &mut Rng) -> String {
    let (start, end) = r.pick(&HERE_DOCUMENTS);
    format!("{start}\n{}\n{end}", r.pick(&HERE_LINES))
}

fn stmt(r: &mut Rng, depth: usize) -> String {
    if depth > 2 {
        return simple(r, depth);
    }
    match r.below(100) {
        0..=31 => pipeline(r, depth),
        32..=51 => assignment(r, depth),
        52..=59 => simple(r, depth),
        _ => compound(r, depth),
    }
}

fn script(r: &mut Rng) -> String {
    let mut lines: Vec<String> = Vec::new();
    if r.chance(45) {
        lines.push(r.pick(&SHEBANGS).to_string());
    }
    if r.chance(8) {
        lines.push(format!(
            "# shellcheck {}",
            r.pick(&["disable=SC2086", "shell=bash", "disable=all", "source=lib"])
        ));
    }
    for _ in 0..r.range(1, 4) {
        lines.push(stmt(r, 0));
    }
    lines.join("\n") + "\n"
}

/// One input in the mix this module checks against the oracle: a mutated seed,
/// a generated script, or a generated script mutated again. Shared so other
/// modes measure the same population rather than inventing their own.
pub fn generate(r: &mut Rng, seeds: &[String]) -> String {
    let s = if r.chance(45) && !seeds.is_empty() {
        let base = r.pick(seeds).clone();
        mutate(r, &base, seeds)
    } else if r.chance(50) {
        script(r)
    } else {
        let g = script(r);
        mutate(r, &g, seeds)
    };
    if s.len() > 4000 {
        s[..4000].to_string()
    } else {
        s
    }
}

// Mutation
fn mutate(r: &mut Rng, s: &str, seeds: &[String]) -> String {
    let chars: Vec<char> = s.chars().collect();
    match r.below(8) {
        0 if !seeds.is_empty() => {
            // Splice: take the head of one script and the tail of another.
            let lines: Vec<&str> = s.lines().collect();
            let other_s = r.pick(seeds).clone();
            let other: Vec<&str> = other_s.lines().collect();
            if lines.is_empty() || other.is_empty() {
                return s.to_string();
            }
            let i = r.below(lines.len());
            let j = r.below(other.len());
            let mut out: Vec<&str> = lines[..i].to_vec();
            out.extend_from_slice(&other[j..]);
            out.join("\n")
        }
        1 if !seeds.is_empty() => format!("{}\n{}", s.trim_end(), r.pick(seeds)),
        2 if !chars.is_empty() => {
            let i = r.below(chars.len() + 1);
            let mut out: String = chars[..i].iter().collect();
            out.push_str(r.pick(&INSERTS));
            out.extend(chars[i..].iter());
            out
        }
        3 if chars.len() > 1 => {
            let i = r.below(chars.len());
            let n = r.range(1, 6).min(chars.len() - i);
            chars[..i].iter().chain(chars[i + n..].iter()).collect()
        }
        4 => {
            let mut lines: Vec<String> = s.lines().map(str::to_string).collect();
            if lines.is_empty() {
                return s.to_string();
            }
            let i = r.below(lines.len());
            lines.insert(i, lines[i].clone());
            lines.join("\n")
        }
        5 if !chars.is_empty() => {
            let i = r.below(chars.len() + 1);
            let q = *r.pick(&["\"", "'", "`"]);
            let mut out: String = chars[..i].iter().collect();
            out.push_str(q);
            out.extend(chars[i..].iter());
            out
        }
        6 if !chars.is_empty() => {
            let i = r.below(chars.len());
            let mut out: String = chars[..i].iter().collect();
            out.push_str(r.pick(&INSERTS));
            out.extend(chars[i + 1..].iter());
            out
        }
        _ => {
            let inner = s.trim();
            match r.below(6) {
                0 => format!("f() {{\n{inner}\n}}\n"),
                1 => format!("if true; then\n{inner}\nfi\n"),
                2 => format!("while read -r x; do\n{inner}\ndone\n"),
                3 => format!("(\n{inner}\n)\n"),
                4 => format!("case $x in a)\n{inner}\n;; esac\n"),
                _ => format!("echo \"$(\n{inner}\n)\"\n"),
            }
        }
    }
}

/// The script with carriage returns, as an editor on Windows leaves them: before every line feed,
/// before all but one or before one. The fourth form is a carriage return anywhere. Only [`run`]
/// asks for it: the snapshot freezes the inputs of [`sample_scripts`].
fn with_carriage_returns(script: &str) -> String {
    // The length picks, so the inputs after this one stay what they were.
    let mut pick = Rng::new(script.len() as u64);
    let ends: Vec<usize> = script.match_indices('\n').map(|(end, _)| end).collect();
    let form = pick.below(4);
    if form == 3 || ends.is_empty() {
        let place = script.floor_char_boundary(pick.below(script.len() + 1));
        return format!("{}\r{}", &script[..place], &script[place..]);
    }
    let one = *pick.pick(&ends);
    let mut out = String::new();
    for (place, character) in script.char_indices() {
        let has_one = match form {
            0 => true,
            1 => place != one,
            _ => place == one,
        };
        if character == '\n' && has_one {
            out.push('\r');
        }
        out.push(character);
    }
    out
}

/// The script with a line continuation behind one of its letters, where a letter, a `(` or an
/// operator follows. That splits a keyword, a name or a command, or parts it from what is next.
/// Only [`run`] asks for it: the snapshot freezes the inputs of [`sample_scripts`]. ShellCheck keeps
/// the line continuation in the word of a here document and drops it from a `$'..'`. The shell does
/// the opposite, and no deviation class covers that, so a script with one of them stays as it is.
fn with_a_line_continuation(script: &str) -> String {
    let places: Vec<usize> = script
        .match_indices(|c: char| c.is_ascii_alphanumeric() || "(;|&>".contains(c))
        .map(|(place, _)| place)
        .filter(|place| script[..*place].ends_with(|c: char| c.is_ascii_lowercase()))
        .collect();
    if places.is_empty() || script.contains("<<") || script.contains("$'") {
        return script.to_string();
    }
    // The length picks, so the inputs after this one stay what they were.
    let place = places[Rng::new(script.len() as u64).below(places.len())];
    format!("{}\\\n{}", &script[..place], &script[place..])
}

// Divergence identity
/// How one script's two answers differ, reduced to something groupable so a
/// single root cause is reported once instead of five hundred times.
fn signature(port: &[CommentKey], oracle: &[CommentKey], shell: Option<&str>) -> String {
    let pc: HashSet<i64> = port.iter().map(|k| k.code).collect();
    let oc: HashSet<i64> = oracle.iter().map(|k| k.code).collect();
    let mut missing: Vec<i64> = oc.difference(&pc).copied().collect();
    let mut extra: Vec<i64> = pc.difference(&oc).copied().collect();
    missing.sort_unstable();
    extra.sort_unstable();
    if missing.is_empty() && extra.is_empty() {
        // Same codes, different detail: group by which codes' details differ.
        let mut differing: Vec<i64> = port
            .iter()
            .zip(oracle)
            .filter(|(p, o)| p != o)
            .map(|(_, o)| o.code)
            .collect();
        differing.sort_unstable();
        differing.dedup();
        return format!("{shell:?}|detail|{differing:?}");
    }
    format!("{shell:?}|missing{missing:?}|extra{extra:?}")
}

// Shrinking
struct Shrinker<'a> {
    oracle: &'a Oracle,
    shell: Option<&'a str>,
    want: String,
}

/// What the port and the oracle give for one script.
type Answers = (Vec<CommentKey>, Vec<CommentKey>);

impl Shrinker<'_> {
    /// Both answers for `cand` where they differ as those for the whole script do. A tool without
    /// an answer shows no divergence.
    fn diverges_the_same_way(&self, cand: &str) -> Option<Answers> {
        if cand.trim().is_empty() {
            return None;
        }
        let (ocomments, _) = self.oracle.check_one(cand, self.shell).ok()?;
        let ok = crate::oracle_keys(&ocomments);
        let name = format!("{}/x", self.oracle.dir().display());
        let pk = port_keys(cand, &name, self.shell).ok()?;
        if keys_match(&pk, &ok) {
            return None;
        }
        // A question of a class without an answer decides nothing, so it shows no divergence.
        let diverges = signature(&pk, &ok, self.shell) == self.want
            && crate::deviations::decided(cand, &name, self.shell, &pk, &ok, self.oracle)
                .is_ok_and(|classes| classes.is_empty());
        diverges.then_some((pk, ok))
    }

    /// The smallest script found that differs as `start` does, with both answers for it. Nothing is
    /// asked again for the report, so an oracle that fails by then takes no finding with it.
    fn shrink(&self, start: &str, answers: Answers) -> (String, Answers) {
        let mut cur = start.to_string();
        let mut answers = answers;
        let mut budget = 200;
        // Whole lines first: the biggest wins, and keeps the result readable.
        let mut progress = true;
        while progress && budget > 0 {
            progress = false;
            // `lines` would take the carriage returns off, and what diverges can be one of them.
            let lines: Vec<String> = cur.split('\n').map(str::to_string).collect();
            for i in 0..lines.len() {
                if budget == 0 {
                    break;
                }
                budget -= 1;
                let mut cand: Vec<String> = lines.clone();
                cand.remove(i);
                let cand = cand.join("\n");
                if let Some(smaller) = self.diverges_the_same_way(&cand) {
                    (cur, answers) = (cand, smaller);
                    progress = true;
                    break;
                }
            }
        }
        // Then character runs, coarse to fine.
        let mut size = (cur.len() / 4).max(1);
        while size >= 1 && budget > 0 {
            let mut i = 0;
            while i < cur.len() && budget > 0 {
                budget -= 1;
                let end = (i + size).min(cur.len());
                if !cur.is_char_boundary(i) || !cur.is_char_boundary(end) {
                    i += 1;
                    continue;
                }
                let cand = format!("{}{}", &cur[..i], &cur[end..]);
                if let Some(smaller) = self.diverges_the_same_way(&cand) {
                    (cur, answers) = (cand, smaller);
                } else {
                    i += size;
                }
            }
            size /= 2;
        }
        (cur, answers)
    }
}

// Driver
/// The generator's inputs on their own, with no oracle involved.
///
/// `run` interleaves generation with checking; a caller that only needs shell
/// to feed somewhere else (`audit`) gets the same stream from here, for the
/// same seed.
pub fn sample_scripts(seeds: &[String], seed: u64, count: usize) -> Vec<String> {
    let mut rng = Rng::new(seed.wrapping_add(1));
    (0..count).map(|_| sample(&mut rng, seeds)).collect()
}

/// One generated input: a mutated seed, a fresh script, or a mutated fresh
/// script, cut to its first 4000 bytes.
fn sample(rng: &mut Rng, seeds: &[String]) -> String {
    let mut s = if rng.chance(45) && !seeds.is_empty() {
        let base = rng.pick(seeds).clone();
        mutate(rng, &base, seeds)
    } else if rng.chance(50) {
        script(rng)
    } else {
        let g = script(rng);
        mutate(rng, &g, seeds)
    };
    s.truncate(s.floor_char_boundary(4000));
    s
}

/// Inputs per oracle call.
const ROUND: usize = crate::oracle::BATCH;

/// The dialects a round is checked in: every one of [`SHELLS`], or one picked
/// at random.
fn dialects(all: bool, rng: &mut Rng) -> Vec<Option<&'static str>> {
    if all {
        SHELLS.to_vec()
    } else {
        vec![*rng.pick(&SHELLS)]
    }
}

/// What a run has found so far.
#[derive(Default)]
struct Search {
    /// The signatures found, so one root cause is reported once.
    seen: HashSet<String>,
    /// How many inputs each deviation class sanctioned. A class is announced
    /// once rather than for every generated spelling of it.
    sanctioned: BTreeMap<&'static str, usize>,
    found: Vec<Finding>,
    unanswered: Unanswered,
    /// How many inputs both tools answered for.
    checked: usize,
}

impl Search {
    /// Check the scripts of `batch`, each with its name, in `shell` with both
    /// tools. False once the run has `--max-findings` divergences. ShellCheck
    /// was asked about the whole batch by then, so every script of it without
    /// an answer is recorded, also after the last divergence.
    fn round(
        &mut self,
        oracle: &Oracle,
        batch: &[(String, String)],
        shell: Option<&str>,
        args: &Args,
    ) -> Result<bool, String> {
        let (by_name, mut reasons) = crate::unanswered::check(oracle, batch, shell, None)?;
        let mut more = true;
        // A generated script has no name of its own.
        let input = shell.map_or_else(
            || "a script".to_string(),
            |shell| format!("a script with --shell={shell}"),
        );
        for (name, source) in batch {
            let Some(ocomments) = by_name.get(name) else {
                let why = reasons.of(source);
                self.unanswered
                    .record(oracle, &input, source, shell, None, why);
                continue;
            };
            if !more {
                continue;
            }
            self.checked += 1;
            let ok = crate::oracle_keys(ocomments);
            let path = oracle.dir().join(name).to_string_lossy().into_owned();
            let pk = port_keys(source, &path, shell)?;
            if keys_match(&pk, &ok) {
                continue;
            }
            // A difference the port is entitled to (see `deviations`) is not a
            // finding, however the generator spelled it.
            let sanction = match crate::deviations::decided(source, &path, shell, &pk, &ok, oracle)
            {
                Ok(sanction) => sanction,
                Err(why) => {
                    self.checked -= 1;
                    self.unanswered
                        .record(oracle, &input, source, shell, None, why);
                    continue;
                }
            };
            if !sanction.is_empty() {
                for d in sanction {
                    let inputs = self.sanctioned.entry(d.id).or_default();
                    if *inputs == 0 && !args.quiet {
                        println!("sanctioned deviation [{}]: {}", d.id, d.what);
                    }
                    *inputs += 1;
                }
                continue;
            }
            let sig = signature(&pk, &ok, shell);
            if !self.seen.insert(sig.clone()) {
                continue;
            }
            if !args.quiet {
                println!("found divergence {} ({sig})", self.found.len() + 1);
            }
            let shell = shell.map(str::to_string);
            self.found.push((sig, shell, source.clone(), pk, ok));
            more = self.found.len() < args.fuzzing.max_findings;
        }
        Ok(more)
    }
}

/// The sizes of the rounds that hold `iterations` scripts: whole rounds, then
/// the rest.
fn rounds(iterations: usize) -> impl Iterator<Item = usize> {
    (0..iterations)
        .step_by(ROUND)
        .map(move |done| ROUND.min(iterations - done))
}

/// What the summary says about the scripts of a run with `--all-shells`. A
/// search that `--max-findings` stopped did not ask every dialect about the
/// last round.
fn all_shells_note(generated: usize, stopped: bool) -> String {
    let dialects = SHELLS.len();
    if stopped {
        format!(
            " ({generated} scripts, stopped at --max-findings before each ran in {dialects} \
             dialects)"
        )
    } else {
        format!(" ({generated} scripts, each in {dialects} dialects)")
    }
}

pub fn run(args: &Args) -> Result<bool, String> {
    if args.fuzzing.iterations == 0 {
        return Err("fuzz: --iterations 0 (or ITERATIONS=0) checks nothing".to_string());
    }
    let src = std::path::Path::new(&args.repo).join("src/ShellCheck");
    let seeds: Vec<String> = corpus::extract(&src)?
        .into_iter()
        .map(|x| x.script)
        .collect();
    if seeds.is_empty() {
        let src = src.display();
        return Err(format!("no prop_ properties under {src} to mutate"));
    }
    let oracle = Oracle::new(args.oracle())?;
    println!(
        "{}",
        crate::oracle::verify(&oracle, &args.repo, args.any_oracle_version())?
    );
    let mut rng = Rng::new(args.fuzzing.seed.wrapping_add(1));

    let mut search = Search::default();
    let (mut generated, mut asked) = (0usize, 0usize);
    let mut stopped = false;

    'rounds: for size in rounds(args.fuzzing.iterations) {
        // Build a round of inputs, with the dialects it will be checked in.
        let shells = dialects(args.fuzzing.all_shells, &mut rng);
        let batch: Vec<(String, String)> = (0..size)
            .map(|input| {
                let script = sample(&mut rng, &seeds);
                let script = match input % 16 {
                    8 => with_carriage_returns(&script),
                    0 => with_a_line_continuation(&script),
                    _ => script,
                };
                (oracle.name(), with_a_letter_outside_ascii(script))
            })
            .collect();

        generated += batch.len();
        for shell in shells {
            asked += batch.len();
            if !search.round(&oracle, &batch, shell, args)? {
                stopped = true;
                break 'rounds;
            }
        }
    }
    let Search {
        sanctioned,
        found,
        unanswered,
        checked,
        ..
    } = search;

    let scripts = if args.fuzzing.all_shells {
        all_shells_note(generated, stopped)
    } else {
        String::new()
    };
    let summary_line = format!(
        "fuzz: {checked} inputs checked{scripts}, {} distinct divergences",
        found.len()
    );
    println!();
    if !args.quiet {
        for line in sanctioned_lines(&sanctioned) {
            println!("{line}");
        }
    }
    println!("{summary_line}");
    report_findings(&oracle, &found);
    unanswered.report(args.fuzzing.max_findings, args.quiet);
    crate::job_summary(
        &summary_line,
        &[
            ("inputs", &checked),
            ("divergences", &found.len()),
            ("oracle_crashes", &unanswered.known()),
            ("unanswered", &unanswered.unexplained()),
            ("seed", &args.fuzzing.seed),
        ],
    );
    unanswered.verdict(args.oracle(), asked)?;
    crate::compared_something("fuzz", checked)?;
    Ok(found.is_empty())
}

/// One line for each deviation class with the number of inputs it sanctioned.
fn sanctioned_lines(sanctioned: &BTreeMap<&'static str, usize>) -> Vec<String> {
    sanctioned
        .iter()
        .map(|(id, inputs)| format!("sanctioned deviation [{id}]: {inputs} inputs"))
        .collect()
}

/// Each finding shrunk to a small reproducer, with both tools' answers on it.
fn report_findings(oracle: &Oracle, found: &[Finding]) {
    for (sig, shell, source, pk, ok) in found {
        let sh = shell.as_deref();
        let sm = Shrinker {
            oracle,
            shell: sh,
            want: sig.clone(),
        };
        let (small, (pk, ok)) = sm.shrink(source, (pk.clone(), ok.clone()));
        println!("\n--- {sig}");
        println!("  script: {small:?}");
        println!("  oracle: {}", render_keys(&ok));
        println!("  port:   {}", render_keys(&pk));
        // A generated script exists nowhere in the repository, so the
        // annotation carries the shrunk reproducer instead of a location.
        if crate::reports_to_ci() {
            Annotation::new()
                .title(format!("Divergence: {sig} on {small:?}"))
                .error(format!(
                    "oracle: {}\nport:   {}",
                    render_keys(&ok),
                    render_keys(&pk)
                ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_round_holds_only_the_scripts_that_are_left() {
        let sizes = |iterations| rounds(iterations).collect::<Vec<_>>();
        assert_eq!(sizes(1), [1]);
        assert_eq!(sizes(ROUND), [ROUND]);
        assert_eq!(sizes(ROUND + 1), [ROUND, 1]);
        assert_eq!(sizes(3 * ROUND), [ROUND; 3]);
        assert_eq!(sizes(0), [0usize; 0]);
    }

    #[test]
    fn a_line_continuation_stands_behind_a_letter_of_a_word() {
        assert_eq!(with_a_line_continuation("f()"), "f\\\n()");
        assert_eq!(with_a_line_continuation("$1; fi"), "$1; f\\\ni");
        for script in ["F é", "cat <<foo | wc\nfoo\n", "$'foo'"] {
            assert_eq!(with_a_line_continuation(script), script);
        }
    }

    #[test]
    fn a_stopped_search_does_not_claim_every_dialect() {
        assert_eq!(
            all_shells_note(400, false),
            " (400 scripts, each in 6 dialects)"
        );
        assert_eq!(
            all_shells_note(200, true),
            " (200 scripts, stopped at --max-findings before each ran in 6 dialects)"
        );
    }

    /// The divergence comes first in the round and ends the search. The script
    /// after it has no answer, and the run still has to say so.
    #[cfg(unix)]
    #[test]
    fn a_script_without_an_answer_is_recorded_after_the_last_divergence() {
        use clap::Parser as _;

        let scratch = crate::oracle::testing::Scratch::new("fuzz-unanswered-after-stop");
        let mute = crate::unanswered::testing::dies_on("mute", 3);
        let oracle = crate::oracle::testing::fake_oracle(scratch.path(), &mute);
        let flags = ["conformance", "fuzz", "--quiet", "--max-findings", "1"];
        let args = Args::try_parse_from(flags).expect("args");
        let batch = [
            (oracle.name(), "echo $1\n".to_string()),
            (oracle.name(), "echo $2\n".to_string()),
            (oracle.name(), "mute\n".to_string()),
        ];
        let mut search = Search::default();
        assert_eq!(search.round(&oracle, &batch, None, &args), Ok(false));
        assert_eq!(search.found.len(), 1);
        assert_eq!(
            search.checked, 1,
            "the script after the stop is not compared"
        );
        assert_eq!(search.unanswered.unexplained(), 1);
    }

    /// A deviation class asks the oracle about a twin of the script. Without an answer the
    /// script was not compared: it is no finding, and it does not count as checked.
    #[cfg(unix)]
    #[test]
    fn a_class_question_without_an_answer_is_recorded_as_no_answer() {
        use crate::oracle::testing::BACKTICKS_OVER_LINES;
        use crate::oracle::testing::asked_about_the_twin;
        use clap::Parser as _;

        let args = Args::try_parse_from(["conformance", "fuzz", "--quiet"]).expect("args");
        let round = |oracle: &str| {
            let scratch = crate::oracle::testing::Scratch::new("fuzz-class-question");
            let oracle = crate::oracle::testing::fake_oracle(scratch.path(), oracle);
            let batch = [(oracle.name(), BACKTICKS_OVER_LINES.to_string())];
            let mut search = Search::default();
            assert_eq!(search.round(&oracle, &batch, None, &args), Ok(true));
            let sanctioned: usize = search.sanctioned.values().sum();
            let unanswered = search.unanswered.unexplained();
            (search.checked, sanctioned, search.found.len(), unanswered)
        };
        assert_eq!(round(&asked_about_the_twin(true, "exit 1")), (1, 1, 0, 0));
        assert_eq!(round(&asked_about_the_twin(false, "exit 3")), (0, 0, 0, 1));
        assert_eq!(round(&asked_about_the_twin(true, "exit 2")), (0, 0, 0, 1));
    }

    /// A candidate that a class has no answer for shows no divergence, so the shrinker keeps the
    /// larger script.
    #[cfg(unix)]
    #[test]
    fn a_class_question_without_an_answer_is_no_reproducer() {
        use crate::oracle::testing::BACKTICKS_OVER_LINES;
        use crate::oracle::testing::asked_about_the_twin;

        let diverges = |then: &str| {
            let scratch = crate::oracle::testing::Scratch::new("fuzz-shrink-question");
            let body = asked_about_the_twin(false, then);
            let shrinker = Shrinker {
                oracle: &crate::oracle::testing::fake_oracle(scratch.path(), &body),
                shell: None,
                want: "None|missing[]|extra[2016]".to_string(),
            };
            let answers = shrinker.diverges_the_same_way(BACKTICKS_OVER_LINES);
            answers.is_some()
        };
        assert!(diverges("printf '{\"comments\":[]}\\n'; exit 0"));
        assert!(!diverges("exit 3"));
    }

    /// The report shows the answers for the script that it shows. An oracle that answered in the
    /// search and fails now leaves the finding as the search made it.
    #[cfg(unix)]
    #[test]
    fn a_finding_keeps_its_answers_when_the_oracle_fails_later() {
        let script = "true\necho $1\n";
        let port = |script: &str| port_keys(script, "x", None).expect("port");
        let shrink = |body: &str| {
            let scratch = crate::oracle::testing::Scratch::new("fuzz-shrink-failure");
            let shrinker = Shrinker {
                oracle: &crate::oracle::testing::fake_oracle(scratch.path(), body),
                shell: None,
                want: signature(&port(script), &[], None),
            };
            shrinker.shrink(script, (port(script), Vec::new()))
        };
        for body in ["exit 2", "kill -9 $$", "echo no report"] {
            let (small, answers) = shrink(body);
            assert_eq!(small, script, "{body}");
            assert_eq!(answers, (port(script), Vec::new()), "{body}");
        }
        let (small, answers) = shrink("echo '{\"comments\":[]}'");
        assert!(small.len() < script.len(), "{small:?}");
        assert_eq!(answers, (port(&small), Vec::new()));
    }

    #[test]
    fn rng_is_deterministic_for_a_seed() {
        let a: Vec<usize> = (0..8).map(|_| Rng::new(42).below(1000)).collect();
        let b: Vec<usize> = (0..8).map(|_| Rng::new(42).below(1000)).collect();
        assert_eq!(a, b);
        let mut r1 = Rng::new(7);
        let mut r2 = Rng::new(7);
        let s1: Vec<usize> = (0..20).map(|_| r1.below(100)).collect();
        let s2: Vec<usize> = (0..20).map(|_| r2.below(100)).collect();
        assert_eq!(s1, s2);
    }

    #[test]
    fn rng_below_stays_in_range() {
        let mut r = Rng::new(3);
        for _ in 0..500 {
            assert!(r.below(10) < 10);
        }
        assert_eq!(r.below(0), 0);
    }

    #[test]
    fn generated_scripts_are_non_empty() {
        let mut r = Rng::new(1);
        for _ in 0..50 {
            assert_ne!(script(&mut r).trim(), "");
        }
    }

    #[test]
    fn a_letter_outside_ascii_names_the_variables_of_some_inputs_only() {
        let inputs: Vec<String> = (0..256)
            .map(|n| format!("var={n}; for i in a; do my_func \"$var\" $i; done\n"))
            .collect();
        let named: Vec<String> = inputs
            .iter()
            .cloned()
            .map(with_a_letter_outside_ascii)
            .filter(|input| !input.is_ascii())
            .collect();
        assert!((4..64).contains(&named.len()), "{}", named.len());
        for letter in LETTERS {
            let renamed = format!("{letter}=");
            assert!(named.iter().any(|input| input.starts_with(&renamed)));
        }
        for input in named {
            assert!(!input.contains("var") && !input.contains("$i") && !input.contains("my_func"));
        }
    }

    #[test]
    fn here_documents_come_in_backticks_and_with_lines_that_almost_end_them() {
        let mut r = Rng::new(1);
        let documents: Vec<String> = (0..2000).map(|_| here_document(&mut r)).collect();
        for document in [
            "x=`cat <<EOF\n$var ${x:-$(cmd)} $((1+2)) $undefined\nEOF`",
            "x=`cat <<-EOF\n\tEOF x\n\tEOF\n`",
            "cat <<EOF\nEOF\tx\nEOF",
        ] {
            assert!(documents.iter().any(|d| d == document), "{document:?}");
        }
        // The port finds the end of each of them.
        for (start, end) in HERE_DOCUMENTS {
            let script = format!("{start}\nplain\n{end}\n");
            let keys = port_keys(&script, "-", Some("bash")).expect("port");
            assert!(keys.iter().all(|key| key.code != 1072), "{script:?}");
        }
    }

    #[test]
    fn mutation_of_empty_seed_list_is_safe() {
        let mut r = Rng::new(5);
        for _ in 0..50 {
            let _ = mutate(&mut r, "echo hi\n", &[]);
        }
    }

    #[test]
    fn some_inputs_get_carriage_returns_and_nothing_else() {
        let mut forms = std::collections::BTreeSet::new();
        for length in 1..60 {
            let script = format!("{}\n\nb\n", "a".repeat(length));
            let changed = with_carriage_returns(&script);
            assert_eq!(changed.replace('\r', ""), script);
            assert!(!changed.contains("\r\r"), "{changed:?}");
            let all = changed.matches('\r').count();
            forms.insert((all, all - changed.matches("\r\n").count()));
        }
        // One, all but one or all of the line ends, or one that no line feed follows.
        assert_eq!(forms, [(1, 0), (1, 1), (2, 0), (3, 0)].into());
        assert_eq!(with_carriage_returns("a").matches('\r').count(), 1);
        assert_eq!(with_carriage_returns(""), "\r");
    }

    /// The carriage return is what the tools read differently here, so it must stay.
    #[cfg(unix)]
    #[test]
    fn shrinking_keeps_a_carriage_return() {
        let scratch = crate::oracle::testing::Scratch::new("shrink-carriage-return");
        // An oracle that has a finding for a file with a carriage return, and none for another.
        let comment = serde_json::json!({ "comments": [{
            "file": "x", "line": 1, "endLine": 1, "column": 1, "endColumn": 1,
            "level": "error", "code": 9999, "message": "m", "fix": null
        }]});
        let body = format!(
            "for file; do :; done\n\
             if grep -q \"$(printf '\\r')\" \"$file\"; then\n\
             sed \"s|\\\"x\\\"|\\\"$file\\\"|\" <<'JSON'\n{comment}\nJSON\nexit 1\nfi\n\
             echo '{{\"comments\":[]}}'"
        );
        let oracle = crate::oracle::testing::fake_oracle(scratch.path(), &body);
        let shell = Some("bash");
        let script = "true\n:\r\ntrue\n";
        let (comments, _) = oracle.check_one(script, shell).expect("oracle runs");
        let theirs = crate::oracle_keys(&comments);
        let ours = port_keys(script, "-", shell).expect("port");
        let shrinker = Shrinker {
            oracle: &oracle,
            shell,
            want: signature(&ours, &theirs, shell),
        };
        let (small, _) = shrinker.shrink(script, (ours, theirs));
        assert_eq!(small, ":\r\n");
    }

    #[test]
    fn a_round_is_checked_in_one_dialect_or_in_every_one() {
        let mut rng = Rng::new(1);
        assert_eq!(dialects(true, &mut rng), SHELLS);
        for _ in 0..20 {
            let one = dialects(false, &mut rng);
            assert_eq!(one.len(), 1);
            assert!(SHELLS.contains(&one[0]));
        }
    }

    /// The `--shell` of each call for a whole round, as an oracle that answers nothing logs
    /// them. A call for more than one file is a round, so the round holds two scripts.
    #[cfg(unix)]
    fn dialects_of_a_round(test: &str, flags: &[&str]) -> Vec<String> {
        use clap::Parser;
        let scratch = crate::oracle::testing::Scratch::new(test);
        drop(crate::oracle::testing::fake_oracle(
            scratch.path(),
            r#"shell=none files=0
            for a; do
              case $a in --shell=*) shell=${a#--shell=} ;; --*) ;; *) files=$((files + 1)) ;; esac
            done
            [ "$files" -gt 1 ] && echo "$shell" >> "${0%/*}/rounds"
            exit 2"#,
        ));
        crate::corpus::testing::upstream_tree(scratch.path(), &["#!/bin/sh\ntrue"], &[]);
        let (oracle, repo) = (scratch.path().join("oracle"), scratch.path());
        let fixed = [
            "conformance".as_ref(),
            "fuzz".as_ref(),
            "--quiet".as_ref(),
            "--oracle".as_ref(),
            oracle.as_os_str(),
            "--repo".as_ref(),
            repo.as_os_str(),
        ];
        let flags = flags.iter().map(std::ffi::OsStr::new);
        let args = Args::try_parse_from(fixed.into_iter().chain(flags)).expect("args");
        run(&args).expect_err("the oracle answers nothing");
        let rounds = std::fs::read_to_string(scratch.path().join("rounds")).expect("the log");
        rounds.lines().map(str::to_string).collect()
    }

    #[cfg(unix)]
    #[test]
    fn all_shells_checks_a_round_in_every_dialect() {
        let all = dialects_of_a_round("fuzz-all-shells", &["--all-shells", "--iterations", "2"]);
        assert_eq!(all, ["none", "bash", "sh", "dash", "ksh", "busybox"]);
        let one = dialects_of_a_round("fuzz-one-shell", &["--iterations", "2"]);
        assert_eq!(one.len(), 1, "{one:?}");
    }

    #[test]
    fn each_deviation_class_has_the_number_of_inputs_it_sanctioned() {
        let sanctioned = BTreeMap::from([("stable-trap-variables", 3), ("added-dialect", 1)]);
        assert_eq!(
            sanctioned_lines(&sanctioned),
            [
                "sanctioned deviation [added-dialect]: 1 inputs",
                "sanctioned deviation [stable-trap-variables]: 3 inputs"
            ]
        );
        assert_eq!(sanctioned_lines(&BTreeMap::new()), Vec::<String>::new());
    }

    #[test]
    fn signature_groups_by_code_sets() {
        let k = |code| CommentKey {
            line: 1,
            column: 1,
            end_line: 1,
            end_column: 1,
            level: "warning".into(),
            code,
            message: "m".into(),
            fix: None,
        };
        let a = signature(&[k(2086)], &[], Some("sh"));
        let b = signature(&[k(2086)], &[], Some("sh"));
        assert_eq!(a, b);
        let c = signature(&[], &[k(2086)], Some("sh"));
        assert_ne!(a, c, "extra and missing must not collide");
    }
}
