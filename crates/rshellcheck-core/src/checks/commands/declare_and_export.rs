//! `declare`, `export`, `local`, `readonly` and `typeset`.
//!
//! SC2155, SC2163, SC2168, SC2290, SC2316, SC2318

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::command_effects::makes_local;
use crate::facts::context::get_path;
use crate::facts::expansions::get_single_unmodified_braced_string;
use crate::script::commands::arguments;
use crate::script::commands::get_command_name;
use crate::script::commands::get_command_token_or_this;
use crate::script::commands::has_flag;
use crate::script::commands::head_id;
use crate::script::literals::get_leading_unquoted_string;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_trailing_unquoted_literal;
use crate::script::literals::get_unquoted_literal;
use crate::script::literals::get_word_parts;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;
use crate::shells::known_commands::declaring_commands;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

pub fn check_exported_expansions() -> CommandCheck {
    CommandCheck::new(Exactly("export"), |params, te, out| {
        for arg in arguments(te) {
            if let Some(name) = get_single_unmodified_braced_string(params.dialect, arg) {
                warn(
                    out,
                    arg.id(),
                    2163,
                    &format!(
                        "This does not export '{name}'. Remove $/${{}} for that, or use ${{var?}} to quiet."
                    ),
                );
            }
        }
    })
}

pub fn check_local_scope() -> CommandCheck {
    CommandCheck::new(Exactly("local"), |params, te, out| {
        if !params.dialect.has(Feature::LocalOnlyInAFunction) {
            return;
        }
        let path = get_path(params, te);
        if !path.iter().any(is_function_like) {
            err(
                out,
                get_command_token_or_this(te).id(),
                2168,
                "'local' is only valid in functions.",
            );
        }
    })
}

/// `map checkArgComparison ("alias" : declaringCommands)`.
pub fn check_arg_comparison(cmd: &'static str) -> CommandCheck {
    CommandCheck::new(Exactly(cmd), move |_params, te, out| {
        for arg in arguments(te) {
            if let Some(s) = get_leading_unquoted_string(arg) {
                if s.starts_with('=') {
                    err(out, head_id(arg), 2290, "Remove spaces around = to assign.");
                } else if s.starts_with("+=") {
                    err(
                        out,
                        head_id(arg),
                        2290,
                        "Remove spaces around += to append.",
                    );
                }
            }
            // 'let' is parsed as a sequence of arithmetic expansions, so we want the additional warning for "x=".
            if cmd == "let"
                && let Some(token) = get_trailing_unquoted_literal(arg)
                && get_literal_string(token).is_some_and(|s| s.ends_with('='))
            {
                err(out, token.id(), 2290, "Remove spaces around = to assign.");
            }
        }
    })
}

pub fn check_masked_returns(cmd: &'static str) -> CommandCheck {
    CommandCheck::new(Exactly(cmd), move |params, te, out| {
        // Don't warn about local variables declared readonly.
        if has_flag(te, "r") && makes_local(params, te) {
            return;
        }

        for a in arguments(te) {
            if let InnerToken::T_Assignment { value, .. } = &*a.inner
                && get_word_parts(value).iter().any(|x| masked_has_return(x))
            {
                warn(
                    out,
                    a.id(),
                    2155,
                    "Declare and assign separately to avoid masking return values.",
                );
            }
        }
    })
}

/// `map checkMultipleDeclaring declaringCommands`.
pub fn check_multiple_declaring(cmd: &'static str) -> CommandCheck {
    CommandCheck::new(Exactly(cmd), move |_params, te, out| {
        let Some(cmd) = get_command_name(te) else {
            return;
        };
        for arg in arguments(te) {
            let Some(lit) = get_unquoted_literal(arg) else {
                continue;
            };
            if declaring_commands().any(|command| command == lit) {
                err(
                    out,
                    get_command_token_or_this(arg).id(),
                    2316,
                    &format!(
                        "This applies {cmd} to the variable named {lit}, which is probably not what you want. Use a separate command or the appropriate `declare` options instead."
                    ),
                );
            }
        }
    })
}

/// `map checkBackreferencingDeclaration declaringCommands`: an argument of a
/// declaring command that reads a variable assigned earlier in the same command,
/// where that assignment has not taken effect yet.
pub fn check_backreferencing_declaration(cmd: &'static str) -> CommandCheck {
    CommandCheck::new(Exactly(cmd), move |params, te, out| {
        let Some(cfga) = params.cfg_analysis.as_ref() else {
            return;
        };
        let Some(cmd) = get_command_name(te) else {
            return;
        };
        // foldM_ (perArg cfga) M.empty (arguments t)
        let mut left_args: BTreeMap<String, Id> = BTreeMap::new();
        for arg in arguments(te) {
            match &*arg.inner {
                InnerToken::T_Assignment {
                    var,
                    indices,
                    value,
                    ..
                } => {
                    let mut l: Vec<&Token> = vec![value];
                    l.extend(indices.iter());
                    backref_warn(cfga, &left_args, &l, &cmd, out);
                    left_args.insert(var.clone(), arg.id());
                }
                _ => backref_warn(cfga, &left_args, &[arg], &cmd, out),
            }
        }
    })
}

/// `isFunctionLike`.
fn is_function_like(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_Function { .. }
            | InnerToken::T_AnonymousFunction { .. }
            | InnerToken::T_BatsTest { .. }
    )
}

fn masked_has_return(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_Backticked(_)
            | InnerToken::T_DollarExpansion(_)
            | InnerToken::T_DollarBraceCommandExpansion { .. }
    )
}

/// `warnIfBackreferencing cfga backrefs l`.
fn backref_warn(
    cfga: &crate::facts::data_flow::CFGAnalysis,
    backrefs: &BTreeMap<String, Id>,
    list: &[&Token],
    cmd: &str,
    out: &mut Out,
) {
    // No earlier assignment can be referenced by this argument. In particular,
    // avoid expanding CFG node sets for flags and the first declaration.
    if backrefs.is_empty() {
        return;
    }
    // findReferences: every CFReadVariable effect on the CFG nodes of `list`.
    let mut nodes: BTreeSet<crate::facts::control_flow::Node> = BTreeSet::new();
    for t in list {
        if let Some(ns) = cfga.token_to_nodes.get(&t.id()) {
            nodes.extend(ns.iter().copied());
        }
    }
    let mut references: BTreeMap<String, Id> = BTreeMap::new();
    for n in nodes {
        if let Some(crate::facts::control_flow::CFNode::CFApplyEffects(effects)) = cfga.graph.lab(n)
        {
            for e in effects {
                if let crate::facts::control_flow::CFEffect::CFReadVariable(name) = &e.value {
                    references.insert(name.clone(), e.id);
                }
            }
        }
    }
    // M.intersection backrefs references: keys of both, values from backrefs.
    for (name, id) in backrefs {
        if references.contains_key(name) {
            warn(
                out,
                *id,
                2318,
                &format!(
                    "This assignment is used again in this '{cmd}', but won't have taken effect. Use two '{cmd}'s."
                ),
            );
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_arg_comparison;
    use super::check_backreferencing_declaration;
    use super::check_exported_expansions;
    use super::check_local_scope;
    use super::check_masked_returns;
    use super::check_multiple_declaring;
    use crate::test_support::emits;

    #[test]
    fn prop_checkExportedExpansions1() {
        assert!(emits(check_exported_expansions(), "export $foo"));
    }

    #[test]
    fn prop_checkExportedExpansions2() {
        assert!(emits(check_exported_expansions(), "export \"$foo\""));
    }

    #[test]
    fn prop_checkExportedExpansions3() {
        assert!(!emits(check_exported_expansions(), "export foo"));
    }

    #[test]
    fn prop_checkExportedExpansions4() {
        assert!(!emits(check_exported_expansions(), "export ${foo?}"));
    }

    #[test]
    fn prop_checkLocalScope1() {
        assert!(emits(check_local_scope(), "local foo=3"));
    }

    #[test]
    fn prop_checkLocalScope2() {
        assert!(!emits(check_local_scope(), "f() { local foo=3; }"));
    }

    #[test]
    fn prop_checkMaskedReturns1() {
        assert!(emits(
            check_masked_returns("local"),
            "f() { local a=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns2() {
        assert!(emits(check_masked_returns("declare"), "declare a=$(false)"));
    }

    #[test]
    fn prop_checkMaskedReturns3() {
        assert!(emits(
            check_masked_returns("declare"),
            "declare a=\"`false`\""
        ));
    }

    #[test]
    fn prop_checkMaskedReturns4() {
        assert!(emits(
            check_masked_returns("readonly"),
            "readonly a=$(false)"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns5() {
        assert!(emits(
            check_masked_returns("readonly"),
            "readonly a=\"`false`\""
        ));
    }

    #[test]
    fn prop_checkMaskedReturns6() {
        assert!(!emits(
            check_masked_returns("declare"),
            "declare a; a=$(false)"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns7() {
        assert!(!emits(
            check_masked_returns("local"),
            "f() { local -r a=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns8() {
        assert!(!emits(
            check_masked_returns("readonly"),
            "a=$(false); readonly a"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns9() {
        assert!(emits(
            check_masked_returns("typeset"),
            "#!/bin/ksh\n f() { typeset -r x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns10() {
        assert!(!emits(
            check_masked_returns("typeset"),
            "#!/bin/ksh\n function f { typeset -r x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns11() {
        assert!(!emits(
            check_masked_returns("typeset"),
            "#!/bin/bash\n f() { typeset -r x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns12() {
        assert!(emits(
            check_masked_returns("typeset"),
            "typeset -r x=$(false);"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns13() {
        assert!(emits(
            check_masked_returns("typeset"),
            "f() { typeset -g x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns14() {
        assert!(emits(
            check_masked_returns("declare"),
            "declare x=${ false; }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns15() {
        assert!(emits(
            check_masked_returns("declare"),
            "f() { declare x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkArgComparison1() {
        assert!(emits(check_arg_comparison("declare"), "declare a = b"));
    }

    #[test]
    fn prop_checkArgComparison2() {
        assert!(emits(check_arg_comparison("declare"), "declare a =b"));
    }

    #[test]
    fn prop_checkArgComparison3() {
        assert!(!emits(check_arg_comparison("declare"), "declare a=b"));
    }

    #[test]
    fn prop_checkArgComparison4() {
        assert!(emits(check_arg_comparison("export"), "export a +=b"));
    }

    #[test]
    fn prop_checkArgComparison7() {
        assert!(!emits(check_arg_comparison("declare"), "declare -a +i foo"));
    }

    #[test]
    fn prop_checkArgComparison8() {
        assert!(emits(check_arg_comparison("let"), "let x = 0"));
    }

    #[test]
    fn prop_checkArgComparison9() {
        assert!(emits(check_arg_comparison("alias"), "alias x =0"));
    }

    #[test]
    fn prop_checkMultipleDeclaring1() {
        assert!(emits(
            check_multiple_declaring("local"),
            "q() { local readonly var=1; }"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring2() {
        assert!(!emits(
            check_multiple_declaring("local"),
            "q() { local var=1; }"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring3() {
        assert!(emits(
            check_multiple_declaring("readonly"),
            "readonly local foo=5"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring4() {
        assert!(emits(
            check_multiple_declaring("export"),
            "export readonly foo=5"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring5() {
        assert!(!emits(
            check_multiple_declaring("local"),
            "f() { local -r foo=5; }"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring6() {
        assert!(!emits(
            check_multiple_declaring("declare"),
            "declare -rx foo=5"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring7() {
        assert!(!emits(
            check_multiple_declaring("readonly"),
            "readonly 'local' foo=5"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration1() {
        assert!(emits(
            check_backreferencing_declaration("declare"),
            "declare x=1 y=foo$x"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration2() {
        assert!(emits(
            check_backreferencing_declaration("readonly"),
            "readonly x=1 y=$((1+x))"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration3() {
        assert!(emits(
            check_backreferencing_declaration("local"),
            "local x=1 y=$(echo $x)"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration4() {
        assert!(emits(
            check_backreferencing_declaration("local"),
            "local x=1 y[$x]=z"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration5() {
        assert!(emits(
            check_backreferencing_declaration("declare"),
            "declare x=var $x=1"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration6() {
        assert!(emits(
            check_backreferencing_declaration("declare"),
            "declare x=var $x=1"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration7() {
        assert!(emits(
            check_backreferencing_declaration("declare"),
            "declare x=var $k=$x"
        ));
    }
}
