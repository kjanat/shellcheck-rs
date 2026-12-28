//! The words and operators that mean something to a shell (`ShellCheck.Data`).

/// The binary operators of `[[ .. ]]` in bash. An operator stands before the ones that it ends with.
pub(crate) const BINARY_OPERATORS: [&str; 15] = [
    "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-nt", "-ot", "-ef", "==", "!=", "=~", ">", "<", "=",
];

/// `arithmeticBinaryTestOps`.
pub const ARITHMETIC_BINARY_TEST_OPS: &[&str] = BINARY_OPERATORS.split_at(6).0;

/// `ShellCheck.Data.binaryTestOps`: also the operators that no shell has, and those of `[ .. ]`
/// behind a backslash.
pub(crate) fn binary_test_ops() -> impl Iterator<Item = &'static str> {
    let of_no_shell = ["<=", ">="].into_iter();
    of_no_shell
        .chain(BINARY_OPERATORS)
        .chain(["\\<", "\\>", "\\<=", "\\>="])
}

pub(crate) fn is_binary_test_op(op: &str) -> bool {
    binary_test_ops().any(|known| known == op)
}

/// `ShellCheck.Data.unaryTestOps`.
pub(crate) const UNARY_TEST_OPS: &[&str] = &[
    "!", "-a", "-b", "-c", "-d", "-e", "-f", "-g", "-h", "-L", "-k", "-p", "-r", "-s", "-S", "-t",
    "-u", "-w", "-x", "-O", "-G", "-N", "-z", "-n", "-o", "-v", "-R",
];

/// The operators that assign in arithmetic.
pub(crate) const ARITHMETIC_ASSIGNMENT_OPS: &[&str] = &[
    "=", "*=", "/=", "%=", "+=", "-=", "<<=", ">>=", "&=", "^=", "|=",
];

/// The words that start a compound command.
pub(crate) const COMPOUND_KEYWORDS: [&str; 6] = ["if", "case", "for", "while", "until", "select"];

/// Those that start a loop.
pub(crate) const LOOP_KEYWORDS: &[&str] = COMPOUND_KEYWORDS.split_at(2).1;

/// The words that end a part of a compound command.
pub(crate) const CLOSING_KEYWORDS: [&str; 7] = ["then", "else", "elif", "fi", "do", "done", "esac"];
