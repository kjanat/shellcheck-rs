//! Two comparisons of one value that can't both be true, or can't both be false.
//!
//! SC2055, SC2056, SC2252, SC2333, SC2334

use crate::checks::finding::Out;
use crate::checks::finding::make_comment;
use crate::facts::compared_values::Reader;
use crate::facts::compared_values::can_equal_both;
use crate::facts::context::Parameters;
use crate::facts::words::is_constant;
use crate::facts::words::is_glob;
use crate::interface::Severity;
use crate::interface::TokenComment;
use crate::script::literals::get_literal_string;
use crate::script::literals::is_literal;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// Two tests of one value against two constants.
pub struct TwoConstants {
    /// That it is always true, or always false.
    pub warning: TokenComment,
    /// The value can equal both constants, such as `1` and `"1"`, or `1` and `2` for `a++`.
    pub can_equal_both: bool,
}

/// SC2055 / SC2056 / SC2252 — `checkOrNeq`. ShellCheck also warns where the value can equal both.
pub fn check_or_neq(params: &Parameters, t: &Token, out: &mut Out) {
    let found = two_constants(params, t, true).filter(|found| !found.can_equal_both);
    out.extend(found.map(|found| found.warning));
}

/// SC2333 / SC2334 — `checkAndEq`. ShellCheck also warns where the value can equal both.
pub fn check_and_eq(params: &Parameters, t: &Token, out: &mut Out) {
    let found = two_constants(params, t, false).filter(|found| !found.can_equal_both);
    out.extend(found.map(|found| found.warning));
}

/// Two tests of one value, each with a constant, of which one always fits (`is_or`) or never both.
pub fn two_constants(params: &Parameters, t: &Token, is_or: bool) -> Option<TwoConstants> {
    use InnerToken::T_AndIf;
    use InnerToken::T_OrIf;
    use InnerToken::TA_Binary;
    use InnerToken::TC_And;
    use InnerToken::TC_Or;
    let (level, first, second) = match &*t.inner {
        // `[ x != y -o x != z ]` and `[ x = y -a x = z ]`
        TC_Or { typ, lhs, rhs, .. } if is_or => (Level::Test(*typ), plain(lhs)?, plain(rhs)?),
        TC_And { typ, lhs, rhs, .. } if !is_or => (Level::Test(*typ), plain(lhs)?, plain(rhs)?),
        TA_Binary { op, lhs, rhs } if op == if is_or { "||" } else { "&&" } => {
            (Level::Arithmetic, plain(lhs)?, plain(rhs)?)
        }
        // `[ x != y ] || [ x != z ]` and `[ x = y ] && [ x = z ]`. Both lookups are pure, and their
        // order does not change the result. The right side is a single command. It goes first, and
        // a chain whose right side is no test skips the walk down its left side.
        T_OrIf { lhs, rhs } if is_or => {
            let second = get_expr(params, rhs, is_or)?;
            (Level::Command, get_expr(params, lhs, is_or)?, second)
        }
        T_AndIf { lhs, rhs } if !is_or => {
            let second = get_expr(params, rhs, is_or)?;
            (Level::Command, get_expr(params, lhs, is_or)?, second)
        }
        _ => return None,
    };
    let op = first.op.as_str();
    let (constant1, constant2) = (&first.constant, &second.constant);
    let is_decided = match (level, is_or) {
        (Level::Arithmetic, true) => op == "!=",
        (Level::Arithmetic, false) => {
            op == "==" && is_literal_number(constant1) && is_literal_number(constant2)
        }
        (_, true) => {
            matches!(op, "-ne" | "!=")
                && constant1 != constant2
                && !is_glob(constant1)
                && !is_glob(constant2)
        }
        (_, false) => constant1 != constant2 && check_and_eq_operands(op, constant1, constant2),
    };
    if op != second.op || !is_decided || first.value != second.value {
        return None;
    }
    let code = match (level, is_or) {
        (Level::Test(_), true) => 2055,
        (Level::Arithmetic, true) => 2056,
        (Level::Command, true) => 2252,
        (Level::Arithmetic, false) => 2334,
        (_, false) => 2333,
    };
    let connective = match (level, is_or) {
        (Level::Test(ConditionType::SingleBracket), true) => "-a",
        (Level::Test(ConditionType::SingleBracket), false) => "-o",
        (_, true) => "&&",
        (_, false) => "||",
    };
    let message = format!("You probably wanted {connective} here, otherwise it's always {is_or}.");
    let are_numbers = matches!(level, Level::Arithmetic) || matches!(op, "-ne" | "-eq");
    Some(TwoConstants {
        warning: make_comment(Severity::WarningC, t.id(), code, &message),
        // For `is_or`, a test with a number that the shell refuses fails, so the other one decides.
        can_equal_both: can_equal_both(
            params,
            are_numbers,
            is_or,
            &first.value,
            (first.reader, constant1),
            (second.reader, constant2),
        ),
    })
}

/// Where two tests are joined.
#[derive(Clone, Copy)]
enum Level {
    Test(ConditionType),
    Arithmetic,
    Command,
}

/// `isLiteralNumber`.
fn is_literal_number(t: &Token) -> bool {
    get_literal_string(t).is_some_and(|s| s.chars().all(|c| c.is_ascii_digit()))
}

/// A test such as `[ $x = y ]`.
struct TestAgainstConstant {
    reader: Reader,
    value: Token,
    op: String,
    constant: Token,
}

/// A test as it stands, the constant behind the operator.
fn plain(t: &Token) -> Option<TestAgainstConstant> {
    let (reader, lhs, op, rhs) = match &*t.inner {
        InnerToken::TC_Binary { typ, op, lhs, rhs } => (Reader::Test(*typ), lhs, op, rhs),
        InnerToken::TA_Binary { op, lhs, rhs } => (Reader::Arithmetic, lhs, op, rhs),
        _ => return None,
    };
    Some(TestAgainstConstant {
        reader,
        value: lhs.clone(),
        op: op.clone(),
        constant: rhs.clone(),
    })
}

/// `getExpr` of `checkOrNeq` (`is_or`) and `checkAndEq`. It fetches x and y in
/// `T_OrIf x (T_OrIf y z)`.
fn get_expr(params: &Parameters, x: &Token, is_or: bool) -> Option<TestAgainstConstant> {
    use InnerToken::T_Condition;
    use InnerToken::T_Pipeline;
    use InnerToken::T_Redirecting;
    use InnerToken::TC_Binary;
    let is_a_list = match &*x.inner {
        InnerToken::T_OrIf { .. } => is_or,
        InnerToken::T_AndIf { .. } => !is_or,
        _ => false,
    };
    let head = is_a_list.then(|| params.list_head(x));
    let mut x = head.as_ref().unwrap_or(x);
    loop {
        x = match &*x.inner {
            T_Pipeline { commands, .. } if commands.len() == 1 => &commands[0],
            T_Redirecting { cmd, .. } => cmd,
            T_Condition { token, .. } => token,
            TC_Binary { typ, op, lhs, rhs } => {
                let (value, op, constant) = orient(lhs, op, rhs)?;
                return Some(TestAgainstConstant {
                    reader: Reader::Test(*typ),
                    value,
                    op,
                    constant,
                });
            }
            _ => return None,
        };
    }
}

fn orient(lhs: &Token, op: &str, rhs: &Token) -> Option<(Token, String, Token)> {
    match (is_constant(lhs), is_constant(rhs)) {
        (true, false) => Some((rhs.clone(), op.to_string(), lhs.clone())),
        (false, true) => Some((lhs.clone(), op.to_string(), rhs.clone())),
        _ => None,
    }
}

fn check_and_eq_operands(op: &str, rhs1: &Token, rhs2: &Token) -> bool {
    match op {
        "-eq" => is_literal_number(rhs1) && is_literal_number(rhs2),
        "=" | "==" => is_literal(rhs1) && is_literal(rhs2),
        _ => false,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_and_eq;
    use super::check_or_neq;
    use crate::test_support::emits;

    // ShellCheck verifies the first two. Bash reads `cow`, `foo` and `lol` as variables there,
    // and with `lol=0` or `a=0` both tests are false.
    #[test]
    fn prop_checkOrNeq1() {
        assert!(!emits(
            check_or_neq,
            "if [[ $lol -ne cow || $lol -ne foo ]]; then echo foo; fi"
        ));
    }

    #[test]
    fn prop_checkOrNeq2() {
        assert!(!emits(check_or_neq, "(( a!=lol || a!=foo ))"));
    }

    #[test]
    fn prop_checkOrNeq3() {
        assert!(emits(check_or_neq, "[ \"$a\" != lol || \"$a\" != foo ]"));
    }

    #[test]
    fn prop_checkOrNeq4() {
        assert!(!emits(check_or_neq, "[ a != $cow || b != $foo ]"));
    }

    #[test]
    fn prop_checkOrNeq5() {
        assert!(!emits(
            check_or_neq,
            "[[ $a != /home || $a != */public_html/* ]]"
        ));
    }

    #[test]
    fn prop_checkOrNeq6() {
        assert!(emits(check_or_neq, "[ $a != a ] || [ $a != b ]"));
    }

    #[test]
    fn prop_checkOrNeq7() {
        assert!(emits(check_or_neq, "[ $a != a ] || [ $a != b ] || true"));
    }

    #[test]
    fn prop_checkOrNeq8() {
        assert!(!emits(check_or_neq, "[[ $a != x || $a != x ]]"));
    }

    #[test]
    fn prop_checkOrNeq9() {
        assert!(!emits(check_or_neq, "[ 0 -ne $FOO ] || [ 0 -ne $BAR ]"));
    }

    #[test]
    fn or_neq_does_not_look_through_and() {
        assert!(!emits(
            check_or_neq,
            "[ \"$a\" != 1 ] && x || [ \"$a\" != 2 ]"
        ));
        assert!(emits(
            check_or_neq,
            "[ \"$a\" != 1 ] || x || [ \"$a\" != 2 ]"
        ));
    }

    #[test]
    fn prop_checkAndEq1() {
        assert!(!emits(
            check_and_eq,
            "cow=0; foo=0; if [[ $lol -eq cow && $lol -eq foo ]]; then echo foo; fi"
        ));
    }

    #[test]
    fn prop_checkAndEq2() {
        assert!(!emits(check_and_eq, "lol=0 foo=0; (( a==lol && a==foo ))"));
    }

    #[test]
    fn prop_checkAndEq3() {
        assert!(emits(check_and_eq, "[ \"$a\" = lol && \"$a\" = foo ]"));
    }

    #[test]
    fn prop_checkAndEq4() {
        assert!(!emits(check_and_eq, "[ a = $cow && b = $foo ]"));
    }

    #[test]
    fn prop_checkAndEq5() {
        assert!(!emits(
            check_and_eq,
            "[[ $a = /home && $a = */public_html/* ]]"
        ));
    }

    #[test]
    fn prop_checkAndEq6() {
        assert!(emits(check_and_eq, "[ $a = a ] && [ $a = b ]"));
    }

    #[test]
    fn prop_checkAndEq7() {
        assert!(emits(check_and_eq, "[ $a = a ] && [ $a = b ] || true"));
    }

    #[test]
    fn prop_checkAndEq8() {
        assert!(!emits(check_and_eq, "[[ $a == x && $a == x ]]"));
    }

    #[test]
    fn prop_checkAndEq9() {
        assert!(!emits(check_and_eq, "[ 0 -eq $FOO ] && [ 0 -eq $BAR ]"));
    }

    #[test]
    fn prop_checkAndEq10() {
        assert!(emits(check_and_eq, "(( a == 1 && a == 2 ))"));
    }

    #[test]
    fn prop_checkAndEq11() {
        assert!(emits(check_and_eq, "[ $x -eq 1 ] && [ $x -eq 2 ]"));
    }

    #[test]
    fn prop_checkAndEq12() {
        assert!(emits(check_and_eq, "[ 1 -eq $x ] && [ $x -eq 2 ]"));
    }

    #[test]
    fn prop_checkAndEq13() {
        assert!(!emits(check_and_eq, "[ 1 -eq $x ] && [ $x -eq 1 ]"));
    }

    #[test]
    fn prop_checkAndEq14() {
        assert!(!emits(check_and_eq, "[ $a = $b ] && [ $a = $c ]"));
    }

    #[test]
    fn and_eq_does_not_look_through_or() {
        assert!(!emits(
            check_and_eq,
            "[ \"$a\" = 1 ] || x && [ \"$a\" = 2 ]"
        ));
        assert!(emits(check_and_eq, "[ \"$a\" = 1 ] && x && [ \"$a\" = 2 ]"));
    }
}
