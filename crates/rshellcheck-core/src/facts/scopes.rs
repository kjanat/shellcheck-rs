//! What is left of a variable where a subshell or a function ends.

use crate::facts::command_effects::makes_local;
use crate::facts::context::Parameters;
use crate::facts::variables::Scope;
use crate::facts::variables::StackData;
use crate::facts::variables::is_true_assignment_source;
use crate::script::tree::AssignmentMode;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use std::collections::HashMap;

/// A place that reads a variable after the subshell that changed it.
#[derive(Debug, Clone, Copy)]
pub struct LostChange<'a> {
    /// The variable.
    pub name: &'a str,
    /// The change in the subshell.
    pub written: &'a Token,
    /// The place that doesn't see it.
    pub read: &'a Token,
    /// What made the subshell.
    pub subshell: &'a str,
}

/// Each read of a variable that was last changed in a subshell that is over.
pub fn lost_changes(params: &Parameters) -> Vec<LostChange<'_>> {
    enum Open<'a> {
        Subshell(&'a str),
        Function(HashMap<&'a str, VarState<'a>>),
    }
    let mut lost = Vec::new();
    let mut scopes = vec![(Open::Subshell("oops"), Vec::new())];
    let mut dead: HashMap<&str, VarState> = HashMap::new();

    for sd in &params.variable_flow {
        match sd {
            StackData::Assignment(_, place, name, source) => {
                if is_true_assignment_source(source) {
                    if let Some((_, changes)) = scopes.last_mut() {
                        changes.push((place, name.as_str()));
                    }
                    dead.insert(name, VarState::Alive);
                }
            }
            StackData::Reference(_, read, name) => {
                let assigned_here = matches!(&*read.inner,
                    InnerToken::T_Assignment { mode: AssignmentMode::Assign, var, .. } if var == name);
                if !assigned_here
                    && let Some(&VarState::Dead(written, subshell)) = dead.get(name.as_str())
                {
                    lost.push(LostChange {
                        name,
                        written,
                        read,
                        subshell,
                    });
                }
            }
            StackData::StackScope(Scope::SubshellScope(reason)) => {
                scopes.push((Open::Subshell(reason), Vec::new()));
            }
            StackData::StackScope(Scope::FunctionScope) => {
                scopes.push((Open::Function(std::mem::take(&mut dead)), Vec::new()));
            }
            StackData::StackScope(Scope::NoneScope) => {}
            StackData::StackScopeEnd => match scopes.pop() {
                // The first change stays: `for((i=0;;i++))` names the `i=0`, not the `i++`.
                Some((Open::Subshell(reason), changes)) => {
                    for (written, name) in changes.into_iter().rev() {
                        dead.insert(name, VarState::Dead(written, reason));
                    }
                }
                Some((Open::Function(outer), _)) => {
                    for (name, state) in outer {
                        dead.entry(name).or_insert(state);
                    }
                }
                None => {}
            },
        }
    }
    lost
}

/// `data VariableState = Dead Token String | Alive`.
#[derive(Clone, Copy)]
enum VarState<'a> {
    Alive,
    /// `Dead writeToken reason`
    Dead(&'a Token, &'a str),
}

/// A variable that gets a value.
#[derive(Debug, Clone, Copy)]
pub struct Assigned<'a> {
    /// The command or the assignment that does it.
    pub base: &'a Token,
    /// The place of the variable in it.
    pub place: &'a Token,
    /// The variable.
    pub name: &'a str,
    /// Whether the value is still there after every subshell and function around it.
    pub outlives_its_scope: bool,
}

/// Every assignment of the script, in order.
pub fn assignments(params: &Parameters) -> Vec<Assigned<'_>> {
    let mut assignments = Vec::new();
    let mut scopes: Vec<(&Scope, Vec<&str>)> = Vec::new();
    for sd in &params.variable_flow {
        match sd {
            StackData::StackScope(scope) => scopes.push((scope, Vec::new())),
            StackData::StackScopeEnd => _ = scopes.pop(),
            StackData::Reference(..) => {}
            StackData::Assignment(base, place, name, _) => {
                if let Some((_, locals)) = scopes.last_mut()
                    && makes_local(params, base)
                {
                    locals.push(name);
                }
                let ends_with = |(scope, locals): &(&Scope, Vec<&str>)| {
                    matches!(scope, Scope::SubshellScope(_)) || locals.contains(&name.as_str())
                };
                assignments.push(Assigned {
                    base,
                    place,
                    name,
                    outlives_its_scope: !scopes.iter().any(ends_with),
                });
            }
        }
    }
    assignments
}
