//! The variables that a script reads or sets through their names.
use crate::analyzer_lib::arguments;
use crate::analyzer_lib::get_all_flags;
use crate::analyzer_lib::get_command_name;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib::get_literal_string;
use crate::ast_lib::is_literal;
use crate::ast_lib::oversimplify_concat;
use crate::cfg::get_braced_modifier;
use crate::cfg::get_bsd_opts;
use crate::cfg::get_gnu_opts;
use crate::cfg::is_variable_name;
use crate::dialect::Dialect;
use std::collections::HashMap;
use std::collections::HashSet;

/// What can happen to a variable through its name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    /// `${!name}` reads it.
    Read,
    /// `printf -v "$name"` sets it.
    Write,
}

/// The variables that something else than their own name can read, or can set: `x` in
/// `declare -n r=x`, and in `f x` where `f` is `f() { local -n r=$1; }`. A name that isn't in the
/// script itself is not in here.
pub(super) fn reached_by_name(dialect: Dialect, root: &Token, access: Access) -> HashSet<String> {
    let mut found = HashSet::new();
    // The functions that use a variable by name, and that each function gives its own arguments to.
    let mut functions: Vec<&str> = Vec::new();
    let mut callers: HashMap<String, Vec<&str>> = HashMap::new();
    let mut calls = Vec::new();
    let mut pending = vec![(root, None)];
    while let Some((t, mut function)) = pending.pop() {
        if let InnerToken::T_Function { name, .. } = &*t.inner {
            function = Some(name.as_str());
        }
        if let Some(function) = function
            && uses_a_name(dialect, t, access)
        {
            functions.push(function);
        }
        if matches!(&*t.inner, InnerToken::T_SimpleCommand { .. })
            && let Some(name) = get_command_name(t)
        {
            if is_reference(t, &name) {
                found.extend(targets(t).filter_map(get_literal_string));
            }
            if let Some(function) = function
                && arguments(t).iter().any(|word| !is_literal(word))
            {
                callers.entry(name.clone()).or_default().push(function);
            }
            calls.push((name, t));
        }
        t.inner
            .for_each_child(|child| pending.push((child, function)));
    }
    let mut by_name = HashSet::new();
    while let Some(function) = functions.pop() {
        if by_name.insert(function) {
            functions.extend(callers.get(function).into_iter().flatten());
        }
    }
    for (_, call) in calls
        .iter()
        .filter(|(name, _)| by_name.contains(name.as_str()))
    {
        found.extend(arguments(call).iter().filter_map(get_literal_string));
    }
    found.retain(|name| is_variable_name(dialect, name));
    found
}

/// The names that `declare -n` and its like make another name of a variable.
pub(super) fn references(root: &Token) -> HashSet<String> {
    let mut found = HashSet::new();
    root.visit_preorder(&mut |t| {
        if get_command_name(t).is_some_and(|name| is_reference(t, &name)) {
            found.extend(arguments(t).iter().filter_map(|word| match &*word.inner {
                InnerToken::T_Assignment { var, .. } => Some(var.clone()),
                _ => get_literal_string(word),
            }));
        }
    });
    found
}

/// Whether the command `name` makes its arguments other names of variables.
fn is_reference(command: &Token, name: &str) -> bool {
    match name {
        "nameref" => true,
        "declare" | "typeset" | "local" => {
            get_all_flags(command).iter().any(|(_, flag)| flag == "n")
        }
        _ => false,
    }
}

/// The values of the assignments in a declaration.
fn targets(command: &Token) -> impl Iterator<Item = &Token> {
    arguments(command)
        .iter()
        .filter_map(|word| match &*word.inner {
            InnerToken::T_Assignment { value, .. } => Some(value),
            _ => None,
        })
}

/// Whether `t` can read, or can set, a variable whose name an expansion gives.
fn uses_a_name(dialect: Dialect, t: &Token, access: Access) -> bool {
    let is_expanded = |word: &Token| !is_literal(word);
    match &*t.inner {
        // `${!prefix*}` and `${!array[@]}` list names and keys.
        InnerToken::T_DollarBraced { op, .. } => {
            let text = oversimplify_concat(op);
            // `${!name:=value}` sets the variable if it is empty.
            let has_access = access == Access::Read
                || get_braced_modifier(dialect, &text)
                    .trim_start_matches(':')
                    .starts_with('=');
            text.len() > 1
                && text.starts_with('!')
                && !text.ends_with(['*', '@', ']'])
                && has_access
        }
        InnerToken::T_SimpleCommand { .. } => {
            let args = arguments(t);
            let Some(name) = get_command_name(t) else {
                return false;
            };
            // The words that an option of the command doesn't take.
            let operands = |options: Option<Vec<(String, (Token, Token))>>, flag: &str| {
                let options = options.unwrap_or_default();
                options
                    .iter()
                    .any(|(option, (_, value))| option == flag && is_expanded(value))
            };
            match name.as_str() {
                "eval" => args.iter().any(is_expanded),
                "printf" | "read" | "mapfile" | "readarray" if access == Access::Read => false,
                "printf" => operands(get_bsd_opts("v:", args), "v"),
                "read" => {
                    let options = get_gnu_opts("sreu:n:N:i:p:a:t:d:", args);
                    operands(options.clone(), "") || operands(options, "a")
                }
                "mapfile" | "readarray" => operands(get_bsd_opts("d:n:O:s:tu:C:c:", args), ""),
                "declare" | "typeset" | "local" | "export" | "readonly" | "nameref" => {
                    is_reference(t, &name) && targets(t).any(is_expanded)
                        || args.iter().any(|word| {
                            matches!(&*word.inner, InnerToken::T_NormalWord(_)) && is_expanded(word)
                        })
                }
                _ => false,
            }
        }
        _ => false,
    }
}
