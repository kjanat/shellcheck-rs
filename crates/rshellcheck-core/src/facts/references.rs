//! The variables that stand for another one, as `r` after `declare -n r=x`.
use crate::facts::command_effects::declares_references;
use crate::facts::command_effects::makes_local;
use crate::facts::context::Parameters;
use crate::facts::context::Placed;
use crate::facts::expansions::get_braced_reference;
use crate::facts::variable_texts::declared_names;
use crate::facts::variables::DataSource;
use crate::facts::variables::DataType;
use crate::facts::variables::StackData;
use crate::facts::variables_by_name::Access;
use crate::script::commands::arguments;
use crate::script::commands::get_command_name;
use crate::script::commands::has_flag;
use crate::script::literals::get_literal_string;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use std::collections::HashSet;

/// Whether the command makes its arguments other names of variables.
fn is_declaration(of: &Placed) -> bool {
    let name = of.command.as_ref();
    name.is_some_and(|name| declares_references(name, has_flag(&of.token, "n")))
}

/// Whether the assignment `t` says which variable a name stands for, as `r=x` in `declare -n r=x` does.
/// That is no value of `r`.
pub fn names_a_target(params: &Parameters, t: &Token) -> bool {
    params.parent(t).is_some_and(|command| {
        get_command_name(command)
            .is_some_and(|name| declares_references(&name, has_flag(command, "n")))
    })
}

/// Whether `t` is `${!r}`, also with something behind the name. Where `r` stands for `x`, that gives the
/// name `x`, and not the value of the variable. With an index, bash gives the value.
pub fn gives_the_name_of_the_target(dialect: Dialect, t: &Token) -> bool {
    let InnerToken::T_DollarBraced { op, .. } = &*t.inner else {
        return false;
    };
    let text = oversimplify_concat(op);
    let behind_the_name = text.strip_prefix('!').and_then(|rest| {
        let name = get_braced_reference(dialect, &text);
        rest.strip_prefix(name.as_str())
            .filter(|_| !name.is_empty())
    });
    behind_the_name.is_some_and(|rest| !rest.starts_with('['))
}

/// The names that the script makes other names of variables.
fn declared(params: &Parameters) -> HashSet<String> {
    let commands = params.placed().iter().filter(|of| is_declaration(of));
    commands
        .flat_map(|of| declared_names(params, &of.token))
        .collect()
}

/// The variables that `name` stands for where `t` uses it, also through another reference, as far as
/// each of them has its name in the script as it is.
pub fn stands_for(params: &Parameters, name: &str, t: &Token) -> Vec<String> {
    let Some(state) = params.state_before(t) else {
        return Vec::new();
    };
    let mut found: Vec<String> = Vec::new();
    let mut pending = vec![name.to_string()];
    while let Some(name) = pending.pop() {
        if !state.may_be_a_reference(&name) {
            continue;
        }
        for source in state.sources(&name).into_iter().flatten() {
            let target = params.id_map.get(&source).and_then(|t| match &*t.inner {
                InnerToken::T_Assignment { value, .. } => get_literal_string(value),
                _ => None,
            });
            if let Some(target) = target.filter(|target| !found.contains(target)) {
                found.push(target.clone());
                pending.push(target);
            }
        }
    }
    found
}

/// Each place where the script reads, or sets, a variable through a name that stands for it, with that
/// name. The declaration of the name itself does neither.
pub fn references_in_use(params: &Parameters, access: Access) -> Vec<(String, &Token)> {
    let declared = declared(params);
    if declared.is_empty() {
        return Vec::new();
    }
    // The state of a function lacks what it only hands on.
    let is_one = |name: &str, t: &Token| {
        let state = params.state_before(t).filter(|state| state.knows(name));
        declared.contains(name) && state.is_none_or(|state| state.may_be_a_reference(name))
    };
    let mut used: Vec<(String, &Token)> = Vec::new();
    for of in params.placed() {
        let command = of.command.as_deref();
        if command.is_some_and(|name| can_be_a_function(params, name)) {
            let names = arguments(&of.token).iter().filter_map(get_literal_string);
            used.extend(names.map(|name| (name, &of.token)));
        }
    }
    let command = |base: &Token| get_command_name(base).unwrap_or_default();
    for data in &params.variable_flow {
        match data {
            StackData::Reference(base, t, name)
                if access == Access::Read
                    && !gives_the_name_of_the_target(params.dialect, t)
                    && !declares_references(&command(base), has_flag(base, "n")) =>
            {
                used.push((get_braced_reference(params.dialect, name), t));
            }
            StackData::Assignment(base, t, name, value)
                if access == Access::Write && sets_a_target(params, base, value) =>
            {
                used.push((get_braced_reference(params.dialect, name), t));
            }
            _ => {}
        }
    }
    used.retain(|(name, t)| is_one(name, t));
    // What is done with a reference is done with the reference that it stands for.
    let others: Vec<_> = used
        .iter()
        .flat_map(|(name, t)| {
            let others = stands_for(params, name, t).into_iter();
            others.map(|other| (other, *t))
        })
        .filter(|(other, t)| is_one(other, t))
        .collect();
    used.extend(others);
    used
}

/// Whether the command or loop `base`, which gives a reference this value, sets the variable that it
/// stands for.
fn sets_a_target(params: &Parameters, base: &Token, value: &DataType) -> bool {
    let is_one = match &*base.inner {
        InnerToken::T_ForIn { .. } => false,
        _ => get_command_name(base).is_none_or(|name| {
            !declares_references(&name, has_flag(base, "n")) && !makes_local(params, base)
        }),
    };
    is_one
        && !matches!(
            value,
            DataType::DataString(DataSource::SourceDeclaration)
                | DataType::DataArray(DataSource::SourceDeclaration)
        )
}

/// Whether `name` can be a function of the script, or of a file that it reads. That can do anything
/// with a variable whose name it gets.
pub fn can_be_a_function(params: &Parameters, name: &str) -> bool {
    params.functions().contains_key(name) || !Dialect::is_a_known_command(name)
}
