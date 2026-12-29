//! Whether a value can equal two constants, one after the other.

use crate::facts::context::Parameters;
use crate::script::literals::comparable_literal_string;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;

/// What reads a constant.
#[derive(Clone, Copy)]
pub enum Reader {
    /// `[ ]` or `[[ ]]`.
    Test(ConditionType),
    /// `(( ))`.
    Arithmetic,
}

impl Reader {
    /// Whether `010` is 8 here, as each shell answered.
    fn reads_octal(self, dialect: Dialect) -> bool {
        dialect.has(match self {
            Self::Test(ConditionType::SingleBracket) => Feature::OctalInSingleBrackets,
            Self::Test(ConditionType::DoubleBracket) => Feature::OctalInDoubleBrackets,
            Self::Arithmetic => Feature::OctalInArithmetic,
        })
    }

    /// Whether an empty text is 0 here, as each shell answered. The others refuse it.
    fn reads_empty_as_zero(self, dialect: Dialect) -> bool {
        match self {
            Self::Test(ConditionType::SingleBracket) => {
                dialect.has(Feature::EmptyIsZeroInSingleBrackets)
            }
            Self::Test(ConditionType::DoubleBracket) => {
                dialect.has(Feature::EmptyIsZeroInDoubleBrackets)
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
        // `[[ ]]` and `(( ))` wrap around in bash, so two such numbers can be the same one.
        let refuses_a_large_one = is_test_command && dialect.has(Feature::TestRefusesLargeNumbers);
        let large = (!refuses_a_large_one).then_some(Value::Unknown);
        // 2^63 has 22 digits in octal.
        if digits.trim_start_matches('0').len() > 22 {
            return large;
        }
        let digits = self.number(dialect, &digits)?;
        let sign = if negative { "-" } else { "" };
        match format!("{sign}0{digits}").parse() {
            Ok(i64::MIN) if !dialect.has(Feature::SmallestNumber) && !refuses_a_large_one => large,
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

/// Whether `value` can equal the first constant and then the second one.
///
/// It can where the script doesn't say what a constant is, as in `$a != $b || $a != $c`.
/// `when_refused` is the answer where the shell reads no number from a constant.
pub fn can_equal_both(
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
        let control_characters = params.dialect.has(Feature::ControlCharactersInQuotes);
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
