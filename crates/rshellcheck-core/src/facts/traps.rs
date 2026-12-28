//! What a `trap` sets, and which variables in its text have the same value when it runs.

use crate::facts::command_effects::filled_variables;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::variables::StackData;
use crate::script::commands::get_command_name;
use crate::script::commands::simple_command_words;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_literal_string_ext;
use crate::script::literals::oversimplify_concat;
use crate::script::names::is_variable_name;
use crate::script::parser::ParseSpec;
use crate::script::parser::parse_script_as;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;
use crate::shells::known_commands::DECLARATION_COMMANDS;
use crate::shells::known_variables::BASH_DYNAMIC_VARIABLES;
use std::collections::HashMap;
use std::collections::HashSet;

// Retain simple parameter identities when a double-quoted action expands at
// trap registration. Unknown substitutions remain unknown, never executable.
fn trap_action(dialect: Dialect, token: &Token) -> Option<String> {
    get_literal_string_ext(token, &|part| {
        let InnerToken::T_DollarBraced { op, .. } = part else {
            return None;
        };
        let name = get_literal_string(op)?;
        is_variable_name(dialect, &name).then(|| format!("${{{name}}}"))
    })
}

/// What a `trap` sets for which signals. The action is `None` where it takes the trap away.
pub(super) fn trap_or_reset(
    dialect: Dialect,
    token: &Token,
) -> Option<(Option<String>, Vec<String>)> {
    let InnerToken::T_SimpleCommand { words, .. } = &*token.inner else {
        return None;
    };
    if get_command_name(token).as_deref() != Some("trap") {
        return None;
    }
    let mut args = words.iter().skip(1);
    let mut action = trap_action(dialect, args.next()?)?;
    if action == "--" {
        action = trap_action(dialect, args.next()?)?;
    } else if dialect.has(Feature::TrapOptions) && action.len() > 1 && action.starts_with('-') {
        return None;
    }
    let signals: Option<Vec<_>> = args.map(get_literal_string).collect();
    let signals = signals?;
    // `trap EXIT`
    if signals.is_empty() {
        return Some((None, vec![action]));
    }
    let has_an_action = !action.is_empty() && action != "-";
    Some((has_an_action.then_some(action), signals))
}

pub(super) fn trap(dialect: Dialect, token: &Token) -> Option<(String, Vec<String>)> {
    let (action, signals) = trap_or_reset(dialect, token)?;
    Some((action?, signals))
}

/// The text of a trap, which the shell of the script reads when the trap runs.
pub(super) fn parse_action(dialect: Dialect, action: &str) -> Option<Token> {
    let spec = ParseSpec {
        filename: "-".to_string(),
        script: action.to_string(),
        ..ParseSpec::default()
    };
    parse_script_as(&spec, Some(dialect)).output.root
}

// Suppress only plain variable expansions whose lifetime is visibly stable.
// Unknown shell execution and scopes fail closed: this is not a general proof
// about arbitrary eval/source/function code or asynchronously installed traps.
fn stable_trap_variables(params: &Parameters, trap: &Token, action: &Token) -> HashSet<String> {
    let Some((trap_start, _)) = params.token_positions.get(&trap.id()) else {
        return HashSet::new();
    };
    if get_path(params, trap).iter().any(|t| {
        matches!(
            t.inner(),
            InnerToken::T_Function { .. }
                | InnerToken::T_ForIn { .. }
                | InnerToken::T_ForArithmetic { .. }
                | InnerToken::T_WhileExpression { .. }
                | InnerToken::T_UntilExpression { .. }
                | InnerToken::T_SelectIn { .. }
                | InnerToken::T_Subshell(_)
                | InnerToken::T_Backgrounded(_)
                | InnerToken::T_KshCoprocess(_)
        )
    }) {
        return HashSet::new();
    }
    let mut assigned = HashSet::new();
    let mut changed = HashSet::new();
    let mut commands: HashMap<String, Vec<String>> = HashMap::new();
    for event in &params.variable_flow {
        if let StackData::Assignment(_, token, name, _) = event {
            let before = params
                .token_positions
                .get(&token.id())
                .is_some_and(|(_, end)| end.file == trap_start.file && end <= trap_start);
            if before {
                assigned.insert(name.clone());
            } else {
                changed.insert(name.clone());
            }
            let value = match token.inner() {
                InnerToken::T_Assignment { value, .. } => get_literal_string(value),
                _ => None,
            };
            commands
                .entry(name.clone())
                .or_default()
                .push(value.unwrap_or_default());
        }
    }
    params.root.visit_preorder(&mut |t| {
        if let InnerToken::T_Assignment { var, .. } = t.inner()
            && params
                .token_positions
                .get(&t.id())
                .is_none_or(|(_, end)| end > trap_start)
        {
            changed.insert(var.clone());
        }
    });
    assigned.retain(|n| {
        !changed.contains(n)
            && !n.starts_with("BASH")
            && !BASH_DYNAMIC_VARIABLES.contains(&n.as_str())
            && !matches!(
                n.as_str(),
                "LINENO"
                    | "_"
                    | "REPLY"
                    | "OPTIND"
                    | "OPTARG"
                    | "PIPESTATUS"
                    | "PWD"
                    | "OLDPWD"
                    | "DIRSTACK"
                    | "FUNCNAME"
                    | "GROUPS"
                    | "SHELLOPTS"
            )
    });
    if trap_execution_is_visible(params, trap, action, &assigned, &commands) {
        assigned
    } else {
        HashSet::new()
    }
}

fn trap_execution_is_visible(
    params: &Parameters,
    trap: &Token,
    action: &Token,
    assigned: &HashSet<String>,
    commands: &HashMap<String, Vec<String>>,
) -> bool {
    let action = trap_action(params.dialect, action);
    let Some(action_root) = action.and_then(|action| parse_action(params.dialect, &action)) else {
        return false;
    };
    let safe_command = |name: &str, words: &[Token]| {
        // An implicit `REPLY` is no variable that this asks about.
        let sets_a_variable = || {
            let filled = filled_variables(params.dialect, words);
            filled
                .iter()
                .any(|filled| filled.name.as_deref() != Some("REPLY"))
        };
        match name {
            name if DECLARATION_COMMANDS.contains(&name) => false,
            "eval" | "." | "source" | "unset" | "getopts" | "let" | "builtin" | "enable"
            | "alias" | "unalias" | "trap" | "wait" | "bind" => false,
            "command" => words
                .get(1)
                .and_then(get_literal_string)
                .is_some_and(|s| matches!(s.as_str(), "-v" | "-V")),
            _ => !name.is_empty() && !sets_a_variable(),
        }
    };
    let mut opaque = false;
    for (root, in_action) in [(&params.root, false), (&action_root, true)] {
        root.visit_preorder(&mut |t| {
            if t.id() == trap.id() && !in_action {
                return;
            }
            match t.inner() {
                InnerToken::T_Function { .. } | InnerToken::T_SourceCommand { .. } => opaque = true,
                InnerToken::T_Assignment { var, .. } if var == "IFS" => opaque = true,
                InnerToken::T_DollarBraced { op, .. } if in_action => {
                    opaque |= !get_literal_string(op)
                        .is_some_and(|name| is_variable_name(params.dialect, &name));
                }
                InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => {
                    if let Some(name) = get_literal_string(&words[0]) {
                        opaque |= !safe_command(&name, words);
                    } else {
                        // An engine selected from literal alternatives is still
                        // resolvable; an arbitrary variable command may be eval.
                        let name = get_literal_string_ext(&words[0], &|part| {
                            let InnerToken::T_DollarBraced { op, .. } = part else {
                                return None;
                            };
                            get_literal_string(op).filter(|n| assigned.contains(n))
                        });
                        opaque |= !name.and_then(|n| commands.get(&n)).is_some_and(|values| {
                            !values.is_empty()
                                && values.iter().all(|v| {
                                    v.chars()
                                        .all(|c| c.is_ascii_alphanumeric() || "_-/.".contains(c))
                                        && safe_command(v, words)
                                })
                        });
                    }
                }
                // Trap actions must not change state themselves.
                InnerToken::T_Assignment { .. }
                | InnerToken::TA_Assignment { .. }
                | InnerToken::TA_Unary { .. }
                | InnerToken::T_ForIn { .. }
                | InnerToken::T_SelectIn { .. }
                    if in_action =>
                {
                    opaque = true;
                }
                _ => {}
            }
        });
    }
    !opaque
}

/// What `trap ".."` expands when it sets the trap, each with whether that has the same value later.
pub fn trap_quote_expansions<'a>(params: &Parameters, t: &'a Token) -> Vec<(&'a Token, bool)> {
    let Some(words) = simple_command_words(t) else {
        return Vec::new();
    };
    let Some(arg) = words.get(1) else {
        return Vec::new();
    };
    // checkTrap (T_NormalWord _ [T_DoubleQuoted _ rs])
    let InnerToken::T_NormalWord(parts) = &*arg.inner else {
        return Vec::new();
    };
    if parts.len() != 1 {
        return Vec::new();
    }
    let InnerToken::T_DoubleQuoted(rs) = &*parts[0].inner else {
        return Vec::new();
    };
    let stable = stable_trap_variables(params, t, arg);
    rs.iter()
        .filter(|r| match &*r.inner {
            InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_)
            | InnerToken::T_DollarArithmetic(_) => true,
            InnerToken::T_DollarBraced { op, .. } => {
                let name = oversimplify_concat(op);
                !(is_variable_name(params.dialect, &name) && is_readonly(params, r.id(), &name))
            }
            _ => false,
        })
        .map(|r| {
            let withheld = matches!(r.inner(), InnerToken::T_DollarBraced { op, .. }
                if get_literal_string(op).is_some_and(|name| stable.contains(&name)));
            (r, withheld)
        })
        .collect()
}

// A readonly variable can never change value, so it doesn't matter
// whether it's expanded now or when the trap runs.
fn is_readonly(params: &Parameters, id: Id, name: &str) -> bool {
    params
        .cfg_analysis
        .as_ref()
        .and_then(|cfga| cfga.get_incoming_state(id))
        .and_then(|state| state.variable_must_be_declared_readonly(name))
        .unwrap_or(false)
}
