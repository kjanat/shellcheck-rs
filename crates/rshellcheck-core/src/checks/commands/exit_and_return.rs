//! `exit` and `return` with something that is no status.
//!
//! SC2151, SC2152, SC2241, SC2242, SC2339, SC2340, SC2341, SC3426

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::commands::arguments;
use crate::script::literals::get_literal_string_ext;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;

pub fn check_return() -> CommandCheck {
    CommandCheck::new(Exactly("return"), |params, te, out| {
        return_or_exit(params, false, arguments(te), out);
    })
}

pub fn check_exit() -> CommandCheck {
    CommandCheck::new(Exactly("exit"), |params, te, out| {
        return_or_exit(params, true, arguments(te), out);
    })
}

fn return_lit(value: &Token) -> String {
    get_literal_string_ext(value, &|inner| {
        Some(
            match inner {
                InnerToken::T_DollarBraced { .. }
                | InnerToken::T_DollarArithmetic(_)
                | InnerToken::T_DollarExpansion(_)
                | InnerToken::T_Backticked(_) => "0",
                _ => "WTF",
            }
            .to_string(),
        )
    })
    .unwrap_or_default()
}

/// Return whether token (isNegative, isOutOfRange (0-256), isNaN)
///
/// `isOutOfRange` is `None` for an empty literal: upstream computes it as
/// `read "" >= 256`, which dies with "Prelude.read: no parse" only where a
/// guard forces it.
fn return_properties(t: &Token) -> (bool, Option<bool>, bool) {
    let s = return_lit(t);
    let all_digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    match s.strip_prefix('-') {
        Some(rest) if all_digits(rest) => (true, Some(true), false),
        _ if s.is_empty() => (false, None, false),
        _ if all_digits(&s) => {
            let significant = s.trim_start_matches('0');
            let out_of_range =
                significant.len() > 3 || significant.parse::<u32>().is_ok_and(|v| v >= 256);
            (false, Some(out_of_range), false)
        }
        _ => (false, Some(false), true),
    }
}

fn takes_a_negative_status(dialect: Dialect, is_exit: bool) -> bool {
    dialect.has(if is_exit {
        Feature::NegativeExit
    } else {
        Feature::NegativeReturn
    })
}

fn return_or_exit(params: &Parameters, is_exit: bool, args: &[Token], out: &mut Out) {
    match args {
        [first, _second, ..] => {
            if is_exit {
                err(
                    out,
                    first.id(),
                    2241,
                    "The exit status can only be one integer 0-255. Use stdout for other data.",
                );
            } else {
                err(
                    out,
                    first.id(),
                    2151,
                    "Only one integer 0-255 can be returned. Use stdout for other data.",
                );
            }
        }
        [] => {}
        [arg] => {
            let shell = params.dialect;
            let id = arg.id();
            let wraps = shell.has(Feature::ReturnedStatusWraps);
            let return_range = if wraps || shell.is_any_sh() {
                "0-255"
            } else {
                // Of these, only ksh93 and zsh take a negative one.
                "an integer"
            };

            let (is_negative, out_of_range, is_nan) = return_properties(arg);
            // Upstream crashes where a guard below forces the range of an
            // empty literal: `exit` in every shell, and `return` everywhere
            // but dash and ksh, which reach the silent fallback without it.
            // The port reports the script, as for any other non-number.
            let is_nan =
                is_nan || (out_of_range.is_none() && (is_exit || wraps || shell.is_any_sh()));
            let is_out_of_range = out_of_range.unwrap_or(false);
            // These cases have strong overlap, so order matters.
            match shell {
                _ if is_nan => {
                    if is_exit {
                        err(
                            out,
                            id,
                            2242,
                            "Can only exit with status 0-255. Other data should be written to stdout/stderr.",
                        );
                    } else {
                        err(
                            out,
                            id,
                            2152,
                            &format!(
                                "Can only return {return_range}. Other data should be written to stdout."
                            ),
                        );
                    }
                }

                _ if shell.is_any_sh() && (is_negative || is_out_of_range) => err(
                    out,
                    id,
                    3426,
                    "Return/exit values outside 0-255 are undefined in POSIX sh.",
                ),
                _ if is_negative && !takes_a_negative_status(shell, is_exit) => err(
                    out,
                    id,
                    2339,
                    &format!(
                        "{} does not wrap negative return/exit values. Use a positive integer.",
                        shell.title()
                    ),
                ),

                _ if is_exit && is_out_of_range => warn(
                    out,
                    id,
                    2340,
                    "Exit codes wrap to the range of 0-255. Prefer a canonical exit code.",
                ),

                _ if is_out_of_range && wraps => warn(
                    out,
                    id,
                    2341,
                    &format!(
                        "{} wraps return codes to the range 0-255. Prefer a canonical return code.",
                        shell.title()
                    ),
                ),

                _ => {}
            }
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_exit;
    use super::check_return;
    use crate::test_support::codes;
    use crate::test_support::emits;

    #[test]
    fn prop_checkReturn1() {
        assert!(!emits(check_return(), "return"));
    }

    #[test]
    fn prop_checkReturn2() {
        assert!(!emits(check_return(), "return 1"));
    }

    #[test]
    fn prop_checkReturn3() {
        assert!(!emits(check_return(), "return $var"));
    }

    #[test]
    fn prop_checkReturn4() {
        assert!(!emits(check_return(), "return $((a|b))"));
    }

    #[test]
    fn prop_checkReturn5() {
        assert!(emits(check_return(), "return -1"));
    }

    #[test]
    fn prop_checkReturn6() {
        assert!(emits(check_return(), "return 1000"));
    }

    #[test]
    fn prop_checkReturn7() {
        assert!(emits(check_return(), "return 'hello world'"));
    }

    // Return a safe value.
    #[test]
    fn prop_checkReturn8A() {
        assert_eq!(
            codes(check_return(), "#!/bin/sh\nf() { return 0; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn8B() {
        assert_eq!(
            codes(check_return(), "#!/bin/bash\nf() { return 0; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn8C() {
        assert_eq!(
            codes(check_return(), "#!/bin/dash\nf() { return 0; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn8D() {
        assert_eq!(
            codes(check_return(), "#!/bin/ksh\nf() { return 0; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn8E() {
        assert_eq!(
            codes(check_return(), "#!/bin/busybox sh\nf() { return 0; }; f"),
            Vec::<i64>::new()
        );
    }

    // Return not-a-number. Not supported on any shell, but bash treats it as 2, ksh as 0, the rest error.
    #[test]
    fn prop_checkReturn9A() {
        assert_eq!(
            codes(check_return(), "#!/bin/sh\nf() { return asdf; }; f"),
            vec![2152]
        );
    }

    #[test]
    fn prop_checkReturn9B() {
        assert_eq!(
            codes(check_return(), "#!/bin/bash\nf() { return asdf; }; f"),
            vec![2152]
        );
    }

    #[test]
    fn prop_checkReturn9C() {
        assert_eq!(
            codes(check_return(), "#!/bin/dash\nf() { return asdf; }; f"),
            vec![2152]
        );
    }

    #[test]
    fn prop_checkReturn9D() {
        assert_eq!(
            codes(check_return(), "#!/bin/ksh\nf() { return asdf; }; f"),
            vec![2152]
        );
    }

    #[test]
    fn prop_checkReturn9E() {
        assert_eq!(
            codes(check_return(), "#!/bin/busybox sh\nf() { return asdf; }; f"),
            vec![2152]
        );
    }

    // Return negative. Dash and Busybox error, bash wraps, ksh allows.
    #[test]
    fn prop_checkReturn10A() {
        assert_eq!(
            codes(check_return(), "#!/bin/sh\nf() { return -1; }; f"),
            vec![3426]
        );
    }

    #[test]
    fn prop_checkReturn10B() {
        assert_eq!(
            codes(check_return(), "#!/bin/bash\nf() { return -1; }; f"),
            vec![2341]
        );
    }

    #[test]
    fn prop_checkReturn10C() {
        assert_eq!(
            codes(check_return(), "#!/bin/dash\nf() { return -1; }; f"),
            vec![2339]
        );
    }

    #[test]
    fn prop_checkReturn10D() {
        assert_eq!(
            codes(check_return(), "#!/bin/ksh\nf() { return -1; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn10E() {
        assert_eq!(
            codes(check_return(), "#!/bin/busybox sh\nf() { return -1; }; f"),
            vec![2339]
        );
    }

    // Return out-of-bounds. Bash and Busybox error, bash wraps, dash and ksh allows.
    #[test]
    fn prop_checkReturn11A() {
        assert_eq!(
            codes(check_return(), "#!/bin/sh\nf() { return 1000; }; f"),
            vec![3426]
        );
    }

    #[test]
    fn prop_checkReturn11B() {
        assert_eq!(
            codes(check_return(), "#!/bin/bash\nf() { return 1000; }; f"),
            vec![2341]
        );
    }

    #[test]
    fn prop_checkReturn11C() {
        assert_eq!(
            codes(check_return(), "#!/bin/dash\nf() { return 1000; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn11D() {
        assert_eq!(
            codes(check_return(), "#!/bin/ksh\nf() { return 1000; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn11E() {
        assert_eq!(
            codes(check_return(), "#!/bin/busybox sh\nf() { return 1000; }; f"),
            vec![2341]
        );
    }

    #[test]
    fn empty_return_and_exit_status_is_not_a_number() {
        // Upstream dies on these; the port reports them as not-a-number.
        for shell in ["sh", "bash", "busybox sh"] {
            assert_eq!(
                codes(
                    check_return(),
                    &format!("#!/bin/{shell}\nf() {{ return \"\"; }}; f")
                ),
                vec![2152],
                "{shell}"
            );
        }
        for shell in ["sh", "bash", "busybox sh", "dash", "ksh"] {
            assert_eq!(
                codes(check_exit(), &format!("#!/bin/{shell}\nexit \"\"")),
                vec![2242],
                "{shell}"
            );
        }
        // In dash and ksh upstream never reads the empty status of `return`,
        // and is silent.
        for shell in ["dash", "ksh"] {
            assert_eq!(
                codes(
                    check_return(),
                    &format!("#!/bin/{shell}\nf() {{ return \"\"; }}; f")
                ),
                Vec::<i64>::new(),
                "{shell}"
            );
        }
    }

    #[test]
    fn prop_checkExit1() {
        assert!(!emits(check_exit(), "exit"));
    }

    #[test]
    fn prop_checkExit2() {
        assert!(!emits(check_exit(), "exit 1"));
    }

    #[test]
    fn prop_checkExit3() {
        assert!(!emits(check_exit(), "exit $var"));
    }

    #[test]
    fn prop_checkExit4() {
        assert!(!emits(check_exit(), "exit $((a|b))"));
    }

    #[test]
    fn prop_checkExit5() {
        assert!(emits(check_exit(), "exit -1"));
    }

    #[test]
    fn prop_checkExit6() {
        assert!(emits(check_exit(), "exit 1000"));
    }

    #[test]
    fn prop_checkExit7() {
        assert!(emits(check_exit(), "exit 'hello world'"));
    }

    // Exit with a safe value.
    #[test]
    fn prop_checkExit8A() {
        assert_eq!(codes(check_exit(), "#!/bin/sh\nexit 0"), Vec::<i64>::new());
    }

    #[test]
    fn prop_checkExit8B() {
        assert_eq!(
            codes(check_exit(), "#!/bin/bash\nexit 0"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkExit8C() {
        assert_eq!(
            codes(check_exit(), "#!/bin/dash\nexit 0"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkExit8D() {
        assert_eq!(codes(check_exit(), "#!/bin/ksh\nexit 0"), Vec::<i64>::new());
    }

    #[test]
    fn prop_checkExit8E() {
        assert_eq!(
            codes(check_exit(), "#!/bin/busybox sh\nexit 0"),
            Vec::<i64>::new()
        );
    }

    // Exit not-a-number. Not supported on any shell, but ksh treats it as 0.
    #[test]
    fn prop_checkExit9A() {
        assert_eq!(codes(check_exit(), "#!/bin/sh\nexit asdf"), vec![2242]);
    }

    #[test]
    fn prop_checkExit9B() {
        assert_eq!(codes(check_exit(), "#!/bin/bash\nexit asdf"), vec![2242]);
    }

    #[test]
    fn prop_checkExit9C() {
        assert_eq!(codes(check_exit(), "#!/bin/dash\nexit asdf"), vec![2242]);
    }

    #[test]
    fn prop_checkExit9D() {
        assert_eq!(codes(check_exit(), "#!/bin/ksh\nexit adsf"), vec![2242]);
    }

    #[test]
    fn prop_checkExit9E() {
        assert_eq!(
            codes(check_exit(), "#!/bin/busybox sh\nexit asdf"),
            vec![2242]
        );
    }

    // Exit negative. Dash and Busybox error. Bash and Ksh wrap.
    #[test]
    fn prop_checkExit10A() {
        assert_eq!(codes(check_exit(), "#!/bin/sh\nexit -1"), vec![3426]);
    }

    #[test]
    fn prop_checkExit10B() {
        assert_eq!(codes(check_exit(), "#!/bin/bash\nexit -1"), vec![2340]);
    }

    #[test]
    fn prop_checkExit10C() {
        assert_eq!(codes(check_exit(), "#!/bin/dash\nexit -1"), vec![2339]);
    }

    #[test]
    fn prop_checkExit10D() {
        assert_eq!(codes(check_exit(), "#!/bin/ksh\nexit -1"), vec![2340]);
    }

    #[test]
    fn prop_checkExit10E() {
        assert_eq!(
            codes(check_exit(), "#!/bin/busybox sh\nexit -1"),
            vec![2339]
        );
    }

    // Return out-of-bounds. They all wrap.
    #[test]
    fn prop_checkExit11A() {
        assert_eq!(codes(check_exit(), "#!/bin/sh\nexit 1000"), vec![3426]);
    }

    #[test]
    fn prop_checkExit11B() {
        assert_eq!(codes(check_exit(), "#!/bin/bash\nexit 1000"), vec![2340]);
    }

    #[test]
    fn prop_checkExit11C() {
        assert_eq!(codes(check_exit(), "#!/bin/dash\nexit 1000"), vec![2340]);
    }

    #[test]
    fn prop_checkExit11D() {
        assert_eq!(codes(check_exit(), "#!/bin/ksh\nexit 1000"), vec![2340]);
    }

    #[test]
    fn prop_checkExit11E() {
        assert_eq!(
            codes(check_exit(), "#!/bin/busybox sh\nexit 1000"),
            vec![2340]
        );
    }
}
