//! The functions and aliases of the script, and what uses them too early.

use crate::facts::context::Parameters;
use crate::script::commands::argument_run_by;
use crate::script::commands::get_command_name_and_token;
use crate::script::commands::get_command_sequences;
use crate::script::commands::is_unqualified_command;
use crate::script::commands::names_of_aliases;
use crate::script::literals::basename;
use crate::script::literals::get_unquoted_literal;
use crate::script::names::is_variable_name;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use std::collections::BTreeMap;
use std::collections::HashMap;

/// The aliases that the script defines, each with its first definition.
pub fn aliases(root: &Token) -> HashMap<String, Id> {
    let mut aliases = HashMap::new();
    root.visit_preorder(&mut |t| {
        if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
            && !words.is_empty()
            && is_unqualified_command(t, "alias")
        {
            for (name, arg) in names_of_aliases(&words[1..]) {
                aliases.entry(name).or_insert_with(|| arg.id());
            }
        }
    });
    aliases
}

/// A function or alias that a command gives to a program, which can't run it.
pub struct GivenToAProgram {
    pub argument: Id,
    pub definition: Id,
    pub program: String,
    pub command: Id,
}

/// The functions and aliases that `sudo`, `xargs` or another program should run.
pub fn given_to_a_program(params: &Parameters, root: &Token) -> Vec<GivenToAProgram> {
    let functions = params.functions();
    let aliases = aliases(root);
    let mut given = Vec::new();
    root.visit_preorder(&mut |t| {
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            return;
        };
        let (Some(name), command) = get_command_name_and_token(false, t) else {
            return;
        };
        let Some(at) = words.iter().position(|word| word.id() == command.id()) else {
            return;
        };
        let program = basename(&name);
        if let Some(argument) = argument_run_by(&program, &words[at + 1..])
            && let Some(name) = get_unquoted_literal(argument)
            && let Some(&definition) = functions.get(&name).or_else(|| aliases.get(&name))
        {
            given.push(GivenToAProgram {
                argument: argument.id(),
                definition,
                program,
                command: command.id(),
            });
        }
    });
    given
}

/// The names in a function with which it always calls itself.
pub fn certain_calls_of_itself(function: &Token) -> Vec<&Token> {
    let InnerToken::T_Function { name, body, .. } = &*function.inner else {
        return Vec::new();
    };
    // The commands of a loop, a body that upstream refuses, need not run.
    let (InnerToken::T_BraceGroup(commands) | InnerToken::T_Subshell(commands)) = &*body.inner
    else {
        return Vec::new();
    };
    let Some(mut first) = commands.first() else {
        return Vec::new();
    };
    loop {
        first = match &*first.inner {
            InnerToken::T_Backgrounded(inner) | InnerToken::T_KshCoprocess(inner) => inner,
            InnerToken::T_AndIf { lhs, .. } | InnerToken::T_OrIf { lhs, .. } => lhs,
            _ => break,
        };
    }
    let InnerToken::T_Pipeline { commands, .. } = &*first.inner else {
        return Vec::new();
    };
    commands
        .iter()
        .map(|command| get_command_name_and_token(true, command))
        .filter(|(called, _)| called.as_ref() == Some(name))
        .map(|(_, word)| word)
        .collect()
}

/// The calls of a function that the script surely defines only later.
pub fn calls_before_the_definition(params: &Parameters, root: &Token) -> Vec<Id> {
    let Some(cfga) = params.cfg_analysis.as_ref() else {
        return Vec::new();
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
        return Vec::new();
    }
    let mut early = Vec::new();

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
                early.push(id);
                Some(())
            })();
        }
    });
    early
}

/// Each alias that a command names in the lines that the shell reads together with the definition, with
/// that command. The shell replaces an alias when it reads a line, so this one is too late.
pub fn aliases_used_too_early(params: &Parameters, root: &Token) -> Vec<(Token, Token)> {
    let commands: Vec<&Token> = get_command_sequences(root)
        .into_iter()
        .flat_map(|s| s.iter())
        .collect();
    let lines = |t: &Token| {
        let (start, end) = params.token_positions.get(&t.id())?;
        Some((start.line, end.line))
    };
    let follows_on_line = |a: &Token, b: &Token| {
        lines(a)
            .zip(lines(b))
            .is_some_and(|((_, end), (start, _))| start == end)
    };
    let mut found = Vec::new();
    for unit in group_by_link(follows_on_line, &commands) {
        let mut aliases: HashMap<String, Token> = HashMap::new();
        for command in unit {
            command.visit_preorder(&mut |t| {
                let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
                    return;
                };
                let Some((name, args)) = words.split_first() else {
                    return;
                };
                match get_unquoted_literal(name).as_deref() {
                    Some("alias") => {
                        for (name, arg) in names_of_aliases(args) {
                            if is_variable_name(params.dialect, &name) {
                                aliases.entry(name).or_insert_with(|| arg.clone());
                            }
                        }
                    }
                    Some(name) if !name.contains('/') => {
                        let alias = aliases.get(name);
                        found.extend(alias.map(|alias| (alias.clone(), t.clone())));
                    }
                    _ => {}
                }
            });
        }
    }
    found
}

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

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::group_by_link;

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
}
