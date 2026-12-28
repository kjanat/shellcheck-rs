//! Numbers compared as text, and text compared as numbers.
//!
//! SC2071, SC2072, SC2073, SC2122, SC2170, SC2309

use crate::Dialect;
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::data_flow::NumericalStatus;
use crate::facts::expansions::get_braced_reference;
use crate::facts::variables::StackData;
use crate::facts::words::is_quotes;
use crate::script::keywords::ARITHMETIC_BINARY_TEST_OPS;
use crate::script::literals::get_literal_string_def;
use crate::script::literals::get_word_parts;
use crate::script::literals::only_literal_string;
use crate::script::literals::oversimplify;
use crate::script::names::is_variable_name;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

pub fn check_number_comparisons(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::TC_Binary { typ, op, lhs, rhs } = &*t.inner else {
        return;
    };
    let typ = *typ;
    let op = op.as_str();
    let id = t.id();
    let shell = params.dialect;
    let escaped_works = shell.has(Feature::TextOrderInSingleBrackets);
    let double_brackets_work = shell.has(Feature::TextOrderInDoubleBrackets);
    // SC3012 is about the shells that have neither.
    let lacks_or_equal =
        (escaped_works || double_brackets_work) && !shell.has(Feature::OrEqualInATest);

    if is_num(params, lhs) || is_num(params, rhs) {
        if is_lt_gt(op) {
            err(
                out,
                id,
                2071,
                &format!("{} is for string comparisons. Use {} instead.", op, eqv(op)),
            );
        }
        if is_le_ge(op) && lacks_or_equal {
            err(
                out,
                id,
                2071,
                &format!("{} is not a valid operator. Use {} .", op, eqv(op)),
            );
        }
    } else {
        if is_le_ge(op) || is_lt_gt(op) {
            check_decimals(params, typ, lhs, out);
            check_decimals(params, typ, rhs, out);
        }

        if is_le_ge(op) && lacks_or_equal {
            err(
                out,
                id,
                2122,
                &format!(
                    "{} is not a valid operator. Use '! a {}{} b' instead.",
                    op,
                    esc(typ),
                    invert_comparison(op)
                ),
            );
        }

        if typ == ConditionType::SingleBracket && (op == "<" || op == ">") {
            match (escaped_works, double_brackets_work) {
                // Unsupported; caught by bashism checks.
                (false, false) => {}
                (false, true) => err(
                    out,
                    id,
                    2073,
                    &format!(
                        "This {op} redirects, and [ .. ] has no \\{op} in {}. Use [[ .. ]].",
                        shell.name()
                    ),
                ),
                (true, false) => err(
                    out,
                    id,
                    2073,
                    &format!("Escape \\{op} to prevent it redirecting."),
                ),
                (true, true) => err(
                    out,
                    id,
                    2073,
                    &format!("Escape \\{op} to prevent it redirecting (or switch to [[ .. ]])."),
                ),
            }
        }
    }

    if ARITHMETIC_BINARY_TEST_OPS.contains(&op) {
        check_decimals(params, typ, lhs, out);
        check_decimals(params, typ, rhs, out);
        let assigned = assigned_variables(params);
        check_string(params, typ, op, lhs, &assigned, out);
        check_string(params, typ, op, rhs, &assigned, out);
    }
}

fn is_lt_gt(op: &str) -> bool {
    matches!(op, "<" | "\\<" | ">" | "\\>")
}

fn is_le_ge(op: &str) -> bool {
    matches!(op, "<=" | "\\<=" | ">=" | "\\>=")
}

/// `eqv`: numeric operator suggested for a stringy `<`/`>`.
fn eqv(op: &str) -> &'static str {
    let op = op.strip_prefix('\\').unwrap_or(op);
    match op {
        "<" => "-lt",
        ">" => "-gt",
        "<=" => "-le",
        ">=" => "-ge",
        _ => "the numerical equivalent",
    }
}

/// `esc = if typ == SingleBracket then "\\" else ""`.
fn esc(typ: ConditionType) -> &'static str {
    if typ == ConditionType::SingleBracket {
        "\\"
    } else {
        ""
    }
}

/// `seqv`: string operator suggested for a numeric operator.
fn seqv(op: &str, typ: ConditionType) -> String {
    let e = esc(typ);
    match op {
        "-ge" => format!("! a {e}< b"),
        "-gt" => format!("{e}>"),
        "-le" => format!("! a {e}> b"),
        "-lt" => format!("{e}<"),
        "-eq" => "=".to_string(),
        "-ne" => "!=".to_string(),
        _ => "the string equivalent".to_string(),
    }
}

/// `invert`: only defined for `<=`/`>=` (with optional leading backslash).
fn invert_comparison(op: &str) -> &'static str {
    let op = op.strip_prefix('\\').unwrap_or(op);
    match op {
        "<=" => ">",
        ">=" => "<",
        _ => "",
    }
}

fn is_fraction(t: &Token) -> bool {
    let o = oversimplify(t);
    // The regular expression looks at each line.
    o.len() == 1 && o[0].split('\n').any(matches_float)
}

/// `matchRegex "^[-+]?[0-9]+\.[0-9]+$"` — implemented directly to avoid a regex dep.
const fn matches_float(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let n = bytes.len();
    if i < n && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let start_int = i;
    while i < n && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start_int {
        return false; // need at least one digit
    }
    if i >= n || bytes[i] != b'.' {
        return false;
    }
    i += 1;
    let start_frac = i;
    while i < n && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start_frac {
        return false; // need at least one digit after the dot
    }
    i == n
}

/// `isNum`: whether the operand is (or may be) a number.
fn is_num(params: &Parameters, t: &Token) -> bool {
    let parts = get_word_parts(t);
    if parts.len() == 1 {
        match &*parts[0].inner {
            InnerToken::T_DollarArithmetic(_) => return true,
            InnerToken::T_DollarBraced { op: content, .. } => {
                let id = parts[0].id();
                let str = oversimplify(content).concat();
                let var = get_braced_reference(params.dialect, &str);
                return (|| {
                    let cfga = params.cfg_analysis.as_ref()?;
                    let state = cfga.get_incoming_state(id)?;
                    Some(state.numerical_status(&var)? >= NumericalStatus::NumericalStatusMaybe)
                })()
                .unwrap_or(false);
            }
            _ => {}
        }
    }
    let o = oversimplify(t);
    o.len() == 1 && o[0].chars().all(|c| c.is_ascii_digit())
}

/// `numChar x = isDigit x || x `elem` "+-. "`.
const fn num_char(c: char) -> bool {
    c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | ' ')
}

/// `isNonNum t = not . all numChar $ onlyLiteralString t`.
fn is_non_num(t: &Token) -> bool {
    !only_literal_string(t).chars().all(num_char)
}

/// The set of variable names assigned anywhere per the linear `variableFlow`.
fn assigned_variables(params: &Parameters) -> Vec<String> {
    params
        .variable_flow
        .iter()
        .filter_map(|sd| match sd {
            StackData::Assignment(_, _, name, _) => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// Whether `[ 1.5 -lt 2 ]`, or `[[ 1.5 -lt 2 ]]`, compares the numbers.
fn compares_fractions(dialect: Dialect, brackets: ConditionType) -> bool {
    dialect.has(match brackets {
        ConditionType::SingleBracket => Feature::FractionsInSingleBrackets,
        ConditionType::DoubleBracket => Feature::FractionsInDoubleBrackets,
    })
}

fn check_decimals(params: &Parameters, typ: ConditionType, hs: &Token, out: &mut Out) {
    if is_fraction(hs) && !compares_fractions(params.dialect, typ) {
        err(
            out,
            hs.id(),
            2072,
            "Decimals are not supported. Either use integers only, or use bc or awk to compare.",
        );
    }
}

fn check_string(
    params: &Parameters,
    typ: ConditionType,
    op: &str,
    t: &Token,
    assigned: &[String],
    out: &mut Out,
) {
    let as_string = get_literal_string_def("\0", t);
    let is_var = is_variable_name(params.dialect, &as_string);
    let kind = if is_var {
        "a variable"
    } else {
        "an arithmetic expression"
    };
    let fix = if is_var { "$var" } else { "$((expr))" };

    if is_non_num(t) {
        if typ == ConditionType::SingleBracket {
            err(
                out,
                t.id(),
                2170,
                &format!(
                    "Invalid number for {}. Use {} to compare as string (or use {} to expand as {}).",
                    op,
                    seqv(op, typ),
                    fix,
                    kind
                ),
            );
        } else {
            // Warn if: not a variable name, OR any part is quoted, OR it is not
            // a recognized (assigned) variable name.
            let any_quotes = get_word_parts(t).iter().any(|p| is_quotes(p));
            if !is_var || any_quotes || !assigned.iter().any(|v| v == &as_string) {
                warn(
                    out,
                    t.id(),
                    2309,
                    &format!(
                        "{} treats this as {}. Use {} to compare as string (or expand explicitly with {}).",
                        op,
                        kind,
                        seqv(op, typ),
                        fix
                    ),
                );
            }
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_number_comparisons;
    use crate::test_support::emits;

    #[test]
    fn prop_checkNumberComparisons1() {
        assert!(emits(check_number_comparisons, "[[ $foo < 3 ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons2() {
        assert!(emits(check_number_comparisons, "[[ 0 >= $(cmd) ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons3() {
        assert!(!emits(check_number_comparisons, "[[ $foo ]] > 3"));
    }

    #[test]
    fn prop_checkNumberComparisons4() {
        assert!(emits(check_number_comparisons, "[[ $foo > 2.72 ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons5() {
        assert!(emits(check_number_comparisons, "[[ $foo -le 2.72 ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons6() {
        assert!(emits(check_number_comparisons, "[[ 3.14 -eq $foo ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons7() {
        assert!(!emits(check_number_comparisons, "[[ 3.14 == $foo ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons8() {
        assert!(emits(check_number_comparisons, "[ foo <= bar ]"));
    }

    #[test]
    fn prop_checkNumberComparisons9() {
        assert!(emits(check_number_comparisons, "[ foo \\>= bar ]"));
    }

    #[test]
    fn prop_checkNumberComparisons11() {
        assert!(emits(check_number_comparisons, "[ $foo -eq 'N' ]"));
    }

    #[test]
    fn prop_checkNumberComparisons12() {
        assert!(emits(check_number_comparisons, "[ x$foo -gt x${N} ]"));
    }

    #[test]
    fn prop_checkNumberComparisons13() {
        assert!(emits(check_number_comparisons, "[ $foo > $bar ]"));
    }

    #[test]
    fn prop_checkNumberComparisons14() {
        assert!(!emits(check_number_comparisons, "[[ foo < bar ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons15() {
        assert!(!emits(check_number_comparisons, "[ $foo '>' $bar ]"));
    }

    #[test]
    fn prop_checkNumberComparisons16() {
        assert!(emits(check_number_comparisons, "[ foo -eq 'y' ]"));
    }

    #[test]
    fn prop_checkNumberComparisons17() {
        assert!(emits(check_number_comparisons, "[[ 'foo' -eq 2 ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons18() {
        assert!(emits(check_number_comparisons, "[[ foo -eq 2 ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons19() {
        assert!(!emits(check_number_comparisons, "foo=1; [[ foo -eq 2 ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons20() {
        assert!(emits(check_number_comparisons, "[[ 2 -eq / ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons21() {
        assert!(emits(check_number_comparisons, "[[ foo -eq foo ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons22() {
        assert!(emits(check_number_comparisons, "x=10; [[ $x > $z ]]"));
    }

    #[test]
    fn prop_checkNumberComparisons23() {
        assert!(emits(
            check_number_comparisons,
            "x=0; if [[ -n $def ]]; then x=$def; fi; while [ $x > $z ]; do lol; done"
        ));
    }

    #[test]
    fn prop_checkNumberComparisons24() {
        assert!(emits(check_number_comparisons, "x=$RANDOM; [ $x > $z ]"));
    }

    #[test]
    fn prop_checkNumberComparisons25() {
        assert!(emits(check_number_comparisons, "[[ $((n++)) > $x ]]"));
    }
}
