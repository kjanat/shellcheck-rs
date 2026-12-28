//! What a word can become: its text, its wildcards, and whether it splits (`ShellCheck.ASTLib`).
use crate::facts::context::Parameters;
use crate::facts::expansions::get_unmodified_parameter_expansion;
use crate::script::literals::get_unquoted_literal;
use crate::script::literals::get_word_parts;
use crate::script::literals::is_array_expansion;
use crate::script::literals::is_command_substitution;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;

pub(crate) fn is_number(
    dialect: Dialect,
    state: &crate::facts::data_flow::ProgramState,
    word: &Token,
) -> bool {
    let unquoted_literal = get_unquoted_literal(word);
    let is_empty = unquoted_literal.as_deref() == Some("");
    let is_unquoted_number = !is_empty
        && unquoted_literal
            .as_ref()
            .is_some_and(|s| s.chars().all(|c| c.is_ascii_digit()));
    let is_numerical_variable_name = unquoted_literal
        .as_ref()
        .and_then(|str| state.variable_may_be_assigned_integer(str))
        .unwrap_or(false);
    let is_numerical_variable_expansion = match &*word.inner {
        InnerToken::T_NormalWord(parts) if parts.len() == 1 => {
            get_unmodified_parameter_expansion(dialect, &parts[0])
                .and_then(|str| state.variable_may_be_assigned_integer(&str))
                .unwrap_or(false)
        }
        _ => false,
    };
    is_unquoted_number || is_numerical_variable_name || is_numerical_variable_expansion
}

/// `isQuoteFreeContext` with `strict = True` (so for/select contexts are NOT
/// treated as quoting).
fn is_quote_free_context_strict(params: &Parameters, t: &Token) -> Option<bool> {
    use ConditionType::DoubleBracket;
    match &*t.inner {
        InnerToken::TC_Nullary {
            typ: DoubleBracket, ..
        }
        | InnerToken::TC_Unary {
            typ: DoubleBracket, ..
        }
        | InnerToken::TC_Binary {
            typ: DoubleBracket, ..
        }
        | InnerToken::TA_Sequence(_)
        | InnerToken::T_Arithmetic(_)
        | InnerToken::T_DoubleQuoted(_)
        | InnerToken::T_DollarDoubleQuoted(_)
        | InnerToken::T_CaseExpression { .. }
        | InnerToken::T_HereDoc { .. }
        | InnerToken::T_DollarBraced { .. } => Some(true),
        InnerToken::T_Assignment { .. } => Some(assignment_is_quoting(params, t)),
        InnerToken::T_Redirecting { .. }
        // strict = True.
        | InnerToken::T_ForIn { .. }
        | InnerToken::T_SelectIn { .. } => Some(false),
        _ => None,
    }
}

pub(crate) fn is_strictly_quote_free(params: &Parameters, t: &Token) -> bool {
    // msum over the ancestors (NE.tail of getPath): first `Just` wins.
    is_quote_free_element(params, t)
        || params.first_decision(&params.strict_quote_free_contexts, params.parent(t), |a| {
            is_quote_free_context_strict(params, a)
        })
}

/// `getWordParts`.
pub(crate) fn word_parts(t: &Token) -> Vec<&Token> {
    get_word_parts(t)
}

// isQuoteFree (parent-context walk, non-strict)

pub(crate) fn is_quote_free(params: &Parameters, t: &Token) -> bool {
    is_quote_free_element(params, t)
        || params.first_decision(&params.quote_free_contexts, params.parent(t), |a| {
            is_quote_free_context(params, a)
        })
}

pub(crate) fn is_quote_free_element(params: &Parameters, t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_Assignment { .. } => assignment_is_quoting(params, t),
        InnerToken::T_FdRedirect { .. } => true,
        _ => false,
    }
}

pub(crate) fn is_quote_free_context(params: &Parameters, t: &Token) -> Option<bool> {
    use InnerToken::T_Arithmetic;
    use InnerToken::T_Assignment;
    use InnerToken::T_CaseExpression;
    use InnerToken::T_DollarArithmetic;
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DollarDoubleQuoted;
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_ForIn;
    use InnerToken::T_HereDoc;
    use InnerToken::T_Redirecting;
    use InnerToken::T_SelectIn;
    use InnerToken::TA_Sequence;
    use InnerToken::TC_Binary;
    use InnerToken::TC_Nullary;
    use InnerToken::TC_Unary;
    match &*t.inner {
        TC_Nullary {
            typ: ConditionType::DoubleBracket,
            ..
        }
        | TC_Unary {
            typ: ConditionType::DoubleBracket,
            ..
        }
        | TC_Binary {
            typ: ConditionType::DoubleBracket,
            ..
        }
        | TA_Sequence(_)
        | T_Arithmetic(_)
        | T_DollarArithmetic(_)
        | T_DoubleQuoted(_)
        | T_DollarDoubleQuoted(_)
        | T_CaseExpression { .. }
        | T_HereDoc { .. }
        | T_DollarBraced { .. }
        | T_ForIn { .. }
        | T_SelectIn { .. } => Some(true),
        T_Assignment { .. } => Some(assignment_is_quoting(params, t)),
        T_Redirecting { .. } => Some(false),
        _ => None,
    }
}

pub(crate) fn assignment_is_quoting(params: &Parameters, assign: &Token) -> bool {
    !params.dialect.has(Feature::SplitsAssignmentsOfACommand)
        || !is_assignment_param_to_command(params, assign)
}

pub(crate) fn is_assignment_param_to_command(params: &Parameters, assign: &Token) -> bool {
    if let Some(parent) = params.parent(assign)
        && let InnerToken::T_SimpleCommand { words, .. } = &*parent.inner
        && !words.is_empty()
    {
        return words[1..].iter().any(|w| w.id() == assign.id());
    }
    false
}

/// `isConfusedGlobRegex`.
pub(crate) fn is_confused_glob_regex(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    if chars.first() == Some(&'*') {
        return true;
    }
    if chars.len() == 2 && chars[1] == '*' && chars[0] != '\\' && chars[0] != '.' {
        return true;
    }
    false
}

/// `tokenIsJustCommandOutput` (AnalyzerLib): a word that is entirely the output
/// of a single command substitution.
pub(crate) fn token_is_just_command_output(t: &Token) -> bool {
    // check: exactly one command, and it isn't only a redirection.
    fn check(cmds: &[Token]) -> bool {
        cmds.len() == 1 && !is_only_redirection(&cmds[0])
    }
    if let InnerToken::T_NormalWord(parts) = &*t.inner
        && parts.len() == 1
    {
        match &*parts[0].inner {
            InnerToken::T_DollarExpansion(cmds) | InnerToken::T_Backticked(cmds) => {
                return check(cmds);
            }
            InnerToken::T_DoubleQuoted(inner) if inner.len() == 1 => match &*inner[0].inner {
                InnerToken::T_DollarExpansion(cmds) | InnerToken::T_Backticked(cmds) => {
                    return check(cmds);
                }
                _ => {}
            },
            _ => {}
        }
    }
    false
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

/// `isQuotes` (`ASTLib`).
pub(crate) fn is_quotes(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_DoubleQuoted(_) | InnerToken::T_SingleQuoted(_)
    )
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
            T_DoubleQuoted(l) if l.iter().any(crate::facts::words::will_become_multiple_args) => {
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

pub(crate) fn will_become_multiple_args(t: &Token) -> bool {
    use InnerToken::T_BraceExpansion;
    use InnerToken::T_Extglob;
    use InnerToken::T_Glob;
    use InnerToken::T_NormalWord;
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        if will_concat_in_assignment(t) {
            return true;
        }
        match &*t.inner {
            T_Extglob { .. } | T_Glob(_) | T_BraceExpansion(_) => return true,
            T_NormalWord(l) => pending.extend(l),
            _ => {}
        }
    }
    false
}

pub(crate) fn will_concat_in_assignment(t: &Token) -> bool {
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_NormalWord;
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            T_DollarBraced { .. } if is_array_expansion(t) => return true,
            T_DoubleQuoted(parts) | T_NormalWord(parts) => pending.extend(parts),
            _ => {}
        }
    }
    false
}

// Tests (ported from CFG.hs prop_*)

pub(crate) fn may_become_multiple_args(t: &Token) -> bool {
    will_become_multiple_args(t) || mbma_f(false, t)
}

pub(crate) fn mbma_f(quoted: bool, t: &Token) -> bool {
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_NormalWord;
    let mut pending = vec![(quoted, t)];
    while let Some((quoted, t)) = pending.pop() {
        match &*t.inner {
            T_DollarBraced { op, .. } if !quoted || oversimplify_concat(op).starts_with('!') => {
                return true;
            }
            T_DoubleQuoted(parts) => pending.extend(parts.iter().map(|x| (true, x))),
            T_NormalWord(parts) => pending.extend(parts.iter().map(|x| (quoted, x))),
            _ => {}
        }
    }
    false
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::is_quote_free;
    use super::is_quote_free_context;
    use super::is_quote_free_context_strict;
    use super::is_quote_free_element;
    use super::is_strictly_quote_free;
    use crate::interface::Shell;
    use crate::test_support::QUOTE_CONTEXTS;
    use crate::test_support::params_for_shell;

    #[test]
    fn is_strictly_quote_free_equals_the_plain_climb() {
        for shell in [Shell::Bash, Shell::Sh] {
            let params = params_for_shell(QUOTE_CONTEXTS, shell);
            let climb = |t| {
                if is_quote_free_element(&params, t) {
                    return true;
                }
                let mut cur = t;
                while let Some(p) = params.parent(cur) {
                    if let Some(v) = is_quote_free_context_strict(&params, p) {
                        return v;
                    }
                    cur = p;
                }
                false
            };
            let (mut free, mut bound) = (0, 0);
            for _ in 0..2 {
                for t in params.id_map.values() {
                    let expected = climb(t);
                    assert_eq!(is_strictly_quote_free(&params, t), expected, "{t:?}");
                    if expected { free += 1 } else { bound += 1 }
                }
            }
            assert!(free > 20 && bound > 20);
        }
    }

    #[test]
    fn is_quote_free_equals_the_plain_climb() {
        for shell in [crate::interface::Shell::Bash, crate::interface::Shell::Sh] {
            let params =
                crate::test_support::params_for_shell(crate::test_support::QUOTE_CONTEXTS, shell);
            let climb = |t| {
                if is_quote_free_element(&params, t) {
                    return true;
                }
                let mut node = params.parent(t);
                while let Some(a) = node {
                    if let Some(b) = is_quote_free_context(&params, a) {
                        return b;
                    }
                    node = params.parent(a);
                }
                false
            };
            let (mut free, mut bound) = (0, 0);
            // Twice, so that the second round answers from the memo alone.
            for _ in 0..2 {
                for t in params.id_map.values() {
                    let expected = climb(t);
                    assert_eq!(is_quote_free(&params, t), expected, "{t:?}");
                    if expected { free += 1 } else { bound += 1 }
                }
            }
            assert!(free > 20 && bound > 20);
        }
    }
}
