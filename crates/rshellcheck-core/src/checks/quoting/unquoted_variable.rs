//! `$x` without quotes.
//!
//! SC2086, SC2223, SC2248

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::info;
use crate::checks::finding::info_with_fix;
use crate::checks::finding::replace_end;
use crate::checks::finding::replace_start;
use crate::checks::finding::style_with_fix;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::control_flow::CFVariableProp;
use crate::facts::data_flow::SpaceStatus;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::expansions::is_counting_reference;
use crate::facts::expansions::is_quoted_alternative_reference;
use crate::facts::places::is_param_to;
use crate::facts::places::used_as_command_name;
use crate::facts::words::is_quote_free;
use crate::script::literals::is_array_expansion;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::known_variables::is_special_variable_without_spaces;

/// SC2086 for an expansion that the shell can split.
pub fn check_spacefulness_cfg(params: &Parameters, token: &Token, out: &mut Out) {
    check_spacefulness_cfg_impl(true, params, token, out);
}

/// `checkVerboseSpacefulnessCfg = checkSpacefulnessCfg' False` (optional:
/// `quote-safe-variables`): the same analysis, reporting the variables that are
/// merely *currently* free of metacharacters as well.
pub fn check_verbose_spacefulness_cfg(params: &Parameters, token: &Token, out: &mut Out) {
    check_spacefulness_cfg_impl(false, params, token, out);
}

pub fn check_spacefulness_cfg_impl(
    dirty_pass: bool,
    params: &Parameters,
    token: &Token,
    out: &mut Out,
) {
    let (id, op) = match &*token.inner {
        InnerToken::T_DollarBraced { op, .. } => (token.id(), op),
        _ => return,
    };

    let braced_string = oversimplify_concat(op);
    let name = get_braced_reference(params.dialect, &braced_string);

    let needs_quoting = !is_array_expansion(token)
        && !is_counting_reference(token)
        && !is_quote_free(params, token)
        && !is_quoted_alternative_reference(params.dialect, token)
        && !used_as_command_name(params, token);

    if !needs_quoting {
        return;
    }

    let is_clean = compute_is_clean(params, id, &name);
    // dirtyPass == not isClean  (dirtyPass is always true here)
    if dirty_pass == is_clean {
        return;
    }

    if is_special_variable_without_spaces(&name) || quotes_may_conflict_with_sc2281(params, token) {
        return;
    }

    if dirty_pass {
        if is_default_assignment(params, &braced_string, token) {
            info(
                out,
                token.id(),
                2223,
                "This default assignment may cause DoS due to globbing. Quote it.",
            );
        } else {
            let fix = add_double_quotes_around(params, token);
            info_with_fix(
                out,
                id,
                2086,
                "Double quote to prevent globbing and word splitting.",
                fix,
            );
        }
    } else {
        // Verbose pass (optional check `quote-safe-variables`): SC2248.
        let fix = add_double_quotes_around(params, token);
        style_with_fix(
            out,
            id,
            2248,
            "Prefer double quoting even when variables don't contain special characters.",
            fix,
        );
    }
}

fn compute_is_clean(params: &Parameters, id: Id, name: &str) -> bool {
    (|| {
        let cfga = params.cfg_analysis.as_ref()?;
        let state = cfga.get_incoming_state(id)?;
        // isCleanState
        let all_integer = state
            .variable_properties(name)?
            .iter()
            .all(|s| s.contains(&CFVariableProp::CFVPInteger));
        let clean = state.space_status(name)? == SpaceStatus::SpaceStatusClean;
        Some(all_integer || clean)
    })()
    .unwrap_or(false)
}

fn is_default_assignment(params: &Parameters, braced_string: &str, token: &Token) -> bool {
    let modifier = get_braced_modifier(params.dialect, braced_string);
    (modifier.starts_with('=') || modifier.starts_with(":=")) && is_param_to(params, ":", token)
}

fn add_double_quotes_around(params: &Parameters, token: &Token) -> crate::interface::Fix {
    fix_with(vec![
        replace_start(params, token.id(), 0, "\""),
        replace_end(params, token.id(), 0, "\""),
    ])
}

/// `quotesMayConflictWithSC2281`.
pub fn quotes_may_conflict_with_sc2281(params: &Parameters, t: &Token) -> bool {
    let path = get_path(params, t);
    if path.len() < 3 {
        return false;
    }
    // path[1] must be a T_NormalWord (me : T_Literal "=..." : _) with me == t.
    let normalword = &path[1];
    let (parts, parent_id) = match &*normalword.inner {
        InnerToken::T_NormalWord(parts) => (parts, normalword.id()),
        _ => return false,
    };
    if parts.len() < 2 {
        return false;
    }
    let me_ok = parts[0].id() == t.id();
    let lit_ok = matches!(&*parts[1].inner, InnerToken::T_Literal(s) if s.starts_with('='));
    if !(me_ok && lit_ok) {
        return false;
    }
    // path[2] is T_SimpleCommand whose first word == normalword.
    match &*path[2].inner {
        InnerToken::T_SimpleCommand { words, .. } => {
            words.first().map(crate::script::tree::Token::id) == Some(parent_id)
        }
        _ => false,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_spacefulness_cfg;
    use crate::test_support::emits;

    #[test]
    fn prop_checkSpacefulnessCfg1() {
        assert!(emits(check_spacefulness_cfg, "a='cow moo'; echo $a"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg2() {
        assert!(!(emits(check_spacefulness_cfg, "a='cow moo'; [[ $a ]]")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg3() {
        assert!(!(emits(check_spacefulness_cfg, "a='cow*.mp3'; echo \"$a\"")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg4() {
        assert!(emits(
            check_spacefulness_cfg,
            "for f in *.mp3; do echo $f; done"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg4a() {
        assert!(!(emits(check_spacefulness_cfg, "foo=3; foo=$(echo $foo)")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg5() {
        assert!(emits(
            check_spacefulness_cfg,
            "a='*'; b=$a; c=lol${b//foo/bar}; echo $c"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg6() {
        assert!(emits(check_spacefulness_cfg, "a=foo$(lol); echo $a"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg7() {
        assert!(emits(check_spacefulness_cfg, "a=foo\\ bar; rm $a"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg8() {
        assert!(!(emits(check_spacefulness_cfg, "a=foo\\ bar; a=foo; rm $a")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg10() {
        assert!(emits(check_spacefulness_cfg, "rm $1"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg11() {
        assert!(emits(check_spacefulness_cfg, "rm ${10//foo/bar}"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg12() {
        assert!(!(emits(check_spacefulness_cfg, "(( $1 + 3 ))")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg13() {
        assert!(!(emits(check_spacefulness_cfg, "if [[ $2 -gt 14 ]]; then true; fi")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg14() {
        assert!(!(emits(check_spacefulness_cfg, "foo=$3 env")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg15() {
        assert!(!(emits(check_spacefulness_cfg, "local foo=$1")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg16() {
        assert!(!(emits(check_spacefulness_cfg, "declare foo=$1")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg17() {
        assert!(emits(check_spacefulness_cfg, "echo foo=$1"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg18() {
        assert!(!(emits(check_spacefulness_cfg, "$1 --flags")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg19() {
        assert!(emits(check_spacefulness_cfg, "echo $PWD"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg20() {
        assert!(!(emits(check_spacefulness_cfg, "n+='foo bar'")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg21() {
        assert!(!(emits(check_spacefulness_cfg, "select foo in $bar; do true; done")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg22() {
        assert!(!(emits(check_spacefulness_cfg, "echo $\"$1\"")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg23() {
        assert!(!(emits(check_spacefulness_cfg, "a=(1); echo ${a[@]}")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg24() {
        assert!(emits(check_spacefulness_cfg, "a='a    b'; cat <<< $a"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg25() {
        assert!(emits(check_spacefulness_cfg, "a='s/[0-9]//g'; sed $a"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg26() {
        assert!(emits(check_spacefulness_cfg, "a='foo bar'; echo {1,2,$a}"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg27() {
        assert!(!(emits(check_spacefulness_cfg, "echo ${a:+'foo'}")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg28() {
        assert!(!(emits(check_spacefulness_cfg, "exec {n}>&1; echo $n")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg29() {
        assert!(!(emits(check_spacefulness_cfg, "n=$(stuff); exec {n}>&-;")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg30() {
        assert!(emits(
            check_spacefulness_cfg,
            "file='foo bar'; echo foo > $file;"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg31() {
        assert!(!(emits(check_spacefulness_cfg, "echo \"`echo \\\"$1\\\"`\"")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg32() {
        assert!(!(emits(check_spacefulness_cfg, "var=$1; [ -v var ]")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg33() {
        assert!(emits(
            check_spacefulness_cfg,
            "for file; do echo $file; done"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg34() {
        assert!(emits(check_spacefulness_cfg, "declare foo$n=$1"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg35() {
        assert!(!(emits(check_spacefulness_cfg, "echo ${1+\"$1\"}")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg36() {
        assert!(!(emits(check_spacefulness_cfg, "arg=$#; echo $arg")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg37() {
        assert!(
            !(emits(
                check_spacefulness_cfg,
                "@test 'status' {\n [ $status -eq 0 ]\n}"
            ))
        );
    }

    #[test]
    fn prop_checkSpacefulnessCfg38() {
        assert!(emits(check_spacefulness_cfg, "a=; echo $a"));
    }

    #[test]
    fn prop_checkSpacefulnessCfg39() {
        assert!(!(emits(check_spacefulness_cfg, "a=''\"\"''; b=x$a; echo $b")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg40() {
        assert!(!(emits(check_spacefulness_cfg, "a=$((x+1)); echo $a")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg41() {
        assert!(!(emits(check_spacefulness_cfg, "exec $1 --flags")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg42() {
        assert!(!(emits(check_spacefulness_cfg, "run $1 --flags")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg43() {
        assert!(!(emits(check_spacefulness_cfg, "$foo=42")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg44() {
        assert!(emits(
            check_spacefulness_cfg,
            "#!/bin/sh\nexport var=$value"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg45() {
        assert!(!(emits(check_spacefulness_cfg, "wait -zzx -p foo; echo $foo")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg46() {
        assert!(!(emits(check_spacefulness_cfg, "x=0; (( x += 1 )); echo $x")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg47() {
        assert!(!(emits(check_spacefulness_cfg, "x=0; (( x-- )); echo $x")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg48() {
        assert!(!(emits(check_spacefulness_cfg, "x=0; (( ++x )); echo $x")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg49() {
        assert!(!(emits(check_spacefulness_cfg, "for i in 1 2 3; do echo $i; done")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg50() {
        assert!(emits(
            check_spacefulness_cfg,
            "for i in 1 2 *; do echo $i; done"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg51() {
        assert!(emits(
            check_spacefulness_cfg,
            "x='foo bar'; x && x=1; echo $x"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg52() {
        assert!(
            !(emits(
                check_spacefulness_cfg,
                "x=1; if f; then x='foo bar'; exit; fi; echo $x"
            ))
        );
    }

    #[test]
    fn prop_checkSpacefulnessCfg53() {
        assert!(
            !(emits(
                check_spacefulness_cfg,
                "s=1; f() { local s='a b'; }; f; echo $s"
            ))
        );
    }

    #[test]
    fn prop_checkSpacefulnessCfg54() {
        assert!(!(emits(check_spacefulness_cfg, "s='a b'; f() { s=1; }; f; echo $s")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg55() {
        assert!(emits(
            check_spacefulness_cfg,
            "s='a b'; x && f() { s=1; }; f; echo $s"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg56() {
        assert!(!(emits(check_spacefulness_cfg, "s=1; cat <(s='a b'); echo $s")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg57() {
        assert!(!(emits(check_spacefulness_cfg, "declare -i s=0; s=$(f); echo $s")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg58() {
        assert!(emits(
            check_spacefulness_cfg,
            "f() { declare -i s; }; f; s=$(var); echo $s"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg59() {
        assert!(
            !(emits(
                check_spacefulness_cfg,
                "f() { declare -gi s; }; f; s=$(var); echo $s"
            ))
        );
    }

    #[test]
    fn prop_checkSpacefulnessCfg60() {
        assert!(emits(
            check_spacefulness_cfg,
            "declare -i s; declare +i s; s=$(foo); echo $s"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg61() {
        assert!(emits(
            check_spacefulness_cfg,
            "declare -x X; y=foo$X; echo $y;"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg62() {
        assert!(
            !(emits(
                check_spacefulness_cfg,
                "f() { declare -x X; y=foo$X; echo $y; }"
            ))
        );
    }

    #[test]
    fn prop_checkSpacefulnessCfg63() {
        assert!(emits(
            check_spacefulness_cfg,
            "f && declare -i s; s='x + y'; echo $s"
        ));
    }

    #[test]
    fn prop_checkSpacefulnessCfg64() {
        assert!(
            !(emits(
                check_spacefulness_cfg,
                "declare -i s; s='x + y'; x=$s; echo $x"
            ))
        );
    }

    #[test]
    fn prop_checkSpacefulnessCfg65() {
        assert!(!(emits(check_spacefulness_cfg, "f() { s=$?; echo $s; }; f")));
    }

    #[test]
    fn prop_checkSpacefulnessCfg66() {
        assert!(!(emits(check_spacefulness_cfg, "f() { s=$?; echo $s; }")));
    }
}
