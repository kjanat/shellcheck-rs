//! Data-flow checks (CFG based) from `ShellCheck.Analytics`.
use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::info;
use crate::checks::finding::info_with_fix;
use crate::checks::finding::replace_end;
use crate::checks::finding::replace_start;
use crate::checks::finding::style_with_fix;
use crate::checks::finding::warn;
use crate::facts::command_effects::makes_local;
use crate::facts::commands::get_all_flags;
use crate::facts::commands::get_command;
use crate::facts::commands::get_command_basename;
use crate::facts::commands::is_param_to;
use crate::facts::commands::used_as_command_name;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::control_flow::CFVariableProp;
use crate::facts::data_flow::SpaceStatus;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::expansions::is_counting_reference;
use crate::facts::expansions::is_quoted_alternative_reference;
use crate::facts::variables::Scope;
use crate::facts::variables::StackData;
use crate::facts::variables_by_name::Access;
use crate::facts::variables_by_name::reached_by_name;
use crate::facts::variables_by_name::references_in_use;
use crate::facts::words::is_quote_free;
use crate::facts::words::oversimplify_concat;
use crate::script::literals::is_array_expansion;
use crate::script::names::is_variable_char;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::known_commands::COMMON_COMMANDS;
use crate::shells::known_variables::internal_variables;
use crate::shells::known_variables::is_special_variable_without_spaces;
use std::collections::BTreeMap;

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

/// The variables that `/etc/rc.common` gives a value before it sources the script.
const SET_BY_RC_COMMON: &[&str] = &["action", "initscript"];

/// Whether the shebang is `#!/bin/sh /etc/rc.common`.
fn is_run_by_rc_common(root: &Token) -> bool {
    let script = match &*root.inner {
        InnerToken::T_Annotation { token, .. } => token,
        _ => root,
    };
    let InnerToken::T_Script { shebang, .. } = &*script.inner else {
        return false;
    };
    matches!(&*shebang.inner, InnerToken::T_Literal(line)
        if line.split_whitespace().nth(1).is_some_and(|file| file == "/etc/rc.common"))
}

/// What sets or reads a variable without its name in the script.
#[derive(Clone, Copy)]
pub(super) struct Hidden {
    /// Whether `/etc/rc.common` counts.
    by_rc_common: bool,
    /// Whether `eval`, a nameref, and what else gets the name as a text, count.
    by_name: bool,
}

impl Hidden {
    /// The names of `list` in a script that `/etc/rc.common` runs, and none in another.
    fn in_rc_common(self, root: &Token, list: &'static [&'static str]) -> &'static [&'static str] {
        if self.by_rc_common && is_run_by_rc_common(root) {
            list
        } else {
            &[]
        }
    }
}

pub(super) const ALL_HIDDEN: Hidden = Hidden {
    by_rc_common: true,
    by_name: true,
};

pub(super) const HIDDEN_BY_RC_COMMON: Hidden = Hidden {
    by_rc_common: true,
    by_name: false,
};

pub(super) const HIDDEN_BY_NAME: Hidden = Hidden {
    by_rc_common: false,
    by_name: true,
};

/// The SC2034, SC2153 and SC2154 of a script, where the port knows of `hidden`.
pub(super) fn check_variables_with(params: &Parameters, hidden: Hidden, out: &mut Out) {
    unused_assignments_except(params, &params.root, hidden, out);
    unassigned_references_except(params, &params.root, hidden, out, false);
}

pub(super) fn check_unused_assignments(params: &Parameters, root: &Token, out: &mut Out) {
    unused_assignments_except(params, root, ALL_HIDDEN, out);
}

fn unused_assignments_except(params: &Parameters, root: &Token, hidden: Hidden, out: &mut Out) {
    if params.has_allexport() {
        return;
    }
    let read_elsewhere = hidden.in_rc_common(root, READ_BY_RC_COMMON);
    let flow = &params.variable_flow;

    // references: stripSuffix of every Reference name, plus internalVariables.
    let mut references: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for sd in flow {
        if let StackData::Reference(_, _, name) = sd {
            references.insert(strip_suffix(params.dialect, name));
        }
    }
    references.extend(internal_variables().map(str::to_string));
    // assignments: Map.fromList (last write per name), only real variable names.
    // Each with whether its value outlives the scope that it stands in.
    let mut assignments: BTreeMap<String, (Token, bool)> = BTreeMap::new();
    let mut scopes: Vec<(Scope, Vec<&str>)> = Vec::new();
    for sd in flow {
        match sd {
            StackData::StackScope(scope) => scopes.push((scope.clone(), Vec::new())),
            StackData::StackScopeEnd => {
                scopes.pop();
            }
            _ => {}
        }
        if let StackData::Assignment(base, token, name, _) = sd
            && crate::script::names::is_variable_name(params.dialect, name)
            && !matches!(&*base.inner, InnerToken::T_BatsTest { .. })
            && !matches!(&*base.inner, InnerToken::T_SimpleCommand { words, .. }
                if words.first().and_then(crate::script::literals::get_literal_string).as_deref() == Some("run"))
        {
            if makes_local(params, base)
                && let Some((_, locals)) = scopes.last_mut()
            {
                locals.push(name);
            }
            let outlives = !scopes.iter().any(|(scope, locals)| {
                matches!(scope, Scope::SubshellScope(_)) || locals.contains(&name.as_str())
            });
            assignments.insert(name.clone(), (token.clone(), outlives));
        }
    }

    // unused = assignments not in references (Map.assocs -> sorted by name).
    let is_unread = |(name, (_, outlives)): &(&String, &(Token, bool))| {
        let is_read_elsewhere = *outlives && read_elsewhere.contains(&name.as_str());
        !references.contains(*name) && !is_read_elsewhere && !name.starts_with('_')
    };
    let unread: Vec<_> = assignments.iter().filter(is_unread).collect();
    if unread.is_empty() {
        return;
    }
    let names = unread.iter().map(|(name, _)| name.as_str()).collect();
    let (reached, set_references) = if hidden.by_name {
        (
            reached_by_name(params, Access::Read, &names),
            // An assignment to a reference sets the variable that it stands for.
            references_in_use(params, Access::Write),
        )
    } else {
        Default::default()
    };
    for (name, (token, _)) in unread {
        if reached.contains_key(name.as_str()) || set_references.contains(name) {
            continue;
        }
        warn(
            out,
            token.id(),
            2034,
            &format!("{name} appears unused. Verify use (or export if used externally)."),
        );
    }
}

pub fn check_unassigned_references(params: &Parameters, root: &Token, out: &mut Out) {
    check_unassigned_references_impl(params, root, out, false);
}

/// `checkUnassignedReferences' True` (optional: `check-unassigned-uppercase`):
/// the same check, but it also reports the all-caps names it otherwise assumes
/// are environment variables.
pub(super) fn check_unassigned_references_uppercase(
    params: &Parameters,
    root: &Token,
    out: &mut Out,
) {
    check_unassigned_references_impl(params, root, out, true);
}

pub(super) fn check_spacefulness_cfg(params: &Parameters, token: &Token, out: &mut Out) {
    check_spacefulness_cfg_impl(true, params, token, out);
}

/// `containsSimpleCommand`: does this subtree run a command at all?
fn contains_simple_command(t: &Token) -> bool {
    let mut found = false;
    t.visit_preorder(&mut |n| {
        if matches!(&*n.inner, InnerToken::T_SimpleCommand { .. }) {
            found = true;
        }
    });
    found
}

/// `allButLastSimpleCommands`: of the parts that run a command, every one but
/// the last — the last one's exit status is the one that survives.
fn all_but_last_simple_commands(cmds: &[Token]) -> Vec<&Token> {
    let mut with_commands: Vec<&Token> =
        cmds.iter().filter(|c| contains_simple_command(c)).collect();
    with_commands.pop();
    with_commands
}

/// `checkExtraMaskedReturns` (optional: `check-extra-masked-returns`): a
/// command whose exit status is thrown away because something else's status is
/// what the shell keeps.
pub(super) fn check_extra_masked_returns(params: &Parameters, root: &Token, out: &mut Out) {
    // `removeTransparentCommands`: `time cmd` reports `cmd`'s status, so drop
    // the `time` and judge what it wraps.
    let transparent = remove_transparent_commands(root);

    let mut masked: Vec<Token> = Vec::new();
    transparent.visit_preorder(&mut |t| {
        let lists: Vec<&Token> = match &*t.inner {
            InnerToken::T_Arithmetic(list)
            | InnerToken::T_Condition { token: list, .. }
            | InnerToken::T_HereString(list) => vec![list],
            InnerToken::T_Array(list)
            | InnerToken::T_DoubleQuoted(list)
            | InnerToken::T_NormalWord(list) => all_but_last_simple_commands(list),
            InnerToken::T_HereDoc { body, .. } => body.iter().collect(),
            InnerToken::T_Pipeline { commands, .. } if !params.has_pipefail() => {
                all_but_last_simple_commands(commands)
            }
            InnerToken::T_ProcSub { list, .. } => list.iter().collect(),
            InnerToken::T_SimpleCommand { assignments, words } if !words.is_empty() => {
                assignments.iter().chain(words.iter().skip(1)).collect()
            }
            InnerToken::T_SimpleCommand { assignments, .. } => {
                all_but_last_simple_commands(assignments)
            }
            _ => Vec::new(),
        };
        for list in lists {
            list.visit_preorder(&mut |n| match &*n.inner {
                InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => {
                    masked.push(n.clone());
                }
                InnerToken::T_Condition { .. } => masked.push(n.clone()),
                _ => {}
            });
        }
    });

    for t in masked {
        // The ids survive `removeTransparentCommands`, so the original token is
        // what the path helpers need.
        let Some(original) = params.id_map.get(&t.id()) else {
            continue;
        };
        if is_harmless_command(&t)
            || is_checked_elsewhere(params, original)
            || is_mask_deliberate(params, original)
        {
            continue;
        }
        info(
            out,
            t.id(),
            2312,
            "Consider invoking this command separately to avoid masking its return value (or use '|| true' to ignore).",
        );
    }
}

/// `isTransparentCommand`: `time` passes its child's exit status through.
fn remove_transparent_commands(t: &Token) -> Token {
    // `doTransform go` rewrites every node and preserves ids. Upstream
    // rewrites the children first. A `time` word is a plain literal, and
    // nothing nested in a command changes whether its first word is `time`.
    // Rewriting each node before its remaining children therefore gives the
    // same tree.
    let mut copy = t.clone();
    let mut pending: Vec<&mut Token> = vec![&mut copy];
    while let Some(n) = pending.pop() {
        let is_time = matches!(&*n.inner, InnerToken::T_SimpleCommand { words, .. } if !words.is_empty())
            && get_command_basename(n).as_deref() == Some("time");
        if is_time && let InnerToken::T_SimpleCommand { words, .. } = n.inner_mut() {
            words.remove(0);
        }
        n.inner_mut().for_each_child_mut(|c| pending.push(c));
    }
    copy
}

fn is_harmless_command(t: &Token) -> bool {
    const HARMLESS: [&str; 6] = ["echo", "basename", "dirname", "printf", "set", "shopt"];
    get_command_basename(t).is_some_and(|b| HARMLESS.contains(&b.as_str()))
}

/// `isCheckedElsewhere`: `local x=$(false)` &co are SC2155's business.
fn is_checked_elsewhere(params: &Parameters, t: &Token) -> bool {
    let path = get_path(params, t);
    path.iter().skip(1).any(|anc| {
        let Some(cmd) = get_command(anc) else {
            return false;
        };
        let Some(basename) = get_command_basename(cmd) else {
            return false;
        };
        if basename == "local" && get_all_flags(cmd).iter().any(|(_, f)| f == "r") {
            // `local -r x=$(false)` is deliberately left to SC2155.
            return false;
        }
        crate::shells::known_commands::declaring_commands().any(|command| command == basename)
    })
}

/// `isMaskDeliberate`: a trailing `|| true`, `|| :`, or `|| echo` deliberately
/// handles the return value.
fn is_mask_deliberate(params: &Parameters, t: &Token) -> bool {
    let mut path = get_path(params, t);
    path.pop(); // `NE.init`: the root is not one of its own ancestors here.
    path.iter().any(|anc| {
        let InnerToken::T_OrIf { rhs, .. } = &*anc.inner else {
            return false;
        };
        let InnerToken::T_Pipeline { commands, .. } = &*rhs.inner else {
            return false;
        };
        let [only] = commands.as_slice() else {
            return false;
        };
        let InnerToken::T_Redirecting { cmd, .. } = &*only.inner else {
            return false;
        };
        matches!(
            get_command_basename(cmd).as_deref(),
            Some("true" | ":" | "echo")
        )
    })
}

/// `checkSetESuppressed` (optional: `check-set-e-suppressed`): calling a
/// function where `set -e` does not apply — in a condition, or inside a command
/// substitution that does not inherit errexit.
pub(super) fn check_set_e_suppressed(params: &Parameters, root: &Token, out: &mut Out) {
    if !params.has_set_e() {
        return;
    }
    // `functions t`: every function this script defines, by name.
    let functions = params.function_names();

    root.visit_preorder(&mut |t| {
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            return;
        };
        let Some(cmd) = words.first() else {
            return;
        };
        // `isFunction`: the command word names a function defined here.
        let is_function = crate::script::literals::get_unquoted_literal(cmd)
            .is_some_and(|literal| functions.contains(&literal));
        if !is_function {
            return;
        }

        let inform_conditional = |cond_type: &str, out: &mut Out| {
            info(
                out,
                cmd.id(),
                2310,
                &format!(
                    "This function is invoked in {cond_type} so set -e will be disabled. \
                     Invoke separately if failures should cause the script to exit."
                ),
            );
        };
        let inform_uninherited = |out: &mut Out| {
            info(
                out,
                cmd.id(),
                2311,
                "Bash implicitly disabled set -e for this function invocation because it's \
                 inside a command substitution. Add set -e; before it or enable inherit_errexit.",
            );
        };
        // `errExitEnabled`: a substitution that re-enables it is fine.
        let err_exit_enabled = |t: &Token| {
            params.has_inherit_errexit()
                || crate::facts::set_and_shopt::contains_set_e(params.dialect, t)
        };

        // Walk child-then-parent up the path, as `go (child:parent:rest)` does.
        let path = get_path(params, cmd);
        let is_in = |child: &Token, cmds: &[Token]| cmds.iter().any(|c| c.id() == child.id());
        for pair in path.windows(2) {
            let (child, parent) = (&pair[0], &pair[1]);
            match &*parent.inner {
                InnerToken::T_Banged(condition) if child.id() == condition.id() => {
                    inform_conditional("a ! condition", out);
                }
                InnerToken::T_AndIf { lhs, .. } if child.id() == lhs.id() => {
                    inform_conditional("an && condition", out);
                }
                InnerToken::T_OrIf { lhs, .. } if child.id() == lhs.id() => {
                    inform_conditional("an || condition", out);
                }
                InnerToken::T_IfExpression { clauses, .. }
                    if clauses.iter().any(|(conds, _)| is_in(child, conds)) =>
                {
                    inform_conditional("an 'if' condition", out);
                }
                InnerToken::T_UntilExpression { condition, .. } if is_in(child, condition) => {
                    inform_conditional("an 'until' condition", out);
                }
                InnerToken::T_WhileExpression { condition, .. } if is_in(child, condition) => {
                    inform_conditional("a 'while' condition", out);
                }
                InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_)
                    if !err_exit_enabled(parent) =>
                {
                    inform_uninherited(out);
                }
                _ => {}
            }
        }
    });
}

/// `checkVerboseSpacefulnessCfg = checkSpacefulnessCfg' False` (optional:
/// `quote-safe-variables`): the same analysis, reporting the variables that are
/// merely *currently* free of metacharacters as well.
pub(super) fn check_verbose_spacefulness_cfg(params: &Parameters, token: &Token, out: &mut Out) {
    check_spacefulness_cfg_impl(false, params, token, out);
}

fn strip_suffix(dialect: Dialect, name: &str) -> String {
    name.chars()
        .take_while(|c| is_variable_char(dialect, *c))
        .collect()
}

fn check_unassigned_references_impl(
    params: &Parameters,
    root: &Token,
    out: &mut Out,
    include_globals: bool,
) {
    unassigned_references_except(params, root, ALL_HIDDEN, out, include_globals);
}

fn unassigned_references_except(
    params: &Parameters,
    root: &Token,
    hidden: Hidden,
    out: &mut Out,
    include_globals: bool,
) {
    let set_elsewhere = hidden.in_rc_common(root, SET_BY_RC_COMMON);
    let flow = &params.variable_flow;

    // read map (first occurrence wins), write set.
    let mut read_map: BTreeMap<String, Token> = BTreeMap::new();
    let mut write_map: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for sd in flow {
        match sd {
            StackData::Assignment(_, _, name, _) => {
                write_map.insert(name.clone());
            }
            StackData::Reference(_, place, name) => {
                read_map
                    .entry(name.clone())
                    .or_insert_with(|| place.clone());
            }
            _ => {}
        }
    }

    let default_assigned: std::collections::BTreeSet<&str> =
        internal_variables().filter(|s| !s.is_empty()).collect();

    let written_vars: Vec<String> = write_map
        .iter()
        .filter(|k| crate::script::names::is_variable_name(params.dialect, k))
        .cloned()
        .collect();

    // unassigned = readMap - writeMap - defaultAssigned, sorted by name.
    let can_be_empty = |var: &str, place: &Token| {
        is_exception(params, var, place) || is_guarded(params.dialect, place)
    };
    let is_unassigned = |(var, place): &(&String, &Token)| {
        !write_map.contains(*var)
            && !default_assigned.contains(var.as_str())
            && !set_elsewhere.contains(&var.as_str())
            && crate::script::names::is_variable_name(params.dialect, var)
            && !can_be_empty(var, place)
    };
    let unassigned: Vec<_> = read_map.iter().filter(is_unassigned).collect();
    let names = unassigned.iter().map(|(var, _)| var.as_str()).collect();
    let reached = if hidden.by_name {
        reached_by_name(params, Access::Write, &names)
    } else {
        std::collections::HashMap::new()
    };
    for (var, first) in unassigned {
        // Where a subshell sets the variable, the first place that this doesn't come to.
        let place = reached.get(var.as_str()).map_or(Some(first), |shells| {
            let places = flow.iter().filter_map(|sd| match sd {
                StackData::Reference(_, place, name) if name == var => Some(place),
                _ => None,
            });
            places
                .filter(|place| !can_be_empty(var, place))
                .find(|place| !shells.can_come_to(params, place))
        });
        let Some(place) = place else {
            continue;
        };
        if include_globals || is_local(var) {
            // SC2154
            let optional_tip = if COMMON_COMMANDS.contains(&var.as_str()) {
                format!(" (for output from commands, use \"$({var} ...)\" )")
            } else {
                get_best_match(var, &written_vars)
                    .map_or_else(String::new, |m| format!(" (did you mean '{m}'?)"))
            };
            warn(
                out,
                place.id(),
                2154,
                &format!("{var} is referenced but not assigned{optional_tip}."),
            );
        } else {
            // SC2153
            if let Some(m) = get_best_match(var, &written_vars) {
                info(
                    out,
                    place.id(),
                    2153,
                    &format!("Possible misspelling: {var} may not be assigned. Did you mean {m}?"),
                );
            }
        }
    }
}

fn is_local(var: &str) -> bool {
    var.chars().any(char::is_lowercase)
}

fn match_score(var: &str, candidate: &str) -> usize {
    if var != candidate && var.to_lowercase() == candidate.to_lowercase() {
        1
    } else {
        dist(var, candidate)
    }
}

fn get_best_match(var: &str, written_vars: &[String]) -> Option<String> {
    // sortBy (comparing snd) is stable; keep first-min by original order.
    let mut best: Option<(&String, usize)> = None;
    for x in written_vars {
        let score = match_score(var, x);
        match &best {
            Some((_, bs)) if *bs <= score => {}
            _ => best = Some((x, score)),
        }
    }
    let (m, score) = best?;
    let l = m.chars().count();
    let good = (l > 3 && score <= 1) || (l > 7 && score <= 2);
    if good { Some(m.clone()) } else { None }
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
        guard_regex_match(&rest)
    } else {
        false
    }
}

/// `^(\[.*\])?:?[-?]`.
fn guard_regex_match(s: &str) -> bool {
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    // optional [ ... ]
    if i < b.len() && b[i] == '[' {
        // greedy up to last ']'
        if let Some(last) = b.iter().rposition(|c| *c == ']')
            && last > i
        {
            i = last + 1;
        }
    }
    if i < b.len() && b[i] == ':' {
        i += 1;
    }
    i < b.len() && (b[i] == '-' || b[i] == '?')
}

fn check_spacefulness_cfg_impl(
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

// Levenshtein distance (`dist`)

pub fn dist(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut cur = vec![0usize; m + 1];
    for i in 1..=n {
        cur[0] = i;
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[m]
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_extra_masked_returns;
    use super::check_set_e_suppressed;
    use super::check_spacefulness_cfg;
    use super::check_spacefulness_cfg_impl;
    use super::check_unassigned_references;
    use super::check_unassigned_references_impl;
    use super::check_unused_assignments;
    use crate::checks::finding::Out;
    use crate::facts::context::Parameters;
    use crate::script::tree::Token;
    use crate::test_support::emits;
    use crate::test_support::tree_emits;

    fn unassigned_globals(p: &Parameters, root: &Token, out: &mut Out) {
        check_unassigned_references_impl(p, root, out, true);
    }

    #[test]
    fn prop_checkSetESuppressed1() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed2() {
        assert!(!tree_emits(check_set_e_suppressed, "f(){ :; }; x=$(f)"));
    }

    #[test]
    fn prop_checkSetESuppressed3() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; x=$(set -e; f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed4() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; baz=$(set -e; f) || :"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed5() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; baz=$(echo \"\") || :"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed6() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; f && echo"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed7() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; f || echo"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed8() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; echo && f"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed9() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; echo || f"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed10() {
        assert!(tree_emits(check_set_e_suppressed, "set -e; f(){ :; }; ! f"));
    }

    #[test]
    fn prop_checkSetESuppressed11() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; if f; then :; fi"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed12() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; if set -e; f; then :; fi"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed13() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; while f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed14() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; while set -e; f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed15() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; until f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed16() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; until set -e; f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed17() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; g(){ :; }; g f"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed18() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; shopt -s inherit_errexit; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed19() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; set -o posix; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed20() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed21() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set +o inherit_errexit; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed22() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -o vi; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed23() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -o noglob; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed24() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; shopt -s inherit_errexit; set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed24B() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "builtin set -e; builtin shopt -s inherit_errexit; builtin set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed25() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; shopt -u inherit_errexit; set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed26() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -euo pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed27() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "builtin set -e; builtin set -euo pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn extra_masked_returns_harmless_wrapper_and_deliberate_masks() {
        // `isHarmlessCommand` is about the *masked* command, so `echo $(false)`
        // still reports: it is `false`'s status that is lost.
        assert!(tree_emits(check_extra_masked_returns, "echo \"$(false)\""));
        for s in [
            // `local` is SC2155's business, `|| true` is a deliberate mask.
            "local x=\"$(false)\"",
            "x=\"$(false || true)\"",
        ] {
            assert!(!tree_emits(check_extra_masked_returns, s), "{s}");
        }
    }

    #[test]
    fn prop_checkExtraMaskedReturns1() {
        assert!(tree_emits(check_extra_masked_returns, "cat < <(ls)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns2() {
        assert!(tree_emits(check_extra_masked_returns, "read -ra arr <(ls)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns3() {
        assert!(tree_emits(check_extra_masked_returns, "ls >(cat)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns4() {
        assert!(tree_emits(check_extra_masked_returns, "false | true"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns5() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "set -o pipefail; false | true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns6() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false | true || true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns7() {
        assert!(tree_emits(check_extra_masked_returns, "true $(false)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns8() {
        assert!(tree_emits(check_extra_masked_returns, "x=$(false)$(true)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns9() {
        assert!(!tree_emits(check_extra_masked_returns, "x=$(false)true"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns10() {
        assert!(tree_emits(check_extra_masked_returns, "x=`false``false`"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns11() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=\"$(false)$(true)\""
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns12() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=\"$(false)\"\"$(true)\""
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns13() {
        assert!(tree_emits(check_extra_masked_returns, "true <<<$(false)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns14() {
        assert!(!tree_emits(check_extra_masked_returns, "echo asdf | false"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns15() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "readonly x=$(false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns16() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "readarray -t files < <(ls)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns17() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "x=( $(false) false )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns18() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=( $(false) $(false) )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns19() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "x=( $(false) [4]=false )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns20() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=( $(false) [4]=$(false) )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns21() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "cat << foo\n $(false)\nfoo"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns22() {
        assert!(tree_emits(check_extra_masked_returns, "[[ $(false) ]]"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns23() {
        assert!(!tree_emits(check_extra_masked_returns, "x=$(false) y=z"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns24() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "x=$(( $(date +%s) ))"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns25() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "echo $(( $(date +%s) ))"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns26() {
        assert!(!tree_emits(check_extra_masked_returns, "x=( $(false) )"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns27() {
        assert!(tree_emits(check_extra_masked_returns, "x=$(false) false"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns28() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=$(false) y=$(false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns29() {
        assert!(!tree_emits(check_extra_masked_returns, "false < <(set -e)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns30() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false < <(shopt -s cdspell)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns31() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false < <(dirname \"${BASH_SOURCE[0]}\")"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns32() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false < <(basename \"${BASH_SOURCE[0]}\")"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns33() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "{ false || true; } | true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns34() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "{ false || :; } | true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns35() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "f() { local -r x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns36() {
        assert!(!tree_emits(check_extra_masked_returns, "time false"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns37() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "time $(time false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns38() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=$(time time time false) time $(time false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns39() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            r#"eval "$(false || echo exit 42)""#
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns40() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            r#"eval "$(git rev-parse --parseopt -- "$@" || echo exit $?)""#
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns41() {
        assert!(tree_emits(
            check_extra_masked_returns,
            r#"true "$(false || cat)""#
        ));
    }

    fn spaceful_verbose(p: &Parameters, t: &Token, out: &mut Out) {
        check_spacefulness_cfg_impl(false, p, t, out);
    }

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
    fn prop_checkSpacefulnessCfg37v() {
        assert!(emits(
            spaceful_verbose,
            "@test 'status' {\n [ $status -eq 0 ]\n}"
        ));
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

    // `getModifierParam`'s word case needs the *whole* literal to be a variable
    // name. A real `declare foo=bar` is a T_Assignment, so a word that merely
    // looks like an assignment (the `\=` here is just an escaped `=`) declares
    // nothing and must not be reported as an unused variable.
    #[test]
    fn declaration_word_that_only_looks_like_an_assignment_declares_nothing() {
        assert!(!(tree_emits(check_unused_assignments, "f() { declare a\\=b; }")));
        assert!(!(tree_emits(check_unused_assignments, "f() { declare 'q=1'; }")));
        // The genuine forms still are.
        assert!(tree_emits(check_unused_assignments, "f() { declare a=b; }"));
        assert!(tree_emits(check_unused_assignments, "f() { declare a; }"));
    }

    #[test]
    fn allexport_suppresses_unused_assignments() {
        for script in [
            "set -a\nfoo=bar",
            "set -ua\nfoo=bar",
            "#!/bin/sh -a\nfoo=bar",
        ] {
            assert!(!tree_emits(check_unused_assignments, script), "{script}");
        }
        for script in ["foo=bar", "set -- -a; foo=bar", "echo set -a; foo=bar"] {
            assert!(tree_emits(check_unused_assignments, script), "{script}");
        }
    }

    #[test]
    fn prop_checkUnused53() {
        assert!(!tree_emits(
            check_unused_assignments,
            "run --separate-stderr true"
        ));
    }

    #[test]
    fn prop_checkUnused54() {
        assert!(!tree_emits(
            check_unused_assignments,
            "#!/usr/bin/env bats\n@test 'foo' { true; }"
        ));
    }

    #[test]
    fn prop_checkUnused55() {
        assert!(tree_emits(check_unused_assignments, "run=1"));
    }

    #[test]
    fn prop_checkUnused56() {
        assert!(!tree_emits(check_unused_assignments, "run foo bar"));
    }

    #[test]
    fn prop_checkUnused57() {
        assert!(tree_emits(
            check_unused_assignments,
            "#!/usr/bin/env bats\n@test 'foo' { output=$(true); }"
        ));
    }

    #[test]
    fn prop_checkUnused52() {
        assert!(!tree_emits(
            check_unused_assignments,
            "set -o allexport\nfoo=bar"
        ));
    }

    #[test]
    fn prop_checkUnused0() {
        assert!(!(tree_emits(check_unused_assignments, "var=foo; echo $var")));
    }

    #[test]
    fn prop_checkUnused1() {
        assert!(tree_emits(check_unused_assignments, "var=foo; echo $bar"));
    }

    #[test]
    fn prop_checkUnused2() {
        assert!(!(tree_emits(check_unused_assignments, "var=foo; export var;")));
    }

    #[test]
    fn prop_checkUnused3() {
        assert!(tree_emits(
            check_unused_assignments,
            "for f in *; do echo '$f'; done"
        ));
    }

    #[test]
    fn prop_checkUnused4() {
        assert!(tree_emits(check_unused_assignments, "local i=0"));
    }

    #[test]
    fn prop_checkUnused5() {
        assert!(!(tree_emits(check_unused_assignments, "read lol; echo $lol")));
    }

    #[test]
    fn prop_checkUnused6() {
        assert!(!(tree_emits(check_unused_assignments, "var=4; (( var++ ))")));
    }

    #[test]
    fn prop_checkUnused7() {
        assert!(!(tree_emits(check_unused_assignments, "var=2; $((var))")));
    }

    #[test]
    fn prop_checkUnused8() {
        assert!(tree_emits(check_unused_assignments, "var=2; var=3;"));
    }

    #[test]
    fn prop_checkUnused9() {
        assert!(!(tree_emits(check_unused_assignments, "read ''")));
    }

    #[test]
    fn prop_checkUnused10() {
        assert!(!(tree_emits(check_unused_assignments, "read -p 'test: '")));
    }

    #[test]
    fn prop_checkUnused11() {
        assert!(!(tree_emits(check_unused_assignments, "bar=5; export foo[$bar]=3")));
    }

    #[test]
    fn prop_checkUnused12() {
        assert!(!(tree_emits(check_unused_assignments, "read foo; echo ${!foo}")));
    }

    #[test]
    fn prop_checkUnused13() {
        assert!(!(tree_emits(check_unused_assignments, "x=(1); (( x[0] ))")));
    }

    #[test]
    fn prop_checkUnused14() {
        assert!(!(tree_emits(check_unused_assignments, "x=(1); n=0; echo ${x[n]}")));
    }

    #[test]
    fn prop_checkUnused15() {
        assert!(!(tree_emits(check_unused_assignments, "x=(1); n=0; (( x[n] ))")));
    }

    #[test]
    fn prop_checkUnused16() {
        assert!(!(tree_emits(check_unused_assignments, "foo=5; declare -x foo")));
    }

    #[test]
    fn prop_checkUnused16b() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "f() { local -x foo; foo=42; bar; }; f"
            ))
        );
    }

    #[test]
    fn prop_checkUnused17() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "read -i 'foo' -e -p 'Input: ' bar; $bar;"
            ))
        );
    }

    #[test]
    fn prop_checkUnused18() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "a=1; arr=( [$a]=42 ); echo \"${arr[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnused19() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; let b=a+1; echo $b")));
    }

    #[test]
    fn prop_checkUnused20() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; PS1='$a'")));
    }

    #[test]
    fn prop_checkUnused21() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; trap 'echo $a' INT")));
    }

    #[test]
    fn prop_checkUnused22() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; [ -v a ]")));
    }

    #[test]
    fn prop_checkUnused23() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; [ -R a ]")));
    }

    #[test]
    fn prop_checkUnused24() {
        assert!(!(tree_emits(check_unused_assignments, "mapfile -C a b; echo ${b[@]}")));
    }

    #[test]
    fn prop_checkUnused25() {
        assert!(!(tree_emits(check_unused_assignments, "readarray foo; echo ${foo[@]}")));
    }

    #[test]
    fn prop_checkUnused26() {
        assert!(!(tree_emits(check_unused_assignments, "declare -F foo")));
    }

    #[test]
    fn prop_checkUnused27() {
        assert!(tree_emits(check_unused_assignments, "var=3; [ var -eq 3 ]"));
    }

    #[test]
    fn prop_checkUnused28() {
        assert!(!(tree_emits(check_unused_assignments, "var=3; [[ var -eq 3 ]]")));
    }

    #[test]
    fn prop_checkUnused29() {
        assert!(!(tree_emits(check_unused_assignments, "var=(a b); declare -p var")));
    }

    #[test]
    fn prop_checkUnused30() {
        assert!(tree_emits(check_unused_assignments, "let a=1"));
    }

    #[test]
    fn prop_checkUnused31() {
        assert!(tree_emits(check_unused_assignments, "let 'a=1'"));
    }

    #[test]
    fn prop_checkUnused32() {
        assert!(tree_emits(check_unused_assignments, "let a=b=c; echo $a"));
    }

    #[test]
    fn prop_checkUnused33() {
        assert!(!(tree_emits(check_unused_assignments, "a=foo; [[ foo =~ ^{$a}$ ]]")));
    }

    #[test]
    fn prop_checkUnused34() {
        assert!(!(tree_emits(check_unused_assignments, "foo=1; (( t = foo )); echo $t")));
    }

    #[test]
    fn prop_checkUnused35() {
        assert!(!(tree_emits(check_unused_assignments, "a=foo; b=2; echo ${a:b}")));
    }

    #[test]
    fn prop_checkUnused36() {
        assert!(!(tree_emits(check_unused_assignments, "if [[ -v foo ]]; then true; fi")));
    }

    #[test]
    fn prop_checkUnused37() {
        assert!(!(tree_emits(check_unused_assignments, "fd=2; exec {fd}>&-")));
    }

    #[test]
    fn prop_checkUnused38() {
        assert!(tree_emits(check_unused_assignments, "(( a=42 ))"));
    }

    #[test]
    fn prop_checkUnused39() {
        assert!(!(tree_emits(check_unused_assignments, "declare -x -f foo")));
    }

    #[test]
    fn prop_checkUnused40() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "arr=(1 2); num=2; echo \"${arr[@]:num}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnused41() {
        assert!(!(tree_emits(check_unused_assignments, "@test 'foo' {\ntrue\n}\n")));
    }

    #[test]
    fn prop_checkUnused42() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "DEFINE_string foo '' ''; echo \"${FLAGS_foo}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnused43() {
        assert!(tree_emits(
            check_unused_assignments,
            "DEFINE_string foo '' ''"
        ));
    }

    #[test]
    fn prop_checkUnused44() {
        assert!(!(tree_emits(check_unused_assignments, "DEFINE_string \"foo$ibar\" x y")));
    }

    #[test]
    fn prop_checkUnused45() {
        assert!(tree_emits(check_unused_assignments, "readonly foo=bar"));
    }

    #[test]
    fn prop_checkUnused46() {
        assert!(tree_emits(check_unused_assignments, "readonly foo=(bar)"));
    }

    #[test]
    fn prop_checkUnused47() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; alias hello='echo $a'")));
    }

    #[test]
    fn prop_checkUnused48() {
        assert!(!(tree_emits(check_unused_assignments, "_a=1")));
    }

    #[test]
    fn prop_checkUnused49() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "declare -A array; key=a; [[ -v array[$key] ]]"
            ))
        );
    }

    #[test]
    fn prop_checkUnused50() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "foofunc() { :; }; typeset -fx foofunc"
            ))
        );
    }

    #[test]
    fn prop_checkUnused51() {
        assert!(tree_emits(
            check_unused_assignments,
            "x[y[z=1]]=1; echo ${x[@]}"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences1() {
        assert!(tree_emits(check_unassigned_references, "echo $foo"));
    }

    #[test]
    fn prop_checkUnassignedReferences2() {
        assert!(!(tree_emits(check_unassigned_references, "foo=hello; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences3() {
        assert!(tree_emits(
            check_unassigned_references,
            "MY_VALUE=3; echo $MYVALUE"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences4() {
        assert!(!(tree_emits(check_unassigned_references, "RANDOM2=foo; echo $RANDOM")));
    }

    #[test]
    fn prop_checkUnassignedReferences5() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "declare -A foo=([bar]=baz); echo ${foo[bar]}"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences6() {
        assert!(!(tree_emits(check_unassigned_references, "foo=..; echo ${foo-bar}")));
    }

    #[test]
    fn prop_checkUnassignedReferences7() {
        assert!(!(tree_emits(check_unassigned_references, "getopts ':h' foo; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences8() {
        assert!(!(tree_emits(check_unassigned_references, "let 'foo = 1'; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences9() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${foo-bar}")));
    }

    #[test]
    fn prop_checkUnassignedReferences10() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${foo:?}")));
    }

    #[test]
    fn prop_checkUnassignedReferences11() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "declare -A foo; echo \"${foo[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences12() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "typeset -a foo; echo \"${foo[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences13() {
        assert!(!(tree_emits(check_unassigned_references, "f() { local foo; echo $foo; }")));
    }

    #[test]
    fn prop_checkUnassignedReferences14() {
        assert!(!(tree_emits(check_unassigned_references, "foo=; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences15() {
        assert!(!(tree_emits(check_unassigned_references, "f() { true; }; export -f f")));
    }

    #[test]
    fn prop_checkUnassignedReferences16() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "declare -A foo=( [a b]=bar ); echo ${foo[a b]}"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences17() {
        assert!(!(tree_emits(check_unassigned_references, "USERS=foo; echo $USER")));
    }

    #[test]
    fn prop_checkUnassignedReferences18() {
        assert!(!(tree_emits(check_unassigned_references, "FOOBAR=42; export FOOBAR=")));
    }

    #[test]
    fn prop_checkUnassignedReferences19() {
        assert!(!(tree_emits(check_unassigned_references, "readonly foo=bar; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences20() {
        assert!(!(tree_emits(check_unassigned_references, "printf -v foo bar; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences21() {
        assert!(tree_emits(check_unassigned_references, "echo ${#foo}"));
    }

    #[test]
    fn prop_checkUnassignedReferences22() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${!os*}")));
    }

    #[test]
    fn prop_checkUnassignedReferences23() {
        assert!(tree_emits(
            check_unassigned_references,
            "declare -a foo; foo[bar]=42;"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences24() {
        assert!(!(tree_emits(check_unassigned_references, "declare -A foo; foo[bar]=42;")));
    }

    #[test]
    fn prop_checkUnassignedReferences25() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "declare -A foo=(); foo[bar]=42;"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences26() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "a::b() { foo; }; readonly -f a::b"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences27() {
        assert!(!(tree_emits(check_unassigned_references, ": ${foo:=bar}")));
    }

    #[test]
    fn prop_checkUnassignedReferences28() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "#!/bin/ksh\necho \"${.sh.version}\"\n"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences29() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [[ -v foo ]]; then echo $foo; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences30() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [[ -v foo[3] ]]; then echo ${foo[3]}; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences31() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "X=1; if [[ -v foo[$X+42] ]]; then echo ${foo[$X+42]}; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences32() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [[ -v \"foo[1]\" ]]; then echo ${foo[@]}; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences33() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "f() { local -A foo; echo \"${foo[@]}\"; }"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences34() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "declare -A foo; (( foo[bar] ))"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences35() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${arr[foo-bar]:?fail}")));
    }

    #[test]
    fn prop_checkUnassignedReferences36() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "read -a foo -r <<<\"foo bar\"; echo \"$foo\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences37() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "var=howdy; printf -v 'array[0]' %s \"$var\"; printf %s \"${array[0]}\";"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences38() {
        assert!(tree_emits(unassigned_globals, "echo $VAR"));
    }

    #[test]
    fn prop_checkUnassignedReferences39() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "builtin export var=4; echo $var"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences40() {
        assert!(!(tree_emits(check_unassigned_references, ": ${foo=bar}")));
    }

    #[test]
    fn prop_checkUnassignedReferences41() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "mapfile -t files 123; echo \"${files[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences42() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "mapfile files -t; echo \"${files[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences43() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "mapfile --future files; echo \"${files[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusNPlain() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -n \"$x\" ]; then echo $x; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusZPlain() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -z \"$x\" ]; then echo \"\"; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusNBraced() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -n \"${x}\" ]; then echo $x; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusZBraced() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -z \"${x}\" ]; then echo \"\"; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusNDefault() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -n \"${x:-}\" ]; then echo $x; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusZDefault() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -z \"${x:-}\" ]; then echo \"\"; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences50() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${foo:+bar}")));
    }

    #[test]
    fn prop_checkUnassignedReferences51() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${foo:+$foo}")));
    }

    #[test]
    fn prop_checkUnassignedReferences52() {
        assert!(!(tree_emits(check_unassigned_references, "wait -p pid; echo $pid")));
    }

    #[test]
    fn prop_checkUnassignedReferences53() {
        assert!(tree_emits(check_unassigned_references, "x=($foo)"));
    }

    #[test]
    fn prop_checkUnassignedReferences54() {
        assert!(!tree_emits(
            check_unassigned_references,
            "f() { run true; echo \"$status $output ${lines[0]}\"; }"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences55() {
        assert!(!tree_emits(
            check_unassigned_references,
            "#!/usr/bin/env bats\n@test 'foo' { run_wrapper; echo \"$status $stderr\"; }"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences56() {
        assert!(tree_emits(
            check_unassigned_references,
            "f() { run true; echo $stderr; }"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences57() {
        assert!(!tree_emits(
            check_unassigned_references,
            "f() { run -1 --separate-stderr false; echo \"$stderr ${stderr_lines[0]}\"; }"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences58() {
        assert!(tree_emits(check_unassigned_references, "echo $stderr"));
    }

    #[test]
    fn prop_checkUnassignedReferences59() {
        assert!(!tree_emits(
            check_unassigned_references,
            "compgen -V files -G '*'; echo \"${files[@]}\""
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences60() {
        assert!(!tree_emits(
            check_unassigned_references,
            "compgen -A function -V funcs; echo \"${funcs[@]}\""
        ));
    }

    #[test]
    fn bats_run_unused_assignments() {
        for (script, expected) in [
            ("run --separate-stderr true", false),
            ("#!/usr/bin/env bats\n@test 'foo' { true; }", false),
            ("run=1", true),
            ("run foo bar", false),
            ("#!/usr/bin/env bats\n@test 'foo' { output=$(true); }", true),
        ] {
            let result = crate::check_script(&crate::interface::CheckSpec {
                script: script.to_string(),
                ..crate::interface::CheckSpec::default()
            });
            assert_eq!(
                result.comments.iter().any(|c| c.comment.code == 2034),
                expected,
                "{script}"
            );
        }
    }

    #[test]
    fn bats_run_unassigned_references() {
        for (script, expected) in [
            (
                r#"f() { run true; echo "$status $output ${lines[0]}"; }"#,
                false,
            ),
            (
                "#!/usr/bin/env bats\n@test 'foo' { run_wrapper; echo \"$status $stderr\"; }",
                false,
            ),
            ("f() { run true; echo $stderr; }", true),
            (
                r#"f() { run -1 --separate-stderr false; echo "$stderr ${stderr_lines[0]}"; }"#,
                false,
            ),
            ("echo $stderr", true),
        ] {
            let result = crate::check_script(&crate::interface::CheckSpec {
                script: script.to_string(),
                ..crate::interface::CheckSpec::default()
            });
            assert_eq!(
                result.comments.iter().any(|c| c.comment.code == 2154),
                expected,
                "{script}"
            );
        }
    }
}
