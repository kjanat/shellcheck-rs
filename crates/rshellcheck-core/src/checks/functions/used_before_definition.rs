//! A function or an alias that is used too early.
//!
//! SC2218, SC2262, SC2263

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::is_sourced;
use crate::facts::context::should_ignore_code;
use crate::script::commands::get_command_sequences;
use crate::script::literals::get_literal_string_def;
use crate::script::literals::get_unquoted_literal;
use crate::script::names::is_variable_name;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use std::collections::BTreeMap;
use std::collections::HashMap;

/// Calls `f` on every token in preorder, with whether the token is a Bats
/// test or lies inside one. The walk counts the open tests, so no token has
/// to search its own path.
fn visit_marking_bats_tests<'a>(root: &'a Token, mut f: impl FnMut(&'a Token, bool)) {
    let is_test = |t: &Token| matches!(&*t.inner, InnerToken::T_BatsTest { .. });
    let open = std::cell::Cell::new(0usize);
    root.visit_stack(
        &mut |t| {
            if is_test(t) {
                open.set(open.get() + 1);
            }
            f(t, open.get() > 0);
        },
        &mut |t| {
            if is_test(t) {
                open.set(open.get() - 1);
            }
        },
    );
}

pub fn check_use_before_definition(params: &Parameters, root: &Token, out: &mut Out) {
    let Some(cfga) = params.cfg_analysis.as_ref() else {
        return;
    };

    let mut funcs: BTreeMap<String, Vec<(Id, bool)>> = BTreeMap::new();
    visit_marking_bats_tests(root, |t, in_bats_test| {
        if let InnerToken::T_Function { name, .. } = &*t.inner {
            funcs
                .entry(name.clone())
                .or_default()
                .push((t.id(), in_bats_test));
        }
    });

    // Green cut: no functions -> nothing to do.
    if funcs.is_empty() {
        return;
    }

    visit_marking_bats_tests(root, |t, in_bats_test| {
        if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
            && let Some(cmd) = words.first()
        {
            let id = t.id();
            (|| {
                let name = crate::script::literals::get_literal_string(cmd)?;
                let invocations = funcs.get(&name)?;
                if in_bats_test && invocations.iter().any(|&(_, in_test)| !in_test) {
                    return None;
                }
                // Is the function definitely being defined later?
                // Every definition has to be later: one whose order we can't
                // determine, such as in a function nothing visibly invokes,
                // may already have run.
                if !invocations
                    .iter()
                    .all(|&(c, _)| cfga.does_post_dominate(c, id))
                {
                    return None;
                }
                // Was one already defined, so it's actually a re-definition?
                if invocations
                    .iter()
                    .any(|&(c, _)| cfga.does_post_dominate(id, c))
                {
                    return None;
                }
                err(
                    out,
                    id,
                    2218,
                    "This function is only defined later. Move the definition up.",
                );
                Some(())
            })();
        }
    });
}

pub fn check_alias_used_in_same_parsing_unit(params: &Parameters, root: &Token, out: &mut Out) {
    let commands: Vec<&Token> = get_command_sequences(root)
        .into_iter()
        .flat_map(|s| s.iter())
        .collect();

    let line_span = |id: Id| -> Option<(i64, i64)> {
        let (start, end) = params.token_positions.get(&id)?;
        Some((start.line, end.line))
    };
    let follows_on_line = |a: &Token, b: &Token| -> bool {
        (|| {
            let (_, end) = line_span(a.id())?;
            let (start, _) = line_span(b.id())?;
            Some(end == start)
        })()
        .unwrap_or(false)
    };

    let units = group_by_link(follows_on_line, &commands);

    for unit in units {
        // doAnalysis findCommands over each token in the unit, sharing state.
        let mut aliases: HashMap<String, Token> = HashMap::new();
        for tok in unit {
            find_alias_commands(params, tok, &mut aliases, out);
        }
    }
}

/// `groupByLink`: group consecutive elements where each adjacent pair links.
fn group_by_link<T: Copy, F: Fn(T, T) -> bool>(f: F, list: &[T]) -> Vec<Vec<T>> {
    let mut out: Vec<Vec<T>> = vec![];
    let mut current: Vec<T> = vec![];
    for &item in list {
        if let Some(&prev) = current.last()
            && !f(prev, item)
        {
            out.push(std::mem::take(&mut current));
        }
        current.push(item);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn find_alias_commands(
    params: &Parameters,
    t: &Token,
    aliases: &mut HashMap<String, Token>,
    out: &mut Out,
) {
    // preorder: run on t, then on its children.
    t.visit_preorder(&mut |n| process_alias_node(params, n, aliases, out));
}

fn process_alias_node(
    params: &Parameters,
    t: &Token,
    aliases: &mut HashMap<String, Token>,
    out: &mut Out,
) {
    let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
        return;
    };
    let Some((cmd, args)) = words.split_first() else {
        return;
    };
    match get_unquoted_literal(cmd).as_deref() {
        Some("alias") => {
            for arg in args {
                add_alias(params.dialect, arg, aliases);
            }
        }
        Some(name) if !name.contains('/') => {
            if let Some(alias) = aliases.get(name)
                && !(is_sourced(params, t) || should_ignore_code(params, 2262, alias))
            {
                warn(
                    out,
                    alias.id(),
                    2262,
                    "This alias can't be defined and used in the same parsing unit. Use a function instead.",
                );
                info(
                    out,
                    t.id(),
                    2263,
                    "Since they're in the same parsing unit, this command will not refer to the previously mentioned alias.",
                );
            }
        }
        _ => {}
    }
}

fn add_alias(dialect: Dialect, arg: &Token, aliases: &mut HashMap<String, Token>) {
    let full = get_literal_string_def("-", arg);
    let (name, value) = full
        .find('=')
        .map_or((full.as_str(), ""), |i| (&full[..i], &full[i..]));
    if is_variable_name(dialect, name) && !value.is_empty() {
        // insertWith (\new old -> old): keep the first inserted.
        aliases
            .entry(name.to_string())
            .or_insert_with(|| arg.clone());
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_alias_used_in_same_parsing_unit;
    use super::check_use_before_definition;
    use super::group_by_link;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_groupByLink1() {
        assert_eq!(
            group_by_link(|a: i64, b| a + 1 == b, &[1, 2, 3, 2, 3, 7, 8, 9]),
            [vec![1, 2, 3], vec![2, 3], vec![7, 8, 9]]
        );
    }

    #[test]
    fn prop_groupByLink2() {
        assert_eq!(
            group_by_link(|a: (), b: ()| a.eq(&b), &[]),
            Vec::<Vec<()>>::new()
        );
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit1() {
        assert!(tree_emits(
            check_alias_used_in_same_parsing_unit,
            "alias x=y; x"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit2() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            "alias x=y\nx"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit3() {
        assert!(tree_emits(
            check_alias_used_in_same_parsing_unit,
            "{ alias x=y\nx\n}"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit4() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            "alias x=y; 'x';"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit5() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            ":\n{\n#shellcheck disable=SC2262\nalias x=y\nx\n}"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit6() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            ":\n{\n#shellcheck disable=SC2262\nalias x=y\nalias x=z\nx\n}"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition8() {
        assert!(!tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\n@test 'foo' { f; }\nf() { true; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition9() {
        assert!(!tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\n@test 'foo' { f; }\nsetup() { f() { true; }; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition10() {
        assert!(tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\n@test 'foo' {\n f\n f() { true; }\n}"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition11() {
        assert!(tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\nf\n@test 'foo' { true; }\nf() { true; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition12() {
        assert!(!tree_emits(
            check_use_before_definition,
            "setup() { f() { true; }; }; f; f() { true; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition13() {
        assert!(!tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\nsetup() { f() { true; }; }\n@test \"a\" {\n  f\n}\n@test \"b\" {\n  f() { true; }\n}"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition1() {
        assert!(tree_emits(check_use_before_definition, "f; f() { true; }"));
    }

    #[test]
    fn prop_checkUseBeforeDefinition2() {
        assert!(!(tree_emits(check_use_before_definition, "f() { true; }; f")));
    }

    #[test]
    fn prop_checkUseBeforeDefinition3() {
        assert!(
            !(tree_emits(
                check_use_before_definition,
                "if ! mycmd --version; then mycmd() { true; }; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUseBeforeDefinition4() {
        assert!(!(tree_emits(check_use_before_definition, "mycmd || mycmd() { f; }")));
    }

    #[test]
    fn prop_checkUseBeforeDefinition5() {
        assert!(tree_emits(
            check_use_before_definition,
            "false || mycmd; mycmd() { f; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition6() {
        assert!(
            !(tree_emits(
                check_use_before_definition,
                "f() { one; }; f; f() { two; }; f"
            ))
        );
    }

    #[test]
    fn prop_checkUseBeforeDefinition7() {
        assert!(!tree_emits(
            check_use_before_definition,
            "f() { true; }\nreturn\necho \"$(f)\"\necho \"$(f)\""
        ));
    }
}
