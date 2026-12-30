//! Which SC2164 at the end of a function the port may leave out.

use crate::CommentKey;
use crate::deviations::classes::FUNCTION_TAIL_CD;
use crate::deviations::sanctioned;
use crate::deviations::testing::key;

/// Whether this class alone explains the difference.
fn function_tail_cd(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
) -> bool {
    let classes = sanctioned(script, filename, shell, port, oracle, None);
    !classes.is_empty() && classes.iter().all(|class| class.id == FUNCTION_TAIL_CD.id)
}

#[test]
fn only_proven_function_tail_cd_differences_are_sanctioned() {
    for script in [
        "f() { if true; then cd /missing; echo continued; fi; }",
        "f() { for x in a b; do cd /missing; done; }",
        "f() { select x in a b; do cd /missing; done; }",
        "f() { cd /missing | cat; }",
        "function f{1|cd !()'t'|o;}",
        "f() { ! cd /missing; }",
        "r(){!cd;}",
        "!/zsh\nf(){!cd;}",
        "!/zsh\nfunction f{cd |o;}",
        "!/zsh\nf(){coproc select x in `` do cd<'';done }",
        "r(){coproc N select x in `` do cd<'';done;}",
        "f() { echo $(cd /missing); }",
        "f() { x=$(cd /missing; pwd); }",
        "f() { local x=$(cd /missing); }",
        "f() { x=$(cd /missing) true; }",
        "f() { x=$(cd /missing) >$(echo /dev/null); }",
        "f() { x=$(cd /missing) <<<\"$(true)\"; }",
        "f() { coproc { cd /missing; }; }",
        "f() { cd /missing & }",
        "f() { case x in x) cd /missing; echo continued;; esac; }",
        "f() { if true; then cd /missing; echo continued; fi; return; }",
        "f() { if true; then cd /missing; echo continued; fi; exit; }",
        "f() { if true; then cd /missing; echo continued; fi; return $?; }",
        "f() { for x in a b; do cd /missing; done; exit $?; }",
        "f() {\n\t(\n\t  cd\t/missing\n\t  echo continued\n\t)\n}",
    ] {
        let port = crate::port_keys(script, "-", Some("bash")).expect("port");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 2164).cloned().collect();
        assert!(
            function_tail_cd(script, "-", Some("bash"), &port, &oracle),
            "{script}"
        );
        let mut unrelated = oracle.clone();
        unrelated.push(key(9999));
        assert!(!function_tail_cd(
            script,
            "-",
            Some("bash"),
            &port,
            &unrelated
        ));
        let mut shifted = port;
        shifted
            .iter_mut()
            .filter(|k| k.code == 2164)
            .for_each(|k| k.column += 1);
        assert!(!function_tail_cd(
            script,
            "-",
            Some("bash"),
            &shifted,
            &oracle
        ));
    }
    for script in [
        "f() { printf x | cd /missing; }",
        "cd /missing; echo continued",
        "f() { cd /missing; echo continued; }",
        "f() { if true; then cd /missing; echo continued; fi; return 0; }",
        "f() { if true; then cd /missing; echo continued; fi; return > out; }",
        "f() { if true; then cd /missing; echo continued; fi; echo x; return; }",
    ] {
        let port = crate::port_keys(script, "-", Some("bash")).expect("port");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 2164).cloned().collect();
        assert!(
            !function_tail_cd(script, "-", Some("bash"), &port, &oracle),
            "{script}"
        );
    }
}

/// Bash and dash return the status of the `cd` from `f` in the first script of each pair. The
/// second one loses it, and gives the same SC2164 at the same place.
#[test]
fn a_cd_whose_status_an_assignment_returns_is_not_sanctioned() {
    for (returned, lost) in [
        ("f() { x=$(cd /missing); }", "f() { : $(cd /missing); }"),
        ("f() { x=`cd /missing`; }", "f() { : `cd /missing`; }"),
        (
            "f() { x=\"$(cd /missing)\"; }",
            "f() { : \"$(cd /missing)\"; }",
        ),
        (
            "f() { a[0]=$(cd /missing); }",
            "f() { : abc$(cd /missing); }",
        ),
        ("f() { a=($(cd /missing)); }", "f() { : b$(cd /missing) ; }"),
        (
            "f() { x=${y:-$(cd /missing)}; }",
            "f() { : ${y:-$(cd /missing)}; }",
        ),
        (
            "f() { x=$(cd /missing) y=<(true); }",
            "f() { : $(cd /missing) y=<(true); }",
        ),
        (
            "f() { x=$(cd \"$(printf /missing)\"); }",
            "f() { : $(cd \"$(printf /missing)\"); }",
        ),
    ] {
        let port = crate::port_keys(lost, "-", Some("bash")).expect("port");
        assert!(port.iter().any(|k| k.code == 2164), "{lost}: {port:?}");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 2164).cloned().collect();
        assert!(function_tail_cd(lost, "-", Some("bash"), &port, &oracle));
        assert!(
            !function_tail_cd(returned, "-", Some("bash"), &port, &oracle),
            "{returned}"
        );
    }
    // `f` returns 0 in mksh.
    let array = "f() { a=($(cd /missing)); }";
    let port = crate::port_keys(array, "-", Some("mksh")).expect("port");
    let oracle: Vec<_> = port.iter().filter(|k| k.code != 2164).cloned().collect();
    assert_ne!(port, oracle);
    assert!(function_tail_cd(array, "-", Some("mksh"), &port, &oracle));
}

/// Bash and dash return the status of the `cd` from `f` in the first script of each pair,
/// and ShellCheck gives SC2164 for it. The second script loses the status, and gives the
/// port the same SC2164 at the same place.
#[test]
fn only_a_cd_that_ends_a_subshell_function_may_lack_its_warning() {
    let with_the_warning_of = |script: &str, twin: &str| {
        let port = crate::port_keys(script, "-", Some("bash")).expect("port");
        assert!(port.iter().all(|k| k.code != 2164), "{script}: {port:?}");
        let twin = crate::port_keys(twin, "-", Some("bash")).expect("port");
        let mut oracle = port.clone();
        oracle.extend(twin.into_iter().filter(|k| k.code == 2164));
        assert_eq!(oracle.len(), port.len() + 1, "{script}");
        (port, oracle)
    };
    for (script, twin) in [
        ("f() ( cd /missing )", "f() ( cd /missing; a)"),
        ("f() ( pushd /missing )", "f() ( pushd /missing; a)"),
        ("f() ( true; cd /missing )", "f() ( true; cd /missing; a)"),
        ("f() ( { cd /missing; } )", "f() ( { cd /missing; a; } )"),
        ("f() ( (cd /missing) )", "f() ( (cd /missing; a) )"),
        (
            "f() ( if true; then cd /missing; fi )",
            "f() ( if true; then cd /missing; a; fi )",
        ),
        (
            "f() ( true && cd /missing )",
            "f() ( true && cd /missing; a)",
        ),
        (
            "f() ( false || cd /missing )",
            "f() ( false || cd /missing; a)",
        ),
        ("f() ( x=$(cd /missing) )", "f() ( x=$(cd /missing; a) )"),
        ("f() ( x=`cd /missing` )", "f() ( x=`cd /missing; a` )"),
        (
            "f() ( cd /missing >/dev/null )",
            "f() ( cd /missing >/dev/null; a)",
        ),
        (
            "f() ( cd /missing ) >/dev/null",
            "f() ( cd /missing; a) >/dev/null",
        ),
        (
            "f() ( case x in x) cd /missing;; esac )",
            "f() ( case x in x) cd /missing; a;; esac )",
        ),
    ] {
        let (port, oracle) = with_the_warning_of(script, twin);
        assert!(
            function_tail_cd(script, "-", Some("bash"), &port, &oracle),
            "{script}"
        );
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert!(
            !function_tail_cd(script, "-", Some("bash"), &unrelated, &oracle),
            "{script}"
        );
        let mut shifted = oracle;
        shifted
            .iter_mut()
            .filter(|k| k.code == 2164)
            .for_each(|k| k.column += 1);
        assert!(
            !function_tail_cd(script, "-", Some("bash"), &port, &shifted),
            "{script}"
        );
    }
    // ShellCheck knows a body in braces.
    for (script, twin) in [
        ("f() { cd /missing; }", "f() { cd /missing; a; }"),
        ("f() { ( cd /missing ); }", "f() { ( cd /missing; a); }"),
    ] {
        let (port, oracle) = with_the_warning_of(script, twin);
        assert!(
            !function_tail_cd(script, "-", Some("bash"), &port, &oracle),
            "{script}"
        );
    }
}

/// Bash and ksh93 return 0 from `f`, dash and busybox 2. `sh` is bash or dash.
#[test]
fn a_redirection_that_runs_a_command_takes_the_status_only_where_a_run_showed_it() {
    let script = "f() { x=$(cd /missing) >$(echo /dev/null); }";
    let port = crate::port_keys(script, "-", Some("bash")).expect("port");
    assert!(port.iter().any(|k| k.code == 2164), "{port:?}");
    let oracle: Vec<_> = port.iter().filter(|k| k.code != 2164).cloned().collect();
    for shell in ["bash", "ksh", "yash"] {
        assert!(
            function_tail_cd(script, "-", Some(shell), &port, &oracle),
            "{shell}"
        );
    }
    for shell in [
        "dash", "busybox", "mksh", "oksh", "loksh", "zsh", "posh", "sh", "osh",
    ] {
        assert!(
            !function_tail_cd(script, "-", Some(shell), &port, &oracle),
            "{shell}"
        );
        let own = crate::port_keys(script, "-", Some(shell)).expect("port");
        assert!(own.iter().all(|k| k.code != 2164), "{shell}: {own:?}");
    }
}

/// Every bash returns the failure of the `cd` for `>(...)`, and only the ones up to 4.4 do
/// for `<(...)`. Ksh93 returns 0 for both.
#[test]
fn a_process_substitution_in_a_redirection_takes_the_status_only_in_ksh() {
    for script in [
        "f() { x=$(cd /missing) 2> >(cat >&2); }",
        "f() { x=$(cd /missing) < <(true); }",
    ] {
        let port = crate::port_keys(script, "-", Some("ksh")).expect("port");
        assert!(port.iter().any(|k| k.code == 2164), "{script}: {port:?}");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 2164).cloned().collect();
        for (shell, accepted) in [("ksh", true), ("bash", false), ("sh", false)] {
            assert_eq!(
                function_tail_cd(script, "-", Some(shell), &port, &oracle),
                accepted,
                "{shell}: {script}"
            );
        }
    }
    for (script, accepted) in [
        ("f() ( x=$(cd /missing) 2> >(cat >&2) )", true),
        ("f() ( x=$(cd /missing) < <(true) )", false),
    ] {
        let oracle = crate::port_keys(script, "-", Some("ksh")).expect("port");
        assert!(
            oracle.iter().any(|k| k.code == 2164),
            "{script}: {oracle:?}"
        );
        let port: Vec<_> = oracle.iter().filter(|k| k.code != 2164).cloned().collect();
        assert_eq!(
            function_tail_cd(script, "-", Some("bash"), &port, &oracle),
            accepted,
            "{script}"
        );
    }
}

/// ShellCheck warns for a subshell as the body. Dash returns the status of the `cd` here and
/// bash returns 0. `sh` is either of them.
#[test]
fn a_subshell_body_may_lack_the_warning_only_where_a_run_showed_the_status() {
    let script = "f() ( x=$(cd /missing) >$(echo /dev/null) )";
    let oracle = crate::port_keys(script, "-", Some("bash")).expect("port");
    assert!(oracle.iter().any(|k| k.code == 2164), "{oracle:?}");
    let port: Vec<_> = oracle.iter().filter(|k| k.code != 2164).cloned().collect();
    for (shell, accepted) in [("dash", true), ("bash", false), ("sh", false)] {
        assert_eq!(
            function_tail_cd(script, "-", Some(shell), &port, &oracle),
            accepted,
            "{shell}"
        );
    }
}
