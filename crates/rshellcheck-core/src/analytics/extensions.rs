//! Diagnostics beyond the upstream rule set (SC9001–SC9002).
use crate::analyzer_lib::Out;
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::Scope as StackScope;
use crate::analyzer_lib::get_command_name;
use crate::analyzer_lib::lead_type;
use crate::analyzer_lib::warn;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib::get_literal_string;
use crate::ast_lib::get_literal_string_ext;

/// Exactly one insertion, deletion, substitution, or adjacent transposition.
/// Directory separators must stay intact: compare components, not path bytes.
fn one_typo(a: &str, b: &str) -> bool {
    let a: Vec<_> = a.chars().collect();
    let b: Vec<_> = b.chars().collect();
    if a == b || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let first = a
        .iter()
        .zip(&b)
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| a.len().min(b.len()));
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Less => a[first..] == b[first + 1..],
        std::cmp::Ordering::Greater => a[first + 1..] == b[first..],
        std::cmp::Ordering::Equal => {
            a[first + 1..] == b[first + 1..]
                || (first + 1 < a.len()
                    && a[first] == b[first + 1]
                    && a[first + 1] == b[first]
                    && a[first + 2..] == b[first + 2..])
        }
    }
}

fn interpreter_suggestion(path: &str) -> Option<String> {
    const DIRECTORIES: &[&str] = &[
        "/bin",
        "/sbin",
        "/usr/bin",
        "/usr/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
    ];
    const INTERPRETERS: &[&str] = &["env", "sh", "bash", "dash", "ksh", "zsh", "ash", "busybox"];
    if !path.starts_with('/') {
        return None;
    }
    let (directory, interpreter) = path.rsplit_once('/')?;
    // A custom interpreter or an exact standard directory gives no evidence
    // of a directory typo. Never probe the checking machine's filesystem.
    if !INTERPRETERS.contains(&interpreter) || DIRECTORIES.contains(&directory) {
        return None;
    }
    let components: Vec<_> = directory.split('/').collect();
    let mut candidates = DIRECTORIES.iter().filter(|candidate| {
        let expected: Vec<_> = candidate.split('/').collect();
        if components.len() != expected.len() {
            return false;
        }
        let differences: Vec<_> = components
            .iter()
            .zip(expected)
            .filter(|(a, b)| **a != *b)
            .collect();
        differences.len() == 1 && one_typo(differences[0].0, differences[0].1)
    });
    let candidate = candidates.next()?;
    // Do not choose arbitrarily when more than one standard location is near.
    if candidates.next().is_some() {
        return None;
    }
    Some(format!("{candidate}/{interpreter}"))
}

pub(super) fn check_interpreter_path(_params: &Parameters, root: &Token, out: &mut Out) {
    root.visit_preorder(&mut |token| {
        let InnerToken::T_Script { shebang, .. } = &*token.inner else { return };
        let Some(text) = get_literal_string(shebang) else { return };
        let Some(path) = text.split_whitespace().next() else { return };
        if let Some(suggestion) = interpreter_suggestion(path) {
            warn(out, shebang.id(), 9001, &format!(
                "Possible interpreter-path typo: did you mean {suggestion}? Keep this path if it is intentional."
            ));
        }
    });
}

// Retain simple parameter identities when a double-quoted action expands at
// trap registration. Unknown substitutions remain unknown, never executable.
fn trap_action(token: &Token) -> Option<String> {
    get_literal_string_ext(token, &|part| {
        let InnerToken::T_DollarBraced { op, .. } = part else {
            return None;
        };
        let name = get_literal_string(op)?;
        crate::cfg::is_variable_name(&name).then(|| format!("${{{name}}}"))
    })
}

fn trap(token: &Token) -> Option<(String, Vec<String>)> {
    let InnerToken::T_SimpleCommand { words, .. } = &*token.inner else {
        return None;
    };
    if get_command_name(token).as_deref() != Some("trap") {
        return None;
    }
    let mut args = words.iter().skip(1);
    let mut action = trap_action(args.next()?)?;
    if action == "--" {
        action = trap_action(args.next()?)?;
    }
    if action.is_empty() || action == "-" {
        return None;
    }
    let signals: Option<Vec<_>> = args.map(get_literal_string).collect();
    Some((action, signals?))
}

/// Whether a `kill` names only the shell that runs it, as `kill -INT $$` does. A handler sends
/// itself the signal again with it, after it has reset the trap. It stops nothing else.
///
/// Only the first `-word` names the signal. After it, or after `--`, bash reads `-12345` as the
/// process group 12345.
fn only_signals_the_shell(words: &[Token]) -> bool {
    let mut targets = 0;
    let mut signal = false;
    let mut operands = false;
    let mut args = words.iter().skip(1);
    while let Some(arg) = args.next() {
        let text = get_literal_string_ext(arg, &|part| {
            let InnerToken::T_DollarBraced { op, .. } = part else {
                return None;
            };
            Some(format!("${{{}}}", get_literal_string(op)?))
        });
        match text.as_deref() {
            Some("${$}" | "${BASHPID}") => {
                targets += 1;
                operands = true;
            }
            _ if operands => return false,
            Some("--") => operands = true,
            // The signal follows as a word of its own.
            Some("-s" | "-n") => {
                args.next();
                signal = true;
            }
            Some(flag) if !signal && flag.starts_with('-') && !flag.contains('$') => signal = true,
            _ => return false,
        }
    }
    targets > 0
}

fn cleans_up(action: &str) -> bool {
    let parsed =
        crate::parser::parse_script_with("-", action, true, Some(crate::interface::Shell::Bash));
    let Some(root) = parsed.root else {
        return false;
    };
    let mut cleanup = false;
    root.visit_preorder(&mut |t| {
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            return;
        };
        let name = get_command_name(t);
        cleanup |= matches!(name.as_deref(), Some("rm" | "rmdir" | "cleanup"));
        cleanup |= name.as_deref() == Some("kill") && !only_signals_the_shell(words);
        let engine = matches!(name.as_deref(), Some("docker" | "podman"))
            || (name.is_none()
                && words.first().is_some_and(|word| {
                    let mut variable = false;
                    word.visit_preorder(&mut |part| {
                        variable |= matches!(&*part.inner, InnerToken::T_DollarBraced { .. });
                    });
                    variable
                }));
        cleanup |= engine
            && words
                .get(1)
                .and_then(get_literal_string)
                .is_some_and(|verb| matches!(verb.as_str(), "stop" | "rm" | "kill"));
    });
    cleanup
}

/// Whether a subshell runs what `token` holds: a part of a pipeline, a background command, a
/// coprocess, a process substitution, `( )` or `$( )`. With `shopt -s lastpipe` the last part of a
/// pipeline runs in the shell itself.
fn runs_in_a_subshell(params: &Parameters, token: &Token) -> bool {
    matches!(&*token.inner, InnerToken::T_ProcSub { .. })
        || matches!(
            lead_type(|| params.parent(token), params.has_lastpipe(), token),
            StackScope::SubshellScope(_)
        )
}

/// Whether `signal` is INT, TERM or HUP, by name or by number.
fn ends_the_shell(signal: &str) -> bool {
    matches!(
        signal,
        "INT" | "SIGINT" | "2" | "TERM" | "SIGTERM" | "15" | "HUP" | "SIGHUP" | "1"
    )
}

pub(super) fn check_cleanup_traps(params: &Parameters, root: &Token, out: &mut Out) {
    struct Trap<'a> {
        token: &'a Token,
        action: String,
        signals: Vec<String>,
        /// Whether a subshell sets it, and not the shell of the scope.
        in_subshell: bool,
    }
    /// An execution scope that the walk is collecting. It holds the traps found
    /// so far and the tokens still to visit, with the last token first. A token
    /// comes with whether a subshell inside the scope runs it.
    struct Scope<'a> {
        traps: Vec<Trap<'a>>,
        pending: Vec<(&'a Token, bool)>,
        /// A function runs in the shell that calls it, so an EXIT trap of the scope around it
        /// covers a signal trap that the function sets.
        is_function: bool,
        /// The signal traps of functions defined here that found no cleanup at exit there.
        from_functions: Vec<&'a Token>,
    }
    impl<'a> Scope<'a> {
        fn new(root: &'a Token) -> Self {
            let mut pending = Vec::new();
            root.inner.for_each_child(|c| pending.push((c, false)));
            pending.reverse();
            Self {
                traps: Vec::new(),
                pending,
                is_function: matches!(&*root.inner, InnerToken::T_Function { .. }),
                from_functions: Vec::new(),
            }
        }
    }
    // The walk reports a nested scope as soon as it finishes collecting it,
    // before the scope around it.
    let mut scopes = vec![Scope::new(root)];
    while let Some(scope) = scopes.last_mut() {
        if let Some((token, in_subshell)) = scope.pending.pop() {
            // A trap in a subshell or a substitution cannot establish an EXIT
            // handler in the enclosing execution scope. One in a function does
            // so only when the function is called.
            if matches!(
                &*token.inner,
                InnerToken::T_Function { .. }
                    | InnerToken::T_Subshell(_)
                    | InnerToken::T_DollarExpansion(_)
                    | InnerToken::T_Backticked(_)
            ) {
                scopes.push(Scope::new(token));
                continue;
            }
            if let Some((action, signals)) = trap(token) {
                scope.traps.push(Trap {
                    token,
                    action,
                    signals,
                    in_subshell,
                });
            }
            let in_subshell = in_subshell || runs_in_a_subshell(params, token);
            let first = scope.pending.len();
            token
                .inner
                .for_each_child(|c| scope.pending.push((c, in_subshell)));
            scope.pending[first..].reverse();
            continue;
        }
        let Some(Scope {
            traps,
            is_function,
            from_functions,
            ..
        }) = scopes.pop()
        else {
            break;
        };
        let exit = |s: &String| matches!(s.as_str(), "EXIT" | "0");
        // Whether a trap of this scope cleans up at exit. Parsed once, and only when asked.
        let cleans_up_at_exit = std::cell::LazyCell::new(|| {
            traps
                .iter()
                .any(|trap| trap.signals.iter().any(exit) && cleans_up(&trap.action))
        });
        let mut uncovered = from_functions;
        for trap in &traps {
            // RETURN and ERR are no signals: the trap also runs when a function returns or a
            // command fails. Outside a function a RETURN trap only runs in a sourced file, and
            // a function does not run the RETURN trap that a subshell in it sets.
            let returns = is_function && !trap.in_subshell;
            let no_signal = |s: &String| exit(s) || s == "ERR" || (returns && s == "RETURN");
            let signals = &trap.signals;
            if signals.iter().any(no_signal) || !signals.iter().any(|s| ends_the_shell(s)) {
                continue;
            }
            if cleans_up(&trap.action) {
                uncovered.push(trap.token);
            }
        }
        if uncovered.is_empty() || *cleans_up_at_exit {
            continue;
        }
        if is_function && let Some(outer) = scopes.last_mut() {
            outer.from_functions.extend(uncovered);
            continue;
        }
        for token in uncovered {
            warn(
                out,
                token.id(),
                9002,
                "This cleanup trap only handles signals. Consider EXIT to also clean up after errors, end of input, and normal exit.",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::check_script;
    use crate::interface::CheckSpec;
    fn codes(script: &str, enable: &[&str]) -> Vec<i64> {
        check_script(&CheckSpec {
            filename: "test.bash".into(),
            script: script.into(),
            optional_checks: enable.iter().map(|s| (*s).into()).collect(),
            ..CheckSpec::default()
        })
        .comments
        .into_iter()
        .map(|c| c.comment.code)
        .collect()
    }
    #[test]
    fn directory_typos_use_spelling_distance() {
        for (bad, expected) in [
            ("/use/bin/bash", "/usr/bin/bash"),
            ("/usr/bni/env", "/usr/bin/env"),
            ("/usrr/bin/sh", "/usr/bin/sh"),
            ("/ur/bin/dash", "/usr/bin/dash"),
            ("/usr/locla/bin/bash", "/usr/local/bin/bash"),
            ("/usr/local/bim/ksh", "/usr/local/bin/ksh"),
        ] {
            assert_eq!(
                super::interpreter_suggestion(bad).as_deref(),
                Some(expected),
                "{bad}"
            );
        }
        for valid in [
            "/opt/company/bin/bash",
            "/nix/store/abc/bin/bash",
            "/usr/bin/bash",
            "/usr/local/bin/bash",
            "/usr/custom/bash",
            "x/bin/bash",
            "usr/bin/bash",
            "/use/bin/company-shell",
        ] {
            assert_eq!(super::interpreter_suggestion(valid), None, "{valid}");
        }
        assert!(super::one_typo("bni", "bin"));
        assert!(!super::one_typo("bin", "bin"));
        assert!(!super::one_typo("company", "bin"));
    }

    #[test]
    fn interpreter_typo_is_default_and_preserves_custom_paths() {
        assert!(!codes("\n#!'/bin/sh", &[]).contains(&9001));
        let bad = "#!/use/bin/env bash\necho ok";
        assert!(codes(bad, &[]).contains(&9001));
        assert!(
            !codes(
                "#!/use/bin/env bash\n# shellcheck disable=9001\necho ok",
                &[]
            )
            .contains(&9001)
        );
        for path in [
            "/usr/bin/env bash",
            "/opt/custom/bash",
            "/use/bin/custom-shell",
            "/nix/store/custom/bin/bash",
        ] {
            assert!(!codes(&format!("#!{path}\necho ok"), &[]).contains(&9001));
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
        assert!(codes(script, &[]).contains(&9002));
        let covered = script.replace("SIGINT", "EXIT SIGINT");
        assert!(!codes(&covered, &[]).contains(&9002));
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
            assert!(codes(script, &[]).contains(&9002), "{script}");
        }
        for script in [
            "trap 'docker stop \"$id\"' EXIT INT",
            "trap 'cleanup' 0 2",
            "trap 'cleanup' INT; trap 'cleanup' EXIT",
            "trap 'echo interrupted' INT",
            "trap '' INT",
            "trap - INT",
        ] {
            assert!(!codes(script, &[]).contains(&9002), "{script}");
        }
        assert!(codes("trap 'cleanup' INT", &[]).contains(&9002));
        assert!(!codes("# shellcheck disable=9002\ntrap 'cleanup' INT", &[]).contains(&9002));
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
            assert!(!codes(script, &[]).contains(&9002), "{script}");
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
            assert!(codes(script, &[]).contains(&9002), "{script}");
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
        ] {
            assert!(!codes(script, &[]).contains(&9002), "{script}");
        }
        for script in [
            "trap 'cleanup' TERM; f() { trap 'cleanup' EXIT; }",
            "f() { trap 'cleanup' INT; }; g() { trap 'cleanup' EXIT; }",
            "f() { trap 'cleanup' INT; }",
            "(f() { trap 'cleanup' INT; }); trap 'cleanup' EXIT",
        ] {
            assert_eq!(
                codes(script, &[]).iter().filter(|&&c| c == 9002).count(),
                1,
                "{script}"
            );
        }
    }

    /// Bash leaves the file at a normal exit: a RETURN trap outside a function runs when a
    /// sourced file ends, and not when a script does.
    #[test]
    fn a_return_trap_outside_a_function_is_no_cleanup_at_exit() {
        assert!(codes("trap 'rm -f \"$tmp\"' RETURN INT TERM", &[]).contains(&9002));
        assert!(!codes("f() { trap 'rm -f \"$tmp\"' RETURN INT TERM; }", &[]).contains(&9002));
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
            assert!(codes(script, &[]).contains(&9002), "{script}");
        }
        for script in [
            "f() { (g() { trap 'rm -f \"$tmp\"' RETURN INT; }; g); }; f",
            "f() { if true; then { trap 'rm -f \"$tmp\"' RETURN INT; }; fi; }; f",
            "f() { g() { trap 'rm -f \"$tmp\"' RETURN INT; }; true | g; }; f",
            "f() { true | { g() { trap 'rm -f \"$tmp\"' RETURN INT; }; g; }; }; f",
            "shopt -s lastpipe; f() { true | trap 'rm -f \"$tmp\"' RETURN INT; }; f",
        ] {
            assert!(!codes(script, &[]).contains(&9002), "{script}");
        }
    }
}
