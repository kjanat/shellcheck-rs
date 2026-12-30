//! `trap`: when its text expands, which signals it gets, and a cleanup that misses the normal exit.
//!
//! SC2064, SC2172, SC2173, SC9002

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
#[cfg(feature = "conformance")]
use crate::checks::registry::Check;
use crate::facts::cleanup_traps::traps_that_miss_the_exit;
use crate::facts::context::Parameters;
use crate::facts::traps::trap_quote_expansions;
use crate::script::commands::is_flag;
use crate::script::commands::simple_command_words;
use crate::script::commands::word_args;
use crate::script::literals::get_literal_string;
use crate::script::tree::Token;

/// SC9002: a trap that cleans up on a signal, where no trap of that shell cleans up at `EXIT`.
pub fn check_cleanup_traps(params: &Parameters, root: &Token, out: &mut Out) {
    for token in traps_that_miss_the_exit(params, root) {
        warn(
            out,
            token.id(),
            9002,
            "This cleanup trap only handles signals. Consider EXIT to also clean up after errors, end of input, and normal exit.",
        );
    }
}

pub fn check_trap_quotes() -> CommandCheck {
    trap_quotes(false)
}

/// SC2064 for the variables in the actions of all traps: those that can change until the trap runs, or
/// the `stable` ones.
#[cfg(feature = "conformance")]
pub fn variables_in_traps(params: &Parameters, stable: bool, out: &mut Out) {
    let check = trap_quotes(stable);
    params
        .root
        .visit_preorder(&mut |t| check.run(params, t, out));
}

fn trap_quotes(stable: bool) -> CommandCheck {
    CommandCheck::new(Exactly("trap"), move |params, t, out| {
        for (expansion, is_stable) in trap_quote_expansions(params, t) {
            if is_stable == stable {
                warn(
                    out,
                    expansion.id(),
                    2064,
                    "Use single quotes, otherwise this expands now rather than when signalled.",
                );
            }
        }
    })
}

pub fn check_nonportable_signals() -> CommandCheck {
    CommandCheck::new(Exactly("trap"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        let args = word_args(words);
        match args.split_first() {
            Some((first, rest)) if !is_flag(first) => {
                for param in rest {
                    trap_check(param, out);
                }
            }
            _ => {}
        }
    })
}

fn trap_check(param: &Token, out: &mut Out) {
    let Some(str) = get_literal_string(param) else {
        return;
    };
    let id = param.id();
    // checkNumeric
    if !str.is_empty()
        && str.chars().all(|c| c.is_ascii_digit())
        && str != "0"
        && !matches!(str.as_str(), "1" | "2" | "3" | "6" | "9" | "14" | "15")
    {
        warn(
            out,
            id,
            2172,
            "Trapping signals by number is not well defined. Prefer signal names.",
        );
    }
    // checkUntrappable
    let lower = str.to_lowercase();
    if matches!(
        lower.as_str(),
        "kill" | "9" | "sigkill" | "stop" | "sigstop"
    ) {
        err(out, id, 2173, "SIGKILL/SIGSTOP can not be trapped.");
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_nonportable_signals;
    use super::check_trap_quotes;
    use crate::check_script;
    use crate::interface::CheckSpec;
    use crate::test_support::codes_in_bash;
    use crate::test_support::emits;

    #[test]
    fn a_function_covers_the_exit_only_where_a_call_reaches_it() {
        const ARM: &str = "arm() { trap 'rm -f \"$tmp\"' EXIT; }";
        const EMPTY: &str = "arm() { :; }";
        const INT: &str = "trap 'rm -f \"$tmp\"' INT";
        const EXIT: &str = "trap 'rm -f \"$tmp\"' EXIT";
        for (script, expected) in [
            (format!("{ARM}; {EMPTY}; {INT}; arm"), true),
            (format!("{ARM}; {EMPTY}; f() {{ arm; }}; {INT}; f"), true),
            (format!("{ARM}; {INT}; arm"), false),
            (format!("{EMPTY}; {ARM}; {INT}; arm"), false),
            (format!("{ARM}; {INT}; arm; {EMPTY}"), false),
            (format!("{ARM}; {INT}; arm; {EMPTY}; arm"), false),
            (format!("{ARM}; if a; then {EMPTY}; fi; {INT}; arm"), false),
            // A command behind a `return` or an `exit` does not run.
            (format!("arm() {{ return; {EXIT}; }}; {INT}; arm"), true),
            (
                format!("arm() {{ a && return; {EXIT}; }}; {INT}; arm"),
                false,
            ),
            (format!("{ARM}; f() {{ return; arm; }}; {INT}; f"), true),
            (format!("{INT}; exit; {EXIT}"), true),
            (format!("{ARM}; {INT}; exit; arm"), true),
            (format!("{INT}; f() {{ {EXIT}; }}; \"$1\""), true),
            (format!("f() {{ {INT}; {EXIT}; }}; \"$1\""), false),
            // The trap is gone before there is any work.
            (format!("{ARM}; {INT}; arm; trap - EXIT"), true),
            (format!("{INT}; {EXIT}; trap - EXIT"), true),
            (format!("{INT}; {EXIT}; trap 0"), true),
            (format!("{INT}; {EXIT}; trap 'echo a' EXIT"), true),
            (
                format!("arm() {{ {EXIT}; trap '' EXIT; }}; {INT}; arm"),
                true,
            ),
            (format!("{INT}; {EXIT}; trap - INT"), false),
            (format!("{INT}; {EXIT}; make; trap - EXIT"), false),
            (format!("{INT}; {EXIT}; (make); trap - EXIT"), false),
            (format!("{INT}; {EXIT}; a && trap - EXIT"), false),
            (format!("{INT}; {EXIT}; trap - EXIT; {EXIT}"), false),
            // What the EXIT trap calls does nothing any more.
            (
                format!("a() {{ rm \"$tmp\"; }}; b() {{ a; }}; a() {{ :; }}; trap b EXIT; {INT}"),
                true,
            ),
            (
                format!("a() {{ rm \"$tmp\"; }}; b() {{ a; }}; trap b EXIT; {INT}"),
                false,
            ),
        ] {
            assert_eq!(codes_in_bash(&script).contains(&9002), expected, "{script}");
        }
    }

    #[test]
    fn issue_4_expanded_container_cleanup_is_detected_by_default() {
        // kjanat/zed-editor@65953ede7e, script/mitm-proxy.sh:19.
        let script = r#"#!/usr/bin/env bash
    set -euo pipefail
    ENGINE=docker
    CONTAINER_ID=container
    trap "${ENGINE} stop \"$CONTAINER_ID\" 1> /dev/null || true; exit 1" SIGINT
    read
    http_proxy=http://localhost:9876 cargo run
    ${ENGINE} stop "${CONTAINER_ID}" 2>/dev/null || true
    "#;
        assert!(codes_in_bash(script).contains(&9002));
        let covered = script.replace("SIGINT", "EXIT SIGINT");
        assert!(!codes_in_bash(&covered).contains(&9002));
    }

    #[test]
    fn signal_cleanup_needs_exit_coverage_in_the_same_scope() {
        for script in [
            "trap 'docker stop \"$id\"' INT",
            "trap '\"$ENGINE\" stop \"$CONTAINER_ID\"' SIGINT",
            r#"ENGINE=docker; CONTAINER_ID=abc; trap "$ENGINE stop $CONTAINER_ID" SIGINT"#,
            "trap -- 'rm -f \"$tmp\"' 2 15",
            "trap 'cleanup' TERM; f() { trap 'cleanup' EXIT; }",
            "trap 'cleanup' INT; (trap 'cleanup' EXIT)",
            "(trap 'cleanup' INT); trap 'cleanup' EXIT",
            "f() { (trap 'cleanup' INT); }; trap 'cleanup' EXIT",
            "trap 'cleanup' INT; trap 'echo done' EXIT",
        ] {
            assert!(codes_in_bash(script).contains(&9002), "{script}");
        }
        for script in [
            "trap 'docker stop \"$id\"' EXIT INT",
            "trap 'cleanup' 0 2",
            "trap 'cleanup' INT; trap 'cleanup' EXIT",
            "trap 'echo interrupted' INT",
            "trap '' INT",
            "trap - INT",
        ] {
            assert!(!codes_in_bash(script).contains(&9002), "{script}");
        }
        assert!(codes_in_bash("trap 'cleanup' INT").contains(&9002));
        assert!(!codes_in_bash("# shellcheck disable=9002\ntrap 'cleanup' INT").contains(&9002));
    }

    /// ksh93 runs the `rm` in the first trap. dash, mksh and yash refuse the text, and run nothing.
    #[test]
    fn a_trap_with_nothing_to_negate_cleans_up_where_the_shell_takes_it() {
        let warns = |shell: &str| {
            let script = format!("#!/bin/{shell}\ntrap '!; rm -f \"$tmp\"' INT\n");
            let spec = CheckSpec {
                script,
                ..CheckSpec::default()
            };
            let comments = check_script(&spec).comments;
            comments.iter().any(|c| c.comment.code == 9002)
        };
        assert!(warns("bash"));
        assert!(warns("ksh"));
        for shell in ["dash", "mksh", "yash"] {
            assert!(!warns(shell), "{shell}");
        }
    }

    /// Bash removes the file at a normal exit in the first three, when `f` returns in the fourth
    /// and when a command fails in the fifth. The last two handlers send the signal again and
    /// stop nothing.
    #[test]
    fn a_trap_that_is_not_the_only_cleanup_is_left_alone() {
        for script in [
            "trap 'rm -f \"$tmp\"' EXIT; trap 'rm -f \"$tmp\"; trap - INT; kill -INT $$' INT",
            "trap cleanup EXIT; trap 'cleanup; exit 130' INT TERM",
            "trap 'rm -f \"$tmp\"' EXIT; trap 'kill \"$child\"; exit 1' INT TERM",
            "f() { trap 'rm -f \"$tmp\"; trap - RETURN' RETURN INT TERM; }",
            "trap 'rm -f \"$tmp\"' ERR INT",
            "trap 'echo INT >&2; trap - INT; kill -INT $BASHPID' INT",
            "trap 'trap - INT; kill -s INT \"$$\"' INT",
            "trap 'trap - INT; kill -INT -- $$' INT",
        ] {
            assert!(!codes_in_bash(script).contains(&9002), "{script}");
        }
        for script in [
            "trap 'rm -f \"$tmp\"; trap - INT; kill -INT $$' INT",
            "trap 'kill \"$child\"' INT",
            "trap 'kill -- -$$' INT",
            "trap 'kill -INT $$ \"$child\"' INT",
            "trap 'kill 0' INT",
            "trap 'kill -TERM -- -12345 $$' INT",
            "trap 'kill -TERM -12345 $$' INT",
            "trap 'kill -s TERM -12345 $$' INT",
            "trap 'kill -INT $$' EXIT; trap 'rm -f \"$tmp\"' INT",
        ] {
            assert!(codes_in_bash(script).contains(&9002), "{script}");
        }
    }

    /// A function runs in the shell that calls it. Bash and dash remove the file at a normal
    /// exit in the first list, whether `f` is called or not. In the second list the EXIT trap
    /// is only set when `f` is called, so bash leaves the file without the call.
    #[test]
    fn an_exit_trap_around_a_function_covers_the_traps_it_sets() {
        for script in [
            "f() { trap 'rm -f \"$tmp\"; exit 130' INT; }; trap 'rm -f \"$tmp\"' EXIT; f",
            "f() { trap 'cleanup' INT; }; trap 'cleanup' EXIT",
            "trap 'cleanup' EXIT; f() { g() { trap 'cleanup' TERM; }; }",
            "(f() { trap 'cleanup' INT; }; trap 'cleanup' EXIT)",
            // This only shows the trap.
            "trap 'cleanup' INT; trap 'cleanup' EXIT; trap -p EXIT",
        ] {
            assert!(!codes_in_bash(script).contains(&9002), "{script}");
        }
        for script in [
            "trap 'cleanup' TERM; f() { trap 'cleanup' EXIT; }",
            "f() { trap 'cleanup' INT; }; g() { trap 'cleanup' EXIT; }",
            "f() { trap 'cleanup' INT; }",
            "(f() { trap 'cleanup' INT; }); trap 'cleanup' EXIT",
            "trap 'cleanup' INT; trap 'cleanup' EXIT; trap - EXIT",
        ] {
            assert_eq!(
                codes_in_bash(script).iter().filter(|&&c| c == 9002).count(),
                1,
                "{script}"
            );
        }
    }

    /// Bash leaves the file at a normal exit: a RETURN trap outside a function runs when a
    /// sourced file ends, and not when a script does.
    #[test]
    fn a_return_trap_outside_a_function_is_no_cleanup_at_exit() {
        assert!(codes_in_bash("trap 'rm -f \"$tmp\"' RETURN INT TERM").contains(&9002));
        assert!(!codes_in_bash("f() { trap 'rm -f \"$tmp\"' RETURN INT TERM; }").contains(&9002));
    }

    /// Bash leaves the file in the first list: the RETURN trap of a subshell does not run when
    /// that ends, nor when the function around it returns. It removes the file in the second
    /// list, where the shell of a function that returns has the trap. With `lastpipe` that is
    /// so for the last part of a pipeline.
    #[test]
    fn a_return_trap_in_a_subshell_of_a_function_is_no_cleanup_at_exit() {
        for script in [
            "f() { (trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { x=$(trap 'rm -f \"$tmp\"' RETURN INT; echo x); }; f",
            "f() { x=`trap 'rm -f \"$tmp\"' RETURN INT; echo x`; }; f",
            "f() ( trap 'rm -f \"$tmp\"' RETURN INT ); f",
            "f() { trap 'rm -f \"$tmp\"' RETURN INT | cat; }; f",
            "f() { true | trap 'rm -f \"$tmp\"' RETURN INT; }; f",
            "f() { { trap 'rm -f \"$tmp\"' RETURN INT; } |& cat; }; f",
            "f() { echo a | while read -r l; do trap 'rm -f \"$tmp\"' RETURN INT; done; }; f",
            "shopt -s lastpipe; f() { trap 'rm -f \"$tmp\"' RETURN INT | cat; }; f",
            "f() { { trap 'rm -f \"$tmp\"' RETURN INT; } & wait; }; f",
            "f() { cat < <(trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { cat <(trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { true > >(trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { coproc { trap 'rm -f \"$tmp\"' RETURN INT; }; wait; }; f",
        ] {
            assert!(codes_in_bash(script).contains(&9002), "{script}");
        }
        for script in [
            "f() { (g() { trap 'rm -f \"$tmp\"' RETURN INT; }; g); }; f",
            "f() { if true; then { trap 'rm -f \"$tmp\"' RETURN INT; }; fi; }; f",
            "f() { g() { trap 'rm -f \"$tmp\"' RETURN INT; }; true | g; }; f",
            "f() { true | { g() { trap 'rm -f \"$tmp\"' RETURN INT; }; g; }; }; f",
            "shopt -s lastpipe; f() { true | trap 'rm -f \"$tmp\"' RETURN INT; }; f",
        ] {
            assert!(!codes_in_bash(script).contains(&9002), "{script}");
        }
    }

    fn assert_9002(warned: &[&str], silent: &[&str]) {
        let count = |script| codes_in_bash(script).iter().filter(|&&c| c == 9002).count();
        for script in warned {
            assert_eq!(count(script), 1, "{script}");
        }
        for script in silent {
            assert_eq!(count(script), 0, "{script}");
        }
    }

    /// Bash leaves the file at a normal exit in the first list. In the second one the signal traps clean
    /// nothing up, or the last trap may stop the process.
    #[test]
    fn a_kill_that_sends_no_signal_is_no_cleanup() {
        for probe in [
            "kill -0 \"$pid\"",
            "kill -0 $pid",
            "kill -s 0 \"$pid\"",
            "kill -n 0 \"$pid\"",
            "kill -EXIT \"$pid\"",
            "kill -l",
            "command kill -0 \"$pid\"",
        ] {
            assert_9002(
                &[&format!(
                    "trap 'rm -f \"$tmp\"' INT; trap '{probe}' EXIT; work"
                )],
                &[&format!("trap '{probe}' INT; work")],
            );
        }
        assert_9002(
            &["trap 'command kill \"$pid\"' INT"],
            &[
                "trap 'command kill -INT $$' INT",
                "trap 'rm -f \"$tmp\"' INT; trap 'kill -0 \"$pid\" && kill \"$pid\"' EXIT; work",
                "trap 'kill \"$pid\"' INT; trap 'kill -0 -s TERM \"$pid\"' EXIT; work",
                "flags='-s TERM'; trap 'kill \"$pid\"' INT; trap 'kill -0 $flags \"$pid\"' EXIT; work",
            ],
        );
    }

    /// Each of these removes the file at a normal exit in bash, whatever becomes of `end` elsewhere.
    #[test]
    fn a_function_that_cleans_up_counts_wherever_the_script_changes_it() {
        let traps = "end() { rm -f \"$tmp\"; }; trap 'rm -f \"$tmp\"' INT; trap end EXIT";
        for rest in [
            "busybox unset -f end; work",
            "trap 'exit 1' debug; unset -f end",
            "(unset -f end); work",
            "work; exit; end() { :; }",
        ] {
            assert_9002(&[], &[&format!("{traps}; {rest}")]);
        }
    }

    /// With `rm -f "$tmp"` as the cleanup, bash leaves the file at a normal exit in the first list:
    /// the EXIT trap belongs to another shell than the signal trap, and runs when that one ends.
    /// Where both shells run at once, the file only goes when it is there by then. Bash removes it
    /// in the second list. Dash does the same for the shapes that it reads.
    #[test]
    fn an_exit_trap_belongs_to_the_shell_that_sets_it() {
        assert_9002(
            &[
                "trap 'rm -f \"$tmp\"' INT; trap 'rm -f -- \"$tmp\"' EXIT | cat; touch \"$tmp\"",
                "trap 'cleanup' INT; true | trap 'cleanup' EXIT; work",
                "trap 'cleanup' INT; { trap 'cleanup' EXIT; } |& cat; work",
                "trap 'cleanup' INT; trap 'cleanup' EXIT & wait; work",
                "trap 'cleanup' INT; true | trap 'cleanup' EXIT & wait; work",
                "trap 'cleanup' INT; true | while read -r _; do trap 'cleanup' EXIT; done; work",
                "trap 'cleanup' INT; cat < <(trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; true > >(trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; coproc { trap 'cleanup' EXIT; }; wait; work",
                "trap 'cleanup' INT; (trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; x=$(trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; x=`trap 'cleanup' EXIT`; work",
                "{ trap 'cleanup' INT; work; } | { trap 'cleanup' EXIT; }",
                "{ trap 'cleanup' EXIT; } | { trap 'cleanup' INT; work; }",
                "{ trap 'rm -f \"$tmp\"' EXIT; } | { trap 'rm -f \"$tmp\"' INT; work; }",
                "{ trap 'cleanup' EXIT; } & { trap 'cleanup' INT; work; } & wait",
                "{ trap 'cleanup' INT; { trap 'cleanup' EXIT; } | cat; work; } & wait",
                "f() { trap 'cleanup' INT; trap 'cleanup' EXIT | cat; work; }; f",
                "shopt -s lastpipe; trap 'cleanup' INT; trap 'cleanup' EXIT | true; work",
            ],
            &[
                "{ trap 'cleanup' INT; trap 'cleanup' EXIT; work; } | cat",
                "true | { trap 'cleanup' INT; trap 'cleanup' EXIT; work; }",
                "{ trap 'cleanup' INT; trap 'cleanup' EXIT; work; } & wait",
                "cat < <(trap 'cleanup' INT; trap 'cleanup' EXIT; work)",
                "coproc { trap 'cleanup' INT; trap 'cleanup' EXIT; work; }; wait",
                "{ { trap 'cleanup' INT; trap 'cleanup' EXIT; work; } | cat; } & wait",
                "shopt -s lastpipe; trap 'cleanup' INT; true | trap 'cleanup' EXIT; work",
                "shopt -s lastpipe; { trap 'cleanup' INT; true | trap 'cleanup' EXIT; work; } & wait",
            ],
        );
    }

    /// The shell around a pipeline part, a background command, a coprocess, a process substitution
    /// or a function runs its own EXIT trap when it ends. With `rm -f "$tmp"` as the cleanup, bash
    /// and dash remove the file then. So the check looks for an EXIT trap there too. `( )` and
    /// `$( )` need one of their own.
    #[test]
    fn an_exit_trap_covers_the_pipelines_and_background_commands_below_it() {
        for below in [
            "{ trap 'cleanup' INT; work; } | cat",
            "true | { trap 'cleanup' INT; work; }",
            "{ trap 'cleanup' INT; work; } & wait",
            "cat < <(trap 'cleanup' INT; work)",
            "coproc { trap 'cleanup' INT; work; }; wait",
            "{ { trap 'cleanup' INT; work; } | cat; } & wait",
            "f() { { trap 'cleanup' INT; } & wait; }",
            "f() { trap 'cleanup' INT; }; f | cat",
            "{ f() { trap 'cleanup' INT; }; f; } | cat",
        ] {
            assert_9002(
                &[below, &format!("trap 'echo done' EXIT; {below}")],
                &[
                    &format!("{below}; trap 'cleanup' EXIT"),
                    &format!("trap 'rm -f \"$tmp\"' EXIT; {below}"),
                    &format!("(trap 'cleanup' EXIT; {below})"),
                    &format!("g() {{ trap 'cleanup' EXIT; {below}; }}; g"),
                ],
            );
        }
    }

    /// Bash and dash remove the file at a normal exit in the second list, where the function that the
    /// EXIT trap calls does it. They leave it in the first list.
    #[test]
    fn an_exit_trap_may_clean_up_in_a_function_with_any_name() {
        assert_9002(
            &[
                "finish() { echo \"rm $tmp\"; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { kill -INT $$; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { rm -f \"$tmp\"; }; trap 'echo finish' EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { rm -f \"$tmp\"; }; trap finish EXIT | cat; trap 'rm -f \"$tmp\"' INT",
                // This only defines the function that would remove the file.
                "finish() { inner() { rm -f \"$tmp\"; }; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "trap 'finish() { rm -f \"$tmp\"; }' EXIT; trap 'rm -f \"$tmp\"' INT",
            ],
            &[
                "finish() { rm -f \"$tmp\"; }; trap finish EXIT; trap 'rm -f \"$tmp\"; exit 1' INT",
                "on_exit() { status=$?; cleanup; exit $status; }; trap 'on_exit 1' 0; trap 'cleanup' INT",
                "main() { trap finish EXIT; trap 'rm -f \"$tmp\"' INT; work; }; finish() { if [ \"$tmp\" ]; then rm -f \"$tmp\"; fi; }; main",
                "function finish { rm -f \"$tmp\"; }; trap finish EXIT; { trap 'rm -f \"$tmp\"' INT; work; } | cat",
                // The name says nothing in a trap for a signal.
                "finish() { rm -f \"$tmp\"; }; trap finish INT",
            ],
        );
    }

    /// Bash and dash leave the file in the first list, and remove it at a normal end in the second.
    #[test]
    fn an_exit_trap_calls_the_function_that_is_there_at_the_end() {
        const BEFORE: &str = "finish() { rm -f \"$tmp\"; }; trap 'rm -f \"$tmp\"' INT; \
            trap finish EXIT";
        assert_9002(
            &[
                &format!("{BEFORE}; finish() {{ :; }}; work"),
                &format!("{BEFORE}; {{ finish() {{ echo done; }}; }}; work"),
                &format!("{BEFORE}; if [ \"$1\" ]; then exit 1; fi; finish() {{ :; }}; work"),
                "cleanup() { rm \"$tmp\"; }; cleanup() { :; }; trap 'rm \"$tmp\"' INT; trap cleanup EXIT",
            ],
            &[
                &format!("{BEFORE}; work"),
                &format!("{BEFORE}; work; exit; finish() {{ :; }}"),
                &format!("{BEFORE}; work; finish; finish() {{ :; }}"),
                &format!("{BEFORE}; if [ \"$1\" ]; then finish() {{ :; }}; fi; work"),
                &format!("{BEFORE}; keep() {{ finish() {{ :; }}; }}; work"),
                &format!("{BEFORE}; (finish() {{ :; }}); work"),
                &format!("{BEFORE}; finish() {{ :; }}; finish() {{ rm -f \"$tmp\"; }}; work"),
                &format!("{BEFORE}; finish() {{ umount \"$tmp\"; }}; work"),
                &format!("({BEFORE}; work); finish() {{ :; }}"),
            ],
        );
    }

    /// Bash and dash remove the file at a normal end in the second list, and leave it in the first.
    #[test]
    fn a_function_can_set_the_exit_trap_and_another_one_can_clean_up() {
        const INIT: &str = "init() { trap 'rm -f \"$tmp\"' EXIT; }";
        const ON_INT: &str = "trap 'rm -f \"$tmp\"; exit 1' INT";
        assert_9002(
            &[
                &format!("{INIT}; {ON_INT}; work"),
                &format!("{INIT}; (init); {ON_INT}; work"),
                &format!("{INIT}; init | cat; {ON_INT}; work"),
                &format!("init() (trap 'rm -f \"$tmp\"' EXIT); init; {ON_INT}; work"),
                &format!("init() {{ trap 'echo done' EXIT; }}; init; {ON_INT}; work"),
            ],
            &[
                &format!("{INIT}; init; {ON_INT}; work"),
                &format!("{ON_INT}; {INIT}; init; work"),
                &format!("main() {{ init; {ON_INT}; work; }}; {INIT}; main"),
                &format!("{INIT}; start() {{ init; }}; start; {ON_INT}; work"),
                &format!("{INIT}; (init; {ON_INT}; work)"),
                &format!(
                    "remove() {{ rm -f \"$tmp\"; }}; finish() {{ remove; }}; trap finish EXIT; {ON_INT}"
                ),
            ],
        );
    }

    /// The last part of a pipeline runs in a child above `shopt -s lastpipe`, and with `set -m`.
    #[test]
    fn an_exit_trap_at_the_end_of_a_pipeline_needs_lastpipe_to_work_there() {
        const TRAPS: &str = "trap 'rm -f \"$1\"' INT; : | trap 'rm -f \"$1\"' EXIT; touch \"$1\"";
        assert_9002(
            &[
                &format!("{TRAPS}; shopt -s lastpipe"),
                &format!("shopt -s lastpipe; set -m; {TRAPS}"),
            ],
            &[&format!("shopt -s lastpipe; {TRAPS}")],
        );
    }

    /// In a subshell `$$` is the shell that runs the script and `$BASHPID` is the subshell. Bash
    /// stops the script when a handler with `kill -TERM $$` gets the signal, and only the subshell
    /// for `$BASHPID`. With EXIT added to the trap, it does the same at every normal end. Neither
    /// handler is a cleanup that misses EXIT.
    #[test]
    fn a_handler_that_passes_the_signal_on_is_no_cleanup_in_a_subshell() {
        for target in ["$$", "$BASHPID"] {
            for action in [
                format!("trap 'kill -TERM {target}' INT"),
                format!("trap 'trap - INT; kill -INT {target}' INT"),
            ] {
                assert_9002(
                    &[],
                    &[
                        &format!("{action}; work"),
                        &format!("({action}; work)"),
                        &format!("x=$({action}; work)"),
                        &format!("{{ {action}; work; }} | cat"),
                        &format!("true | {{ {action}; work; }}"),
                        &format!("{{ {action}; work; }} & wait"),
                        &format!("cat < <({action}; work)"),
                        &format!("coproc {{ {action}; work; }}; wait"),
                        &format!("shopt -s lastpipe; true | {{ {action}; work; }}"),
                    ],
                );
            }
            assert_9002(
                &[&format!(
                    "(trap 'rm -f \"$tmp\"; trap - INT; kill -INT {target}' INT; work)"
                )],
                &[],
            );
        }
    }

    #[test]
    fn stable_trap_values_need_no_delayed_expansion_advice() {
        for script in [
            r#"value=old; trap "echo $value" EXIT"#,
            r#"if true; then ENGINE=docker; else ENGINE=podman; fi
    CONTAINER_ID="$($ENGINE run image)"
    trap "${ENGINE} stop \"$CONTAINER_ID\"; exit 1" INT
    read
    cargo run
    $ENGINE stop "$CONTAINER_ID""#,
        ] {
            assert!(!emits(check_trap_quotes(), script), "{script}");
        }
        for script in [
            r#"value=old; trap "echo $value" EXIT; value=new"#,
            r#"value=old; trap "echo $value" EXIT; value=new sleep 1"#,
            r#"value=old; trap "echo $value" EXIT; eval "$code""#,
            r#"value=old; trap "echo $value" EXIT; source config"#,
            r#"value=old; trap "echo $value" EXIT; read value"#,
            r#"value=old; trap "echo $value" EXIT; printf -v value new"#,
            r#"value=old; trap "echo $value" EXIT; fn() { value=new; }; fn"#,
            r#"f() { local value=old; trap "echo $value" EXIT; }; f"#,
            r#"for value in a b; do trap "echo $value" EXIT; done"#,
            r#"RANDOM=1; trap "echo $RANDOM" EXIT"#,
            r#"value=old; trap "value=new; echo $value" EXIT"#,
            r#"value=old; trap "echo $value" EXIT; $unknown"#,
            r#"cmd='read -r'; value=old; trap "echo $value" EXIT; $cmd value"#,
            r#"IFS=a; cmd=aread; value=old; trap "echo $value" EXIT; $cmd value"#,
            r#"value=old; trap "echo $value" EXIT; mapfile value"#,
            r#"PWD=/tmp; trap "echo $PWD" EXIT; cd /"#,
            r#"value=old; trap "echo $value; echo \${value:=new}" EXIT"#,
            r#"value=old; trap "echo $(date) $value" EXIT"#,
        ] {
            assert!(emits(check_trap_quotes(), script), "{script}");
        }
    }

    #[test]
    fn prop_checkTrapQuotes1() {
        assert!(emits(check_trap_quotes(), "trap \"echo $num\" INT"));
    }

    #[test]
    fn prop_checkTrapQuotes1a() {
        assert!(emits(check_trap_quotes(), "trap \"echo `ls`\" INT"));
    }

    #[test]
    fn prop_checkTrapQuotes2() {
        assert!(!emits(check_trap_quotes(), "trap 'echo $num' INT"));
    }

    #[test]
    fn prop_checkTrapQuotes3() {
        assert!(emits(
            check_trap_quotes(),
            "trap \"echo $((1+num))\" EXIT DEBUG"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes4() {
        assert!(!emits(
            check_trap_quotes(),
            "readonly num; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes5() {
        assert!(!emits(
            check_trap_quotes(),
            "num=1; readonly num; trap \"echo ${num}\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes6() {
        assert!(!emits(
            check_trap_quotes(),
            "declare -r num=1; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes7() {
        assert!(!emits(
            check_trap_quotes(),
            "typeset -r num=1; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes8() {
        assert!(emits(
            check_trap_quotes(),
            "trap \"echo $num\" INT; readonly num"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes9() {
        assert!(emits(
            check_trap_quotes(),
            "declare num=1; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes10() {
        assert!(!emits(
            check_trap_quotes(),
            "f() { readonly num=1; }; f; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes11() {
        assert!(emits(
            check_trap_quotes(),
            "readonly num; f() { local num; trap \"echo $num\" ERR; }"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes12() {
        assert!(!emits(
            check_trap_quotes(),
            "f() { local -r num; trap \"echo $num\" ERR; }"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes13() {
        assert!(emits(
            check_trap_quotes(),
            "readonly num; trap \"echo $num $other\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes14() {
        assert!(emits(
            check_trap_quotes(),
            "[ \"$1\" ] && readonly num; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes15() {
        assert!(!emits(
            check_trap_quotes(),
            "if [ \"$1\" ]; then readonly num=1; else readonly num=2; fi; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes16() {
        assert!(emits(
            check_trap_quotes(),
            "f() { readonly num=1; }; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes17() {
        assert!(emits(
            check_trap_quotes(),
            "readonly -f num; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes18() {
        assert!(!emits(
            check_trap_quotes(),
            "builtin readonly num; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes19() {
        assert!(emits(
            check_trap_quotes(),
            "f() { local -r num; }; f; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes20() {
        assert!(!emits(
            check_trap_quotes(),
            "f() { declare -gr num; }; f; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkNonportableSignals1() {
        assert!(emits(check_nonportable_signals(), "trap f 8"));
    }

    #[test]
    fn prop_checkNonportableSignals2() {
        assert!(!emits(check_nonportable_signals(), "trap f 0"));
    }

    #[test]
    fn prop_checkNonportableSignals3() {
        assert!(!emits(check_nonportable_signals(), "trap f 14"));
    }

    #[test]
    fn prop_checkNonportableSignals4() {
        assert!(emits(check_nonportable_signals(), "trap f SIGKILL"));
    }

    #[test]
    fn prop_checkNonportableSignals5() {
        assert!(emits(check_nonportable_signals(), "trap f 9"));
    }

    #[test]
    fn prop_checkNonportableSignals6() {
        assert!(emits(check_nonportable_signals(), "trap f stop"));
    }

    #[test]
    fn prop_checkNonportableSignals7() {
        assert!(!emits(check_nonportable_signals(), "trap 'stop' int"));
    }
}
