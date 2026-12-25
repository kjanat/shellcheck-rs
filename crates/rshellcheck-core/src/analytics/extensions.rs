//! Diagnostics beyond the upstream rule set (SC9001–SC9002).
use crate::analyzer_lib::Out;
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::Scope as StackScope;
use crate::analyzer_lib::StackData;
use crate::analyzer_lib::get_command_name;
use crate::analyzer_lib::lead_type;
use crate::analyzer_lib::token_variable_flow;
use crate::analyzer_lib::warn;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib::get_literal_string;
use crate::ast_lib::get_literal_string_ext;
use crate::ast_lib::oversimplify_concat;
use crate::cfg::get_braced_reference;
use std::collections::HashSet;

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

/// Whether a `kill` only passes the signal on to a shell of the script, as `kill -INT $$` does. A
/// handler sends the signal again with it, after it has reset the trap.
///
/// `$BASHPID` is the shell that has the trap. In a subshell `$$` is the shell that runs the script,
/// so the handler stops that one too. It is no cleanup there either: with EXIT added, bash and dash
/// stop the whole script each time that the subshell ends.
///
/// Only the first `-word` names the signal. After it, or after `--`, bash reads `-12345` as the
/// process group 12345.
fn only_passes_the_signal_on(words: &[Token]) -> bool {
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

/// The part of a handler that stops or removes something.
struct Cleanup {
    /// The variables that name what it cleans up. `None` where they don't tell: for a function
    /// `cleanup`, and for `$!`, `$1`, `$BASHPID` or `$(jobs -p)`.
    variables: Option<Vec<String>>,
}

fn cleanup_of(action: &str) -> Option<Cleanup> {
    let parsed =
        crate::parser::parse_script_with("-", action, true, Some(crate::interface::Shell::Bash));
    let mut cleans_up = false;
    let mut variables = Some(Vec::new());
    parsed.root?.visit_preorder(&mut |t| {
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            return;
        };
        let name = get_command_name(t);
        let cleans = match name.as_deref() {
            Some("rm" | "rmdir") => true,
            Some("cleanup") => {
                variables = None;
                true
            }
            Some("kill") => !only_passes_the_signal_on(words),
            Some("docker" | "podman") => has_engine_verb(words),
            Some(_) => false,
            None => words.first().is_some_and(has_variable) && has_engine_verb(words),
        };
        if !cleans {
            return;
        }
        cleans_up = true;
        for word in words {
            word.visit_preorder(&mut |part| match &*part.inner {
                InnerToken::T_DollarBraced { op, .. } => {
                    let name = get_braced_reference(&oversimplify_concat(op));
                    // `$$` is the same in every subshell, and `$BASHPID` is not.
                    if name == "BASHPID" || !(name == "$" || crate::cfg::is_variable_name(&name)) {
                        variables = None;
                    } else if let Some(known) = &mut variables {
                        known.push(name);
                    }
                }
                InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_) => variables = None,
                _ => {}
            });
        }
    });
    cleans_up.then_some(Cleanup { variables })
}

fn has_variable(word: &Token) -> bool {
    let mut variable = false;
    word.visit_preorder(&mut |part| {
        variable |= matches!(&*part.inner, InnerToken::T_DollarBraced { .. });
    });
    variable
}

/// Whether a container engine with these words stops or removes a container.
fn has_engine_verb(words: &[Token]) -> bool {
    words
        .get(1)
        .and_then(get_literal_string)
        .is_some_and(|verb| matches!(verb.as_str(), "stop" | "rm" | "kill"))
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

/// Whether `signal` is EXIT, by name or by number.
fn is_exit(signal: &str) -> bool {
    matches!(signal, "EXIT" | "0")
}

/// A trap that cleans up at a signal, and at no exit of the scopes that the walk has left.
struct SignalTrap<'a> {
    token: &'a Token,
    cleanup: Cleanup,
}

/// The part of a script that one shell runs, or the body of a function. The walk is collecting it.
#[derive(Default)]
struct TrapScope<'a> {
    is_function: bool,
    traps: Vec<(&'a Token, String, Vec<String>)>,
    /// The tokens still to visit, with the last token first.
    pending: Vec<&'a Token>,
    /// The tokens that its shell runs, with those of the functions defined here.
    visited: Vec<&'a Token>,
    /// The traps of the subshells and functions directly below that an EXIT trap here covers too.
    /// With a function comes whether it counts in `subshell_exits`.
    from_subshells: Vec<SignalTrap<'a>>,
    from_functions: Vec<(bool, Vec<SignalTrap<'a>>)>,
    /// How many subshells and functions directly below have an EXIT trap that cleans up in a
    /// subshell. For a function that is a subshell in it.
    subshell_exits: usize,
}

impl<'a> TrapScope<'a> {
    fn new(root: &'a Token) -> Self {
        let mut pending = Vec::new();
        root.inner.for_each_child(|c| pending.push(c));
        pending.reverse();
        Self {
            is_function: matches!(&*root.inner, InnerToken::T_Function { .. }),
            pending,
            ..Self::default()
        }
    }

    /// The signal traps of a finished scope that no EXIT trap in it covers.
    fn uncovered(&mut self) -> Vec<SignalTrap<'a>> {
        let mut uncovered = std::mem::take(&mut self.from_subshells);
        for (counts, traps) in std::mem::take(&mut self.from_functions) {
            // A function runs in the shell that calls it, and the check does not follow calls. Any
            // subshell outside the function may call it, so an EXIT trap there covers its traps: a
            // missed warning is better than a false one.
            if self.subshell_exits == usize::from(counts) {
                uncovered.extend(traps);
            }
        }
        for (token, action, signals) in &self.traps {
            // RETURN and ERR are no signals: the trap also runs when a function returns or a
            // command fails. Outside a function a RETURN trap only runs in a sourced file, and a
            // subshell of a function does not run it.
            let no_signal = |s: &String| s == "ERR" || (self.is_function && s == "RETURN");
            if !signals.iter().any(|s| is_exit(s) || no_signal(s))
                && signals.iter().any(|s| ends_the_shell(s))
                && let Some(cleanup) = cleanup_of(action)
            {
                uncovered.push(SignalTrap { token, cleanup });
            }
        }
        uncovered
    }

    /// The variables that the shell of this scope sets.
    fn variables(&self, params: &Parameters) -> HashSet<String> {
        let assignments = |token| {
            token_variable_flow(
                &params.parent_map,
                &params.id_map,
                params.has_lastpipe(),
                token,
            )
            .into_iter()
            .filter_map(|event| match event {
                StackData::Assignment(_, _, name, _) => Some(name),
                _ => None,
            })
        };
        self.visited.iter().copied().flat_map(assignments).collect()
    }
}

pub(super) fn check_cleanup_traps(params: &Parameters, root: &Token, out: &mut Out) {
    // The walk reports a nested scope as soon as it finishes collecting it,
    // before the scope around it.
    let mut scopes = vec![TrapScope::new(root)];
    while let Some(scope) = scopes.last_mut() {
        if let Some(token) = scope.pending.pop() {
            // A trap in a subshell cannot establish an EXIT handler in the
            // shell around it. One in a function does so only when the
            // function is called.
            if matches!(&*token.inner, InnerToken::T_Function { .. })
                || runs_in_a_subshell(params, token)
            {
                scopes.push(TrapScope::new(token));
                continue;
            }
            if let Some((action, signals)) = trap(token) {
                scope.traps.push((token, action, signals));
            }
            scope.visited.push(token);
            let first = scope.pending.len();
            token.inner.for_each_child(|c| scope.pending.push(c));
            scope.pending[first..].reverse();
            continue;
        }
        let Some(mut scope) = scopes.pop() else {
            break;
        };
        let cleans_up_at_exit = scope.traps.iter().any(|(_, action, signals)| {
            signals.iter().any(|s| is_exit(s)) && cleanup_of(action).is_some()
        });
        let mut uncovered = if cleans_up_at_exit {
            Vec::new()
        } else {
            scope.uncovered()
        };
        if let Some(outer) = scopes.last_mut() {
            let counts = scope.subshell_exits > 0 || (cleans_up_at_exit && !scope.is_function);
            outer.subshell_exits += usize::from(counts);
            if scope.is_function {
                outer.visited.append(&mut scope.visited);
                outer.from_functions.push((counts, uncovered));
                continue;
            }
            if !uncovered.is_empty() {
                // The shell around a subshell can clean up what the subshell has not named itself,
                // and it still runs its own EXIT trap later. An EXIT trap in the subshell would
                // even be wrong: it removes the file while the shell around it still uses it.
                let own = scope.variables(params);
                let is_known_outside = |trap: &SignalTrap| {
                    let variables = trap.cleanup.variables.as_ref();
                    variables.is_some_and(|names| !names.iter().any(|name| own.contains(name)))
                };
                let (known, unknown) = uncovered.into_iter().partition(is_known_outside);
                outer.from_subshells.extend::<Vec<_>>(known);
                uncovered = unknown;
            }
        }
        for trap in uncovered {
            warn(
                out,
                trap.token.id(),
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

    fn assert_9002(warned: &[&str], silent: &[&str]) {
        let count = |script| codes(script, &[]).iter().filter(|&&c| c == 9002).count();
        for script in warned {
            assert_eq!(count(script), 1, "{script}");
        }
        for script in silent {
            assert_eq!(count(script), 0, "{script}");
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

    /// The shell around a subshell runs its own EXIT trap when the subshell has ended. Bash and
    /// dash remove the file at a normal exit in the second list, where the script names it outside
    /// the subshell. An EXIT trap in the subshell would remove it too early. They leave the file or
    /// the process in the first list, where only the subshell knows it. What a function `cleanup` or `$!`
    /// names is not known, so the subshell needs its own EXIT trap there.
    #[test]
    fn an_exit_trap_covers_what_a_subshell_has_not_named_itself() {
        let exit = "trap 'rm -f \"$tmp\"' EXIT; ";
        let own = [
            "{ trap 'rm -f \"$tmp\"' INT; tmp=$(mktemp); } | cat",
            "true | { read -r tmp; trap 'rm -f \"$tmp\"' INT; }",
            "{ tmp=$(mktemp); trap 'rm -f \"$tmp\"; exit 1' INT; } & wait",
            "(tmp=$(mktemp); trap 'rm -f \"$tmp\"' INT)",
            "cat < <(tmp=$(mktemp); trap 'rm -f \"$tmp\"' INT)",
            "coproc { tmp=$(mktemp); trap 'rm -f \"$tmp\"' INT; }; wait",
            "{ set_name() { tmp=$(mktemp); }; set_name; trap 'rm -f \"$tmp\"' INT; } & wait",
            "{ sleep 9 & child=$!; trap 'kill \"$child\"' TERM; wait; } | cat",
            "{ sleep 9 & trap 'kill $!' TERM; wait; } | cat",
            "{ sleep 9 & trap 'kill $(jobs -p)' TERM; wait; } | cat",
            "{ sleep 9 & trap 'kill -- -$BASHPID' TERM; wait; } | cat",
            "{ tmp=$(mktemp); { trap 'rm -f \"$tmp\"' INT; work; } & wait; } | cat",
            "f() { { tmp=$(mktemp); trap 'rm -f \"$tmp\"' INT; } & wait; }; f",
            "f() { { trap 'cleanup' INT; } & wait; }; f",
            "{ trap 'cleanup' INT; work; } | cat",
        ];
        let known = [
            "{ trap 'rm -f \"$tmp\"' INT; work; } | cat",
            "{ trap 'rm -f \"$tmp\"; trap - INT; kill -INT $$' INT; work; } & wait",
            "(trap 'rm -f \"$tmp\"; exit 1' INT; work)",
            "x=$(trap 'rm -f \"$tmp\"' INT; work)",
            "cat < <(trap 'rm -f \"$tmp\"' INT; work)",
            "coproc { trap 'rm -f \"$tmp\"' INT; work; }; wait",
            "{ { trap 'rm -f \"$tmp\"' INT; work; } | cat; } & wait",
            "{ trap 'rm -f /tmp/lock' INT; work; } | cat",
            "f() { { trap 'rm -f \"$tmp\"' INT; work; } & wait; }; f",
            "(f() { trap 'rm -f \"$tmp\"' INT; }; f; work)",
        ];
        for script in own {
            assert_9002(
                &[&format!("{exit}{script}"), &format!("{script}; {exit}")],
                &[],
            );
        }
        for script in known {
            assert_9002(
                &[script],
                &[&format!("{exit}{script}"), &format!("{script}; {exit}")],
            );
        }
    }

    /// Bash and dash remove the file at a normal exit in the first five, where the subshell with
    /// the EXIT trap calls `f`. They leave it in the sixth, where the shell itself calls `f`. The
    /// check does not follow calls, so it stays silent for all of them. A function that sets an
    /// EXIT trap may never be called, so it covers nothing.
    #[test]
    fn an_exit_trap_in_a_subshell_may_cover_a_function_that_it_calls() {
        assert_9002(
            &[
                "f() { trap 'cleanup' INT; }; { g() { trap 'cleanup' EXIT; }; f; } | cat",
                "f() { trap 'cleanup' INT; }; { f; } | cat",
            ],
            &[
                "f() { trap 'cleanup' INT; work; }; { trap 'cleanup' EXIT; f; } | cat",
                "f() { trap 'cleanup' INT; work; }; { trap 'cleanup' EXIT; f; } & wait",
                "f() { trap 'cleanup' INT; work; }; (trap 'cleanup' EXIT; f)",
                "f() { trap 'cleanup' INT; work; }; g() { f; }; { trap 'cleanup' EXIT; g; } | cat",
                "f() { trap 'cleanup' INT; work; }; g() { { trap 'cleanup' EXIT; f; } | cat; }; g",
                "f() { trap 'cleanup' INT; work; }; { trap 'cleanup' EXIT; } | cat; f",
                "f() { trap 'cleanup' INT; work; }; trap 'cleanup' EXIT; { f; } | cat",
            ],
        );
    }

    /// In a subshell `$$` is the shell that runs the script and `$BASHPID` is the subshell. Bash
    /// stops the script when a handler with `$$` gets the signal, and only the subshell for
    /// `$BASHPID`. With EXIT added to the trap, it does the same at every normal end, so neither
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
}
