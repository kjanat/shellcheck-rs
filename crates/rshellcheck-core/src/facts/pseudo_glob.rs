//! `PseudoGlob` of `ShellCheck.ASTLib`: which strings a word can match.
use crate::script::literals::get_word_parts;
use crate::script::tree::CaseClause;
use crate::script::tree::CaseType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PseudoGlob {
    Any,
    Many,
    Char(char),
}

/// `wordToPseudoGlob`.
pub fn word_to_pseudo_glob(word: &Token) -> Vec<PseudoGlob> {
    word_to_pseudo_glob_impl(false, word).unwrap_or_else(|| vec![PseudoGlob::Many])
}

/// `wordToExactPseudoGlob`.
pub fn word_to_exact_pseudo_glob(word: &Token) -> Option<Vec<PseudoGlob>> {
    word_to_pseudo_glob_impl(true, word)
}

fn word_to_pseudo_glob_impl(exact: bool, word: &Token) -> Option<Vec<PseudoGlob>> {
    to_glob(exact, word).map(|g| simplify_pseudo_glob(&g))
}

fn to_glob(exact: bool, word: &Token) -> Option<Vec<PseudoGlob>> {
    use InnerToken::T_Literal;
    use InnerToken::T_NormalWord;
    // Special-case: T_NormalWord starting with a literal `~...`.
    if let T_NormalWord(list) = &*word.inner
        && let Some((first, rest)) = list.split_first()
        && let T_Literal(s) = &*first.inner
        && s.starts_with('~')
    {
        if exact {
            return None;
        }
        let mut this = vec![PseudoGlob::Many];
        // map PGChar $ dropWhile (/= '/') str  (str is the whole literal incl '~')
        let after: String = s.chars().skip_while(|c| *c != '/').collect();
        this.extend(after.chars().map(PseudoGlob::Char));
        // tail: concatMap getWordParts rest, then f each
        let mut tail = Vec::new();
        for part in rest.iter().flat_map(get_word_parts) {
            let mut g = glob_part(exact, part)?;
            tail.append(&mut g);
        }
        this.append(&mut tail);
        return Some(this);
    }
    let mut out = Vec::new();
    for part in get_word_parts(word) {
        let mut g = glob_part(exact, part)?;
        out.append(&mut g);
    }
    Some(out)
}

fn glob_part(exact: bool, x: &Token) -> Option<Vec<PseudoGlob>> {
    use InnerToken::T_Glob;
    use InnerToken::T_Literal;
    use InnerToken::T_SingleQuoted;
    match &*x.inner {
        T_Literal(s) | T_SingleQuoted(s) => Some(s.chars().map(PseudoGlob::Char).collect()),
        T_Glob(g) if g == "?" => Some(vec![PseudoGlob::Any]),
        T_Glob(g) if g == "*" => Some(vec![PseudoGlob::Many]),
        T_Glob(g) if g.starts_with('[') && !exact => Some(vec![PseudoGlob::Any]),
        _ => {
            if exact {
                None
            } else {
                Some(vec![PseudoGlob::Many])
            }
        }
    }
}

/// `simplifyPseudoGlob`.
fn simplify_pseudo_glob(list: &[PseudoGlob]) -> Vec<PseudoGlob> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < list.len() {
        if let PseudoGlob::Char(_) = list[i] {
            out.push(list[i]);
            i += 1;
        } else {
            // span of Many/Any
            let start = i;
            while i < list.len() && matches!(list[i], PseudoGlob::Many | PseudoGlob::Any) {
                i += 1;
            }
            let seg = &list[start..i];
            // order: all PGAny first, then take 1 PGMany
            for g in seg.iter().filter(|g| matches!(g, PseudoGlob::Any)) {
                out.push(*g);
            }
            if seg.iter().any(|g| matches!(g, PseudoGlob::Many)) {
                out.push(PseudoGlob::Many);
            }
        }
    }
    out
}

/// `pseudoGlobsCanOverlap`.
///
/// The search tracks `(i, j)`, the positions it has reached in `x` and `y`,
/// and follows the Haskell equations. The globs overlap when any path
/// succeeds.
pub fn pseudo_globs_can_overlap(x: &[PseudoGlob], y: &[PseudoGlob]) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut pending = vec![(0, 0)];
    while let Some((i, j)) = pending.pop() {
        if !seen.insert((i, j)) {
            continue;
        }
        match (x.get(i), y.get(j)) {
            (Some(xf), Some(yf)) => match (xf, yf) {
                (PseudoGlob::Many, _) | (_, PseudoGlob::Many) => {
                    pending.push((i + 1, j));
                    pending.push((i, j + 1));
                }
                (PseudoGlob::Any, _) | (_, PseudoGlob::Any) => pending.push((i + 1, j + 1)),
                (a, b) if a == b => pending.push((i + 1, j + 1)),
                _ => {}
            },
            (None, None) => return true,
            (Some(PseudoGlob::Many), None) => pending.push((i + 1, j)),
            (Some(_), None) => {}
            // `pseudoGlobsCanOverlap y []`. The rest of `y` must consist of `*` only.
            (None, Some(_)) => {
                if y[j..].iter().all(|g| *g == PseudoGlob::Many) {
                    return true;
                }
            }
        }
    }
    false
}

/// `pseudoGlobIsSuperSetof`.
///
/// The search tracks `(i, j)`, the positions it has reached in `x` and `y`,
/// and follows the Haskell equations. `x` is a superset when any path
/// succeeds.
pub fn pseudo_glob_is_superset_of(x: &[PseudoGlob], y: &[PseudoGlob]) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut pending = vec![(0, 0)];
    while let Some((i, j)) = pending.pop() {
        // Two paths can meet only at a `*` in `x`. Any other place is reached
        // from one place.
        if x.get(i) == Some(&PseudoGlob::Many) && !seen.insert((i, j)) {
            continue;
        }
        match (x.get(i), y.get(j)) {
            (Some(xf), Some(yf)) => match (xf, yf) {
                (PseudoGlob::Many, PseudoGlob::Many) => pending.push((i, j + 1)),
                (PseudoGlob::Many, _) => {
                    pending.push((i + 1, j));
                    pending.push((i, j + 1));
                }
                // Upstream tests `(_, PGMany) -> False` before `(PGAny, _)` and
                // `(_, PGAny) -> False` after it. A `?` against a `?` advances both.
                (_, PseudoGlob::Many) => {}
                (PseudoGlob::Any, _) => pending.push((i + 1, j + 1)),
                (a, b) if a == b => pending.push((i + 1, j + 1)),
                _ => {}
            },
            (None, None) => return true,
            (Some(PseudoGlob::Many), None) => pending.push((i + 1, j)),
            _ => {}
        }
    }
    false
}

/// The patterns of a `case` that its word can never match.
pub fn patterns_that_never_match<'t>(word: &Token, cases: &'t [CaseClause]) -> Vec<&'t Token> {
    let word = word_to_pseudo_glob(word);
    cases
        .iter()
        .flat_map(|(_, patterns, _)| patterns)
        .filter(|pattern| !pseudo_globs_can_overlap(&word, &word_to_pseudo_glob(pattern)))
        .collect()
}

/// Each pattern of a `case` that matches all that a later one matches, with the first such later one.
pub fn patterns_behind_a_wider_one(cases: &[CaseClause]) -> Vec<(&Token, &Token)> {
    // After `;&` and `;;&`, a later pattern still gets its turn.
    let patterns: Vec<(&Token, Vec<PseudoGlob>)> = cases
        .iter()
        .filter(|(end, _, _)| *end == CaseType::CaseBreak)
        .flat_map(|(_, patterns, _)| patterns)
        .map(|pattern| (pattern, word_to_pseudo_glob(pattern)))
        .collect();
    let mut found = Vec::new();
    for (i, (earlier, _)) in patterns.iter().enumerate() {
        if let Some(wider) = word_to_exact_pseudo_glob(earlier)
            && let Some((later, _)) = patterns[i + 1..]
                .iter()
                .find(|(_, later)| pseudo_glob_is_superset_of(&wider, later))
        {
            found.push((*earlier, *later));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pattern of up to three of `a`, `b`, `?` and `*`.
    fn small_pseudo_globs() -> Vec<Vec<PseudoGlob>> {
        let atoms = [
            PseudoGlob::Char('a'),
            PseudoGlob::Char('b'),
            PseudoGlob::Any,
            PseudoGlob::Many,
        ];
        let mut all = vec![Vec::new()];
        let mut last = vec![Vec::new()];
        for _ in 0..3 {
            last = last
                .iter()
                .flat_map(|g: &Vec<PseudoGlob>| {
                    atoms.iter().map(move |a| {
                        let mut g = g.clone();
                        g.push(*a);
                        g
                    })
                })
                .collect();
            all.extend(last.iter().cloned());
        }
        all
    }

    #[test]
    fn pseudo_glob_searches_equal_the_haskell_equations() {
        use PseudoGlob::Any;
        use PseudoGlob::Many;
        fn overlap(x: &[PseudoGlob], y: &[PseudoGlob]) -> bool {
            match (x.first(), y.first()) {
                (Some(xf), Some(yf)) => match (xf, yf) {
                    (Many, _) | (_, Many) => overlap(x, &y[1..]) || overlap(&x[1..], y),
                    (Any, _) | (_, Any) => overlap(&x[1..], &y[1..]),
                    (a, b) => a == b && overlap(&x[1..], &y[1..]),
                },
                (None, None) => true,
                (Some(Many), None) => overlap(&x[1..], &[]),
                (Some(_), None) => false,
                (None, Some(_)) => overlap(y, &[]),
            }
        }
        fn superset(x: &[PseudoGlob], y: &[PseudoGlob]) -> bool {
            match (x.first(), y.first()) {
                (Some(xf), Some(yf)) => match (xf, yf) {
                    (Many, Many) => superset(x, &y[1..]),
                    (Many, _) => superset(x, &y[1..]) || superset(&x[1..], y),
                    (_, Many) => false,
                    (Any, _) => superset(&x[1..], &y[1..]),
                    (_, Any) => false,
                    (a, b) => a == b && superset(&x[1..], &y[1..]),
                },
                (None, None) => true,
                (Some(Many), None) => superset(&x[1..], &[]),
                _ => false,
            }
        }
        let globs = small_pseudo_globs();
        for x in &globs {
            for y in &globs {
                assert_eq!(pseudo_globs_can_overlap(x, y), overlap(x, y), "{x:?} {y:?}");
                assert_eq!(
                    pseudo_glob_is_superset_of(x, y),
                    superset(x, y),
                    "{x:?} {y:?}"
                );
            }
        }
    }
}
