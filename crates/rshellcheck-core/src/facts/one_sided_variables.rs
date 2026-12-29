//! Variables that the script only reads, or only sets.

use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::expansions::after_an_index;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::references::references_in_use;
use crate::facts::scopes;
use crate::facts::scopes::Assigned;
use crate::facts::variables::Hidden;
use crate::facts::variables::StackData;
use crate::facts::variables_by_name::Access;
use crate::facts::variables_by_name::reached_by_name;
use crate::script::literals::get_literal_string;
use crate::script::literals::oversimplify_concat;
use crate::script::names::is_variable_char;
use crate::script::names::is_variable_name;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;

/// The variables that `/etc/rc.common` gives a value before it sources the script.
const SET_BY_RC_COMMON: &[&str] = &["action", "initscript"];

/// The variables that `OpenWrt`'s `/etc/rc.common` and the `service.sh` it sources read. It sources the
/// script that names it as `#!/bin/sh /etc/rc.common`.
const READ_BY_RC_COMMON: &[&str] = &[
    "EXTRA_COMMANDS",
    "EXTRA_HELP",
    "SERVICE_DAEMONIZE",
    "SERVICE_DEBUG",
    "SERVICE_GID",
    "SERVICE_MATCH_EXEC",
    "SERVICE_MATCH_NAME",
    "SERVICE_NAME",
    "SERVICE_PID_FILE",
    "SERVICE_QUIET",
    "SERVICE_SIG",
    "SERVICE_SIG_RELOAD",
    "SERVICE_SIG_STOP",
    "SERVICE_STOP_TIME",
    "SERVICE_UID",
    "SERVICE_USE_PID",
    "SERVICE_WRITE_PID",
    "START",
    "STOP",
    "USE_PROCD",
];

/// The names that something in the script sets.
pub fn names_that_are_set(params: &Parameters) -> BTreeSet<&str> {
    params
        .variable_flow
        .iter()
        .filter_map(|entry| match entry {
            StackData::Assignment(_, _, name, _) => Some(name.as_str()),
            _ => None,
        })
        .collect()
}

/// The variables that the script reads and never sets, by name, each with the first place where it can
/// have no value. Only what `hidden` counts sets a variable without its name.
pub fn variables_only_read(
    params: &Parameters,
    root: &Token,
    hidden: Hidden,
) -> Vec<(String, Token)> {
    let set_elsewhere = hidden.in_rc_common(root, SET_BY_RC_COMMON);
    let set = names_that_are_set(params);
    let references = || {
        params.variable_flow.iter().filter_map(|entry| match entry {
            StackData::Reference(_, place, name) => Some((name.as_str(), place)),
            _ => None,
        })
    };
    let mut read: BTreeMap<&str, &Token> = BTreeMap::new();
    for (name, place) in references() {
        read.entry(name).or_insert(place);
    }
    let set_by_default: BTreeSet<&str> = hidden.variables_of(params.dialect).collect();
    let can_be_empty = |name: &str, place: &Token| {
        is_exception(params, name, place) || is_guarded(params.dialect, place)
    };
    read.retain(|name, place| {
        !set.contains(name)
            && !set_by_default.contains(name)
            && !set_elsewhere.contains(name)
            && is_variable_name(params.dialect, name)
            && !can_be_empty(name, place)
    });
    let names = read.keys().copied().collect();
    let reached = if hidden.by_name {
        reached_by_name(params, Access::Write, &names)
    } else {
        HashMap::new()
    };
    read.into_iter()
        .filter_map(|(name, first)| {
            // Where a subshell sets the variable, the first place that this doesn't come to.
            let place = reached.get(name).map_or(Some(first), |shells| {
                references()
                    .filter(|(read, place)| *read == name && !can_be_empty(name, place))
                    .map(|(_, place)| place)
                    .find(|place| !shells.can_come_to(params, place))
            })?;
            Some((name.to_string(), place.clone()))
        })
        .collect()
}

/// The variables that the script sets and never reads, by name, each with the last place that sets it.
/// Only what `hidden` counts reads a variable without its name.
pub fn variables_only_set(
    params: &Parameters,
    root: &Token,
    hidden: Hidden,
) -> Vec<(String, Token)> {
    let read_elsewhere = hidden.in_rc_common(root, READ_BY_RC_COMMON);
    // references: stripSuffix of every Reference name, plus internalVariables.
    let mut references: HashSet<&str> = hidden.variables_of(params.dialect).collect();
    for entry in &params.variable_flow {
        if let StackData::Reference(_, _, name) = entry {
            references.insert(strip_suffix(params.dialect, name));
        }
    }
    // assignments: Map.fromList (last write per name), only real variable names.
    let mut assignments: BTreeMap<&str, Assigned> = BTreeMap::new();
    for assigned in scopes::assignments(params) {
        let is_for_bats = match &*assigned.base.inner {
            InnerToken::T_BatsTest { .. } => true,
            InnerToken::T_SimpleCommand { words, .. } => {
                words.first().and_then(get_literal_string).as_deref() == Some("run")
            }
            _ => false,
        };
        if is_variable_name(params.dialect, assigned.name) && !is_for_bats {
            assignments.insert(assigned.name, assigned);
        }
    }
    assignments.retain(|name, assigned| {
        let is_read_elsewhere = assigned.outlives_its_scope && read_elsewhere.contains(name);
        !references.contains(name) && !is_read_elsewhere && !name.starts_with('_')
    });
    if assignments.is_empty() {
        return Vec::new();
    }
    let names = assignments.keys().copied().collect();
    let (reached, set_references) = if hidden.by_name {
        (
            reached_by_name(params, Access::Read, &names),
            // An assignment to a reference sets the variable that it stands for.
            references_in_use(params, Access::Write),
        )
    } else {
        Default::default()
    };
    assignments
        .into_iter()
        .filter(|(name, _)| {
            let is_a_reference = set_references.iter().any(|(set, _)| set == name);
            !reached.contains_key(*name) && !is_a_reference
        })
        .map(|(name, assigned)| (name.to_string(), assigned.place.clone()))
        .collect()
}

/// `isException var t`: any ancestor `${...}` uses `var` as an index or guards it.
fn is_exception(params: &Parameters, var: &str, t: &Token) -> bool {
    for anc in get_path(params, t) {
        if let InnerToken::T_DollarBraced { op, .. } = &*anc.inner {
            let str = oversimplify_concat(op);
            let reference = get_braced_reference(params.dialect, &str);
            let modifier = get_braced_modifier(params.dialect, &str);
            if reference != var || modifier.starts_with('+') || modifier.starts_with(":+") {
                return true;
            }
        }
    }
    false
}

/// `isGuarded (T_DollarBraced ...)`: `:?`/`:-` (with optional index) modifier.
fn is_guarded(dialect: Dialect, t: &Token) -> bool {
    if let InnerToken::T_DollarBraced { op, .. } = &*t.inner {
        let name = oversimplify_concat(op);
        // dropWhile (`elem` "#!") then dropWhile isVariableChar
        let rest: String = name
            .chars()
            .skip_while(|c| *c == '#' || *c == '!')
            .collect();
        let rest: String = rest
            .chars()
            .skip_while(|c| is_variable_char(dialect, *c))
            .collect();
        let modifier = after_an_index(&rest);
        modifier
            .strip_prefix(':')
            .unwrap_or(modifier)
            .starts_with(['-', '?'])
    } else {
        false
    }
}

fn strip_suffix(dialect: Dialect, name: &str) -> &str {
    let end = name.find(|c| !is_variable_char(dialect, c));
    &name[..end.unwrap_or(name.len())]
}
