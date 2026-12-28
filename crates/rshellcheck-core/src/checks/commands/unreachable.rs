//! A command or function that never runs.
//!
//! SC2317, SC2329

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::facts::context::is_sourced;
use crate::facts::context::path_iter;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_command_is_unreachable(params: &Parameters, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::T_Pipeline { .. } => {
            (|| {
                let cfga = params.cfg_analysis.as_ref()?;
                let state = cfga.get_incoming_state(t.id())?;
                if state.state_is_reachable() {
                    return None;
                }
                // All guards are upstream's. The ancestor walk runs first. It usually
                // stops at the nearest ancestor, and `isSourced` always walks to the root.
                if path_iter(params, t)
                    .skip(1)
                    .any(|a| is_unreachable(params, a) || is_unreachable_function(params, a))
                {
                    return None;
                }
                if is_sourced(params, t) {
                    return None;
                }
                info(
                    out,
                    t.id(),
                    2317,
                    "Command appears to be unreachable. Check usage (or ignore if invoked indirectly).",
                );
                Some(())
            })();
        }
        // As in Haskell, the path is walked lazily. Only an unreachable function
        // walks it, and only up to the first unreachable function around it.
        InnerToken::T_Function { .. }
            if is_unreachable_function(params, t)
                && !path_iter(params, t)
                    .skip(1)
                    .any(|a| is_unreachable_function(params, a))
                && !is_sourced(params, t) =>
        {
            info(
                out,
                t.id(),
                2329,
                "This function is never invoked. Check usage (or ignored if invoked indirectly).",
            );
        }
        _ => {}
    }
}

pub fn is_unreachable(params: &Parameters, t: &Token) -> bool {
    (|| {
        let cfga = params.cfg_analysis.as_ref()?;
        let state = cfga.get_incoming_state(t.id())?;
        Some(!state.state_is_reachable())
    })()
    .unwrap_or(false)
}

fn is_unreachable_function(params: &Parameters, f: &Token) -> bool {
    if let InnerToken::T_Function { body, .. } = &*f.inner {
        is_unreachable(params, body)
    } else {
        false
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_command_is_unreachable;
    use crate::test_support::emits;

    #[test]
    fn prop_checkCommandIsUnreachable1() {
        assert!(emits(check_command_is_unreachable, "foo; bar; exit; baz"));
    }

    #[test]
    fn prop_checkCommandIsUnreachable2() {
        assert!(emits(
            check_command_is_unreachable,
            "die() { exit; }; foo; bar; die; baz"
        ));
    }

    #[test]
    fn prop_checkCommandIsUnreachable3() {
        assert!(!(emits(check_command_is_unreachable, "foo; bar || exit; baz")));
    }

    #[test]
    fn prop_checkCommandIsUnreachable4() {
        assert!(
            !(emits(
                check_command_is_unreachable,
                "f() { foo; };    # Maybe sourced"
            ))
        );
    }

    #[test]
    fn prop_checkCommandIsUnreachable5() {
        assert!(emits(
            check_command_is_unreachable,
            "f() { foo; }; exit  # Not sourced"
        ));
    }

    #[test]
    fn prop_checkCommandIsUnreachable6() {
        assert!(
            !(emits(
                check_command_is_unreachable,
                "f() { case x in *) : ;;& foo) return;; esac; echo x; }; f"
            ))
        );
    }

    #[test]
    fn prop_checkCommandIsUnreachable7() {
        assert!(emits(
            check_command_is_unreachable,
            "f() { case x in *) return;; foo) return;; esac; echo x; }; f"
        ));
    }

    #[test]
    fn prop_checkCommandIsUnreachable8() {
        assert!(emits(
            check_command_is_unreachable,
            "f() { case x in foo) : ;;& *) return;; esac; echo x; }; f"
        ));
    }

    #[test]
    fn prop_checkCommandIsUnreachable9() {
        assert!(
            !(emits(
                check_command_is_unreachable,
                "f() { case x in *) : ;;& foo) return;; bar) return;; esac; echo x; }; f"
            ))
        );
    }

    #[test]
    fn prop_checkCommandIsUnreachable10() {
        assert!(
            !(emits(
                check_command_is_unreachable,
                "f() { case x in *) : ;& foo) : ;;& bar) return;; esac; echo x; }; f"
            ))
        );
    }

    #[test]
    fn prop_checkCommandIsUnreachable11() {
        assert!(emits(
            check_command_is_unreachable,
            "f() { case x in *) : ;& foo) return;; esac; echo x; }; f"
        ));
    }

    #[test]
    fn prop_checkCommandIsUnreachable12() {
        assert!(
            !(emits(
                check_command_is_unreachable,
                "f() { case x in *) : ;;& foo) return;; *) :;; esac; echo x; }; f"
            ))
        );
    }
}
