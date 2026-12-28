//! Two comparisons of one value that can't both be true, or can't both be false.
//!
//! SC2055, SC2056, SC2252, SC2333, SC2334

use crate::Dialect;
use crate::checks::finding::Out;
use crate::checks::finding::make_comment;
use crate::facts::context::Parameters;
use crate::facts::words::is_constant;
use crate::facts::words::is_glob;
use crate::facts::words::oversimplify_concat;
use crate::interface::Severity;
use crate::interface::TokenComment;
use crate::script::literals::comparable_literal_string;
use crate::script::literals::get_literal_string;
use crate::script::literals::is_literal;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// Two tests of one value against two constants.
struct TwoConstants {
    warning: TokenComment,
    /// The value can equal both constants, such as `1` and `"1"`, or `1` and `2` for `a++`.
    can_equal_both: bool,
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

/// The warnings that `check_or_neq` and `check_and_eq` withhold.
pub fn withheld_equal_constants(params: &Parameters, t: &Token, out: &mut Out) {
    let found = two_constants(params, t, true)
        .or_else(|| two_constants(params, t, false))
        .filter(|found| found.can_equal_both);
    out.extend(found.map(|found| found.warning));
}

/// Two tests of one value, each with a constant, of which one always fits (`is_or`) or never both.
fn two_constants(params: &Parameters, t: &Token, is_or: bool) -> Option<TwoConstants> {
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

/// What reads a constant.
#[derive(Clone, Copy)]
enum Reader {
    Test(ConditionType),
    Arithmetic,
}

impl Reader {
    /// Whether `010` is 8 here, as each shell answered.
    const fn reads_octal(self, dialect: Dialect) -> bool {
        match self {
            Self::Test(ConditionType::SingleBracket) => matches!(dialect, Dialect::Posh),
            Self::Test(ConditionType::DoubleBracket) => {
                matches!(dialect, Dialect::Bash | Dialect::Osh | Dialect::Brush)
            }
            Self::Arithmetic => !matches!(dialect, Dialect::Ksh | Dialect::Mksh | Dialect::Zsh),
        }
    }

    /// Whether an empty text is 0 here, as each shell answered. The others refuse it.
    const fn reads_empty_as_zero(self, dialect: Dialect) -> bool {
        match self {
            Self::Test(ConditionType::SingleBracket) => matches!(
                dialect,
                Dialect::Ksh | Dialect::Mksh | Dialect::Oksh | Dialect::Loksh | Dialect::Zsh
            ),
            Self::Test(ConditionType::DoubleBracket) => {
                !matches!(dialect, Dialect::BusyboxSh | Dialect::Yash)
            }
            Self::Arithmetic => true,
        }
    }

    /// The digits of the number without leading zeros. `None` where the shell reads no number.
    fn number(self, dialect: Dialect, constant: &str) -> Option<String> {
        if constant.is_empty() && !self.reads_empty_as_zero(dialect) {
            return None;
        }
        let digits = constant.trim_start_matches('0');
        if digits.is_empty() || digits.len() == constant.len() || !self.reads_octal(dialect) {
            return Some(digits.to_string());
        }
        let value = u128::from_str_radix(digits, 8).ok()?;
        Some(value.to_string())
    }

    /// The value of a written number, which is a sign and digits. `None` where the shell refuses it.
    fn read(self, dialect: Dialect, (negative, digits): (bool, String)) -> Option<Value> {
        let is_test_command = matches!(self, Self::Test(ConditionType::SingleBracket));
        // `[ ]` refuses a number outside -2^63 to 2^63 - 1 in bash and dash. `[[ ]]` and `(( ))`
        // wrap around in bash, so two such numbers can be the same one. The other shells were not
        // asked.
        let refuses_a_large_one =
            is_test_command && matches!(dialect, Dialect::Bash | Dialect::Dash);
        let large = (!refuses_a_large_one).then_some(Value::Unknown);
        // 2^63 has 22 digits in octal.
        if digits.trim_start_matches('0').len() > 22 {
            return large;
        }
        let digits = self.number(dialect, &digits)?;
        let sign = if negative { "-" } else { "" };
        match format!("{sign}0{digits}").parse() {
            // Dash reads -2^63 as -2^63 + 1 in `$(( ))`, and mksh has fewer bits.
            Ok(i64::MIN) if dialect != Dialect::Bash && !refuses_a_large_one => large,
            Ok(value) => Some(Value::Known(value)),
            Err(_) => large,
        }
    }
}

/// What a shell reads from a written number.
enum Value {
    Known(i64),
    /// A number that is too large, and wraps around in some way.
    Unknown,
}

/// What a second evaluation of a value gives.
enum SecondValue {
    /// The first value plus this step.
    Step(i8),
    Unknown,
}

fn second_value(value: &Token) -> SecondValue {
    let mut counters = 0;
    let mut assignments = 0;
    value.visit_preorder(&mut |t| match &*t.inner {
        InnerToken::TA_Unary { op, .. } if op.contains("++") || op.contains("--") => counters += 1,
        InnerToken::TA_Assignment { .. } => assignments += 1,
        InnerToken::T_DollarBraced { op, .. } if counts_in_an_index(op) => assignments += 1,
        _ => {}
    });
    match (&*value.inner, counters, assignments) {
        (_, 0, 0) => SecondValue::Step(0),
        (InnerToken::TA_Unary { op, .. }, 1, 0) if op.contains("++") => SecondValue::Step(1),
        (InnerToken::TA_Unary { op, .. }, 1, 0) if op.contains("--") => SecondValue::Step(-1),
        _ => SecondValue::Unknown,
    }
}

/// Whether the text in `${..}` has an index such as `i++`. The parser leaves it as text.
fn counts_in_an_index(braced: &Token) -> bool {
    let text = oversimplify_concat(braced);
    text.split_once('[')
        .and_then(|(_, rest)| rest.split_once(']'))
        .is_some_and(|(index, _)| index.contains("++") || index.contains("--"))
}

/// Whether `value` can equal the first constant and then the second one. It can where the script
/// doesn't say what a constant is, as in `$a != $b || $a != $c`. `when_refused` is the answer
/// where the shell reads no number from a constant.
fn can_equal_both(
    params: &Parameters,
    are_numbers: bool,
    when_refused: bool,
    value: &Token,
    (reader1, constant1): (Reader, &Token),
    (reader2, constant2): (Reader, &Token),
) -> bool {
    let SecondValue::Step(step) = second_value(value) else {
        return true;
    };
    if !are_numbers {
        // Bash reads `$'\cA'` as the byte 1. The other shells were not asked.
        let control_characters = params.dialect == Dialect::Bash;
        return match (
            comparable_literal_string(constant1, control_characters),
            comparable_literal_string(constant2, control_characters),
        ) {
            (Some(first), Some(second)) => first == second,
            _ => true,
        };
    }
    // The shell computes any other number: `b` is a variable, `0x10` is 16 and `1+1` is 2.
    let (Some(written1), Some(written2)) = (written_number(constant1), written_number(constant2))
    else {
        return true;
    };
    let (Some(first), Some(second)) = (
        reader1.read(params.dialect, written1),
        reader2.read(params.dialect, written2),
    ) else {
        return when_refused;
    };
    let (Value::Known(first), Value::Known(second)) = (first, second) else {
        return true;
    };
    let octal = |reader: Reader| reader.reads_octal(params.dialect);
    if octal(reader1) != octal(reader2) {
        // `[ $a -eq 10 ] && [[ $a -eq 010 ]]` holds for `a=010`: one test reads it as 10 and
        // the other one as 8.
        let (decimal, as_octal) = if octal(reader2) {
            (first, second)
        } else {
            (second, first)
        };
        let with_a_zero = i64::from_str_radix(&decimal.to_string(), 8);
        return step != 0 || first == second || with_a_zero == Ok(as_octal);
    }
    // A step past the largest number gives the smallest one.
    first.wrapping_add(step.into()) == second
}

/// A number that the script writes out: whether a `-` stands before it, and its digits. `None`
/// for anything the shell has to compute, and for an escape that shells read differently.
fn written_number(constant: &Token) -> Option<(bool, String)> {
    let (sign, number) = match &*constant.inner {
        // `(( a != -1 ))` has the sign as an operator.
        InnerToken::TA_Unary { op, operand } if op == "-" || op == "+" => {
            (Some(op.as_str()), operand)
        }
        _ => (None, constant),
    };
    let text = comparable_literal_string(number, false)?;
    let (sign, digits) = match (sign, text.strip_prefix(['-', '+'])) {
        (None, Some(digits)) => (Some(&text[..1]), digits),
        _ => (sign, text.as_str()),
    };
    let is_written_out =
        digits.bytes().all(|b| b.is_ascii_digit()) && !(sign.is_some() && digits.is_empty());
    is_written_out.then(|| (sign == Some("-"), digits.to_string()))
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
