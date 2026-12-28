//! A function given to `sudo`, `xargs` or another program that can't run it.
//!
//! SC2032, SC2033

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::commands::get_command_name;
use crate::script::commands::get_command_token_or_this;
use crate::script::commands::is_unqualified_command;
use crate::script::commands::names_of_aliases;
use crate::script::literals::basename;
use crate::script::literals::get_unquoted_literal;
use crate::script::literals::only_literal_string;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::known_commands::FIND_ACTIONS_WITH_A_COMMAND;
use std::collections::HashMap;

pub fn check_functions_used_externally(params: &Parameters, root: &Token, out: &mut Out) {
    let functions_aliases = functions_and_aliases(root);

    let pattern_context = |id: Id| -> String {
        match params.token_positions.get(&id) {
            Some((start, _)) => format!(" on line {}.", start.line),
            None => ".".to_string(),
        }
    };

    root.visit_preorder(&mut |t| {
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            return;
        };
        let Some(name_str) = get_command_name(t) else {
            return;
        };
        let cmd_token = get_command_token_or_this(t);
        let name = basename(&name_str);
        let args = skip_over(cmd_token, words);
        let arg_strings: Vec<(String, Token)> =
            args.iter().map(|x| (only_literal_string(x), x.clone())).collect();
        let candidates = get_potential_commands(&name, &arg_strings);
        let cmd_id = cmd_token.id();
        for (_, arg) in candidates {
            if let Some(literal_arg) = get_unquoted_literal(arg)
                && let Some(&definition_id) = functions_aliases.get(&literal_arg) {
                    warn(
                        out,
                        arg.id(),
                        2033,
                        "Shell functions can't be passed to external commands. Use separate script or sh -c.",
                    );
                    info(
                        out,
                        definition_id,
                        2032,
                        &format!("This function can't be invoked via {}{}", name, pattern_context(cmd_id)),
                    );
                }
        }
    });
}

/// `functions t` + `aliases t`, unioned left-biased (functions win).
fn functions_and_aliases(root: &Token) -> HashMap<String, Id> {
    // functions: Map.fromList over the preorder list; last-in-list wins, i.e.
    // the FIRST function encountered in preorder is retained (the list is built
    // by prepending). We reproduce "first encountered wins".
    let mut functions: HashMap<String, Id> = HashMap::new();
    let mut aliases: HashMap<String, Id> = HashMap::new();
    root.visit_preorder(&mut |t| match &*t.inner {
        InnerToken::T_Function { name, .. } => {
            functions.entry(name.clone()).or_insert_with(|| t.id());
        }
        InnerToken::T_SimpleCommand { words, .. }
            if !words.is_empty() && is_unqualified_command(t, "alias") =>
        {
            for (name, arg) in names_of_aliases(&words[1..]) {
                aliases.entry(name).or_insert_with(|| arg.id());
            }
        }
        _ => {}
    });
    // Map.union functions aliases  (left-biased: functions override aliases)
    let mut combined = aliases;
    for (k, v) in functions {
        combined.insert(k, v);
    }
    combined
}

/// `skipOver t list` = drop everything up to and including the token `t`.
fn skip_over(tok: &Token, list: &[Token]) -> Vec<Token> {
    list.iter()
        .position(|c| c.id() == tok.id())
        .map_or_else(Vec::new, |i| list[i + 1..].to_vec())
}

/// `getPotentialCommands name argAndString`.
fn get_potential_commands<'a>(
    name: &str,
    arg_and_string: &'a [(String, Token)],
) -> Vec<&'a (String, Token)> {
    let is_flag = |x: &(String, Token)| x.0.starts_with('-');
    let drop_flags = |list: &'a [(String, Token)]| -> &'a [(String, Token)] {
        let i = list.iter().take_while(|x| is_flag(x)).count();
        &list[i..]
    };
    let first_non_flag =
        || -> Vec<&'a (String, Token)> { drop_flags(arg_and_string).iter().take(1).collect() };
    match name {
        "chroot" | "screen" | "sudo" | "doas" | "run0" | "xargs" | "tmux" => first_non_flag(),
        "timeout" | "ssh" => drop_flags(arg_and_string).iter().skip(1).take(1).collect(),
        "find" => {
            let i = arg_and_string
                .iter()
                .take_while(|x| !FIND_ACTIONS_WITH_A_COMMAND.contains(&x.0.as_str()))
                .count();
            arg_and_string[i..].iter().skip(1).take(1).collect()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_functions_used_externally;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkFunctionsUsedExternally1() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; sudo foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally2() {
        assert!(tree_emits(
            check_functions_used_externally,
            "alias f='a'; xargs -0 f"
        ));
    }

    /// The alias is `foob` in bash 5.2 and 5.3.
    #[test]
    fn an_alias_with_a_variable_in_its_name_has_another_name() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "x=b; alias foo$x='a'; sudo foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally2b() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "alias f='a'; find . -type f"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally2c() {
        assert!(tree_emits(
            check_functions_used_externally,
            "alias f='a'; find . -type f -exec f {} +"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally3() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "f() { :; }; echo f"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally4() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "foo() { :; }; run0 \"foo\""
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally5() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; ssh host foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally6() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "foo() { :; }; ssh host echo foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally7() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "install() { :; }; sudo apt-get install foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally8() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; command sudo foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally9() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; exec -c doas foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally10() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; timeout -p 10 foo"
        ));
    }
}
